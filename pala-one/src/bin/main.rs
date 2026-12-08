#![no_std]
#![no_main]
#![deny(
    clippy::mem_forget,
    reason = "mem::forget is generally not safe to do with esp_hal types, especially those \
    holding buffers for the duration of a data transfer."
)]
#![deny(clippy::large_stack_frames)]

use embassy_executor::Spawner;
use esp_backtrace as _;
use esp_hal::analog::adc::{Adc, AdcCalCurve, AdcConfig, Attenuation};
use esp_hal::clock::CpuClock;
use esp_hal::time::Instant;
use log::info;

extern crate alloc;
extern crate esp_alloc;
extern crate esp_rtos;

esp_bootloader_esp_idf::esp_app_desc!();

use embedded_graphics::prelude::*;
use heltec_wireless_paper::{HeltecDisplay, HeltecWirelessPaper};
use pala_core::battery::{BatteryMonitor, BatteryStatus, trimmed_mean_mv};

fn draw_mono_image(display: &mut HeltecDisplay, buf: &mut [u8]) {
    for b in &mut *buf {
        *b = !b.reverse_bits();
    }
    let raw_img = embedded_graphics::image::ImageRawLE::new(buf, 250);
    let _ = embedded_graphics::image::Image::new(
        &raw_img,
        embedded_graphics::geometry::Point::zero(),
    )
    .draw(display);
}

#[allow(clippy::large_stack_frames)]
fn draw_screensaver(
    display: &mut HeltecDisplay,
    fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
) {
    let mut buf = alloc::vec![0u8; 3904];
    let mut drawn_custom = false;
    let _ = fs.open_file_and_then(littlefs2::path!("/sleep.bin"), |file| {
        if pala_one::storage::read_all(file, &mut buf) == 3904 {
            drawn_custom = true;
        }
        Ok(())
    });
    if !drawn_custom {
        buf.copy_from_slice(&pala_one::ui::sleep_icon::SLEEP_ICON);
    }
    draw_mono_image(display, &mut buf);
}

fn draw_status_bar(
    display: &mut HeltecDisplay,
    title: &str,
    battery: BatteryStatus,
    dark_mode: bool,
) {
    let mut status_bar = pala_one::ui::statusbar::StatusBar {
        title,
        battery,
        dark_mode,
    };
    let _ = status_bar.draw(display);
}

/// Draw a compact 15x13 white-on-black padlock pill in the top-right corner
/// with a 1px white border bleed so it remains legible over dark screensavers.
fn draw_lock_badge(display: &mut HeltecDisplay) {
    use embedded_graphics::{
        pixelcolor::BinaryColor,
        primitives::{PrimitiveStyle, Rectangle},
    };
    let box_x = 233;
    let box_y = 2;
    let _ = Rectangle::new(Point::new(box_x - 1, box_y - 1), Size::new(17, 15))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::Off))
        .draw(display);
    let _ = Rectangle::new(Point::new(box_x, box_y), Size::new(15, 13))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::On))
        .draw(display);

    let ix = box_x + 4;
    let iy = box_y + 2;
    // Padlock body (7x5 white) with 1px black keyhole
    let _ = Rectangle::new(Point::new(ix, iy + 4), Size::new(7, 5))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::Off))
        .draw(display);
    let _ = Rectangle::new(Point::new(ix + 3, iy + 6), Size::new(1, 1))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::On))
        .draw(display);
    // Shackle (U-shape)
    let _ = Rectangle::new(Point::new(ix + 1, iy), Size::new(1, 4))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::Off))
        .draw(display);
    let _ = Rectangle::new(Point::new(ix + 5, iy), Size::new(1, 4))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::Off))
        .draw(display);
    let _ = Rectangle::new(Point::new(ix + 2, iy), Size::new(3, 1))
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::Off))
        .draw(display);
}

fn should_draw_status_bar(
    screen: &ActiveScreen,
    settings: &pala_one::settings::DeviceSettings,
) -> bool {
    match screen {
        ActiveScreen::Reader(reader) if !reader.is_overlay_open() => settings.status_bar_mode == 0,
        _ => true,
    }
}

fn flush_pending_settings(
    screen: &ActiveScreen,
    global_settings: &mut pala_one::settings::DeviceSettings,
    fs: &littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
) {
    if let ActiveScreen::Settings(settings_screen) = screen {
        let locked = global_settings.is_locked;
        *global_settings = settings_screen.current_settings();
        global_settings.is_locked = locked;
        pala_one::settings::save_settings(global_settings, fs);
    }
}

fn flush_pending_reader_progress(
    screen: &mut ActiveScreen,
    fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
) {
    if let ActiveScreen::Reader(reader) = screen {
        reader.flush_progress(fs);
    }
}

