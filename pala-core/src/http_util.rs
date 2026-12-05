use alloc::{format, string::String, vec::Vec};
use core::fmt::Write as _;

/// Decode percent-encoded and `+`-encoded URL components.
#[must_use]
pub fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = core::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| String::from(input))
}

/// Extract a query parameter value from the first HTTP request line.
#[must_use]
pub fn extract_query_param(req: &str, key: &str) -> Option<String> {
    let first_line = req.lines().next()?;
    let query_start = first_line.find('?')?;
    let query_end = first_line[query_start..]
        .find(' ')
        .map_or(first_line.len(), |i| query_start + i);
    let query = &first_line[query_start + 1..query_end];
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key {
                return Some(url_decode(v));
            }
    }
    None
}

/// Parse `Content-Length` case-insensitively from raw HTTP headers.
#[must_use]
pub fn parse_content_length(headers: &str) -> Option<usize> {
    for line in headers.split("\r\n") {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("Content-Length")
        {
            return value.trim().parse::<usize>().ok();
        }
    }
    None
}

/// Sanitize a filename into a flat `/name\0` `LittleFS` path buffer.
///
/// Rejects empty names, directory traversal, internal dotfiles (leading `.`),
/// ASCII control characters, and names exceeding `LittleFS`'s 62-byte flat limit.
#[must_use]
pub fn sanitize_flat_filename(filename: &str) -> Option<&str> {
    let clean = filename.rsplit(['/', '\\']).next().unwrap_or(filename).trim();
    if clean.is_empty()
        || clean.starts_with('.')
        || clean.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return None;
    }
    if clean.len() > 62 {
        return None;
    }
    Some(clean)
}

/// Format a `LittleFS` sidecar path (`/.<name>.<ext>\0`) into a 64-byte buffer.
///
/// Truncates `filename` on a valid UTF-8 boundary so `'/'`, `'.'`, `name`, `'.'`, `ext`,
/// and the trailing NUL terminator always fit within 64 bytes (`4 + copy_len + ext.len() <= 64`).
#[must_use]
pub fn format_meta_path_nul<'a>(
    filename: &str,
    ext: &[u8],
    buf: &'a mut [u8; 64],
) -> Option<&'a str> {
    let max_name = 64usize.checked_sub(4 + ext.len())?;
    if max_name == 0 || ext.is_empty() {
        return None;
    }
    let name_bytes = filename.as_bytes();
    let mut copy_len = core::cmp::min(name_bytes.len(), max_name);
    while copy_len > 0 && !filename.is_char_boundary(copy_len) {
        copy_len -= 1;
    }
    if copy_len == 0 {
        return None;
    }
    buf[0] = b'/';
    buf[1] = b'.';
    buf[2..2 + copy_len].copy_from_slice(&name_bytes[..copy_len]);
    buf[2 + copy_len] = b'.';
    let ext_start = 3 + copy_len;
    buf[ext_start..ext_start + ext.len()].copy_from_slice(ext);
    buf[ext_start + ext.len()] = 0;
    core::str::from_utf8(&buf[..=ext_start + ext.len()]).ok()
}

