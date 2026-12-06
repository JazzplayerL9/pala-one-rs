use esp_hal::delay::Delay;
use esp_hal::gpio::{Flex, Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::peripherals::{LPWR, Peripherals, RTC_IO, SENS};
use esp_hal::spi::{master::{Config as SpiConfig, Spi}, Mode};
use esp_hal::Blocking;
use esp_hal::time::Rate;
use embedded_hal_bus::spi::ExclusiveDevice;
use embedded_hal::delay::DelayNs;
use log::{info, warn};

use crate::display::HeltecDisplay;

/// Hardware revision of the Heltec Wireless Paper board.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BoardRevision {
    /// Original v1.1 panel and power-sequence timing.
    V1_1,
    /// Revised v1.2 panel with faster partial-update LUT support.
    V1_2,
}

/// Owned peripheral handles and display driver for the Heltec Wireless Paper board.
pub struct HeltecWirelessPaper<'d> {
    /// 250×122 monochrome e-paper display driver.
    pub display: HeltecDisplay<'d>,
    /// User push-button (`GPIO0`, active low).
    pub button: Input<'d>,
    /// `ADC2` peripheral handle used for battery voltage sampling.
    pub adc2: Option<esp_hal::peripherals::ADC2<'d>>,
    /// Battery voltage divider analog pin (`GPIO20`, `2:1` resistor divider).
    pub battery_adc: Option<esp_hal::peripherals::GPIO20<'d>>,
    /// Battery divider enable pin (`GPIO19`, driven low only during measurement).
    pub battery_ctrl: Flex<'d>,
    /// External peripheral power rail enable (`GPIO45`, active low).
    pub vext: Output<'d>,
    /// USB/serial `UART0` peripheral handle for Improv provisioning.
    pub uart0: Option<esp_hal::peripherals::UART0<'d>>,
    /// `UART0` TX pin (`GPIO43`).
    pub tx_pin: Option<esp_hal::peripherals::GPIO43<'d>>,
    /// `UART0` RX pin (`GPIO44`).
    pub rx_pin: Option<esp_hal::peripherals::GPIO44<'d>>,

    /// Configured SX1262 `LoRa` `SPI3` bus.
    pub lora_spi: Spi<'d, Blocking>,
    /// SX1262 `LoRa` SPI chip select (`GPIO8`).
    pub lora_cs: Output<'d>,
    /// SX1262 `LoRa` hardware reset (`GPIO12`).
    pub lora_rst: Output<'d>,
    /// SX1262 `LoRa` busy indicator (`GPIO13`).
    pub lora_busy: Input<'d>,
    /// SX1262 `LoRa` DIO1 interrupt line (`GPIO14`).
    pub lora_dio1: Input<'d>,

    /// Onboard status LED (`GPIO18`).
    pub led: Output<'d>,

    /// Configured board hardware revision (`V1_1` or `V1_2`).
    pub revision: BoardRevision,
}

