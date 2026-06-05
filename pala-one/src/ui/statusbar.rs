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

        let header_text_style = u8g2_fonts::U8g2TextStyle::new(
            u8g2_fonts::fonts::u8g2_font_helvR08_te,
            bg_color
        );

        use alloc::format;
        use alloc::string::String;
        
        let batt_str = format!("{}%", self.battery_percent);
        let text_width = {
            use embedded_graphics::text::renderer::TextRenderer;
            header_text_style.measure_string(&batt_str, Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
        };
        
        // Calculate max chars for title to avoid overlap
        // 250 (screen) - 4 (left margin) - 8 (gap) - text_width - 4 (right margin)
        let max_title_px = 250 - 4 - 8 - text_width - 4;
        
        let mut display_title = String::new();
        let mut current_width = 0;
        let ellipsis_width = {
            use embedded_graphics::text::renderer::TextRenderer;
            header_text_style.measure_string("...", Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
        };
        let mut fits = true;
        
        for c in self.title.chars() {
            let mut s = [0; 4];
            let c_str = c.encode_utf8(&mut s);
            let cw = {
                use embedded_graphics::text::renderer::TextRenderer;
                header_text_style.measure_string(c_str, Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
            };
            if current_width + cw > max_title_px {
                fits = false;
                break;
            }
            current_width += cw;
            display_title.push(c);
        }
        
        if !fits {
            // Trim to fit ellipsis
            while !display_title.is_empty() {
                if current_width + ellipsis_width <= max_title_px {
                    break;
                }
                let c = display_title.pop().unwrap();
                let mut s = [0; 4];
                let cw = {
                    use embedded_graphics::text::renderer::TextRenderer;
                    header_text_style.measure_string(c.encode_utf8(&mut s), Point::zero(), embedded_graphics::text::Baseline::Top).next_position.x as i32
                };
                current_width -= cw;
            }
            display_title.push_str("...");
        }

        // Left align title
        Text::new(&display_title, Point::new(4, 12), header_text_style.clone()).draw(display)?;
        
        // Right align battery
        Text::new(&batt_str, Point::new(250 - text_width - 4, 12), header_text_style.clone()).draw(display)?;

        Ok(())
    }
}
