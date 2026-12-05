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
}

fn read_progress_pct(
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> usize {
    let Some(logical_size) = logical_book_size(filename, fs) else {
        return 0;
    };
    if logical_size == 0 {
        return 0;
    }

    let mut buf = [0u8; 64];
    buf[0] = b'/';
    buf[1] = b'.';
    let name_bytes = filename.as_bytes();
    let max_name = 64 - 4;
    let mut copy_len = core::cmp::min(name_bytes.len(), max_name);
    while copy_len > 0 && !filename.is_char_boundary(copy_len) {
        copy_len -= 1;
    }
    buf[2..2 + copy_len].copy_from_slice(&name_bytes[..copy_len]);
    buf[2 + copy_len] = b'.';
    buf[3 + copy_len] = b'p';
    buf[4 + copy_len] = 0;

    let mut offset = 0usize;
    if let Ok(path_str) = core::str::from_utf8(&buf[..=(4 + copy_len)])
        && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
    {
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
    }
    pala_core::progress_percent(offset, logical_size) as usize
}

fn format_book_label(filename: &str, pct: usize) -> String {
    let stem = filename
        .strip_suffix(".txt")
        .or_else(|| filename.strip_suffix(".pbt"))
        .or_else(|| filename.strip_suffix(".TXT"))
        .or_else(|| filename.strip_suffix(".PBT"))
        .unwrap_or(filename);
    // Text starts at x=14 on a 250px wide screen -> 230px budget with right margin
    let max_px = 230;
    if pct > 0 {
        let suffix = format!(" ({pct}%)");
        let suffix_px = crate::ui::fonts::measure_menu_bold_px(&suffix);
        let short = crate::ui::fonts::truncate_menu_label(stem, (max_px - suffix_px).max(20));
        format!("{short}{suffix}")
    } else {
        crate::ui::fonts::truncate_menu_label(stem, max_px)
    }
}

impl Screen for BookListScreen {
    fn title(&self) -> &'static str {
        "Books"
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &crate::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        if !self.loaded {
            let mut names = Vec::new();
            let _ = fs.read_dir_and_then(littlefs2::path!("/"), |dir| {
                for entry in dir.flatten() {
                    if entry.file_type().is_file() {
                        let name_str: &str = entry.file_name().as_ref();
                        if !name_str.starts_with('.') && pala_core::pbt::is_book_filename(name_str)
                        {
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

            self.books = names
                .into_iter()
                .map(|filename| {
                    let pct = read_progress_pct(fs, &filename);
                    let label = format_book_label(&filename, pct);
                    BookEntry { filename, label }
                })
                .collect();
            self.loaded = true;
        }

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
