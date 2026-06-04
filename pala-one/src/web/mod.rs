pub mod dhcp;
pub mod http;


use esp_radio::wifi::{
    ap::AccessPointConfig, Config as WifiConfig, WifiController,
};
use smoltcp::iface::{Config, Interface, SocketSet, SocketStorage};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{IpCidr, Ipv4Address, Ipv4Cidr, HardwareAddress};

pub struct WebManager<'a> {
    iface: Interface,
    device: esp_radio::wifi::Interface<'a>,
    controller: WifiController<'a>,
    sockets: SocketSet<'a>,
    dhcp: dhcp::DhcpServer,
    http: http::HttpServer,
}

impl<'a> WebManager<'a> {
    pub fn new(
        wifi: esp_hal::peripherals::WIFI<'a>,
        socket_set_entries: &'a mut [SocketStorage<'a>],
    ) -> Result<Self, esp_radio::wifi::WifiError> {
        let (mut controller, interfaces) = esp_radio::wifi::new(wifi, Default::default()).unwrap();
        let mut wifi_interface = interfaces.access_point;
        
        controller.set_config(&WifiConfig::AccessPoint(
            AccessPointConfig::default().with_ssid("Pala-One")
        )).unwrap();

        let config = Config::new(HardwareAddress::Ethernet(smoltcp::wire::EthernetAddress(
            wifi_interface.mac_address()
        )));
        
        let mut smoltcp_device = SmoltcpDevice { interface: &mut wifi_interface };
        let mut iface = Interface::new(config, &mut smoltcp_device, Instant::from_millis(0));
        iface.update_ip_addrs(|addrs| {
            addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::new(192, 168, 71, 1), 24))).unwrap();
        });

        let mut sockets = SocketSet::new(socket_set_entries);

        let mut dhcp = dhcp::DhcpServer::new();
        let dhcp_rx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
        let dhcp_tx_buffer = udp::PacketBuffer::new(alloc::vec![udp::PacketMetadata::EMPTY; 2], alloc::vec![0; 1024]);
        let mut dhcp_socket = udp::Socket::new(dhcp_rx_buffer, dhcp_tx_buffer);
        dhcp_socket.bind(67).unwrap();
        dhcp.socket_handle = sockets.add(dhcp_socket);

        let mut http = http::HttpServer::new();
        let http_rx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 32768]);
        let http_tx_buffer = tcp::SocketBuffer::new(alloc::vec![0; 8192]);
        let http_socket = tcp::Socket::new(http_rx_buffer, http_tx_buffer);
        http.socket_handle = sockets.add(http_socket);

        Ok(Self {
            iface,
            device: wifi_interface,
            controller,
            sockets,
            dhcp,
            http,
        })
    }

    pub fn poll(&mut self, timestamp_ms: u64, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        let timestamp = smoltcp::time::Instant::from_millis(timestamp_ms as i64);
        let mut smoltcp_device = SmoltcpDevice {
            interface: &mut self.device,
        };

        self.iface.poll(timestamp, &mut smoltcp_device, &mut self.sockets);

        self.dhcp.process(&mut self.sockets);
        self.http.process(&mut self.sockets, fs);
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
