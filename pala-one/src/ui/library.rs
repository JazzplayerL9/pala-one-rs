use crate::ui::{Screen, ScreenType};
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{fonts, U8g2TextStyle};

const ITEMS: &[&str] = &[
    "Books",
    "Upload",
    "Statistics",
    "Settings",
    "About",
];

pub struct LibraryScreen {
    cursor: usize,
}

impl Default for LibraryScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl LibraryScreen {
    #[must_use]
    pub fn new() -> Self {
        Self { cursor: 0 }
    }
}

impl Screen for LibraryScreen {
    fn title(&self) -> &'static str {
        "Library"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        display.clear_buffer(bg_color);

        let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
        let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);

        let y_start = 40;
        let line_height = 20;

        let offset = self.cursor.saturating_sub(5);

        for (i, item) in ITEMS.iter().enumerate().skip(offset).take(6) {
            let y = y_start + ((i - offset) as i32 * line_height);
            let is_selected = i == self.cursor;

            if is_selected {
                Text::new(">", Point::new(14, y), selected_style.clone()).draw(display)?;
                Text::new(item, Point::new(24, y), selected_style.clone()).draw(display)?;
            } else {
                Text::new(item, Point::new(24, y), style.clone()).draw(display)?;
            }
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> Option<ScreenType> {
        match event {
            crate::input::ButtonEvent::ShortPress => {
                self.cursor = (self.cursor + 1) % ITEMS.len();
            }
            crate::input::ButtonEvent::DoublePress => {
                match ITEMS[self.cursor] {
                    "Books" => return Some(ScreenType::BookList),
                    "Upload" => return Some(ScreenType::Upload),
                    "Statistics" => return Some(ScreenType::Statistics),
                    "Settings" => return Some(ScreenType::Settings),
                    "About" => return Some(ScreenType::About),
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }
}
