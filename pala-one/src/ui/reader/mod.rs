mod layout;

pub use layout::{
    index_entire_book, read_cached_page_info, resolve_page_offset_for_page, scan_book_toc,
};

use layout::{
    format_usize_stack, layout_page, load_page_cache_for_file, measure_page_at,
    read_aligned_utf8_slice, read_all_into, save_page_cache_for_file, show_indexing_notice,
    show_status_notice, starts_at_paragraph,
};

use crate::book_stream::BookStream;
use crate::input::ButtonEvent;
use crate::settings::DeviceSettings;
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
use pala_core::page_cache::{PageCacheLayout, PageOffsetTable};
use pala_core::toc::{TocEntry, current_chapter_index, decode_toc};
use u8g2_fonts::{U8g2TextStyle, fonts};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReaderOverlay {
    None,
    Menu,
    Bookmarks,
    Chapters,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    Resume,
    ToggleBookmark,
    Bookmarks,
    Chapters,
    JumpForward,
    JumpBack,
    IndexBook,
    ScanChapters,
    BackToBooks,
}

#[allow(clippy::struct_excessive_bools)]
pub struct ReaderScreen {
    filename: String,
    stream: Option<BookStream>,
    text_buf: Vec<u8>,
    page_offset: usize,
    page_table: PageOffsetTable,
    current_page: usize,
    cached_layout: Option<PageCacheLayout>,
    cache_dirty: bool,
    bookmark_jump_pending: bool,
    pending_target_page: Option<usize>,
    progress_loaded: bool,
    progress_dirty: bool,
    unsaved_turns: u8,
    current_page_bytes: usize,
    file_size: usize,
    bookmarks: Vec<Bookmark>,
    chapters: Vec<TocEntry>,
    overlay: ReaderOverlay,
    menu_cursor: usize,
    bookmark_cursor: usize,
    chapter_cursor: usize,
    prefetch_pending: bool,
    stats_dirty: bool,
    pending_index_book: bool,
    toc_scanned: bool,
    pending_scan_toc: bool,
}

impl ReaderScreen {
    #[must_use]
    pub fn new(filename: String) -> Self {
        Self {
            filename,
            stream: None,
            text_buf: Vec::new(),
            page_offset: 0,
            page_table: PageOffsetTable::new(),
            current_page: 0,
            cached_layout: None,
            cache_dirty: false,
            bookmark_jump_pending: true,
            pending_target_page: None,
            progress_loaded: false,
            progress_dirty: false,
            unsaved_turns: 0,
            current_page_bytes: 0,
            file_size: 0,
            bookmarks: Vec::new(),
            chapters: Vec::new(),
            overlay: ReaderOverlay::None,
            menu_cursor: 0,
            bookmark_cursor: 0,
            chapter_cursor: 0,
            prefetch_pending: false,
            stats_dirty: false,
            pending_index_book: false,
            toc_scanned: false,
            pending_scan_toc: false,
        }
    }

    #[must_use]
    pub const fn has_dirty_progress(&self) -> bool {
        self.progress_dirty
    }

