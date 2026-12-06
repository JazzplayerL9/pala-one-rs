use crate::settings::DeviceSettings;
use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;
use embedded_graphics::{
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
};
use heltec_wireless_paper::HeltecDisplay;

use super::{ButtonAction, Screen, ScreenType, draw_cursor_list, theme_colors};

const SETTINGS_COUNT: usize = 14;
const VISIBLE_ROWS: usize = 5;

/// Interactive list screen for cycling persistent typography and device settings.
pub struct SettingsScreen {
    cursor: usize,
    settings: DeviceSettings,
}

impl SettingsScreen {
    /// Construct a [`SettingsScreen`] initialized from `settings`.
    #[must_use]
    pub fn new(settings: DeviceSettings) -> Self {
        Self {
            cursor: 0,
            settings,
        }
    }

    /// Return the modified [`DeviceSettings`] snapshot.
    #[must_use]
    pub fn current_settings(&self) -> DeviceSettings {
        self.settings
    }

    fn format_row(&self, idx: usize) -> String {
        let on_off = |v: bool| if v { "On" } else { "Off" };
        match idx {
            0 => {
                let font_str = match self.settings.font_size {
                    0 => "8pt",
                    1 => "10pt",
                    2 => "12pt",
                    _ => "14pt",
                };
                format!("Font Size: {font_str}")
            }
            1 => {
                let family_str = if self.settings.font_family == 1 {
                    "OpenDyslexic"
                } else {
                    "Helvetica"
                };
                format!("Font: {family_str}")
            }
            2 => format!("Line Gap: +{}px", self.settings.line_spacing),
            3 => format!("Half Para Gap: {}", on_off(self.settings.half_para_gaps)),
            4 => format!("Bionic Text: {}", on_off(self.settings.bionic_reading)),
            5 => {
                let mode = match self.settings.status_bar_mode {
                    0 => "Full",
                    1 => "Minimal",
                    _ => "Hidden",
                };
                format!("Status Bar: {mode}")
            }
            6 => format!("Dark Mode: {}", on_off(self.settings.dark_mode)),
            7 => {
                let margin_str = match self.settings.margins {
                    0 => "Narrow",
                    1 => "Normal",
                    _ => "Wide",
                };
                format!("Margins: {margin_str}")
            }
            8 => match self.settings.sleep_timeout {
                0 => String::from("Sleep Timer: Never"),
                x => format!("Sleep Timer: {x} min"),
            },
            9 => format!(
                "Sleep View: {}",
                if self.settings.keep_page_on_sleep {
                    "Keep Page"
                } else {
                    "Screensaver"
                }
            ),
            10 => match self.settings.full_refresh_every {
                0 => String::from("Full Refresh: Off"),
                x => format!("Full Refresh: {x} pg"),
            },
            11 => format!(
                "Rotation: {}",
                if self.settings.rotate_180 {
                    "180 deg"
                } else {
                    "Normal"
                }
            ),
            12 => format!("Para Indent: {}", on_off(self.settings.para_indent)),
            _ => format!("Justify Text: {}", on_off(self.settings.justify)),
        }
    }

    /// Advance cursor to the next setting row.
    pub fn handle_short_press(&mut self) {
        self.cursor = (self.cursor + 1) % SETTINGS_COUNT;
    }

    /// Cycle or toggle the currently highlighted setting value.
    pub fn handle_double_press(&mut self) {
        match self.cursor {
            0 => {
                self.settings.font_size = (self.settings.font_size + 1) % 4;
            }
            1 => {
                self.settings.font_family = (self.settings.font_family + 1) % 2;
            }
            2 => {
                self.settings.line_spacing = (self.settings.line_spacing + 1) % 4;
            }
            3 => {
                self.settings.half_para_gaps = !self.settings.half_para_gaps;
            }
            4 => {
                self.settings.bionic_reading = !self.settings.bionic_reading;
            }
            5 => {
                self.settings.status_bar_mode = (self.settings.status_bar_mode + 1) % 3;
            }
            6 => {
                self.settings.dark_mode = !self.settings.dark_mode;
            }
            7 => {
                self.settings.margins = (self.settings.margins + 1) % 3;
            }
            8 => {
                let timeouts = [1, 2, 5, 15, 30, 0];
                let current_idx = timeouts
                    .iter()
                    .position(|&x| x == self.settings.sleep_timeout)
                    .unwrap_or(1);
                self.settings.sleep_timeout = timeouts[(current_idx + 1) % timeouts.len()];
            }
            9 => {
                self.settings.keep_page_on_sleep = !self.settings.keep_page_on_sleep;
            }
            10 => {
                let cadences = [10, 20, 50, 0];
                let idx = cadences
                    .iter()
                    .position(|&x| x == self.settings.full_refresh_every)
                    .unwrap_or(1);
                self.settings.full_refresh_every = cadences[(idx + 1) % cadences.len()];
            }
            11 => {
                self.settings.rotate_180 = !self.settings.rotate_180;
            }
            12 => {
                self.settings.para_indent = !self.settings.para_indent;
            }
            13 => {
                self.settings.justify = !self.settings.justify;
            }
            _ => {}
        }
    }
}

impl Screen for SettingsScreen {
    fn title(&self) -> &'static str {
        "Settings"
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _settings: &crate::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        let (bg_color, fg_color) = theme_colors(self.settings.dark_mode);
        display.clear_buffer(bg_color);

        let offset = self.cursor.saturating_sub(VISIBLE_ROWS - 1);
        draw_cursor_list(
            display,
            fg_color,
            SETTINGS_COUNT,
            self.cursor,
            VISIBLE_ROWS,
            (4, 14),
            (34, 19),
            |i| Cow::Owned(self.format_row(i)),
        )?;

        // Scrollbar thumb on far right
        let track_y = 20;
        let track_h = 96;
        let thumb_h = (track_h * VISIBLE_ROWS as i32) / SETTINGS_COUNT as i32;
        let max_offset = SETTINGS_COUNT - VISIBLE_ROWS;
        let thumb_y = track_y + ((track_h - thumb_h) * offset as i32) / max_offset as i32;
        Rectangle::new(Point::new(247, thumb_y), Size::new(2, thumb_h as u32))
            .into_styled(PrimitiveStyle::with_fill(fg_color))
            .draw(display)?;

        Ok(())
    }

    fn on_button(
        &mut self,
        event: crate::input::ButtonEvent,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _stats: &mut crate::statistics::Statistics,
    ) -> ButtonAction {
        match event {
            crate::input::ButtonEvent::ShortPress => {
                self.handle_short_press();
                ButtonAction::Redraw
            }
            crate::input::ButtonEvent::DoublePress => {
                self.handle_double_press();
                ButtonAction::Redraw
            }
            crate::input::ButtonEvent::TriplePress => {
                crate::settings::save_settings(&self.settings, fs);
                ButtonAction::Switch(ScreenType::Library)
            }
            _ => ButtonAction::None,
        }
    }
}
