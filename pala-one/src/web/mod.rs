pub mod dhcp;
pub mod http;

use esp_radio::wifi::{
    ap::AccessPointConfig, sta::StationConfig, Config as WifiConfig, WifiController,
};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{IpCidr, Ipv4Address, Ipv4Cidr, HardwareAddress};
use embedded_hal::delay::DelayNs;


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
            self.position = 0;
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
                
                if packet_type == TYPE_RPC {
                    if payload.len() >= 2 {
                        let cmd = payload[0];
                        let cmd_data = payload[2..].to_vec();
                        return ParseResult::RpcCommand { cmd, data: cmd_data };
                    }
                }
            }
        }
        
        ParseResult::None
    }
}

fn send_state(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, state: ImprovState) {
    let mut data = [0u8; 11];
    data[0..6].copy_from_slice(b"IMPROV");
    data[6] = 1;
    data[7] = TYPE_CURRENT_STATE;
    data[8] = 1;
    data[9] = state as u8;
    
    let mut checksum = 0u8;
    for &b in &data[0..10] {
        checksum = checksum.wrapping_add(b);
    }
    data[10] = checksum;
    let _ = uart.write(&data);
}

fn send_error(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, error: ImprovError) {
    let mut data = [0u8; 11];
    data[0..6].copy_from_slice(b"IMPROV");
    data[6] = 1;
    data[7] = TYPE_ERROR_STATE;
    data[8] = 1;
    data[9] = error as u8;
    
    let mut checksum = 0u8;
    for &b in &data[0..10] {
        checksum = checksum.wrapping_add(b);
    }
    data[10] = checksum;
    let _ = uart.write(&data);
}

