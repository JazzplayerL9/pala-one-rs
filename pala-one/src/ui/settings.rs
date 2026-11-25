use crate::settings::DeviceSettings;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{fonts, U8g2TextStyle};
use alloc::string::String;
use alloc::format;

use super::Screen;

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
        self.cursor = (self.cursor + 1) % 5;
    }

    pub fn handle_double_press(&mut self) {
        match self.cursor {
            0 => {
                self.settings.font_size = (self.settings.font_size + 1) % 4;
            }
            1 => {
                self.settings.dark_mode = !self.settings.dark_mode;
            }
            2 => {
                self.settings.margins = (self.settings.margins + 1) % 3;
            }
            3 => {
                let timeouts = [1, 5, 15, 30, 0];
                let current_idx = timeouts.iter().position(|&x| x == self.settings.sleep_timeout).unwrap_or(2);
                self.settings.sleep_timeout = timeouts[(current_idx + 1) % 5];
            }
            4 => {
                self.settings.rotate_180 = !self.settings.rotate_180;
            }
            _ => {}
        }
    }
}

impl Screen for SettingsScreen {
    fn title(&self) -> &'static str {
        "Settings"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if self.settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if self.settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        display.clear_buffer(bg_color);

        let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
        let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);

        let font_str = match self.settings.font_size {
            0 => "8pt",
            1 => "10pt",
            2 => "12pt",
            _ => "14pt",
        };
        let font_text = format!("Font Size: {font_str}");

        let dark_text = format!("Dark Mode: {}", if self.settings.dark_mode { "On" } else { "Off" });

        let margin_str = match self.settings.margins {
            0 => "Narrow",
            1 => "Normal",
            _ => "Wide",
        };
        let margin_text = format!("Margins: {margin_str}");

        let sleep_str = match self.settings.sleep_timeout {
            0 => String::from("Never"),
            x => format!("{x} min"),
        };
        let sleep_text = format!("Sleep Timer: {sleep_str}");

        let rotation_text = format!("Rotation: {}", if self.settings.rotate_180 { "180 deg" } else { "Normal" });

        let items = [
            font_text,
            dark_text,
            margin_text,
            sleep_text,
            rotation_text,
        ];

        let mut y = 34; // baseline
        for (i, item) in items.iter().enumerate() {
            let is_selected = i == self.cursor;

            if is_selected {
                Text::new(">", Point::new(4, y), selected_style.clone()).draw(display)?;
                Text::new(item, Point::new(14, y), selected_style.clone()).draw(display)?;
            } else {
                Text::new(item, Point::new(14, y), style.clone()).draw(display)?;
            }
            y += 18;
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> Option<super::ScreenType> {
        match event {
            crate::input::ButtonEvent::ShortPress => self.handle_short_press(),
            crate::input::ButtonEvent::DoublePress => self.handle_double_press(),
            crate::input::ButtonEvent::TriplePress => {
                crate::settings::save_settings(&self.settings, fs);
                return Some(super::ScreenType::Library);
            }
            _ => {}
        }
        None
    }
}
