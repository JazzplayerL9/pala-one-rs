//! Non-blocking multi-socket HTTP/1.1 server for the Pala One Web Portal.
//!
//! Manages a pool of concurrent TCP sockets (`HTTP_SOCKET_COUNT` = 3) on port 80:
//! - `GET /`: Streams `index.html` in parts, injecting the live `LittleFS` book list and
//!   free-space calculation without buffering the entire page in RAM.
//! - `GET /favicon.ico`: Returns `204 No Content` immediately so browsers do not stall.
//! - `GET /book-text?file=...`: Streams decoded UTF-8 book text (`.txt` or `.pbt`) for
//!   in-browser full-text search & jump.
//! - `GET /bookmarks?file=...`: Exports saved bookmarks (`offset`, `percent`, `label`) as JSON.
//! - `POST /upload?file=...`: Validates filename & free space (`507`), rejects existing
//!   files unless `&overwrite=1` (`409`), validates `.pbt` containers incrementally on
//!   completion, and streams incoming bytes through an 8 KiB RAM buffer to `LittleFS`.
//! - `POST /progress?file=...&pct=...` or `&offset=...`: Rejects concurrent uploads with
//!   `409 Conflict`, otherwise jumps reading progress with UTF-8/word boundary snapping.
//! - `POST /del?file=...`: Rejects concurrent uploads with `409 Conflict`, otherwise deletes
//!   a book (plus sidecars) or screensaver from `LittleFS`.
//! - `POST /wifi?ssid=...&pass=...`: Persists Station Wi-Fi credentials to `LittleFS`.

extern crate alloc;
use alloc::boxed::Box;
use alloc::vec::Vec;
use alloc::{format, string::String};
use core::fmt::Write as _;
use littlefs2::fs::Filesystem;
use littlefs2::io::Write as _;
use log::{error, info};
use pala_core::bookmarks::decode_bookmarks;
use pala_core::http_util::{
    escape_html, extract_query_param, format_bytes, format_meta_path_nul, parse_content_length,
    sanitize_flat_filename,
};
use pala_core::pbt::is_pbt_filename;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;

use crate::book_stream::{BookStream, PbtValidationStep, PbtValidator, logical_book_size};

pub enum HttpState {
    Idle,
    ReadingHeaders {
        buf: Vec<u8>,
    },
    SendingHeaders {
        headers: String,
        book_list: String,
        free_space: String,
        offset: usize,
    },
    SendingPart1 {
        book_list: String,
        free_space: String,
        offset: usize,
    },
    SendingBookList {
        books: String,
        free_space: String,
        offset: usize,
    },
    SendingPart2 {
        free_space: String,
        offset: usize,
    },
    SendingFreeSpace {
        space: String,
        offset: usize,
    },
    SendingPart3 {
        offset: usize,
    },
    StreamingBookText {
        headers: String,
        header_offset: usize,
        stream: BookStream,
        text_offset: usize,
        chunk: Vec<u8>,
        chunk_pos: usize,
    },
    ReceivingUpload {
        filename: String,
        remaining: usize,
        buffer: Vec<u8>,
    },
    ValidatingPbt {
        filename: String,
        validator: Box<PbtValidator>,
    },
    WaitingWifiScan,
    SendingResponse {
        response: String,
        offset: usize,
    },
}

struct HttpConnection {
    socket_handle: SocketHandle,
    state: HttpState,
    last_activity_ms: u64,
    was_active: bool,
}

pub struct HttpServer {
    connections: Vec<HttpConnection>,
    battery: pala_core::battery::BatteryStatus,
    pub had_activity: bool,
}

const INDEX_HTML: &str = include_str!("index.html");
const UPLOAD_BUF_SIZE: usize = 8192;
const PBT_VALIDATE_BLOCKS_PER_TICK: usize = 4;
const MAX_HEADER_BYTES: usize = 4096;
const IDLE_CONNECTED_TIMEOUT_MS: u64 = 10_000;
const HEADER_TIMEOUT_MS: u64 = 10_000;
const TRANSFER_TIMEOUT_MS: u64 = 30_000;

fn build_lfs_path<'a>(
    filename: &str,
    path_buf: &'a mut [u8; 64],
) -> Option<&'a littlefs2::path::Path> {
    let clean = sanitize_flat_filename(filename)?;
    let name_bytes = clean.as_bytes();
    path_buf[0] = b'/';
    path_buf[1..=name_bytes.len()].copy_from_slice(name_bytes);
    path_buf[1 + name_bytes.len()] = 0;
    let path_str = core::str::from_utf8(&path_buf[..=(1 + name_bytes.len())]).ok()?;
    littlefs2::path::Path::from_str_with_nul(path_str).ok()
}

/// Send next slice chunk; returns `(finished, bytes_written)`.
fn send_slice_step(socket: &mut tcp::Socket, data: &[u8], offset: &mut usize) -> (bool, usize) {
    if !socket.can_send() {
        return (false, 0);
    }
    let chunk = &data[*offset..];
    if chunk.is_empty() {
        return (true, 0);
    }
    if let Ok(written) = socket.send_slice(chunk) {
        *offset += written;
        return (*offset >= data.len(), written);
    }
    (false, 0)
}

fn free_space_bytes(fs: &Filesystem<'_, crate::storage::PalaStorage>) -> usize {
    fs.available_blocks()
        .map_or(0, |blocks| blocks * crate::storage::BLOCK_SIZE)
}

fn free_space_str(fs: &Filesystem<'_, crate::storage::PalaStorage>) -> String {
    match fs.available_blocks() {
        Ok(blocks) => format_bytes(blocks * crate::storage::BLOCK_SIZE),
        Err(_) => String::from("Unknown"),
    }
}

fn build_meta_path<'a>(
    filename: &str,
    ext: &[u8],
    buf: &'a mut [u8; 64],
) -> Option<&'a littlefs2::path::Path> {
    let clean = sanitize_flat_filename(filename)?;
    let path_str = format_meta_path_nul(clean, ext, buf)?;
    littlefs2::path::Path::from_str_with_nul(path_str).ok()
}

