use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;

pub struct StatusBar<'a> {
    pub title: &'a str,
    pub battery_percent: u8,
    pub dark_mode: bool,
}

impl<'a> StatusBar<'a> {
    pub fn draw(&mut self, display: &mut HeltecDisplay) -> Result<(), core::convert::Infallible> {
        let bg_color = if self.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if self.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        
        // Draw Header rect (always on top of every screen)
        Rectangle::new(Point::new(0, 0), Size::new(250, 16))
            .into_styled(PrimitiveStyle::with_fill(fg_color))
            .draw(display)?;

        let header_text_style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
            .font(&profont::PROFONT_12_POINT)
            .text_color(bg_color)
            .background_color(fg_color)
            .build();

        use alloc::format;
        use alloc::string::String;
        
        let batt_str = format!("{}%", self.battery_percent);
        let text_width = batt_str.len() as i32 * 8;
        
        // Calculate max chars for title to avoid overlap
        // 250 (screen) - 4 (left margin) - 8 (gap) - text_width - 4 (right margin)
        let max_title_px = 250 - 4 - 8 - text_width - 4;
        let max_chars = (max_title_px / 8) as usize;
        
        let mut display_title: String;
        if self.title.chars().count() > max_chars {
            if max_chars > 3 {
                display_title = self.title.chars().take(max_chars - 3).collect();
                display_title.push_str("...");
            } else {
                display_title = self.title.chars().take(max_chars).collect();
            }
        } else {
            display_title = self.title.into();
        }

        // Left align title
        Text::new(&display_title, Point::new(4, 11), header_text_style).draw(display)?;
        
        // Right align battery
        Text::new(&batt_str, Point::new(250 - text_width - 4, 11), header_text_style).draw(display)?;

        Ok(())
    }
}