    #[must_use]
    pub fn has_dirty_cache(&self) -> bool {
        self.cache_dirty && self.page_table.len() > 1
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

    /// Returns `true` when any reader overlay (menu, bookmarks, or chapters) is open.
    #[must_use]
    pub const fn is_overlay_open(&self) -> bool {
        !matches!(self.overlay, ReaderOverlay::None)
    }

    fn get_meta_path<'b>(&self, ext: &[u8], buf: &'b mut [u8; 64]) -> Option<&'b str> {
        pala_core::http_util::format_meta_path_nul(&self.filename, ext, buf)
    }

    fn is_bookmarked(&self) -> bool {
        self.bookmarks.iter().any(|b| b.offset == self.page_offset)
    }

    fn menu_items(&self) -> ([MenuAction; 8], usize) {
        let mut items = [MenuAction::Resume; 8];
        let mut count = 0usize;
        items[count] = MenuAction::Resume;
        count += 1;
        items[count] = MenuAction::ToggleBookmark;
        count += 1;
        items[count] = MenuAction::Bookmarks;
        count += 1;
        if !self.chapters.is_empty() {
            items[count] = MenuAction::Chapters;
            count += 1;
        } else if !self.toc_scanned && self.page_table.eof_reached() {
            items[count] = MenuAction::ScanChapters;
            count += 1;
        }
        items[count] = MenuAction::JumpForward;
        count += 1;
        items[count] = MenuAction::JumpBack;
        count += 1;
        if !self.page_table.eof_reached() {
            items[count] = MenuAction::IndexBook;
            count += 1;
        }
        items[count] = MenuAction::BackToBooks;
        count += 1;
        (items, count)
    }

    fn format_menu_label(&self, action: MenuAction) -> String {
        match action {
            MenuAction::Resume => String::from("Resume"),
            MenuAction::ToggleBookmark => {
                if self.is_bookmarked() {
                    String::from("Remove Bookmark")
                } else {
                    String::from("Bookmark Page")
                }
            }
            MenuAction::Bookmarks => format!("Bookmarks ({})", self.bookmarks.len()),
            MenuAction::Chapters => format!("Chapters ({})", self.chapters.len()),
            MenuAction::ScanChapters => String::from("Scan Chapters"),
            MenuAction::JumpForward => String::from("Jump +10%"),
            MenuAction::JumpBack => String::from("Jump -10%"),
            MenuAction::IndexBook => String::from("Index Book"),
            MenuAction::BackToBooks => String::from("Back to Books"),
        }
    }

    /// Persist only the byte-offset checkpoint (`/.<book>.p`) for fast periodic saves.
    pub fn flush_offset_only(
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
        self.progress_dirty = false;
        self.unsaved_turns = 0;
    }

    fn load_page_cache(
        &self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        file_size: usize,
        layout: PageCacheLayout,
    ) -> Option<PageOffsetTable> {
        load_page_cache_for_file(&self.filename, fs, file_size, layout)
    }

    fn save_page_cache(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) {
        if !self.cache_dirty {
            return;
        }
        let Some(layout) = self.cached_layout else {
            return;
        };
        if save_page_cache_for_file(&self.filename, fs, self.file_size, layout, &self.page_table) {
            self.cache_dirty = false;
        }
    }

    /// Persist unsaved reading progress and any updated page offset cache to flash.
    pub fn flush_progress(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    ) {
        self.flush_offset_only(fs);
        self.save_page_cache(fs);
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

    fn sync_pagination(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &DeviceSettings,
        font: &ReaderFont,
        fg_color: BinaryColor,
        bg_color: BinaryColor,
    ) {
        let layout = PageCacheLayout::from_settings(settings);
        if self.cached_layout != Some(layout) {
            if let Some(disk_table) = self.load_page_cache(fs, self.file_size, layout) {
                self.page_table = disk_table;
                self.cache_dirty = false;
            } else {
                self.page_table.reset();
                self.cache_dirty = false;
            }
            self.cached_layout = Some(layout);
            self.bookmark_jump_pending = true;
        }

        if let Some(target_page) = self.pending_target_page.take() {
            let need_reset = target_page < self.page_table.first_page();
            if need_reset {
                if let Some(disk_table) = self.load_page_cache(fs, self.file_size, layout)
                    && target_page >= disk_table.first_page()
                {
                    self.page_table = disk_table;
                } else {
                    self.page_table.reset();
                }
            }
            let mut scanned = 0usize;
            let mut showed_progress = false;
            while !self.page_table.eof_reached() && self.page_table.end_page() <= target_page {
                if scanned == 200 && !showed_progress {
                    show_indexing_notice(display, fg_color, bg_color);
                    showed_progress = true;
                }
                let last_off = self.page_table.last_offset();
                let Some(ref mut stream) = self.stream else {
                    break;
                };
                let next_off = measure_page_at(
                    stream,
                    fs,
                    &mut self.text_buf,
                    last_off,
                    self.file_size,
                    font,
                    settings,
                );
                if !self.page_table.append(next_off, self.file_size) {
                    self.cache_dirty = true;
                    break;
                }
                self.cache_dirty = true;
                scanned += 1;
            }
            if showed_progress {
                display.clear_buffer(bg_color);
            }
            let resolved = target_page.min(self.page_table.end_page().saturating_sub(1));
            self.current_page = resolved;
            self.page_offset = self.page_table.offset_at(resolved).unwrap_or(0);
            self.bookmark_jump_pending = false;
            return;
        }

        let offset_matches = self.page_table.contains(self.current_page)
            && self.page_table.offset_at(self.current_page) == Some(self.page_offset);
        if !self.bookmark_jump_pending && offset_matches {
            return;
        }

        let target = self.page_offset.min(self.file_size.saturating_sub(1));
        let first_off = self
            .page_table
            .offset_at(self.page_table.first_page())
            .unwrap_or(0);
        if target < first_off {
            self.page_table.reset();
            self.cache_dirty = false;
        }

        let mut scanned = 0usize;
        let mut showed_progress = false;
        while !self.page_table.eof_reached() && self.page_table.last_offset() < target {
            if scanned == 200 && !showed_progress {
                show_indexing_notice(display, fg_color, bg_color);
                showed_progress = true;
            }
            let last_off = self.page_table.last_offset();
            let Some(ref mut stream) = self.stream else {
                break;
            };
            let next_off = measure_page_at(
                stream,
                fs,
                &mut self.text_buf,
                last_off,
                self.file_size,
                font,
                settings,
            );
            if !self.page_table.append(next_off, self.file_size) {
                self.cache_dirty = true;
                break;
            }
            self.cache_dirty = true;
            scanned += 1;
        }
        if showed_progress {
            display.clear_buffer(bg_color);
        }

        let resolved_page = self.page_table.page_for_offset(target).unwrap_or(0);
        self.current_page = resolved_page;
        self.page_offset = self.page_table.offset_at(resolved_page).unwrap_or(0);
        self.bookmark_jump_pending = false;
    }

    fn index_current_book(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &DeviceSettings,
        fg_color: BinaryColor,
        bg_color: BinaryColor,
    ) {
        if self.stream.is_none() {
            self.stream = BookStream::open(&self.filename, fs);
        }
        let Some(file_size) = self.stream.as_ref().map(BookStream::logical_size) else {
            return;
        };
        if file_size == 0 {
            return;
        }
        self.file_size = file_size;
        let layout = PageCacheLayout::from_settings(settings);
        if self.cached_layout != Some(layout) {
            self.page_table = self
                .load_page_cache(fs, file_size, layout)
                .unwrap_or_default();
            self.cached_layout = Some(layout);
        }
        let font = ReaderFont::new(settings.font_family, settings.font_size);
        show_indexing_notice(display, fg_color, bg_color);
        if let Some(ref mut stream) = self.stream {
            while !self.page_table.eof_reached() {
                if self.page_table.len() >= pala_core::page_cache::MAX_CACHED_PAGES
                    && self
                        .page_table
                        .offset_at(self.page_table.first_page() + 1)
                        .is_some_and(|next_first| self.page_offset < next_first)
                {
                    break;
                }
                let last_off = self.page_table.last_offset();
                let next_off = measure_page_at(
                    stream,
                    fs,
                    &mut self.text_buf,
                    last_off,
                    file_size,
                    &font,
                    settings,
                );
                if !self.page_table.append(next_off, file_size) {
                    self.cache_dirty = true;
                    break;
                }
                self.cache_dirty = true;
            }
        }
        self.save_page_cache(fs);
        if self.chapters.is_empty()
            && !self.toc_scanned
            && let Some(ref mut stream) = self.stream
        {
            self.chapters = layout::scan_book_toc_with_stream(&self.filename, stream, fs);
            self.toc_scanned = true;
        }
        display.clear_buffer(bg_color);
    }

    fn ensure_loaded(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &DeviceSettings,
    ) {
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
            let mut toc_buf = [0u8; 64];
            if let Some(path_str) = self.get_meta_path(b"toc", &mut toc_buf)
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
            {
                let _ = fs.open_file_and_then(path, |file| {
                    let cap = file.len().unwrap_or(0).clamp(1, 16_384);
                    let mut raw = alloc::vec![0u8; cap];
                    let len = read_all_into(file, &mut raw);
                    self.chapters = decode_toc(&raw[..len]);
                    Ok(())
                });
            }
            self.bookmark_jump_pending = true;
        }
        if self.stream.is_none() {
            self.stream = BookStream::open(&self.filename, fs);
            self.file_size = self.stream.as_ref().map_or(0, BookStream::logical_size);
        }
        if self.file_size > 0 {
            let layout = PageCacheLayout::from_settings(settings);
            if self.cached_layout != Some(layout) {
                self.page_table = self
                    .load_page_cache(fs, self.file_size, layout)
                    .unwrap_or_default();
                self.cached_layout = Some(layout);
                self.cache_dirty = false;
                if let Some(page) = self.page_table.page_for_offset(self.page_offset) {
                    self.current_page = page;
                    self.page_offset = self.page_table.offset_at(page).unwrap_or(0);
                    self.bookmark_jump_pending = false;
                }
            }
        }
    }
}

