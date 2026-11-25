//! Captive-portal DNS responder (UDP port 53) for `SoftAP` mode.
//!
//! Answers any standard DNS query with an `A` record pointing to `192.168.71.1`
//! (60-second TTL) so phones and laptops automatically open the Pala One portal.

use smoltcp::iface::SocketHandle;
use smoltcp::socket::udp;

pub struct DnsServer {
    pub socket_handle: SocketHandle,
}

impl Default for DnsServer {
    fn default() -> Self {
        Self::new()
    }
}

impl DnsServer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            socket_handle: SocketHandle::default(),
        }
    }

    pub fn process(&mut self, sockets: &mut smoltcp::iface::SocketSet) {
        let socket = sockets.get_mut::<udp::Socket>(self.socket_handle);
        if !socket.can_recv() {
            return;
        }

        let mut buf = [0u8; 512];
        if let Ok((size, endpoint)) = socket.recv_slice(&mut buf) {
            if size < 12 {
                return;
            }
            // Only respond to standard queries (QR == 0) with at least 1 question
            if (buf[2] & 0x80) != 0 || buf[4] == 0 && buf[5] == 0 {
                return;
            }

            // Find end of first QNAME + QTYPE(2) + QCLASS(2)
            let mut idx = 12;
            while idx < size && buf[idx] != 0 {
                let label_len = buf[idx] as usize;
                idx += 1 + label_len;
            }
            if idx + 5 > size {
                return;
            }
            let question_end = idx + 5;
            if question_end + 16 > buf.len() {
                return;
            }

            let mut resp = [0u8; 512];
            resp[..question_end].copy_from_slice(&buf[..question_end]);
            // Flags: QR=1, AA=1, RD copied, RA=0, RCODE=0
            resp[2] = 0x84 | (buf[2] & 0x01);
            resp[3] = 0x00;
            // QDCOUNT = 1, ANCOUNT = 1, NSCOUNT = 0, ARCOUNT = 0
            resp[4..12].copy_from_slice(&[0, 1, 0, 1, 0, 0, 0, 0]);

            // Answer: pointer to QNAME at offset 12 (0xC00C), Type A, Class IN, TTL 60s, 192.168.71.1
            let ans = [
                0xC0, 0x0C,
                0x00, 0x01,
                0x00, 0x01,
                0x00, 0x00, 0x00, 0x3C,
                0x00, 0x04,
                192, 168, 71, 1,
            ];
            resp[question_end..question_end + ans.len()].copy_from_slice(&ans);
            let _ = socket.send_slice(&resp[..question_end + ans.len()], endpoint);
        }
    }
}