fn remove_book_sidecars(fs: &mut Filesystem<'_, crate::storage::PalaStorage>, filename: &str) {
    for ext in [b"p".as_slice(), b"h".as_slice(), b"bm".as_slice(), b"pc".as_slice()] {
        let mut meta_buf = [0u8; 64];
        if let Some(meta_path) = build_meta_path(filename, ext, &mut meta_buf) {
            let _ = fs.remove(meta_path);
        }
    }
}

fn read_book_offset(fs: &Filesystem<'_, crate::storage::PalaStorage>, filename: &str) -> usize {
    let mut buf = [0u8; 64];
    let Some(path) = build_meta_path(filename, b"p", &mut buf) else {
        return 0;
    };
    let mut offset = 0;
    let _ = fs.open_file_and_then(path, |file| {
        let mut raw = [0u8; 16];
        let mut len = 0;
        while len < raw.len() {
            match file.read(&mut raw[len..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => len += n,
            }
        }
        if let Ok(s) = core::str::from_utf8(&raw[..len])
            && let Ok(val) = s.trim().parse::<usize>()
        {
            offset = val;
        }
        Ok(())
    });
    offset
}

fn set_book_progress(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    settings: &crate::settings::DeviceSettings,
    filename: &str,
    target_pct: Option<usize>,
    target_byte_offset: Option<usize>,
    target_page: Option<usize>,
) -> bool {
    let final_offset = if let Some(page_1based) = target_page {
        if page_1based == 0 {
            return false;
        }
        let Some((offset, _resolved)) = crate::ui::reader::resolve_page_offset_for_page(
            filename,
            page_1based - 1,
            fs,
            settings,
        ) else {
            return false;
        };
        offset
    } else {
        let Some(mut stream) = BookStream::open(filename, fs) else {
            return false;
        };
        let logical_size = stream.logical_size();

        let (raw_offset, snap_word) = if let Some(off) = target_byte_offset {
            (off.min(logical_size.saturating_sub(1)), false)
        } else if let Some(pct) = target_pct {
            let clamped_pct = pct.min(100);
            if clamped_pct == 100 {
                (logical_size.saturating_sub(256), logical_size > 256)
            } else {
                (
                    ((logical_size as u64 * clamped_pct as u64) / 100) as usize,
                    clamped_pct > 0,
                )
            }
        } else {
            return false;
        };

        let mut probe = [0u8; 64];
        let read_len = stream.read_at(fs, raw_offset, &mut probe);
        let mut adj = 0usize;
        while adj < read_len && (probe[adj] & 0xC0) == 0x80 {
            adj += 1;
        }
        if snap_word {
            let mut ws = adj;
            while ws < read_len && ws < adj + 32 && !probe[ws].is_ascii_whitespace() {
                ws += 1;
            }
            while ws < read_len && ws < adj + 40 && probe[ws].is_ascii_whitespace() {
                ws += 1;
            }
            if ws < read_len {
                adj = ws;
            }
        }
        (raw_offset + adj).min(logical_size)
    };

    let mut prog_buf = [0u8; 64];
    let Some(prog_path) = build_meta_path(filename, b"p", &mut prog_buf) else {
        return false;
    };
    let offset_str = format!("{final_offset}");
    let saved = fs
        .open_file_with_options_and_then(
            |opts| opts.write(true).create(true).truncate(true),
            prog_path,
            |file| {
                file.write_all(offset_str.as_bytes())?;
                Ok(())
            },
        )
        .is_ok();

    let mut hist_buf = [0u8; 64];
    if let Some(hist_path) = build_meta_path(filename, b"h", &mut hist_buf) {
        let _ = fs.remove(hist_path);
    }
    saved
}

fn reset_book_progress(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> bool {
    let mut path_buf = [0u8; 64];
    let Some(path) = build_lfs_path(filename, &mut path_buf) else {
        return false;
    };
    if fs.metadata(path).is_err() {
        return false;
    }
    for ext in [b"p".as_slice(), b"h".as_slice()] {
        let mut meta_buf = [0u8; 64];
        if let Some(meta_path) = build_meta_path(filename, ext, &mut meta_buf) {
            let _ = fs.remove(meta_path);
        }
    }
    true
}

fn rename_book(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    old_name: &str,
    new_name: &str,
) -> Result<(), (&'static str, &'static str)> {
    let Some(old_clean) = sanitize_flat_filename(old_name) else {
        return Err(("400 Bad Request", "Invalid source filename."));
    };
    let Some(new_clean) = sanitize_flat_filename(new_name) else {
        return Err(("400 Bad Request", "Invalid target filename."));
    };
    if old_clean == "sleep.bin" || new_clean == "sleep.bin" {
        return Err(("400 Bad Request", "Cannot rename sleep.bin."));
    }
    if is_pbt_filename(old_clean) != is_pbt_filename(new_clean) {
        return Err((
            "400 Bad Request",
            "Keep the same file extension (.txt or .pbt).",
        ));
    }
    let mut old_buf = [0u8; 64];
    let Some(old_path) = build_lfs_path(old_clean, &mut old_buf) else {
        return Err(("400 Bad Request", "Invalid source filename."));
    };
    let mut new_buf = [0u8; 64];
    let Some(new_path) = build_lfs_path(new_clean, &mut new_buf) else {
        return Err(("400 Bad Request", "Target filename is too long."));
    };
    if fs.metadata(old_path).is_err() {
        return Err(("404 Not Found", "Source book not found."));
    }
    if old_clean == new_clean {
        return Ok(());
    }
    if fs.metadata(new_path).is_ok() {
        return Err(("409 Conflict", "A file with that name already exists."));
    }
    if fs.rename(old_path, new_path).is_err() {
        return Err(("500 Internal Server Error", "Failed to rename book."));
    }
    for ext in [
        b"p".as_slice(),
        b"h".as_slice(),
        b"bm".as_slice(),
        b"pc".as_slice(),
    ] {
        let mut old_mp_buf = [0u8; 64];
        if let Some(old_mp) = build_meta_path(old_clean, ext, &mut old_mp_buf)
            && fs.metadata(old_mp).is_ok()
        {
            let mut new_mp_buf = [0u8; 64];
            if let Some(new_mp) = build_meta_path(new_clean, ext, &mut new_mp_buf) {
                let _ = fs.rename(old_mp, new_mp);
            } else {
                let _ = fs.remove(old_mp);
            }
        }
    }
    crate::settings::rename_last_book_if_matches(fs, old_clean, new_clean);
    Ok(())
}

fn remove_upload_if_incomplete(
    state: &HttpState,
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
) {
    if let HttpState::ReceivingUpload { filename, .. }
    | HttpState::ValidatingPbt { filename, .. } = state
    {
        let mut path_buf = [0u8; 64];
        if let Some(path) = build_lfs_path(filename, &mut path_buf) {
            let _ = fs.remove(path);
        }
    }
}

fn start_finalize_upload(
    filename: String,
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
) -> HttpState {
    if is_pbt_filename(&filename) {
        let mut path_buf = [0u8; 64];
        let Some(path) = build_lfs_path(&filename, &mut path_buf) else {
            return HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Invalid filename"),
                offset: 0,
            };
        };
        match PbtValidator::begin(path, fs) {
            Ok(validator) => HttpState::ValidatingPbt {
                filename,
                validator: Box::new(validator),
            },
            Err(e) => {
                error!("Invalid PBT1 upload '{filename}': {e:?}");
                let _ = fs.remove(path);
                HttpState::SendingResponse {
                    response: text_response("400 Bad Request", "Invalid or corrupted PBT1 file."),
                    offset: 0,
                }
            }
        }
    } else {
        HttpState::SendingResponse {
            response: text_response("200 OK", "OK"),
            offset: 0,
        }
    }
}

fn safe_disposition_stem(filename: &str) -> String {
    let stem = filename
        .strip_suffix(".txt")
        .or_else(|| filename.strip_suffix(".pbt"))
        .or_else(|| filename.strip_suffix(".TXT"))
        .or_else(|| filename.strip_suffix(".PBT"))
        .unwrap_or(filename);
    let mut out = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ' ' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        String::from("book")
    } else {
        out
    }
}

