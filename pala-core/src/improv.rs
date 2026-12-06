//! Pure `no_std` codec and stream parser for the **Improv Wi-Fi via Serial** protocol.
//!
//! Reference: <https://www.improv-wifi.com/serial/>
//! Every transmitted frame uses the layout:
//! `"IMPROV"` (6 B) | version (`0x01`) | type | length (`N`) | data (`N` B) | checksum | `0x0A` (`\n`).
//! The checksum is the 8-bit wrapping sum of all bytes preceding it (excluding the trailing `0x0A`).

use alloc::string::String;
use alloc::vec::Vec;

/// 6-byte Improv Serial packet header magic (`b"IMPROV"`).
pub const IMPROV_MAGIC: &[u8; 6] = b"IMPROV";
/// Supported Improv Serial wire protocol version (`0x01`).
pub const IMPROV_VERSION: u8 = 0x01;

/// Packet type carrying the current [`ImprovState`].
pub const TYPE_CURRENT_STATE: u8 = 0x01;
/// Packet type carrying an [`ImprovError`].
pub const TYPE_ERROR_STATE: u8 = 0x02;
/// Packet type carrying an incoming RPC request from the host.
pub const TYPE_RPC: u8 = 0x03;
/// Packet type carrying an outgoing RPC response from the device.
pub const TYPE_RPC_RESPONSE: u8 = 0x04;

/// RPC command `0x01`: send Wi-Fi SSID and password credentials.
pub const CMD_WIFI_SETTINGS: u8 = 0x01;
/// RPC command `0x02`: query current provisioning state.
pub const CMD_GET_CURRENT_STATE: u8 = 0x02;
/// RPC command `0x03`: query firmware/board identification strings.
pub const CMD_GET_DEVICE_INFO: u8 = 0x03;
/// RPC command `0x04`: trigger a 2.4 GHz Wi-Fi scan and stream results.
pub const CMD_GET_WIFI_NETWORKS: u8 = 0x04;

/// Provisioning state reported by Improv Serial `Current State` packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ImprovState {
    /// Service is stopped and not accepting provisioning commands.
    Stopped = 0x00,
    /// Waiting for physical user authorization on the device.
    AwaitingAuthorization = 0x01,
    /// Authorized and ready to accept Wi-Fi credentials.
    Authorized = 0x02,
    /// Actively attempting to associate and acquire DHCP lease.
    Provisioning = 0x03,
    /// Wi-Fi provisioning succeeded.
    Provisioned = 0x04,
}

/// Error code reported by Improv Serial `Error State` packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ImprovError {
    /// No error.
    NoError = 0x00,
    /// Malformed packet framing, checksum, or RPC arguments.
    InvalidRpc = 0x01,
    /// Unrecognized RPC command byte.
    UnknownRpc = 0x02,
    /// Station association or DHCP lease failed.
    UnableToConnect = 0x03,
    /// Command rejected because provisioning is not authorized.
    NotAuthorized = 0x04,
    /// Unspecified provisioning failure.
    Unknown = 0xFF,
}

#[must_use]
fn wrapping_checksum(bytes: &[u8]) -> u8 {
    let mut sum = 0u8;
    for &b in bytes {
        sum = sum.wrapping_add(b);
    }
    sum
}

#[must_use]
fn encode_single_byte_packet(packet_type: u8, value: u8) -> [u8; 12] {
    let mut pkt = [0u8; 12];
    pkt[0..6].copy_from_slice(IMPROV_MAGIC);
    pkt[6] = IMPROV_VERSION;
    pkt[7] = packet_type;
    pkt[8] = 1;
    pkt[9] = value;
    pkt[10] = wrapping_checksum(&pkt[0..10]);
    pkt[11] = b'\n';
    pkt
}

/// Encode a `Current State` (`0x01`) packet including checksum and trailing `0x0A`.
#[must_use]
pub fn encode_state_packet(state: ImprovState) -> [u8; 12] {
    encode_single_byte_packet(TYPE_CURRENT_STATE, state as u8)
}

/// Encode an `Error State` (`0x02`) packet including checksum and trailing `0x0A`.
#[must_use]
pub fn encode_error_packet(error: ImprovError) -> [u8; 12] {
    encode_single_byte_packet(TYPE_ERROR_STATE, error as u8)
}

