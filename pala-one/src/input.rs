//! Interrupt-driven single-button frontend for the Pala One E-Reader.
//!
//! Captures timestamped GPIO0 edges in an IRAM ISR ring buffer so clicks that
//! arrive during slow e-ink redraws are preserved accurately and classified by
//! [`pala_core::input::ButtonClassifier`].

use core::cell::RefCell;
use core::task::{Poll, Waker};

use critical_section::Mutex;
use esp_hal::time::Instant;
pub use pala_core::input::ButtonEvent;
use pala_core::input::{
    ButtonClassifier, ButtonEdge, EDGE_QUEUE_CAPACITY, ISR_OVERFLOW_RECOVER_THRESHOLD,
};

struct EdgeQueue {
    edges: [ButtonEdge; EDGE_QUEUE_CAPACITY],
    head: usize,
    tail: usize,
    isr_drop_count: u32,
    waker: Option<Waker>,
}

impl EdgeQueue {
    const fn new() -> Self {
        Self {
            edges: [ButtonEdge {
                pressed: false,
                time_ms: 0,
            }; EDGE_QUEUE_CAPACITY],
            head: 0,
            tail: 0,
            isr_drop_count: 0,
            waker: None,
        }
    }
}

static EDGE_QUEUE: Mutex<RefCell<EdgeQueue>> = Mutex::new(RefCell::new(EdgeQueue::new()));

#[esp_hal::ram]
fn push_isr_edge(pressed: bool, time_ms: u64) -> Option<Waker> {
    critical_section::with(|cs| {
        let mut q = EDGE_QUEUE.borrow_ref_mut(cs);
        let next = (q.head + 1) % EDGE_QUEUE_CAPACITY;
        if next == q.tail {
            q.isr_drop_count = q.isr_drop_count.saturating_add(1);
            return q.waker.take();
        }
        let head = q.head;
        q.edges[head] = ButtonEdge { pressed, time_ms };
        q.head = next;
        q.waker.take()
    })
}

#[esp_hal::handler]
fn gpio0_isr() {
    let gpio = esp_hal::peripherals::GPIO::regs();
    if (gpio.status().read().bits() & 1) == 0 {
        return;
    }
    gpio.status_w1tc().write(|w| unsafe { w.bits(1) });
    let pressed = (gpio.in_().read().bits() & 1) == 0;
    let time_ms = Instant::now().duration_since_epoch().as_millis();
    if let Some(waker) = push_isr_edge(pressed, time_ms) {
        waker.wake();
    }
}

/// Attach the GPIO0 `AnyEdge` interrupt handler at the very start of boot before board/Vext init.
///
/// Clears RTC GPIO0 mux isolation, enables the internal pull-up, attaches `gpio0_isr`,
/// and returns `true` if the button is currently physically pressed (`LOW`).
#[must_use]
pub fn install_early_button_interrupt(
    io_mux: esp_hal::peripherals::IO_MUX<'_>,
    gpio0: esp_hal::peripherals::GPIO0<'_>,
) -> bool {
    use esp_hal::gpio::{Event, Input, InputConfig, Io, Pull};
    use esp_hal::peripherals::{RTC_IO, SENS};

    SENS::regs()
        .sar_peri_clk_gate_conf()
        .modify(|_, w| w.iomux_clk_en().set_bit());
    RTC_IO::regs()
        .touch_pad(0)
        .modify(|_, w| w.mux_sel().clear_bit().rde().clear_bit().rue().set_bit());

    let mut button = Input::new(gpio0, InputConfig::default().with_pull(Pull::Up));
    let mut io = Io::new(io_mux);
    io.set_interrupt_handler(gpio0_isr);
    clear_edge_queue();
    button.clear_interrupt();
    button.listen(Event::AnyEdge);
    button.is_low()
}

/// Re-enable `AnyEdge` interrupts on `board.button` after `HeltecWirelessPaper::new` without
/// clearing edges already captured during early boot.
pub fn re_enable_button_interrupt(button: &mut esp_hal::gpio::Input<'_>) {
    button.listen(esp_hal::gpio::Event::AnyEdge);
}

