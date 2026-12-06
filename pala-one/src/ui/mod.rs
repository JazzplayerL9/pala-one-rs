use alloc::borrow::Cow;
use alloc::string::String;
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*, text::Text};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{U8g2TextStyle, fonts as u8g2_builtin};

pub mod library;
pub mod reader;
pub mod book_list;
pub mod upload;
pub mod statusbar;
pub mod settings;
pub mod statistics;
pub mod sleep_icon;
pub mod about;
pub mod storage_recovery;
pub mod fonts;

#[must_use]
pub const fn theme_colors(dark_mode: bool) -> (BinaryColor, BinaryColor) {
    if dark_mode {
        (BinaryColor::On, BinaryColor::Off)
    } else {
        (BinaryColor::Off, BinaryColor::On)
    }
}

#[must_use]
pub fn strip_book_extension(filename: &str) -> &str {
    if pala_core::pbt::is_book_filename(filename) {
        &filename[..filename.len() - 4]
    } else {
        filename
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_cursor_list<'a, F>(
    display: &mut HeltecDisplay,
    fg_color: BinaryColor,
    count: usize,
    cursor: usize,
    visible_rows: usize,
    x_pos: (i32, i32),
    y_geom: (i32, i32),
    mut row_label: F,
) -> Result<(), core::convert::Infallible>
where
    F: FnMut(usize) -> Cow<'a, str>,
{
    let style = U8g2TextStyle::new(u8g2_builtin::u8g2_font_helvR12_te, fg_color);
    let selected_style = U8g2TextStyle::new(u8g2_builtin::u8g2_font_helvB12_te, fg_color);
    let (cursor_x, label_x) = x_pos;
    let (y_start, row_step) = y_geom;
    let offset = cursor.saturating_sub(visible_rows.saturating_sub(1));

    for row_idx in 0..visible_rows {
        let i = offset + row_idx;
        if i >= count {
            break;
        }
        let label = row_label(i);
        let y = y_start + (row_idx as i32 * row_step);
        if i == cursor {
            Text::new(">", Point::new(cursor_x, y), selected_style.clone()).draw(display)?;
            Text::new(label.as_ref(), Point::new(label_x, y), selected_style.clone())
                .draw(display)?;
        } else {
            Text::new(label.as_ref(), Point::new(label_x, y), style.clone()).draw(display)?;
        }
    }
    Ok(())
}

pub trait Screen {
    /// Return the title of the screen to be displayed in the status bar
    fn title(&self) -> &str;

    /// Perform any initial filesystem loading right after entering the screen.
    fn init(
        &mut self,
        _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _settings: &crate::settings::DeviceSettings,
    ) {
    }

    /// Draw the screen to the display.
    fn draw(&mut self, display: &mut HeltecDisplay, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible>;
    
    /// Handle a button event and report whether a redraw or screen transition is needed.
    fn on_button(&mut self, event: crate::input::ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, stats: &mut crate::statistics::Statistics) -> ButtonAction;
}

pub enum ButtonAction {
    None,
    Redraw,
    FullRedraw,
    Switch(ScreenType),
}

pub enum ScreenType {
    Library,
    BookList,
    Reader(String),
    Upload,
    Settings,
    Statistics,
    About,
}
