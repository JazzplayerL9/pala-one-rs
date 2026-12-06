use alloc::borrow::Cow;
use alloc::string::String;
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*, text::Text};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{U8g2TextStyle, fonts as u8g2_builtin};

/// Home library menu screen.
pub mod library;
/// Book reader screen, pagination cache, overlays, and text layout engine.
pub mod reader;
/// Alphabetical book selection screen.
pub mod book_list;
/// Wi-Fi upload and Improv provisioning status screen.
pub mod upload;
/// Top status bar chrome with title and battery indicator.
pub mod statusbar;
/// Typography and system settings menu screen.
pub mod settings;
/// Lifetime reading telemetry summary screen.
pub mod statistics;
pub mod sleep_icon;
/// Firmware version and single-button gesture guide screen.
pub mod about;
/// Two-step `LittleFS` mount recovery screen.
pub mod storage_recovery;
pub(crate) mod fonts;

#[must_use]
pub(crate) const fn theme_colors(dark_mode: bool) -> (BinaryColor, BinaryColor) {
    if dark_mode {
        (BinaryColor::On, BinaryColor::Off)
    } else {
        (BinaryColor::Off, BinaryColor::On)
    }
}

#[must_use]
pub(crate) fn strip_book_extension(filename: &str) -> &str {
    if pala_core::pbt::is_book_filename(filename) {
        &filename[..filename.len() - 4]
    } else {
        filename
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_cursor_list<'a, F>(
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

/// Common lifecycle and input contract implemented by all interactive UI screens.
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

/// Refresh or navigation action returned by [`Screen::on_button`].
pub enum ButtonAction {
    /// No display update or navigation needed.
    None,
    /// Fast partial e-ink refresh of the current screen.
    Redraw,
    /// Full anti-ghosting waveform refresh of the current screen.
    FullRedraw,
    /// Transition to another [`ScreenType`].
    Switch(ScreenType),
}

/// Destination screen identifier for [`ButtonAction::Switch`].
pub enum ScreenType {
    /// Top-level Library menu.
    Library,
    /// Scrollable book browser.
    BookList,
    /// E-book reader opened on the contained filename.
    Reader(String),
    /// Wi-Fi web portal upload screen.
    Upload,
    /// Settings configuration list.
    Settings,
    /// Reading statistics summary.
    Statistics,
    /// Firmware info and controls cheat sheet.
    About,
}
