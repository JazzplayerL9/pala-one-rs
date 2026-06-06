#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use esp_backtrace as _;
use esp_hal::clock::CpuClock;
use esp_hal::main;
use esp_hal::time::{Duration, Instant};
use log::info;

extern crate alloc;

// This creates a default app-descriptor required by the esp-idf bootloader.
esp_bootloader_esp_idf::esp_app_desc!();

use heltec_wireless_paper::HeltecWirelessPaper;
use heltec_wireless_paper::embedded_graphics::{
    mono_font::{ascii::FONT_8X13, MonoTextStyle},
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::Text,
    pixelcolor::BinaryColor,
};

#[allow(
    clippy::large_stack_frames,
    reason = "it's not unusual to allocate larger buffers etc. in main"
)]
#[main]
fn main() -> ! {
    esp_println::logger::init_logger_from_env();
    info!("Initializing Board Support Package...");

    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);

    esp_alloc::heap_allocator!(size: 73744);

    let mut board = HeltecWirelessPaper::new(peripherals, heltec_wireless_paper::BoardRevision::V1_1);

    info!("Drawing to screen buffer...");
    // Clear screen buffer to white
    board.display.clear_buffer(BinaryColor::Off);

    // Draw a neat border rectangle around the screen
    Rectangle::new(Point::new(0, 0), Size::new(250, 122))
        .into_styled(PrimitiveStyle::with_stroke(BinaryColor::On, 2))
        .draw(&mut board.display)
        .unwrap();

    // Draw some text
    let style = MonoTextStyle::new(&FONT_8X13, BinaryColor::On);
    
    Text::new("Heltec Wireless Paper", Point::new(15, 35), style)
        .draw(&mut board.display)
        .unwrap();

    Text::new("Rust BSP v1.2 (no_std)", Point::new(15, 60), style)
        .draw(&mut board.display)
        .unwrap();

    Text::new("Hello World!", Point::new(15, 85), style)
        .draw(&mut board.display)
        .unwrap();

    info!("Updating and displaying frame on E-ink screen...");
    board.display.refresh().unwrap();

    info!("Display refresh done! Entering idle loop.");

    loop {
        info!("Ping!");
        let delay_start = Instant::now();
        while delay_start.elapsed() < Duration::from_millis(5000) {}
    }
}