fn export_bookmarks_text(
    fs: &Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> String {
    let mut bm_buf = [0u8; 64];
    let mut marks = Vec::new();
    if let Some(path) = build_meta_path(filename, b"bm", &mut bm_buf) {
        let _ = fs.open_file_and_then(path, |file| {
            let cap = file.len().unwrap_or(0).clamp(1, 4096);
            let mut raw = alloc::vec![0u8; cap];
            let mut total = 0;
            while total < raw.len() {
                match file.read(&mut raw[total..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => total += n,
                }
            }
            marks = decode_bookmarks(&raw[..total]);
            Ok(())
        });
    }
    let mut body = format!("Bookmarks for {filename}\n\n");
    if marks.is_empty() {
        body.push_str("No bookmarks saved.\n");
    } else {
        for bm in marks {
            if bm.label.contains("(byte ") {
                let _ = writeln!(body, "- {}", bm.label);
            } else {
                let _ = writeln!(body, "- {} (byte {})", bm.label, bm.offset);
            }
        }
    }
    body
}

fn build_book_list(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    settings: &crate::settings::DeviceSettings,
) -> String {
    let mut entries: Vec<(String, usize)> = Vec::new();
    let _ = fs.read_dir_and_then(littlefs2::path!("/"), |dir| {
        for entry in dir.flatten() {
            if entry.file_type().is_file() {
                let name_str: &str = entry.file_name().as_ref();
                if !name_str.starts_with('.') {
                    entries.push((String::from(name_str), entry.metadata().len()));
                }
            }
        }
        Ok(())
    });

    pala_core::insertion_sort_by(&mut entries, |(a, _), (b, _)| {
        let a_sleep = a == "sleep.bin";
        let b_sleep = b == "sleep.bin";
        a_sleep.cmp(&b_sleep).then_with(|| {
            a.bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
        })
    });

    let mut book_list = String::new();
    for (name, size) in entries {
        let escaped = escape_html(&name);
        let size_str = format_bytes(size);
        if name == "sleep.bin" {
            let _ = write!(
                book_list,
                "<li class='book-item'><div class='book-info'><span class='book-title'>{escaped}</span><span class='book-meta'>{size_str} &middot; Lock screen</span></div><button class='btn-delete' data-file=\"{escaped}\" onclick=\"deleteBook(this.dataset.file)\">Delete</button></li>"
            );
        } else {
            let logical_size = logical_book_size(&name, fs).unwrap_or(size);
            let offset = read_book_offset(fs, &name);
            let pct = pala_core::progress_percent(offset, logical_size);
            let page_info = crate::ui::reader::read_cached_page_info(
                &name,
                logical_size,
                offset,
                fs,
                settings,
            );
            let progress_meta = match page_info {
                Some((cur, total, true)) => format!("p.{cur}/{total} ({pct}%)"),
                Some((cur, _, false)) => format!("p.{cur} ({pct}%)"),
                None => format!("{pct}% read"),
            };
            let current_page_attr = page_info.map_or(0, |(cur, _, _)| cur);
            let reset_btn = if offset > 0 {
                format!(
                    "<button class='btn-delete' style='color:#94a3b8;border-color:rgba(148,163,184,0.35);' data-file=\"{escaped}\" onclick=\"resetProgress(this.dataset.file)\">Reset</button>"
                )
            } else {
                String::new()
            };
            let tag = if is_pbt_filename(&name) {
                " &middot; PBT"
            } else {
                ""
            };
            let _ = write!(
                book_list,
                "<li class='book-item'><div class='book-info'><span class='book-title'>{escaped}</span><span class='book-meta'>{size_str}{tag} &middot; {progress_meta}</span></div><div style='display:flex;gap:0.35rem;flex-wrap:wrap;'><button class='btn-delete' style='color:#a78bfa;border-color:rgba(167,139,250,0.35);' data-file=\"{escaped}\" onclick=\"openSearch(this.dataset.file)\">Find</button><button class='btn-delete' style='color:var(--accent);border-color:rgba(56,189,248,0.35);' data-file=\"{escaped}\" data-pct=\"{pct}\" data-page=\"{current_page_attr}\" onclick=\"setProgress(this.dataset.file, Number(this.dataset.pct), Number(this.dataset.page))\">Jump</button>{reset_btn}<button class='btn-delete' style='color:#60a5fa;border-color:rgba(96,165,250,0.35);' data-file=\"{escaped}\" onclick=\"renameBook(this.dataset.file)\">Rename</button><button class='btn-delete' style='color:#34d399;border-color:rgba(52,211,153,0.35);' data-file=\"{escaped}\" onclick=\"downloadBook(this.dataset.file)\">Save</button><button class='btn-delete' style='color:#fbbf24;border-color:rgba(251,191,36,0.35);' data-file=\"{escaped}\" onclick=\"downloadBookmarks(this.dataset.file)\">BM</button><button class='btn-delete' data-file=\"{escaped}\" onclick=\"deleteBook(this.dataset.file)\">Delete</button></div></li>"
            );
        }
    }
    if book_list.is_empty() {
        book_list.push_str("<li class='book-item'><div class='book-info'><span class='book-title'>No books found</span><span class='book-meta'>Upload some!</span></div></li>");
    }
    book_list
}

fn text_response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {}\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        status,
        body.len(),
        body
    )
}

