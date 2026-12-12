//! Wireless networking, captive-portal services, and Improv Wi-Fi Serial provisioning.
//!
//! [`WebManager`] coordinates two mutually exclusive Wi-Fi modes:
//! - **Access Point (`Pala-One`)**: Runs a DHCP server (UDP port 67), a captive-portal
//!   DNS responder (UDP port 53) that resolves all queries to `192.168.71.1`, an HTTP
//!   portal (TCP port 80), and an Improv Serial parser over `UART0`.
//! - **Station**: Connects to saved Wi-Fi credentials with a cooperative 15-second
//!   association timeout and a non-blocking 20-second DHCP timeout, automatically falling
//!   back to AP mode on failure.

mod dhcp;
mod dns;
mod http;
mod mdns;

use esp_radio::wifi::{
    AuthenticationMethod, AuthenticationMethodConfig, Config as WifiConfig, ConnectionError,
    DisconnectReason, Password, Ssid, WifiController, WifiError,
    ap::AccessPointConfig,
    scan::ScanConfig,
    sta::{ScanMethod, StationConfig},
};
use pala_core::improv::{
    CMD_GET_CURRENT_STATE, CMD_GET_DEVICE_INFO, CMD_GET_WIFI_NETWORKS, CMD_WIFI_SETTINGS,
    ImprovError, ImprovParser, ImprovState, ParseResult, encode_error_packet,
    encode_rpc_response, encode_state_packet, parse_wifi_settings,
};
use pala_core::mdns::{MDNS_MULTICAST_IPV4, MDNS_PORT};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{IpCidr, Ipv4Address, Ipv4Cidr, HardwareAddress};
use esp_hal::time::{Duration, Instant as HalInstant};

fn uart_write_all(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, mut data: &[u8]) {
    while !data.is_empty() {
        match uart.write(data) {
            Ok(0) | Err(_) => break,
            Ok(n) => data = &data[n..],
        }
    }
}

fn send_state(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, state: ImprovState) {
    let pkt = encode_state_packet(state);
    uart_write_all(uart, &pkt);
}

fn send_error(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, error: ImprovError) {
    let pkt = encode_error_packet(error);
    uart_write_all(uart, &pkt);
}

fn send_rpc_response(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>, cmd: u8, items: &[&str]) {
    let pkt = encode_rpc_response(cmd, items);
    uart_write_all(uart, &pkt);
}

fn send_device_info(uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>) {
    send_rpc_response(
        uart,
        CMD_GET_DEVICE_INFO,
        &["pala-one", env!("CARGO_PKG_VERSION"), "ESP32-S3", "Pala One E-Reader"],
    );
}

fn send_wifi_networks_rpc(
    uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>,
    networks: &[(alloc::string::String, i8, bool)],
) {
    for (ssid, rssi, auth) in networks {
        let rssi_str = alloc::format!("{rssi}");
        let auth_str = if *auth { "YES" } else { "NO" };
        send_rpc_response(uart, CMD_GET_WIFI_NETWORKS, &[ssid, &rssi_str, auth_str]);
    }
    send_rpc_response(uart, CMD_GET_WIFI_NETWORKS, &[]);
}

const STATION_DHCP_TIMEOUT: Duration = Duration::from_secs(20);
const HTTP_SOCKET_COUNT: usize = 3;
const AP_IPV4_OCTETS: [u8; 4] = [192, 168, 71, 1];
const MDNS_GROUP: Ipv4Address = Ipv4Address::new(
    MDNS_MULTICAST_IPV4[0],
    MDNS_MULTICAST_IPV4[1],
    MDNS_MULTICAST_IPV4[2],
    MDNS_MULTICAST_IPV4[3],
);
// Cap Wi-Fi TX power to 11 dBm (44 * 0.25 dBm) to avoid LiPo rail sag on battery while maintaining indoor range.
const WIFI_MAX_TX_POWER_QDBM: i8 = 44;

fn wifi_error_label(err: WifiError) -> &'static str {
    match err {
        WifiError::InvalidSsid => "Invalid SSID",
        WifiError::InvalidPassword => "Invalid pass",
        _ => "WiFi error",
    }
}