impl Screen for ReaderScreen {
    fn title(&self) -> &str {
        &self.filename
    }

    fn init(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &DeviceSettings,
    ) {
        self.ensure_loaded(fs, settings);
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &DeviceSettings,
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

        self.ensure_loaded(fs, settings);

        if self.overlay == ReaderOverlay::Bookmarks {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
            if self.bookmarks.is_empty() {
                let _ = Text::new("No bookmarks yet.", Point::new(10, 40), style).draw(display);
                let hint_style = U8g2TextStyle::new(fonts::u8g2_font_helvR08_te, fg_color);
                let _ =
                    Text::new("Press to go back", Point::new(10, 62), hint_style).draw(display);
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

        if self.overlay == ReaderOverlay::Chapters {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
            if self.chapters.is_empty() {
                let _ = Text::new("No chapters found.", Point::new(10, 40), style).draw(display);
            } else {
                if self.chapter_cursor >= self.chapters.len() {
                    self.chapter_cursor = self.chapters.len() - 1;
                }
                let offset = self.chapter_cursor.saturating_sub(4);
                for (i, ch) in self.chapters.iter().enumerate().skip(offset).take(5) {
                    let y = 34 + ((i - offset) as i32 * 17);
                    let label = crate::ui::fonts::truncate_menu_label(&ch.title, 228);
                    if i == self.chapter_cursor {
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
            let (items, count) = self.menu_items();
            if self.menu_cursor >= count {
                self.menu_cursor = count.saturating_sub(1);
            }
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
            let offset = self.menu_cursor.saturating_sub(4);
            for (row_idx, (i, &action)) in items[..count]
                .iter()
                .enumerate()
                .skip(offset)
                .take(5)
                .enumerate()
            {
                let label = self.format_menu_label(action);
                let y = 32 + (row_idx as i32 * 16);
                if i == self.menu_cursor {
                    let _ = Text::new(">", Point::new(4, y), selected_style.clone()).draw(display);
                    let _ =
                        Text::new(&label, Point::new(14, y), selected_style.clone()).draw(display);
                } else {
                    let _ = Text::new(&label, Point::new(14, y), style.clone()).draw(display);
                }
            }
            let pct = pala_core::progress_percent(self.page_offset, self.file_size);
            let footer = if self.page_table.eof_reached() {
                format!(
                    "Page {} / {} ({}%)",
                    self.current_page + 1,
                    self.page_table.end_page(),
                    pct
                )
            } else {
                format!("Page {} ({}%)", self.current_page + 1, pct)
            };
            let footer_style = U8g2TextStyle::new(fonts::u8g2_font_helvR08_te, fg_color);
            let _ = Text::new(&footer, Point::new(10, 117), footer_style).draw(display);
            return Ok(());
        }

        if self.stream.is_none() {
            self.stream = BookStream::open(&self.filename, fs);
        }

        let Some(logical_size) = self.stream.as_ref().map(BookStream::logical_size) else {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let _ = Text::new("Unable to open book.", Point::new(10, 40), style).draw(display);
            self.current_page_bytes = 0;
            return Ok(());
        };

        self.file_size = logical_size;

        if self.file_size == 0 {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let _ = Text::new("Empty book.", Point::new(10, 40), style).draw(display);
            self.current_page_bytes = 0;
            return Ok(());
        }

        let font = ReaderFont::new(settings.font_family, settings.font_size);
        if self.pending_scan_toc {
            self.pending_scan_toc = false;
            show_status_notice(display, fg_color, bg_color, "Scanning chapters...");
            if let Some(ref mut stream) = self.stream {
                self.chapters = layout::scan_book_toc_with_stream(&self.filename, stream, fs);
            }
            self.toc_scanned = true;
            display.clear_buffer(bg_color);
            if !self.chapters.is_empty() {
                self.chapter_cursor =
                    current_chapter_index(&self.chapters, self.page_offset).unwrap_or(0);
                self.overlay = ReaderOverlay::Chapters;
                let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
                let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
                let offset = self.chapter_cursor.saturating_sub(4);
                for (i, ch) in self.chapters.iter().enumerate().skip(offset).take(5) {
                    let y = 34 + ((i - offset) as i32 * 17);
                    let label = crate::ui::fonts::truncate_menu_label(&ch.title, 228);
                    if i == self.chapter_cursor {
                        let _ =
                            Text::new(">", Point::new(4, y), selected_style.clone()).draw(display);
                        let _ = Text::new(&label, Point::new(14, y), selected_style.clone())
                            .draw(display);
                    } else {
                        let _ = Text::new(&label, Point::new(14, y), style.clone()).draw(display);
                    }
                }
                return Ok(());
            }
        }
        if self.pending_index_book {
            self.pending_index_book = false;
            self.index_current_book(display, fs, settings, fg_color, bg_color);
        }
        self.sync_pagination(display, fs, settings, &font, fg_color, bg_color);

        if self.page_offset >= self.file_size {
            let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
            let _ = Text::new("End of book.", Point::new(10, 40), style).draw(display);
            self.current_page_bytes = 0;
            return Ok(());
        }

        let Some(ref mut stream) = self.stream else {
            return Ok(());
        };
        let at_para_start = settings.para_indent && starts_at_paragraph(stream, fs, self.page_offset);
        let (skip, valid_str, read_len) =
            read_aligned_utf8_slice(stream, fs, &mut self.text_buf, self.page_offset);
        let at_eof = self.page_offset + read_len >= self.file_size;
        let mut bytes_consumed = skip
            + layout_page(
                Some(display),
                &font,
                fg_color,
                valid_str,
                settings,
                at_para_start,
                at_eof,
            );

        if bytes_consumed == skip && !valid_str.is_empty() {
            bytes_consumed = skip + valid_str.len();
        }

        self.current_page_bytes = bytes_consumed;

        let next_off = self.page_offset.saturating_add(bytes_consumed);
        if self.current_page + 1 == self.page_table.end_page() {
            let was_eof = self.page_table.eof_reached();
            let appended = self.page_table.append(next_off, self.file_size);
            if appended || (!was_eof && self.page_table.eof_reached()) {
                self.cache_dirty = true;
            }
        }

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
                    let page_label = if self.page_table.eof_reached() {
                        format!("{}/{}", self.current_page + 1, self.page_table.end_page())
                    } else {
                        format!("{}", self.current_page + 1)
                    };
                    let page_style = U8g2TextStyle::new(fonts::u8g2_font_helvR08_te, fg_color);
                    let page_w = {
                        use embedded_graphics::text::renderer::TextRenderer as _;
                        page_style
                            .measure_string(
                                &page_label,
                                Point::zero(),
                                embedded_graphics::text::Baseline::Top,
                            )
                            .next_position
                            .x
                    };
                    let page_x = (248 - page_w).max(165);
                    let _ = Text::new(&page_label, Point::new(page_x, 121), page_style).draw(display);

                    let track_w = u32::try_from((page_x - 8).max(40)).unwrap_or(40);
                    let progress_width =
                        ((progress_pos as u64 * u64::from(track_w)) / (self.file_size as u64)) as u32;
                    let progress_width = core::cmp::min(progress_width, track_w);
                    let _ = Rectangle::new(Point::new(2, 117), Size::new(progress_width, 4))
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
                        let _ = Rectangle::new(Point::new(margin_x, 120), Size::new(filled, 2))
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
                        self.page_offset = if self.file_size > 0 {
                            bm_offset.min(self.file_size - 1)
                        } else {
                            0
                        };
                        self.bookmark_jump_pending = true;
                        self.pending_target_page = None;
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

        if self.overlay == ReaderOverlay::Chapters {
            match event {
                ButtonEvent::ShortPress | ButtonEvent::DoublePress | ButtonEvent::TriplePress
                    if self.chapters.is_empty() =>
                {
                    self.overlay = ReaderOverlay::Menu;
                    return ButtonAction::Redraw;
                }
                ButtonEvent::ShortPress if self.chapters.len() > 1 => {
                    self.chapter_cursor = (self.chapter_cursor + 1) % self.chapters.len();
                    return ButtonAction::Redraw;
                }
                ButtonEvent::DoublePress => {
                    if let Some(ch_offset) =
                        self.chapters.get(self.chapter_cursor).map(|ch| ch.offset)
                    {
                        self.page_offset = if self.file_size > 0 {
                            ch_offset.min(self.file_size - 1)
                        } else {
                            0
                        };
                        self.bookmark_jump_pending = true;
                        self.pending_target_page = None;
                        self.overlay = ReaderOverlay::None;
                        self.progress_dirty = true;
                        self.flush_offset_only(fs);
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
            let (entries, count) = self.menu_items();
            match event {
                ButtonEvent::ShortPress => {
                    self.menu_cursor = (self.menu_cursor + 1) % count;
                    return ButtonAction::Redraw;
                }
                ButtonEvent::DoublePress => {
                    let Some(&action) = entries[..count].get(self.menu_cursor) else {
                        return ButtonAction::None;
                    };
                    match action {
                        MenuAction::Resume => {
                            self.overlay = ReaderOverlay::None;
                            return ButtonAction::FullRedraw;
                        }
                        MenuAction::ToggleBookmark => {
                            if self.file_size > 0 && self.page_offset < self.file_size {
                                let pct =
                                    pala_core::progress_percent(self.page_offset, self.file_size);
                                let label = format!("p.{} ({}%)", self.current_page + 1, pct);
                                toggle_bookmark(&mut self.bookmarks, self.page_offset, label);
                                self.save_bookmarks(fs);
                            }
                            self.overlay = ReaderOverlay::None;
                            return ButtonAction::FullRedraw;
                        }
                        MenuAction::Bookmarks => {
                            self.bookmark_cursor = 0;
                            self.overlay = ReaderOverlay::Bookmarks;
                            return ButtonAction::Redraw;
                        }
                        MenuAction::Chapters => {
                            self.chapter_cursor =
                                current_chapter_index(&self.chapters, self.page_offset).unwrap_or(0);
                            self.overlay = ReaderOverlay::Chapters;
                            return ButtonAction::Redraw;
                        }
                        MenuAction::JumpForward | MenuAction::JumpBack => {
                            if self.file_size > 0 {
                                let step = (self.file_size / 10).max(1);
                                self.page_offset = if matches!(action, MenuAction::JumpForward) {
                                    self.page_offset
                                        .saturating_add(step)
                                        .min(self.file_size - 1)
                                } else {
                                    self.page_offset.saturating_sub(step)
                                };
                                self.bookmark_jump_pending = true;
                                self.pending_target_page = None;
                                self.progress_dirty = true;
                                self.flush_offset_only(fs);
                            }
                            self.overlay = ReaderOverlay::None;
                            return ButtonAction::FullRedraw;
                        }
                        MenuAction::IndexBook => {
                            self.pending_index_book = true;
                            self.overlay = ReaderOverlay::None;
                            return ButtonAction::FullRedraw;
                        }
                        MenuAction::ScanChapters => {
                            self.pending_scan_toc = true;
                            self.overlay = ReaderOverlay::None;
                            return ButtonAction::FullRedraw;
                        }
                        MenuAction::BackToBooks => {
                            self.flush_progress(fs);
                            if self.stats_dirty {
                                stats.save(fs);
                                self.stats_dirty = false;
                            }
                            return ButtonAction::Switch(ScreenType::BookList);
                        }
                    }
                }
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
            crate::input::ButtonEvent::ShortPress => {
                let next_from_table = self.page_table.offset_at(self.current_page + 1);
                if let Some(next_off) = next_from_table {
                    stats.pages_read += 1;
                    if stats.pages_read.is_multiple_of(10) {
                        self.stats_dirty = true;
                    }
                    self.current_page += 1;
                    self.page_offset = next_off;
                    changed = true;
                } else if self.current_page_bytes > 0
                    && self.page_offset + self.current_page_bytes < self.file_size
                {
                    let next_off = self.page_offset + self.current_page_bytes;
                    if self.page_table.append(next_off, self.file_size) {
                        self.cache_dirty = true;
                    }
                    stats.pages_read += 1;
                    if stats.pages_read.is_multiple_of(10) {
                        self.stats_dirty = true;
                    }
                    self.current_page += 1;
                    self.page_offset = next_off;
                    changed = true;
                }
            }
            ButtonEvent::DoublePress if self.current_page > 0 => {
                self.current_page -= 1;
                if let Some(prev_off) = self.page_table.offset_at(self.current_page) {
                    self.page_offset = prev_off;
                } else {
                    self.pending_target_page = Some(self.current_page);
                }
                changed = true;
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
