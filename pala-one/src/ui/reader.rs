use crate::book_stream::BookStream;
use crate::input::ButtonEvent;
use crate::ui::fonts::ReaderFont;
use crate::ui::{ButtonAction, Screen, ScreenType};
use alloc::vec::Vec;
use alloc::{format, string::String};
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use littlefs2::io::Write as _;
use pala_core::bookmarks::{Bookmark, decode_bookmarks, encode_bookmarks, toggle_bookmark};
use pala_core::page_history::{decode_page_history, encode_page_history};
use u8g2_fonts::{U8g2TextStyle, fonts};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReaderOverlay {
    None,
    Menu,
    Bookmarks,
}

#[allow(clippy::struct_excessive_bools)]
pub struct ReaderScreen {
    filename: String,
    stream: Option<BookStream>,
    text_buf: Vec<u8>,
    page_offset: usize,
    page_history: Vec<usize>,
    progress_loaded: bool,
    progress_dirty: bool,
    unsaved_turns: u8,
    current_page_bytes: usize,
    file_size: usize,
    bookmarks: Vec<Bookmark>,
    overlay: ReaderOverlay,
    menu_cursor: usize,
    bookmark_cursor: usize,
    prefetch_pending: bool,
    stats_dirty: bool,
}

impl ReaderScreen {
    #[must_use]
    pub fn new(filename: String) -> Self {
        Self {
            filename,
            stream: None,
            text_buf: Vec::new(),
            page_offset: 0,
            page_history: Vec::new(),
            progress_loaded: false,
            progress_dirty: false,
            unsaved_turns: 0,
            current_page_bytes: 0,
            file_size: 0,
            bookmarks: Vec::new(),
            overlay: ReaderOverlay::None,
            menu_cursor: 0,
            bookmark_cursor: 0,
            prefetch_pending: false,
            stats_dirty: false,
        }
    }

    #[must_use]
    pub const fn has_dirty_progress(&self) -> bool {
        self.progress_dirty
    }

    #[must_use]
    pub const fn needs_periodic_flush(&self) -> bool {
        self.progress_dirty && self.unsaved_turns >= 5
    }

    #[must_use]
    pub const fn has_dirty_stats(&self) -> bool {
        self.stats_dirty
    }

    pub fn mark_stats_saved(&mut self) {
        self.stats_dirty = false;
    }

    #[must_use]
    pub const fn has_pending_prefetch(&self) -> bool {
        self.prefetch_pending && matches!(self.overlay, ReaderOverlay::None)
    }

    /// Warm the `BookStream` cache for the next page while the reader sits idle.
    pub fn prefetch_next_page(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) {
        self.prefetch_pending = false;
        if !matches!(self.overlay, ReaderOverlay::None) || self.current_page_bytes == 0 {
            return;
        }
        let next_offset = self.page_offset.saturating_add(self.current_page_bytes);
        if next_offset < self.file_size
            && let Some(ref mut stream) = self.stream
        {
            stream.prefetch_at(fs, next_offset, 1024);
        }
    }

    #[must_use]
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// Returns `true` when the reader menu or bookmark picker overlay is active.
    #[must_use]
    pub const fn is_overlay_open(&self) -> bool {
        !matches!(self.overlay, ReaderOverlay::None)
    }