fn connection_error_label(err: &ConnectionError) -> &'static str {
    match err {
        ConnectionError::Failed(info) => match info.reason {
            DisconnectReason::NoAccessPointFound => "No AP found",
            DisconnectReason::AuthenticationExpired | DisconnectReason::AuthenticationFailed => {
                "Auth failed"
            }
            DisconnectReason::AssociationFailed => "Assoc failed",
            DisconnectReason::FourWayHandshakeTimeout | DisconnectReason::HandshakeTimeout => {
                "Handshake timeout"
            }
            DisconnectReason::BeaconTimeout => "Beacon timeout",
            DisconnectReason::ConnectionFailed => "Connect failed",
            DisconnectReason::NoAccessPointFoundWithCompatibleSecurity
            | DisconnectReason::NoAccessPointFoundInAuthmodeThreshold => "Security mismatch",
            DisconnectReason::NoAccessPointFoundInRssiThreshold => "Weak signal",
            _ => "Disconnected",
        },
        ConnectionError::WifiError(e) => wifi_error_label(*e),
        _ => "WiFi error",
    }
}

fn build_station_config(ssid: &str, password: &str) -> Result<StationConfig, WifiError> {
    let ssid = Ssid::try_from(ssid)?;
    let auth = if password.is_empty() {
        AuthenticationMethodConfig::Open
    } else {
        AuthenticationMethodConfig::Wpa2Personal(Password::try_from(password)?)
    };
    Ok(StationConfig::default()
        .with_ssid(ssid)
        .with_scan_method(ScanMethod::AllChannels)
        .with_failure_retry_cnt(3)
        .with_authentication(auth))
}

async fn connect_controller_station(
    controller: &mut WifiController<'_>,
) -> Result<(), &'static str> {
    let deadline = embassy_time::Instant::now() + embassy_time::Duration::from_secs(16);
    let mut last_err = "Connect timeout";
    loop {
        let Some(remaining) = deadline.checked_duration_since(embassy_time::Instant::now()) else {
            return Err(last_err);
        };
        if remaining.as_millis() == 0 {
            return Err(last_err);
        }
        match embassy_futures::select::select(
            controller.connect_async(),
            embassy_time::Timer::after(remaining),
        )
        .await
        {
            embassy_futures::select::Either::First(Ok(_)) => return Ok(()),
            embassy_futures::select::Either::First(Err(err)) => {
                last_err = connection_error_label(&err);
                if !matches!(err, ConnectionError::Failed(_)) {
                    return Err(last_err);
                }
            }
            embassy_futures::select::Either::Second(()) => {
                return Err(last_err);
            }
        }
        let Some(rem) = deadline.checked_duration_since(embassy_time::Instant::now()) else {
            return Err(last_err);
        };
        if rem.as_millis() == 0 {
            return Err(last_err);
        }
        let backoff = core::cmp::min(rem, embassy_time::Duration::from_millis(300));
        embassy_time::Timer::after(backoff).await;
    }
}

fn current_uptime_ms() -> u64 {
    HalInstant::now().duration_since_epoch().as_millis()
}

fn smoltcp_now() -> Instant {
    Instant::from_millis(current_uptime_ms() as i64)
}

fn create_http_socket<'a>() -> tcp::Socket<'a> {
    let rx_buf = tcp::SocketBuffer::new(alloc::vec![0; 8192]);
    let tx_buf = tcp::SocketBuffer::new(alloc::vec![0; 4096]);
    tcp::Socket::new(rx_buf, tx_buf)
}

fn add_http_sockets(
    http_server: &mut http::HttpServer,
    sockets: &mut SocketSet<'_>,
    fs: Option<&mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>>,
) {
    http_server.clear_sockets(fs);
    for _ in 0..HTTP_SOCKET_COUNT {
        let handle = sockets.add(create_http_socket());
        http_server.add_socket(handle);
    }
}

