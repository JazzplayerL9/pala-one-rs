use crate::ui::{Screen, ScreenType};
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{fonts, U8g2TextStyle};
use alloc::vec::Vec;
use alloc::string::String;

pub struct BookListScreen {
    books: Vec<String>,
    cursor: usize,
    loaded: bool,
}

impl BookListScreen {
    pub fn new() -> Self {
        Self {
            books: Vec::new(),
            cursor: 0,
            loaded: false,
        }
    }
}

impl Screen for BookListScreen {
    fn title(&self) -> &str {
        "Books"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        if !self.loaded {
            let mut dir_books = Vec::new();
            // Need a valid C-string path
            let _ = fs.read_dir_and_then(
                littlefs2::path::Path::from_str_with_nul("/\0").unwrap(),
                |dir| {
                    for entry in dir {
                        if let Ok(entry) = entry {
                            if entry.file_type().is_file() {
                                let name_str: &str = entry.file_name().as_ref();
                                if !name_str.starts_with(".") && name_str != "sleep.bin" && name_str != "stats.bin" {
                                    dir_books.push(String::from(name_str));
                                }
                            }
                        }
                    }
                    Ok(())
                }
            );
            self.books = dir_books;
            self.loaded = true;
        }

        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        display.clear_buffer(bg_color);

        let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
        let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);

        let y_start = 35;
        let line_height = 20;

        if self.books.is_empty() {
            Text::new("No books found. Upload via Web UI.", Point::new(10, y_start), style).draw(display)?;
            return Ok(());
        }

        if self.cursor >= self.books.len() {
            self.cursor = self.books.len() - 1;
        }

        let offset = self.cursor.saturating_sub(5);

        for (i, item) in self.books.iter().enumerate().skip(offset).take(5) {
            let y = y_start + ((i - offset) as i32 * line_height);
            let is_selected = i == self.cursor;

            if is_selected {
                Text::new(">", Point::new(4, y), selected_style.clone()).draw(display)?;
                Text::new(item, Point::new(14, y), selected_style.clone()).draw(display)?;
            } else {
                Text::new(item, Point::new(14, y), style.clone()).draw(display)?;
            }
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> Option<ScreenType> {
        match event {
            crate::input::ButtonEvent::ShortPress if !self.books.is_empty() => {
                self.cursor = (self.cursor + 1) % self.books.len();
            }
            crate::input::ButtonEvent::ShortPress => {}
            crate::input::ButtonEvent::DoublePress if !self.books.is_empty() => {
                let mut cloned = String::new();
                cloned.push_str(&self.books[self.cursor]);
                return Some(ScreenType::Reader(cloned));
            }
            crate::input::ButtonEvent::DoublePress => {}
            crate::input::ButtonEvent::TriplePress => {
                return Some(ScreenType::Library);
            }
            _ => {}
        }
        None
    }
}
