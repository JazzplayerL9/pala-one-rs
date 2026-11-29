//! Captive-portal DNS responder (UDP port 53) for `SoftAP` mode.
//!
//! Answers standard IPv4 `A` (and `ANY`) queries with `192.168.71.1` (60-second TTL)
//! and responds to `AAAA`/other query types with a clean empty `NOERROR` so phones and
//! laptops fall back to IPv4 immediately and open the Pala One portal.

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
        let mut buf = [0u8; 512];
        while socket.can_recv() {
            let Ok((size, endpoint)) = socket.recv_slice(&mut buf) else {
                break;
            };
            if size < 12 {
                continue;
            }
            // Only respond to standard queries (QR == 0) with at least 1 question
            if (buf[2] & 0x80) != 0 || (buf[4] == 0 && buf[5] == 0) {
                continue;
            }

            // Walk uncompressed QNAME labels (each label <= 63 bytes)
            let mut idx = 12;
            let mut valid = true;
            while idx < size && buf[idx] != 0 {
                let label_len = buf[idx] as usize;
                if label_len > 63 || idx + 1 + label_len >= size {
                    valid = false;
                    break;
                }
                idx += 1 + label_len;
            }
            if !valid || idx + 5 > size {
                continue;
            }
            let qtype = u16::from_be_bytes([buf[idx + 1], buf[idx + 2]]);
            let question_end = idx + 5;
            if question_end + 16 > buf.len() {
                continue;
            }

            let mut resp = [0u8; 512];
            resp[..question_end].copy_from_slice(&buf[..question_end]);
            // Flags: QR=1, AA=1, RD copied, RA=0, RCODE=0
            resp[2] = 0x84 | (buf[2] & 0x01);
            resp[3] = 0x00;

            if qtype == 1 || qtype == 255 {
                // QTYPE A or ANY -> 1 answer pointing to 192.168.71.1
                resp[4..12].copy_from_slice(&[0, 1, 0, 1, 0, 0, 0, 0]);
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
            } else {
                // AAAA / HTTPS / SVCB / etc. -> clean NOERROR with 0 answers (triggers immediate IPv4)
                resp[4..12].copy_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
                let _ = socket.send_slice(&resp[..question_end], endpoint);
            }
        }
    }
}