impl HeltecWirelessPaper<'_> {
    /// Initialize all board peripherals, power down the SX1262 radio, and reset/init the e-ink panel.
    #[must_use]
    pub fn new(peripherals: Peripherals, revision: BoardRevision) -> Self {
        reset_rtc_pads_on_boot();

        info!("BSP: Enabling Vext power rail...");
        // 1. Initialize Vext (Active LOW to enable power for display/peripherals)
        let vext = Output::new(
            peripherals.GPIO45,
            Level::Low,
            OutputConfig::default(),
        );

        // Allow time for the Vext power rail and display controller to stabilize
        let mut delay = Delay::new();
        delay.delay_ms(150);

        info!("BSP: Initializing Display SPI config...");
        // 2. Setup SPI Config for E0213A367 / Display (10MHz Mode 0; panel supports up to 20MHz write)
        let spi_config = SpiConfig::default()
            .with_frequency(Rate::from_mhz(10))
            .with_mode(Mode::_0);

        #[allow(clippy::unwrap_used)]
        let spi_bus = Spi::new(peripherals.SPI2, spi_config)
            .unwrap()
            .with_sck(peripherals.GPIO3)
            .with_mosi(peripherals.GPIO2);

        let cs = Output::new(
            peripherals.GPIO4,
            Level::High,
            OutputConfig::default(),
        );

        #[allow(clippy::unwrap_used)]
        let spi_device = ExclusiveDevice::new(spi_bus, cs, Delay::new()).unwrap();

        info!("BSP: Initializing E-ink control pins...");
        let busy = Input::new(
            peripherals.GPIO7,
            InputConfig::default().with_pull(Pull::Up),
        );
        let rst = Output::new(
            peripherals.GPIO6,
            Level::High,
            OutputConfig::default(),
        );
        let dc = Output::new(
            peripherals.GPIO5,
            Level::Low,
            OutputConfig::default(),
        );

        info!("BSP: Initializing custom E-ink display driver...");
        let mut display = HeltecDisplay::new(
            spi_device,
            busy,
            rst,
            dc,
            revision,
        );

        if let Err(err) = display.init(&mut delay) {
            warn!("BSP: Display init error: {err:?}");
        }

        info!("BSP: Initializing LoRa SPI and control pins...");
        // Setup LoRa SPI on SPI3
        let lora_spi_config = SpiConfig::default()
            .with_frequency(Rate::from_mhz(8))
            .with_mode(Mode::_0);

        #[allow(clippy::unwrap_used)]
        let mut lora_spi = Spi::new(peripherals.SPI3, lora_spi_config)
            .unwrap()
            .with_sck(peripherals.GPIO9)
            .with_mosi(peripherals.GPIO10)
            .with_miso(peripherals.GPIO11);

        let mut lora_cs = Output::new(
            peripherals.GPIO8,
            Level::High,
            OutputConfig::default(),
        );
        
        let mut lora_rst = Output::new(
            peripherals.GPIO12,
            Level::High,
            OutputConfig::default(),
        );
        
        let lora_busy = Input::new(
            peripherals.GPIO13,
            InputConfig::default().with_pull(Pull::None),
        );
        
        let lora_dio1 = Input::new(
            peripherals.GPIO14,
            InputConfig::default().with_pull(Pull::None),
        );

        // Put the SX1262 into cold sleep (~0.6 uA vs ~1.6 mA standby) since it stays powered by VDD_3V3
        sleep_lora_radio(&mut lora_spi, &mut lora_cs, &mut lora_rst, &lora_busy, &mut delay);

        info!("BSP: Initializing buttons, LED, and battery reader...");
        let button = Input::new(
            peripherals.GPIO0,
            InputConfig::default().with_pull(Pull::Up),
        );
        let led = Output::new(
            peripherals.GPIO18,
            Level::Low,
            OutputConfig::default(),
        );
        let battery_adc = peripherals.GPIO20;
        let adc2 = peripherals.ADC2;
        // High-Z when idle so VBAT (up to 4.2V) cannot forward-bias the P-MOSFET / ESD diode
        let mut battery_ctrl = Flex::new(peripherals.GPIO19);
        battery_ctrl.apply_input_config(&InputConfig::default().with_pull(Pull::None));
        battery_ctrl.apply_output_config(&OutputConfig::default());
        battery_ctrl.set_low();
        battery_ctrl.set_output_enable(false);
        battery_ctrl.set_input_enable(false);

        info!("BSP: Initialization complete!");
        Self {
            display,
            button,
            adc2: Some(adc2),
            battery_adc: Some(battery_adc),
            battery_ctrl,
            vext,
            uart0: Some(peripherals.UART0),
            tx_pin: Some(peripherals.GPIO43),
            rx_pin: Some(peripherals.GPIO44),
            lora_spi,
            lora_cs,
            lora_rst,
            lora_busy,
            lora_dio1,
            led,
            revision,
        }
    }
    
    /// Safely powers down peripherals and prepares the board for deep sleep.
    /// This prevents current leakage through the display, battery divider, or `LoRa` SPI lines.
    pub fn prepare_for_sleep(&mut self) {
        info!("BSP: Preparing for deep sleep...");
        let mut delay = Delay::new();

        // 1. Put the e-ink controller into deep sleep before cutting Vext
        if let Err(err) = self.display.sleep(&mut delay) {
            warn!("BSP: Display sleep error: {err:?}");
        }

        // 2. Turn off Vext (active LOW) and pull display control pins low so they don't backpower
        self.vext.set_high();
        delay.delay_ms(10);
        self.display.dc.set_low();
        self.display.rst.set_low();

        // 3. Ensure battery divider stays high-Z and LED stays off
        self.battery_ctrl.set_output_enable(false);
        self.led.set_low();

        // 4. Keep SX1262 CS and NRESET HIGH and latch via RTC pad hold so the radio stays asleep
        self.lora_cs.set_high();
        self.lora_rst.set_high();
        LPWR::regs().pad_hold().modify(|_, w| {
            w.touch_pad8().set_bit();
            w.touch_pad12().set_bit()
        });

        // 5. Isolate unused RTC GPIOs (SPI, BUSY Pull::Up, LED, ADC) to prevent sleep leakage
        isolate_rtc_pads_for_sleep();

        info!("BSP: Sleep preparation complete.");
    }
}

