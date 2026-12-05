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

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        display.clear_buffer(bg_color);

        let heading_style = U8g2TextStyle::new(fonts::u8g2_font_helvB14_te, fg_color);
        let body_style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);

        let mut y = 50; // baseline
        Text::new("Lifetime Pages Read:", Point::new(10, y), heading_style.clone()).draw(display)?;
        y += 20;
        Text::new(&format!("{}", self.stats.pages_read), Point::new(10, y), body_style.clone()).draw(display)?;
        
        y += 30;
        Text::new("Total Button Presses:", Point::new(10, y), heading_style.clone()).draw(display)?;
        y += 20;
        Text::new(&format!("{}", self.stats.button_presses), Point::new(10, y), body_style.clone()).draw(display)?;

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
