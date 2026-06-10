#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::time::{Duration, Instant};
use log::{info, error, warn};
use heltec_wireless_paper::HeltecWirelessPaper;
use embedded_hal::delay::DelayNs;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Primitive;
use embedded_graphics::pixelcolor::BinaryColor;
use esp_radio::wifi::{
    sta::StationConfig, Config as WifiConfig,
};
use smoltcp::iface::{Config as SmolConfig, Interface, SocketSet};
use smoltcp::socket::dhcpv4;
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{IpCidr, HardwareAddress};
use embassy_executor::Spawner;

extern crate alloc;

esp_bootloader_esp_idf::esp_app_desc!();

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
enum ImprovState {
    AwaitingAuthorization = 0x01,
    Authorized = 0x02,
    Provisioning = 0x03,
    Provisioned = 0x04,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
enum ImprovError {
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

fn update_status_screen(
    display: &mut heltec_wireless_paper::HeltecDisplay<'_>,
    state_str: &str,
    ssid_str: &str,
    status_str: &str,
    ip_str: &str,
    full: bool,
) {
    let text_style = embedded_graphics::mono_font::MonoTextStyle::new(
        &embedded_graphics::mono_font::ascii::FONT_6X10,
        BinaryColor::On
    );
    
    display.clear_buffer(BinaryColor::Off);
    
    let _ = embedded_graphics::primitives::Rectangle::new(Point::new(0, 0), Size::new(250, 122))
        .into_styled(embedded_graphics::primitives::PrimitiveStyle::with_stroke(BinaryColor::On, 2))
        .draw(display);
        
    let _ = embedded_graphics::text::Text::new("Improv Wi-Fi Serial Test", Point::new(10, 20), text_style)
        .draw(display);
        
    let mut state_msg = alloc::string::String::new();
    let _ = core::fmt::write(&mut state_msg, format_args!("State: {}", state_str));
    let _ = embedded_graphics::text::Text::new(&state_msg, Point::new(10, 40), text_style).draw(display);
    
    let mut ssid_msg = alloc::string::String::new();
    let _ = core::fmt::write(&mut ssid_msg, format_args!("SSID: {}", ssid_str));
    let _ = embedded_graphics::text::Text::new(&ssid_msg, Point::new(10, 60), text_style).draw(display);

    let mut status_msg = alloc::string::String::new();
    let _ = core::fmt::write(&mut status_msg, format_args!("Status: {}", status_str));
    let _ = embedded_graphics::text::Text::new(&status_msg, Point::new(10, 80), text_style).draw(display);

    let mut ip_msg = alloc::string::String::new();
    let _ = core::fmt::write(&mut ip_msg, format_args!("IP: {}", ip_str));
    let _ = embedded_graphics::text::Text::new(&ip_msg, Point::new(10, 100), text_style).draw(display);

    if full {
        let _ = display.refresh();
    } else {
        let _ = display.refresh_fast();
    }
}

#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    // Comment out logger initialization to prevent any log text from printing to UART0.
    // This avoids interleaving/corrupting the binary packets of the Improv Wi-Fi protocol.
    // esp_println::logger::init_logger_from_env();
    
    // Allocate 180KB heap
    esp_alloc::heap_allocator!(size: 180 * 1024);
    
    info!("Starting Improv Wi-Fi Serial Test Crate...");
    
    // Start RTOS Scheduler
    let timg0 = esp_hal::timer::timg::TimerGroup::new(unsafe { esp_hal::peripherals::TIMG0::steal() });
    let software_interrupt = esp_hal::interrupt::software::SoftwareInterruptControl::new(unsafe { esp_hal::peripherals::SW_INTERRUPT::steal() });
    esp_rtos::start(timg0.timer0, software_interrupt.software_interrupt0);
    
    let mut board = HeltecWirelessPaper::new(peripherals, heltec_wireless_paper::BoardRevision::V1_2);
    
    // Initialize WiFi once at startup to prevent re-initialization panics
    let wifi_peripheral = unsafe { esp_hal::peripherals::WIFI::steal() };
    let (mut controller, interfaces) = esp_radio::wifi::new(wifi_peripheral, Default::default()).unwrap();
    let mut wifi_interface = interfaces.station;
    
    // Setup UART0 for manual reading/writing
    let mut uart = esp_hal::uart::Uart::new(board.uart0, esp_hal::uart::Config::default()).unwrap()
        .with_rx(board.rx_pin)
        .with_tx(board.tx_pin);
    
