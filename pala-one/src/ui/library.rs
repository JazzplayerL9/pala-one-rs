use super::{Screen, ScreenType};
use crate::input::ButtonEvent;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use profont::PROFONT_12_POINT;

const ITEMS: &[&str] = &[
    "Books",
    "Bookmarks",
    "List",
    "Apps",
    "Statistics",
    "Device",
    "Update",
    "Upload",
];

pub struct LibraryScreen {
    cursor: usize,
}

impl LibraryScreen {
    pub fn new() -> Self {
        Self { cursor: 0 }
    }
}

impl Screen for LibraryScreen {
    fn title(&self) -> &str {
        "Pala One RS"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) -> Result<(), core::convert::Infallible> {
        display.clear_buffer(BinaryColor::Off);



        // Draw Items
        let item_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(BinaryColor::On)
            .background_color(BinaryColor::Off)
            .build();

        let selected_item_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(BinaryColor::Off)
            .background_color(BinaryColor::On)
            .build();

        let y_start = 20;
        let line_height = 16;

        // Very basic scroll logic: if cursor > 5, offset the list
        let offset = if self.cursor >= 5 { self.cursor - 5 } else { 0 };

        for (i, item) in ITEMS.iter().enumerate().skip(offset).take(6) {
            let y = y_start + ((i - offset) as i32 * line_height);
            let is_selected = i == self.cursor;

            if is_selected {
                // Highlight row
                Rectangle::new(Point::new(0, y), Size::new(250, line_height as u32))
                    .into_styled(PrimitiveStyle::with_fill(BinaryColor::On))
                    .draw(display)?;
            }

            let style = if is_selected {
                selected_item_style
            } else {
                item_style
            };
            Text::new(item, Point::new(15, y + 12), style).draw(display)?;
        }

        Ok(())
    }

    fn on_button(&mut self, event: ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) -> Option<ScreenType> {
        match event {
            ButtonEvent::ShortPress => {
                self.cursor = (self.cursor + 1) % ITEMS.len();
                None
            }
            ButtonEvent::DoublePress => {
                if self.cursor == 0 {
                    return Some(ScreenType::BookList);
                } else if self.cursor == 7 {
                    return Some(ScreenType::Upload);
                }
                None
            }
            ButtonEvent::TriplePress => {
                self.cursor = 0;
                None
            }
            _ => None,
        }
    }
}
