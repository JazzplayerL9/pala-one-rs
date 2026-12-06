//! Reading typography faces (Helvetica & `OpenDyslexic`) and Bionic Reading support.
//!
//! `OpenDyslexic` bitmap faces are converted from `OpenDyslexic` (Copyright Abbie Gonzalez,
//! SIL Open Font License 1.1; see `pala-one/assets/fonts/OpenDyslexic-LICENSE`) via
//! `pala-one-firmware`.

use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::Point;
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::types::{FontColor, VerticalPosition};
use u8g2_fonts::{Font, FontRenderer, fonts as u8g2_builtin};

struct DysR08;
impl Font for DysR08 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_r08.u8g2font");
}

struct DysB08;
impl Font for DysB08 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_b08.u8g2font");
}

struct DysR10;
impl Font for DysR10 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_r10.u8g2font");
}

struct DysB10;
impl Font for DysB10 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_b10.u8g2font");
}

struct DysR12;
impl Font for DysR12 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_r12.u8g2font");
}

struct DysB12;
impl Font for DysB12 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_b12.u8g2font");
}

struct DysR14;
impl Font for DysR14 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_r14.u8g2font");
}

struct DysB14;
impl Font for DysB14 {
    const DATA: &'static [u8] = include_bytes!("../../assets/fonts/dys_b14.u8g2font");
}

/// Pair of regular + bold `FontRenderer` instances for a chosen family and size.
pub struct ReaderFont {
    regular: FontRenderer,
    bold: FontRenderer,
    base_line_height: i32,
}

impl ReaderFont {
    /// Construct a `ReaderFont` for `font_family` (`0 = Helvetica`, `1 = OpenDyslexic`)
    /// and `font_size` (`0 = 8pt`, `1 = 10pt`, `2 = 12pt`, `3 = 14pt`).
    #[must_use]
    pub const fn new(font_family: u8, font_size: u8) -> Self {
        let (regular, bold, base_line_height) = if font_family == 1 {
            match font_size {
                0 => (
                    FontRenderer::new::<DysR08>(),
                    FontRenderer::new::<DysB08>(),
                    12,
                ),
                2 => (
                    FontRenderer::new::<DysR12>(),
                    FontRenderer::new::<DysB12>(),
                    17,
                ),
                3 => (
                    FontRenderer::new::<DysR14>(),
                    FontRenderer::new::<DysB14>(),
                    20,
                ),
                _ => (
                    FontRenderer::new::<DysR10>(),
                    FontRenderer::new::<DysB10>(),
                    14,
                ),
            }
        } else {
            match font_size {
                0 => (
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvR08_te>(),
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvB08_te>(),
                    11,
                ),
                2 => (
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvR12_te>(),
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvB12_te>(),
                    16,
                ),
                3 => (
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvR14_te>(),
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvB14_te>(),
                    19,
                ),
                _ => (
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvR10_te>(),
                    FontRenderer::new::<u8g2_builtin::u8g2_font_helvB10_te>(),
                    13,
                ),
            }
        };

        Self {
            regular: regular.with_ignore_unknown_chars(true),
            bold: bold.with_ignore_unknown_chars(true),
            base_line_height,
        }
    }

    /// Base line height in pixels (before extra user line spacing).
    #[must_use]
    pub const fn base_line_height(&self) -> i32 {
        self.base_line_height
    }

    /// Measure horizontal advance width of `text` in regular or bold face.
    #[must_use]
    pub fn measure_str(&self, text: &str, bold: bool) -> i32 {
        let renderer = if bold { &self.bold } else { &self.regular };
        renderer
            .get_rendered_dimensions(text, Point::zero(), VerticalPosition::Baseline)
            .map_or(0, |d| d.advance.x)
    }

    /// Measure a single word, accounting for Bionic Reading bold prefix when enabled.
    #[must_use]
    pub fn measure_word(&self, word: &str, bionic: bool) -> i32 {
        if bionic {
            let split = bionic_prefix_bytes(word);
            if split > 0 && split < word.len() {
                return self.measure_str(&word[..split], true)
                    + self.measure_str(&word[split..], false);
            }
        }
        self.measure_str(word, false)
    }

