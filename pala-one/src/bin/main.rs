#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use esp_backtrace as _;
use esp_hal::analog::adc::{Adc, AdcConfig, Attenuation};
use esp_hal::clock::CpuClock;
use embassy_executor::Spawner;
use esp_hal::time::{Duration, Instant};
use log::info;

extern crate alloc;
extern crate esp_alloc;
extern crate esp_rtos;

esp_bootloader_esp_idf::esp_app_desc!();

use embedded_graphics::prelude::*;
use heltec_wireless_paper::{HeltecDisplay, HeltecWirelessPaper};

fn draw_screensaver(
    display: &mut HeltecDisplay,
    fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
) {
    let mut drawn_custom = false;
    let _ = fs.open_file_and_then(littlefs2::path!("/sleep.bin"), |file| {
        let mut buf = alloc::vec![0u8; 3904];
        if file.read(&mut buf).unwrap_or(0) == 3904 {
            for b in buf.iter_mut() {
                *b = !b.reverse_bits();
            }
            let raw_img = embedded_graphics::image::ImageRawLE::new(&buf, 250);
            let _ = embedded_graphics::image::Image::new(
                &raw_img,
                embedded_graphics::geometry::Point::zero(),
            )
            .draw(display);
            drawn_custom = true;
        }
        Ok(())
    });

    if !drawn_custom {
        let mut buf = alloc::vec::Vec::from(pala_one::ui::sleep_icon::SLEEP_ICON);
        for b in buf.iter_mut() {
            *b = !b.reverse_bits();
        }
        let raw_img = embedded_graphics::image::ImageRawLE::new(&buf, 250);
        let _ = embedded_graphics::image::Image::new(
            &raw_img,
            embedded_graphics::geometry::Point::zero(),
        )
        .draw(display);
    }
}

use littlefs2::fs::{Allocation, Filesystem};
use pala_one::input::{ButtonEvent, ButtonState};
use pala_one::storage::PalaStorage;
use pala_one::ui::book_list::BookListScreen;
use pala_one::ui::library::LibraryScreen;
use pala_one::ui::reader::ReaderScreen;
use pala_one::ui::upload::UploadScreen;
use pala_one::ui::{Screen, ScreenType};

enum ActiveScreen {
    Library(LibraryScreen),
    BookList(BookListScreen),
    Reader(ReaderScreen),
    Upload(UploadScreen),
    Settings(pala_one::ui::settings::SettingsScreen),
    Statistics(pala_one::ui::statistics::StatisticsScreen),
    About(pala_one::ui::about::AboutScreen),
}

impl Screen for ActiveScreen {
    fn draw(
        &mut self,
        display: &mut heltec_wireless_paper::HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
        settings: &pala_one::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        match self {
            ActiveScreen::Library(screen) => screen.draw(display, fs, settings),
            ActiveScreen::BookList(screen) => screen.draw(display, fs, settings),
            ActiveScreen::Reader(screen) => screen.draw(display, fs, settings),
            ActiveScreen::Upload(screen) => screen.draw(display, fs, settings),
            ActiveScreen::Settings(screen) => screen.draw(display, fs, settings),
            ActiveScreen::Statistics(screen) => screen.draw(display, fs, settings),
            ActiveScreen::About(screen) => screen.draw(display, fs, settings),
        }
    }

    fn title(&self) -> &str {
        match self {
            ActiveScreen::Library(screen) => screen.title(),
            ActiveScreen::BookList(screen) => screen.title(),
            ActiveScreen::Reader(screen) => screen.title(),
            ActiveScreen::Upload(screen) => screen.title(),
            ActiveScreen::Settings(screen) => screen.title(),
            ActiveScreen::Statistics(screen) => screen.title(),
            ActiveScreen::About(screen) => screen.title(),
        }
    }

