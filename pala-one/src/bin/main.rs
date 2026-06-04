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
use alloc::format;
use esp_hal::analog::adc::{Adc, AdcConfig, Attenuation};
use log::info;

extern crate alloc;
extern crate esp_alloc;
extern crate esp_rtos;

esp_bootloader_esp_idf::esp_app_desc!();


use heltec_wireless_paper::{HeltecWirelessPaper, HeltecDisplay};
use embedded_graphics::prelude::*;

use pala_one::input::{ButtonState, ButtonEvent};
use pala_one::ui::{Screen, ScreenType};
use pala_one::ui::library::LibraryScreen;
use pala_one::ui::book_list::BookListScreen;
use pala_one::ui::reader::ReaderScreen;
use pala_one::ui::upload::UploadScreen;
use pala_one::storage::PalaStorage;
use littlefs2::fs::{Filesystem, Allocation};

enum ActiveScreen {
    Library(LibraryScreen),
    BookList(BookListScreen),
    Reader(ReaderScreen),
    Upload(UploadScreen),
}

impl Screen for ActiveScreen {
    fn draw(&mut self, display: &mut heltec_wireless_paper::HeltecDisplay, fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>) -> Result<(), core::convert::Infallible> {
        match self {
            ActiveScreen::Library(screen) => screen.draw(display, fs),
            ActiveScreen::BookList(screen) => screen.draw(display, fs),
            ActiveScreen::Reader(screen) => screen.draw(display, fs),
            ActiveScreen::Upload(screen) => screen.draw(display, fs),
        }
    }

    fn title(&self) -> &str {
        match self {
            ActiveScreen::Library(screen) => screen.title(),
            ActiveScreen::BookList(screen) => screen.title(),
            ActiveScreen::Reader(screen) => screen.title(),
            ActiveScreen::Upload(screen) => screen.title(),
        }
    }

    fn on_button(&mut self, event: ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>) -> Option<ScreenType> {
        match self {
            ActiveScreen::Library(s) => s.on_button(event, fs),
            ActiveScreen::BookList(s) => s.on_button(event, fs),
            ActiveScreen::Reader(s) => s.on_button(event, fs),
            ActiveScreen::Upload(s) => s.on_button(event, fs),
        }
    }
}

