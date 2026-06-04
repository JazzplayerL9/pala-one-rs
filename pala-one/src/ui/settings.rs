use crate::settings::DeviceSettings;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use profont::PROFONT_12_POINT;
use alloc::string::String;
use alloc::format;

use super::Screen;

pub struct SettingsScreen {
    cursor: usize,
    settings: DeviceSettings,
}

impl SettingsScreen {
    pub fn new(settings: DeviceSettings) -> Self {
        Self {
            cursor: 0,
            settings,
        }
    }

    pub fn current_settings(&self) -> DeviceSettings {
        self.settings
    }

    pub fn handle_short_press(&mut self) {
        self.cursor = (self.cursor + 1) % 4;
    }

    pub fn handle_double_press(&mut self, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        match self.cursor {
            0 => {
                self.settings.font_size = (self.settings.font_size + 1) % 3;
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
            _ => {}
        }
        self.settings.save(fs);
    }
}

impl Screen for SettingsScreen {
    fn title(&self) -> &str {
        "Settings"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if self.settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if self.settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        display.clear_buffer(bg_color);

        let item_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(fg_color)
            .background_color(bg_color)
            .build();

        let selected_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(bg_color)
            .background_color(fg_color)
            .build();

        let font_str = match self.settings.font_size {
            0 => "Small",
            1 => "Medium",
            _ => "Large",
        };
        let font_text = format!("Font Size: {}", font_str);

        let dark_text = format!("Dark Mode: {}", if self.settings.dark_mode { "On" } else { "Off" });

        let margin_str = match self.settings.margins {
            0 => "Narrow",
            1 => "Normal",
            _ => "Wide",
        };
        let margin_text = format!("Margins: {}", margin_str);

        let sleep_str = match self.settings.sleep_timeout {
            0 => String::from("Never"),
            x => format!("{} min", x),
        };
        let sleep_text = format!("Sleep Timer: {}", sleep_str);

        let items = [
            font_text,
            dark_text,
            margin_text,
            sleep_text,
        ];

        let mut y = 28;
        for (i, item) in items.iter().enumerate() {
            let style = if i == self.cursor { selected_style } else { item_style };
            
            if i == self.cursor {
                Rectangle::new(Point::new(0, y - 10), Size::new(250, 14))
                    .into_styled(PrimitiveStyle::with_fill(fg_color))
                    .draw(display)?;
            }
            
            Text::new(&item, Point::new(10, y), style).draw(display)?;
            y += 18;
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> Option<super::ScreenType> {
        match event {
            crate::input::ButtonEvent::ShortPress => self.handle_short_press(),
            crate::input::ButtonEvent::DoublePress => self.handle_double_press(fs),
            crate::input::ButtonEvent::TriplePress => return Some(super::ScreenType::Library),
            _ => {}
        }
        None
    }
}