    fn on_button(
        &mut self,
        event: ButtonEvent,
        fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
        stats: &mut pala_one::statistics::Statistics,
    ) -> Option<ScreenType> {
        match self {
            ActiveScreen::Library(s) => s.on_button(event, fs, stats),
            ActiveScreen::BookList(s) => s.on_button(event, fs, stats),
            ActiveScreen::Reader(s) => s.on_button(event, fs, stats),
            ActiveScreen::Upload(s) => s.on_button(event, fs, stats),
            ActiveScreen::Settings(s) => s.on_button(event, fs, stats),
            ActiveScreen::Statistics(s) => s.on_button(event, fs, stats),
            ActiveScreen::About(s) => s.on_button(event, fs, stats),
        }
    }
}

#[allow(clippy::large_stack_frames)]
#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    // Comment out logger initialization to prevent any log text from printing to UART0.
    // This avoids interleaving/corrupting the binary packets of the Improv Wi-Fi protocol.
    // esp_println::logger::init_logger_from_env();
    esp_alloc::heap_allocator!(size: 200 * 1024);

    let mut board =
        HeltecWirelessPaper::new(peripherals, heltec_wireless_paper::BoardRevision::V1_2);
    
    // Setup UART0 for manual reading/writing (Improv Wi-Fi Serial provisioning)
    let mut uart = esp_hal::uart::Uart::new(board.uart0, esp_hal::uart::Config::default()).unwrap()
        .with_rx(board.rx_pin)
        .with_tx(board.tx_pin);
    // Mount the internal filesystem
    let mut storage = PalaStorage::new();
    let mut alloc = Allocation::new();
    let mut fs = match Filesystem::mount(&mut alloc, &mut storage) {
        Ok(fs) => fs,
        Err(_e) => {
            Filesystem::format(&mut storage).expect("Failed to format filesystem");
            Filesystem::mount(&mut alloc, &mut storage).expect("Failed to mount after formatting")
        }
    };

    let _global_settings = pala_one::settings::DeviceSettings::load(&fs);
    let timg0 =
        esp_hal::timer::timg::TimerGroup::new(unsafe { esp_hal::peripherals::TIMG0::steal() });
    let software_interrupt = esp_hal::interrupt::software::SoftwareInterruptControl::new(unsafe {
        esp_hal::peripherals::SW_INTERRUPT::steal()
    });
    esp_rtos::start(timg0.timer0, software_interrupt.software_interrupt0);
    let mut web_manager: Option<pala_one::web::WebManager> = None;

    let mut global_settings = pala_one::settings::DeviceSettings::load(&fs);
    let mut global_stats = pala_one::statistics::Statistics::load(&fs);

    let mut button_state = ButtonState::new();
    let mut current_screen = ActiveScreen::Library(LibraryScreen::new());
    let mut needs_redraw = true;
    let mut force_full_refresh = false;

    // Initialize ADC
    info!("Initializing ADC...");
    let mut adc_config = AdcConfig::new();
    let mut battery_pin =
        adc_config.enable_pin(board.battery_adc.take().unwrap(), Attenuation::_11dB);
    let mut adc = Adc::new(board.adc2.take().unwrap(), adc_config);

    info!("Clearing display buffer...");
    // Initial clear
    board
        .display
        .clear_buffer(embedded_graphics::pixelcolor::BinaryColor::Off);

    info!("Refreshing display (this might take a second)...");

    // Blink LED during the slow display refresh!
    board.led.set_high();
    board.display.refresh().unwrap();
    board.led.set_low();

    let start_time = Instant::now();
    let mut last_activity_time = Instant::now();
    loop {
        // Poll WiFi / Web Server only if we are on the Upload Screen
        if let Some(wm) = &mut web_manager {
            wm.poll(start_time.elapsed().as_millis(), &mut fs, Some(&mut uart)).await;
        }

        // Read button (pull-up means LOW is pressed)
        let is_pressed = board.button.is_low();
        let event = button_state.update(is_pressed);

        if event != ButtonEvent::None {
            last_activity_time = Instant::now();
            global_stats.button_presses += 1;
            info!("Button Event: {:?}", event);

            // Pulse LED to acknowledge button press
            //board.led.set_high();
            //let delay = esp_hal::delay::Delay::new();
            //delay.delay_millis(20);
            //board.led.set_low();

            if event == ButtonEvent::LongPress {
                global_settings.is_locked = !global_settings.is_locked;
                global_settings.save(&fs);
                if global_settings.is_locked {
                    info!("Screen locked");
                    // Draw screensaver
                    board
                        .display
                        .clear_buffer(embedded_graphics::pixelcolor::BinaryColor::Off);
                    draw_screensaver(&mut board.display, &mut fs);

                    let style = u8g2_fonts::U8g2TextStyle::new(
                        u8g2_fonts::fonts::u8g2_font_helvR12_te,
                        embedded_graphics::pixelcolor::BinaryColor::Off,
                    );

                    // We also need to draw a background rect because U8g2TextStyle doesn't support background colors out of the box in the same way, but it's fine for now, we'll draw text normally or we can just let it render transparently on the cleared screen.
                    // Wait, the screensaver was drawn right before this, so we need a background!
                    embedded_graphics::primitives::Rectangle::new(
                        embedded_graphics::geometry::Point::new(176, 0),
                        embedded_graphics::geometry::Size::new(74, 16),
                    )
                    .into_styled(embedded_graphics::primitives::PrimitiveStyle::with_fill(
                        embedded_graphics::pixelcolor::BinaryColor::On,
                    ))
                    .draw(&mut board.display)
                    .unwrap();

                    embedded_graphics::text::Text::new(
                        "LOCKED",
                        embedded_graphics::geometry::Point::new(180, 13), // Centered inside the rect
                        style.clone(),
                    )
                    .draw(&mut board.display)
                    .unwrap();

                    board.display.refresh().unwrap();
                } else {
                    info!("Screen unlocked");
                    needs_redraw = true;
                }
                continue;
            }

            if global_settings.is_locked {
                continue;
            }

            let next_screen = current_screen.on_button(event, &mut fs, &mut global_stats);
            if let Some(screen_type) = next_screen {
                // If leaving SettingsScreen, save settings back to global
                if let ActiveScreen::Settings(ref screen) = current_screen {
                    global_settings = screen.current_settings();
                    force_full_refresh = true;
                }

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
                        let mut wm = pala_one::web::WebManager::new(wifi).unwrap();
                        let mut upload_screen = UploadScreen::new();
                        
                        if let Some((ssid, password)) = pala_one::settings::load_wifi_credentials(&fs) {
                            upload_screen.is_ap = false;
                            upload_screen.ssid = Some(ssid.clone());
                            upload_screen.ip = None;
                            
                            // Draw the connecting screen first so the user gets immediate feedback
                            upload_screen.draw(&mut board.display, &mut fs, &global_settings).unwrap();
                            let title = "Web Upload";
                            let raw_batt: u16 = nb::block!(adc.read_oneshot(&mut battery_pin)).unwrap_or(0);
                            let percent = if raw_batt > 3000 { 100 } else if raw_batt < 2300 { 0 } else { ((raw_batt - 2300) * 100 / 700) as u8 };
                            let mut status_bar = pala_one::ui::statusbar::StatusBar {
                                title,
                                battery_percent: percent,
                                dark_mode: global_settings.dark_mode,
                            };
                            status_bar.draw(&mut board.display).unwrap();
                            let _ = board.display.refresh();
                            
                            match wm.setup_station(&ssid, &password).await {
                                Ok(_) => {}
                                Err(_) => {
                                    wm.setup_ap(Some(&mut uart));
                                    upload_screen.is_ap = true;
                                }
                            }
                        } else {
                            wm.setup_ap(Some(&mut uart));
                        }

                        
                        web_manager = Some(wm);
                        ActiveScreen::Upload(upload_screen)
                    }
                    ScreenType::Settings => ActiveScreen::Settings(
                        pala_one::ui::settings::SettingsScreen::new(global_settings),
                    ),
                    ScreenType::Statistics => ActiveScreen::Statistics(
                        pala_one::ui::statistics::StatisticsScreen::new(global_stats),
                    ),
                    ScreenType::About => {
                        ActiveScreen::About(pala_one::ui::about::AboutScreen::new())
                    }
                };
            }

            needs_redraw = true;
        }

        if let ActiveScreen::Upload(ref mut upload_screen) = current_screen {
            if upload_screen.reset_requested {
                upload_screen.reset_requested = false;
                if let Some(wm) = &mut web_manager {
                    wm.setup_ap(Some(&mut uart));
                }
                upload_screen.is_ap = true;
                upload_screen.ssid = None;
                upload_screen.ip = None;
                upload_screen.improv_state = Some("Authorized");
                needs_redraw = true;
            }
            if let Some(wm) = &web_manager {
                let (ssid, ip, is_ap, improv_state) = wm.get_status();
                if upload_screen.ssid != ssid || upload_screen.ip != ip || upload_screen.is_ap != is_ap || upload_screen.improv_state != improv_state {
                    upload_screen.ssid = ssid;
                    upload_screen.ip = ip;
                    upload_screen.is_ap = is_ap;
                    upload_screen.improv_state = improv_state;
                    needs_redraw = true;
                }
            }
        }

        if needs_redraw && !global_settings.is_locked {
            // Draw into buffer
            current_screen
                .draw(&mut board.display, &mut fs, &global_settings)
                .unwrap();

            // Read battery
            let raw_batt: u16 = nb::block!(adc.read_oneshot(&mut battery_pin)).unwrap_or(0);
            // Convert to percentage (very roughly: max is ~3200 depending on attenuation/voltage divider)
            // The Heltec v3 battery divider is often 390k/100k, so 4.2V is about 2.5V at the pin.
            // 2.5V on 11dB attenuation (max ~3.1V) is ~3300.
            let percent = if raw_batt > 3000 {
                100
            } else if raw_batt < 2300 {
                0
            } else {
                ((raw_batt - 2300) * 100 / 700) as u8
            };

            let title = current_screen.title();
            let mut status_bar = pala_one::ui::statusbar::StatusBar {
                title,
                battery_percent: percent,
                dark_mode: global_settings.dark_mode,
            };
            status_bar.draw(&mut board.display).unwrap();

            if force_full_refresh {
                board.display.refresh().unwrap();
                force_full_refresh = false;
            } else {
                board.display.refresh_fast().unwrap();
            }
            needs_redraw = false;
        }

        // Small delay to yield and avoid tight polling loop burning CPU needlessly
        let delay_start = Instant::now();
        while delay_start.elapsed() < Duration::from_millis(10) {
            // Keep polling wifi while waiting
            if let Some(wm) = &mut web_manager {
                wm.poll(start_time.elapsed().as_millis(), &mut fs, Some(&mut uart)).await;
            }
        }

        // Sleep logic
        let mut allow_sleep = true;
        if matches!(current_screen, ActiveScreen::Upload(_)) {
            allow_sleep = false;
        }

        if allow_sleep && global_settings.sleep_timeout > 0 {
            let timeout_ms = (global_settings.sleep_timeout as u64) * 60 * 1000;
            if last_activity_time.elapsed().as_millis() > timeout_ms {
                let mut wakeup_pin = unsafe { esp_hal::gpio::AnyPin::steal(0) };
                let mut pins: [&mut dyn esp_hal::gpio::RtcPin; 1] = [&mut wakeup_pin];
                let wakeup = esp_hal::rtc_cntl::sleep::Ext1WakeupSource::new(
                    &mut pins,
                    esp_hal::rtc_cntl::sleep::WakeupLevel::Low,
                );
                let lpwr = unsafe { esp_hal::peripherals::LPWR::steal() };
                let mut rtc = esp_hal::rtc_cntl::Rtc::new(lpwr);

                // Clear the display before sleeping
                board
                    .display
                    .clear_buffer(embedded_graphics::pixelcolor::BinaryColor::Off);

                // Draw screensaver before sleep
                draw_screensaver(&mut board.display, &mut fs);

                let _ = board.display.refresh();

                // Save stats before sleep
                global_stats.save(&fs);

                // Inlined prepare_for_sleep() to bypass partial move error
                board.vext.set_high();
                board.lora_rst.set_low();
                board.display.dc.set_low();
                board.display.rst.set_low();

                rtc.sleep_deep(&[&wakeup]);
            }
        }
    }
}
