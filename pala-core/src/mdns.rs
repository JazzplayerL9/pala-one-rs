//! Pure RFC 6762 / DNS-SD mDNS codec and query responder for `pala-one.local`.
//!
//! Answers `A` / `ANY` queries for `pala-one.local` as well as DNS-SD browsing
//! queries for `_http._tcp.local`, `Pala One._http._tcp.local`, and
//! `_services._dns-sd._udp.local`.

/// Standard mDNS UDP port (`5353`).
pub const MDNS_PORT: u16 = 5353;
/// Link-local IPv4 mDNS multicast address (`224.0.0.251`).
pub const MDNS_MULTICAST_IPV4: [u8; 4] = [224, 0, 0, 251];
/// Device local hostname advertised via mDNS (`pala-one.local`).
pub const MDNS_HOSTNAME: &str = "pala-one.local";
/// DNS-SD service type (`_http._tcp.local`).
pub const HTTP_SERVICE: &str = "_http._tcp.local";
/// DNS-SD service instance name (`Pala One._http._tcp.local`).
pub const HTTP_INSTANCE: &str = "Pala One._http._tcp.local";
/// DNS-SD service enumeration meta-query name.
pub const DNS_SD_ENUM: &str = "_services._dns-sd._udp.local";

const TYPE_A: u16 = 1;
const TYPE_PTR: u16 = 12;
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;
const TYPE_ANY: u16 = 255;

const CLASS_IN: u16 = 1;
const CLASS_IN_FLUSH: u16 = 0x8001;
const CLASS_ANY: u16 = 255;
const MDNS_TTL: u32 = 120;

/// Encoded mDNS reply metadata produced by [`handle_query`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MdnsReply {
    /// Total byte length written to the caller's UDP TX buffer.
    pub len: usize,
    /// `true` if a matching question requested a QU unicast response.
    pub unicast: bool,
}

fn decode_name(packet: &[u8], start: usize, out: &mut [u8; 255]) -> Option<(usize, usize)> {
    let mut pos = start;
    let mut out_len = 0usize;
    let mut next_offset = None;
    let mut jumps = 0u8;

    loop {
        if pos >= packet.len() {
            return None;
        }
        let b = packet[pos];
        if b == 0 {
            if next_offset.is_none() {
                next_offset = Some(pos + 1);
            }
            return Some((out_len, next_offset?));
        }

        if (b & 0xC0) == 0xC0 {
            if pos + 1 >= packet.len() || jumps >= 8 {
                return None;
            }
            if next_offset.is_none() {
                next_offset = Some(pos + 2);
            }
            let ptr = ((usize::from(b & 0x3F)) << 8) | usize::from(packet[pos + 1]);
            if ptr >= packet.len() {
                return None;
            }
            pos = ptr;
            jumps += 1;
            continue;
        }

        if (b & 0xC0) != 0 {
            return None;
        }

        let label_len = usize::from(b);
        pos += 1;
        if pos + label_len > packet.len() {
            return None;
        }
        if out_len > 0 {
            if out_len >= out.len() {
                return None;
            }
            out[out_len] = b'.';
            out_len += 1;
        }
        if out_len + label_len > out.len() {
            return None;
        }
        out[out_len..out_len + label_len].copy_from_slice(&packet[pos..pos + label_len]);
        out_len += label_len;
        pos += label_len;
    }
}

fn write_name(out: &mut [u8], pos: &mut usize, dotted: &str) -> bool {
    for label in dotted.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 || *pos + 1 + bytes.len() > out.len() {
            return false;
        }
        out[*pos] = bytes.len() as u8;
        *pos += 1;
        out[*pos..*pos + bytes.len()].copy_from_slice(bytes);
        *pos += bytes.len();
    }
    if *pos >= out.len() {
        return false;
    }
    out[*pos] = 0;
    *pos += 1;
    true
}

fn encoded_name_len(dotted: &str) -> usize {
    dotted.len() + 2
}

fn write_rr_header(
    out: &mut [u8],
    pos: &mut usize,
    owner: &str,
    rr_type: u16,
    rr_class: u16,
    ttl: u32,
    rdlength: u16,
) -> bool {
    if !write_name(out, pos, owner) || *pos + 10 > out.len() {
        return false;
    }
    out[*pos..*pos + 2].copy_from_slice(&rr_type.to_be_bytes());
    out[*pos + 2..*pos + 4].copy_from_slice(&rr_class.to_be_bytes());
    out[*pos + 4..*pos + 8].copy_from_slice(&ttl.to_be_bytes());
    out[*pos + 8..*pos + 10].copy_from_slice(&rdlength.to_be_bytes());
    *pos += 10;
    true
}