fn enable_iomux_clk() {
    SENS::regs()
        .sar_peri_clk_gate_conf()
        .modify(|_, w| w.iomux_clk_en().set_bit());
}

macro_rules! clear_rtc_pad {
    ($pad:expr) => {
        $pad.modify(|_, w| w.mux_sel().clear_bit().rue().clear_bit().rde().clear_bit());
    };
}

macro_rules! isolate_rtc_pad {
    ($pad:expr) => {
        $pad.modify(|_, w| unsafe {
            w.fun_ie()
                .clear_bit()
                .rue()
                .clear_bit()
                .rde()
                .clear_bit()
                .mux_sel()
                .set_bit()
                .fun_sel()
                .bits(0)
        });
    };
}

/// Clear any deep-sleep RTC pad holds and route RTC GPIOs back to digital `IO_MUX` on boot.
fn reset_rtc_pads_on_boot() {
    enable_iomux_clk();

    LPWR::regs().pad_hold().write(|w| unsafe { w.bits(0) });

    let rtcio = RTC_IO::regs();
    // Preserve GPIO0 RTC pull-up so button wakeup cannot float LOW in light/deep sleep
    rtcio
        .touch_pad(0)
        .modify(|_, w| w.mux_sel().clear_bit().rde().clear_bit().rue().set_bit());
    for idx in 1..=14usize {
        clear_rtc_pad!(rtcio.touch_pad(idx));
    }
    clear_rtc_pad!(rtcio.pad_dac2());
    clear_rtc_pad!(rtcio.rtc_pad19());
    clear_rtc_pad!(rtcio.rtc_pad20());
}

/// Issue SX1262 `SetSleep` (cold start, 0x84 0x00) to minimize `VDD_3V3` standby draw.
fn sleep_lora_radio(
    spi: &mut Spi<'_, Blocking>,
    cs: &mut Output<'_>,
    rst: &mut Output<'_>,
    busy: &Input<'_>,
    delay: &mut Delay,
) {
    cs.set_high();
    rst.set_low();
    delay.delay_ms(2);
    rst.set_high();
    delay.delay_ms(5);

    for _ in 0..50 {
        if busy.is_low() {
            break;
        }
        delay.delay_ms(1);
    }

    cs.set_low();
    let _ = spi.write(&[0x84, 0x00]);
    cs.set_high();
    delay.delay_ms(1);
}

/// Isolate display/LoRa/LED/ADC RTC-domain pads before deep sleep (leaves GPIO0/8/12 intact).
fn isolate_rtc_pads_for_sleep() {
    const ISOLATE_TOUCH_PADS: [usize; 11] = [2, 3, 4, 5, 6, 7, 9, 10, 11, 13, 14];
    const ISOLATE_MASK: u32 = (1 << 2)
        | (1 << 3)
        | (1 << 4)
        | (1 << 5)
        | (1 << 6)
        | (1 << 7)
        | (1 << 9)
        | (1 << 10)
        | (1 << 11)
        | (1 << 13)
        | (1 << 14)
        | (1 << 18)
        | (1 << 19)
        | (1 << 20);

    enable_iomux_clk();

    let rtcio = RTC_IO::regs();

    rtcio
        .enable_w1tc()
        .write(|w| unsafe { w.enable_w1tc().bits(ISOLATE_MASK) });

    for idx in ISOLATE_TOUCH_PADS {
        isolate_rtc_pad!(rtcio.touch_pad(idx));
    }
    isolate_rtc_pad!(rtcio.pad_dac2());
    isolate_rtc_pad!(rtcio.rtc_pad19());
    isolate_rtc_pad!(rtcio.rtc_pad20());
}
