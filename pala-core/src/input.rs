//! Timestamped edge-queue click classifier matching `pala-one-firmware`.
//!
//! Decodes debounced short, double, triple, and long presses from hardware edge
//! timestamps captured in an ISR so presses occurring during slow e-ink redraws
//! are preserved with their original timing rather than coalesced or dropped.

/// Minimum quiet interval after an accepted transition before the next edge counts.
pub const DEBOUNCE_MS: u64 = 14;
/// Maximum silence after a short release before a multi-click sequence commits.
pub const MULTI_CLICK_GAP_MS: u64 = 175;
/// Maximum total duration from the first release in a multi-click sequence.
pub const MAX_SEQUENCE_MS: u64 = 550;
/// Hold threshold required to emit a long press.
pub const LONG_PRESS_MS: u64 = 850;
/// Capacity of the ISR button edge ring buffer.
pub const EDGE_QUEUE_CAPACITY: usize = 64;
/// Overflow drop count above which the queue and classifier are reset.
pub const ISR_OVERFLOW_RECOVER_THRESHOLD: u32 = 10;

/// High-level single-button gesture emitted by [`ButtonClassifier`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonEvent {
    /// No completed gesture ready yet.
    None,
    /// Single click committed after the inter-click gap elapsed.
    ShortPress,
    /// Two clicks within the multi-click window.
    DoublePress,
    /// Three clicks within the multi-click window (commits immediately on 3rd release).
    TriplePress,
    /// Hold exceeding [`LONG_PRESS_MS`].
    LongPress,
}

/// Raw timestamped electrical edge recorded by the button ISR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonEdge {
    /// `true` on press (pin low), `false` on release (pin high).
    pub pressed: bool,
    /// Monotonic timestamp in milliseconds when the edge fired.
    pub time_ms: u64,
}

/// Stateful click classifier operating over a stream of [`ButtonEdge`] samples.
pub struct ButtonClassifier {
    stable_pressed: bool,
    last_stable_change_ms: Option<u64>,
    press_start_ms: Option<u64>,
    press_armed: bool,
    last_release_ms: Option<u64>,
    first_release_ms: Option<u64>,
    click_count: u8,
    discard_wake_release: bool,
}

impl Default for ButtonClassifier {
    fn default() -> Self {
        Self::new()
    }
}

