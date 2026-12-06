use crate::settings::DeviceSettings;
use alloc::format;
use alloc::string::String;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{U8g2TextStyle, fonts};

use super::{ButtonAction, Screen, ScreenType};

const SETTINGS_COUNT: usize = 14;
const VISIBLE_ROWS: usize = 5;

pub struct SettingsScreen {
    cursor: usize,
    settings: DeviceSettings,
}

impl SettingsScreen {
    #[must_use]
    pub fn new(settings: DeviceSettings) -> Self {
        Self {
            cursor: 0,
            settings,
        }
    }

    #[must_use]
    pub fn current_settings(&self) -> DeviceSettings {
        self.settings
    }

    pub fn handle_short_press(&mut self) {
        self.cursor = (self.cursor + 1) % SETTINGS_COUNT;
    }

    pub fn handle_double_press(&mut self) {
        match self.cursor {
            0 => {
                self.settings.font_size = (self.settings.font_size + 1) % 4;
            }
            1 => {
                self.settings.font_family = (self.settings.font_family + 1) % 2;
            }
            2 => {
                self.settings.line_spacing = (self.settings.line_spacing + 1) % 4;
            }
            3 => {
                self.settings.half_para_gaps = !self.settings.half_para_gaps;
            }
            4 => {
                self.settings.bionic_reading = !self.settings.bionic_reading;
            }
            5 => {
                self.settings.status_bar_mode = (self.settings.status_bar_mode + 1) % 3;
            }
            6 => {
                self.settings.dark_mode = !self.settings.dark_mode;
            }
            7 => {
                self.settings.margins = (self.settings.margins + 1) % 3;
            }
            8 => {
                let timeouts = [1, 2, 5, 15, 30, 0];
                let current_idx = timeouts
                    .iter()
                    .position(|&x| x == self.settings.sleep_timeout)
                    .unwrap_or(1);
                self.settings.sleep_timeout = timeouts[(current_idx + 1) % timeouts.len()];
            }
            9 => {
                self.settings.keep_page_on_sleep = !self.settings.keep_page_on_sleep;
            }
            10 => {
                let cadences = [10, 20, 50, 0];
                let idx = cadences
                    .iter()
                    .position(|&x| x == self.settings.full_refresh_every)
                    .unwrap_or(1);
                self.settings.full_refresh_every = cadences[(idx + 1) % cadences.len()];
            }
            11 => {
                self.settings.rotate_180 = !self.settings.rotate_180;
            }
            12 => {
                self.settings.para_indent = !self.settings.para_indent;
            }
            13 => {
                self.settings.justify = !self.settings.justify;
            }
            _ => {}
        }
    }
}

impl Screen for SettingsScreen {
    fn title(&self) -> &'static str {
        "Settings"
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _settings: &crate::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        let bg_color = if self.settings.dark_mode {
            BinaryColor::On
        } else {
            BinaryColor::Off
        };
        let fg_color = if self.settings.dark_mode {
            BinaryColor::Off
        } else {
            BinaryColor::On
        };

        display.clear_buffer(bg_color);

        let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
        let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);

        let font_str = match self.settings.font_size {
            0 => "8pt",
            1 => "10pt",
            2 => "12pt",
            _ => "14pt",
        };
        let family_str = if self.settings.font_family == 1 {
            "OpenDyslexic"
        } else {
            "Helvetica"
        };
        let status_bar_str = match self.settings.status_bar_mode {
            0 => "Full",
            1 => "Minimal",
            _ => "Hidden",
        };
        let margin_str = match self.settings.margins {
            0 => "Narrow",
            1 => "Normal",
            _ => "Wide",
        };
        let sleep_str = match self.settings.sleep_timeout {
            0 => String::from("Never"),
            x => format!("{x} min"),
        };
        let refresh_str = match self.settings.full_refresh_every {
            0 => String::from("Off"),
            x => format!("{x} pg"),
        };

        let items = [
            format!("Font Size: {font_str}"),
            format!("Font: {family_str}"),
            format!("Line Gap: +{}px", self.settings.line_spacing),
            format!(
                "Half Para Gap: {}",
                if self.settings.half_para_gaps { "On" } else { "Off" }
            ),
            format!(
                "Bionic Text: {}",
                if self.settings.bionic_reading { "On" } else { "Off" }
            ),
            format!("Status Bar: {status_bar_str}"),
            format!(
                "Dark Mode: {}",
                if self.settings.dark_mode { "On" } else { "Off" }
            ),
            format!("Margins: {margin_str}"),
            format!("Sleep Timer: {sleep_str}"),
            format!(
                "Sleep View: {}",
                if self.settings.keep_page_on_sleep {
                    "Keep Page"
                } else {
                    "Screensaver"
                }
            ),
            format!("Full Refresh: {refresh_str}"),
            format!(
                "Rotation: {}",
                if self.settings.rotate_180 {
                    "180 deg"
                } else {
                    "Normal"
                }
            ),
            format!(
                "Para Indent: {}",
                if self.settings.para_indent { "On" } else { "Off" }
            ),
            format!(
                "Justify Text: {}",
                if self.settings.justify { "On" } else { "Off" }
            ),
        ];

        let offset = self.cursor.saturating_sub(VISIBLE_ROWS - 1);
        for (row_idx, (i, item)) in items
            .iter()
            .enumerate()
            .skip(offset)
            .take(VISIBLE_ROWS)
            .enumerate()
        {
            let y = 34 + (row_idx as i32 * 19);
            if i == self.cursor {
                Text::new(">", Point::new(4, y), selected_style.clone()).draw(display)?;
                Text::new(item, Point::new(14, y), selected_style.clone()).draw(display)?;
            } else {
                Text::new(item, Point::new(14, y), style.clone()).draw(display)?;
            }
        }

        // Scrollbar thumb on far right
        let track_y = 20;
        let track_h = 96;
        let thumb_h = (track_h * VISIBLE_ROWS as i32) / SETTINGS_COUNT as i32;
        let max_offset = SETTINGS_COUNT - VISIBLE_ROWS;
        let thumb_y = track_y + ((track_h - thumb_h) * offset as i32) / max_offset as i32;
        Rectangle::new(Point::new(247, thumb_y), Size::new(2, thumb_h as u32))
            .into_styled(PrimitiveStyle::with_fill(fg_color))
            .draw(display)?;

        Ok(())
    }

    fn on_button(
        &mut self,
        event: crate::input::ButtonEvent,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _stats: &mut crate::statistics::Statistics,
    ) -> ButtonAction {
        match event {
            crate::input::ButtonEvent::ShortPress => {
                self.handle_short_press();
                ButtonAction::Redraw
            }
            crate::input::ButtonEvent::DoublePress => {
                self.handle_double_press();
                ButtonAction::Redraw
            }
            crate::input::ButtonEvent::TriplePress => {
                crate::settings::save_settings(&self.settings, fs);
                ButtonAction::Switch(ScreenType::Library)
            }
            _ => ButtonAction::None,
        }
    }
}
