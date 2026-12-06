//! Local mDNS (`pala-one.local` & `_http._tcp.local`) responder for UDP port 5353.

use pala_core::mdns::{MDNS_MULTICAST_IPV4, MDNS_PORT, build_announcement, handle_query};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;
use smoltcp::wire::{IpAddress, IpEndpoint};

pub struct MdnsServer {
    pub socket_handle: Option<SocketHandle>,
    announced: bool,
}

impl Default for MdnsServer {
    fn default() -> Self {
        Self::new()
    }
}

impl MdnsServer {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            socket_handle: None,
            announced: false,
        }
    }

    pub fn reset_announcement(&mut self) {
        self.announced = false;
    }

    pub fn process(&mut self, sockets: &mut smoltcp::iface::SocketSet, ipv4: [u8; 4]) {
        let Some(handle) = self.socket_handle else {
            return;
        };
        let socket = sockets.get_mut::<udp::Socket>(handle);
        if self.announced && !socket.can_recv() {
            return;
        }
        let mcast_endpoint = IpEndpoint::new(
            IpAddress::v4(
                MDNS_MULTICAST_IPV4[0],
                MDNS_MULTICAST_IPV4[1],
                MDNS_MULTICAST_IPV4[2],
                MDNS_MULTICAST_IPV4[3],
            ),
            MDNS_PORT,
        );

        let mut resp = [0u8; 512];
        if !self.announced && socket.can_send() {
            let len = build_announcement(ipv4, &mut resp);
            if socket.send_slice(&resp[..len], mcast_endpoint).is_ok() {
                self.announced = true;
            }
        }

        let mut buf = [0u8; 512];
        while socket.can_recv() {
            let Ok((size, meta)) = socket.recv_slice(&mut buf) else {
                break;
            };
            if let Some(reply) = handle_query(&buf[..size], ipv4, &mut resp)
                && socket.can_send()
            {
                let dst = if reply.unicast || meta.endpoint.port != MDNS_PORT {
                    meta.endpoint
                } else {
                    mcast_endpoint
                };
                let _ = socket.send_slice(&resp[..reply.len], dst);
            }
        }
    }
}
