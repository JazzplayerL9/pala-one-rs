//! Wireless networking, captive-portal services, and Improv Wi-Fi Serial provisioning.
//!
//! [`WebManager`] coordinates two mutually exclusive Wi-Fi modes:
//! - **Access Point (`Pala-One`)**: Runs a DHCP server (UDP port 67), a captive-portal
//!   DNS responder (UDP port 53) that resolves all queries to `192.168.71.1`, an HTTP
//!   portal (TCP port 80), and an Improv Serial parser over `UART0`.
//! - **Station**: Connects to saved Wi-Fi credentials with a cooperative 15-second
//!   association timeout and a non-blocking 20-second DHCP timeout, automatically falling
//!   back to AP mode on failure.

pub mod dhcp;
pub mod dns;
pub mod http;

use esp_radio::wifi::{
    AuthenticationMethod, Config as WifiConfig, WifiController, ap::AccessPointConfig,
    sta::StationConfig,
};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{IpCidr, Ipv4Address, Ipv4Cidr, HardwareAddress};
use esp_hal::time::{Duration, Instant as HalInstant};


#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum ImprovState {
    AwaitingAuthorization = 0x01,
    Authorized = 0x02,
    Provisioning = 0x03,
    Provisioned = 0x04,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
pub enum ImprovError {
    NoError = 0x00,
    InvalidRpc = 0x01,
    UnknownRpc = 0x02,
    UnableToConnect = 0x03,
    NotAuthorized = 0x04,
    UnknownCommand = 0x05,
}

const TYPE_CURRENT_STATE: u8 = 0x01;
const TYPE_ERROR_STATE: u8 = 0x02;
const TYPE_RPC: u8 = 0x03;
const TYPE_RPC_RESPONSE: u8 = 0x04;

const CMD_WIFI_SETTINGS: u8 = 0x01;
const CMD_GET_CURRENT_STATE: u8 = 0x02;
const CMD_GET_DEVICE_INFO: u8 = 0x03;
const CMD_GET_WIFI_NETWORKS: u8 = 0x04;

struct ImprovParser {
    buffer: [u8; 256],
    position: usize,
}

enum ParseResult {
    None,
    InvalidChecksum,
    RpcCommand { cmd: u8, data: alloc::vec::Vec<u8> },
}

impl ImprovParser {
    fn new() -> Self {
        Self {
            buffer: [0u8; 256],
            position: 0,
        }
    }
    
    fn feed(&mut self, byte: u8) -> ParseResult {
        let pos = self.position;
        
        let is_valid = match pos {
            0 => byte == b'I',
            1 => byte == b'M',
            2 => byte == b'P',
            3 => byte == b'R',
            4 => byte == b'O',
            5 => byte == b'V',
            6 => byte == 1, // version
            _ => true,
        };
        
        if !is_valid {
            if byte == b'I' {
                self.buffer[0] = b'I';
                self.position = 1;
            } else {
                self.position = 0;
            }
            return ParseResult::None;
        }
        
        if pos < 256 {
            self.buffer[pos] = byte;
            self.position += 1;
        } else {
            self.position = 0;
            return ParseResult::None;
        }
        
        if self.position > 8 {
            let data_len = self.buffer[8] as usize;
            let expected_total_len = 9 + data_len + 1;
            if expected_total_len > self.buffer.len() {
                self.position = 0;
                return ParseResult::InvalidChecksum;
            }
            
            if self.position == expected_total_len {
                let mut calculated_checksum = 0u8;
                for i in 0..(expected_total_len - 1) {
                    calculated_checksum = calculated_checksum.wrapping_add(self.buffer[i]);
                }
                
                let received_checksum = byte;
                if calculated_checksum != received_checksum {
                    self.position = 0;
                    return ParseResult::InvalidChecksum;
                }
                
                let packet_type = self.buffer[7];
                let payload = self.buffer[9..(9 + data_len)].to_vec();
                self.position = 0;
                
                if packet_type == TYPE_RPC && payload.len() >= 2 {
                    let cmd = payload[0];
                    let rpc_len = payload[1] as usize;
                    if payload.len() >= 2 + rpc_len {
                        let cmd_data = payload[2..2 + rpc_len].to_vec();
                        return ParseResult::RpcCommand { cmd, data: cmd_data };
                    }
                }
            }
        }
        
        ParseResult::None
    }
}