    fn get_meta_path<'b>(
        &self,
        ext: &[u8],
        buf: &'b mut [u8; 64],
    ) -> Option<&'b str> {
        pala_core::http_util::format_meta_path_nul(&self.filename, ext, buf)
    }

    fn is_bookmarked(&self) -> bool {
        self.bookmarks.iter().any(|b| b.offset == self.page_offset)
    }

    fn push_history(&mut self, offset: usize) {
        if self.page_history.len() >= 64 {
            self.page_history.remove(0);
        }
        self.page_history.push(offset);
    }

    /// Estimate a clean previous-page byte offset when `page_history` is empty
    /// (for example after jumping via the Web UI).
    fn step_back_without_history(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) -> usize {
        if self.page_offset == 0 {
            return 0;
        }
        let step = self.current_page_bytes.clamp(128, 1024);
        let candidate = self.page_offset.saturating_sub(step);
        if candidate == 0 {
            return 0;
        }
        let Some(ref mut stream) = self.stream else {
            return candidate;
        };
        let mut probe = [0u8; 64];
        let n = stream.read_at(fs, candidate, &mut probe);
        let mut adj = 0usize;
        while adj < n && (probe[adj] & 0xC0) == 0x80 {
            adj += 1;
        }
        // Snap forward to the start of the next word if it still stays strictly before current page
        let mut ws = adj;
        while ws < n && ws < adj + 32 && !probe[ws].is_ascii_whitespace() {
            ws += 1;
        }
        while ws < n && ws < adj + 40 && probe[ws].is_ascii_whitespace() {
            ws += 1;
        }
        let snapped = if ws < n && candidate + ws < self.page_offset {
            candidate + ws
        } else {
            candidate + adj
        };
        snapped.min(self.page_offset.saturating_sub(1))
    }

    /// Persist any unsaved reading progress and page history to flash.
    pub fn flush_progress(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) {
        if !self.progress_dirty {
            return;
        }
        let mut buf = [0u8; 64];
        if let Some(path_str) = self.get_meta_path(b"p", &mut buf)
            && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
        {
            let mut num_buf = [0u8; 20];
            let offset_bytes = format_usize_stack(self.page_offset, &mut num_buf);
            let _ = fs.open_file_with_options_and_then(
                |opts| opts.write(true).create(true).truncate(true),
                path,
                |file| {
                    file.write_all(offset_bytes)?;
                    Ok(())
                },
            );
        }
        let mut hbuf = [0u8; 64];
        if let Some(path_str) = self.get_meta_path(b"h", &mut hbuf)
            && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
        {
            let encoded = encode_page_history(&self.page_history);
            let _ = fs.open_file_with_options_and_then(
                |opts| opts.write(true).create(true).truncate(true),
                path,
                |file| {
                    file.write_all(&encoded)?;
                    Ok(())
                },
            );
        }
        self.progress_dirty = false;
        self.unsaved_turns = 0;
    }

    fn save_bookmarks(&self, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        let mut buf = [0u8; 64];
        if let Some(path_str) = self.get_meta_path(b"bm", &mut buf)
            && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
        {
            let encoded = encode_bookmarks(&self.bookmarks);
            let _ = fs.open_file_with_options_and_then(
                |opts| opts.write(true).create(true).truncate(true),
                path,
                |file| {
                    file.write_all(&encoded)?;
                    Ok(())
                },
            );
        }
    }
}

