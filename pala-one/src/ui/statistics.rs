use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use profont::{PROFONT_12_POINT, PROFONT_18_POINT};
use alloc::string::String;
use alloc::format;

use super::Screen;
use crate::statistics::Statistics;

pub struct StatisticsScreen {
    stats: Statistics,
}

impl StatisticsScreen {
    pub fn new(stats: Statistics) -> Self {
        Self { stats }
    }
}

impl Screen for StatisticsScreen {
    fn title(&self) -> &str {
        "Statistics"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        display.clear_buffer(bg_color);

        let heading_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_18_POINT)
            .text_color(fg_color)
            .background_color(bg_color)
            .build();

        let body_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(fg_color)
            .background_color(bg_color)
            .build();

        let mut y = 40;
        Text::new(&format!("Lifetime Pages Read:"), Point::new(10, y), heading_style).draw(display)?;
        y += 20;
        Text::new(&format!("{}", self.stats.pages_read), Point::new(10, y), body_style).draw(display)?;
        
        y += 30;
        Text::new(&format!("Total Button Presses:"), Point::new(10, y), heading_style).draw(display)?;
        y += 20;
        Text::new(&format!("{}", self.stats.button_presses), Point::new(10, y), body_style).draw(display)?;

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> Option<super::ScreenType> {
        if event != crate::input::ButtonEvent::None {
            return Some(super::ScreenType::Library);
        }
        None
    }
}