fn json_response(json: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{json}",
        json.len()
    )
}

fn parse_query_u8(req: &str, key: &str) -> Option<u8> {
    extract_query_param(req, key)?.parse::<u8>().ok()
}

fn parse_query_bool(req: &str, key: &str) -> Option<bool> {
    match extract_query_param(req, key)?.as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn format_settings_json(s: &crate::settings::DeviceSettings) -> String {
    format!(
        "{{\"font_family\":{},\"font_size\":{},\"line_spacing\":{},\"margins\":{},\"status_bar_mode\":{},\"sleep_timeout\":{},\"full_refresh_every\":{},\"half_para_gaps\":{},\"bionic_reading\":{},\"dark_mode\":{},\"rotate_180\":{},\"keep_page_on_sleep\":{}}}",
        s.font_family,
        s.font_size,
        s.line_spacing,
        s.margins,
        s.status_bar_mode,
        s.sleep_timeout,
        s.full_refresh_every,
        s.half_para_gaps,
        s.bionic_reading,
        s.dark_mode,
        s.rotate_180,
        s.keep_page_on_sleep
    )
}

fn apply_settings_query(req: &str, settings: &mut crate::settings::DeviceSettings) -> bool {
    let mut changed = false;
    if let Some(v) = parse_query_u8(req, "ff").filter(|&v| v <= 1) {
        settings.font_family = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "fs").filter(|&v| v <= 3) {
        settings.font_size = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "ls").filter(|&v| v <= 3) {
        settings.line_spacing = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "mg").filter(|&v| v <= 2) {
        settings.margins = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "sb").filter(|&v| v <= 2) {
        settings.status_bar_mode = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "st").filter(|&v| matches!(v, 0 | 1 | 2 | 5 | 15 | 30)) {
        settings.sleep_timeout = v;
        changed = true;
    }
    if let Some(v) = parse_query_u8(req, "fr").filter(|&v| matches!(v, 0 | 10 | 20 | 50)) {
        settings.full_refresh_every = v;
        changed = true;
    }
    for (key, field) in [
        ("hp", &mut settings.half_para_gaps),
        ("br", &mut settings.bionic_reading),
        ("dm", &mut settings.dark_mode),
        ("rt", &mut settings.rotate_180),
        ("kp", &mut settings.keep_page_on_sleep),
    ] {
        if let Some(v) = parse_query_bool(req, key) {
            *field = v;
            changed = true;
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn dispatch_request(
    req_data: &[u8],
    headers_end: usize,
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    settings: &mut crate::settings::DeviceSettings,
    battery: pala_core::battery::BatteryStatus,
    reserved_upload_bytes: usize,
    active_upload_files: &[String],
) -> HttpState {
    let header_bytes = &req_data[..headers_end];
    let body_prefix = &req_data[headers_end + 4..];
    let req = core::str::from_utf8(header_bytes).unwrap_or("");

    if req.starts_with("GET / ") || req.starts_with("GET /?") {
        let book_list = build_book_list(fs, settings);
        let free_space = free_space_str(fs);

        let part1_len = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0);
        let part2_start = part1_len + "{BOOK_LIST}".len();
        let part2_end = INDEX_HTML[part2_start..]
            .find("{FREE_SPACE}")
            .map_or(part2_start, |i| part2_start + i);
        let part3_start = part2_end + "{FREE_SPACE}".len();

        let content_length = part1_len
            + book_list.len()
            + (part2_end - part2_start)
            + free_space.len()
            + (INDEX_HTML.len() - part3_start);

        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {content_length}\r\n\r\n"
        );

        HttpState::SendingHeaders {
            headers,
            book_list,
            free_space,
            offset: 0,
        }
    } else if req.starts_with("GET /favicon.ico") {
        HttpState::SendingResponse {
            response: String::from("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"),
            offset: 0,
        }
    } else if req.starts_with("GET /book-text") {
        if let Some(filename) = extract_query_param(req, "file")
            && sanitize_flat_filename(&filename).is_some()
            && let Some(stream) = BookStream::open(&filename, fs)
        {
            let download = extract_query_param(req, "download").as_deref() == Some("1");
            let disp = if download {
                let stem = safe_disposition_stem(&filename);
                format!("Content-Disposition: attachment; filename=\"{stem}.txt\"\r\n")
            } else {
                String::new()
            };
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\n{disp}Connection: close\r\nContent-Length: {}\r\n\r\n",
                stream.logical_size()
            );
            HttpState::StreamingBookText {
                headers,
                header_offset: 0,
                stream,
                text_offset: 0,
                chunk: Vec::new(),
                chunk_pos: 0,
            }
        } else {
            HttpState::SendingResponse {
                response: text_response("404 Not Found", "Book not found."),
                offset: 0,
            }
        }
    } else if req.starts_with("GET /bookmarks") {
        if let Some(filename) = extract_query_param(req, "file")
            && sanitize_flat_filename(&filename).is_some()
        {
            let body = export_bookmarks_text(fs, &filename);
            let stem = safe_disposition_stem(&filename);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=\"{stem}_bookmarks.txt\"\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            HttpState::SendingResponse {
                response,
                offset: 0,
            }
        } else {
            HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Invalid filename."),
                offset: 0,
            }
        }
    } else if req.starts_with("POST /upload") {
        let filename =
            extract_query_param(req, "file").unwrap_or_else(|| String::from("upload.txt"));
        let allow_overwrite = extract_query_param(req, "overwrite").as_deref() == Some("1");
        let Some(mut content_length) = parse_content_length(req) else {
            return HttpState::SendingResponse {
                response: text_response("411 Length Required", "Missing Content-Length header."),
                offset: 0,
            };
        };

        if active_upload_files.iter().any(|f| f == &filename) {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "Upload already in progress for this file."),
                offset: 0,
            };
        }

        let mut path_buf = [0u8; 64];
        if let Some(path) = build_lfs_path(&filename, &mut path_buf) {
            let existing_meta = fs.metadata(path).ok();
            if !allow_overwrite && existing_meta.is_some() {
                return HttpState::SendingResponse {
                    response: text_response("409 Conflict", "File already exists. Delete it first."),
                    offset: 0,
                };
            }

            // Check free space (accounting for active uploads & reclaimable overwrite size) BEFORE deleting existing file
            let reclaimable = if allow_overwrite {
                existing_meta.map_or(0, |m| m.len())
            } else {
                0
            };
            let usable_space = free_space_bytes(fs)
                .saturating_add(reclaimable)
                .saturating_sub(reserved_upload_bytes)
                .saturating_sub(8192);
            if content_length > usable_space {
                return HttpState::SendingResponse {
                    response: text_response("507 Insufficient Storage", "Not enough free space."),
                    offset: 0,
                };
            }

            if allow_overwrite {
                let _ = fs.remove(path);
                if filename != "sleep.bin" {
                    remove_book_sidecars(fs, &filename);
                }
            }

            let initial_len = core::cmp::min(body_prefix.len(), content_length);
            let initial_chunk = &body_prefix[..initial_len];
            let write_res = fs.open_file_with_options_and_then(
                |opts| opts.write(true).create(true).truncate(true),
                path,
                |file| {
                    if !initial_chunk.is_empty() {
                        file.write_all(initial_chunk)?;
                    }
                    Ok(())
                },
            );
            if write_res.is_err() {
                let _ = fs.remove(path);
                return HttpState::SendingResponse {
                    response: text_response(
                        "507 Insufficient Storage",
                        "Write failed: storage full or I/O error.",
                    ),
                    offset: 0,
                };
            }
            content_length = content_length.saturating_sub(initial_chunk.len());

            if content_length > 0 {
                HttpState::ReceivingUpload {
                    filename,
                    remaining: content_length,
                    buffer: Vec::with_capacity(UPLOAD_BUF_SIZE),
                }
            } else {
                start_finalize_upload(filename, fs)
            }
        } else {
            HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Invalid filename"),
                offset: 0,
            }
        }
    } else if req.starts_with("POST /del") {
        if let Some(filename) = extract_query_param(req, "file") {
            if active_upload_files.iter().any(|f| f == &filename) {
                return HttpState::SendingResponse {
                    response: text_response("409 Conflict", "File is currently being uploaded."),
                    offset: 0,
                };
            }
            let mut path_buf = [0u8; 64];
            if let Some(path) = build_lfs_path(&filename, &mut path_buf) {
                let _ = fs.remove(path);
            }
            remove_book_sidecars(fs, &filename);
            crate::settings::clear_last_book_if_matches(fs, &filename);
        }
        HttpState::SendingResponse {
            response: text_response("200 OK", "OK"),
            offset: 0,
        }
    } else if req.starts_with("POST /progress") {
        let filename = extract_query_param(req, "file");
        if filename
            .as_deref()
            .is_some_and(|name| active_upload_files.iter().any(|f| f == name))
        {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let reset = extract_query_param(req, "reset").is_some_and(|v| v == "1" || v == "true");
        let ok = if reset {
            filename.is_some_and(|filename| reset_book_progress(fs, &filename))
        } else {
            let pct = extract_query_param(req, "pct").and_then(|s| s.parse::<usize>().ok());
            let offset = extract_query_param(req, "offset").and_then(|s| s.parse::<usize>().ok());
            let page = extract_query_param(req, "page").and_then(|s| s.parse::<usize>().ok());
            filename.is_some_and(|filename| {
                set_book_progress(fs, settings, &filename, pct, offset, page)
            })
        };
        HttpState::SendingResponse {
            response: if ok {
                text_response("200 OK", "Progress updated!")
            } else {
                text_response("400 Bad Request", "Invalid book or target position.")
            },
            offset: 0,
        }
    } else if req.starts_with("POST /rename") {
        let from = extract_query_param(req, "from");
        let to = extract_query_param(req, "to");
        let conflict = from
            .as_deref()
            .is_some_and(|n| active_upload_files.iter().any(|f| f == n))
            || to
                .as_deref()
                .is_some_and(|n| active_upload_files.iter().any(|f| f == n));
        if conflict {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let response = match (from, to) {
            (Some(old_name), Some(new_name)) => match rename_book(fs, &old_name, &new_name) {
                Ok(()) => text_response("200 OK", "Renamed!"),
                Err((status, msg)) => text_response(status, msg),
            },
            _ => text_response("400 Bad Request", "Missing source or target filename."),
        };
        HttpState::SendingResponse {
            response,
            offset: 0,
        }
    } else if req.starts_with("GET /info") {
        let stats = crate::statistics::Statistics::load(fs);
        let json = format!(
            "{{\"version\":\"{}\",\"pages_read\":{},\"button_presses\":{},\"free_bytes\":{},\"battery_pct\":{},\"battery_charging\":{}}}",
            env!("CARGO_PKG_VERSION"),
            stats.pages_read,
            stats.button_presses,
            free_space_bytes(fs),
            battery.percent,
            battery.charging
        );
        HttpState::SendingResponse {
            response: json_response(&json),
            offset: 0,
        }
    } else if req.starts_with("GET /settings") {
        let json = format_settings_json(settings);
        HttpState::SendingResponse {
            response: json_response(&json),
            offset: 0,
        }
    } else if req.starts_with("POST /settings") {
        let ok = apply_settings_query(req, settings);
        if ok {
            crate::settings::save_settings(settings, fs);
        }
        HttpState::SendingResponse {
            response: if ok {
                text_response("200 OK", "Settings saved!")
            } else {
                text_response("400 Bad Request", "No valid settings provided.")
            },
            offset: 0,
        }
    } else if req.starts_with("GET /wifi/scan") {
        if active_upload_files.is_empty() {
            HttpState::WaitingWifiScan
        } else {
            HttpState::SendingResponse {
                response: text_response("409 Conflict", "Upload in progress. Wait before scanning."),
                offset: 0,
            }
        }
    } else if req.starts_with("POST /wifi/clear") {
        crate::settings::clear_wifi_credentials(fs);
        HttpState::SendingResponse {
            response: text_response(
                "200 OK",
                "Saved Wi-Fi cleared! Re-enter Upload mode to use AP mode.",
            ),
            offset: 0,
        }
    } else if req.starts_with("POST /wifi") {
        if let Some(ssid) = extract_query_param(req, "ssid") {
            let pass = extract_query_param(req, "pass").unwrap_or_default();
            if !ssid.is_empty() && ssid.len() <= 32 && pass.len() <= 64 {
                crate::settings::save_wifi_credentials(fs, &ssid, &pass);
                HttpState::SendingResponse {
                    response: text_response(
                        "200 OK",
                        "Wi-Fi saved! Re-enter Upload mode to connect.",
                    ),
                    offset: 0,
                }
            } else {
                HttpState::SendingResponse {
                    response: text_response("400 Bad Request", "Invalid SSID or password length."),
                    offset: 0,
                }
            }
        } else {
            HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Missing SSID."),
                offset: 0,
            }
        }
    } else {
        HttpState::SendingResponse {
            response: text_response("404 Not Found", ""),
            offset: 0,
        }
    }
}

