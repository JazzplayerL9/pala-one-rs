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

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) -> Result<(), core::convert::Infallible> {
        display.clear_buffer(BinaryColor::Off);



        let title_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_18_POINT)
            .text_color(BinaryColor::On)
            .background_color(BinaryColor::Off)
            .build();

        let body_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&PROFONT_12_POINT)
            .text_color(BinaryColor::On)
            .background_color(BinaryColor::Off)
            .build();

        Text::new("WiFi Active", Point::new(10, 40), title_style).draw(display)?;
        Text::new("Network: Pala-One", Point::new(10, 60), body_style).draw(display)?;
        Text::new("Password: (None)", Point::new(10, 75), body_style).draw(display)?;
        Text::new("Open http://192.168.71.1/", Point::new(10, 100), body_style).draw(display)?;

        Ok(())
    }

    fn on_button(&mut self, event: ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) -> Option<ScreenType> {
        match event {
            ButtonEvent::LongPress | ButtonEvent::DoublePress | ButtonEvent::TriplePress => {
                Some(ScreenType::Library)
            }
            _ => None,
        }
    }
}
