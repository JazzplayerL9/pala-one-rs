use super::{Screen, ScreenType};
use crate::input::ButtonEvent;
use alloc::string::String;
use alloc::vec::Vec;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use profont::PROFONT_12_POINT;

pub struct BookListScreen {
    cursor: usize,
    books: Vec<String>,
}

impl BookListScreen {
    pub fn new() -> Self {
        Self {
            cursor: 0,
            books: Vec::new(),
        }
    }

    fn load_books(&mut self, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        self.books.clear();
        let _ = fs.read_dir_and_then(
            littlefs2::path::Path::from_str_with_nul("/\0").unwrap(),
            |dir| {
                for entry in dir {
                    if let Ok(entry) = entry {
                        if entry.file_type().is_file() {
                            let name_str: &str = entry.file_name().as_ref();
                            if !name_str.starts_with(".") && name_str != "sleep.bin" {
                                self.books.push(String::from(name_str));
                            }
                        }
                    }
                }
                Ok(())
            }
        );
    }
}

impl Screen for BookListScreen {
    fn title(&self) -> &str {
        "Local Books"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        // We only load books when drawing if empty, or we could reload every draw to stay synced.
        self.load_books(fs);

        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        display.clear_buffer(bg_color);

        // Draw Items
        let item_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(fg_color)
            .background_color(bg_color)
            .build();

        let selected_item_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(bg_color)
            .background_color(fg_color)
            .build();

        let y_start = 20;
        let line_height = 16;

        if self.books.is_empty() {
            Text::new("No books found. Upload via Web UI.", Point::new(10, y_start + 12), item_style).draw(display)?;
            return Ok(());
        }

        // Keep cursor valid
        if self.cursor >= self.books.len() {
            self.cursor = self.books.len() - 1;
        }

        let offset = if self.cursor >= 5 { self.cursor - 5 } else { 0 };

        for (i, item) in self.books.iter().enumerate().skip(offset).take(6) {
            let y = y_start + ((i - offset) as i32 * line_height);
            let is_selected = i == self.cursor;

            if is_selected {
                Rectangle::new(Point::new(0, y), Size::new(250, line_height as u32))
                    .into_styled(PrimitiveStyle::with_fill(fg_color))
                    .draw(display)?;
            }

            let style = if is_selected {
                selected_item_style
            } else {
                item_style
            };
            Text::new(item.as_str(), Point::new(15, y + 12), style).draw(display)?;
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> Option<super::ScreenType> {
        match event {
            ButtonEvent::ShortPress => {
                if !self.books.is_empty() {
                    self.cursor = (self.cursor + 1) % self.books.len();
                }
                None
            }
            ButtonEvent::DoublePress => {
                if self.books.is_empty() {
                    return None;
                }
                if self.cursor < self.books.len() {
                    let filename = self.books[self.cursor].clone();
                    return Some(ScreenType::Reader(filename));
                }
                None
            }
            ButtonEvent::TriplePress => {
                Some(ScreenType::Library)
            }
            _ => None,
        }
    }
}
