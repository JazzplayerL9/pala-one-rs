use crate::input::ButtonEvent;
use crate::ui::{Screen, ScreenType};
use embedded_graphics::{
    mono_font::MonoTextStyleBuilder,
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use profont::PROFONT_12_POINT;
use alloc::vec::Vec;

use alloc::string::String;

pub struct ReaderScreen {
    filename: String,
    page_offset: usize,
    page_history: Vec<usize>,
    progress_loaded: bool,
    current_page_bytes: usize,
    file_size: usize,
}

impl ReaderScreen {
    pub fn new(filename: String) -> Self {
        Self {
            filename,
            page_offset: 0,
            page_history: Vec::new(),
            progress_loaded: false,
            current_page_bytes: 0,
            file_size: 0,
        }
    }

    fn get_prog_path<'b>(&self, buf: &'b mut [u8; 64]) -> Result<&'b str, core::str::Utf8Error> {
        buf[0] = b'/';
        buf[1] = b'.';
        let name_bytes = self.filename.as_bytes();
        let copy_len = core::cmp::min(name_bytes.len(), 58);
        buf[2..2+copy_len].copy_from_slice(&name_bytes[..copy_len]);
        buf[2+copy_len] = b'.';
        buf[2+copy_len+1] = b'p';
        buf[2+copy_len+2] = 0;
        core::str::from_utf8(&buf[..2+copy_len+3])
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
            if let Ok(path_str) = self.get_prog_path(&mut buf) {
                if let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                    if let Ok(_) = fs.open_file_and_then(path, |file| {
                        let mut offset_buf = [0u8; 16];
                        if let Ok(len) = file.read(&mut offset_buf) {
                            if let Ok(s) = core::str::from_utf8(&offset_buf[..len]) {
                                if let Ok(offset) = s.parse::<usize>() {
                                    self.page_offset = offset;
                                }
                            }
                        }
                        Ok(())
                    }) {}
                }
            }
        }

        let font = match settings.font_size {
            0 => &profont::PROFONT_9_POINT,
            1 => &profont::PROFONT_12_POINT,
            _ => &profont::PROFONT_18_POINT,
        };
        
        let style = MonoTextStyleBuilder::new()
            .font(font)
            .text_color(fg_color)
            .background_color(bg_color)
            .build();

        let mut text_buf = [0u8; 512]; 
        let mut read_len = 0;

        let mut path_buf = [0u8; 64];
        if let Ok(_path_str) = self.get_prog_path(&mut path_buf) { /* ignore */ }
        
        path_buf[0] = b'/';
        let name_bytes = self.filename.as_bytes();
        let copy_len = core::cmp::min(name_bytes.len(), 62);
        path_buf[1..1+copy_len].copy_from_slice(&name_bytes[..copy_len]);
        path_buf[1+copy_len] = 0;
        
        if let Ok(path_str) = core::str::from_utf8(&path_buf[..1+copy_len+1]) {
            if let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                if let Ok(_) = fs.open_file_and_then(path, |file| {
                    self.file_size = file.len().unwrap_or(0);
                    if let Ok(_) = file.seek(littlefs2::io::SeekFrom::Start(self.page_offset as u32)) {
                        read_len = file.read(&mut text_buf).unwrap_or(0);
                    }
                    Ok(())
                }) {}
            }
        }

        // We can safely process invalid UTF-8 by using lossy or char indices.
        // But since we are reading chunks, we just parse valid utf8 prefix.
        let valid_str = match core::str::from_utf8(&text_buf[..read_len]) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&text_buf[..e.valid_up_to()]).unwrap_or(""),
        };

        // Manual text layout
        let char_width = match settings.font_size { 0 => 6, 1 => 8, _ => 12 };
        let margin_x = match settings.margins { 0 => 2, 1 => 8, _ => 16 };
        let line_height = match settings.font_size { 0 => 10, 1 => 15, _ => 20 };
        let max_lines = match settings.font_size { 0 => 9, 1 => 7, _ => 5 };
        
        let max_chars_per_line = ((display.bounding_box().size.width as i32 - (margin_x * 2)) / char_width) as usize;
        
        let mut lines = 0;
        let mut bytes_consumed = 0;
        
        let mut cursor_y = 28;
        let mut cursor_x = margin_x;
        
        // We will build lines word by word
        // Since we need to replace chars, we'll accumulate the draw string in a local buffer
        let mut word_buf = [0u8; 128];
        let mut word_len_chars = 0;
        let mut word_len_bytes = 0;
        
        let mut current_line_chars = 0;
        let mut line_has_content = false;
        
        let mut char_iter = valid_str.char_indices().peekable();
        
        while let Some((byte_idx, c)) = char_iter.next() {
            if lines >= max_lines {
                break;
            }
            
            // Replace common smart punctuation with ASCII equivalents
            let mapped_c = match c {
                '‘' | '’' | '`' => '\'',
                '“' | '”' | '«' | '»' => '"',
                '—' | '–' => '-',
                '…' => '.',
                '\r' => ' ', // Map carriage return to space instead of skipping it to prevent glued words
                _ => c,
            };
            
            let is_whitespace = mapped_c.is_whitespace();
            let is_hyphen = mapped_c == '-';
            
            // If it's a whitespace or a hyphen, it marks a boundary where we can break.
            if is_whitespace || is_hyphen {
                let is_newline = mapped_c == '\n';
                
                if is_hyphen {
                    // Accumulate hyphen into the word
                    let mut encode_buf = [0u8; 4];
                    let encoded = mapped_c.encode_utf8(&mut encode_buf);
                    if word_len_bytes + encoded.len() <= 128 {
                        word_buf[word_len_bytes..word_len_bytes + encoded.len()].copy_from_slice(encoded.as_bytes());
                        word_len_bytes += encoded.len();
                        word_len_chars += 1;
                    }
                }

                if word_len_chars > 0 {
                    // Does this word fit on the current line?
                    if current_line_chars + word_len_chars > max_chars_per_line && line_has_content {
                        lines += 1;
                        cursor_x = margin_x;
                        cursor_y += line_height;
                        current_line_chars = 0;
                        line_has_content = false;
                        
                        if lines >= max_lines {
                            break;
                        }
                    }
                    
                    // Draw the word
                    let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                    let _ = Text::new(draw_str, Point::new(cursor_x, cursor_y), style).draw(display);
                    cursor_x += (word_len_chars as i32) * char_width;
                    current_line_chars += word_len_chars;
                    line_has_content = true;
                }
                
                // We successfully consumed up to this break
                bytes_consumed = byte_idx + c.len_utf8();
                word_len_bytes = 0;
                word_len_chars = 0;
                
                if is_newline {
                    lines += 1;
                    cursor_x = margin_x;
                    cursor_y += line_height;
                    current_line_chars = 0;
                    line_has_content = false;
                } else if is_whitespace && line_has_content {
                    // Only advance the cursor for the space if it was whitespace (not hyphen!)
                    cursor_x += char_width;
                    current_line_chars += 1;
                }
            } else {
                // Regular character, accumulate in word_buf
                let mut encode_buf = [0u8; 4];
                let encoded = mapped_c.encode_utf8(&mut encode_buf);
                
                // If appending this char exceeds max_chars_per_line, we must hard-wrap the word!
                if word_len_chars >= max_chars_per_line {
                    // Draw what we have so far
                    if current_line_chars > 0 {
                        lines += 1;
                        cursor_x = margin_x;
                        cursor_y += line_height;
                        current_line_chars = 0;
                        line_has_content = false;
                        if lines >= max_lines { break; }
                    }
                    
                    let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                    let _ = Text::new(draw_str, Point::new(cursor_x, cursor_y), style).draw(display);
                    
                    lines += 1;
                    cursor_x = margin_x;
                    cursor_y += line_height;
                    current_line_chars = 0;
                    line_has_content = false;
                    
                    word_len_bytes = 0;
                    word_len_chars = 0;
                    if lines >= max_lines { break; }
                }
                
                // Just in case it's a huge word or non-ascii mapped char (which it shouldn't be now)
                for &b in encoded.as_bytes() {
                    if word_len_bytes < word_buf.len() {
                        word_buf[word_len_bytes] = b;
                        word_len_bytes += 1;
                    }
                }
                word_len_chars += 1;
            }
        }
        
        // If we ran out of text but still have a pending word, draw it!
        if word_len_bytes > 0 && lines < max_lines {
            if current_line_chars + word_len_chars > max_chars_per_line && line_has_content {
                lines += 1;
                cursor_x = 4;
                cursor_y += 15;
            }
            
            if lines < max_lines {
                let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                let _ = Text::new(draw_str, Point::new(cursor_x, cursor_y), style).draw(display);
                bytes_consumed = valid_str.len();
            }
        }
        
        if bytes_consumed == 0 && !valid_str.is_empty() {
            bytes_consumed = valid_str.len(); // force progress
        }
        
        self.current_page_bytes = bytes_consumed;

        // Draw reading progress bar at the very bottom
        if self.file_size > 0 {
            use embedded_graphics::primitives::{Rectangle, PrimitiveStyle};
            let progress_width = ((self.page_offset as f32 / self.file_size as f32) * 250.0) as u32;
            let progress_width = core::cmp::min(progress_width, 250);
            
            let _ = Rectangle::new(Point::new(0, 120), Size::new(progress_width, 2))
                .into_styled(PrimitiveStyle::with_fill(fg_color))
                .draw(display);
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, stats: &mut crate::statistics::Statistics) -> Option<super::ScreenType> {
        let mut changed = false;
        match event {
            crate::input::ButtonEvent::ShortPress => {
                if self.current_page_bytes > 0 {
                    stats.pages_read += 1;
                    stats.save(fs);
                    self.page_history.push(self.page_offset);
                    self.page_offset += self.current_page_bytes;
                    changed = true;
                }
            }
            ButtonEvent::DoublePress => {
                if let Some(prev_offset) = self.page_history.pop() {
                    self.page_offset = prev_offset;
                } else {
                    self.page_offset = 0; // fallback to start
                }
                changed = true;
            }
            ButtonEvent::TriplePress => {
                return Some(ScreenType::BookList);
            }
            _ => {}
        }

        if changed {
            let mut buf = [0u8; 64];
            if let Ok(path_str) = self.get_prog_path(&mut buf) {
                if let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) {
                    use alloc::format;
                    let offset_str = format!("{}", self.page_offset);
                    let _ = fs.open_file_with_options_and_then(
                        |opts| opts.write(true).create(true).truncate(true),
                        path,
                        |file| {
                            file.write(offset_str.as_bytes())?;
                            Ok(())
                        }
                    );
                }
            }
        }
        None
    }
}
