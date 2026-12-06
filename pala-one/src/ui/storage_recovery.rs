use crate::input::ButtonEvent;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{fonts, U8g2TextStyle};

/// User decision returned from [`StorageRecoveryScreen::on_button`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Re-attempt `Filesystem::mount` without modifying flash.
    Retry,
    /// Confirmed destructive format of the `LittleFS` volume.
    Erase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecoveryStep {
    Menu,
    ConfirmErase,
}

/// Interactive two-step recovery UI shown when `LittleFS` fails to mount at boot.
pub struct StorageRecoveryScreen {
    step: RecoveryStep,
    cursor: usize,
    /// Optional status feedback message shown below the title on retry failure.
    pub status_msg: Option<&'static str>,
}

impl Default for StorageRecoveryScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageRecoveryScreen {
    /// Construct a fresh recovery menu defaulting to `"Try Again"`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            step: RecoveryStep::Menu,
            cursor: 0,
            status_msg: None,
        }
    }

    /// Render the recovery prompt or destructive-erase confirmation screen.
    pub fn draw(&self, display: &mut HeltecDisplay) -> Result<(), core::convert::Infallible> {
        let bg = BinaryColor::Off;
        let fg = BinaryColor::On;
        display.clear_buffer(bg);

        let title_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg);
        let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg);
        let selected_style = U8g2TextStyle::new(fonts::u8g2_font_helvB12_te, fg);

        match self.step {
            RecoveryStep::Menu => {
                Text::new("Storage Mount Failed", Point::new(10, 34), title_style).draw(display)?;
                if let Some(msg) = self.status_msg {
                    Text::new(msg, Point::new(10, 52), style.clone()).draw(display)?;
                } else {
                    Text::new("Books are preserved.", Point::new(10, 52), style.clone()).draw(display)?;
                }

                let items = ["Try Again", "Erase Storage"];
                for (i, item) in items.iter().enumerate() {
                    let y = 76 + (i as i32 * 20);
                    if i == self.cursor {
                        Text::new(">", Point::new(10, y), selected_style.clone()).draw(display)?;
                        Text::new(item, Point::new(22, y), selected_style.clone()).draw(display)?;
                    } else {
                        Text::new(item, Point::new(22, y), style.clone()).draw(display)?;
                    }
                }
            }
            RecoveryStep::ConfirmErase => {
                Text::new("ERASE ALL BOOKS?", Point::new(10, 34), title_style).draw(display)?;
                Text::new("Hold button to confirm.", Point::new(10, 52), style.clone()).draw(display)?;

                let items = ["Cancel", "Erase Everything"];
                for (i, item) in items.iter().enumerate() {
                    let y = 76 + (i as i32 * 20);
                    if i == self.cursor {
                        Text::new(">", Point::new(10, y), selected_style.clone()).draw(display)?;
                        Text::new(item, Point::new(22, y), selected_style.clone()).draw(display)?;
                    } else {
                        Text::new(item, Point::new(22, y), style.clone()).draw(display)?;
                    }
                }
            }
        }

        Ok(())
    }

    /// Handle button presses and emit `Some(RecoveryAction)` once confirmed.
    pub fn on_button(&mut self, event: ButtonEvent) -> Option<RecoveryAction> {
        match self.step {
            RecoveryStep::Menu => match event {
                ButtonEvent::ShortPress => {
                    self.cursor = (self.cursor + 1) % 2;
                    None
                }
                ButtonEvent::DoublePress => if self.cursor == 0 { Some(RecoveryAction::Retry) } else {
                    self.step = RecoveryStep::ConfirmErase;
                    self.cursor = 0; // Default to Cancel
                    None
                },
                _ => None,
            },
            RecoveryStep::ConfirmErase => match event {
                ButtonEvent::ShortPress => {
                    self.cursor = (self.cursor + 1) % 2;
                    None
                }
                ButtonEvent::DoublePress if self.cursor == 0 => {
                    self.step = RecoveryStep::Menu;
                    self.cursor = 0;
                    None
                }
                ButtonEvent::TriplePress => {
                    self.step = RecoveryStep::Menu;
                    self.cursor = 0;
                    None
                }
                ButtonEvent::LongPress if self.cursor == 1 => Some(RecoveryAction::Erase),
                _ => None,
            },
        }
    }
}