fn uart_write_all(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, mut data: &[u8]) {
    while !data.is_empty() {
        match uart.write(data) {
            Ok(0) | Err(_) => break,
            Ok(n) => data = &data[n..],
        }
    }
}

fn send_improv_byte(
    uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>,
    packet_type: u8,
    value: u8,
) {
    let mut data = [0u8; 11];
    data[0..6].copy_from_slice(b"IMPROV");
    data[6] = 1;
    data[7] = packet_type;
    data[8] = 1;
    data[9] = value;

    let mut checksum = 0u8;
    for &b in &data[0..10] {
        checksum = checksum.wrapping_add(b);
    }
    data[10] = checksum;
    uart_write_all(uart, &data);
}

fn send_state(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, state: ImprovState) {
    send_improv_byte(uart, TYPE_CURRENT_STATE, state as u8);
}

fn send_error(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, error: ImprovError) {
    send_improv_byte(uart, TYPE_ERROR_STATE, error as u8);
}

fn build_rpc_payload(cmd: u8, items: &[&str]) -> alloc::vec::Vec<u8> {
    let mut payload = alloc::vec::Vec::new();
    payload.push(cmd);
    payload.push(0);

    let mut total_len = 0u8;
    for item in items {
        let bytes = item.as_bytes();
        let len = bytes.len().min(255) as u8;
        if usize::from(total_len) + 1 + usize::from(len) > 240 {
            break;
        }
        payload.push(len);
        payload.extend_from_slice(&bytes[..usize::from(len)]);
        total_len = total_len.saturating_add(len).saturating_add(1);
    }

    payload[1] = total_len;
    payload
}

fn send_rpc_response(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, cmd: u8, items: &[&str]) {
    let payload = build_rpc_payload(cmd, items);

    let mut header = [0u8; 9];
    header[0..6].copy_from_slice(b"IMPROV");
    header[6] = 1;
    header[7] = TYPE_RPC_RESPONSE;
    header[8] = payload.len() as u8;

    let mut full_packet = alloc::vec::Vec::new();
    full_packet.extend_from_slice(&header);
    full_packet.extend_from_slice(&payload);

    let mut checksum = 0u8;
    for &b in &full_packet {
        checksum = checksum.wrapping_add(b);
    }
    full_packet.push(checksum);

    uart_write_all(uart, &full_packet);
}

fn parse_wifi_settings(data: &[u8]) -> Option<(alloc::string::String, alloc::string::String)> {
    if data.len() < 2 {
        return None;
    }
    let ssid_len = data[0] as usize;
    if data.len() < 1 + ssid_len + 1 {
        return None;
    }
    let ssid_start = 1;
    let ssid_end = ssid_start + ssid_len;
    let ssid_bytes = &data[ssid_start..ssid_end];
    let ssid = alloc::string::String::from_utf8(ssid_bytes.to_vec()).ok()?;
    
    let pass_len = data[ssid_end] as usize;
    if data.len() < ssid_end + 1 + pass_len {
        return None;
    }
    let pass_start = ssid_end + 1;
    let pass_end = pass_start + pass_len;
    let pass_bytes = &data[pass_start..pass_end];
    let password = alloc::string::String::from_utf8(pass_bytes.to_vec()).ok()?;
    
    Some((ssid, password))
}

const STATION_DHCP_TIMEOUT: Duration = Duration::from_secs(20);
const HTTP_SOCKET_COUNT: usize = 3;

fn current_uptime_ms() -> u64 {
    HalInstant::now().duration_since_epoch().as_millis()
}

fn smoltcp_now() -> Instant {
    Instant::from_millis(current_uptime_ms() as i64)
}

fn create_http_socket<'a>() -> tcp::Socket<'a> {
    let rx_buf = tcp::SocketBuffer::new(alloc::vec![0; 16384]);
    let tx_buf = tcp::SocketBuffer::new(alloc::vec![0; 4096]);
    tcp::Socket::new(rx_buf, tx_buf)
}

fn add_http_sockets(http_server: &mut http::HttpServer, sockets: &mut SocketSet<'_>) {
    http_server.clear_sockets();
    for _ in 0..HTTP_SOCKET_COUNT {
        let handle = sockets.add(create_http_socket());
        http_server.add_socket(handle);
    }
}

