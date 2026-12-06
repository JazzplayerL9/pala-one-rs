//! Minimal single-client `DHCPv4` server (UDP port 67) for `SoftAP` mode.
//!
//! Responds to `DHCPDISCOVER` (`1`) and `DHCPREQUEST` (`3`) packets with `DHCPOFFER` (`2`)
//! or `DHCPACK` (`5`), assigning `192.168.71.2` with gateway/DNS `192.168.71.1`.

use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;
use smoltcp::wire::{IpEndpoint, Ipv4Address};

pub struct DhcpServer {
    pub socket_handle: SocketHandle,
}

impl Default for DhcpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl DhcpServer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            socket_handle: SocketHandle::default(), // Will be updated when added to SocketSet
        }
    }

    pub fn process(&mut self, sockets: &mut smoltcp::iface::SocketSet) {
        let socket = sockets.get_mut::<udp::Socket>(self.socket_handle);
        let mut buf = [0u8; 512];
        while socket.can_recv() {
            let Ok((size, _endpoint)) = socket.recv_slice(&mut buf) else {
                break;
            };
            let req = &buf[..size];
            if req.len() < 240 || req[0] != 1 /* BootRequest */ {
                continue;
            }

            // Very raw DHCP packet parsing
            // Check for DHCP Magic Cookie: 99, 130, 83, 99 at offset 236
            if req[236] == 99 && req[237] == 130 && req[238] == 83 && req[239] == 99 {
                // Determine message type
                let mut msg_type = 0;
                let mut i = 240;
                while i < size {
                    let opt = req[i];
                    if opt == 255 { break; } // End
                    if opt == 0 { i += 1; continue; } // Pad
                    if i + 1 >= size { break; }
                    let len = req[i+1] as usize;
                    if i + 2 + len > size { break; }
                    if opt == 53 && len == 1 {
                        msg_type = req[i+2];
                    }
                    i += 2 + len;
                }

                if msg_type == 1 /* Discover */ || msg_type == 3 /* Request */ {
                    // Send Offer (2) or Ack (5)
                    let reply_type = if msg_type == 1 { 2 } else { 5 };
                    
                    let mut resp = [0u8; 300];
                    resp[0] = 2; // BootReply
                    resp[1] = 1; // Ethernet
                    resp[2] = 6; // MAC length
                    resp[3] = 0; // Hops
                    resp[4..8].copy_from_slice(&req[4..8]); // XID
                    resp[10..12].copy_from_slice(&req[10..12]); // Mirror BOOTP flags

                    // Derive deterministic per-client IP in 192.168.71.2..=201 from client MAC
                    let ap_ip = super::AP_IPV4_OCTETS;
                    let client_octet = 2u8.wrapping_add(req[33] % 200);
                    // yiaddr (Your IP)
                    resp[16..20].copy_from_slice(&[ap_ip[0], ap_ip[1], ap_ip[2], client_octet]);
                    // siaddr (Server IP)
                    resp[20..24].copy_from_slice(&ap_ip);
                    
                    // chaddr (Client MAC)
                    resp[28..44].copy_from_slice(&req[28..44]);
                    
                    // Magic Cookie
                    resp[236..240].copy_from_slice(&[99, 130, 83, 99]);
                    
                    // Options
                    let mut idx = 240;
                    
                    // DHCP Message Type
                    resp[idx] = 53; resp[idx+1] = 1; resp[idx+2] = reply_type; idx += 3;
                    
                    // Server Identifier
                    resp[idx] = 54; resp[idx+1] = 4; resp[idx+2..idx+6].copy_from_slice(&ap_ip); idx += 6;
                    
                    // Subnet Mask
                    resp[idx] = 1; resp[idx+1] = 4; resp[idx+2..idx+6].copy_from_slice(&[255, 255, 255, 0]); idx += 6;
                    
                    // Router
                    resp[idx] = 3; resp[idx+1] = 4; resp[idx+2..idx+6].copy_from_slice(&[192, 168, 71, 1]); idx += 6;

                    // DNS Server (enables captive portal DNS on port 53)
                    resp[idx] = 6; resp[idx+1] = 4; resp[idx+2..idx+6].copy_from_slice(&[192, 168, 71, 1]); idx += 6;
                    
                    // IP Address Lease Time (1 day)
                    resp[idx] = 51; resp[idx+1] = 4; resp[idx+2..idx+6].copy_from_slice(&[0, 0, 0x15, 0x18]); idx += 6;
                    
                    // End
                    resp[idx] = 255; idx += 1;
                    
                    let reply_endpoint = IpEndpoint::new(smoltcp::wire::IpAddress::Ipv4(Ipv4Address::BROADCAST), 68);
                    let _ = socket.send_slice(&resp[..idx], reply_endpoint);
                }
            }
        }
    }
}