    let mut delay = esp_hal::delay::Delay::new();
    let mut parser = ImprovParser::new();
    let mut current_state = ImprovState::Authorized;
    
    // Perform a full refresh to initialize the screen BEFORE sending the UART state.
    // This prevents the device from being unresponsive to the browser's immediate credentials submission.
    update_status_screen(&mut board.display, "Authorized", "", "Ready", "", true);
    
    // Send initial state to advertise that we are authorized and ready.
    send_state(&mut uart, current_state);
    
    let start_time = Instant::now();
    let mut last_log_time = Instant::now();
    
    loop {
        // Poll UART using native read_ready and read methods
        if uart.read_ready() {
            let mut byte_buf = [0u8; 1];
            if let Ok(1) = uart.read(&mut byte_buf) {
                let b = byte_buf[0];
                match parser.feed(b) {
                    ParseResult::RpcCommand { cmd, data } => {
                        info!("Improv command received: cmd={}", cmd);
                        match cmd {
                            CMD_GET_CURRENT_STATE => {
                                send_state(&mut uart, current_state);
                            }
                            CMD_GET_DEVICE_INFO => {
                                // Send firmware name, version, chip family, device name
                                send_rpc_response(&mut uart, CMD_GET_DEVICE_INFO, &[
                                    "pala-one-test",
                                    "1.0.0",
                                    "ESP32-S3",
                                    "Pala One Test Device"
                                ]);
                            }
                            CMD_WIFI_SETTINGS => {
                                if let Some((ssid, password)) = parse_wifi_settings(&data) {
                                    info!("Connecting to WiFi: SSID='{}'", ssid);
                                    
                                    current_state = ImprovState::Provisioning;
                                    send_state(&mut uart, current_state);
                                    update_status_screen(&mut board.display, "Provisioning", &ssid, "Configuring WiFi...", "", false);
                                    
                                    // WiFi connection attempt
                                    
                                    let ssid_str: &str = &ssid;
                                    let password_str: &str = &password;
                                    let wifi_config = WifiConfig::Station(StationConfig::default()
                                        .with_ssid(ssid_str)
                                        .with_password(password_str.try_into().unwrap())
                                    );
                                    
                                    if let Err(e) = controller.set_config(&wifi_config) {
                                        error!("WiFi set config failed: {:?}", e);
                                        current_state = ImprovState::Authorized;
                                        send_state(&mut uart, current_state);
                                        send_error(&mut uart, ImprovError::UnableToConnect);
                                        update_status_screen(&mut board.display, "Authorized", &ssid, "Config failed", "", false);
                                    } else {
                                        info!("WiFi controller configured. Connecting...");
                                        update_status_screen(&mut board.display, "Provisioning", &ssid, "Connecting...", "", false);
                                        
                                        match controller.connect_async().await {
                                            Ok(_) => {
                                                info!("Associated successfully!");
                                                update_status_screen(&mut board.display, "Provisioning", &ssid, "Associated, DHCP...", "", false);
                                                
                                                // Setup smoltcp Interface for station mode to get IP via DHCP
                                                let smol_config = SmolConfig::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
                                                    wifi_interface.mac_address()
                                                )));
                                                
                                                let mut smoltcp_device = SmoltcpDevice { interface: &mut wifi_interface };
                                                let mut iface = Interface::new(smol_config, &mut smoltcp_device, SmolInstant::from_millis(0));
                                                
                                                let mut sockets = SocketSet::new(alloc::vec![]);
                                                let dhcp_socket = dhcpv4::Socket::new();
                                                let dhcp_handle = sockets.add(dhcp_socket);
                                                
                                                let mut connected = false;
                                                let mut ip_str = alloc::string::String::new();
                                                let conn_start = Instant::now();
                                                
                                                // Poll DHCP for up to 15 seconds
                                                while conn_start.elapsed() < Duration::from_secs(15) {
                                                    let now = start_time.elapsed().as_millis() as u64;
                                                    let timestamp = SmolInstant::from_millis(now as i64);
                                                    
                                                    let mut smoltcp_device = SmoltcpDevice { interface: &mut wifi_interface };
                                                    iface.poll(timestamp, &mut smoltcp_device, &mut sockets);
                                                    
                                                    let dhcp_socket = sockets.get_mut::<dhcpv4::Socket>(dhcp_handle);
                                                    if let Some(event) = dhcp_socket.poll() {
                                                        match event {
                                                            dhcpv4::Event::Configured(config) => {
                                                                info!("DHCP Configured!");
                                                                info!("IP address:      {}", config.address);
                                                                
                                                                iface.update_ip_addrs(|addrs| {
                                                                    addrs.push(IpCidr::Ipv4(config.address)).unwrap();
                                                                });
                                                                
                                                                if let Some(router) = config.router {
                                                                    iface.routes_mut().add_default_ipv4_route(router).unwrap();
                                                                }
                                                                
                                                                let addr = config.address.address();
                                                                let octets = addr.octets();
                                                                let _ = core::fmt::write(&mut ip_str, format_args!("{}.{}.{}.{}", octets[0], octets[1], octets[2], octets[3]));
                                                                connected = true;
                                                                break;
                                                            }
                                                            dhcpv4::Event::Deconfigured => {
                                                                warn!("DHCP Deconfigured");
                                                            }
                                                        }
                                                    }
                                                    
                                                    delay.delay_ms(10);
                                                }
                                                
                                                if connected {
                                                    info!("Connection completely established! IP: {}", ip_str);
                                                    
                                                    // Set error state to NoError (0x00) first to clear any errors
                                                    send_error(&mut uart, ImprovError::NoError);
                                                    
                                                    current_state = ImprovState::Provisioned;
                                                    send_state(&mut uart, current_state);
                                                    
                                                    let local_url = alloc::format!("http://{}", ip_str);
                                                    send_rpc_response(&mut uart, CMD_WIFI_SETTINGS, &[&local_url]);
                                                    
                                                    update_status_screen(&mut board.display, "Provisioned", &ssid, "Connected!", &ip_str, false);
                                                    
                                                    // Loop forever to keep connection alive and process state queries
                                                    loop {
                                                        let now = start_time.elapsed().as_millis() as u64;
                                                        let timestamp = SmolInstant::from_millis(now as i64);
                                                        
                                                        let mut smoltcp_device = SmoltcpDevice { interface: &mut wifi_interface };
                                                        iface.poll(timestamp, &mut smoltcp_device, &mut sockets);
                                                        
                                                        while uart.read_ready() {
                                                            let mut byte_buf = [0u8; 1];
                                                            if let Ok(1) = uart.read(&mut byte_buf) {
                                                                let b = byte_buf[0];
                                                                match parser.feed(b) {
                                                                    ParseResult::RpcCommand { cmd, .. } => {
                                                                        if cmd == CMD_GET_CURRENT_STATE {
                                                                            send_state(&mut uart, current_state);
                                                                            send_rpc_response(&mut uart, CMD_WIFI_SETTINGS, &[&local_url]);
                                                                        }
                                                                    }
                                                                    _ => {}
                                                                }
                                                            }
                                                        }
                                                        delay.delay_ms(10);
                                                    }
                                                } else {
                                                    error!("DHCP client timeout");
                                                    current_state = ImprovState::Authorized;
                                                    send_state(&mut uart, current_state);
                                                    send_error(&mut uart, ImprovError::UnableToConnect);
                                                    update_status_screen(&mut board.display, "Authorized", &ssid, "DHCP timeout", "", false);
                                                }
                                            }
                                            Err(e) => {
                                                error!("WiFi connect failed: {:?}", e);
                                                current_state = ImprovState::Authorized;
                                                send_state(&mut uart, current_state);
                                                send_error(&mut uart, ImprovError::UnableToConnect);
                                                update_status_screen(&mut board.display, "Authorized", &ssid, "Connect failed", "", false);
                                            }
                                        }
                                    }
                                } else {
                                    send_error(&mut uart, ImprovError::InvalidRpc);
                                }
                            }
                            CMD_GET_WIFI_NETWORKS => {
                                // For now, send empty network list as response
                                send_rpc_response(&mut uart, CMD_GET_WIFI_NETWORKS, &[]);
                            }
                            _ => {
                                send_error(&mut uart, ImprovError::UnknownCommand);
                            }
                        }
                    }
                    ParseResult::InvalidChecksum => {
                        send_error(&mut uart, ImprovError::InvalidRpc);
                    }
                    ParseResult::None => {}
                }
            }
        } else {
            // Yield to background tasks
            delay.delay_us(100);
        }
        
        // Print alive log every 10 seconds
        if last_log_time.elapsed() >= Duration::from_secs(10) {
            info!("Improv test loop alive...");
            last_log_time = Instant::now();
        }
    }
}
