//! Single-button gesture decoder for the Pala One E-Reader.
//!
//! Classifies active-low GPIO button presses into [`ButtonEvent::ShortPress`],
//! [`ButtonEvent::DoublePress`], [`ButtonEvent::TriplePress`] (using a 400 ms
//! inter-click window), and [`ButtonEvent::LongPress`] (held > 800 ms).

use esp_hal::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonEvent {
    None,
    ShortPress,
    DoublePress,
    TriplePress,
    LongPress,
}

pub struct ButtonState {
    last_press_time: Option<Instant>,
    last_release_time: Option<Instant>,
    is_pressed: bool,
    click_count: u8,
    long_press_fired: bool,
}

impl Default for ButtonState {
    fn default() -> Self {
        Self::new()
    }
}

impl ButtonState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            last_press_time: None,
            last_release_time: None,
            is_pressed: false,
            click_count: 0,
            long_press_fired: false,
        }
    }

    /// Update the button state and return any generated event.
    /// `current_level` should be `true` if the button is physically pressed (e.g., LOW for pull-up).
    pub fn update(&mut self, current_level: bool) -> ButtonEvent {
        let now = Instant::now();
        let mut event = ButtonEvent::None;

        if current_level && !self.is_pressed {
            // Button just pressed
            self.is_pressed = true;
            self.long_press_fired = false;
            self.last_press_time = Some(now);

            if let Some(release) = self.last_release_time {
                if now - release < Duration::from_millis(400) {
                    self.click_count += 1;
                } else {
                    self.click_count = 1;
                }
            } else {
                self.click_count = 1;
            }
            
        } else if !current_level && self.is_pressed {
            // Button just released
            self.is_pressed = false;
            self.last_release_time = Some(now);
            
            // If we fired a long press, clear the click count so we don't trigger anything else
            if self.long_press_fired {
                self.click_count = 0;
            }
        }

        // While pressed, check for long press
        if self.is_pressed && !self.long_press_fired
            && let Some(press) = self.last_press_time
                && now - press > Duration::from_millis(800) {
                    self.long_press_fired = true;
                    self.click_count = 0;
                    return ButtonEvent::LongPress;
                }

        // Check if click timeout occurred
        if !self.is_pressed && self.click_count > 0
            && let Some(release) = self.last_release_time
                && now - release >= Duration::from_millis(400) {
                    event = match self.click_count {
                        1 => ButtonEvent::ShortPress,
                        2 => ButtonEvent::DoublePress,
                        _ => ButtonEvent::TriplePress,
                    };
                    self.click_count = 0;
                }

        event
    }
}