async fn wait_for_cancel_button(button: &esp_hal::gpio::Input<'_>) {
    // Wait for button release first in case it is still held from triggering Upload
    while button.is_low() {
        embassy_time::Timer::after(embassy_time::Duration::from_millis(10)).await;
    }
    let mut held_ms = 0u32;
    loop {
        if button.is_low() {
            held_ms += 10;
            if held_ms >= 30 {
                return;
            }
        } else {
            held_ms = 0;
        }
        embassy_time::Timer::after(embassy_time::Duration::from_millis(10)).await;
    }
}

#[allow(clippy::large_stack_frames, clippy::too_many_arguments)]
fn enter_deep_sleep(
    board: &mut HeltecWirelessPaper<'_>,
    fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
    stats: &pala_one::statistics::Statistics,
    rtc: &mut esp_hal::rtc_cntl::Rtc<'_>,
    draw_screen: bool,
    locked: bool,
    save_stats: bool,
    keep_page: Option<(
        &mut ActiveScreen,
        &pala_one::settings::DeviceSettings,
        BatteryStatus,
    )>,
) -> ! {
    use esp_hal::gpio::{RtcPin as _, RtcPinWithResistors as _};

    if draw_screen {
        let mut burst = pala_one::power::CpuBurst::new();
        if let Some((screen, settings, battery)) = keep_page {
            let _ = screen.draw(&mut board.display, fs, settings);
            if should_draw_status_bar(screen, settings) {
                draw_status_bar(&mut board.display, screen.title(), battery, settings.dark_mode);
            }
            if locked {
                draw_lock_badge(&mut board.display);
            }
        } else {
            board
                .display
                .clear_buffer(embedded_graphics::pixelcolor::BinaryColor::Off);
            draw_screensaver(&mut board.display, fs);
            if locked {
                draw_lock_badge(&mut board.display);
            }
        }
        burst.restore();
        let _ = board.display.refresh();
    }
    if save_stats {
        stats.save(fs);
    }

    let release_delay = esp_hal::delay::Delay::new();
    while board.button.is_low() {
        release_delay.delay_millis(10);
    }

    board.button.unlisten();
    board.button.clear_interrupt();
    board.prepare_for_sleep();
    power_down_sar_adc();

    // Ensure no stale light-sleep timer or reject masks survive into deep sleep,
    // and let unused RTC fast/slow memory follow the CPU into power-down.
    let rtc_cntl = esp_hal::peripherals::LPWR::regs();
    unsafe {
        rtc_cntl
            .slp_timer1()
            .modify(|_, w| w.main_timer_alarm_en().clear_bit());
        rtc_cntl.slp_reject_conf().modify(|_, w| {
            w.deep_slp_reject_en()
                .clear_bit()
                .light_slp_reject_en()
                .clear_bit()
                .sleep_reject_ena()
                .bits(0)
        });
        rtc_cntl.pwc().modify(|_, w| {
            w.fastmem_force_lpu()
                .clear_bit()
                .slowmem_force_lpu()
                .clear_bit()
                .fastmem_folw_cpu()
                .set_bit()
                .slowmem_folw_cpu()
                .set_bit()
        });
        rtc_cntl.int_clr().write(|w| w.bits(u32::MAX));
        rtc_cntl
            .state0()
            .modify(|_, w| w.slp_wakeup().clear_bit().slp_reject().clear_bit());
    }

    // Route GPIO0 to RTC domain and hold internal RTC pull-up so it won't float in deep sleep
    let mut wakeup_pin = unsafe { esp_hal::gpio::AnyPin::steal(0) };
    wakeup_pin.rtc_set_config(true, true, esp_hal::gpio::RtcFunction::Rtc);
    wakeup_pin.rtcio_pulldown(false);
    wakeup_pin.rtcio_pullup(true);
    let mut pins: [&mut dyn esp_hal::gpio::RtcPin; 1] = [&mut wakeup_pin];
    let wakeup = esp_hal::rtc_cntl::sleep::Ext1WakeupSource::new(
        &mut pins,
        esp_hal::rtc_cntl::sleep::WakeupLevel::Low,
    );

    let mut sleep_cfg = esp_hal::rtc_cntl::sleep::RtcSleepConfig::deep();
    sleep_cfg.set_deep_slp_reject(false);
    rtc.sleep(&sleep_cfg, &[&wakeup]);
    loop {
        core::hint::spin_loop();
    }
}