/// Escape HTML/attribute special characters.
#[must_use]
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// Format a byte count into a human-readable KB/MB string.
#[must_use]
pub fn format_bytes(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        let mb_tenths = (bytes * 10) / (1024 * 1024);
        format!("{}.{} MB", mb_tenths / 10, mb_tenths % 10)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// Format discovered Wi-Fi networks as a JSON array with safely escaped SSIDs.
#[must_use]
pub fn format_wifi_scan_json(networks: &[(String, i8, bool)]) -> String {
    let mut out = String::from("[");
    for (idx, (ssid, rssi, secure)) in networks.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"ssid\":\"");
        for ch in ssid.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if (c as u32) < 0x20 => {
                    let _ = write!(out, "\\u{:04x}", c as u32);
                }
                c => out.push(c),
            }
        }
        let _ = write!(out, "\",\"rssi\":{rssi},\"secure\":{secure}}}");
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_urls_and_queries() {
        assert_eq!(url_decode("My%20Book+v2%21.txt"), "My Book v2!.txt");
        let req = "POST /upload?file=Dune%201.txt&overwrite=0 HTTP/1.1\r\nContent-Length: 42\r\n\r\n";
        assert_eq!(extract_query_param(req, "file").as_deref(), Some("Dune 1.txt"));
        assert_eq!(extract_query_param(req, "overwrite").as_deref(), Some("0"));
        assert_eq!(extract_query_param(req, "missing"), None);
    }

    #[test]
    fn parses_content_length_case_insensitively() {
        let headers = "POST /upload HTTP/1.1\r\nhost: 192.168.71.1\r\ncontent-length: 12345\r\n";
        assert_eq!(parse_content_length(headers), Some(12345));
        assert_eq!(parse_content_length("POST /upload HTTP/1.1\r\n"), None);
        assert_eq!(
            parse_content_length("POST /upload HTTP/1.1\r\nContent-Length: nope\r\n"),
            None
        );
    }

    #[test]
    fn sanitizes_filenames_against_traversal_and_dotfiles() {
        assert_eq!(sanitize_flat_filename("../../etc/passwd"), Some("passwd"));
        assert_eq!(sanitize_flat_filename(".."), None);
        assert_eq!(sanitize_flat_filename("."), None);
        assert_eq!(sanitize_flat_filename(".wifi_pass"), None);
        assert_eq!(sanitize_flat_filename("/.settings"), None);
        assert_eq!(sanitize_flat_filename(""), None);
        assert_eq!(sanitize_flat_filename("bad\0name"), None);
        assert_eq!(sanitize_flat_filename("bad\nname.txt"), None);
    }

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(4096), "4 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 + 512 * 1024), "3.5 MB");
    }

    #[test]
    fn formats_meta_paths_without_overflow_for_long_and_utf8_names() {
        for len in [1usize, 58, 59, 60, 61, 62, 80] {
            let name = "a".repeat(len);
            for ext in [b"p".as_slice(), b"h".as_slice(), b"bm".as_slice()] {
                let mut buf = [0u8; 64];
                let path = format_meta_path_nul(&name, ext, &mut buf).unwrap();
                assert!(path.len() <= 64);
                assert!(path.ends_with('\0'));
                let ext_str = core::str::from_utf8(ext).unwrap();
                assert!(path.trim_end_matches('\0').ends_with(&format!(".{ext_str}")));
            }
        }

        // 58 ASCII bytes + 3-byte UTF-8 char crosses the 58/59/60 boundary for bm/p/h
        let utf8_name = format!("{}日.pbt", "x".repeat(58));
        let mut buf = [0u8; 64];
        let bm = format_meta_path_nul(&utf8_name, b"bm", &mut buf).unwrap();
        assert_eq!(bm, format!("/.{}.bm\0", "x".repeat(58)));
        assert!(bm.len() <= 64);

        let mut buf = [0u8; 64];
        assert_eq!(format_meta_path_nul("", b"p", &mut buf), None);
        assert_eq!(format_meta_path_nul("book.txt", b"", &mut buf), None);
        assert_eq!(format_meta_path_nul("book.txt", &[b'x'; 60], &mut buf), None);
    }

    #[test]
    fn formats_and_escapes_wifi_scan_json() {
        let nets = [
            (alloc::string::String::from("Home\"Net\\1\n"), -52i8, true),
            (alloc::string::String::from("CafeGuest"), -74i8, false),
        ];
        assert_eq!(
            format_wifi_scan_json(&nets),
            "[{\"ssid\":\"Home\\\"Net\\\\1\\u000a\",\"rssi\":-52,\"secure\":true},{\"ssid\":\"CafeGuest\",\"rssi\":-74,\"secure\":false}]"
        );
        assert_eq!(format_wifi_scan_json(&[]), "[]");
    }
}
