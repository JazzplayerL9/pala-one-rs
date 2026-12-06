use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{fonts, U8g2TextStyle};
use alloc::format;

use super::{ButtonAction, Screen, ScreenType};
use crate::statistics::Statistics;

pub struct StatisticsScreen {
    stats: Statistics,
}

impl StatisticsScreen {
    #[must_use]
    pub fn new(stats: Statistics) -> Self {
        Self { stats }
    }
}

impl Screen for StatisticsScreen {
    fn title(&self) -> &'static str {
        "Statistics"
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &crate::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };

        display.clear_buffer(bg_color);

        let mut book_count = 0usize;
        let _ = fs.read_dir_and_then(littlefs2::path!("/"), |dir| {
            for entry in dir.flatten() {
                if entry.file_type().is_file() {
                    let name_str: &str = entry.file_name().as_ref();
                    if !name_str.starts_with('.') && pala_core::pbt::is_book_filename(name_str) {
                        book_count += 1;
                    }
                }
            }
            Ok(())
        });
        let free_str = fs
            .available_blocks()
            .map_or_else(|_| alloc::string::String::from("?"), |b| {
                pala_core::http_util::format_bytes(b * crate::storage::BLOCK_SIZE)
            });

        let heading_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
        let body_style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);

        let lines = [
            format!("Pages Read: {}", self.stats.pages_read),
            format!("Button Presses: {}", self.stats.button_presses),
            format!("Sessions: {}", self.stats.total_sessions),
            format!("Books: {book_count}  Free: {free_str}"),
        ];
        Text::new(&lines[0], Point::new(8, 36), heading_style).draw(display)?;
        for (idx, line) in lines[1..].iter().enumerate() {
            let y = 58 + (idx as i32 * 20);
            Text::new(line, Point::new(8, y), body_style.clone()).draw(display)?;
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> ButtonAction {
        if event == crate::input::ButtonEvent::None {
            ButtonAction::None
        } else {
            ButtonAction::Switch(ScreenType::Library)
        }
    }
}