fn format_usize_stack(mut val: usize, buf: &mut [u8; 20]) -> &[u8] {
    if val == 0 {
        buf[19] = b'0';
        return &buf[19..];
    }
    let mut idx = buf.len();
    while val > 0 {
        idx -= 1;
        buf[idx] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    &buf[idx..]
}

fn read_all_into(
    file: &littlefs2::fs::File<'_, '_, crate::storage::PalaStorage>,
    buf: &mut [u8],
) -> usize {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
    total
}

impl Screen for ReaderScreen {
    fn title(&self) -> &str {
        &self.filename
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &crate::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode {
            BinaryColor::On
        } else {
            BinaryColor::Off
        };
        let fg_color = if settings.dark_mode {
            BinaryColor::Off
        } else {
            BinaryColor::On
        };
        display.clear_buffer(bg_color);

        if !self.progress_loaded {
            self.progress_loaded = true;
            crate::settings::save_last_book(fs, &self.filename);
            let mut buf = [0u8; 64];
            if let Some(path_str) = self.get_meta_path(b"p", &mut buf)
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
            {
                let _ = fs.open_file_and_then(path, |file| {
                    let mut offset_buf = [0u8; 16];
                    let len = read_all_into(file, &mut offset_buf);
                    if let Ok(s) = core::str::from_utf8(&offset_buf[..len])
                        && let Ok(offset) = s.trim().parse::<usize>()
                    {
                        self.page_offset = offset;
                    }
                    Ok(())
                });
            }
            let mut hbuf = [0u8; 64];
            if let Some(path_str) = self.get_meta_path(b"h", &mut hbuf)
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
            {
                let _ = fs.open_file_and_then(path, |file| {
                    let mut raw = [0u8; 256];
                    let len = read_all_into(file, &mut raw);
                    self.page_history = decode_page_history(&raw[..len]);
                    Ok(())
                });
            }
            let mut bm_buf = [0u8; 64];
            if let Some(path_str) = self.get_meta_path(b"bm", &mut bm_buf)
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
            {
                let _ = fs.open_file_and_then(path, |file| {
                    let cap = file.len().unwrap_or(0).clamp(1, 4096);
                    let mut raw = alloc::vec![0u8; cap];
                    let len = read_all_into(file, &mut raw);
                    self.bookmarks = decode_bookmarks(&raw[..len]);
                    Ok(())
                });
            }
        }

        if self.overlay == ReaderOverlay::Bookmarks {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
            if self.bookmarks.is_empty() {
                let _ = Text::new("No bookmarks yet.", Point::new(10, 40), style).draw(display);
                let hint_style = U8g2TextStyle::new(fonts::u8g2_font_helvR08_te, fg_color);
                let _ = Text::new("Press to go back", Point::new(10, 62), hint_style).draw(display);
            } else {
                if self.bookmark_cursor >= self.bookmarks.len() {
                    self.bookmark_cursor = self.bookmarks.len() - 1;
                }
                let offset = self.bookmark_cursor.saturating_sub(4);
                for (i, bm) in self.bookmarks.iter().enumerate().skip(offset).take(5) {
                    let y = 36 + ((i - offset) as i32 * 18);
                    let label = crate::ui::fonts::truncate_menu_label(&bm.label, 230);
                    if i == self.bookmark_cursor {
                        let _ =
                            Text::new(">", Point::new(4, y), selected_style.clone()).draw(display);
                        let _ = Text::new(&label, Point::new(14, y), selected_style.clone())
                            .draw(display);
                    } else {
                        let _ = Text::new(&label, Point::new(14, y), style.clone()).draw(display);
                    }
                }
            }
            return Ok(());
        }

        if self.overlay == ReaderOverlay::Menu {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
            let bm_action = if self.is_bookmarked() {
                "Remove Bookmark"
            } else {
                "Bookmark Page"
            };
            let bm_list = format!("Bookmarks ({})", self.bookmarks.len());
            let items: [&str; 4] = ["Resume", bm_action, &bm_list, "Back to Books"];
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

        if self.stream.is_none() {
            self.stream = BookStream::open(&self.filename, fs);
        }

        let Some(ref mut stream) = self.stream else {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let _ = Text::new("Unable to open book.", Point::new(10, 40), style).draw(display);
            self.current_page_bytes = 0;
            return Ok(());
        };

        self.file_size = stream.logical_size();

        if self.file_size == 0 {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let _ = Text::new("Empty book.", Point::new(10, 40), style).draw(display);
            self.current_page_bytes = 0;
            return Ok(());
        }

        if self.page_offset >= self.file_size {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let _ = Text::new("End of book.", Point::new(10, 40), style).draw(display);
            self.current_page_bytes = 0;
            return Ok(());
        }

        if self.text_buf.len() != 1024 {
            self.text_buf.resize(1024, 0);
        }
        let read_len = stream.read_at(fs, self.page_offset, &mut self.text_buf);

        let mut skip = 0;
        while skip < read_len && skip < 3 && (self.text_buf[skip] & 0xC0) == 0x80 {
            skip += 1;
        }
        let slice = &self.text_buf[skip..read_len];
        let valid_str = match core::str::from_utf8(slice) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&slice[..e.valid_up_to()]).unwrap_or(""),
        };

        let font = ReaderFont::new(settings.font_family, settings.font_size);
        let at_eof = self.page_offset + read_len >= self.file_size;
        let mut bytes_consumed =
            skip + render_page(display, &font, fg_color, valid_str, settings, at_eof);

        if bytes_consumed == skip && !valid_str.is_empty() {
            bytes_consumed = skip + valid_str.len();
        }

        self.current_page_bytes = bytes_consumed;

        // Draw reading progress indicator according to status_bar_mode
        if self.file_size > 0 {
            let progress_pos = if self.page_offset == 0 {
                0
            } else if self.page_offset + self.current_page_bytes >= self.file_size {
                self.file_size
            } else {
                self.page_offset
            };
            match settings.status_bar_mode {
                0 => {
                    let progress_width =
                        ((progress_pos as u64 * 250) / (self.file_size as u64)) as u32;
                    let progress_width = core::cmp::min(progress_width, 250);
                    let _ = Rectangle::new(Point::new(0, 118), Size::new(progress_width, 4))
                        .into_styled(PrimitiveStyle::with_fill(fg_color))
                        .draw(display);
                }
                1 => {
                    let margin_x = match settings.margins {
                        0 => 2,
                        1 => 8,
                        _ => 16,
                    };
                    let track_w = (250 - margin_x * 2) as u32;
                    let filled = ((progress_pos as u64 * u64::from(track_w))
                        / (self.file_size as u64)) as u32;
                    let filled = core::cmp::min(filled, track_w);
                    if filled > 0 {
                        let _ = Rectangle::new(Point::new(margin_x, 121), Size::new(filled, 1))
                            .into_styled(PrimitiveStyle::with_fill(fg_color))
                            .draw(display);
                    }
                }
                _ => {}
            }
        }

        // Draw bookmark ribbon indicator if current page is bookmarked
        if self.is_bookmarked() {
            let ribbon_y = if settings.status_bar_mode == 0 { 18 } else { 2 };
            let _ = Rectangle::new(Point::new(240, ribbon_y), Size::new(6, 10))
                .into_styled(PrimitiveStyle::with_fill(fg_color))
                .draw(display);
        }

        self.prefetch_pending = true;
        Ok(())
    }

    fn on_button(
        &mut self,
        event: crate::input::ButtonEvent,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        stats: &mut crate::statistics::Statistics,
    ) -> ButtonAction {
        if self.overlay == ReaderOverlay::Bookmarks {
            match event {
                ButtonEvent::ShortPress | ButtonEvent::DoublePress | ButtonEvent::TriplePress
                    if self.bookmarks.is_empty() =>
                {
                    self.overlay = ReaderOverlay::Menu;
                    return ButtonAction::Redraw;
                }
                ButtonEvent::ShortPress if self.bookmarks.len() > 1 => {
                    self.bookmark_cursor = (self.bookmark_cursor + 1) % self.bookmarks.len();
                    return ButtonAction::Redraw;
                }
                ButtonEvent::DoublePress => {
                    if let Some(bm_offset) = self
                        .bookmarks
                        .get(self.bookmark_cursor)
                        .map(|bm| bm.offset)
                    {
                        self.push_history(self.page_offset);
                        self.page_offset = if self.file_size > 0 {
                            bm_offset.min(self.file_size - 1)
                        } else {
                            0
                        };
                        self.overlay = ReaderOverlay::None;
                        self.progress_dirty = true;
                        self.flush_progress(fs);
                        return ButtonAction::FullRedraw;
                    }
                }
                ButtonEvent::TriplePress => {
                    self.overlay = ReaderOverlay::Menu;
                    return ButtonAction::Redraw;
                }
                _ => {}
            }
            return ButtonAction::None;
        }

        if self.overlay == ReaderOverlay::Menu {
            match event {
                ButtonEvent::ShortPress => {
                    self.menu_cursor = (self.menu_cursor + 1) % 4;
                    return ButtonAction::Redraw;
                }
                ButtonEvent::DoublePress => match self.menu_cursor {
                    0 => {
                        self.overlay = ReaderOverlay::None;
                        return ButtonAction::FullRedraw;
                    }
                    1 => {
                        if self.file_size > 0 && self.page_offset < self.file_size {
                            let pct = pala_core::progress_percent(self.page_offset, self.file_size);
                            let label = format!("{}% (byte {})", pct, self.page_offset);
                            toggle_bookmark(&mut self.bookmarks, self.page_offset, label);
                            self.save_bookmarks(fs);
                        }
                        self.overlay = ReaderOverlay::None;
                        return ButtonAction::FullRedraw;
                    }
                    2 => {
                        self.bookmark_cursor = 0;
                        self.overlay = ReaderOverlay::Bookmarks;
                        return ButtonAction::Redraw;
                    }
                    _ => {
                        self.flush_progress(fs);
                        if self.stats_dirty {
                            stats.save(fs);
                            self.stats_dirty = false;
                        }
                        return ButtonAction::Switch(ScreenType::BookList);
                    }
                },
                ButtonEvent::TriplePress => {
                    self.overlay = ReaderOverlay::None;
                    return ButtonAction::FullRedraw;
                }
                _ => {}
            }
            return ButtonAction::None;
        }

        let mut changed = false;
        match event {
            crate::input::ButtonEvent::ShortPress
                if self.current_page_bytes > 0
                    && self.page_offset + self.current_page_bytes < self.file_size =>
            {
                stats.pages_read += 1;
                if stats.pages_read.is_multiple_of(10) {
                    self.stats_dirty = true;
                }
                self.push_history(self.page_offset);
                self.page_offset += self.current_page_bytes;
                changed = true;
            }
            ButtonEvent::DoublePress => {
                if let Some(prev_offset) = self.page_history.pop() {
                    self.page_offset = prev_offset;
                    changed = true;
                } else if self.page_offset > 0 {
                    self.page_offset = self.step_back_without_history(fs);
                    changed = true;
                }
            }
            ButtonEvent::TriplePress => {
                self.flush_progress(fs);
                if self.stats_dirty {
                    stats.save(fs);
                    self.stats_dirty = false;
                }
                self.menu_cursor = 0;
                self.overlay = ReaderOverlay::Menu;
                return ButtonAction::FullRedraw;
            }
            _ => {}
        }

        if changed {
            self.progress_dirty = true;
            self.unsaved_turns = self.unsaved_turns.saturating_add(1);
            return ButtonAction::Redraw;
        }
        ButtonAction::None
    }
}