/// Suspend the current async task until the `GPIO0` ISR pushes a new button edge.
pub async fn wait_for_button_edge() {
    core::future::poll_fn(|cx| {
        critical_section::with(|cs| {
            let mut q = EDGE_QUEUE.borrow_ref_mut(cs);
            if q.head == q.tail {
                q.waker = Some(cx.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
    })
    .await;
}

/// Discard all buffered ISR edges and reset the overflow drop counter.
fn clear_edge_queue() {
    critical_section::with(|cs| {
        let mut q = EDGE_QUEUE.borrow_ref_mut(cs);
        q.head = 0;
        q.tail = 0;
        q.isr_drop_count = 0;
    });
}

/// Returns `true` when at least one unconsumed edge is sitting in the ISR queue.
#[must_use]
fn has_queued_edges() -> bool {
    critical_section::with(|cs| {
        let q = EDGE_QUEUE.borrow_ref(cs);
        q.head != q.tail
    })
}

fn peek_edge() -> Option<ButtonEdge> {
    critical_section::with(|cs| {
        let q = EDGE_QUEUE.borrow_ref(cs);
        if q.head == q.tail {
            None
        } else {
            Some(q.edges[q.tail])
        }
    })
}

fn pop_edge() -> Option<ButtonEdge> {
    critical_section::with(|cs| {
        let mut q = EDGE_QUEUE.borrow_ref_mut(cs);
        if q.head == q.tail {
            None
        } else {
            let edge = q.edges[q.tail];
            q.tail = (q.tail + 1) % EDGE_QUEUE_CAPACITY;
            Some(edge)
        }
    })
}

fn check_overflow_and_reset() -> bool {
    critical_section::with(|cs| {
        let mut q = EDGE_QUEUE.borrow_ref_mut(cs);
        if q.isr_drop_count > ISR_OVERFLOW_RECOVER_THRESHOLD {
            q.head = 0;
            q.tail = 0;
            q.isr_drop_count = 0;
            true
        } else {
            false
        }
    })
}

/// Stateful button input consumer wrapping [`ButtonClassifier`] and the ISR queue.
pub struct ButtonState {
    classifier: ButtonClassifier,
}

impl Default for ButtonState {
    fn default() -> Self {
        Self::new()
    }
}

impl ButtonState {
    /// Construct a fresh button state machine backed by the global ISR edge queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            classifier: ButtonClassifier::new(),
        }
    }

    /// Clear buffered edges and reset classifier state.
    pub fn reset(&mut self) {
        clear_edge_queue();
        self.classifier.reset();
    }

    /// Suppress an already-held wake/transition press while clearing buffered edges.
    pub fn discard_wake_press(&mut self, held_now: bool) {
        clear_edge_queue();
        let now_ms = Instant::now().duration_since_epoch().as_millis();
        self.classifier.discard_wake_press(held_now, now_ms);
    }

    /// Suppress only the initial held wake press while keeping any subsequent queued edges.
    pub fn discard_wake_release_keep_queue(&mut self, held_on_attach: bool) {
        self.classifier.discard_wake_press(held_on_attach, 0);
    }

    /// Returns `true` when no press is active, no click sequence is pending, and the ISR queue is empty.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.classifier.is_idle() && !has_queued_edges()
    }

    /// Returns `true` when the debounced button state is pressed.
    #[must_use]
    pub const fn is_pressed(&self) -> bool {
        self.classifier.is_pressed()
    }

    /// Poll buffered ISR edges (or reconcile physical level if empty) and emit one gesture.
    pub fn poll(&mut self, physical_pressed: bool) -> ButtonEvent {
        if check_overflow_and_reset() {
            self.classifier.reset();
            return ButtonEvent::None;
        }
        let now_ms = Instant::now().duration_since_epoch().as_millis();
        let ev = self.classifier.poll_edges(now_ms, peek_edge, pop_edge);
        if ev == ButtonEvent::None && !has_queued_edges() {
            return self.classifier.reconcile_level(physical_pressed, now_ms);
        }
        ev
    }
}