#[allow(clippy::large_stack_frames, clippy::too_many_arguments)]
async fn prepare_and_sleep(
    board: &mut HeltecWirelessPaper<'_>,
    fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
    global_settings: &mut pala_one::settings::DeviceSettings,
    global_stats: &pala_one::statistics::Statistics,
    rtc: &mut esp_hal::rtc_cntl::Rtc<'_>,
    current_screen: &mut ActiveScreen,
    web_manager: &mut Option<pala_one::web::WebManager<'_>>,
    last_battery: BatteryStatus,
    lock_device: bool,
) -> ! {
    flush_pending_settings(current_screen, global_settings, fs);
    flush_pending_reader_progress(current_screen, fs);
    if let ActiveScreen::Reader(ref reader) = *current_screen {
        pala_one::settings::save_wake_book(fs, reader.filename());
    }
    let keep_page = matches!(
        current_screen,
        ActiveScreen::Reader(r) if global_settings.keep_page_on_sleep && !r.is_overlay_open()
    );
    if lock_device || !keep_page {
        global_settings.is_locked = true;
        pala_one::settings::save_settings(global_settings, fs);
    }
    if let Some(wm) = web_manager.take() {
        wm.shutdown(fs).await;
    }
    let keep_arg = if keep_page {
        Some((current_screen, &*global_settings, last_battery))
    } else {
        None
    };
    enter_deep_sleep(
        board,
        fs,
        global_stats,
        rtc,
        true,
        global_settings.is_locked,
        true,
        keep_arg,
    );
}

fn restore_adc2_for_battery() {
    use esp_hal::peripherals::{APB_SARADC, SENS};
    let sensors = SENS::regs();
    sensors.sar_atten2().modify(|r, w| {
        let val = (r.bits() & !(0b11 << (9 * 2))) | (0b11 << (9 * 2));
        unsafe { w.sar2_atten().bits(val) }
    });
    sensors
        .sar_meas2_mux()
        .modify(|_, w| w.sar2_rtc_force().set_bit());
    APB_SARADC::regs()
        .arb_ctrl()
        .modify(|_, w| w.rtc_force().set_bit());
    sensors
        .sar_meas2_ctrl2()
        .modify(|_, w| w.meas2_start_force().set_bit().sar2_en_pad_force().set_bit());
    sensors
        .sar_peri_clk_gate_conf()
        .modify(|_, w| w.saradc_clk_en().set_bit());
    sensors.sar_power_xpd_sar().modify(|_, w| unsafe {
        w.sarclk_en().set_bit();
        w.force_xpd_sar().bits(0b11)
    });
}

fn power_down_sar_adc() {
    let sensors = esp_hal::peripherals::SENS::regs();
    sensors
        .sar_meas2_ctrl2()
        .modify(|_, w| w.meas2_start_sar().clear_bit());
    sensors.sar_power_xpd_sar().modify(|_, w| unsafe {
        w.sarclk_en().clear_bit();
        w.force_xpd_sar().bits(0b10)
    });
    sensors
        .sar_meas1_ctrl1()
        .modify(|_, w| unsafe { w.force_xpd_amp().bits(0b10) });
    sensors.sar_peri_clk_gate_conf().modify(|_, w| {
        w.saradc_clk_en().clear_bit();
        w.tsens_clk_en().clear_bit();
        w.rtc_i2c_clk_en().clear_bit()
    });
}

fn read_adc_oneshot_timeout<'a, ADC, PIN, CS>(
    adc: &mut Adc<'a, ADC, esp_hal::Blocking>,
    pin: &mut esp_hal::analog::adc::AdcPin<PIN, ADC, CS>,
    delay: &mut esp_hal::delay::Delay,
) -> Option<u16>
where
    ADC: esp_hal::analog::adc::RegisterAccess + 'a,
    PIN: esp_hal::analog::adc::AdcChannel,
    CS: esp_hal::analog::adc::AdcCalScheme<ADC>,
{
    use embedded_hal::delay::DelayNs as _;
    for _ in 0..200 {
        match adc.read_oneshot(pin) {
            Ok(val) => return Some(val),
            Err(nb::Error::WouldBlock) => delay.delay_us(100),
            Err(nb::Error::Other(())) => return None,
        }
    }
    None
}