impl ButtonClassifier {
    /// Construct an idle classifier with no active press or pending clicks.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            stable_pressed: false,
            last_stable_change_ms: None,
            press_start_ms: None,
            press_armed: false,
            last_release_ms: None,
            first_release_ms: None,
            click_count: 0,
            discard_wake_release: false,
        }
    }

    /// Clear all accumulated press/click state.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Reset state while suppressing only an already-held wake/transition press release.
    pub fn discard_wake_press(&mut self, held_now: bool, now_ms: u64) {
        self.reset();
        self.stable_pressed = held_now;
        self.last_stable_change_ms = Some(now_ms);
        self.discard_wake_release = held_now;
    }

    /// Returns `true` when no physical press or pending click sequence is active.
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        !self.stable_pressed && self.click_count == 0
    }

    /// Returns the most recently accepted debounced physical button state.
    #[must_use]
    pub const fn is_pressed(&self) -> bool {
        self.stable_pressed
    }

    /// Returns `true` when at least one short release is awaiting trailing silence.
    #[must_use]
    pub const fn has_pending_clicks(&self) -> bool {
        self.click_count > 0
    }

    fn clicks_expired(&self, now_ms: u64) -> bool {
        let gap_exceeded = self
            .last_release_ms
            .is_some_and(|r| now_ms.saturating_sub(r) > MULTI_CLICK_GAP_MS);
        let seq_exceeded = self
            .first_release_ms
            .is_some_and(|r| now_ms.saturating_sub(r) > MAX_SEQUENCE_MS);
        gap_exceeded || seq_exceeded
    }

    fn commit_pending_clicks(&mut self) -> ButtonEvent {
        let ev = match self.click_count {
            0 => ButtonEvent::None,
            1 => ButtonEvent::ShortPress,
            2 => ButtonEvent::DoublePress,
            _ => ButtonEvent::TriplePress,
        };
        self.click_count = 0;
        self.first_release_ms = None;
        self.last_release_ms = None;
        ev
    }

    /// Drain buffered edges and emit at most one [`ButtonEvent`] for this poll.
    pub fn poll_edges<Peek, Pop>(
        &mut self,
        now_ms: u64,
        mut peek: Peek,
        mut pop: Pop,
    ) -> ButtonEvent
    where
        Peek: FnMut() -> Option<ButtonEdge>,
        Pop: FnMut() -> Option<ButtonEdge>,
    {
        while let Some(edge) = peek() {
            // A slow redraw must not merge gestures separated by a complete silence window.
            if self.click_count > 0
                && !self.stable_pressed
                && edge.pressed
                && self.clicks_expired(edge.time_ms)
            {
                return self.commit_pending_clicks();
            }

            let _ = pop();

            if self
                .last_stable_change_ms
                .is_some_and(|t| edge.time_ms.saturating_sub(t) <= DEBOUNCE_MS)
            {
                continue;
            }

            if self.discard_wake_release {
                if !edge.pressed {
                    self.discard_wake_release = false;
                    self.stable_pressed = false;
                    self.last_stable_change_ms = Some(edge.time_ms);
                    self.press_armed = false;
                }
                continue;
            }

            if edge.pressed == self.stable_pressed {
                continue;
            }

            let prev_pressed = self.stable_pressed;
            self.stable_pressed = edge.pressed;
            self.last_stable_change_ms = Some(edge.time_ms);

            if prev_pressed {
                let dur = if self.press_armed {
                    Some(
                        self.press_start_ms
                            .map_or(0, |s| edge.time_ms.saturating_sub(s)),
                    )
                } else {
                    None
                };
                self.press_armed = false;
                self.press_start_ms = None;

                if let Some(dur) = dur {
                    if dur >= LONG_PRESS_MS {
                        if self.click_count == 0 {
                            self.first_release_ms = None;
                            self.last_release_ms = None;
                            return ButtonEvent::LongPress;
                        }
                        // Hold following a multi-click sequence does not form a defined gesture;
                        // let pending clicks commit on their own.
                    } else {
                        self.click_count = self.click_count.saturating_add(1);
                        self.last_release_ms = Some(edge.time_ms);
                        if self.click_count == 1 {
                            self.first_release_ms = Some(edge.time_ms);
                        }
                        if self.click_count >= 3 {
                            return self.commit_pending_clicks();
                        }
                    }
                }
            } else {
                self.press_start_ms = Some(edge.time_ms);
                self.press_armed = true;
            }
        }

        // In-progress hold detection while the button remains held past LONG_PRESS_MS.
        if self.stable_pressed
            && self.press_armed
            && self
                .press_start_ms
                .is_some_and(|s| now_ms.saturating_sub(s) >= LONG_PRESS_MS)
        {
            self.press_armed = false;
            self.press_start_ms = None;
            if self.click_count == 0 {
                self.first_release_ms = None;
                self.last_release_ms = None;
                return ButtonEvent::LongPress;
            }
        }

        // Trailing-silence commit when no press is currently active.
        if self.click_count > 0 && !self.stable_pressed && self.clicks_expired(now_ms) {
            return self.commit_pending_clicks();
        }

        ButtonEvent::None
    }

    /// Reconcile against live GPIO level when the ISR queue is empty.
    pub fn reconcile_level(&mut self, physical_pressed: bool, now_ms: u64) -> ButtonEvent {
        if physical_pressed != self.stable_pressed
            && self
                .last_stable_change_ms
                .is_none_or(|t| now_ms.saturating_sub(t) > DEBOUNCE_MS)
        {
            let slot = core::cell::Cell::new(Some(ButtonEdge {
                pressed: physical_pressed,
                time_ms: now_ms,
            }));
            return self.poll_edges(now_ms, || slot.get(), || slot.take());
        }
        ButtonEvent::None
    }
}

#[cfg(test)]
mod tests {
    use super::{ButtonClassifier, ButtonEdge, ButtonEvent};
    use alloc::collections::VecDeque;

    fn poll_queue(c: &mut ButtonClassifier, q: &mut VecDeque<ButtonEdge>, now_ms: u64) -> ButtonEvent {
        let cell = core::cell::RefCell::new(q);
        c.poll_edges(
            now_ms,
            || cell.borrow().front().copied(),
            || cell.borrow_mut().pop_front(),
        )
    }