fn create_dhcp_client_socket<'a>() -> smoltcp::socket::dhcpv4::Socket<'a> {
    let mut dhcp_socket = smoltcp::socket::dhcpv4::Socket::new();
    let mut retry = smoltcp::socket::dhcpv4::RetryConfig::default();
    retry.discover_timeout = smoltcp::time::Duration::from_secs(3);
    retry.initial_request_timeout = smoltcp::time::Duration::from_secs(3);
    dhcp_socket.set_retry_config(retry);
    dhcp_socket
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

fn create_mdns_socket<'a>() -> udp::Socket<'a> {
    let rx_buffer = udp::PacketBuffer::new(
        alloc::vec![udp::PacketMetadata::EMPTY; 4],
        alloc::vec![0; 2048],
    );
    let tx_buffer = udp::PacketBuffer::new(
        alloc::vec![udp::PacketMetadata::EMPTY; 2],
        alloc::vec![0; 1024],
    );
    let mut mdns_socket = udp::Socket::new(rx_buffer, tx_buffer);
    let _ = mdns_socket.bind(MDNS_PORT);
    mdns_socket
}

fn ap_sta_wifi_config() -> WifiConfig {
    WifiConfig::AccessPointStation(
        StationConfig::default(),
        AccessPointConfig::default().with_ssid(Ssid::try_from("Pala-One").unwrap_or_default()),
    )
}

fn init_wifi_radio(
    wifi: esp_hal::peripherals::WIFI<'_>,
    initial_config: WifiConfig,
) -> Result<
    (
        WifiController<'_>,
        esp_radio::wifi::Interface,
        esp_radio::wifi::Interface,
    ),
    WifiError,
> {
    // Hand SAR2/SENS clocks and FSM control back to hardware before PHY calibration runs.
    crate::power::release_sar_adc_for_wifi();

    let ctrl_cfg = esp_radio::wifi::ControllerConfig::default()
        .with_initial_config(initial_config)
        .with_rx_queue_size(16)
        .with_tx_queue_size(16)
        .with_dynamic_rx_buf_num(16)
        .with_dynamic_tx_buf_num(16);
    let mut controller = WifiController::new(wifi, ctrl_cfg)?;
    let station = esp_radio::wifi::Interface::try_station().ok_or(WifiError::InUse)?;
    let access_point = esp_radio::wifi::Interface::try_access_point().ok_or(WifiError::InUse)?;
    let _ = controller.set_max_tx_power(WIFI_MAX_TX_POWER_QDBM);
    Ok((controller, station, access_point))
}

fn drain_interface_rx(dev: &mut esp_radio::wifi::Interface) {
    while let Some((rx, _tx)) = dev.receive() {
        rx.consume_token(|_| {});
    }
}

async fn shutdown_wifi_radio(
    mut controller: WifiController<'_>,
    mut station_device: esp_radio::wifi::Interface,
    mut ap_device: Option<esp_radio::wifi::Interface>,
) {
    drain_interface_rx(&mut station_device);
    if let Some(ap) = ap_device.as_mut() {
        drain_interface_rx(ap);
    }
    if controller.is_connected() {
        let _ = embassy_futures::select::select(
            controller.disconnect_async(),
            embassy_time::Timer::after(embassy_time::Duration::from_millis(500)),
        )
        .await;
        embassy_time::Timer::after(embassy_time::Duration::from_millis(50)).await;
    }
    drain_interface_rx(&mut station_device);
    if let Some(ap) = ap_device.as_mut() {
        drain_interface_rx(ap);
    }
    drop(controller);
    // Yield to esp-rtos so delete_marked_tasks() reclaims deleted Wi-Fi task stacks/TCBs.
    embassy_time::Timer::after(embassy_time::Duration::from_millis(50)).await;
    // Re-isolate and force power-down the Wi-Fi domain once the radio task is torn down.
    let rtc_cntl = esp_hal::peripherals::LPWR::regs();
    rtc_cntl
        .dig_iso()
        .modify(|_, w| w.wifi_force_iso().set_bit());
    rtc_cntl
        .dig_pwc()
        .modify(|_, w| w.wifi_force_pd().set_bit());
    crate::power::power_down_sar_adc();
}

async fn scan_controller_networks(
    controller: &mut WifiController<'_>,
) -> alloc::vec::Vec<(alloc::string::String, i8, bool)> {
    let mut results: alloc::vec::Vec<(alloc::string::String, i8, bool)> = alloc::vec::Vec::new();
    let scan_cfg = ScanConfig::default().with_max(10);
    if let embassy_futures::select::Either::First(Ok(aps)) = embassy_futures::select::select(
        controller.scan_async(&scan_cfg),
        embassy_time::Timer::after(embassy_time::Duration::from_secs(6)),
    )
    .await
    {
        for ap in aps {
            let ssid_str = ap.ssid.as_str();
            if ssid_str.is_empty() {
                continue;
            }
            let auth = !matches!(ap.auth_method, Some(AuthenticationMethod::None));
            if let Some(existing) = results.iter_mut().find(|(s, _, _)| s == ssid_str) {
                if ap.signal_strength > existing.1 {
                    existing.1 = ap.signal_strength;
                    existing.2 = auth;
                }
            } else {
                results.push((alloc::string::String::from(ssid_str), ap.signal_strength, auth));
            }
        }
        pala_core::insertion_sort_by(&mut results, |a, b| b.1.cmp(&a.1));
    }
    results
}

enum WebState {
    AccessPoint,
    Station {
        ssid: alloc::string::String,
        ip: alloc::string::String,
        ip_octets: [u8; 4],
        dhcp_client_handle: smoltcp::iface::SocketHandle,
        connected: bool,
        started_at: HalInstant,
        improv_pending_creds: Option<(alloc::string::String, alloc::string::String)>,
    },
}

/// Coordinates Wi-Fi Station/AP networking, DHCP, DNS, mDNS, HTTP portal, and Improv Serial.
pub struct WebManager<'a> {
    controller: WifiController<'a>,
    station_device: esp_radio::wifi::Interface,
    ap_device: esp_radio::wifi::Interface,
    state: WebState,
    iface: Interface,
    sockets: SocketSet<'a>,
    dhcp_server: dhcp::DhcpServer,
    dns_server: dns::DnsServer,
    mdns_server: mdns::MdnsServer,
    http_server: http::HttpServer,
    improv_parser: ImprovParser,
    improv_state: ImprovState,
    last_error: Option<&'static str>,
}

