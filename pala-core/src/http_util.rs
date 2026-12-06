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

/// Find the raw (undecoded) value slice for query parameter `key` on the first HTTP request line.
#[must_use]
pub fn find_query_raw<'a>(req: &'a str, key: &str) -> Option<&'a str> {
    let first_line = req.lines().next()?;
    let query_start = first_line.find('?')?;
    let query_end = first_line[query_start..]
        .find(' ')
        .map_or(first_line.len(), |i| query_start + i);
    let query = &first_line[query_start + 1..query_end];
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(v);
        }
    }
    None
}

/// Extract a query parameter value from the first HTTP request line.
#[must_use]
pub fn extract_query_param(req: &str, key: &str) -> Option<String> {
    find_query_raw(req, key).map(url_decode)
}

/// Parse an integer `u8` query parameter from the first HTTP request line.
#[must_use]
pub fn parse_query_u8(req: &str, key: &str) -> Option<u8> {
    find_query_raw(req, key)?.parse::<u8>().ok()
}

/// Parse a boolean query parameter (`1`/`true` or `0`/`false`) from the HTTP request line.
#[must_use]
pub fn parse_query_bool(req: &str, key: &str) -> Option<bool> {
    match find_query_raw(req, key)? {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

/// Validate a book rename request, returning sanitized `(old_name, new_name)` or an HTTP error pair.
///
/// Rejects path traversal, `sleep.bin`, invalid lengths, and cross-format `.txt`/`.pbt` renames.
///
/// # Errors
/// Returns `(http_status, message)` when either filename is invalid, targets `sleep.bin`,
/// or attempts to change between `.txt` and `.pbt`.
pub fn validate_rename_names<'a>(
    old_name: &'a str,
    new_name: &'a str,
) -> Result<(&'a str, &'a str), (&'static str, &'static str)> {
    if old_name.contains(['/', '\\']) || new_name.contains(['/', '\\']) {
        return Err(("400 Bad Request", "Filenames cannot include directories."));
    }
    let Some(old_clean) = sanitize_flat_filename(old_name) else {
        return Err(("400 Bad Request", "Invalid source filename."));
    };
    let Some(new_clean) = sanitize_flat_filename(new_name) else {
        return Err(("400 Bad Request", "Invalid target filename."));
    };
    if old_clean == "sleep.bin" || new_clean == "sleep.bin" {
        return Err(("400 Bad Request", "Cannot rename sleep.bin."));
    }
    if !crate::pbt::is_book_filename(old_clean) || !crate::pbt::is_book_filename(new_clean) {
        return Err((
            "400 Bad Request",
            "Only .txt and .pbt books can be renamed.",
        ));
    }
    if crate::pbt::is_pbt_filename(old_clean) != crate::pbt::is_pbt_filename(new_clean) {
        return Err((
            "400 Bad Request",
            "Keep the same file extension (.txt or .pbt).",
        ));
    }
    Ok((old_clean, new_clean))
}

/// Append `input` to `out` escaped for embedding inside a JSON string literal (without quotes).
pub fn push_escaped_json_str(out: &mut String, input: &str) {
    out.reserve(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

/// Escape a string for embedding inside a JSON string literal (without outer quotes).
#[must_use]
pub fn escape_json_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    push_escaped_json_str(&mut out, input);
    out
}

/// Parse `Content-Length` case-insensitively from raw HTTP headers.
#[must_use]
pub fn parse_content_length(headers: &str) -> Option<usize> {
    for line in headers.lines() {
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
    const ONE_MB: usize = 1024 * 1024;
    if bytes >= ONE_MB {
        let whole_mb = bytes / ONE_MB;
        let rem = bytes % ONE_MB;
        let tenths = (rem * 10) / ONE_MB;
        format!("{whole_mb}.{tenths} MB")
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
        push_escaped_json_str(&mut out, ssid);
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
        assert_eq!(find_query_raw(req, "file"), Some("Dune%201.txt"));
        assert_eq!(extract_query_param(req, "file").as_deref(), Some("Dune 1.txt"));
        assert_eq!(extract_query_param(req, "overwrite").as_deref(), Some("0"));
        assert_eq!(extract_query_param(req, "missing"), None);
    }

    #[test]
    fn parses_content_length_case_insensitively() {
        let headers = "POST /upload HTTP/1.1\r\nhost: 192.168.71.1\r\ncontent-length: 12345\r\n";
        assert_eq!(parse_content_length(headers), Some(12345));
        assert_eq!(parse_content_length("POST /upload HTTP/1.1\nContent-Length: 99\n"), Some(99));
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

    #[test]
    fn parses_query_u8_and_bool() {
        let req = "POST /settings?ff=1&fs=3&dm=true&hp=0&rt=false&bad=xyz HTTP/1.1\r\n";
        assert_eq!(parse_query_u8(req, "ff"), Some(1));
        assert_eq!(parse_query_u8(req, "fs"), Some(3));
        assert_eq!(parse_query_u8(req, "bad"), None);
        assert_eq!(parse_query_u8(req, "missing"), None);
        assert_eq!(parse_query_bool(req, "dm"), Some(true));
        assert_eq!(parse_query_bool(req, "hp"), Some(false));
        assert_eq!(parse_query_bool(req, "rt"), Some(false));
        assert_eq!(parse_query_bool(req, "bad"), None);
    }

    #[test]
    fn validates_rename_names_and_escapes_json() {
        assert_eq!(
            validate_rename_names("Dune.txt", "Dune 1.txt"),
            Ok(("Dune.txt", "Dune 1.txt"))
        );
        assert_eq!(
            validate_rename_names("Dune.pbt", "Dune 1.PBT"),
            Ok(("Dune.pbt", "Dune 1.PBT"))
        );
        assert!(validate_rename_names("Dune.pbt", "Dune.txt").is_err());
        assert!(validate_rename_names("Dune.txt", "Dune.exe").is_err());
        assert!(validate_rename_names("foo.bin", "bar.txt").is_err());
        assert!(validate_rename_names("sleep.bin", "other.bin").is_err());
        assert!(validate_rename_names("a.txt", "sleep.bin").is_err());
        assert!(validate_rename_names("../bad.txt", "good.txt").is_err());
        assert_eq!(escape_json_str("Ch 1: \"Intro\"\\1\t"), "Ch 1: \\\"Intro\\\"\\\\1\\u0009");
    }
}