/// Encode an `RPC Result` (`0x04`) packet containing length-prefixed UTF-8 strings, checksum, and `0x0A`.
#[must_use]
pub fn encode_rpc_response(cmd: u8, items: &[&str]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(16);
    packet.extend_from_slice(IMPROV_MAGIC);
    packet.push(IMPROV_VERSION);
    packet.push(TYPE_RPC_RESPONSE);
    packet.push(0); // total payload length placeholder at index 8
    packet.push(cmd);
    packet.push(0); // string-list byte length placeholder at index 10

    // Total data length is 2 + total_len and must fit in a single u8 (<= 255 -> total_len <= 253).
    let mut total_len = 0u8;
    for item in items {
        let bytes = item.as_bytes();
        let len = bytes.len().min(255) as u8;
        if usize::from(total_len) + 1 + usize::from(len) > 253 {
            break;
        }
        packet.push(len);
        packet.extend_from_slice(&bytes[..usize::from(len)]);
        total_len = total_len.saturating_add(len).saturating_add(1);
    }
    packet[8] = 2 + total_len;
    packet[10] = total_len;
    packet.push(wrapping_checksum(&packet));
    packet.push(b'\n');
    packet
}

/// Output produced when feeding one byte into [`ImprovParser::feed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseResult {
    /// Frame is still incomplete or synchronized noise was discarded.
    None,
    /// Header, length, type, or checksum validation failed; parser reset.
    InvalidPacket,
    /// Complete RPC command packet decoded cleanly.
    RpcCommand {
        /// Raw RPC command opcode (`CMD_*`).
        cmd: u8,
        /// Command argument payload following the command byte.
        data: Vec<u8>,
    },
}

/// Byte-by-byte streaming parser for incoming Improv Serial packets.
pub struct ImprovParser {
    buffer: [u8; 266],
    position: usize,
}

impl Default for ImprovParser {
    fn default() -> Self {
        Self::new()
    }
}

impl ImprovParser {
    /// Construct an empty parser aligned to byte `0` of the Improv frame header.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buffer: [0u8; 266],
            position: 0,
        }
    }

    /// Consume the next byte from UART and emit a [`ParseResult`] once framed.
    pub fn feed(&mut self, byte: u8) -> ParseResult {
        let pos = self.position;

        let is_valid = match pos {
            0..=5 => byte == IMPROV_MAGIC[pos],
            6 => byte == IMPROV_VERSION,
            _ => true,
        };

        if !is_valid {
            if byte == IMPROV_MAGIC[0] {
                self.buffer[0] = IMPROV_MAGIC[0];
                self.position = 1;
            } else {
                self.position = 0;
            }
            return ParseResult::None;
        }

        self.buffer[pos] = byte;
        self.position += 1;

        if self.position > 8 {
            let data_len = usize::from(self.buffer[8]);
            let expected_total_len = 9 + data_len + 1;

            if self.position == expected_total_len {
                let calculated = wrapping_checksum(&self.buffer[0..(expected_total_len - 1)]);
                self.position = 0;
                if calculated != byte {
                    return ParseResult::InvalidPacket;
                }

                let packet_type = self.buffer[7];
                let payload = &self.buffer[9..(9 + data_len)];
                if packet_type != TYPE_RPC || payload.is_empty() {
                    return ParseResult::InvalidPacket;
                }

                let cmd = payload[0];
                if payload.len() == 1 {
                    return ParseResult::RpcCommand {
                        cmd,
                        data: Vec::new(),
                    };
                }

                let rpc_len = usize::from(payload[1]);
                if payload.len() < 2 + rpc_len {
                    return ParseResult::InvalidPacket;
                }

                return ParseResult::RpcCommand {
                    cmd,
                    data: payload[2..(2 + rpc_len)].to_vec(),
                };
            }
        }

        ParseResult::None
    }
}