fn read_battery_status<'a, ADC, PIN, CS>(
    adc: &mut Adc<'a, ADC, esp_hal::Blocking>,
    pin: &mut esp_hal::analog::adc::AdcPin<PIN, ADC, CS>,
    ctrl: &mut esp_hal::gpio::Flex<'_>,
    monitor: &mut BatteryMonitor,
    fallback: BatteryStatus,
) -> BatteryStatus
where
    ADC: esp_hal::analog::adc::RegisterAccess + 'a,
    PIN: esp_hal::analog::adc::AdcChannel,
    CS: esp_hal::analog::adc::AdcCalScheme<ADC>,
{
    let mut delay = esp_hal::delay::Delay::new();
    restore_adc2_for_battery();
    ctrl.set_low();
    ctrl.set_output_enable(true);
    // R21/R26 (10K/10K) settle in microseconds; 5 ms gives ample margin
    delay.delay_millis(5);

    // Discard 2 warmup samples for settling
    for _ in 0..2 {
        if read_adc_oneshot_timeout(adc, pin, &mut delay).is_none() {
            ctrl.set_output_enable(false);
            power_down_sar_adc();
            return fallback;
        }
        delay.delay_millis(1);
    }

    // Take 11 calibrated mV samples, drop 2 low + 2 high, average middle 7
    let mut samples = [0u16; 11];
    for sample in &mut samples {
        let Some(val) = read_adc_oneshot_timeout(adc, pin, &mut delay) else {
            ctrl.set_output_enable(false);
            power_down_sar_adc();
            return fallback;
        };
        *sample = val;
        delay.delay_millis(1);
    }
    ctrl.set_output_enable(false);
    power_down_sar_adc();

    // Board uses a 2:1 resistor divider on GPIO20
    let batt_mv = trimmed_mean_mv(samples) * 2;
    monitor.update(batt_mv)
}