fn build_rpc_payload(cmd: u8, items: &[&str]) -> alloc::vec::Vec<u8> {
    let mut payload = alloc::vec::Vec::new();
    payload.push(cmd);
    payload.push(0); 
    
    let mut total_len = 0u8;
    for item in items {
        let bytes = item.as_bytes();
        let len = bytes.len() as u8;
        payload.push(len);
        payload.extend_from_slice(bytes);
        total_len += len + 1;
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
    
    let _ = uart.write(&full_packet);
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

pub enum WebState {
    AccessPoint,
    Station {
        ssid: alloc::string::String,
        ip: alloc::string::String,
        dhcp_client_handle: smoltcp::iface::SocketHandle,
        connected: bool,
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
    http_server: http::HttpServer,
    improv_parser: ImprovParser,
    improv_state: ImprovState,
}

impl<'a> WebManager<'a> {
    pub fn new(
        wifi: esp_hal::peripherals::WIFI<'a>,
    ) -> Result<Self, esp_radio::wifi::WifiError> {
        let (mut controller, interfaces) = esp_radio::wifi::new(wifi, Default::default()).unwrap();
        let station_device = interfaces.station;
        let mut ap_device = interfaces.access_point;
        
        controller.set_config(&WifiConfig::AccessPoint(
            AccessPointConfig::default().with_ssid("Pala-One")
        )).unwrap();

        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            ap_device.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut ap_device };
        let mut iface = Interface::new(config, &mut smoltcp_device, Instant::from_millis(0));
        iface.update_ip_addrs(|addrs| {
            addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::new(192, 168, 71, 1), 24))).unwrap();
        });

        let mut sockets = SocketSet::new(alloc::vec![]);

        let mut dhcp_server = dhcp::DhcpServer::new();
        let dhcp_rx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
        let dhcp_tx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
        let mut dhcp_socket = udp::Socket::new(dhcp_rx_buffer, dhcp_tx_buffer);
        dhcp_socket.bind(67).unwrap();
        dhcp_server.socket_handle = sockets.add(dhcp_socket);

        let mut http_server = http::HttpServer::new();
        let http_rx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 32768]);
        let http_tx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 8192]);
        let http_socket = tcp::Socket::new(http_rx_buffer, http_tx_buffer);
        http_server.socket_handle = sockets.add(http_socket);

        Ok(Self {
            controller,
            station_device,
            ap_device,
            state: WebState::AccessPoint,
            iface,
            sockets,
            dhcp_server,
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
        let mut iface = Interface::new(config, &mut smoltcp_device, Instant::from_millis(0));
        iface.update_ip_addrs(|addrs| {
            addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::new(192, 168, 71, 1), 24))).unwrap();
        });

        let mut sockets = SocketSet::new(alloc::vec![]);

        let dhcp_rx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
        let dhcp_tx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
        let mut dhcp_socket = udp::Socket::new(dhcp_rx_buffer, dhcp_tx_buffer);
        let _ = dhcp_socket.bind(67);
        self.dhcp_server.socket_handle = sockets.add(dhcp_socket);

        let http_rx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 32768]);
        let http_tx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 8192]);
        let http_socket = tcp::Socket::new(http_rx_buffer, http_tx_buffer);
        self.http_server.socket_handle = sockets.add(http_socket);

        self.iface = iface;
        self.sockets = sockets;
        self.state = WebState::AccessPoint;
        self.improv_state = ImprovState::Authorized;
        if let Some(u) = uart {
            send_state(u, self.improv_state);
        }
    }

    pub async fn setup_station(&mut self, ssid: &str, password: &str) -> Result<(), esp_radio::wifi::WifiError> {
        self.controller.set_config(&WifiConfig::Station(
            StationConfig::default()
                .with_ssid(ssid)
                .with_password(password.try_into().unwrap())
        ))?;
        
        self.controller.connect_async().await?;
        
        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            self.station_device.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut self.station_device };
        let iface = Interface::new(config, &mut smoltcp_device, Instant::from_millis(0));
        
        let mut sockets = SocketSet::new(alloc::vec![]);
        
        let dhcp_socket = smoltcp::socket::dhcpv4::Socket::new();
        let dhcp_client_handle = sockets.add(dhcp_socket);
        
        let http_rx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 32768]);
        let http_tx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 8192]);
        let http_socket = tcp::Socket::new(http_rx_buffer, http_tx_buffer);
        self.http_server.socket_handle = sockets.add(http_socket);
        
        self.iface = iface;
        self.sockets = sockets;
        self.state = WebState::Station {
            ssid: alloc::string::String::from(ssid),
            ip: alloc::string::String::new(),
            dhcp_client_handle,
            connected: false,
        };
        
        Ok(())
    }

    pub async fn poll(
        &mut self,
        timestamp_ms: u64,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        uart: Option<&mut esp_hal::uart::Uart<'_, esp_hal::Blocking>>,
    ) {
        let timestamp = smoltcp::time::Instant::from_millis(timestamp_ms as i64);

        match &mut self.state {
            WebState::AccessPoint => {
                let mut smoltcp_device = SmoltcpDevice {
                    interface: &mut self.ap_device,
                };
                self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                self.dhcp_server.process(&mut self.sockets);
                self.http_server.process(&mut self.sockets, fs);
                
                if let Some(u) = uart {
                    self.poll_improv(u, fs).await;
                }
            }
            WebState::Station { ssid: _, ip, dhcp_client_handle, connected } => {
                let mut smoltcp_device = SmoltcpDevice {
                    interface: &mut self.station_device,
                };
                self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                
                if !*connected {
                    let dhcp_socket = self.sockets.get_mut::<smoltcp::socket::dhcpv4::Socket>(*dhcp_client_handle);
                    if let Some(event) = dhcp_socket.poll() {
                        match event {
                            smoltcp::socket::dhcpv4::Event::Configured(config) => {
                                self.iface.update_ip_addrs(|addrs| {
                                    addrs.push(IpCidr::Ipv4(config.address)).unwrap();
                                });
                                if let Some(router) = config.router {
                                    self.iface.routes_mut().add_default_ipv4_route(router).unwrap();
                                }
                                let addr = config.address.address();
                                let octets = addr.octets();
                                *ip = alloc::format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]);
                                *connected = true;
                            }
                            smoltcp::socket::dhcpv4::Event::Deconfigured => {
                                *connected = false;
                                ip.clear();
                            }
                        }
                    }
                } else {
                    self.http_server.process(&mut self.sockets, fs);
                }
            }
        }
    }

    pub async fn poll_improv(
        &mut self,
        uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) {
        if uart.read_ready() {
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
                                    "1.0.0",
                                    "ESP32-S3",
                                    "Pala One E-Reader"
                                ]);
                            }
                            CMD_WIFI_SETTINGS => {
                                if let Some((ssid, password)) = parse_wifi_settings(&data) {
                                    self.improv_state = ImprovState::Provisioning;
                                    send_state(uart, self.improv_state);
                                    
                                    crate::settings::save_wifi_credentials(fs, &ssid, &password);
                                    
                                    match self.setup_station(&ssid, &password).await {
                                        Ok(_) => {
                                            let mut ip_str = alloc::string::String::new();
                                            let mut connected = false;
                                            let conn_start = esp_hal::time::Instant::now();
                                            let mut delay = esp_hal::delay::Delay::new();
                                            let dhcp_client_handle = match &self.state {
                                                WebState::Station { dhcp_client_handle, .. } => *dhcp_client_handle,
                                                _ => unreachable!(),
                                            };
                                            
                                            while conn_start.elapsed() < esp_hal::time::Duration::from_secs(15) {
                                                let elapsed_ms = esp_hal::time::Instant::now().duration_since_epoch().as_millis() as i64;
                                                let timestamp = smoltcp::time::Instant::from_millis(elapsed_ms);
                                                
                                                let mut smoltcp_device = SmoltcpDevice {
                                                    interface: &mut self.station_device,
                                                };
                                                self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                                                
                                                let dhcp_socket = self.sockets.get_mut::<smoltcp::socket::dhcpv4::Socket>(dhcp_client_handle);
                                                if let Some(event) = dhcp_socket.poll() {
                                                    match event {
                                                        smoltcp::socket::dhcpv4::Event::Configured(config) => {
                                                            self.iface.update_ip_addrs(|addrs| {
                                                                addrs.push(IpCidr::Ipv4(config.address)).unwrap();
                                                            });
                                                            if let Some(router) = config.router {
                                                                self.iface.routes_mut().add_default_ipv4_route(router).unwrap();
                                                            }
                                                            let addr = config.address.address();
                                                            let octets = addr.octets();
                                                            ip_str = alloc::format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]);
                                                            connected = true;
                                                            break;
                                                        }
                                                        smoltcp::socket::dhcpv4::Event::Deconfigured => {}
                                                    }
                                                }
                                                delay.delay_ms(10);
                                            }
                                            
                                            if connected {
                                                send_error(uart, ImprovError::NoError);
                                                self.improv_state = ImprovState::Provisioned;
                                                send_state(uart, self.improv_state);
                                                
                                                let local_url = alloc::format!("http://{}", ip_str);
                                                send_rpc_response(uart, CMD_WIFI_SETTINGS, &[&local_url]);
                                                
                                                self.state = WebState::Station {
                                                    ssid: ssid.clone(),
                                                    ip: ip_str,
                                                    dhcp_client_handle,
                                                    connected: true,
                                                };
                                            } else {
                                                self.improv_state = ImprovState::Authorized;
                                                send_state(uart, self.improv_state);
                                                send_error(uart, ImprovError::UnableToConnect);
                                                self.setup_ap(Some(uart));
                                            }
                                        }
                                        Err(_) => {
                                            self.improv_state = ImprovState::Authorized;
                                            send_state(uart, self.improv_state);
                                            send_error(uart, ImprovError::UnableToConnect);
                                            self.setup_ap(Some(uart));
                                        }
                                    }
                                } else {
                                    send_error(uart, ImprovError::InvalidRpc);
                                }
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

impl<'a, 'd> smoltcp::phy::Device for SmoltcpDevice<'a, 'd> {
    type RxToken<'b> = RxWrapper where Self: 'b;
    type TxToken<'b> = TxWrapper where Self: 'b;
    
    fn receive(&mut self, _timestamp: smoltcp::time::Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        self.interface.receive().map(|(rx, tx)| (RxWrapper(rx), TxWrapper(tx)))
    }
    
    fn transmit(&mut self, _timestamp: smoltcp::time::Instant) -> Option<Self::TxToken<'_>> {
        self.interface.transmit().map(|tx| TxWrapper(tx))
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

