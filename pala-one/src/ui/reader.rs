use crate::input::ButtonEvent;
use crate::ui::{Screen, ScreenType};
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use alloc::vec::Vec;
use u8g2_fonts::{fonts, U8g2TextStyle};

use alloc::{format, string::String};
use pala_core::bookmarks::{Bookmark, decode_bookmarks, encode_bookmarks, toggle_bookmark};
use pala_core::page_history::{decode_page_history, encode_page_history};

pub struct ReaderScreen {
    filename: String,
    page_offset: usize,
    page_history: Vec<usize>,
    progress_loaded: bool,
    current_page_bytes: usize,
    file_size: usize,
    bookmarks: Vec<Bookmark>,
    menu_open: bool,
    menu_cursor: usize,
    bookmark_list_open: bool,
    bookmark_cursor: usize,
}

impl ReaderScreen {
    #[must_use]
    pub fn new(filename: String) -> Self {
        Self {
            filename,
            page_offset: 0,
            page_history: Vec::new(),
            progress_loaded: false,
            current_page_bytes: 0,
            file_size: 0,
            bookmarks: Vec::new(),
            menu_open: false,
            menu_cursor: 0,
            bookmark_list_open: false,
            bookmark_cursor: 0,
        }
    }

    fn get_meta_path<'b>(&self, ext: &[u8], buf: &'b mut [u8; 64]) -> Result<&'b str, core::str::Utf8Error> {
        buf[0] = b'/';
        buf[1] = b'.';
        let name_bytes = self.filename.as_bytes();
        let max_name = 64 - 3 - ext.len();
        let copy_len = core::cmp::min(name_bytes.len(), max_name);
        buf[2..2 + copy_len].copy_from_slice(&name_bytes[..copy_len]);
        buf[2 + copy_len] = b'.';
        let ext_start = 3 + copy_len;
        buf[ext_start..ext_start + ext.len()].copy_from_slice(ext);
        buf[ext_start + ext.len()] = 0;
        core::str::from_utf8(&buf[..=(ext_start + ext.len())])
    }

    fn is_bookmarked(&self) -> bool {
        self.bookmarks.iter().any(|b| b.offset == self.page_offset)
    }

    fn save_progress(&self, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        let mut buf = [0u8; 64];
        if let Ok(path_str) = self.get_meta_path(b"p", &mut buf)
            && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                let offset_str = format!("{}", self.page_offset);
                let _ = fs.open_file_with_options_and_then(
                    |opts| opts.write(true).create(true).truncate(true),
                    path,
                    |file| {
                        file.write(offset_str.as_bytes())?;
                        Ok(())
                    },
                );
            }
        let mut hbuf = [0u8; 64];
        if let Ok(path_str) = self.get_meta_path(b"h", &mut hbuf)
            && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                let encoded = encode_page_history(&self.page_history);
                let _ = fs.open_file_with_options_and_then(
                    |opts| opts.write(true).create(true).truncate(true),
                    path,
                    |file| {
                        file.write(&encoded)?;
                        Ok(())
                    },
                );
            }
    }

    fn save_bookmarks(&self, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        let mut buf = [0u8; 64];
        if let Ok(path_str) = self.get_meta_path(b"bm", &mut buf)
            && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                let encoded = encode_bookmarks(&self.bookmarks);
                let _ = fs.open_file_with_options_and_then(
                    |opts| opts.write(true).create(true).truncate(true),
                    path,
                    |file| {
                        file.write(&encoded)?;
                        Ok(())
                    },
                );
            }
    }
}

impl Screen for ReaderScreen {
    fn title(&self) -> &str {
        &self.filename
    }