fn write_ptr_rr(out: &mut [u8], pos: &mut usize, owner: &str, target: &str) -> bool {
    let rdata_len = encoded_name_len(target) as u16;
    if !write_rr_header(out, pos, owner, TYPE_PTR, CLASS_IN, MDNS_TTL, rdata_len) {
        return false;
    }
    write_name(out, pos, target)
}

fn write_srv_rr(out: &mut [u8], pos: &mut usize, ipv4_port: u16) -> bool {
    let rdata_len = (6 + encoded_name_len(MDNS_HOSTNAME)) as u16;
    if !write_rr_header(
        out,
        pos,
        HTTP_INSTANCE,
        TYPE_SRV,
        CLASS_IN_FLUSH,
        MDNS_TTL,
        rdata_len,
    ) || *pos + 6 > out.len()
    {
        return false;
    }
    out[*pos..*pos + 2].copy_from_slice(&0u16.to_be_bytes()); // priority
    out[*pos + 2..*pos + 4].copy_from_slice(&0u16.to_be_bytes()); // weight
    out[*pos + 4..*pos + 6].copy_from_slice(&ipv4_port.to_be_bytes());
    *pos += 6;
    write_name(out, pos, MDNS_HOSTNAME)
}

fn write_txt_rr(out: &mut [u8], pos: &mut usize) -> bool {
    const TXT: &[u8] = b"\x06path=/";
    if !write_rr_header(
        out,
        pos,
        HTTP_INSTANCE,
        TYPE_TXT,
        CLASS_IN_FLUSH,
        MDNS_TTL,
        TXT.len() as u16,
    ) || *pos + TXT.len() > out.len()
    {
        return false;
    }
    out[*pos..*pos + TXT.len()].copy_from_slice(TXT);
    *pos += TXT.len();
    true
}

fn write_a_rr(out: &mut [u8], pos: &mut usize, ipv4: [u8; 4]) -> bool {
    if !write_rr_header(
        out,
        pos,
        MDNS_HOSTNAME,
        TYPE_A,
        CLASS_IN_FLUSH,
        MDNS_TTL,
        4,
    ) || *pos + 4 > out.len()
    {
        return false;
    }
    out[*pos..*pos + 4].copy_from_slice(&ipv4);
    *pos += 4;
    true
}

const ANS_A: u8 = 1 << 0;
const ANS_HTTP_PTR: u8 = 1 << 1;
const ANS_SRV_TXT: u8 = 1 << 2;
const ANS_SD_ENUM: u8 = 1 << 3;

fn encode_answers(
    query_id: Option<[u8; 2]>,
    ipv4: [u8; 4],
    mask: u8,
    out: &mut [u8; 512],
) -> (usize, u16) {
    out[..12].fill(0);
    if let Some(id) = query_id {
        out[0..2].copy_from_slice(&id);
    }
    // Flags: QR=1, AA=1 (0x8400)
    out[2] = 0x84;
    out[3] = 0x00;

    let mut ancount: u16 = 0;
    let mut out_pos = 12usize;

    if (mask & ANS_SD_ENUM) != 0 && write_ptr_rr(out, &mut out_pos, DNS_SD_ENUM, HTTP_SERVICE) {
        ancount += 1;
    }
    if (mask & ANS_HTTP_PTR) != 0 && write_ptr_rr(out, &mut out_pos, HTTP_SERVICE, HTTP_INSTANCE) {
        ancount += 1;
    }
    if (mask & ANS_SRV_TXT) != 0 {
        if write_srv_rr(out, &mut out_pos, 80) {
            ancount += 1;
        }
        if write_txt_rr(out, &mut out_pos) {
            ancount += 1;
        }
    }
    if (mask & ANS_A) != 0 && write_a_rr(out, &mut out_pos, ipv4) {
        ancount += 1;
    }

    out[6..8].copy_from_slice(&ancount.to_be_bytes());
    (out_pos, ancount)
}

