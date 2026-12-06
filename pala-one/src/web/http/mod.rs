//! Non-blocking multi-socket HTTP/1.1 server for the Pala One Web Portal.
//!
//! Manages a pool of concurrent TCP sockets (`HTTP_SOCKET_COUNT` = 3) on port 80:
//! - `GET /`: Streams `index.html` in parts, injecting the live `LittleFS` book list and
//!   free-space calculation without buffering the entire page in RAM.
//! - `GET /favicon.ico`: Returns `204 No Content` immediately so browsers do not stall.
//! - `GET /book-text?file=...`: Streams decoded UTF-8 book text (`.txt` or `.pbt`).
//! - `GET /bookmarks?file=...`: Exports saved bookmarks as text or JSON (`&format=json`).
//! - `POST /bookmarks/add` & `POST /bookmarks/del`: Add or delete bookmarks per book.
//! - `GET /toc?file=...` & `POST /toc?file=...`: Read or upload per-book chapter index (`/.<book>.toc`).
//! - `POST /index?file=...`: Pre-index a book's full `PC01` page offset cache.
//! - `POST /clear-caches`: Remove all `/.<book>.pc` caches from `LittleFS`.
//! - `POST /upload`, `POST /del`, `POST /progress`, `POST /rename`: Library & progress actions.
//! - `GET /info`, `GET /settings`, `POST /settings`: Device status & settings editor.
//! - `GET /wifi/scan`, `POST /wifi/clear`, `POST /wifi`: Wi-Fi scan & credential management.

mod books;
mod settings;

extern crate alloc;
use alloc::boxed::Box;
use alloc::vec::Vec;
use alloc::{format, string::String};
use littlefs2::fs::Filesystem;
use littlefs2::io::Write as _;
use log::{error, info};
use pala_core::http_util::{
    extract_query_param, parse_content_length, parse_query_bool, sanitize_flat_filename,
};
use pala_core::pbt::is_pbt_filename;
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;