impl<'a> WebManager<'a> {
    /// Initialize the Wi-Fi controller and start either Station or `Pala-One` AP mode.
    pub fn new(
        wifi: esp_hal::peripherals::WIFI<'a>,
        station_creds: Option<(&str, &str)>,
        uart: Option<&mut esp_hal::uart::Uart<'_, esp_hal::Blocking>>,
    ) -> Result<Self, esp_radio::wifi::WifiError> {
        let initial_config = if let Some((ssid, password)) = station_creds {
            WifiConfig::Station(build_station_config(ssid, password)?)
        } else {
            ap_sta_wifi_config()
        };
        let (controller, mut station_device, mut ap_device) = init_wifi_radio(wifi, initial_config)?;

        let mut sockets = SocketSet::new(alloc::vec![]);
        let mut dhcp_server = dhcp::DhcpServer::new();
        let mut dns_server = dns::DnsServer::new();
        let mut mdns_server = mdns::MdnsServer::new();
        let mut http_server = http::HttpServer::new();

        let (iface, state) = if let Some((ssid, _)) = station_creds {
            let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
                station_device.mac_address(),
            )));
            let mut smoltcp_device = SmoltcpDevice {
                interface: &mut station_device,
            };
            let iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
            let dhcp_client_handle = sockets.add(create_dhcp_client_socket());
            mdns_server.socket_handle = Some(sockets.add(create_mdns_socket()));
            add_http_sockets(&mut http_server, &mut sockets, None);
            let state = WebState::Station {
                ssid: alloc::string::String::from(ssid),
                ip: alloc::string::String::new(),
                ip_octets: [0; 4],
                dhcp_client_handle,
                connected: false,
                started_at: HalInstant::now(),
                improv_pending_creds: None,
            };
            (iface, state)
        } else {
            let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
                ap_device.mac_address(),
            )));
            let mut smoltcp_device = SmoltcpDevice {
                interface: &mut ap_device,
            };
            let mut iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
            iface.update_ip_addrs(|addrs| {
                let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(
                    Ipv4Address::new(
                        AP_IPV4_OCTETS[0],
                        AP_IPV4_OCTETS[1],
                        AP_IPV4_OCTETS[2],
                        AP_IPV4_OCTETS[3],
                    ),
                    24,
                )));
            });
            let _ = iface.join_multicast_group(MDNS_GROUP);
            dhcp_server.socket_handle = sockets.add(create_dhcp_server_socket());
            dns_server.socket_handle = sockets.add(create_dns_server_socket());
            mdns_server.socket_handle = Some(sockets.add(create_mdns_socket()));
            add_http_sockets(&mut http_server, &mut sockets, None);
            if let Some(u) = uart {
                send_state(u, ImprovState::Authorized);
            }
            (iface, WebState::AccessPoint)
        };

        Ok(Self {
            controller,
            station_device,
            ap_device,
            state,
            iface,
            sockets,
            dhcp_server,
            dns_server,
            mdns_server,
            http_server,
            improv_parser: ImprovParser::new(),
            improv_state: ImprovState::Authorized,
            last_error: None,
        })
    }

    /// Clear any cached Wi-Fi connection or fallback error label.
    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    fn drain_rx_queues(&mut self) {
        drain_interface_rx(&mut self.station_device);
        drain_interface_rx(&mut self.ap_device);
    }

    /// Switch the wireless interface and `smoltcp` stack to `Pala-One` Access Point mode.
    pub fn setup_ap(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        uart: Option<&mut esp_hal::uart::Uart<'_, esp_hal::Blocking>>,
    ) {
        self.drain_rx_queues();
        let _ = self.controller.set_config(&ap_sta_wifi_config());
        let _ = self.controller.set_max_tx_power(WIFI_MAX_TX_POWER_QDBM);

        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            self.ap_device.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut self.ap_device };
        let mut iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(
                Ipv4Address::new(
                    AP_IPV4_OCTETS[0],
                    AP_IPV4_OCTETS[1],
                    AP_IPV4_OCTETS[2],
                    AP_IPV4_OCTETS[3],
                ),
                24,
            )));
        });
        let _ = iface.join_multicast_group(MDNS_GROUP);

        let mut sockets = SocketSet::new(alloc::vec![]);
        self.dhcp_server.socket_handle = sockets.add(create_dhcp_server_socket());
        self.dns_server.socket_handle = sockets.add(create_dns_server_socket());
        self.mdns_server.socket_handle = Some(sockets.add(create_mdns_socket()));
        self.mdns_server.reset_announcement();
        add_http_sockets(&mut self.http_server, &mut sockets, Some(fs));

        self.iface = iface;
        self.sockets = sockets;
        self.state = WebState::AccessPoint;
        self.improv_state = ImprovState::Authorized;
        if let Some(u) = uart {
            send_state(u, self.improv_state);
        }
    }

    /// Connect to the configured Station Wi-Fi network with cooperative button polling.
    pub async fn connect_station(&mut self) -> Result<(), &'static str> {
        self.last_error = None;
        // Let the esp-radio Wi-Fi task complete StationStart/PHY init before connecting.
        embassy_time::Timer::after(embassy_time::Duration::from_millis(150)).await;
        if let Err(reason) = connect_controller_station(&mut self.controller).await {
            self.last_error = Some(reason);
            return Err(reason);
        }
        if let WebState::Station { started_at, .. } = &mut self.state {
            *started_at = HalInstant::now();
        }
        Ok(())
    }

    async fn setup_station(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        ssid: &str,
        password: &str,
    ) -> Result<(), ()> {
        self.last_error = None;
        self.drain_rx_queues();
        let sta_cfg = match build_station_config(ssid, password) {
            Ok(cfg) => cfg,
            Err(err) => {
                self.last_error = Some(wifi_error_label(err));
                return Err(());
            }
        };
        if let Err(err) = self.controller.set_config(&WifiConfig::Station(sta_cfg)) {
            self.last_error = Some(wifi_error_label(err));
            return Err(());
        }
        let _ = self.controller.set_max_tx_power(WIFI_MAX_TX_POWER_QDBM);

        if let Err(reason) = connect_controller_station(&mut self.controller).await {
            self.last_error = Some(reason);
            return Err(());
        }
        
        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            self.station_device.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut self.station_device };
        let iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
        
        let mut sockets = SocketSet::new(alloc::vec![]);
        
        let dhcp_socket = create_dhcp_client_socket();
        let dhcp_client_handle = sockets.add(dhcp_socket);
        self.mdns_server.socket_handle = Some(sockets.add(create_mdns_socket()));
        self.mdns_server.reset_announcement();
        add_http_sockets(&mut self.http_server, &mut sockets, Some(fs));
        
        self.iface = iface;
        self.sockets = sockets;
        self.state = WebState::Station {
            ssid: alloc::string::String::from(ssid),
            ip: alloc::string::String::new(),
            ip_octets: [0; 4],
            dhcp_client_handle,
            connected: false,
            started_at: HalInstant::now(),
            improv_pending_creds: None,
        };
        
        Ok(())
    }

    /// Poll Ethernet/Wi-Fi packets, DHCP/DNS/mDNS/HTTP services, and Station fallback logic.
    pub async fn poll(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &mut crate::settings::DeviceSettings,
        uart: Option<&mut esp_hal::uart::Uart<'_, esp_hal::Blocking>>,
    ) {
        let now_ms = current_uptime_ms();
        let timestamp = Instant::from_millis(now_ms as i64);

        let mut fallback_reason: Option<&'static str> = None;
        let mut uart = uart;

        match &mut self.state {
            WebState::AccessPoint => {
                let mut smoltcp_device = SmoltcpDevice {
                    interface: &mut self.ap_device,
                };
                self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                self.dhcp_server.process(&mut self.sockets);
                self.dns_server.process(&mut self.sockets);
                self.mdns_server.process(&mut self.sockets, AP_IPV4_OCTETS);
                self.http_server.process(&mut self.sockets, fs, settings, now_ms);
                if self.http_server.is_busy() || self.http_server.had_activity {
                    self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                }
            }
            WebState::Station { ssid: _, ip, ip_octets, dhcp_client_handle, connected, started_at, improv_pending_creds } => {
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
                            let _ = self.iface.join_multicast_group(MDNS_GROUP);
                            self.mdns_server.reset_announcement();
                            let addr = config.address.address();
                            let octets = addr.octets();
                            *ip_octets = octets;
                            *ip = alloc::format!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]);
                            *connected = true;
                            self.improv_state = ImprovState::Provisioned;

                            if let Some((saved_ssid, saved_pass)) = improv_pending_creds.take() {
                                crate::settings::save_wifi_credentials(fs, &saved_ssid, &saved_pass);
                                if let Some(u) = uart.as_deref_mut() {
                                    send_error(u, ImprovError::NoError);
                                    send_state(u, self.improv_state);
                                    let local_url = alloc::format!("http://{ip}");
                                    send_rpc_response(u, CMD_WIFI_SETTINGS, &[&local_url]);
                                }
                            }
                        }
                        smoltcp::socket::dhcpv4::Event::Deconfigured => {
                            let _ = self.iface.leave_multicast_group(MDNS_GROUP);
                            self.mdns_server.reset_announcement();
                            #[allow(clippy::redundant_closure_for_method_calls)]
                            self.iface.update_ip_addrs(|addrs| addrs.clear());
                            self.iface.routes_mut().remove_default_ipv4_route();
                            *connected = false;
                            ip.clear();
                            *ip_octets = [0; 4];
                            *started_at = HalInstant::now();
                            self.improv_state = ImprovState::Authorized;
                        }
                    }
                } else if !self.controller.is_connected() {
                    if improv_pending_creds.take().is_some()
                        && let Some(u) = uart.as_deref_mut()
                    {
                        send_error(u, ImprovError::UnableToConnect);
                    }
                    fallback_reason = Some("Link lost");
                } else if !*connected && started_at.elapsed() >= STATION_DHCP_TIMEOUT {
                    if improv_pending_creds.take().is_some()
                        && let Some(u) = uart.as_deref_mut()
                    {
                        send_error(u, ImprovError::UnableToConnect);
                    }
                    fallback_reason = Some("DHCP timeout");
                }

                if *connected {
                    self.mdns_server.process(&mut self.sockets, *ip_octets);
                    self.http_server.process(&mut self.sockets, fs, settings, now_ms);
                    if self.http_server.is_busy() || self.http_server.had_activity {
                        self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);
                    }
                }
            }
        }

        if let Some(reason) = fallback_reason {
            self.last_error = Some(reason);
            self.setup_ap(fs, uart.as_deref_mut());
        } else if self.http_server.has_pending_wifi_scan() {
            let networks = self.scan_wifi_networks().await;
            let json = pala_core::http_util::format_wifi_scan_json(&networks);
            let done_ms = current_uptime_ms();
            let reply_timestamp = Instant::from_millis(done_ms as i64);
            self.http_server.complete_wifi_scan(&json, done_ms);
            match &mut self.state {
                WebState::AccessPoint => {
                    let mut dev = SmoltcpDevice {
                        interface: &mut self.ap_device,
                    };
                    self.iface.poll(reply_timestamp, &mut dev, &mut self.sockets);
                    self.http_server.process(&mut self.sockets, fs, settings, done_ms);
                    self.iface.poll(reply_timestamp, &mut dev, &mut self.sockets);
                }
                WebState::Station { connected: true, .. } => {
                    let mut dev = SmoltcpDevice {
                        interface: &mut self.station_device,
                    };
                    self.iface.poll(reply_timestamp, &mut dev, &mut self.sockets);
                    self.http_server.process(&mut self.sockets, fs, settings, done_ms);
                    self.iface.poll(reply_timestamp, &mut dev, &mut self.sockets);
                }
                WebState::Station { .. } => {}
            }
        }

        if let Some(u) = uart {
            self.poll_improv(fs, u).await;
        }
    }

    async fn scan_wifi_networks(&mut self) -> alloc::vec::Vec<(alloc::string::String, i8, bool)> {
        if matches!(self.state, WebState::Station { connected: false, .. }) {
            return alloc::vec::Vec::new();
        }
        scan_controller_networks(&mut self.controller).await
    }

    /// Service incoming Improv Wi-Fi Serial frames on `uart` while Upload mode is active.
    pub async fn poll_improv(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>,
    ) {
        while uart.read_ready() {
            let mut byte_buf = [0u8; 1];
            let Ok(1) = uart.read(&mut byte_buf) else {
                break;
            };
            {
                let b = byte_buf[0];
                match self.improv_parser.feed(b) {
                    ParseResult::RpcCommand { cmd, data } => {
                        match cmd {
                            CMD_GET_CURRENT_STATE => {
                                send_state(uart, self.improv_state);
                                if self.improv_state == ImprovState::Provisioned
                                    && let WebState::Station { ip, connected: true, .. } = &self.state
                                    && !ip.is_empty()
                                {
                                    let local_url = alloc::format!("http://{ip}");
                                    send_rpc_response(uart, CMD_GET_CURRENT_STATE, &[&local_url]);
                                }
                            }
                            CMD_GET_DEVICE_INFO => {
                                send_device_info(uart);
                            }
                            CMD_WIFI_SETTINGS => {
                                if let Some((ssid, password)) = parse_wifi_settings(&data) {
                                    send_error(uart, ImprovError::NoError);
                                    self.improv_state = ImprovState::Provisioning;
                                    send_state(uart, self.improv_state);

                                    if let Ok(()) = self.setup_station(fs, &ssid, &password).await {
                                        if let WebState::Station { improv_pending_creds, .. } = &mut self.state {
                                            *improv_pending_creds = Some((ssid, password));
                                        }
                                        // Break out of UART loop while station DHCP verifies connectivity before saving
                                        break;
                                    }
                                    self.improv_state = ImprovState::Authorized;
                                    send_error(uart, ImprovError::UnableToConnect);
                                    self.setup_ap(fs, Some(uart));
                                    break;
                                }
                                send_error(uart, ImprovError::InvalidRpc);
                            }
                            CMD_GET_WIFI_NETWORKS => {
                                let networks = self.scan_wifi_networks().await;
                                send_wifi_networks_rpc(uart, &networks);
                            }
                            _ => {
                                send_error(uart, ImprovError::UnknownRpc);
                            }
                        }
                    }
                    ParseResult::InvalidPacket => {
                        send_error(uart, ImprovError::InvalidRpc);
                    }
                    ParseResult::None => {}
                }
            }
        }
    }

    /// Flush sockets, disconnect Wi-Fi cleanly, and drop the controller so tasks reclaim memory.
    pub async fn shutdown(
        mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) {
        self.http_server.clear_sockets(Some(fs));
        shutdown_wifi_radio(self.controller, self.station_device, Some(self.ap_device)).await;
    }

    /// Return `true` while an HTTP upload or `.pbt` validation transfer is active.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.http_server.is_busy()
    }

    /// Update the live battery snapshot reported by `GET /info`.
    pub const fn set_battery(&mut self, battery: pala_core::battery::BatteryStatus) {
        self.http_server.set_battery(battery);
    }

    /// Return and clear whether any HTTP request made progress since the previous check.
    pub fn take_activity(&mut self) -> bool {
        let act = self.http_server.had_activity;
        self.http_server.had_activity = false;
        act
    }

    /// Return `(ssid, ip, is_ap, error_or_improv_state)` for rendering [`crate::ui::upload::UploadScreen`].
    #[must_use]
    pub fn get_status(&self) -> (Option<alloc::string::String>, Option<alloc::string::String>, bool, Option<&'static str>) {
        match &self.state {
            WebState::AccessPoint => {
                let state_str = match self.improv_state {
                    ImprovState::Stopped => "Stopped",
                    ImprovState::AwaitingAuthorization => "AwaitingAuth",
                    ImprovState::Authorized => "Authorized",
                    ImprovState::Provisioning => "Provisioning",
                    ImprovState::Provisioned => "Provisioned",
                };
                (None, None, true, self.last_error.or(Some(state_str)))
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

async fn idle_scan_wifi(
    wifi: esp_hal::peripherals::WIFI<'_>,
) -> Option<alloc::vec::Vec<(alloc::string::String, i8, bool)>> {
    let (mut controller, station_device, ap_device) =
        init_wifi_radio(wifi, WifiConfig::Station(StationConfig::default())).ok()?;
    let networks = scan_controller_networks(&mut controller).await;
    shutdown_wifi_radio(controller, station_device, Some(ap_device)).await;
    Some(networks)
}

async fn idle_provision_wifi(
    wifi: esp_hal::peripherals::WIFI<'_>,
    ssid: &str,
    password: &str,
) -> Option<alloc::string::String> {
    let sta_cfg = build_station_config(ssid, password).ok()?;
    let (mut controller, mut station_device, ap_device) =
        init_wifi_radio(wifi, WifiConfig::Station(sta_cfg)).ok()?;

    // Brief yield for esp-radio StationStart/PHY init before connecting.
    embassy_time::Timer::after(embassy_time::Duration::from_millis(150)).await;
    let mut ip_out = None;
    if connect_controller_station(&mut controller).await.is_ok() {
        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            station_device.mac_address(),
        )));
        let mut smoltcp_device = SmoltcpDevice {
            interface: &mut station_device,
        };
        let mut iface = Interface::new(config, &mut smoltcp_device, smoltcp_now());
        let mut sockets = SocketSet::new(alloc::vec![]);
        let dhcp_handle = sockets.add(create_dhcp_client_socket());

        let start = HalInstant::now();
        while start.elapsed() < STATION_DHCP_TIMEOUT && controller.is_connected() {
            let timestamp = smoltcp_now();
            {
                let mut dev = SmoltcpDevice {
                    interface: &mut station_device,
                };
                iface.poll(timestamp, &mut dev, &mut sockets);
            }
            let dhcp_socket = sockets.get_mut::<smoltcp::socket::dhcpv4::Socket>(dhcp_handle);
            if let Some(smoltcp::socket::dhcpv4::Event::Configured(config)) = dhcp_socket.poll() {
                let octets = config.address.address().octets();
                ip_out = Some(alloc::format!(
                    "{}.{}.{}.{}",
                    octets[0], octets[1], octets[2], octets[3]
                ));
                break;
            }
            embassy_time::Timer::after(embassy_time::Duration::from_millis(20)).await;
        }
    }

    shutdown_wifi_radio(controller, station_device, Some(ap_device)).await;
    ip_out
}