/// Inspect an incoming mDNS query packet and encode an RFC 6762 answer if relevant.
pub fn handle_query(packet: &[u8], ipv4: [u8; 4], out: &mut [u8; 512]) -> Option<MdnsReply> {
    if packet.len() < 12 {
        return None;
    }
    // Reject responses (QR=1) and non-standard opcodes (opcode != 0).
    if (packet[2] & 0x80) != 0 || (packet[2] & 0x78) != 0 {
        return None;
    }

    let qdcount = u16::from_be_bytes([packet[4], packet[5]]).min(16);
    if qdcount == 0 {
        return None;
    }

    let mut mask = 0u8;
    let mut unicast = false;

    let mut pos = 12usize;
    let mut name_buf = [0u8; 255];
    for _ in 0..qdcount {
        let (name_len, after_name) = decode_name(packet, pos, &mut name_buf)?;
        if after_name + 4 > packet.len() {
            return None;
        }
        let qtype = u16::from_be_bytes([packet[after_name], packet[after_name + 1]]);
        let qclass = u16::from_be_bytes([packet[after_name + 2], packet[after_name + 3]]);
        pos = after_name + 4;

        let class_base = qclass & 0x7FFF;
        if class_base != CLASS_IN && class_base != CLASS_ANY {
            continue;
        }
        let name = core::str::from_utf8(&name_buf[..name_len]).unwrap_or("");
        let mut matched = false;
        if name.eq_ignore_ascii_case(MDNS_HOSTNAME) && matches!(qtype, TYPE_A | TYPE_ANY) {
            mask |= ANS_A;
            matched = true;
        } else if name.eq_ignore_ascii_case(HTTP_SERVICE) && matches!(qtype, TYPE_PTR | TYPE_ANY) {
            mask |= ANS_HTTP_PTR | ANS_SRV_TXT | ANS_A;
            matched = true;
        } else if name.eq_ignore_ascii_case(HTTP_INSTANCE)
            && matches!(qtype, TYPE_SRV | TYPE_TXT | TYPE_ANY)
        {
            mask |= ANS_SRV_TXT | ANS_A;
            matched = true;
        } else if name.eq_ignore_ascii_case(DNS_SD_ENUM) && matches!(qtype, TYPE_PTR | TYPE_ANY) {
            mask |= ANS_SD_ENUM;
            matched = true;
        }

        if matched && (qclass & 0x8000) != 0 {
            unicast = true;
        }
    }

    if mask == 0 {
        return None;
    }

    let query_id = unicast.then_some([packet[0], packet[1]]);
    let (out_pos, ancount) = encode_answers(query_id, ipv4, mask, out);
    if ancount == 0 {
        return None;
    }
    Some(MdnsReply {
        len: out_pos,
        unicast,
    })
}

/// Build an unsolicited multicast mDNS announcement advertising `pala-one.local` and HTTP.
pub fn build_announcement(ipv4: [u8; 4], out: &mut [u8; 512]) -> usize {
    encode_answers(None, ipv4, ANS_A | ANS_HTTP_PTR | ANS_SRV_TXT, out).0
}

#[cfg(test)]
mod tests {
    use super::{
        CLASS_IN, CLASS_IN_FLUSH, DNS_SD_ENUM, HTTP_INSTANCE, HTTP_SERVICE, MDNS_HOSTNAME, TYPE_A,
        TYPE_PTR, TYPE_SRV, TYPE_TXT, build_announcement, decode_name, handle_query, write_name,
    };
    use alloc::vec::Vec;

    fn make_query(id: u16, questions: &[(&str, u16, u16)]) -> Vec<u8> {
        let mut buf = [0u8; 512];
        buf[0..2].copy_from_slice(&id.to_be_bytes());
        buf[4..6].copy_from_slice(&(questions.len() as u16).to_be_bytes());
        let mut pos = 12usize;
        for &(name, qtype, qclass) in questions {
            assert!(write_name(&mut buf, &mut pos, name));
            buf[pos..pos + 2].copy_from_slice(&qtype.to_be_bytes());
            buf[pos + 2..pos + 4].copy_from_slice(&qclass.to_be_bytes());
            pos += 4;
        }
        buf[..pos].to_vec()
    }

    #[test]
    fn responds_to_hostname_a_query_case_insensitively() {
        let q = make_query(0x1234, &[("Pala-One.LOCAL", TYPE_A, CLASS_IN)]);
        let mut out = [0u8; 512];
        let reply = handle_query(&q, [192, 168, 1, 42], &mut out).unwrap();
        assert!(!reply.unicast);
        assert_eq!(&out[0..2], &[0, 0]);
        assert_eq!(&out[2..4], &[0x84, 0x00]);
        assert_eq!(u16::from_be_bytes([out[6], out[7]]), 1);
        assert_eq!(&out[reply.len - 4..reply.len], &[192, 168, 1, 42]);
    }