/// Parse `CMD_WIFI_SETTINGS` RPC data (`[ssid_len, ssid..., pass_len, pass...]`).
/// Allows an empty password for open networks (`pass_len == 0`) while requiring a non-empty SSID.
#[must_use]
pub fn parse_wifi_settings(data: &[u8]) -> Option<(String, String)> {
    if data.len() < 2 {
        return None;
    }
    let ssid_len = usize::from(data[0]);
    if ssid_len == 0 || data.len() < 1 + ssid_len + 1 {
        return None;
    }
    let ssid_start = 1;
    let ssid_end = ssid_start + ssid_len;
    let ssid = core::str::from_utf8(&data[ssid_start..ssid_end]).ok()?;

    let pass_len = usize::from(data[ssid_end]);
    let pass_start = ssid_end + 1;
    let pass_end = pass_start + pass_len;
    if data.len() < pass_end {
        return None;
    }
    let password = core::str::from_utf8(&data[pass_start..pass_end]).ok()?;

    Some((String::from(ssid), String::from(password)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_rpc_frame(cmd: u8, arg_data: Option<&[u8]>) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(IMPROV_MAGIC);
        pkt.push(IMPROV_VERSION);
        pkt.push(TYPE_RPC);
        match arg_data {
            None => {
                pkt.push(1);
                pkt.push(cmd);
            }
            Some(args) => {
                pkt.push((2 + args.len()) as u8);
                pkt.push(cmd);
                pkt.push(args.len() as u8);
                pkt.extend_from_slice(args);
            }
        }
        pkt.push(wrapping_checksum(&pkt));
        pkt.push(b'\n');
        pkt
    }

    fn feed_all(parser: &mut ImprovParser, bytes: &[u8]) -> Vec<ParseResult> {
        bytes
            .iter()
            .filter_map(|&b| match parser.feed(b) {
                ParseResult::None => None,
                res => Some(res),
            })
            .collect()
    }

    #[test]
    fn state_and_error_packets_include_checksum_and_newline() {
        let state = encode_state_packet(ImprovState::Authorized);
        assert_eq!(&state[0..6], b"IMPROV");
        assert_eq!(state[6], 0x01);
        assert_eq!(state[7], 0x01);
        assert_eq!(state[8], 0x01);
        assert_eq!(state[9], 0x02);
        assert_eq!(state[10], wrapping_checksum(&state[0..10]));
        assert_eq!(state[11], 0x0A);

        let err = encode_error_packet(ImprovError::UnableToConnect);
        assert_eq!(&err[0..6], b"IMPROV");
        assert_eq!(err[7], 0x02);
        assert_eq!(err[9], 0x03);
        assert_eq!(err[10], wrapping_checksum(&err[0..10]));
        assert_eq!(err[11], 0x0A);
    }

    #[test]
    fn rpc_response_encodes_items_and_empty_terminator() {
        let pkt = encode_rpc_response(CMD_GET_DEVICE_INFO, &["pala-one", "0.2.0", "ESP32-S3"]);
        assert_eq!(&pkt[0..6], b"IMPROV");
        assert_eq!(pkt[7], TYPE_RPC_RESPONSE);
        assert_eq!(pkt[9], CMD_GET_DEVICE_INFO);
        assert_eq!(*pkt.last().unwrap(), 0x0A);
        let csum_idx = pkt.len() - 2;
        assert_eq!(pkt[csum_idx], wrapping_checksum(&pkt[0..csum_idx]));

        let empty = encode_rpc_response(CMD_GET_WIFI_NETWORKS, &[]);
        assert_eq!(empty[8], 2);
        assert_eq!(empty[9], CMD_GET_WIFI_NETWORKS);
        assert_eq!(empty[10], 0);
        assert_eq!(empty[11], wrapping_checksum(&empty[0..11]));
        assert_eq!(empty[12], 0x0A);
    }

    #[test]
    fn parser_handles_resync_noise_newlines_and_commands() {
        let mut parser = ImprovParser::new();

        // Noise including a false 'I' start, followed by valid zero-arg 2-byte and 1-byte commands
        let mut stream = Vec::from(&b"\r\njunkIbadIMPR\n"[..]);
        stream.extend_from_slice(&build_rpc_frame(CMD_GET_CURRENT_STATE, Some(&[])));
        stream.extend_from_slice(&build_rpc_frame(CMD_GET_DEVICE_INFO, None));

        let results = feed_all(&mut parser, &stream);
        assert_eq!(
            results,
            alloc::vec![
                ParseResult::RpcCommand {
                    cmd: CMD_GET_CURRENT_STATE,
                    data: Vec::new(),
                },
                ParseResult::RpcCommand {
                    cmd: CMD_GET_DEVICE_INFO,
                    data: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn parser_rejects_bad_checksum_and_truncated_rpc_args() {
        let mut parser = ImprovParser::new();

        let mut bad_csum = build_rpc_frame(CMD_GET_WIFI_NETWORKS, Some(&[]));
        let csum_idx = bad_csum.len() - 2;
        bad_csum[csum_idx] ^= 0xFF;
        assert_eq!(
            feed_all(&mut parser, &bad_csum),
            alloc::vec![ParseResult::InvalidPacket]
        );

        // Truncated RPC payload: claims rpc_len = 5, but data_len = 3 (only 1 arg byte follows len)
        let mut trunc = alloc::vec![b'I', b'M', b'P', b'R', b'O', b'V', 1, TYPE_RPC, 3, CMD_WIFI_SETTINGS, 5, b'x'];
        trunc.push(wrapping_checksum(&trunc));
        trunc.push(b'\n');
        assert_eq!(
            feed_all(&mut parser, &trunc),
            alloc::vec![ParseResult::InvalidPacket]
        );
    }

    #[test]
    fn parses_wpa2_and_open_wifi_settings() {
        let wpa_args = [4, b'H', b'o', b'm', b'e', 4, b'p', b'a', b's', b's'];
        assert_eq!(
            parse_wifi_settings(&wpa_args),
            Some((String::from("Home"), String::from("pass")))
        );

        let open_args = [4, b'F', b'r', b'e', b'e', 0];
        assert_eq!(
            parse_wifi_settings(&open_args),
            Some((String::from("Free"), String::new()))
        );

        let empty_ssid = [0, 3, b'a', b'b', b'c'];
        assert_eq!(parse_wifi_settings(&empty_ssid), None);
    }
}
