//! Non-blocking multi-socket HTTP/1.1 server for the Pala One Web Portal.
//!
//! Manages a pool of concurrent TCP sockets (`HTTP_SOCKET_COUNT` = 3) on port 80:
//! - `GET /`: Streams `index.html` in parts, injecting the live `LittleFS` book list and
//!   free-space calculation without buffering the entire page in RAM.
//! - `GET /favicon.ico`: Returns `204 No Content` immediately so browsers do not stall.
//! - `POST /upload?file=...`: Validates filename & free space (`507`), rejects existing
//!   files unless `&overwrite=1` (`409`), and streams incoming bytes through an 8 KB RAM
//!   buffer to `LittleFS`.
//! - `POST /del?file=...`: Deletes a book or screensaver from `LittleFS`.
//! - `POST /wifi?ssid=...&pass=...`: Persists Station Wi-Fi credentials to `LittleFS`.

extern crate alloc;
use alloc::{format, string::String};
use core::fmt::Write as _;
use log::{error, info};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use pala_core::http_util::{
    escape_html, extract_query_param, format_bytes, parse_content_length, sanitize_flat_filename,
};
use littlefs2::fs::Filesystem;

pub enum HttpState {
    Idle,
    SendingHeaders {
        headers: String,
        book_list: String,
        offset: usize,
    },
    SendingPart1 {
        book_list: String,
        offset: usize,
    },
    SendingBookList {
        books: String,
        offset: usize,
    },
    SendingPart2 { offset: usize },
    SendingFreeSpace {
        space: String,
        offset: usize,
    },
    SendingPart3 { offset: usize },
    ReceivingUpload {
        filename: String,
        remaining: usize,
        buffer: alloc::vec::Vec<u8>,
    },
    SendingResponse {
        response: String,
        offset: usize,
    },
}

struct HttpConnection {
    socket_handle: SocketHandle,
    state: HttpState,
}

pub struct HttpServer {
    connections: alloc::vec::Vec<HttpConnection>,
    pub had_activity: bool,
}

const INDEX_HTML: &str = include_str!("index.html");
const UPLOAD_BUF_SIZE: usize = 16384;

fn build_lfs_path<'a>(filename: &str, path_buf: &'a mut [u8; 64]) -> Option<&'a littlefs2::path::Path> {
    let clean = sanitize_flat_filename(filename)?;
    let name_bytes = clean.as_bytes();
    path_buf[0] = b'/';
    path_buf[1..=name_bytes.len()].copy_from_slice(name_bytes);
    path_buf[1 + name_bytes.len()] = 0;
    let path_str = core::str::from_utf8(&path_buf[..=(1 + name_bytes.len())]).ok()?;
    littlefs2::path::Path::from_str_with_nul(path_str).ok()
}

fn send_slice_step(socket: &mut tcp::Socket, data: &[u8], offset: &mut usize) -> bool {
    if !socket.can_send() {
        return false;
    }
    let chunk = &data[*offset..];
    if chunk.is_empty() {
        return true;
    }
    if let Ok(written) = socket.send_slice(chunk) {
        *offset += written;
        return *offset >= data.len();
    }
    false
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
    let name_bytes = clean.as_bytes();
    let max_name = 64 - 3 - ext.len();
    let mut copy_len = core::cmp::min(name_bytes.len(), max_name);
    while copy_len > 0 && !clean.is_char_boundary(copy_len) {
        copy_len -= 1;
    }
    buf[0] = b'/';
    buf[1] = b'.';
    buf[2..2 + copy_len].copy_from_slice(&name_bytes[..copy_len]);
    buf[2 + copy_len] = b'.';
    let ext_start = 3 + copy_len;
    buf[ext_start..ext_start + ext.len()].copy_from_slice(ext);
    buf[ext_start + ext.len()] = 0;
    let path_str = core::str::from_utf8(&buf[..=ext_start + ext.len()]).ok()?;
    littlefs2::path::Path::from_str_with_nul(path_str).ok()
}