impl Default for HttpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpServer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            connections: Vec::new(),
            battery: pala_core::battery::BatteryStatus::default(),
            had_activity: false,
        }
    }

    pub const fn set_battery(&mut self, battery: pala_core::battery::BatteryStatus) {
        self.battery = battery;
    }

    pub fn clear_sockets(&mut self) {
        self.connections.clear();
    }

    pub fn add_socket(&mut self, socket_handle: SocketHandle) {
        self.connections.push(HttpConnection {
            socket_handle,
            state: HttpState::Idle,
            last_activity_ms: 0,
            was_active: false,
        });
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.connections
            .iter()
            .any(|c| !matches!(c.state, HttpState::Idle))
    }

    #[must_use]
    pub fn has_pending_wifi_scan(&self) -> bool {
        self.connections
            .iter()
            .any(|c| matches!(c.state, HttpState::WaitingWifiScan))
    }

    pub fn complete_wifi_scan(&mut self, json_body: &str, now_ms: u64) {
        let response = json_response(json_body);
        for conn in &mut self.connections {
            if matches!(conn.state, HttpState::WaitingWifiScan) {
                conn.state = HttpState::SendingResponse {
                    response: response.clone(),
                    offset: 0,
                };
                conn.last_activity_ms = now_ms;
                self.had_activity = true;
            }
        }
    }

    pub fn process(
        &mut self,
        sockets: &mut smoltcp::iface::SocketSet,
        fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
        settings: &mut crate::settings::DeviceSettings,
        now_ms: u64,
    ) {
        let mut activity = false;
        for idx in 0..self.connections.len() {
            let mut reserved_bytes = 0usize;
            let mut active_files: Vec<String> = Vec::new();
            for (other_idx, other) in self.connections.iter().enumerate() {
                if other_idx != idx {
                    match &other.state {
                        HttpState::ReceivingUpload {
                            filename,
                            remaining,
                            buffer,
                        } => {
                            reserved_bytes =
                                reserved_bytes.saturating_add(*remaining + buffer.len());
                            active_files.push(filename.clone());
                        }
                        HttpState::ValidatingPbt { filename, .. } => {
                            active_files.push(filename.clone());
                        }
                        _ => {}
                    }
                }
            }
            if Self::process_connection(
                &mut self.connections[idx],
                sockets,
                fs,
                settings,
                self.battery,
                reserved_bytes,
                &active_files,
                now_ms,
            ) {
                activity = true;
            }
        }
        if activity {
            self.had_activity = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn process_connection(
        conn: &mut HttpConnection,
        sockets: &mut smoltcp::iface::SocketSet,
        fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
        settings: &mut crate::settings::DeviceSettings,
        battery: pala_core::battery::BatteryStatus,
        reserved_upload_bytes: usize,
        active_upload_files: &[String],
        now_ms: u64,
    ) -> bool {
        let socket = sockets.get_mut::<tcp::Socket>(conn.socket_handle);

        if !socket.is_active() && !socket.is_listening() {
            remove_upload_if_incomplete(&conn.state, fs);
            let _ = socket.listen(80);
            conn.state = HttpState::Idle;
            conn.last_activity_ms = now_ms;
            conn.was_active = false;
            return false;
        }

        if !socket.is_active() {
            conn.was_active = false;
            return false;
        }

        if !conn.was_active {
            conn.was_active = true;
            conn.last_activity_ms = now_ms;
        }

        // Enforce inactivity timeouts (including idle browser preconnect sockets)
        let limit = match conn.state {
            HttpState::Idle => IDLE_CONNECTED_TIMEOUT_MS,
            HttpState::ReadingHeaders { .. } => HEADER_TIMEOUT_MS,
            _ => TRANSFER_TIMEOUT_MS,
        };
        if now_ms.saturating_sub(conn.last_activity_ms) >= limit {
            remove_upload_if_incomplete(&conn.state, fs);
            socket.abort();
            conn.state = HttpState::Idle;
            conn.last_activity_ms = now_ms;
            conn.was_active = false;
            return false;
        }

        if !matches!(
            conn.state,
            HttpState::Idle
                | HttpState::ReadingHeaders { .. }
                | HttpState::ReceivingUpload { .. }
                | HttpState::ValidatingPbt { .. }
        ) && !socket.may_send()
        {
            socket.close();
            conn.state = HttpState::Idle;
            conn.last_activity_ms = now_ms;
            return false;
        }

        let mut had_activity = false;

        if matches!(conn.state, HttpState::Idle) && socket.can_recv() {
            conn.state = HttpState::ReadingHeaders {
                buf: Vec::with_capacity(1024),
            };
            conn.last_activity_ms = now_ms;
        }

        match &mut conn.state {
            HttpState::Idle | HttpState::WaitingWifiScan => {}
            HttpState::ReadingHeaders { buf } => {
                if socket.can_recv() {
                    let mut tmp = [0u8; 1024];
                    let cap_left = MAX_HEADER_BYTES.saturating_sub(buf.len());
                    let read_max = core::cmp::min(tmp.len(), cap_left);
                    if read_max > 0
                        && let Ok(size) = socket.recv_slice(&mut tmp[..read_max])
                        && size > 0
                    {
                        had_activity = true;
                        buf.extend_from_slice(&tmp[..size]);
                    }

                    if let Some(headers_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let req_bytes = core::mem::take(buf);
                        conn.state = dispatch_request(
                            &req_bytes,
                            headers_end,
                            fs,
                            settings,
                            battery,
                            reserved_upload_bytes,
                            active_upload_files,
                        );
                    } else if buf.len() >= MAX_HEADER_BYTES {
                        conn.state = HttpState::SendingResponse {
                            response: text_response(
                                "431 Request Header Fields Too Large",
                                "Request headers too large.",
                            ),
                            offset: 0,
                        };
                    }
                } else if !socket.may_recv() {
                    if buf.is_empty() {
                        socket.close();
                        conn.state = HttpState::Idle;
                    } else {
                        conn.state = HttpState::SendingResponse {
                            response: text_response("400 Bad Request", "Incomplete headers"),
                            offset: 0,
                        };
                    }
                }
            }
            HttpState::ReceivingUpload {
                filename,
                remaining,
                buffer,
            } => {
                if socket.can_recv() {
                    let mut bytes_processed = 0;
                    if let Ok(processed) = socket.recv(|data| {
                        if data.is_empty() {
                            return (0, 0);
                        }

                        let free_space = UPLOAD_BUF_SIZE.saturating_sub(buffer.len());
                        if free_space == 0 {
                            return (0, 0);
                        }

                        let chunk_len = core::cmp::min(data.len(), *remaining);
                        let chunk_len = core::cmp::min(chunk_len, free_space);
                        let chunk = &data[..chunk_len];

                        buffer.extend_from_slice(chunk);

                        (chunk_len, chunk_len)
                    }) {
                        bytes_processed = processed;
                    }

                    if bytes_processed > 0 {
                        had_activity = true;
                        *remaining = remaining.saturating_sub(bytes_processed);
                        info!("Buffered {bytes_processed} bytes. Remaining: {remaining}");
                    }

                    if (buffer.len() >= UPLOAD_BUF_SIZE || *remaining == 0) && !buffer.is_empty() {
                        let mut path_buf = [0u8; 64];
                        let mut write_failed = false;
                        if let Some(path) = build_lfs_path(filename, &mut path_buf) {
                            match fs.open_file_with_options_and_then(
                                |opts| opts.write(true).create(true),
                                path,
                                |file| {
                                    file.seek(littlefs2::io::SeekFrom::End(0))?;
                                    file.write_all(buffer)?;
                                    Ok(())
                                },
                            ) {
                                Ok(()) => {
                                    info!("Flushed {} bytes to disk.", buffer.len());
                                    buffer.clear();
                                }
                                Err(e) => {
                                    error!("FS Error during upload: {e:?}");
                                    let _ = fs.remove(path);
                                    buffer.clear();
                                    write_failed = true;
                                }
                            }
                        } else {
                            buffer.clear();
                            write_failed = true;
                        }

                        if write_failed {
                            conn.state = HttpState::SendingResponse {
                                response: text_response(
                                    "507 Insufficient Storage",
                                    "Write failed: storage full or I/O error.",
                                ),
                                offset: 0,
                            };
                            conn.last_activity_ms = now_ms;
                            return true;
                        }
                    }

                    if *remaining == 0 && buffer.is_empty() {
                        info!("Upload complete!");
                        buffer.clear();
                        buffer.shrink_to_fit();
                        let completed_name = core::mem::take(filename);
                        conn.state = start_finalize_upload(completed_name, fs);
                        had_activity = true;
                    }
                } else if !socket.may_recv() {
                    let mut path_buf = [0u8; 64];
                    if let Some(path) = build_lfs_path(filename, &mut path_buf) {
                        let _ = fs.remove(path);
                    }
                    socket.close();
                    conn.state = HttpState::Idle;
                }
            }
            HttpState::ValidatingPbt {
                filename,
                validator,
            } => {
                if !socket.may_send() {
                    let mut path_buf = [0u8; 64];
                    if let Some(path) = build_lfs_path(filename, &mut path_buf) {
                        let _ = fs.remove(path);
                    }
                    socket.close();
                    conn.state = HttpState::Idle;
                    return false;
                }
                let mut path_buf = [0u8; 64];
                if let Some(path) = build_lfs_path(filename, &mut path_buf) {
                    match validator.step(path, fs, PBT_VALIDATE_BLOCKS_PER_TICK) {
                        PbtValidationStep::InProgress => {
                            had_activity = true;
                        }
                        PbtValidationStep::Valid(_) => {
                            had_activity = true;
                            conn.state = HttpState::SendingResponse {
                                response: text_response("200 OK", "OK"),
                                offset: 0,
                            };
                        }
                        PbtValidationStep::Invalid(e) => {
                            error!("Invalid PBT1 upload '{filename}': {e:?}");
                            let _ = fs.remove(path);
                            had_activity = true;
                            conn.state = HttpState::SendingResponse {
                                response: text_response(
                                    "400 Bad Request",
                                    "Invalid or corrupted PBT1 file.",
                                ),
                                offset: 0,
                            };
                        }
                    }
                } else {
                    had_activity = true;
                    conn.state = HttpState::SendingResponse {
                        response: text_response("400 Bad Request", "Invalid filename"),
                        offset: 0,
                    };
                }
            }
            HttpState::StreamingBookText {
                headers,
                header_offset,
                stream,
                text_offset,
                chunk,
                chunk_pos,
            } => {
                if *header_offset < headers.len() {
                    let (_, written) = send_slice_step(socket, headers.as_bytes(), header_offset);
                    if written > 0 {
                        had_activity = true;
                    }
                } else {
                    if *chunk_pos >= chunk.len() {
                        if *text_offset >= stream.logical_size() {
                            socket.close();
                            conn.state = HttpState::Idle;
                            conn.last_activity_ms = now_ms;
                            return true;
                        }
                        chunk.resize(1024, 0);
                        let n = stream.read_at(fs, *text_offset, chunk);
                        if n == 0 {
                            socket.close();
                            conn.state = HttpState::Idle;
                            conn.last_activity_ms = now_ms;
                            return true;
                        }
                        chunk.truncate(n);
                        *text_offset += n;
                        *chunk_pos = 0;
                    }
                    let (_, written) = send_slice_step(socket, chunk, chunk_pos);
                    if written > 0 {
                        had_activity = true;
                    }
                }
            }
            HttpState::SendingHeaders {
                headers,
                book_list,
                free_space,
                offset,
            } => {
                let (done, written) = send_slice_step(socket, headers.as_bytes(), offset);
                if written > 0 {
                    had_activity = true;
                }
                if done {
                    let books = core::mem::take(book_list);
                    let space = core::mem::take(free_space);
                    conn.state = HttpState::SendingPart1 {
                        book_list: books,
                        free_space: space,
                        offset: 0,
                    };
                }
            }
            HttpState::SendingPart1 {
                book_list,
                free_space,
                offset,
            } => {
                let end_idx = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0);
                let (done, written) = send_slice_step(socket, &INDEX_HTML.as_bytes()[..end_idx], offset);
                if written > 0 {
                    had_activity = true;
                }
                if done {
                    let books = core::mem::take(book_list);
                    let space = core::mem::take(free_space);
                    conn.state = HttpState::SendingBookList {
                        books,
                        free_space: space,
                        offset: 0,
                    };
                }
            }
            HttpState::SendingBookList {
                books,
                free_space,
                offset,
            } => {
                let (done, written) = send_slice_step(socket, books.as_bytes(), offset);
                if written > 0 {
                    had_activity = true;
                }
                if done {
                    let space = core::mem::take(free_space);
                    conn.state = HttpState::SendingPart2 {
                        free_space: space,
                        offset: 0,
                    };
                }
            }
            HttpState::SendingPart2 { free_space, offset } => {
                let p1_end = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0) + "{BOOK_LIST}".len();
                let p2_end = INDEX_HTML[p1_end..]
                    .find("{FREE_SPACE}")
                    .map_or(p1_end, |i| p1_end + i);
                let (done, written) =
                    send_slice_step(socket, &INDEX_HTML.as_bytes()[p1_end..p2_end], offset);
                if written > 0 {
                    had_activity = true;
                }
                if done {
                    let space = core::mem::take(free_space);
                    conn.state = HttpState::SendingFreeSpace { space, offset: 0 };
                }
            }
            HttpState::SendingFreeSpace { space, offset } => {
                let (done, written) = send_slice_step(socket, space.as_bytes(), offset);
                if written > 0 {
                    had_activity = true;
                }
                if done {
                    conn.state = HttpState::SendingPart3 { offset: 0 };
                }
            }
            HttpState::SendingPart3 { offset } => {
                let p1_end = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0) + "{BOOK_LIST}".len();
                let p2_end = INDEX_HTML[p1_end..]
                    .find("{FREE_SPACE}")
                    .map_or(p1_end, |i| p1_end + i);
                let p3_start = p2_end + "{FREE_SPACE}".len();
                let (done, written) =
                    send_slice_step(socket, &INDEX_HTML.as_bytes()[p3_start..], offset);
                if written > 0 {
                    had_activity = true;
                }
                if done {
                    socket.close();
                    conn.state = HttpState::Idle;
                }
            }
            HttpState::SendingResponse { response, offset } => {
                let (done, written) = send_slice_step(socket, response.as_bytes(), offset);
                if written > 0 {
                    had_activity = true;
                }
                if done {
                    socket.close();
                    conn.state = HttpState::Idle;
                }
            }
        }
        if had_activity {
            conn.last_activity_ms = now_ms;
        }
        had_activity
    }
}
