use alloc::string::String;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{Line, PrimitiveStyle, Rectangle},
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use pala_core::battery::BatteryStatus;

pub struct StatusBar<'a> {
    pub title: &'a str,
    pub battery: BatteryStatus,
    pub dark_mode: bool,
}

impl StatusBar<'_> {
    pub fn draw(&mut self, display: &mut HeltecDisplay) -> Result<(), core::convert::Infallible> {
        let bg_color = if self.dark_mode {
            BinaryColor::On
        } else {
            BinaryColor::Off
        };
        let fg_color = if self.dark_mode {
            BinaryColor::Off
        } else {
            BinaryColor::On
        };

        // Draw Header rect (always on top of active chrome screens)
        Rectangle::new(Point::new(0, 0), Size::new(250, 16))
            .into_styled(PrimitiveStyle::with_fill(fg_color))
            .draw(display)?;

        let header_text_style = u8g2_fonts::U8g2TextStyle::new(
            u8g2_fonts::fonts::u8g2_font_helvR08_te,
            bg_color,
        );

        let mut pct_buf = [0u8; 4];
        let pct = self.battery.percent.min(100);
        let pct_len = if pct >= 100 {
            pct_buf.copy_from_slice(b"100%");
            4
        } else if pct >= 10 {
            pct_buf[0] = b'0' + (pct / 10);
            pct_buf[1] = b'0' + (pct % 10);
            pct_buf[2] = b'%';
            3
        } else {
            pct_buf[0] = b'0' + pct;
            pct_buf[1] = b'%';
            2
        };
        let batt_str = core::str::from_utf8(&pct_buf[..pct_len]).unwrap_or("0%");
        let text_width = {
            use embedded_graphics::text::renderer::TextRenderer;
            header_text_style
                .measure_string(
                    batt_str,
                    Point::zero(),
                    embedded_graphics::text::Baseline::Top,
                )
                .next_position
                .x
        };

        // Battery icon geometry on the right, just left of percentage text
        let batt_w: i32 = 16;
        let batt_h: i32 = 8;
        let batt_y: i32 = 4;
        let text_x = 250 - text_width - 4;
        let batt_x = text_x - batt_w - 5; // 2px terminal + 3px gap

        // Draw battery outline + terminal + fill
        let stroke = PrimitiveStyle::with_stroke(bg_color, 1);
        let fill = PrimitiveStyle::with_fill(bg_color);
        Rectangle::new(Point::new(batt_x, batt_y), Size::new(batt_w as u32, batt_h as u32))
            .into_styled(stroke)
            .draw(display)?;
        Rectangle::new(Point::new(batt_x + batt_w, batt_y + 2), Size::new(2, 4))
            .into_styled(fill)
            .draw(display)?;

        let fill_w = (u32::from(self.battery.percent) * ((batt_w - 2) as u32)) / 100;
        if fill_w > 0 {
            Rectangle::new(
                Point::new(batt_x + 1, batt_y + 1),
                Size::new(fill_w, (batt_h - 2) as u32),
            )
            .into_styled(fill)
            .draw(display)?;
        }

        // Optional charging bolt or low-battery '!' to the left of the battery icon
        let mut right_edge_x = batt_x;
        if self.battery.charging {
            let bx = batt_x - 3;
            let by = batt_y;
            let bolt_style = PrimitiveStyle::with_stroke(bg_color, 1);
            let _ = Line::new(Point::new(bx, by), Point::new(bx - 4, by + 4))
                .into_styled(bolt_style)
                .draw(display);
            let _ = Line::new(Point::new(bx - 4, by + 4), Point::new(bx - 1, by + 4))
                .into_styled(bolt_style)
                .draw(display);
            let _ = Line::new(Point::new(bx - 1, by + 4), Point::new(bx - 5, by + 8))
                .into_styled(bolt_style)
                .draw(display);
            right_edge_x = bx - 6;
        } else if self.battery.low {
            let ex = batt_x - 5;
            let _ = Rectangle::new(Point::new(ex, batt_y), Size::new(2, 5))
                .into_styled(fill)
                .draw(display);
            let _ = Rectangle::new(Point::new(ex, batt_y + 6), Size::new(2, 2))
                .into_styled(fill)
                .draw(display);
            right_edge_x = ex - 2;
        }

        // Calculate max width for title to avoid overlap; fast-path when it fits without alloc
        let max_title_px = (right_edge_x - 10).max(20);
        let full_title_width = {
            use embedded_graphics::text::renderer::TextRenderer;
            header_text_style
                .measure_string(
                    self.title,
                    Point::zero(),
                    embedded_graphics::text::Baseline::Top,
                )
                .next_position
                .x
        };

        if full_title_width <= max_title_px {
            Text::new(self.title, Point::new(4, 12), header_text_style.clone()).draw(display)?;
        } else {
            let mut display_title = String::new();
            let mut current_width = 0;
            let ellipsis_width = {
                use embedded_graphics::text::renderer::TextRenderer;
                header_text_style
                    .measure_string("...", Point::zero(), embedded_graphics::text::Baseline::Top)
                    .next_position
                    .x
            };
            let budget = (max_title_px - ellipsis_width).max(0);

            for c in self.title.chars() {
                let mut s = [0; 4];
                let c_str = c.encode_utf8(&mut s);
                let cw = {
                    use embedded_graphics::text::renderer::TextRenderer;
                    header_text_style
                        .measure_string(c_str, Point::zero(), embedded_graphics::text::Baseline::Top)
                        .next_position
                        .x
                };
                if current_width + cw > budget {
                    break;
                }
                current_width += cw;
                display_title.push(c);
            }
            display_title.push_str("...");
            Text::new(&display_title, Point::new(4, 12), header_text_style.clone()).draw(display)?;
        }

        // Right align battery percentage
        Text::new(batt_str, Point::new(text_x, 12), header_text_style).draw(display)?;

        Ok(())
    }
}