    fn draw(&mut self, display: &mut HeltecDisplay, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        display.clear_buffer(bg_color);
        
        if !self.progress_loaded {
            self.progress_loaded = true;
            let mut buf = [0u8; 64];
            if let Ok(path_str) = self.get_meta_path(b"p", &mut buf)
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                    let _ = fs.open_file_and_then(path, |file| {
                        let mut offset_buf = [0u8; 16];
                        if let Ok(len) = file.read(&mut offset_buf)
                            && let Ok(s) = core::str::from_utf8(&offset_buf[..len])
                                && let Ok(offset) = s.parse::<usize>() {
                                    self.page_offset = offset;
                                }
                        Ok(())
                    });
                }
            let mut hbuf = [0u8; 64];
            if let Ok(path_str) = self.get_meta_path(b"h", &mut hbuf)
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                    let _ = fs.open_file_and_then(path, |file| {
                        let mut raw = [0u8; 256];
                        if let Ok(len) = file.read(&mut raw) {
                            self.page_history = decode_page_history(&raw[..len]);
                        }
                        Ok(())
                    });
                }
            let mut bm_buf = [0u8; 64];
            if let Ok(path_str) = self.get_meta_path(b"bm", &mut bm_buf)
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                    let _ = fs.open_file_and_then(path, |file| {
                        let mut raw = [0u8; 1024];
                        if let Ok(len) = file.read(&mut raw) {
                            self.bookmarks = decode_bookmarks(&raw[..len]);
                        }
                        Ok(())
                    });
                }
        }

        if self.bookmark_list_open {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
            if self.bookmarks.is_empty() {
                let _ = Text::new("No bookmarks yet.", Point::new(10, 40), style).draw(display);
            } else {
                if self.bookmark_cursor >= self.bookmarks.len() {
                    self.bookmark_cursor = self.bookmarks.len() - 1;
                }
                let offset = self.bookmark_cursor.saturating_sub(4);
                for (i, bm) in self.bookmarks.iter().enumerate().skip(offset).take(5) {
                    let y = 36 + ((i - offset) as i32 * 18);
                    if i == self.bookmark_cursor {
                        let _ = Text::new(">", Point::new(4, y), selected_style.clone()).draw(display);
                        let _ = Text::new(&bm.label, Point::new(14, y), selected_style.clone()).draw(display);
                    } else {
                        let _ = Text::new(&bm.label, Point::new(14, y), style.clone()).draw(display);
                    }
                }
            }
            return Ok(());
        }

        if self.menu_open {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
            let bm_action = if self.is_bookmarked() { "Remove Bookmark" } else { "Bookmark Page" };
            let bm_list = format!("Bookmarks ({})", self.bookmarks.len());
            let items: [&str; 5] = [
                "Resume",
                bm_action,
                &bm_list,
                "Back to Books",
                "Library",
            ];
            for (i, item) in items.iter().enumerate() {
                let y = 34 + (i as i32 * 18);
                if i == self.menu_cursor {
                    let _ = Text::new(">", Point::new(4, y), selected_style.clone()).draw(display);
                    let _ = Text::new(item, Point::new(14, y), selected_style.clone()).draw(display);
                } else {
                    let _ = Text::new(item, Point::new(14, y), style.clone()).draw(display);
                }
            }
            return Ok(());
        }

        let mut text_buf = [0u8; 512]; 
        let mut read_len = 0;

        let mut path_buf = [0u8; 64];
        
        path_buf[0] = b'/';
        let name_bytes = self.filename.as_bytes();
        let copy_len = core::cmp::min(name_bytes.len(), 62);
        path_buf[1..=copy_len].copy_from_slice(&name_bytes[..copy_len]);
        path_buf[1+copy_len] = 0;
        
        if let Ok(path_str) = core::str::from_utf8(&path_buf[..=(1 + copy_len)])
            && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
                && let Ok(()) = fs.open_file_and_then(path, |file| {
                    self.file_size = file.len().unwrap_or(0);
                    if file.seek(littlefs2::io::SeekFrom::Start(self.page_offset as u32)).is_ok() {
                        read_len = file.read(&mut text_buf).unwrap_or(0);
                    }
                    Ok(())
                }) {}

        let valid_str = match core::str::from_utf8(&text_buf[..read_len]) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&text_buf[..e.valid_up_to()]).unwrap_or(""),
        };

        let final_bytes_consumed;

        macro_rules! draw_with_font {
            ($font:expr) => {
                {
                    let style = U8g2TextStyle::new($font, fg_color);
                    let margin_x = match settings.margins { 0 => 2, 1 => 8, _ => 16 };
                    let line_height = match settings.font_size { 0 => 12, 1 => 15, 2 => 18, _ => 21 };
                    let max_lines = match settings.font_size { 0 => 8, 1 => 6, 2 => 5, _ => 4 };
                    
                    let max_width = 250 - (margin_x * 2);
                    let space_width = {
                        use embedded_graphics::text::renderer::TextRenderer;
                        style.measure_string(" ", Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
                    };
                    
                    let mut lines = 0;
                    let mut bytes_consumed = 0;
                    
                    let mut cursor_y = 18 + line_height; // Status bar is 16px, 2px gap, plus line_height to baseline
                    let mut cursor_x = margin_x;
                    
                    let mut word_buf = [0u8; 128];
                    let mut word_len_chars = 0;
                    let mut word_len_bytes = 0;
                    
                    let mut current_line_width = 0;
                    let mut line_has_content = false;
                    
                    let mut char_iter = valid_str.char_indices().peekable();
                    
                    while let Some((byte_idx, c)) = char_iter.next() {
                        if lines >= max_lines {
                            break;
                        }
                        
                        let mapped_c = match c {
                            '‘' | '’' | '`' => '\'',
                            '“' | '”' | '«' | '»' => '"',
                            '—' | '–' => '-',
                            '…' => '.',
                            '\r' => ' ',
                            _ => c,
                        };
                        
                        let is_whitespace = mapped_c.is_whitespace();
                        let is_hyphen = mapped_c == '-';
                        
                        if is_whitespace || is_hyphen {
                            let is_newline = mapped_c == '\n';
                            
                            if is_hyphen {
                                let mut encode_buf = [0u8; 4];
                                let encoded = mapped_c.encode_utf8(&mut encode_buf);
                                if word_len_bytes + encoded.len() <= 128 {
                                    word_buf[word_len_bytes..word_len_bytes + encoded.len()].copy_from_slice(encoded.as_bytes());
                                    word_len_bytes += encoded.len();
                                    word_len_chars += 1;
                                }
                            }

                            if word_len_chars > 0 {
                                let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                                let word_width = {
                                    use embedded_graphics::text::renderer::TextRenderer;
                                    style.measure_string(draw_str, Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
                                };

                                if current_line_width + word_width > max_width && line_has_content {
                                    lines += 1;
                                    cursor_x = margin_x;
                                    cursor_y += line_height;
                                    current_line_width = 0;
                                    line_has_content = false;
                                    
                                    if lines >= max_lines {
                                        break;
                                    }
                                }
                                
                                let _ = Text::new(draw_str, Point::new(cursor_x, cursor_y), style.clone()).draw(display);
                                cursor_x += word_width;
                                current_line_width += word_width;
                                line_has_content = true;
                            }
                            
                            bytes_consumed = byte_idx + c.len_utf8();
                            word_len_bytes = 0;
                            word_len_chars = 0;
                            
                            if is_newline {
                                lines += 1;
                                cursor_x = margin_x;
                                cursor_y += line_height;
                                current_line_width = 0;
                                line_has_content = false;
                            } else if is_whitespace && line_has_content {
                                cursor_x += space_width;
                                current_line_width += space_width;
                            }
                        } else {
                            let mut encode_buf = [0u8; 4];
                            let encoded = mapped_c.encode_utf8(&mut encode_buf);
                            
                            let current_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                            let current_str_width = {
                                use embedded_graphics::text::renderer::TextRenderer;
                                style.measure_string(current_str, Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
                            };
                            let char_width = {
                                use embedded_graphics::text::renderer::TextRenderer;
                                style.measure_string(encoded, Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
                            };
                            
                            if current_str_width + char_width > max_width {
                                if line_has_content && current_line_width + current_str_width > max_width {
                                    lines += 1;
                                    cursor_x = margin_x;
                                    cursor_y += line_height;
                                    current_line_width = 0;
                                    line_has_content = false;
                                    if lines >= max_lines { break; }
                                }
                                
                                let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                                let _ = Text::new(draw_str, Point::new(cursor_x, cursor_y), style.clone()).draw(display);
                                
                                lines += 1;
                                cursor_x = margin_x;
                                cursor_y += line_height;
                                current_line_width = 0;
                                line_has_content = false;
                                
                                word_len_bytes = 0;
                                word_len_chars = 0;
                                if lines >= max_lines { break; }
                            }
                            
                            for &b in encoded.as_bytes() {
                                if word_len_bytes < word_buf.len() {
                                    word_buf[word_len_bytes] = b;
                                    word_len_bytes += 1;
                                }
                            }
                            word_len_chars += 1;
                        }
                    }
                    
                    if word_len_chars > 0 && lines < max_lines {
                        let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                        let word_width = {
                            use embedded_graphics::text::renderer::TextRenderer;
                            style.measure_string(draw_str, Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
                        };
                        if current_line_width + word_width > max_width && line_has_content {
                            cursor_x = margin_x;
                            cursor_y += line_height;
                        }
                        let _ = Text::new(draw_str, Point::new(cursor_x, cursor_y), style.clone()).draw(display);
                        bytes_consumed += word_len_bytes;
                    }
                    
                    final_bytes_consumed = bytes_consumed;
                }
            }
        }

        match settings.font_size {
            0 => draw_with_font!(fonts::u8g2_font_helvR08_te),
            1 => draw_with_font!(fonts::u8g2_font_helvR10_te),
            2 => draw_with_font!(fonts::u8g2_font_helvR12_te),
            _ => draw_with_font!(fonts::u8g2_font_helvR14_te),
        }
        
        let mut bytes_consumed = final_bytes_consumed;
        
        if bytes_consumed == 0 && !valid_str.is_empty() {
            bytes_consumed = valid_str.len(); // force progress
        }
        
        self.current_page_bytes = bytes_consumed;

        // Draw reading progress bar at the very bottom
        if self.file_size > 0 {
            use embedded_graphics::primitives::{Rectangle, PrimitiveStyle};
            let progress_width = ((self.page_offset as f32 / self.file_size as f32) * 250.0) as u32;
            let progress_width = core::cmp::min(progress_width, 250);
            
            let _ = Rectangle::new(Point::new(0, 118), Size::new(progress_width, 4))
                .into_styled(PrimitiveStyle::with_fill(fg_color))
                .draw(display);
        }

        // Draw bookmark ribbon indicator if current page is bookmarked
        if self.is_bookmarked() {
            use embedded_graphics::primitives::{Rectangle, PrimitiveStyle};
            let _ = Rectangle::new(Point::new(240, 18), Size::new(6, 10))
                .into_styled(PrimitiveStyle::with_fill(fg_color))
                .draw(display);
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, stats: &mut crate::statistics::Statistics) -> Option<super::ScreenType> {
        if self.bookmark_list_open {
            match event {
                ButtonEvent::ShortPress if !self.bookmarks.is_empty() => {
                    self.bookmark_cursor = (self.bookmark_cursor + 1) % self.bookmarks.len();
                }
                ButtonEvent::DoublePress if !self.bookmarks.is_empty() => {
                    self.page_history.push(self.page_offset);
                    self.page_offset = self.bookmarks[self.bookmark_cursor].offset;
                    self.bookmark_list_open = false;
                    self.menu_open = false;
                    self.save_progress(fs);
                }
                ButtonEvent::TriplePress => {
                    self.bookmark_list_open = false;
                }
                _ => {}
            }
            return None;
        }

        if self.menu_open {
            match event {
                ButtonEvent::ShortPress => {
                    self.menu_cursor = (self.menu_cursor + 1) % 5;
                }
                ButtonEvent::DoublePress => match self.menu_cursor {
                    0 => {
                        self.menu_open = false;
                    }
                    1 => {
                        let pct = (self.page_offset * 100)
                            .checked_div(self.file_size)
                            .unwrap_or(0);
                        let label = format!("{}% (byte {})", pct, self.page_offset);
                        toggle_bookmark(&mut self.bookmarks, self.page_offset, label);
                        self.save_bookmarks(fs);
                        self.menu_open = false;
                    }
                    2 => {
                        self.bookmark_cursor = 0;
                        self.bookmark_list_open = true;
                    }
                    3 => return Some(ScreenType::BookList),
                    _ => return Some(ScreenType::Library),
                },
                ButtonEvent::TriplePress => {
                    self.menu_open = false;
                }
                _ => {}
            }
            return None;
        }

        let mut changed = false;
        match event {
            crate::input::ButtonEvent::ShortPress if self.current_page_bytes > 0 => {
                stats.pages_read += 1;
                stats.save(fs);
                self.page_history.push(self.page_offset);
                self.page_offset += self.current_page_bytes;
                changed = true;
            }
            ButtonEvent::DoublePress => {
                if let Some(prev_offset) = self.page_history.pop() {
                    self.page_offset = prev_offset;
                } else {
                    self.page_offset = 0;
                }
                changed = true;
            }
            ButtonEvent::TriplePress => {
                self.menu_cursor = 0;
                self.menu_open = true;
            }
            _ => {}
        }

        if changed {
            self.save_progress(fs);
        }
        None
    }
}
