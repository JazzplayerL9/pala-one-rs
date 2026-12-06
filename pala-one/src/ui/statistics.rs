use alloc::{format, string::String};
use embedded_graphics::{prelude::*, text::Text};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{U8g2TextStyle, fonts};

use super::{ButtonAction, Screen, ScreenType};
use crate::statistics::Statistics;

/// Read-only screen displaying cumulative reading stats, book count, and free flash space.
pub struct StatisticsScreen {
    stats: Statistics,
    book_count: usize,
    free_str: String,
    loaded: bool,
}

impl StatisticsScreen {
    /// Construct a [`StatisticsScreen`] with `stats` ready to scan flash stats on `init`.
    #[must_use]
    pub fn new(stats: Statistics) -> Self {
        Self {
            stats,
            book_count: 0,
            free_str: String::new(),
            loaded: false,
        }
    }

    fn ensure_loaded(&mut self, fs: &littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        if self.loaded {
            return;
        }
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
        self.book_count = book_count;
        self.free_str = fs.available_blocks().map_or_else(
            |_| String::from("?"),
            |b| pala_core::http_util::format_bytes(b * crate::storage::BLOCK_SIZE),
        );
        self.loaded = true;
    }
}

impl Screen for StatisticsScreen {
    fn title(&self) -> &'static str {
        "Statistics"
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
        let (bg_color, fg_color) = super::theme_colors(settings.dark_mode);
        display.clear_buffer(bg_color);

        let heading_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);
        let body_style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);

        let lines = [
            format!("Pages Read: {}", self.stats.pages_read),
            format!("Button Presses: {}", self.stats.button_presses),
            format!("Sessions: {}", self.stats.total_sessions),
            format!("Books: {}  Free: {}", self.book_count, self.free_str),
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