#[allow(clippy::large_stack_frames)]
#[main]
fn main() -> ! {
    esp_println::logger::init_logger_from_env();
    info!("Starting Pala One firmware...");

    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    esp_alloc::heap_allocator!(size: 120 * 1024);

    let mut board = HeltecWirelessPaper::new(peripherals);
    
    // Mount the internal filesystem
    info!("Mounting internal SPIFFS/LittleFS partition...");
    let mut storage = PalaStorage::new();
    let mut alloc = Allocation::new();
    let mut fs = match Filesystem::mount(&mut alloc, &mut storage) {
        Ok(fs) => {
            info!("Successfully mounted internal LittleFS filesystem!");
            fs
        }
        Err(e) => {
            info!("Failed to mount filesystem. Formatting... (Error: {:?})", e);
            Filesystem::format(&mut storage).expect("Failed to format filesystem");
            Filesystem::mount(&mut alloc, &mut storage).expect("Failed to mount after formatting")
        }
    };
    info!("LittleFS is ready.");

    // WiFi WebManager will be instantiated dynamically
    // let wifi = unsafe { esp_hal::peripherals::WIFI::steal() };
    
    let timg0 = esp_hal::timer::timg::TimerGroup::new(unsafe { esp_hal::peripherals::TIMG0::steal() });
    let software_interrupt = esp_hal::interrupt::software::SoftwareInterruptControl::new(unsafe { esp_hal::peripherals::SW_INTERRUPT::steal() });
    esp_rtos::start(timg0.timer0, software_interrupt.software_interrupt0);
    
    static mut SOCKET_SET_ENTRIES: [smoltcp::iface::SocketStorage<'static>; 3] = [smoltcp::iface::SocketStorage::EMPTY; 3];
    let mut web_manager: Option<pala_one::web::WebManager> = None;

    let mut button_state = ButtonState::new();
    let mut current_screen = ActiveScreen::Library(LibraryScreen::new());
    let mut needs_redraw = true;

    // Initialize ADC
    let mut adc_config = AdcConfig::new();
    let mut battery_pin = adc_config.enable_pin(board.battery_adc, Attenuation::_11dB);
    let mut adc = Adc::new(board.adc2, adc_config);

    // Initial clear
    board.display.clear_buffer(embedded_graphics::pixelcolor::BinaryColor::Off);
    board.display.refresh().unwrap();

    let mut is_locked = false;

    let start_time = Instant::now();

    loop {
        // Poll WiFi / Web Server only if we are on the Upload Screen
        if let Some(wm) = &mut web_manager {
            wm.poll(start_time.elapsed().as_millis().into(), &mut fs);
        }

        // Read button (pull-up means LOW is pressed)
        let is_pressed = board.button.is_low();
        let event = button_state.update(is_pressed);

        if event != ButtonEvent::None {
            info!("Button Event: {:?}", event);

            if event == ButtonEvent::LongPress {
                is_locked = !is_locked;
                if is_locked {
                    info!("Screen locked");
                    // Draw lock screen
                    board.display.clear(embedded_graphics::pixelcolor::BinaryColor::On).unwrap();
                    let style = embedded_graphics::mono_font::MonoTextStyleBuilder::new()
                        .font(&profont::PROFONT_24_POINT)
                        .text_color(embedded_graphics::pixelcolor::BinaryColor::Off)
                        .background_color(embedded_graphics::pixelcolor::BinaryColor::On)
                        .build();
                    embedded_graphics::text::Text::with_alignment(
                        "LOCKED",
                        embedded_graphics::geometry::Point::new(148, 64),
                        style,
                        embedded_graphics::text::Alignment::Center,
                    ).draw(&mut board.display).unwrap();
                    board.display.refresh_fast().unwrap();
                } else {
                    info!("Screen unlocked");
                    needs_redraw = true;
                }
                continue;
            }

            if is_locked {
                continue;
            }

            let next_screen = current_screen.on_button(event, &mut fs);
            
            if let Some(screen_type) = next_screen {
                // If we are leaving the Upload screen, stop the WiFi radio
                if let ActiveScreen::Upload(_) = current_screen {
                    info!("Stopping WiFi radio");
                    web_manager = None;
                }

                current_screen = match screen_type {
                    ScreenType::Library => ActiveScreen::Library(LibraryScreen::new()),
                    ScreenType::BookList => ActiveScreen::BookList(BookListScreen::new()),
                    ScreenType::Reader(path) => ActiveScreen::Reader(ReaderScreen::new(path)),
                    ScreenType::Upload => {
                        info!("Starting WiFi radio");
                        let wifi = unsafe { esp_hal::peripherals::WIFI::steal() };
                        web_manager = Some(pala_one::web::WebManager::new(wifi, unsafe { &mut *(&raw mut SOCKET_SET_ENTRIES) }).unwrap());
                        ActiveScreen::Upload(UploadScreen::new())
                    }
                };
            }
            
            needs_redraw = true;
        }

        if needs_redraw && !is_locked {
            // Draw into buffer
            current_screen.draw(&mut board.display, &mut fs).unwrap();
            
            // Read battery
            let raw_batt: u16 = nb::block!(adc.read_oneshot(&mut battery_pin)).unwrap_or(0);
            // Convert to percentage (very roughly: max is ~3200 depending on attenuation/voltage divider)
            // The Heltec v3 battery divider is often 390k/100k, so 4.2V is about 2.5V at the pin.
            // 2.5V on 11dB attenuation (max ~3.1V) is ~3300.
            let percent = if raw_batt > 3000 { 100 } else if raw_batt < 2300 { 0 } else { ((raw_batt - 2300) * 100 / 700) as u8 };

            let title = current_screen.title();
            let mut status_bar = pala_one::ui::statusbar::StatusBar {
                title,
                battery_percent: percent,
            };
            status_bar.draw(&mut board.display).unwrap();
            
            board.display.refresh_fast().unwrap();
            needs_redraw = false;
        }

        // Small delay to yield and avoid tight polling loop burning CPU needlessly
        let delay_start = Instant::now();
        while delay_start.elapsed() < Duration::from_millis(10) {
            // Keep polling wifi while waiting
            if let Some(wm) = &mut web_manager {
                wm.poll(start_time.elapsed().as_millis().into(), &mut fs);
            }
        }
    }
}