    #[test]
    fn short_press_after_silence_gap() {
        let mut c = ButtonClassifier::new();
        let mut q = VecDeque::from([
            ButtonEdge {
                pressed: true,
                time_ms: 100,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 160,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 200), ButtonEvent::None);
        assert!(c.has_pending_clicks());
        assert_eq!(poll_queue(&mut c, &mut q, 336), ButtonEvent::ShortPress);
        assert!(c.is_idle());
    }

    #[test]
    fn bounce_edges_are_rejected() {
        let mut c = ButtonClassifier::new();
        let mut q = VecDeque::from([
            ButtonEdge {
                pressed: true,
                time_ms: 1000,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 1080,
            },
            ButtonEdge {
                pressed: true,
                time_ms: 1083,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 1087,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 1090), ButtonEvent::None);
        assert_eq!(poll_queue(&mut c, &mut q, 1260), ButtonEvent::ShortPress);
    }

    #[test]
    fn click_during_slow_redraw_is_preserved() {
        let mut c = ButtonClassifier::new();
        let mut q = VecDeque::from([
            ButtonEdge {
                pressed: true,
                time_ms: 100,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 180,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 500), ButtonEvent::ShortPress);
        assert!(c.is_idle());
    }

    #[test]
    fn two_clicks_separated_by_gap_during_slow_redraw_do_not_merge() {
        let mut c = ButtonClassifier::new();
        let mut q = VecDeque::from([
            ButtonEdge {
                pressed: true,
                time_ms: 100,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 160,
            },
            ButtonEdge {
                pressed: true,
                time_ms: 600,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 660,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 1500), ButtonEvent::ShortPress);
        assert_eq!(poll_queue(&mut c, &mut q, 1500), ButtonEvent::ShortPress);
        assert!(q.is_empty());
        assert!(c.is_idle());
    }

    #[test]
    fn double_press_within_gap() {
        let mut c = ButtonClassifier::new();
        let mut q = VecDeque::from([
            ButtonEdge {
                pressed: true,
                time_ms: 100,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 160,
            },
            ButtonEdge {
                pressed: true,
                time_ms: 250,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 310,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 320), ButtonEvent::None);
        assert_eq!(poll_queue(&mut c, &mut q, 500), ButtonEvent::DoublePress);
    }

    #[test]
    fn triple_press_commits_immediately_on_third_release() {
        let mut c = ButtonClassifier::new();
        let mut q = VecDeque::from([
            ButtonEdge {
                pressed: true,
                time_ms: 100,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 150,
            },
            ButtonEdge {
                pressed: true,
                time_ms: 220,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 270,
            },
            ButtonEdge {
                pressed: true,
                time_ms: 340,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 390,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 395), ButtonEvent::TriplePress);
        assert!(c.is_idle());
    }

    #[test]
    fn long_press_fires_while_held_and_ignores_release() {
        let mut c = ButtonClassifier::new();
        let mut q = VecDeque::from([ButtonEdge {
            pressed: true,
            time_ms: 100,
        }]);
        assert_eq!(poll_queue(&mut c, &mut q, 500), ButtonEvent::None);
        assert_eq!(poll_queue(&mut c, &mut q, 960), ButtonEvent::LongPress);
        q.push_back(ButtonEdge {
            pressed: false,
            time_ms: 1100,
        });
        assert_eq!(poll_queue(&mut c, &mut q, 1300), ButtonEvent::None);
        assert!(c.is_idle());
    }

    #[test]
    fn discard_wake_press_drops_only_held_release() {
        let mut c = ButtonClassifier::new();
        c.discard_wake_press(true, 10);
        let mut q = VecDeque::from([
            ButtonEdge {
                pressed: false,
                time_ms: 80,
            },
            ButtonEdge {
                pressed: true,
                time_ms: 200,
            },
            ButtonEdge {
                pressed: false,
                time_ms: 260,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 280), ButtonEvent::None);
        assert_eq!(poll_queue(&mut c, &mut q, 460), ButtonEvent::ShortPress);
    }

    #[test]
    fn discard_wake_press_ignores_bounce_within_debounce_window() {
        let mut c = ButtonClassifier::new();
        c.discard_wake_press(true, 10);
        let mut q = VecDeque::from([
            // Brief contact bounce on wake press within DEBOUNCE_MS must not disarm discard_wake_release
            ButtonEdge {
                pressed: false,
                time_ms: 15,
            },
            ButtonEdge {
                pressed: true,
                time_ms: 18,
            },
            // Real release later should be discarded cleanly without firing ShortPress
            ButtonEdge {
                pressed: false,
                time_ms: 80,
            },
        ]);
        assert_eq!(poll_queue(&mut c, &mut q, 100), ButtonEvent::None);
        assert_eq!(poll_queue(&mut c, &mut q, 300), ButtonEvent::None);
        assert!(c.is_idle());
    }

    #[test]
    fn click_then_hold_matches_between_live_and_queued_paths() {
        // Path A: live hold polled across LONG_PRESS_MS before release
        let mut c_live = ButtonClassifier::new();
        let mut q_live = VecDeque::from([
            ButtonEdge { pressed: true, time_ms: 100 },
            ButtonEdge { pressed: false, time_ms: 150 },
            ButtonEdge { pressed: true, time_ms: 220 },
        ]);
        assert_eq!(poll_queue(&mut c_live, &mut q_live, 250), ButtonEvent::None);
        assert_eq!(poll_queue(&mut c_live, &mut q_live, 1150), ButtonEvent::None);
        q_live.push_back(ButtonEdge { pressed: false, time_ms: 1200 });
        assert_eq!(poll_queue(&mut c_live, &mut q_live, 1210), ButtonEvent::ShortPress);
        assert!(c_live.is_idle());

        // Path B: queued release polled after LONG_PRESS_MS
        let mut c_queued = ButtonClassifier::new();
        let mut q_queued = VecDeque::from([
            ButtonEdge { pressed: true, time_ms: 100 },
            ButtonEdge { pressed: false, time_ms: 150 },
            ButtonEdge { pressed: true, time_ms: 220 },
            ButtonEdge { pressed: false, time_ms: 1200 },
        ]);
        assert_eq!(poll_queue(&mut c_queued, &mut q_queued, 1210), ButtonEvent::ShortPress);
        assert!(c_queued.is_idle());
    }
}