    #[test]
    fn ignores_unrelated_hosts_and_responses() {
        let q = make_query(0, &[("other-device.local", TYPE_A, CLASS_IN)]);
        let mut out = [0u8; 512];
        assert_eq!(handle_query(&q, [192, 168, 1, 42], &mut out), None);

        let mut resp = make_query(0, &[(MDNS_HOSTNAME, TYPE_A, CLASS_IN)]);
        resp[2] = 0x84; // QR=1 response bit set
        assert_eq!(handle_query(&resp, [192, 168, 1, 42], &mut out), None);
    }

    #[test]
    fn handles_compressed_names_and_rejects_pointer_loops() {
        // Question 1: pala-one.local at offset 12 (suffix .local is at offset 21)
        // Question 2: foo.<ptr to .local at offset 21>
        let mut pkt = make_query(0, &[("pala-one.local", TYPE_A, CLASS_IN)]);
        pkt[4..6].copy_from_slice(&2u16.to_be_bytes());
        pkt.extend_from_slice(&[3, b'f', b'o', b'o', 0xC0, 21]);
        pkt.extend_from_slice(&TYPE_A.to_be_bytes());
        pkt.extend_from_slice(&CLASS_IN.to_be_bytes());

        let mut out = [0u8; 512];
        assert!(handle_query(&pkt, [10, 0, 0, 5], &mut out).is_some());

        // Self-referential pointer loop at offset 12
        let mut loop_pkt = [0u8; 20];
        loop_pkt[4..6].copy_from_slice(&1u16.to_be_bytes());
        loop_pkt[12] = 0xC0;
        loop_pkt[13] = 12;
        let mut name_buf = [0u8; 255];
        assert_eq!(decode_name(&loop_pkt, 12, &mut name_buf), None);
        assert_eq!(handle_query(&loop_pkt, [10, 0, 0, 5], &mut out), None);
    }

    #[test]
    fn handles_long_unrelated_question_before_pala_one() {
        let long_name = alloc::format!(
            "{}.{}.{}.local",
            "a".repeat(50),
            "b".repeat(50),
            "c".repeat(40)
        );
        assert!(long_name.len() > 128);
        let q = make_query(
            0x0010,
            &[
                (&long_name, TYPE_PTR, CLASS_IN),
                (MDNS_HOSTNAME, TYPE_A, CLASS_IN),
            ],
        );
        let mut out = [0u8; 512];
        let reply = handle_query(&q, [192, 168, 1, 77], &mut out).unwrap();
        assert_eq!(&out[reply.len - 4..reply.len], &[192, 168, 1, 77]);
    }

    #[test]
    fn responds_to_http_service_ptr_with_srv_txt_and_a() {
        let q = make_query(0, &[(HTTP_SERVICE, TYPE_PTR, CLASS_IN)]);
        let mut out = [0u8; 512];
        let reply = handle_query(&q, [192, 168, 71, 1], &mut out).unwrap();
        assert_eq!(u16::from_be_bytes([out[6], out[7]]), 4);
        assert_eq!(&out[reply.len - 4..reply.len], &[192, 168, 71, 1]);

        let q_enum = make_query(0, &[(DNS_SD_ENUM, TYPE_PTR, CLASS_IN)]);
        let reply_enum = handle_query(&q_enum, [192, 168, 71, 1], &mut out).unwrap();
        assert_eq!(u16::from_be_bytes([out[6], out[7]]), 1);
        assert!(reply_enum.len > 12);
    }

    #[test]
    fn propagates_qu_unicast_bit() {
        let q = make_query(0xABCD, &[(HTTP_INSTANCE, TYPE_SRV, CLASS_IN_FLUSH)]);
        let mut out = [0u8; 512];
        let reply = handle_query(&q, [192, 168, 1, 99], &mut out).unwrap();
        assert!(reply.unicast);
        assert_eq!(&out[0..2], &[0xAB, 0xCD]);
        assert_eq!(u16::from_be_bytes([out[6], out[7]]), 3); // SRV, TXT, A

        let q_txt = make_query(0x0042, &[(HTTP_INSTANCE, TYPE_TXT, CLASS_IN)]);
        let reply_txt = handle_query(&q_txt, [192, 168, 1, 99], &mut out).unwrap();
        assert!(!reply_txt.unicast);
    }

    #[test]
    fn announcement_encodes_all_four_records_and_ipv4() {
        let mut out = [0u8; 512];
        let len = build_announcement([192, 168, 1, 55], &mut out);
        assert!(len > 12);
        assert_eq!(&out[2..4], &[0x84, 0x00]);
        assert_eq!(u16::from_be_bytes([out[6], out[7]]), 4);
        assert_eq!(&out[len - 4..len], &[192, 168, 1, 55]);
    }
}