fn create_dhcp_server_socket<'a>() -> udp::Socket<'a> {
    let rx_buf = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
    let tx_buf = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
    let mut dhcp_socket = udp::Socket::new(rx_buf, tx_buf);
    let _ = dhcp_socket.bind(67);
    dhcp_socket
}

fn create_dns_server_socket<'a>() -> udp::Socket<'a> {
    let rx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
    let tx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
    let mut dns_socket = udp::Socket::new(rx_buffer, tx_buffer);
    let _ = dns_socket.bind(53);
    dns_socket
}

pub enum WebState {
    AccessPoint,
    Station {
        ssid: alloc::string::String,
        ip: alloc::string::String,
        dhcp_client_handle: smoltcp::iface::SocketHandle,
        connected: bool,
        started_at: HalInstant,
        improv_pending: bool,
    },
}

pub struct WebManager<'a> {
    controller: WifiController<'a>,
    station_device: esp_radio::wifi::Interface<'a>,
    ap_device: esp_radio::wifi::Interface<'a>,
    state: WebState,
    iface: Interface,
    sockets: SocketSet<'a>,
    dhcp_server: dhcp::DhcpServer,
    dns_server: dns::DnsServer,
    http_server: http::HttpServer,
    improv_parser: ImprovParser,
    improv_state: ImprovState,
}

