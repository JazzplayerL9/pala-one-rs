use crate::ui::{ButtonAction, Screen, ScreenType};
use alloc::format;
use alloc::string::String;
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*, text::Text};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{U8g2TextStyle, fonts};

const BASE_ITEMS: &[&str] = &["Books", "Upload", "Statistics", "Settings", "About"];
const VISIBLE_ROWS: usize = 5;

pub struct LibraryScreen {
    cursor: usize,
    last_book: Option<String>,
    continue_label: Option<String>,
    loaded: bool,
}

impl Default for LibraryScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl LibraryScreen {
    #[must_use]
    pub fn new() -> Self {
        Self {
            cursor: 0,
            last_book: None,
            continue_label: None,
            loaded: false,
        }
    }

    fn item_count(&self) -> usize {
        BASE_ITEMS.len() + usize::from(self.last_book.is_some())
    }

    fn ensure_loaded(&mut self, fs: &littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        if !self.loaded {
            self.last_book = crate::settings::load_last_book(fs);
            self.continue_label = self.last_book.as_deref().map(format_continue_label);
            self.loaded = true;
        }
    }
}

fn format_continue_label(filename: &str) -> String {
    let stem = filename
        .strip_suffix(".txt")
        .or_else(|| filename.strip_suffix(".pbt"))
        .or_else(|| filename.strip_suffix(".TXT"))
        .or_else(|| filename.strip_suffix(".PBT"))
        .unwrap_or(filename);
    let full = format!("Continue: {stem}");
    // Text starts at x=18 on a 250px wide screen -> 226px budget with right margin
    crate::ui::fonts::truncate_menu_label(&full, 226)
}

impl Screen for LibraryScreen {
    fn title(&self) -> &'static str {
        "Library"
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

        let count = self.item_count();
        if self.cursor >= count {
            self.cursor = 0;
        }

        let y_start = 34;
        let line_height = 19;
        let offset = self.cursor.saturating_sub(VISIBLE_ROWS - 1);

        for row_idx in 0..VISIBLE_ROWS {
            let i = offset + row_idx;
            if i >= count {
                break;
            }
            let label: &str = if let Some(ref cont) = self.continue_label {
                if i == 0 {
                    cont.as_str()
                } else {
                    BASE_ITEMS[i - 1]
                }
            } else {
                BASE_ITEMS[i]
            };

            let y = y_start + (row_idx as i32 * line_height);
            if i == self.cursor {
                Text::new(">", Point::new(8, y), selected_style.clone()).draw(display)?;
                Text::new(label, Point::new(18, y), selected_style.clone()).draw(display)?;
            } else {
                Text::new(label, Point::new(18, y), style.clone()).draw(display)?;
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
        let count = self.item_count();
        match event {
            crate::input::ButtonEvent::ShortPress if count > 1 => {
                self.cursor = (self.cursor + 1) % count;
                ButtonAction::Redraw
            }
            crate::input::ButtonEvent::DoublePress => {
                if let Some(ref book) = self.last_book {
                    if self.cursor == 0 {
                        return ButtonAction::Switch(ScreenType::Reader(book.clone()));
                    }
                    let base_idx = self.cursor - 1;
                    match BASE_ITEMS.get(base_idx).copied() {
                        Some("Books") => ButtonAction::Switch(ScreenType::BookList),
                        Some("Upload") => ButtonAction::Switch(ScreenType::Upload),
                        Some("Statistics") => ButtonAction::Switch(ScreenType::Statistics),
                        Some("Settings") => ButtonAction::Switch(ScreenType::Settings),
                        Some("About") => ButtonAction::Switch(ScreenType::About),
                        _ => ButtonAction::None,
                    }
                } else {
                    match BASE_ITEMS.get(self.cursor).copied() {
                        Some("Books") => ButtonAction::Switch(ScreenType::BookList),
                        Some("Upload") => ButtonAction::Switch(ScreenType::Upload),
                        Some("Statistics") => ButtonAction::Switch(ScreenType::Statistics),
                        Some("Settings") => ButtonAction::Switch(ScreenType::Settings),
                        Some("About") => ButtonAction::Switch(ScreenType::About),
                        _ => ButtonAction::None,
                    }
                }
            }
            _ => ButtonAction::None,
        }
    }
}