fn render_page(
    display: &mut HeltecDisplay,
    font: &ReaderFont,
    fg_color: BinaryColor,
    valid_str: &str,
    settings: &crate::settings::DeviceSettings,
    at_eof: bool,
) -> usize {
    let margin_x = match settings.margins {
        0 => 2,
        1 => 8,
        _ => 16,
    };
    let line_height = font.base_line_height() + i32::from(settings.line_spacing);
    let half_para_step = (line_height / 2).max(4);
    let (top_y, bottom_limit) = match settings.status_bar_mode {
        0 => (18, 115),
        1 => (3, 118),
        _ => (3, 120),
    };
    let max_width = 250 - (margin_x * 2);
    let space_width = font.measure_str(" ", false).max(3);
    let bionic = settings.bionic_reading;

    let mut bytes_consumed = 0;
    let mut cursor_y = top_y + font.base_line_height() - 1;
    let mut cursor_x = margin_x;

    let mut word_buf = [0u8; 128];
    let mut word_len_bytes = 0;
    let mut orig_word_bytes = 0;
    let mut word_width_approx = 0;
    let mut current_line_width = 0;
    let mut line_has_content = false;
    let mut page_has_content = false;

    for (byte_idx, c) in valid_str.char_indices() {
        if cursor_y > bottom_limit {
            break;
        }
        // Skip leading blank newlines/CR at the very top of a page (e.g. after a paragraph break straddling pages)
        if !page_has_content && word_len_bytes == 0 && matches!(c, '\n' | '\r') {
            bytes_consumed = byte_idx + c.len_utf8();
            continue;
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
            if is_hyphen && word_len_bytes < word_buf.len() {
                word_buf[word_len_bytes] = b'-';
                word_len_bytes += 1;
            }

            if word_len_bytes > 0 {
                let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                let word_width = font.measure_word(draw_str, bionic);

                if current_line_width + word_width > max_width && line_has_content {
                    cursor_x = margin_x;
                    cursor_y += line_height;
                    current_line_width = 0;
                    line_has_content = false;
                    if cursor_y > bottom_limit {
                        break;
                    }
                }

                let drawn_w = font.draw_word(
                    draw_str,
                    Point::new(cursor_x, cursor_y),
                    fg_color,
                    bionic,
                    display,
                );
                let advance = drawn_w.max(word_width);
                cursor_x += advance;
                current_line_width += advance;
                line_has_content = true;
                page_has_content = true;
            }

            bytes_consumed = byte_idx + c.len_utf8();
            word_len_bytes = 0;
            orig_word_bytes = 0;
            word_width_approx = 0;

            if mapped_c == '\n' {
                let step = if !line_has_content && settings.half_para_gaps {
                    half_para_step
                } else {
                    line_height
                };
                cursor_x = margin_x;
                cursor_y += step;
                current_line_width = 0;
                line_has_content = false;
            } else if is_whitespace && line_has_content {
                cursor_x += space_width;
                current_line_width += space_width;
            }
        } else {
            let mut encode_buf = [0u8; 4];
            let encoded = mapped_c.encode_utf8(&mut encode_buf);
            let char_width = font.measure_str(encoded, bionic);

            if (word_width_approx + char_width + 4 > max_width
                || word_len_bytes + encoded.len() > word_buf.len())
                && word_len_bytes > 0
            {
                let current_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                let current_str_width = font.measure_word(current_str, bionic);
                let exact_char_width = if bionic {
                    font.measure_str(encoded, false)
                } else {
                    char_width
                };
                if current_str_width + exact_char_width > max_width
                    || word_len_bytes + encoded.len() > word_buf.len()
                {
                    if line_has_content && current_line_width + current_str_width > max_width {
                        cursor_x = margin_x;
                        cursor_y += line_height;
                        current_line_width = 0;
                        line_has_content = false;
                        if cursor_y > bottom_limit {
                            break;
                        }
                    }
                    let _ = font.draw_word(
                        current_str,
                        Point::new(cursor_x, cursor_y),
                        fg_color,
                        bionic,
                        display,
                    );
                    page_has_content = true;
                    bytes_consumed = byte_idx;
                    cursor_x = margin_x;
                    cursor_y += line_height;
                    current_line_width = 0;
                    line_has_content = false;
                    word_len_bytes = 0;
                    orig_word_bytes = 0;
                    word_width_approx = 0;
                    if cursor_y > bottom_limit {
                        break;
                    }
                } else {
                    word_width_approx = current_str_width;
                }
            }

            if word_len_bytes + encoded.len() <= word_buf.len() {
                word_buf[word_len_bytes..word_len_bytes + encoded.len()]
                    .copy_from_slice(encoded.as_bytes());
                word_len_bytes += encoded.len();
                word_width_approx += char_width;
            }
            orig_word_bytes += c.len_utf8();
        }
    }

    if word_len_bytes > 0 && cursor_y <= bottom_limit && (at_eof || bytes_consumed == 0) {
        let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
        let word_width = font.measure_word(draw_str, bionic);
        let mut fits = true;
        if current_line_width + word_width > max_width && line_has_content {
            cursor_y += line_height;
            if cursor_y > bottom_limit {
                fits = false;
            } else {
                cursor_x = margin_x;
            }
        }
        if fits {
            let _ = font.draw_word(
                draw_str,
                Point::new(cursor_x, cursor_y),
                fg_color,
                bionic,
                display,
            );
            bytes_consumed += orig_word_bytes;
        }
    }

    // Consume trailing whitespace at EOF so books ending in blank lines don't show a blank final page
    if at_eof
        && bytes_consumed < valid_str.len()
        && valid_str[bytes_consumed..].trim().is_empty()
    {
        bytes_consumed = valid_str.len();
    }

    bytes_consumed
}