impl<'a> WebManager<'a> {
    pub fn new(
        wifi: esp_hal::peripherals::WIFI<'a>,
    ) -> Result<Self, esp_radio::wifi::WifiError> {
        let (mut controller, interfaces) =
            esp_radio::wifi::new(wifi, esp_radio::wifi::ControllerConfig::default())?;
        let station_device = interfaces.station;
        let mut ap_device = interfaces.access_point;
        
        controller.set_config(&WifiConfig::AccessPoint(
            AccessPointConfig::default().with_ssid("Pala-One")
        ))?;

        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            ap_device.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut ap_device };
        let mut iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::new(192, 168, 71, 1), 24)));
        });

        let mut sockets = SocketSet::new(alloc::vec![]);

        let mut dhcp_server = dhcp::DhcpServer::new();
        dhcp_server.socket_handle = sockets.add(create_dhcp_server_socket());

        let mut dns_server = dns::DnsServer::new();
        dns_server.socket_handle = sockets.add(create_dns_server_socket());

        let mut http_server = http::HttpServer::new();
        add_http_sockets(&mut http_server, &mut sockets);

        Ok(Self {
            controller,
            station_device,
            ap_device,
            state: WebState::AccessPoint,
            iface,
            sockets,
            dhcp_server,
            dns_server,
            http_server,
            improv_parser: ImprovParser::new(),
            improv_state: ImprovState::Authorized,
        })
    }

    pub fn setup_ap(&mut self, uart: Option<&mut esp_hal::uart::Uart<'_, esp_hal::Blocking>>) {
        let _ = self.controller.set_config(&WifiConfig::AccessPoint(
            AccessPointConfig::default().with_ssid("Pala-One")
        ));

        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            self.ap_device.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut self.ap_device };
        let mut iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::new(192, 168, 71, 1), 24)));
        });

        let mut sockets = SocketSet::new(alloc::vec![]);
        self.dhcp_server.socket_handle = sockets.add(create_dhcp_server_socket());
        self.dns_server.socket_handle = sockets.add(create_dns_server_socket());
        add_http_sockets(&mut self.http_server, &mut sockets);

        self.iface = iface;
        self.sockets = sockets;
        self.state = WebState::AccessPoint;
        self.improv_state = ImprovState::Authorized;
        if let Some(u) = uart {
            send_state(u, self.improv_state);
        }
    }

    pub async fn setup_station(&mut self, ssid: &str, password: &str) -> Result<(), ()> {
        let sta_cfg = if password.is_empty() {
            StationConfig::default()
                .with_ssid(ssid)
                .with_auth_method(AuthenticationMethod::None)
        } else {
            StationConfig::default()
                .with_ssid(ssid)
                .with_password(password.into())
        };
        self.controller
            .set_config(&WifiConfig::Station(sta_cfg))
            .map_err(|_| ())?;
        
        match embassy_futures::select::select(
            self.controller.connect_async(),
            embassy_time::Timer::after(embassy_time::Duration::from_secs(15)),
        )
        .await
        {
            embassy_futures::select::Either::First(res) => {
                res.map(|_| ()).map_err(|_| ())?;
            }
            embassy_futures::select::Either::Second(()) => {
                let _ = self.controller.disconnect_async().await;
                return Err(());
            }
        }
        
        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            self.station_device.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut self.station_device };
        let iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
        
        let mut sockets = SocketSet::new(alloc::vec![]);
        
        let dhcp_socket = smoltcp::socket::dhcpv4::Socket::new();
        let dhcp_client_handle = sockets.add(dhcp_socket);
        add_http_sockets(&mut self.http_server, &mut sockets);
        
        self.iface = iface;
        self.sockets = sockets;
        self.state = WebState::Station {
            ssid: alloc::string::String::from(ssid),
            ip: alloc::string::String::new(),
            dhcp_client_handle,
            connected: false,
            started_at: HalInstant::now(),
            improv_pending: false,
        };
        
        Ok(())
    }

    pub async fn poll(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        uart: Option<&mut esp_hal::uart::Uart<'_, esp_hal::Blocking>>,
    ) {
        let now_ms = current_uptime_ms();
        let timestamp = Instant::from_millis(now_ms as i64);

        let mut fallback_to_ap = false;
        let mut uart = uart;

        match &mut self.state {
            WebState::AccessPoint => {
                let mut smoltcp_device = SmoltcpDevice {
                    interface: &mut self.ap_device,
                };
                self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                self.dhcp_server.process(&mut self.sockets);
                self.dns_server.process(&mut self.sockets);
                self.http_server.process(&mut self.sockets, fs, now_ms);
                if self.http_server.is_busy() || self.http_server.had_activity {
                    self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                }
                
                if let Some(u) = uart.as_deref_mut() {
                    self.poll_improv(u, fs).await;
                }
            }
            WebState::Station { ssid: _, ip, dhcp_client_handle, connected, started_at, improv_pending } => {
                let mut smoltcp_device = SmoltcpDevice {
                    interface: &mut self.station_device,
                };
                self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);

                let dhcp_event = {
                    let dhcp_socket = self.sockets.get_mut::<smoltcp::socket::dhcpv4::Socket>(*dhcp_client_handle);
                    dhcp_socket.poll()
                };
                if let Some(event) = dhcp_event {
                    match event {
                        smoltcp::socket::dhcpv4::Event::Configured(config) => {
                            self.iface.update_ip_addrs(|addrs| {
                                addrs.clear();
                                let _ = addrs.push(IpCidr::Ipv4(config.address));
                            });
                            if let Some(router) = config.router {
                                let _ = self.iface.routes_mut().add_default_ipv4_route(router);
                            }
                            let addr = config.address.address();
                            let octets = addr.octets();
                            *ip = alloc::format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]);
                            *connected = true;

                            if *improv_pending {
                                *improv_pending = false;
                                if let Some(u) = uart.as_deref_mut() {
                                    send_error(u, ImprovError::NoError);
                                    self.improv_state = ImprovState::Provisioned;
                                    send_state(u, self.improv_state);
                                    let local_url = alloc::format!("http://{ip}");
                                    send_rpc_response(u, CMD_WIFI_SETTINGS, &[&local_url]);
                                }
                            }
                        }
                        smoltcp::socket::dhcpv4::Event::Deconfigured => {
                            #[allow(clippy::redundant_closure_for_method_calls)]
                            self.iface.update_ip_addrs(|addrs| addrs.clear());
                            self.iface.routes_mut().remove_default_ipv4_route();
                            *connected = false;
                            ip.clear();
                            *started_at = HalInstant::now();
                        }
                    }
                } else if !*connected && started_at.elapsed() >= STATION_DHCP_TIMEOUT {
                    if *improv_pending {
                        *improv_pending = false;
                        if let Some(u) = uart.as_deref_mut() {
                            send_error(u, ImprovError::UnableToConnect);
                        }
                    }
                    fallback_to_ap = true;
                }

                if *connected {
                    self.http_server.process(&mut self.sockets, fs, now_ms);
                    if self.http_server.is_busy() || self.http_server.had_activity {
                        self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                    }
                }
            }
        }

        if fallback_to_ap {
            self.setup_ap(uart);
        }
    }

    pub async fn poll_improv(
        &mut self,
        uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) {
        while uart.read_ready() {
            let mut byte_buf = [0u8; 1];
            if let Ok(1) = uart.read(&mut byte_buf) {
                let b = byte_buf[0];
                match self.improv_parser.feed(b) {
                    ParseResult::RpcCommand { cmd, data } => {
                        match cmd {
                            CMD_GET_CURRENT_STATE => {
                                send_state(uart, self.improv_state);
                            }
                            CMD_GET_DEVICE_INFO => {
                                send_rpc_response(uart, CMD_GET_DEVICE_INFO, &[
                                    "pala-one",
                                    env!("CARGO_PKG_VERSION"),
                                    "ESP32-S3",
                                    "Pala One E-Reader"
                                ]);
                            }
                            CMD_WIFI_SETTINGS => {
                                if let Some((ssid, password)) = parse_wifi_settings(&data) {
                                    self.improv_state = ImprovState::Provisioning;
                                    send_state(uart, self.improv_state);
                                    
                                    crate::settings::save_wifi_credentials(fs, &ssid, &password);
                                    
                                    if let Ok(()) = self.setup_station(&ssid, &password).await {
                                        if let WebState::Station { improv_pending, .. } = &mut self.state {
                                            *improv_pending = true;
                                        }
                                        // Break out of UART loop while station DHCP completes asynchronously in poll()
                                        break;
                                    }
                                    self.improv_state = ImprovState::Authorized;
                                    send_state(uart, self.improv_state);
                                    send_error(uart, ImprovError::UnableToConnect);
                                    self.setup_ap(Some(uart));
                                    break;
                                }
                                send_error(uart, ImprovError::InvalidRpc);
                            }
                            CMD_GET_WIFI_NETWORKS => {
                                send_rpc_response(uart, CMD_GET_WIFI_NETWORKS, &[]);
                            }
                            _ => {
                                send_error(uart, ImprovError::UnknownCommand);
                            }
                        }
                    }
                    ParseResult::InvalidChecksum => {
                        send_error(uart, ImprovError::InvalidRpc);
                    }
                    ParseResult::None => {}
                }
            }
        }
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.http_server.is_busy()
    }

    pub fn take_activity(&mut self) -> bool {
        let act = self.http_server.had_activity;
        self.http_server.had_activity = false;
        act
    }

    #[must_use]
    pub fn get_status(&self) -> (Option<alloc::string::String>, Option<alloc::string::String>, bool, Option<&'static str>) {
        match &self.state {
            WebState::AccessPoint => {
                let state_str = match self.improv_state {
                    ImprovState::AwaitingAuthorization => "AwaitingAuth",
                    ImprovState::Authorized => "Authorized",
                    ImprovState::Provisioning => "Provisioning",
                    ImprovState::Provisioned => "Provisioned",
                };
                (None, None, true, Some(state_str))
            }
            WebState::Station { ssid, ip, connected, .. } => {
                if *connected {
                    (Some(ssid.clone()), Some(ip.clone()), false, None)
                } else {
                    (Some(ssid.clone()), None, false, None)
                }
            }
        }
    }
}

