//! Single-button gesture decoder for the Pala One E-Reader.
//!
//! Matches `pala-one-firmware` click timings: 14 ms debounce, 175 ms inter-click
//! silence gap, 550 ms max multi-click sequence duration, and 850 ms long press.

use esp_hal::time::{Duration, Instant};

const DEBOUNCE_WINDOW: Duration = Duration::from_millis(14);
const MULTI_CLICK_GAP: Duration = Duration::from_millis(175);
const MAX_SEQUENCE_DURATION: Duration = Duration::from_millis(550);
const LONG_PRESS_DURATION: Duration = Duration::from_millis(850);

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
    first_release_time: Option<Instant>,
    last_edge_time: Option<Instant>,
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
            first_release_time: None,
            last_edge_time: None,
            is_pressed: false,
            click_count: 0,
            long_press_fired: false,
        }
    }

    /// Returns `true` when no press is active and no multi-click sequence is pending.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        !self.is_pressed && self.click_count == 0
    }

    /// Clear idle edge/release timestamps before light sleep (`SYSTIMER` pauses during light sleep).
    pub fn reset_idle_timers(&mut self) {
        if self.is_idle() {
            self.last_edge_time = None;
            self.last_release_time = None;
            self.first_release_time = None;
        }
    }

    /// Update the button state and return any generated event.
    /// `current_level` should be `true` if the button is physically pressed (e.g., LOW for pull-up).
    pub fn update(&mut self, current_level: bool) -> ButtonEvent {
        let now = Instant::now();
        let mut event = ButtonEvent::None;

        let debounced = self
            .last_edge_time
            .is_none_or(|t| now - t > DEBOUNCE_WINDOW);

        if debounced && current_level && !self.is_pressed {
            // Button just pressed
            self.is_pressed = true;
            self.long_press_fired = false;
            self.last_press_time = Some(now);
            self.last_edge_time = Some(now);

            if let Some(release) = self.last_release_time {
                if now - release <= MULTI_CLICK_GAP {
                    self.click_count += 1;
                } else {
                    self.click_count = 1;
                    self.first_release_time = None;
                }
            } else {
                self.click_count = 1;
                self.first_release_time = None;
            }
        } else if debounced && !current_level && self.is_pressed {
            // Button just released
            self.is_pressed = false;
            self.last_release_time = Some(now);
            self.last_edge_time = Some(now);
            if self.click_count == 1 && self.first_release_time.is_none() {
                self.first_release_time = Some(now);
            }

            // If we fired a long press, clear the click count so we don't trigger anything else
            if self.long_press_fired {
                self.click_count = 0;
                self.first_release_time = None;
            }
        }

        // While pressed, check for long press
        if self.is_pressed
            && !self.long_press_fired
            && let Some(press) = self.last_press_time
            && now - press > LONG_PRESS_DURATION
        {
            self.long_press_fired = true;
            self.click_count = 0;
            self.first_release_time = None;
            return ButtonEvent::LongPress;
        }

        // Check if click gap or max sequence duration elapsed
        if !self.is_pressed && self.click_count > 0 {
            let gap_elapsed = self
                .last_release_time
                .is_some_and(|r| now - r > MULTI_CLICK_GAP);
            let seq_elapsed = self
                .first_release_time
                .is_some_and(|r| now - r > MAX_SEQUENCE_DURATION);
            if gap_elapsed || seq_elapsed {
                event = match self.click_count {
                    1 => ButtonEvent::ShortPress,
                    2 => ButtonEvent::DoublePress,
                    _ => ButtonEvent::TriplePress,
                };
                self.click_count = 0;
                self.first_release_time = None;
                self.last_release_time = None;
            }
        }

        event
    }
}
