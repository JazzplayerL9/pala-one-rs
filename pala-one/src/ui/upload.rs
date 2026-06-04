use super::{Screen, ScreenType};
use crate::input::ButtonEvent;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use profont::{PROFONT_12_POINT, PROFONT_18_POINT};

pub struct UploadScreen {}

impl UploadScreen {
    pub fn new() -> Self {
        Self {}
    }
}

impl Screen for UploadScreen {
    fn title(&self) -> &str {
        "Web Upload"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        display.clear_buffer(bg_color);

        let title_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_18_POINT)
            .text_color(fg_color)
            .background_color(bg_color)
            .build();

        let body_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(fg_color)
            .background_color(bg_color)
            .build();

        Text::new("WiFi Active", Point::new(10, 40), title_style).draw(display)?;
        Text::new("Network: Pala-One", Point::new(10, 60), body_style).draw(display)?;
        Text::new("Password: (None)", Point::new(10, 75), body_style).draw(display)?;
        Text::new("Open http://192.168.71.1/", Point::new(10, 100), body_style).draw(display)?;

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> Option<super::ScreenType> {
        match event {
            ButtonEvent::LongPress | ButtonEvent::DoublePress | ButtonEvent::TriplePress => {
                Some(ScreenType::Library)
            }
            _ => None,
        }
    }
}