use crate::book_stream::{BookStream, PbtValidationStep, PbtValidator};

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
    ReceivingToc {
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

const INDEX_HTML: &str = include_str!("../index.html");
const UPLOAD_BUF_SIZE: usize = 8192;
const MAX_TOC_BODY_BYTES: usize = 16_384;
const PBT_VALIDATE_BLOCKS_PER_TICK: usize = 4;
const MAX_HEADER_BYTES: usize = 4096;
const IDLE_CONNECTED_TIMEOUT_MS: u64 = 10_000;
const HEADER_TIMEOUT_MS: u64 = 10_000;
const TRANSFER_TIMEOUT_MS: u64 = 30_000;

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

fn conflict_if_uploading(filename: Option<&str>, active_upload_files: &[String]) -> bool {
    filename.is_some_and(|name| active_upload_files.iter().any(|f| f == name))
}

fn remove_upload_if_incomplete(
    state: &HttpState,
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
) {
    if let HttpState::ReceivingUpload { filename, .. }
    | HttpState::ValidatingPbt { filename, .. } = state
    {
        let mut path_buf = [0u8; 64];
        if let Some(path) = books::build_lfs_path(filename, &mut path_buf) {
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
        let Some(path) = books::build_lfs_path(&filename, &mut path_buf) else {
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

fn finalize_toc_response(
    filename: &str,
    raw_body: &[u8],
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
) -> HttpState {
    match books::save_book_toc(fs, filename, raw_body) {
        Ok(count) => HttpState::SendingResponse {
            response: text_response("200 OK", &format!("Saved {count} chapters.")),
            offset: 0,
        },
        Err((status, msg)) => HttpState::SendingResponse {
            response: text_response(status, msg),
            offset: 0,
        },
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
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
        let book_list = books::build_book_list(fs, settings);
        let free_space = books::free_space_str(fs);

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
                let stem = books::safe_disposition_stem(&filename);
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
            if extract_query_param(req, "format").as_deref() == Some("json") {
                let json = books::read_bookmarks_json(fs, &filename);
                HttpState::SendingResponse {
                    response: json_response(&json),
                    offset: 0,
                }
            } else {
                let body = books::export_bookmarks_text(fs, &filename);
                let stem = books::safe_disposition_stem(&filename);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Disposition: attachment; filename=\"{stem}_bookmarks.txt\"\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                HttpState::SendingResponse {
                    response,
                    offset: 0,
                }
            }
        } else {
            HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Invalid filename."),
                offset: 0,
            }
        }
    } else if req.starts_with("POST /bookmarks/add") {
        let filename = extract_query_param(req, "file");
        if conflict_if_uploading(filename.as_deref(), active_upload_files) {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let offset = extract_query_param(req, "offset").and_then(|s| s.parse::<usize>().ok());
        let label = extract_query_param(req, "label");
        let ok = filename.is_some_and(|name| {
            offset.is_some_and(|off| books::add_book_bookmark(fs, &name, off, label.as_deref()))
        });
        HttpState::SendingResponse {
            response: if ok {
                text_response("200 OK", "Bookmark added!")
            } else {
                text_response("400 Bad Request", "Invalid book or bookmark offset.")
            },
            offset: 0,
        }
    } else if req.starts_with("POST /bookmarks/del") {
        let filename = extract_query_param(req, "file");
        if conflict_if_uploading(filename.as_deref(), active_upload_files) {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let offset = extract_query_param(req, "offset").and_then(|s| s.parse::<usize>().ok());
        let ok = filename
            .is_some_and(|name| offset.is_some_and(|off| books::delete_book_bookmark(fs, &name, off)));
        HttpState::SendingResponse {
            response: if ok {
                text_response("200 OK", "Bookmark deleted!")
            } else {
                text_response("404 Not Found", "Bookmark not found.")
            },
            offset: 0,
        }
    } else if req.starts_with("GET /toc") {
        if let Some(filename) = extract_query_param(req, "file")
            && sanitize_flat_filename(&filename).is_some()
        {
            let json = books::read_toc_json(fs, &filename);
            HttpState::SendingResponse {
                response: json_response(&json),
                offset: 0,
            }
        } else {
            HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Invalid filename."),
                offset: 0,
            }
        }
    } else if req.starts_with("POST /toc/scan") {
        let filename = extract_query_param(req, "file");
        if conflict_if_uploading(filename.as_deref(), active_upload_files) {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        if let Some(name) = filename
            && sanitize_flat_filename(&name).is_some()
        {
            let _ = crate::ui::reader::scan_book_toc(&name, fs);
            let json = books::read_toc_json(fs, &name);
            HttpState::SendingResponse {
                response: json_response(&json),
                offset: 0,
            }
        } else {
            HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Invalid filename."),
                offset: 0,
            }
        }
    } else if req.starts_with("POST /toc") {
        let Some(filename) = extract_query_param(req, "file") else {
            return HttpState::SendingResponse {
                response: text_response("400 Bad Request", "Missing filename."),
                offset: 0,
            };
        };
        if conflict_if_uploading(Some(&filename), active_upload_files) {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let Some(content_length) = parse_content_length(req) else {
            return HttpState::SendingResponse {
                response: text_response("411 Length Required", "Missing Content-Length header."),
                offset: 0,
            };
        };
        if content_length > MAX_TOC_BODY_BYTES {
            return HttpState::SendingResponse {
                response: text_response("413 Payload Too Large", "TOC exceeds 16 KB limit."),
                offset: 0,
            };
        }
        let initial_len = core::cmp::min(body_prefix.len(), content_length);
        let mut buffer = Vec::with_capacity(content_length);
        buffer.extend_from_slice(&body_prefix[..initial_len]);
        let remaining = content_length.saturating_sub(initial_len);
        if remaining == 0 {
            finalize_toc_response(&filename, &buffer, fs)
        } else {
            HttpState::ReceivingToc {
                filename,
                remaining,
                buffer,
            }
        }
    } else if req.starts_with("POST /index") {
        let filename = extract_query_param(req, "file");
        if conflict_if_uploading(filename.as_deref(), active_upload_files) {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let response = if let Some(name) = filename
            && sanitize_flat_filename(&name).is_some()
            && let Some(pages) = crate::ui::reader::index_entire_book(&name, fs, settings)
        {
            text_response("200 OK", &format!("Indexed {pages} pages!"))
        } else {
            text_response("400 Bad Request", "Unable to index book.")
        };
        HttpState::SendingResponse {
            response,
            offset: 0,
        }
    } else if req.starts_with("POST /clear-caches") {
        if !active_upload_files.is_empty() {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "Upload in progress. Wait before clearing."),
                offset: 0,
            };
        }
        let count = books::clear_all_page_caches(fs);
        HttpState::SendingResponse {
            response: text_response("200 OK", &format!("Cleared {count} cached page indices.")),
            offset: 0,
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
        if let Some(path) = books::build_lfs_path(&filename, &mut path_buf) {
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
            let usable_space = books::free_space_bytes(fs)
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
                    books::remove_book_sidecars(fs, &filename);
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
            if let Some(path) = books::build_lfs_path(&filename, &mut path_buf) {
                let _ = fs.remove(path);
            }
            books::remove_book_sidecars(fs, &filename);
            crate::settings::clear_last_book_if_matches(fs, &filename);
        }
        HttpState::SendingResponse {
            response: text_response("200 OK", "OK"),
            offset: 0,
        }
    } else if req.starts_with("POST /progress") {
        let filename = extract_query_param(req, "file");
        if conflict_if_uploading(filename.as_deref(), active_upload_files) {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let reset = parse_query_bool(req, "reset").unwrap_or(false);
        let ok = if reset {
            filename.is_some_and(|filename| books::reset_book_progress(fs, &filename))
        } else {
            let pct = extract_query_param(req, "pct").and_then(|s| s.parse::<usize>().ok());
            let offset = extract_query_param(req, "offset").and_then(|s| s.parse::<usize>().ok());
            let page = extract_query_param(req, "page").and_then(|s| s.parse::<usize>().ok());
            filename.is_some_and(|filename| {
                books::set_book_progress(fs, settings, &filename, pct, offset, page)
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
        if conflict_if_uploading(from.as_deref(), active_upload_files)
            || conflict_if_uploading(to.as_deref(), active_upload_files)
        {
            return HttpState::SendingResponse {
                response: text_response("409 Conflict", "File is currently being uploaded."),
                offset: 0,
            };
        }
        let response = match (from, to) {
            (Some(old_name), Some(new_name)) => match books::rename_book(fs, &old_name, &new_name) {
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
        let free_bytes = books::free_space_bytes(fs);
        let json = settings::format_info_json(fs, battery, free_bytes);
        HttpState::SendingResponse {
            response: json_response(&json),
            offset: 0,
        }
    } else if req.starts_with("GET /settings") {
        let json = settings::format_settings_json(settings);
        HttpState::SendingResponse {
            response: json_response(&json),
            offset: 0,
        }
    } else if req.starts_with("POST /settings") {
        let ok = settings::apply_settings_query(req, settings);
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

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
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
                | HttpState::ReceivingToc { .. }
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
            HttpState::ReceivingToc {
                filename,
                remaining,
                buffer,
            } => {
                if socket.can_recv() {
                    let mut bytes_processed = 0;
                    if let Ok(processed) = socket.recv(|data| {
                        let take = core::cmp::min(data.len(), *remaining);
                        buffer.extend_from_slice(&data[..take]);
                        (take, take)
                    }) {
                        bytes_processed = processed;
                    }
                    if bytes_processed > 0 {
                        had_activity = true;
                        *remaining = remaining.saturating_sub(bytes_processed);
                    }
                    if *remaining == 0 {
                        let completed_name = core::mem::take(filename);
                        let raw = core::mem::take(buffer);
                        conn.state = finalize_toc_response(&completed_name, &raw, fs);
                        had_activity = true;
                    }
                } else if !socket.may_recv() {
                    conn.state = HttpState::SendingResponse {
                        response: text_response("400 Bad Request", "Incomplete TOC payload."),
                        offset: 0,
                    };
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
                        if let Some(path) = books::build_lfs_path(filename, &mut path_buf) {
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
                    if let Some(path) = books::build_lfs_path(filename, &mut path_buf) {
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
                    if let Some(path) = books::build_lfs_path(filename, &mut path_buf) {
                        let _ = fs.remove(path);
                    }
                    socket.close();
                    conn.state = HttpState::Idle;
                    return false;
                }
                let mut path_buf = [0u8; 64];
                if let Some(path) = books::build_lfs_path(filename, &mut path_buf) {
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