/// Process Improv Wi-Fi Serial packets over `UART0` while outside Upload mode.
///
/// Temporarily bursts the CPU to 240 MHz and brings up the Wi-Fi radio only when
/// servicing `CMD_GET_WIFI_NETWORKS` or `CMD_WIFI_SETTINGS`, tearing down the radio
/// before returning. Returns `true` when any packet was handled.
pub async fn poll_idle_improv(
    parser: &mut ImprovParser,
    uart: &mut esp_hal::uart::Uart<'_, esp_hal::Blocking>,
    fs: &littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
) -> bool {
    let mut handled = false;
    while uart.read_ready() {
        let mut byte_buf = [0u8; 1];
        let Ok(1) = uart.read(&mut byte_buf) else {
            break;
        };
        match parser.feed(byte_buf[0]) {
            ParseResult::RpcCommand { cmd, data } => {
                handled = true;
                match cmd {
                    CMD_GET_CURRENT_STATE => {
                        send_state(uart, ImprovState::Authorized);
                    }
                    CMD_GET_DEVICE_INFO => {
                        send_device_info(uart);
                    }
                    CMD_GET_WIFI_NETWORKS => {
                        let _burst = crate::power::CpuBurst::new();
                        // SAFETY: Caller only invokes poll_idle_improv while WebManager is inactive.
                        let wifi = unsafe { esp_hal::peripherals::WIFI::steal() };
                        if let Some(networks) = idle_scan_wifi(wifi).await {
                            send_wifi_networks_rpc(uart, &networks);
                        } else {
                            send_rpc_response(uart, CMD_GET_WIFI_NETWORKS, &[]);
                        }
                    }
                    CMD_WIFI_SETTINGS => {
                        let Some((ssid, password)) = parse_wifi_settings(&data) else {
                            send_error(uart, ImprovError::InvalidRpc);
                            continue;
                        };
                        send_error(uart, ImprovError::NoError);
                        send_state(uart, ImprovState::Provisioning);

                        let provisioned_ip = {
                            let _burst = crate::power::CpuBurst::new();
                            // SAFETY: Caller only invokes poll_idle_improv while WebManager is inactive.
                            let wifi = unsafe { esp_hal::peripherals::WIFI::steal() };
                            idle_provision_wifi(wifi, &ssid, &password).await
                        };

                        if let Some(ip) = provisioned_ip {
                            crate::settings::save_wifi_credentials(fs, &ssid, &password);
                            send_error(uart, ImprovError::NoError);
                            send_state(uart, ImprovState::Provisioned);
                            let local_url = alloc::format!("http://{ip}");
                            send_rpc_response(uart, CMD_WIFI_SETTINGS, &[&local_url]);
                        } else {
                            send_error(uart, ImprovError::UnableToConnect);
                            send_state(uart, ImprovState::Authorized);
                        }
                    }
                    _ => {
                        send_error(uart, ImprovError::UnknownRpc);
                    }
                }
            }
            ParseResult::InvalidPacket => {
                handled = true;
                send_error(uart, ImprovError::InvalidRpc);
            }
            ParseResult::None => {}
        }
    }
    handled
}

struct SmoltcpDevice<'a> {
    interface: &'a mut esp_radio::wifi::Interface,
}

impl smoltcp::phy::Device for SmoltcpDevice<'_> {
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

struct RxWrapper(esp_radio::wifi::WifiRxToken);
impl smoltcp::phy::RxToken for RxWrapper {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        self.0.consume_token(|buf| f(buf))
    }
}

struct TxWrapper(esp_radio::wifi::WifiTxToken);
impl smoltcp::phy::TxToken for TxWrapper {
    fn consume<R, F>(self, len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        self.0.consume_token(len, f)
    }
}