use littlefs2::fs::{Allocation, Filesystem};
use pala_one::input::{ButtonEvent, ButtonState};
use pala_one::storage::PalaStorage;
use pala_one::ui::book_list::BookListScreen;
use pala_one::ui::library::LibraryScreen;
use pala_one::ui::reader::ReaderScreen;
use pala_one::ui::upload::UploadScreen;
use pala_one::ui::{ButtonAction, Screen, ScreenType};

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
    fn init(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, pala_one::storage::PalaStorage>,
        settings: &pala_one::settings::DeviceSettings,
    ) {
        match self {
            ActiveScreen::Library(screen) => screen.init(fs, settings),
            ActiveScreen::BookList(screen) => screen.init(fs, settings),
            ActiveScreen::Reader(screen) => screen.init(fs, settings),
            ActiveScreen::Upload(screen) => screen.init(fs, settings),
            ActiveScreen::Settings(screen) => screen.init(fs, settings),
            ActiveScreen::Statistics(screen) => screen.init(fs, settings),
            ActiveScreen::About(screen) => screen.init(fs, settings),
        }
    }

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
    ) -> ButtonAction {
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

#[allow(
    clippy::large_stack_frames,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::used_underscore_binding
)]
#[esp_rtos::main]
async fn main(_spawner: Spawner) -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let peripherals = esp_hal::init(config);
    // UART0 is used for Improv Wi-Fi Serial; keep esp_println logger disabled in normal builds.
    esp_alloc::heap_allocator!(size: 200 * 1024);

    let woke_from_deep_sleep = matches!(
        esp_hal::rtc_cntl::wakeup_cause(),
        esp_hal::system::SleepSource::Ext1
    );
    let early_io_mux = unsafe { esp_hal::peripherals::IO_MUX::steal() };
    let early_gpio0 = unsafe { esp_hal::peripherals::GPIO0::steal() };
    let wake_held_early =
        pala_one::input::install_early_button_interrupt(early_io_mux, early_gpio0);

    let mut board =
        HeltecWirelessPaper::new(peripherals, heltec_wireless_paper::BoardRevision::V1_2);
    pala_one::input::re_enable_button_interrupt(&mut board.button);

    // Setup UART0 for manual reading/writing (Improv Wi-Fi Serial provisioning)
    let mut uart = esp_hal::uart::Uart::new(
        board.uart0.take().unwrap(),
        esp_hal::uart::Config::default(),
    )
    .unwrap()
    .with_rx(board.rx_pin.take().unwrap())
    .with_tx(board.tx_pin.take().unwrap());
    let timg0 =
        esp_hal::timer::timg::TimerGroup::new(unsafe { esp_hal::peripherals::TIMG0::steal() });
    let software_interrupt = esp_hal::interrupt::software::SoftwareInterruptControl::new(unsafe {
        esp_hal::peripherals::SW_INTERRUPT::steal()
    });
    esp_rtos::start(timg0.timer0, software_interrupt.software_interrupt0);

    // Mount the internal filesystem with safe recovery on failure
    let mut storage = PalaStorage::new();
    let mut alloc = Allocation::new();
    let mut button_state = ButtonState::new();
    let mut fs = Filesystem::mount_or_else(&mut alloc, &mut storage, |_err, storage, _alloc| {
        let mut recovery = pala_one::ui::storage_recovery::StorageRecoveryScreen::new();
        let mut recovery_redraw = true;
        let mut first_draw = true;
        loop {
            if recovery_redraw {
                let _ = recovery.draw(&mut board.display);
                if first_draw {
                    let _ = board.display.refresh();
                    first_draw = false;
                } else {
                    let _ = board.display.refresh_fast();
                }
                recovery_redraw = false;
            }
            let is_pressed = board.button.is_low();
            let event = button_state.poll(is_pressed);
            if event != ButtonEvent::None {
                if let Some(action) = recovery.on_button(event) {
                    match action {
                        pala_one::ui::storage_recovery::RecoveryAction::Retry => {
                            if Filesystem::is_mountable(storage) {
                                return Ok(());
                            }
                            recovery.status_msg = Some("Still unable to mount.");
                        }
                        pala_one::ui::storage_recovery::RecoveryAction::Erase => {
                            if !Filesystem::is_mountable(storage) {
                                Filesystem::format(storage)
                                    .expect("Failed to format filesystem");
                            }
                            return Ok(());
                        }
                    }
                }
                recovery_redraw = true;
            }
            let wait_start = embassy_time::Instant::now();
            while wait_start.elapsed() < embassy_time::Duration::from_millis(10) {
                core::hint::spin_loop();
            }
        }
    })
    .expect("Failed to mount filesystem");
    let mut web_manager: Option<pala_one::web::WebManager> = None;

    let mut global_settings = pala_one::settings::load_settings(&fs);
    let was_locked_at_boot = global_settings.is_locked;
    let mut global_stats = pala_one::statistics::Statistics::load(&fs);
    board.display.set_rotated(global_settings.rotate_180);

    let lpwr = unsafe { esp_hal::peripherals::LPWR::steal() };
    let mut rtc = esp_hal::rtc_cntl::Rtc::new(lpwr);

    if was_locked_at_boot {
        // Seed unlock hold tracking; if woken via GPIO0, unlock loop checks continuous hold or LongPress.
        let wake_check_start = Instant::now();
        let mut held_from_boot = wake_held_early && board.button.is_low();
        let mut unlocked = false;
        while wake_check_start.elapsed().as_millis() < 1500 || board.button.is_low() {
            let pressed = board.button.is_low();
            if !pressed {
                held_from_boot = false;
            } else if held_from_boot && wake_check_start.elapsed().as_millis() >= 600 {
                global_settings.is_locked = false;
                pala_one::settings::save_settings(&global_settings, &fs);
                unlocked = true;
                break;
            }
            let ev = button_state.poll(pressed);
            if ev == ButtonEvent::LongPress {
                global_settings.is_locked = false;
                pala_one::settings::save_settings(&global_settings, &fs);
                unlocked = true;
                break;
            }
            embassy_time::Timer::after(embassy_time::Duration::from_millis(5)).await;
        }
        if !unlocked {
            enter_deep_sleep(
                &mut board,
                &mut fs,
                &global_stats,
                &mut rtc,
                false,
                true,
                false,
                None,
            );
        }
        button_state.discard_wake_press(board.button.is_low());
    } else if woke_from_deep_sleep && !global_settings.keep_page_on_sleep {
        // Waking from a screensaver: discard the wake press and any boot-time bounce
        // so the reader always resumes cleanly on the exact saved page.
        button_state.discard_wake_press(board.button.is_low());
    } else if wake_held_early {
        // Keep-Page wake (or cold boot while held): suppress only the initial wake release
        // while keeping intentional post-wake taps captured during init.
        button_state.discard_wake_release_keep_queue(true);
    }

    let mut current_screen = if let Some(book) = pala_one::settings::take_wake_book(&fs) {
        ActiveScreen::Reader(ReaderScreen::new(book))
    } else {
        ActiveScreen::Library(LibraryScreen::new())
    };
    current_screen.init(&mut fs, &global_settings);
    global_stats.total_sessions = global_stats.total_sessions.saturating_add(1);
    global_stats.save(&fs);
    let mut needs_redraw = true;
    let mut force_full_refresh = true;

    // Initialize calibrated ADC + LiPo OCV battery monitor
    info!("Initializing ADC...");
    let mut adc_config = AdcConfig::new();
    let mut battery_pin = adc_config.enable_pin_with_cal::<_, AdcCalCurve<esp_hal::peripherals::ADC2<'_>>>(
        board.battery_adc.take().unwrap(),
        Attenuation::_11dB,
    );
    let mut adc = Adc::new(board.adc2.take().unwrap(), adc_config);
    let mut battery_monitor = BatteryMonitor::new();
    let mut last_battery = read_battery_status(
        &mut adc,
        &mut battery_pin,
        &mut board.battery_ctrl,
        &mut battery_monitor,
        BatteryStatus::default(),
    );
    let mut last_battery_read_us = rtc.current_time_us();
    let mut fast_refresh_count: u8 = 0;

    if woke_from_deep_sleep
        && !was_locked_at_boot
        && global_settings.keep_page_on_sleep
        && matches!(current_screen, ActiveScreen::Reader(_))
    {
        // Keep-Page warm wake: seed reader state & controller previous-frame RAM without flashing the panel.
        let _ = current_screen.draw(&mut board.display, &mut fs, &global_settings);
        if should_draw_status_bar(&current_screen, &global_settings) {
            draw_status_bar(
                &mut board.display,
                current_screen.title(),
                last_battery,
                global_settings.dark_mode,
            );
        }
        let _ = board.display.sync_previous_frame();
        needs_redraw = false;
        force_full_refresh = false;
    }

    // Drop to 80 MHz after boot init; layout/prefetch bursts and Wi-Fi will raise to 240 MHz.
    pala_one::power::set_cpu_freq(pala_one::power::CpuFreq::Low80);

    let mut idle_improv_parser = pala_core::improv::ImprovParser::new();
    let mut last_activity_us = rtc.current_time_us();
    loop {
        // Poll WiFi / Web Server on the Upload screen; otherwise service global Improv Serial.
        if let Some(wm) = &mut web_manager {
            wm.set_battery(last_battery);
            let prev_dark = global_settings.dark_mode;
            let prev_rot = global_settings.rotate_180;
            wm.poll(&mut fs, &mut global_settings, Some(&mut uart)).await;
            if wm.take_activity() {
                last_activity_us = rtc.current_time_us();
            }
            if global_settings.rotate_180 != prev_rot {
                board.display.set_rotated(global_settings.rotate_180);
            }
            if global_settings.rotate_180 != prev_rot || global_settings.dark_mode != prev_dark {
                force_full_refresh = true;
                needs_redraw = true;
            }
        } else if !global_settings.is_locked
            && uart.read_ready()
            && pala_one::web::poll_idle_improv(&mut idle_improv_parser, &mut uart, &fs).await
        {
            last_activity_us = rtc.current_time_us();
        }

        // Poll debounced timestamped edges from the GPIO0 ISR queue.
        let event = button_state.poll(board.button.is_low());

        if event != ButtonEvent::None {
            last_activity_us = rtc.current_time_us();
            global_stats.button_presses += 1;
            info!("Button Event: {event:?}");

            if event == ButtonEvent::LongPress {
                info!("Screen locked -> entering deep sleep");
                prepare_and_sleep(
                    &mut board,
                    &mut fs,
                    &mut global_settings,
                    &global_stats,
                    &mut rtc,
                    &mut current_screen,
                    &mut web_manager,
                    last_battery,
                    true,
                )
                .await;
            }

            if global_settings.is_locked {
                continue;
            }

            let action = current_screen.on_button(event, &mut fs, &mut global_stats);

            // Live-sync SettingsScreen changes so StatusBar dark mode and rotation stay in sync
            if let ActiveScreen::Settings(ref screen) = current_screen {
                let updated = screen.current_settings();
                if updated.dark_mode != global_settings.dark_mode
                    || updated.rotate_180 != global_settings.rotate_180
                {
                    force_full_refresh = true;
                }
                if updated.rotate_180 != global_settings.rotate_180 {
                    board.display.set_rotated(updated.rotate_180);
                }
                global_settings = updated;
            }

            match action {
                ButtonAction::None => {}
                ButtonAction::Redraw => {
                    needs_redraw = true;
                }
                ButtonAction::FullRedraw => {
                    force_full_refresh = true;
                    needs_redraw = true;
                }
                ButtonAction::Switch(screen_type) => {
                    if matches!(current_screen, ActiveScreen::Settings(_)) {
                        force_full_refresh = true;
                    }

                    // If we are leaving the Upload screen, stop the WiFi radio and drop back to 80 MHz
                    if let ActiveScreen::Upload(_) = current_screen {
                        info!("Stopping WiFi radio...");
                        if let Some(wm) = web_manager.take() {
                            wm.shutdown(&mut fs).await;
                        }
                        pala_one::power::set_cpu_freq(pala_one::power::CpuFreq::Low80);
                        board.display.set_rotated(global_settings.rotate_180);
                        force_full_refresh = true;
                    }

                    // Flush pending reader progress and force a clean full refresh on reader exit
                    if matches!(current_screen, ActiveScreen::Reader(_)) {
                        flush_pending_reader_progress(&mut current_screen, &mut fs);
                        force_full_refresh = true;
                    }

                    let mut next_needs_redraw = true;
                    current_screen = match screen_type {
                        ScreenType::Library => ActiveScreen::Library(LibraryScreen::new()),
                        ScreenType::BookList => ActiveScreen::BookList(BookListScreen::new()),
                        ScreenType::Reader(path) => {
                            force_full_refresh = true;
                            ActiveScreen::Reader(ReaderScreen::new(path))
                        }
                        ScreenType::Upload => {
                            pala_one::power::set_cpu_freq(pala_one::power::CpuFreq::High240);
                            let saved_wifi = pala_one::settings::load_wifi_credentials(&fs);
                            let mut upload_screen = UploadScreen::new();
                            if let Some((ref ssid, _)) = saved_wifi {
                                upload_screen.is_ap = false;
                                upload_screen.ssid = Some(ssid.clone());
                                upload_screen.ip = None;
                            } else {
                                upload_screen.is_ap = true;
                                upload_screen.improv_state = Some("Authorized");
                            }

                            // Refresh battery (ADC2) and finish the e-ink update before starting
                            // Wi-Fi so ADC2 never overlaps the radio and display/RF peak currents
                            // do not stack on battery power.
                            let now_us = rtc.current_time_us();
                            if now_us.saturating_sub(last_battery_read_us) >= 60_000_000 {
                                last_battery = read_battery_status(
                                    &mut adc,
                                    &mut battery_pin,
                                    &mut board.battery_ctrl,
                                    &mut battery_monitor,
                                    last_battery,
                                );
                                last_battery_read_us = now_us;
                            }
                            let _ = upload_screen.draw(
                                &mut board.display,
                                &mut fs,
                                &global_settings,
                            );
                            draw_status_bar(
                                &mut board.display,
                                "Web Upload",
                                last_battery,
                                global_settings.dark_mode,
                            );
                            let _ = board.display.refresh_fast();
                            fast_refresh_count = fast_refresh_count.saturating_add(1);
                            // Allow the LiPo + 3.3 V rail to recover after e-ink booster discharge before Wi-Fi RF init.
                            embassy_time::Timer::after(embassy_time::Duration::from_millis(150))
                                .await;

                            info!("Starting WiFi radio...");
                            let wifi = unsafe { esp_hal::peripherals::WIFI::steal() };
                            let creds = saved_wifi
                                .as_ref()
                                .map(|(s, p)| (s.as_str(), p.as_str()));
                            if let Ok(mut wm) =
                                pala_one::web::WebManager::new(wifi, creds, Some(&mut uart))
                            {
                                let next_screen = if saved_wifi.is_some() {
                                    match embassy_futures::select::select(
                                        wm.connect_station(),
                                        wait_for_cancel_button(&board.button),
                                    )
                                    .await
                                    {
                                        embassy_futures::select::Either::First(Ok(())) => {
                                            button_state.discard_wake_press(board.button.is_low());
                                            web_manager = Some(wm);
                                            next_needs_redraw = false;
                                            ActiveScreen::Upload(upload_screen)
                                        }
                                        embassy_futures::select::Either::First(Err(())) => {
                                            button_state.discard_wake_press(board.button.is_low());
                                            wm.setup_ap(&mut fs, Some(&mut uart));
                                            upload_screen.is_ap = true;
                                            upload_screen.ssid = None;
                                            upload_screen.ip = None;
                                            upload_screen.improv_state = wm.get_status().3;
                                            web_manager = Some(wm);
                                            ActiveScreen::Upload(upload_screen)
                                        }
                                        embassy_futures::select::Either::Second(()) => {
                                            wm.shutdown(&mut fs).await;
                                            pala_one::power::set_cpu_freq(
                                                pala_one::power::CpuFreq::Low80,
                                            );
                                            button_state.discard_wake_press(board.button.is_low());
                                            ActiveScreen::Library(LibraryScreen::new())
                                        }
                                    }
                                } else {
                                    web_manager = Some(wm);
                                    next_needs_redraw = false;
                                    ActiveScreen::Upload(upload_screen)
                                };
                                last_activity_us = rtc.current_time_us();
                                next_screen
                            } else {
                                pala_one::power::set_cpu_freq(pala_one::power::CpuFreq::Low80);
                                last_activity_us = rtc.current_time_us();
                                ActiveScreen::Library(LibraryScreen::new())
                            }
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
                    current_screen.init(&mut fs, &global_settings);
                    needs_redraw = next_needs_redraw;
                }
            }
        }

        if let ActiveScreen::Upload(ref mut upload_screen) = current_screen {
            if upload_screen.reset_requested {
                upload_screen.reset_requested = false;
                if let Some(wm) = &mut web_manager {
                    wm.clear_error();
                    wm.setup_ap(&mut fs, Some(&mut uart));
                }
                upload_screen.is_ap = true;
                upload_screen.ssid = None;
                upload_screen.ip = None;
                upload_screen.improv_state = Some("Authorized");
                needs_redraw = true;
            }
            if let Some(wm) = &web_manager {
                let (ssid, ip, is_ap, improv_state) = wm.get_status();
                if upload_screen.ssid != ssid
                    || upload_screen.ip != ip
                    || upload_screen.is_ap != is_ap
                    || upload_screen.improv_state != improv_state
                {
                    upload_screen.ssid = ssid;
                    upload_screen.ip = ip;
                    upload_screen.is_ap = is_ap;
                    upload_screen.improv_state = improv_state;
                    needs_redraw = true;
                }
            }
        }

        if needs_redraw && !global_settings.is_locked {
            // Burst to 240 MHz for layout/font rendering, then restore before e-ink busy wait.
            let mut burst = pala_one::power::CpuBurst::new();
            let _ = current_screen.draw(&mut board.display, &mut fs, &global_settings);

            let draw_bar = should_draw_status_bar(&current_screen, &global_settings);
            let now_us = rtc.current_time_us();
            // Cache battery reading for 60s and avoid reading ADC2 while Wi-Fi is active
            if draw_bar
                && web_manager.is_none()
                && now_us.saturating_sub(last_battery_read_us) >= 60_000_000
            {
                last_battery = read_battery_status(
                    &mut adc,
                    &mut battery_pin,
                    &mut board.battery_ctrl,
                    &mut battery_monitor,
                    last_battery,
                );
                last_battery_read_us = now_us;
            }

            if draw_bar {
                draw_status_bar(
                    &mut board.display,
                    current_screen.title(),
                    last_battery,
                    global_settings.dark_mode,
                );
            }

            burst.restore();

            let cadence_due = global_settings.full_refresh_every > 0
                && fast_refresh_count >= global_settings.full_refresh_every;
            if force_full_refresh || cadence_due {
                let _ = board.display.refresh();
                force_full_refresh = false;
                fast_refresh_count = 0;
            } else {
                let _ = board.display.refresh_fast();
                fast_refresh_count = fast_refresh_count.saturating_add(1);
            }
            needs_redraw = false;
        }

        let now_us = rtc.current_time_us();
        if let ActiveScreen::Reader(ref mut reader) = current_screen {
            if (reader.has_dirty_progress() || reader.has_dirty_cache())
                && now_us.saturating_sub(last_activity_us) >= 5_000_000
            {
                reader.flush_progress(&mut fs);
            } else if reader.needs_periodic_flush() {
                reader.flush_offset_only(&mut fs);
            }
            if reader.has_dirty_stats() {
                global_stats.save(&fs);
                reader.mark_stats_saved();
            }
            if !needs_redraw
                && button_state.is_idle()
                && !board.button.is_low()
                && reader.has_pending_prefetch()
            {
                let _burst = pala_one::power::CpuBurst::new();
                reader.prefetch_next_page(&mut fs);
            }
        }

        // Sleep logic: allow Upload mode to sleep after 5 minutes of inactivity
        let sleep_minutes = if matches!(current_screen, ActiveScreen::Upload(_)) {
            if global_settings.sleep_timeout == 0 {
                5
            } else {
                core::cmp::min(global_settings.sleep_timeout, 5)
            }
        } else {
            global_settings.sleep_timeout
        };

        if sleep_minutes > 0 {
            let timeout_us = u64::from(sleep_minutes) * 60 * 1_000_000;
            if now_us.saturating_sub(last_activity_us) > timeout_us {
                prepare_and_sleep(
                    &mut board,
                    &mut fs,
                    &mut global_settings,
                    &global_stats,
                    &mut rtc,
                    &mut current_screen,
                    &mut web_manager,
                    last_battery,
                    false,
                )
                .await;
            }
        }

        // Yield, wait interrupt-driven via WAITI while idle, or poll active Wi-Fi / gestures
        if web_manager
            .as_ref()
            .is_some_and(pala_one::web::WebManager::is_busy)
        {
            embassy_futures::yield_now().await;
        } else if web_manager.is_some() {
            embassy_time::Timer::after(embassy_time::Duration::from_millis(2)).await;
        } else if !needs_redraw
            && button_state.is_idle()
            && !board.button.is_low()
            && !uart.read_ready()
        {
            let mut wait_ms: u64 = 500;
            let now_us = rtc.current_time_us();
            let idle_us = now_us.saturating_sub(last_activity_us);
            if let ActiveScreen::Reader(ref reader) = current_screen
                && (reader.has_dirty_progress() || reader.has_dirty_cache())
            {
                wait_ms = wait_ms
                    .min(5_000_000u64.saturating_sub(idle_us) / 1000)
                    .max(10);
            }
            if sleep_minutes > 0 {
                let timeout_us = u64::from(sleep_minutes) * 60 * 1_000_000;
                wait_ms = wait_ms
                    .min(timeout_us.saturating_sub(idle_us) / 1000)
                    .max(10);
            }
            let _ = embassy_futures::select::select(
                pala_one::input::wait_for_button_edge(),
                embassy_time::Timer::after(embassy_time::Duration::from_millis(wait_ms)),
            )
            .await;
        } else {
            embassy_time::Timer::after(embassy_time::Duration::from_millis(5)).await;
        }
    }
}