    /// Draw a single word at baseline `pos`, returning its horizontal advance width.
    pub fn draw_word(
        &self,
        word: &str,
        pos: Point,
        fg: BinaryColor,
        bionic: bool,
        display: &mut HeltecDisplay,
    ) -> i32 {
        if bionic {
            let split = bionic_prefix_bytes(word);
            if split > 0 && split < word.len() {
                let w1 = self
                    .bold
                    .render(
                        &word[..split],
                        pos,
                        VerticalPosition::Baseline,
                        FontColor::Transparent(fg),
                        display,
                    )
                    .map_or(0, |d| d.advance.x);
                let w2 = self
                    .regular
                    .render(
                        &word[split..],
                        Point::new(pos.x + w1, pos.y),
                        VerticalPosition::Baseline,
                        FontColor::Transparent(fg),
                        display,
                    )
                    .map_or(0, |d| d.advance.x);
                return w1 + w2;
            }
        }
        self.regular
            .render(
                word,
                pos,
                VerticalPosition::Baseline,
                FontColor::Transparent(fg),
                display,
            )
            .map_or(0, |d| d.advance.x)
    }

    /// Draw a regular-weight string at baseline `pos`.
    pub fn draw_regular(&self, text: &str, pos: Point, fg: BinaryColor, display: &mut HeltecDisplay) {
        let _ = self.regular.render(
            text,
            pos,
            VerticalPosition::Baseline,
            FontColor::Transparent(fg),
            display,
        );
    }
}

/// Byte length of the leading bold prefix for Bionic Reading (`0` if word shouldn't split).
#[must_use]
pub fn bionic_prefix_bytes(word: &str) -> usize {
    let mut starts = [0usize; 5];
    let mut count = 0usize;
    for (idx, ch) in word.char_indices() {
        if count == 0 && !ch.is_alphanumeric() {
            return 0;
        }
        if count < starts.len() {
            starts[count] = idx;
        }
        count += 1;
    }
    if count <= 1 {
        return 0;
    }
    let strong = if count <= 3 { 1 } else { (count / 2).min(4) };
    starts[strong]
}

/// Measure pixel width of `text` in the 12pt bold UI menu font (`helvB12_te`).
#[must_use]
pub fn measure_menu_bold_px(text: &str) -> i32 {
    let renderer =
        FontRenderer::new::<u8g2_builtin::u8g2_font_helvB12_te>().with_ignore_unknown_chars(true);
    renderer
        .get_rendered_dimensions(text, Point::zero(), VerticalPosition::Baseline)
        .map_or(0, |d| d.advance.x)
}

fn truncate_with_ellipsis(
    text: &str,
    max_px: i32,
    measure: impl Fn(&str) -> i32,
) -> alloc::string::String {
    if measure(text) <= max_px {
        return alloc::string::String::from(text);
    }
    let ellipsis_px = measure("...");
    let budget = (max_px - ellipsis_px).max(0);
    let mut out = alloc::string::String::new();
    let mut cur_px = 0;
    let mut ch_buf = [0u8; 4];
    for ch in text.chars() {
        let cw = measure(ch.encode_utf8(&mut ch_buf));
        if cur_px + cw > budget {
            break;
        }
        cur_px += cw;
        out.push(ch);
    }
    out.push_str("...");
    out
}

/// Truncate `text` with `"..."` so its rendered width in `helvB12_te` fits within `max_px`.
#[must_use]
pub fn truncate_menu_label(text: &str, max_px: i32) -> alloc::string::String {
    let renderer =
        FontRenderer::new::<u8g2_builtin::u8g2_font_helvB12_te>().with_ignore_unknown_chars(true);
    truncate_with_ellipsis(text, max_px, |s| {
        renderer
            .get_rendered_dimensions(s, Point::zero(), VerticalPosition::Baseline)
            .map_or(0, |d| d.advance.x)
    })
}

/// Truncate `text` with `"..."` so its rendered width in `helvR08_te` fits within `max_px`.
#[must_use]
pub fn truncate_status_title(text: &str, max_px: i32) -> alloc::string::String {
    let renderer =
        FontRenderer::new::<u8g2_builtin::u8g2_font_helvR08_te>().with_ignore_unknown_chars(true);
    truncate_with_ellipsis(text, max_px, |s| {
        renderer
            .get_rendered_dimensions(s, Point::zero(), VerticalPosition::Baseline)
            .map_or(0, |d| d.advance.x)
    })
}