fn read_book_offset(fs: &Filesystem<'_, crate::storage::PalaStorage>, filename: &str) -> usize {
    let mut buf = [0u8; 64];
    let Some(path) = build_meta_path(filename, b"p", &mut buf) else {
        return 0;
    };
    let mut offset = 0;
    let _ = fs.open_file_and_then(path, |file| {
        let mut raw = [0u8; 16];
        let len = file.read(&mut raw).unwrap_or(0);
        if let Ok(s) = core::str::from_utf8(&raw[..len])
            && let Ok(val) = s.trim().parse::<usize>()
        {
            offset = val;
        }
        Ok(())
    });
    offset
}

fn set_book_progress_pct(
    fs: &Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
    pct: usize,
) -> bool {
    let mut path_buf = [0u8; 64];
    let Some(book_path) = build_lfs_path(filename, &mut path_buf) else {
        return false;
    };
    let mut target_offset = 0usize;
    let mut found = false;
    let _ = fs.open_file_and_then(book_path, |file| {
        let file_size = file.len().unwrap_or(0);
        found = true;
        let clamped_pct = pct.min(100);
        let raw_offset = (file_size * clamped_pct) / 100;
        let mut probe = [0u8; 64];
        let mut read_len = 0;
        if file.seek(littlefs2::io::SeekFrom::Start(raw_offset as u32)).is_ok() {
            read_len = file.read(&mut probe).unwrap_or(0);
        }
        let mut adj = 0usize;
        while adj < read_len && (probe[adj] & 0xC0) == 0x80 {
            adj += 1;
        }
        if clamped_pct > 0 && clamped_pct < 100 {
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
        target_offset = (raw_offset + adj).min(file_size);
        Ok(())
    });
    if !found {
        return false;
    }

    let mut prog_buf = [0u8; 64];
    let Some(prog_path) = build_meta_path(filename, b"p", &mut prog_buf) else {
        return false;
    };
    let offset_str = format!("{target_offset}");
    let saved = fs
        .open_file_with_options_and_then(
            |opts| opts.write(true).create(true).truncate(true),
            prog_path,
            |file| {
                file.write(offset_str.as_bytes())?;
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

fn build_book_list(fs: &mut Filesystem<'_, crate::storage::PalaStorage>) -> String {
    let mut entries: alloc::vec::Vec<(String, usize)> = alloc::vec::Vec::new();
    let _ = fs.read_dir_and_then(
        littlefs2::path!("/"),
        |dir| {
            for entry in dir.flatten() {
                if entry.file_type().is_file() {
                    let name_str: &str = entry.file_name().as_ref();
                    if !name_str.starts_with('.') {
                        entries.push((String::from(name_str), entry.metadata().len()));
                    }
                }
            }
            Ok(())
        },
    );

    let mut book_list = String::new();
    for (name, size) in entries {
        let escaped = escape_html(&name);
        let size_str = format_bytes(size);
        if name == "sleep.bin" {
            let _ = write!(
                book_list,
                "<li class='book-item'><div class='book-info'><span class='book-title'>{escaped}</span><span class='book-meta'>{size_str} &middot; Lock screen</span></div><button class='btn-delete' onclick='deleteBook(\"{escaped}\")'>Delete</button></li>"
            );
        } else {
            let offset = read_book_offset(fs, &name);
            let pct = (offset * 100).checked_div(size).unwrap_or(0).min(100);
            let _ = write!(
                book_list,
                "<li class='book-item'><div class='book-info'><span class='book-title'>{escaped}</span><span class='book-meta'>{size_str} &middot; {pct}% read</span></div><div style='display:flex;gap:0.5rem;'><button class='btn-delete' style='color:var(--accent);border-color:rgba(56,189,248,0.35);' onclick='setProgress(\"{escaped}\", {pct})'>Jump %</button><button class='btn-delete' onclick='deleteBook(\"{escaped}\")'>Delete</button></div></li>"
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

impl Default for HttpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpServer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            connections: alloc::vec::Vec::new(),
            had_activity: false,
        }
    }

    pub fn clear_sockets(&mut self) {
        self.connections.clear();
    }

    pub fn add_socket(&mut self, socket_handle: SocketHandle) {
        self.connections.push(HttpConnection {
            socket_handle,
            state: HttpState::Idle,
        });
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.connections
            .iter()
            .any(|c| !matches!(c.state, HttpState::Idle))
    }

    pub fn process(&mut self, sockets: &mut smoltcp::iface::SocketSet, fs: &mut Filesystem<'_, crate::storage::PalaStorage>) {
        let mut activity = false;
        for conn in &mut self.connections {
            if Self::process_connection(conn, sockets, fs) {
                activity = true;
            }
        }
        if activity {
            self.had_activity = true;
        }
    }

    fn process_connection(
        conn: &mut HttpConnection,
        sockets: &mut smoltcp::iface::SocketSet,
        fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    ) -> bool {
        let socket = sockets.get_mut::<tcp::Socket>(conn.socket_handle);
        
        if !socket.is_active() && !socket.is_listening() {
            let _ = socket.listen(80);
            conn.state = HttpState::Idle;
            return false;
        }

        if !socket.is_active() {
            return false;
        }

        if !matches!(conn.state, HttpState::Idle | HttpState::ReceivingUpload { .. }) && !socket.may_send() {
            socket.close();
            conn.state = HttpState::Idle;
            return false;
        }

        let mut had_activity = false;

        match &mut conn.state {
            HttpState::Idle => {
                if socket.can_recv() {
                    let mut buf = [0u8; 1024];
                    if let Ok(size) = socket.recv_slice(&mut buf) {
                        if size == 0 {
                            return false;
                        }
                        had_activity = true;
                        let req_data = &buf[..size];
                        let headers_end_pos = req_data.windows(4).position(|w| w == b"\r\n\r\n");
                        let header_bytes = match headers_end_pos {
                            Some(pos) => &req_data[..pos],
                            None => req_data,
                        };
                        let req = core::str::from_utf8(header_bytes).unwrap_or("");
                        
                        if req.starts_with("GET / ") || req.starts_with("GET /?") {
                            let book_list = build_book_list(fs);
                            let free_space = free_space_str(fs);

                            let part1_len = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0);
                            let part2_start = part1_len + "{BOOK_LIST}".len();
                            let part2_end = INDEX_HTML[part2_start..].find("{FREE_SPACE}").map_or(part2_start, |i| part2_start + i);
                            let part3_start = part2_end + "{FREE_SPACE}".len();

                            let content_length = part1_len + book_list.len() + (part2_end - part2_start) + free_space.len() + (INDEX_HTML.len() - part3_start);

                            let headers = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {content_length}\r\n\r\n");
                            
                            conn.state = HttpState::SendingHeaders {
                                headers,
                                book_list,
                                offset: 0,
                            };
                        } else if req.starts_with("GET /favicon.ico") {
                            conn.state = HttpState::SendingResponse {
                                response: String::from("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"),
                                offset: 0,
                            };
                        } else if req.starts_with("POST /upload") {
                            if let Some(headers_end) = headers_end_pos {
                                let body_start = headers_end + 4;
                                let filename = extract_query_param(req, "file").unwrap_or_else(|| String::from("upload.txt"));
                                let allow_overwrite = extract_query_param(req, "overwrite").as_deref() == Some("1");
                                let mut content_length = parse_content_length(req);

                                let mut path_buf = [0u8; 64];
                                if let Some(path) = build_lfs_path(&filename, &mut path_buf) {
                                    if !allow_overwrite && fs.metadata(path).is_ok() {
                                        conn.state = HttpState::SendingResponse {
                                            response: text_response("409 Conflict", "File already exists. Delete it first."),
                                            offset: 0,
                                        };
                                    } else {
                                        if allow_overwrite {
                                            let _ = fs.remove(path);
                                        }
                                        if content_length > free_space_bytes(fs).saturating_sub(8192) {
                                            conn.state = HttpState::SendingResponse {
                                                response: text_response("507 Insufficient Storage", "Not enough free space."),
                                                offset: 0,
                                            };
                                        } else {

                                        let initial_chunk = &req_data[body_start..];
                                        if !initial_chunk.is_empty()
                                            && fs.open_file_with_options_and_then(
                                                |opts| opts.write(true).create(true).truncate(false),
                                                path,
                                                |file| {
                                                    file.write(initial_chunk)?;
                                                    Ok(())
                                                }
                                            ).is_ok() {
                                                content_length = content_length.saturating_sub(initial_chunk.len());
                                            }

                                        if content_length > 0 {
                                            conn.state = HttpState::ReceivingUpload {
                                                filename,
                                                remaining: content_length,
                                                buffer: alloc::vec::Vec::with_capacity(UPLOAD_BUF_SIZE),
                                            };
                                        } else {
                                            conn.state = HttpState::SendingResponse {
                                                response: text_response("200 OK", "OK"),
                                                offset: 0,
                                            };
                                        }
                                    }
                                    }
                                } else {
                                    conn.state = HttpState::SendingResponse {
                                        response: text_response("400 Bad Request", "Invalid filename"),
                                        offset: 0,
                                    };
                                }
                            } else {
                                conn.state = HttpState::SendingResponse {
                                    response: text_response("400 Bad Request", "Incomplete headers"),
                                    offset: 0,
                                };
                            }
                        } else if req.starts_with("POST /del") {
                            if let Some(filename) = extract_query_param(req, "file") {
                                let mut path_buf = [0u8; 64];
                                if let Some(path) = build_lfs_path(&filename, &mut path_buf) {
                                    let _ = fs.remove(path);
                                }
                                for ext in [b"p".as_slice(), b"h".as_slice(), b"bm".as_slice()] {
                                    let mut meta_buf = [0u8; 64];
                                    if let Some(meta_path) = build_meta_path(&filename, ext, &mut meta_buf) {
                                        let _ = fs.remove(meta_path);
                                    }
                                }
                            }
                            conn.state = HttpState::SendingResponse {
                                response: text_response("200 OK", "OK"),
                                offset: 0,
                            };
                        } else if req.starts_with("POST /progress") {
                            let ok = extract_query_param(req, "file")
                                .zip(extract_query_param(req, "pct").and_then(|s| s.parse::<usize>().ok()))
                                .is_some_and(|(filename, pct)| set_book_progress_pct(fs, &filename, pct));
                            conn.state = HttpState::SendingResponse {
                                response: if ok {
                                    text_response("200 OK", "Progress updated!")
                                } else {
                                    text_response("400 Bad Request", "Invalid book or percentage.")
                                },
                                offset: 0,
                            };
                        } else if req.starts_with("POST /wifi") {
                            if let Some(ssid) = extract_query_param(req, "ssid") {
                                let pass = extract_query_param(req, "pass").unwrap_or_default();
                                if !ssid.is_empty() && ssid.len() <= 32 && pass.len() <= 64 {
                                    crate::settings::save_wifi_credentials(fs, &ssid, &pass);
                                    conn.state = HttpState::SendingResponse {
                                        response: text_response("200 OK", "Wi-Fi saved! Re-enter Upload mode to connect."),
                                        offset: 0,
                                    };
                                } else {
                                    conn.state = HttpState::SendingResponse {
                                        response: text_response("400 Bad Request", "Invalid SSID or password length."),
                                        offset: 0,
                                    };
                                }
                            } else {
                                conn.state = HttpState::SendingResponse {
                                    response: text_response("400 Bad Request", "Missing SSID."),
                                    offset: 0,
                                };
                            }
                        } else {
                            conn.state = HttpState::SendingResponse {
                                response: text_response("404 Not Found", ""),
                                offset: 0,
                            };
                        }
                    }
                }
            }
            HttpState::ReceivingUpload { filename, remaining, buffer } => {
                if socket.can_recv() {
                    let mut bytes_processed = 0;
                    if let Ok(processed) = socket.recv(|data| {
                        if data.is_empty() { return (0, 0); }
                        
                        let free_space = UPLOAD_BUF_SIZE.saturating_sub(buffer.len());
                        if free_space == 0 { return (0, 0); }
                        
                        let chunk_len = core::cmp::min(data.len(), *remaining);
                        let chunk_len = core::cmp::min(chunk_len, free_space);
                        let chunk = &data[..chunk_len];
                        
                        buffer.extend_from_slice(chunk);
                        
                        (chunk_len, chunk_len)
                    }) {
                        bytes_processed = processed;
                    }
                    
                    if bytes_processed > 0 {
                        *remaining = remaining.saturating_sub(bytes_processed);
                        info!("Buffered {bytes_processed} bytes. Remaining: {remaining}");
                    }
                    
                    if (buffer.len() >= UPLOAD_BUF_SIZE || *remaining == 0)
                        && !buffer.is_empty() {
                            let mut path_buf = [0u8; 64];
                            if let Some(path) = build_lfs_path(filename, &mut path_buf) {
                                match fs.open_file_with_options_and_then(
                                    |opts| opts.write(true).create(true),
                                    path,
                                    |file| {
                                        file.seek(littlefs2::io::SeekFrom::End(0))?;
                                        file.write(buffer)?;
                                        Ok(())
                                    }
                                ) {
                                    Ok(()) => {
                                        info!("Flushed {} bytes to disk.", buffer.len());
                                        buffer.clear();
                                    },
                                    Err(e) => {
                                        error!("FS Error during upload: {e:?}");
                                        buffer.clear();
                                    }
                                }
                            } else {
                                buffer.clear();
                            }
                        }

                    if *remaining == 0 && buffer.is_empty() {
                        info!("Upload complete!");
                        conn.state = HttpState::SendingResponse {
                            response: text_response("200 OK", "OK"),
                            offset: 0,
                        };
                    }
                } else if !socket.may_recv() {
                    // Peer disconnected mid-upload: clean up partial file and reset socket
                    let mut path_buf = [0u8; 64];
                    if let Some(path) = build_lfs_path(filename, &mut path_buf) {
                        let _ = fs.remove(path);
                    }
                    socket.close();
                    conn.state = HttpState::Idle;
                }
            }
            HttpState::SendingHeaders { headers, book_list, offset } => {
                if send_slice_step(socket, headers.as_bytes(), offset) {
                    let books = core::mem::take(book_list);
                    conn.state = HttpState::SendingPart1 { book_list: books, offset: 0 };
                }
            }
            HttpState::SendingPart1 { book_list, offset } => {
                let end_idx = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0);
                if send_slice_step(socket, &INDEX_HTML.as_bytes()[..end_idx], offset) {
                    let books = core::mem::take(book_list);
                    conn.state = HttpState::SendingBookList { books, offset: 0 };
                }
            }
            HttpState::SendingBookList { books, offset } => {
                if send_slice_step(socket, books.as_bytes(), offset) {
                    conn.state = HttpState::SendingPart2 { offset: 0 };
                }
            }
            HttpState::SendingPart2 { offset } => {
                let p1_end = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0) + "{BOOK_LIST}".len();
                let p2_end = INDEX_HTML[p1_end..].find("{FREE_SPACE}").map_or(p1_end, |i| p1_end + i);
                if send_slice_step(socket, &INDEX_HTML.as_bytes()[p1_end..p2_end], offset) {
                    let space = free_space_str(fs);
                    conn.state = HttpState::SendingFreeSpace { space, offset: 0 };
                }
            }
            HttpState::SendingFreeSpace { space, offset } => {
                if send_slice_step(socket, space.as_bytes(), offset) {
                    conn.state = HttpState::SendingPart3 { offset: 0 };
                }
            }
            HttpState::SendingPart3 { offset } => {
                let p1_end = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0) + "{BOOK_LIST}".len();
                let p2_end = INDEX_HTML[p1_end..].find("{FREE_SPACE}").map_or(p1_end, |i| p1_end + i);
                let p3_start = p2_end + "{FREE_SPACE}".len();
                if send_slice_step(socket, &INDEX_HTML.as_bytes()[p3_start..], offset) {
                    socket.close();
                    conn.state = HttpState::Idle;
                }
            }
            HttpState::SendingResponse { response, offset } => {
                if send_slice_step(socket, response.as_bytes(), offset) {
                    socket.close();
                    conn.state = HttpState::Idle;
                }
            }
        }
        had_activity
    }
}