pub struct SmoltcpDevice<'a, 'd> {
    pub interface: &'a mut esp_radio::wifi::Interface<'d>,
}

impl smoltcp::phy::Device for SmoltcpDevice<'_, '_> {
    type RxToken<'b> = RxWrapper where Self: 'b;
    type TxToken<'b> = TxWrapper where Self: 'b;
    
    fn receive(&mut self, _timestamp: smoltcp::time::Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        self.interface.receive().map(|(rx, tx)| (RxWrapper(rx), TxWrapper(tx)))
    }
    
    fn transmit(&mut self, _timestamp: smoltcp::time::Instant) -> Option<Self::TxToken<'_>> {
        self.interface.transmit().map(TxWrapper)
    }
    
    fn capabilities(&self) -> smoltcp::phy::DeviceCapabilities {
        let mut caps = smoltcp::phy::DeviceCapabilities::default();
        caps.max_transmission_unit = 1492;
        caps.medium = smoltcp::phy::Medium::Ethernet;
        caps
    }
}

pub struct RxWrapper(esp_radio::wifi::WifiRxToken);
impl smoltcp::phy::RxToken for RxWrapper {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        self.0.consume_token(|buf| f(buf))
    }
}

pub struct TxWrapper(esp_radio::wifi::WifiTxToken);
impl smoltcp::phy::TxToken for TxWrapper {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        self.0.consume_token(len, f)
    }
}

