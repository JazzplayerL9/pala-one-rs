use esp_hal::delay::Delay;
use esp_hal::gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::peripherals::Peripherals;
use esp_hal::spi::{master::{Config as SpiConfig, Spi}, Mode};
use esp_hal::Blocking;
use esp_hal::time::Rate;
use embedded_hal_bus::spi::ExclusiveDevice;
use embedded_hal::delay::DelayNs;
use log::info;

use crate::display::HeltecDisplay;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BoardRevision {
    V1_1,
    V1_2,
}

pub struct HeltecWirelessPaper<'d> {
    pub display: HeltecDisplay<'d>,
    pub button: Input<'d>,
    pub adc2: Option<esp_hal::peripherals::ADC2<'d>>,
    pub battery_adc: Option<esp_hal::peripherals::GPIO20<'d>>,
    pub battery_ctrl: Output<'d>,
    pub vext: Output<'d>,
    pub uart0: esp_hal::peripherals::UART0<'d>,
    pub tx_pin: esp_hal::peripherals::GPIO43<'d>,
    pub rx_pin: esp_hal::peripherals::GPIO44<'d>,
    
    // Configured LoRa SPI Bus
    pub lora_spi: Spi<'d, Blocking>,
    // LoRa Control Pins
    pub lora_cs: Output<'d>,
    pub lora_rst: Output<'d>,
    pub lora_busy: Input<'d>,
    pub lora_dio1: Input<'d>,
    
    // Onboard LED
    pub led: Output<'d>,
    
    pub revision: BoardRevision,
}

impl HeltecWirelessPaper<'_> {
    #[must_use]
    #[allow(clippy::unwrap_used)]
    pub fn new(peripherals: Peripherals, revision: BoardRevision) -> Self {
        info!("BSP: Enabling Vext power rail...");
        // 1. Initialize Vext (Active LOW to enable power for display/peripherals)
        let vext = Output::new(
            peripherals.GPIO45,
            Level::Low,
            OutputConfig::default(),
        );

        // Allow some time for the power rail and display controller to stabilize
        let mut delay = Delay::new();
        info!("BSP: Waiting 500ms for power rail to stabilize...");
        delay.delay_ms(500);

        info!("BSP: Initializing Display SPI config...");
        // 2. Setup SPI Config for E0213A367 / Display (6MHz Mode 0)
        let spi_config = SpiConfig::default()
            .with_frequency(Rate::from_mhz(6))
            .with_mode(Mode::_0);

        let spi_bus = Spi::new(peripherals.SPI2, spi_config)
            .unwrap()
            .with_sck(peripherals.GPIO3)
            .with_mosi(peripherals.GPIO2);

        let cs = Output::new(
            peripherals.GPIO4,
            Level::High,
            OutputConfig::default(),
        );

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

        let _ = display.init(&mut delay);

        info!("BSP: Initializing LoRa SPI and control pins...");
        // Setup LoRa SPI on SPI3
        let lora_spi_config = SpiConfig::default()
            .with_frequency(Rate::from_mhz(8))
            .with_mode(Mode::_0);
            
        let lora_spi = Spi::new(peripherals.SPI3, lora_spi_config)
            .unwrap()
            .with_sck(peripherals.GPIO9)
            .with_mosi(peripherals.GPIO10)
            .with_miso(peripherals.GPIO11);

        let lora_cs = Output::new(
            peripherals.GPIO8,
            Level::High,
            OutputConfig::default(),
        );
        
        let lora_rst = Output::new(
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
        let battery_ctrl = Output::new(
            peripherals.GPIO19,
            Level::High,
            OutputConfig::default(),
        );

        info!("BSP: Initialization complete!");
        Self {
            display,
            button,
            adc2: Some(adc2),
            battery_adc: Some(battery_adc),
            battery_ctrl,
            vext,
            uart0: peripherals.UART0,
            tx_pin: peripherals.GPIO43,
            rx_pin: peripherals.GPIO44,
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
    /// This prevents current leakage through the display or `LoRa` SPI lines.
    pub fn prepare_for_sleep(&mut self) {
        info!("BSP: Preparing for deep sleep...");
        
        // 1. Turn off Vext to kill power to display and external peripherals
        self.vext.set_high(); // Active LOW, so HIGH turns it off
        
        // 2. Put LoRa into reset state to prevent leakage
        self.lora_rst.set_low();
        
        // 3. Ensure display control pins are pulled low so they don't backpower the unpowered display controller
        self.display.dc.set_low();
        self.display.rst.set_low();
        
        info!("BSP: Sleep preparation complete.");
    }
}
