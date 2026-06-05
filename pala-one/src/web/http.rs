extern crate alloc;
use alloc::{format, string::String};
use smoltcp::iface::SocketHandle;
use smoltcp::socket::tcp;
use log::{info, error};
use littlefs2::fs::Filesystem;

pub enum HttpState {
    Idle,
    SendingHeaders {
        headers: String,
        offset: usize,
    },
    SendingPart1 { offset: usize },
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
    SendingUploadResponse {
        response: String,
        offset: usize,
    },
    SendingNotFound {
        response: String,
        offset: usize,
    },
}

pub struct HttpServer {
    pub socket_handle: SocketHandle,
    state: HttpState,
}

const INDEX_HTML: &str = include_str!("index.html");

impl HttpServer {
    pub fn new() -> Self {
        Self {
            socket_handle: SocketHandle::default(),
            state: HttpState::Idle,
        }
    }

    pub fn process(&mut self, sockets: &mut smoltcp::iface::SocketSet, fs: &mut Filesystem<'_, crate::storage::PalaStorage>) {
        let socket = sockets.get_mut::<tcp::Socket>(self.socket_handle);
        
        if !socket.is_active() && !socket.is_listening() {
            socket.listen(80).unwrap();
            self.state = HttpState::Idle;
        }

        if !socket.is_active() {
            return;
        }

        match &mut self.state {
            HttpState::Idle => {
                if socket.can_recv() {
                    let mut buf = [0u8; 1024];
                    if let Ok(size) = socket.recv_slice(&mut buf) {
                        if size == 0 {
                            return;
                        }
                        let req_data = &buf[..size];
                        let req = core::str::from_utf8(req_data).unwrap_or("");
                        
                        if req.starts_with("GET / ") {
                            info!("Serving GET /");
                            
                            let mut book_list = String::new();
                            // Read directory and populate book list
                            if let Ok(_dir) = fs.read_dir_and_then(
                                littlefs2::path::Path::from_str_with_nul("/\0").unwrap(),
                                |dir| {
                                    for entry in dir {
                                        if let Ok(entry) = entry {
                                            if entry.file_type().is_file() {
                                                let name_str: &str = entry.file_name().as_ref();
                                                if !name_str.starts_with(".") {
                                                    let size = entry.metadata().len();
                                                    book_list.push_str(&format!("<li class='book-item'><div class='book-info'><span class='book-title'>{}</span><span class='book-meta'>{} bytes</span></div><button class='btn-delete' onclick='deleteBook(\"{}\")'>Delete</button></li>", name_str, size, name_str));
                                                }
                                            }
                                        }
                                    }
                                    Ok(())
                                }
                            ) {}
                            if book_list.is_empty() {
                                book_list.push_str("<li class='book-item'><div class='book-info'><span class='book-title'>No books found</span><span class='book-meta'>Upload some!</span></div></li>");
                            }
                            let free_space = String::from("Check Console"); // Calculating free space is complex in lfs

                            let part1_len = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0);
                            let part2_start = part1_len + "{BOOK_LIST}".len();
                            let part2_end = INDEX_HTML[part2_start..].find("{FREE_SPACE}").map(|i| part2_start + i).unwrap_or(part2_start);
                            let part3_start = part2_end + "{FREE_SPACE}".len();

                            let content_length = part1_len + book_list.len() + (part2_end - part2_start) + free_space.len() + (INDEX_HTML.len() - part3_start);

                            let headers = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", content_length);
                            
                            self.state = HttpState::SendingHeaders {
                                headers,
                                offset: 0,
                            };
                        } else if req.starts_with("POST /upload") {
                            info!("Handling upload");
                            
                            // Find headers end
                            if let Some(headers_end) = req.find("\r\n\r\n") {
                                let body_start = headers_end + 4;
                                
                                // Extract filename from URL: /upload?file=hello.txt
                                let mut filename = String::from("upload.txt");
                                if let Some(file_idx) = req.find("file=") {
                                    let substr = &req[file_idx + 5..];
                                    if let Some(end_idx) = substr.find(' ') {
                                        let raw_name = &substr[..end_idx];
                                        // A real unescape is needed, but we'll do a simple replace of %20 for now
                                        filename = String::from(raw_name).replace("%20", " ");
                                    }
                                }
                                
                                // Parse Content-Length
                                let mut content_length = 0;
                                if let Some(cl_idx) = req.find("Content-Length: ") {
                                    let substr = &req[cl_idx + 16..];
                                    if let Some(end_idx) = substr.find("\r\n") {
                                        if let Ok(val) = substr[..end_idx].parse::<usize>() {
                                            content_length = val;
                                        }
                                    }
                                }

                                info!("Uploading file: {} ({} bytes)", filename, content_length);
                                
                                // Delete existing file if any
                                let mut path_buf = [0u8; 64];
                                path_buf[0] = b'/';
                                let name_bytes = filename.as_bytes();
                                let copy_len = core::cmp::min(name_bytes.len(), 62);
                                path_buf[1..1+copy_len].copy_from_slice(&name_bytes[..copy_len]);
                                path_buf[1+copy_len] = 0; // null terminator
                                
                                let path_str = core::str::from_utf8(&path_buf[..1+copy_len+1]).unwrap();
                                let path = littlefs2::path::Path::from_str_with_nul(path_str).unwrap();
                                
                                let _ = fs.remove(path); // ignore error if it doesn't exist

                                // Write the initial body chunk if any
                                let initial_chunk = &req_data[body_start..];
                                if !initial_chunk.is_empty() {
                                    if let Ok(_) = fs.open_file_with_options_and_then(
                                        |opts| opts.write(true).create(true).truncate(false),
                                        path,
                                        |file| {
                                            file.write(initial_chunk)?;
                                            Ok(())
                                        }
                                    ) {
                                        content_length = content_length.saturating_sub(initial_chunk.len());
                                    }
                                }

                                if content_length > 0 {
                                    self.state = HttpState::ReceivingUpload {
                                        filename,
                                        remaining: content_length,
                                        buffer: alloc::vec::Vec::with_capacity(8192),
                                    };
                                } else {
                                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: 2\r\n\r\nOK");
                                    self.state = HttpState::SendingUploadResponse {
                                        response,
                                        offset: 0,
                                    };
                                }
                            }
                        } else if req.starts_with("POST /del") {
                            info!("Handling delete");
                            if let Some(file_idx) = req.find("file=") {
                                let substr = &req[file_idx + 5..];
                                if let Some(end_idx) = substr.find(' ') {
                                    let raw_name = &substr[..end_idx];
                                    let filename = String::from(raw_name).replace("%20", " ");
                                    
                                    let mut path_buf = [0u8; 64];
                                    path_buf[0] = b'/';
                                    let name_bytes = filename.as_bytes();
                                    let copy_len = core::cmp::min(name_bytes.len(), 62);
                                    path_buf[1..1+copy_len].copy_from_slice(&name_bytes[..copy_len]);
                                    path_buf[1+copy_len] = 0;
                                    
                                    if let Ok(path_str) = core::str::from_utf8(&path_buf[..1+copy_len+1]) {
                                        if let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                                            let _ = fs.remove(path);
                                        }
                                    }
                                }
                            }
                            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: 2\r\n\r\nOK");
                            self.state = HttpState::SendingUploadResponse {
                                response,
                                offset: 0,
                            };
                        } else {
                            let response = format!("HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                            self.state = HttpState::SendingNotFound {
                                response,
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
                        
                        let free_space = 8192 - buffer.len();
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
                        info!("Buffered {} bytes. Remaining: {}", bytes_processed, remaining);
                    }
                    
                    if buffer.len() >= 8192 || *remaining == 0 {
                        if !buffer.is_empty() {
                            let mut path_buf = [0u8; 64];
                            path_buf[0] = b'/';
                            let name_bytes = filename.as_bytes();
                            let copy_len = core::cmp::min(name_bytes.len(), 62);
                            path_buf[1..1+copy_len].copy_from_slice(&name_bytes[..copy_len]);
                            path_buf[1+copy_len] = 0;
                            
                            let path_str = core::str::from_utf8(&path_buf[..1+copy_len+1]).unwrap();
                            let path = littlefs2::path::Path::from_str_with_nul(path_str).unwrap();

                            match fs.open_file_with_options_and_then(
                                |opts| opts.write(true).create(true),
                                path,
                                |file| {
                                    file.seek(littlefs2::io::SeekFrom::End(0))?;
                                    file.write(buffer)?;
                                    Ok(())
                                }
                            ) {
                                Ok(_) => {
                                    info!("Flushed {} bytes to disk.", buffer.len());
                                    buffer.clear();
                                },
                                Err(e) => {
                                    error!("FS Error during upload: {:?}", e);
                                    buffer.clear(); // Consume to prevent hang
                                }
                            }
                        }
                    }

                    if *remaining == 0 && buffer.is_empty() {
                        info!("Upload complete!");
                        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: 2\r\n\r\nOK");
                        self.state = HttpState::SendingUploadResponse {
                            response,
                            offset: 0,
                        };
                    }
                }
            }
            HttpState::SendingHeaders { headers, offset } => {
                if socket.can_send() {
                    let chunk = &headers.as_bytes()[*offset..];
                    if chunk.is_empty() {
                        self.state = HttpState::SendingPart1 { offset: 0 };
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if *offset >= headers.len() {
                                self.state = HttpState::SendingPart1 { offset: 0 };
                            }
                        }
                    }
                }
            }
            HttpState::SendingPart1 { offset } => {
                if socket.can_send() {
                    let end_idx = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0);
                    let chunk = &INDEX_HTML.as_bytes()[*offset..end_idx];
                    if chunk.is_empty() {
                        let mut book_list = String::new();
                        if let Ok(_dir) = fs.read_dir_and_then(
                            littlefs2::path::Path::from_str_with_nul("/\0").unwrap(),
                            |dir| {
                                for entry in dir {
                                    if let Ok(entry) = entry {
                                        if entry.file_type().is_file() {
                                            let name_str: &str = entry.file_name().as_ref();
                                            if !name_str.starts_with(".") {
                                                let size = entry.metadata().len();
                                                book_list.push_str(&format!("<li class='book-item'><div class='book-info'><span class='book-title'>{}</span><span class='book-meta'>{} bytes</span></div><button class='btn-delete' onclick='deleteBook(\"{}\")'>Delete</button></li>", name_str, size, name_str));
                                            }
                                        }
                                    }
                                }
                                Ok(())
                            }
                        ) {}
                        if book_list.is_empty() {
                            book_list.push_str("<li class='book-item'><div class='book-info'><span class='book-title'>No books found</span><span class='book-meta'>Upload some!</span></div></li>");
                        }
                        self.state = HttpState::SendingBookList { books: book_list, offset: 0 };
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if *offset >= end_idx {
                                let mut book_list = String::new();
                                if let Ok(_dir) = fs.read_dir_and_then(
                                    littlefs2::path::Path::from_str_with_nul("/\0").unwrap(),
                                    |dir| {
                                        for entry in dir {
                                            if let Ok(entry) = entry {
                                                if entry.file_type().is_file() {
                                                    let name_str: &str = entry.file_name().as_ref();
                                                    if !name_str.starts_with(".") {
                                                        let size = entry.metadata().len();
                                                        book_list.push_str(&format!("<li class='book-item'><div class='book-info'><span class='book-title'>{}</span><span class='book-meta'>{} bytes</span></div><button class='btn-delete' onclick='deleteBook(\"{}\")'>Delete</button></li>", name_str, size, name_str));
                                                    }
                                                }
                                            }
                                        }
                                        Ok(())
                                    }
                                ) {}
                                if book_list.is_empty() {
                                    book_list.push_str("<li class='book-item'><div class='book-info'><span class='book-title'>No books found</span><span class='book-meta'>Upload some!</span></div></li>");
                                }
                                self.state = HttpState::SendingBookList { books: book_list, offset: 0 };
                            }
                        }
                    }
                }
            }
            HttpState::SendingBookList { books, offset } => {
                if socket.can_send() {
                    let chunk = &books.as_bytes()[*offset..];
                    if chunk.is_empty() {
                        self.state = HttpState::SendingPart2 { offset: 0 };
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if *offset >= books.len() {
                                self.state = HttpState::SendingPart2 { offset: 0 };
                            }
                        }
                    }
                }
            }
            HttpState::SendingPart2 { offset } => {
                if socket.can_send() {
                    let p1_end = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0) + "{BOOK_LIST}".len();
                    let p2_end = INDEX_HTML[p1_end..].find("{FREE_SPACE}").map(|i| p1_end + i).unwrap_or(p1_end);
                    
                    let true_offset = p1_end + *offset;
                    let chunk = &INDEX_HTML.as_bytes()[true_offset..p2_end];
                    
                    if chunk.is_empty() {
                        let space = String::from("Check Console");
                        self.state = HttpState::SendingFreeSpace { space, offset: 0 };
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if true_offset + written >= p2_end {
                                let space = String::from("Check Console");
                                self.state = HttpState::SendingFreeSpace { space, offset: 0 };
                            }
                        }
                    }
                }
            }
            HttpState::SendingFreeSpace { space, offset } => {
                if socket.can_send() {
                    let chunk = &space.as_bytes()[*offset..];
                    if chunk.is_empty() {
                        self.state = HttpState::SendingPart3 { offset: 0 };
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if *offset >= space.len() {
                                self.state = HttpState::SendingPart3 { offset: 0 };
                            }
                        }
                    }
                }
            }
            HttpState::SendingPart3 { offset } => {
                if socket.can_send() {
                    let p1_end = INDEX_HTML.find("{BOOK_LIST}").unwrap_or(0) + "{BOOK_LIST}".len();
                    let p2_end = INDEX_HTML[p1_end..].find("{FREE_SPACE}").map(|i| p1_end + i).unwrap_or(p1_end);
                    let p3_start = p2_end + "{FREE_SPACE}".len();
                    
                    let true_offset = p3_start + *offset;
                    let chunk = &INDEX_HTML.as_bytes()[true_offset..];
                    
                    if chunk.is_empty() {
                        socket.close();
                        self.state = HttpState::Idle;
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if true_offset + written >= INDEX_HTML.len() {
                                socket.close();
                                self.state = HttpState::Idle;
                            }
                        }
                    }
                }
            }
            HttpState::SendingUploadResponse { response, offset } => {
                if socket.can_send() {
                    let chunk = &response.as_bytes()[*offset..];
                    if chunk.is_empty() {
                        socket.close();
                        self.state = HttpState::Idle;
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if *offset >= response.len() {
                                socket.close();
                                self.state = HttpState::Idle;
                            }
                        }
                    }
                }
            }
            HttpState::SendingNotFound { response, offset } => {
                if socket.can_send() {
                    let chunk = &response.as_bytes()[*offset..];
                    if chunk.is_empty() {
                        socket.close();
                        self.state = HttpState::Idle;
                    } else {
                        if let Ok(written) = socket.send_slice(chunk) {
                            *offset += written;
                            if *offset >= response.len() {
                                socket.close();
                                self.state = HttpState::Idle;
                            }
                        }
                    }
                }
            }
        }
    }
}

