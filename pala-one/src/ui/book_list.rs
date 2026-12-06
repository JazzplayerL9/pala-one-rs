use crate::book_stream::logical_book_size;
use crate::ui::{ButtonAction, Screen, ScreenType};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*, text::Text};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{U8g2TextStyle, fonts};

struct BookEntry {
    filename: String,
    label: String,
}

pub struct BookListScreen {
    books: Vec<BookEntry>,
    cursor: usize,
    loaded: bool,
}

impl Default for BookListScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl BookListScreen {
    #[must_use]
    pub fn new() -> Self {
        Self {
            books: Vec::new(),
            cursor: 0,
            loaded: false,
        }
    }

    fn ensure_loaded(&mut self, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        if self.loaded {
            return;
        }
        let mut names = Vec::new();
        let _ = fs.read_dir_and_then(littlefs2::path!("/"), |dir| {
            for entry in dir.flatten() {
                if entry.file_type().is_file() {
                    let name_str: &str = entry.file_name().as_ref();
                    if !name_str.starts_with('.') && pala_core::pbt::is_book_filename(name_str) {
                        names.push(String::from(name_str));
                    }
                }
            }
            Ok(())
        });
        pala_core::insertion_sort_by(&mut names, |a, b| {
            a.bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
        });

        let last_book = crate::settings::load_last_book(fs);
        self.books = names
            .into_iter()
            .map(|filename| {
                let pct = read_progress_pct(fs, &filename);
                let is_recent = last_book.as_deref() == Some(filename.as_str());
                let label = format_book_label(&filename, pct, is_recent);
                BookEntry { filename, label }
            })
            .collect();
        self.loaded = true;
    }
}

fn read_progress_pct(
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> usize {
    let mut buf = [0u8; 64];
    let Some(path_str) = pala_core::http_util::format_meta_path_nul(filename, b"p", &mut buf) else {
        return 0;
    };
    let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str) else {
        return 0;
    };
    let mut offset = 0usize;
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
            && let Ok(v) = s.trim().parse::<usize>()
        {
            offset = v;
        }
        Ok(())
    });
    if offset == 0 {
        return 0;
    }
    let Some(logical_size) = logical_book_size(filename, fs) else {
        return 0;
    };
    pala_core::progress_percent(offset, logical_size) as usize
}

fn format_book_label(filename: &str, pct: usize, is_recent: bool) -> String {
    let stem = filename
        .strip_suffix(".txt")
        .or_else(|| filename.strip_suffix(".pbt"))
        .or_else(|| filename.strip_suffix(".TXT"))
        .or_else(|| filename.strip_suffix(".PBT"))
        .unwrap_or(filename);
    // Text starts at x=14 on a 250px wide screen -> 230px budget with right margin
    let prefix = if is_recent { "* " } else { "" };
    let max_px = 230 - crate::ui::fonts::measure_menu_bold_px(prefix);
    if pct > 0 {
        let suffix = format!(" ({pct}%)");
        let suffix_px = crate::ui::fonts::measure_menu_bold_px(&suffix);
        let short = crate::ui::fonts::truncate_menu_label(stem, (max_px - suffix_px).max(20));
        format!("{prefix}{short}{suffix}")
    } else {
        let short = crate::ui::fonts::truncate_menu_label(stem, max_px.max(20));
        format!("{prefix}{short}")
    }
}

impl Screen for BookListScreen {
    fn title(&self) -> &'static str {
        "Books"
    }

    fn init(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _settings: &crate::settings::DeviceSettings,
    ) {
        self.ensure_loaded(fs);
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &crate::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        self.ensure_loaded(fs);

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

        let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
        let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);

        let y_start = 35;
        let line_height = 20;

        if self.books.is_empty() {
            Text::new("No books found. Upload via Web UI.", Point::new(10, y_start), style)
                .draw(display)?;
            return Ok(());
        }

        if self.cursor >= self.books.len() {
            self.cursor = self.books.len() - 1;
        }

        let offset = self.cursor.saturating_sub(4);

        for (i, item) in self.books.iter().enumerate().skip(offset).take(5) {
            let y = y_start + ((i - offset) as i32 * line_height);
            if i == self.cursor {
                Text::new(">", Point::new(4, y), selected_style.clone()).draw(display)?;
                Text::new(&item.label, Point::new(14, y), selected_style.clone()).draw(display)?;
            } else {
                Text::new(&item.label, Point::new(14, y), style.clone()).draw(display)?;
            }
        }

        Ok(())
    }

    fn on_button(
        &mut self,
        event: crate::input::ButtonEvent,
        _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _stats: &mut crate::statistics::Statistics,
    ) -> ButtonAction {
        match event {
            crate::input::ButtonEvent::ShortPress if self.books.len() > 1 => {
                self.cursor = (self.cursor + 1) % self.books.len();
                ButtonAction::Redraw
            }
            crate::input::ButtonEvent::DoublePress => {
                if let Some(book) = self.books.get(self.cursor) {
                    ButtonAction::Switch(ScreenType::Reader(book.filename.clone()))
                } else {
                    ButtonAction::None
                }
            }
            crate::input::ButtonEvent::TriplePress => ButtonAction::Switch(ScreenType::Library),
            _ => ButtonAction::None,
        }
    }
}
