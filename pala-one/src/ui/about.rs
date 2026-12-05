use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{fonts, U8g2TextStyle};

use super::{ButtonAction, Screen, ScreenType};
use crate::input::ButtonEvent;

pub struct AboutScreen {}

impl Default for AboutScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl AboutScreen {
    #[must_use]
    pub fn new() -> Self {
        Self {}
    }

}

impl Screen for AboutScreen {
    fn title(&self) -> &'static str {
        "About"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        display.clear_buffer(bg_color);

        let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
        let bold_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg_color);

        let mut y = 32;
        let line_height = 17;

        let _ = Text::new(
            concat!("Pala One Rust v", env!("CARGO_PKG_VERSION")),
            Point::new(6, y),
            bold_style,
        )
        .draw(display);
        y += line_height + 4;

        let gestures = [
            "1x: Next / Scroll",
            "2x: Select / Prev page",
            "3x: Menu / Library",
            "Hold: Lock & Sleep",
        ];

        for gesture in &gestures {
            let _ = Text::new(gesture, Point::new(6, y), style.clone()).draw(display);
            y += line_height;
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> ButtonAction {
        if event == ButtonEvent::None {
            ButtonAction::None
        } else {
            ButtonAction::Switch(ScreenType::Library)
        }
    }
}
