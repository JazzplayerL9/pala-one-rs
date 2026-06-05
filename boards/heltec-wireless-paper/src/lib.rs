#![no_std]

pub use embedded_graphics;

use embedded_hal_bus::spi::{ExclusiveDevice, DeviceError};
use embedded_hal::delay::DelayNs;
use esp_hal::delay::Delay;
use esp_hal::gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull};
use esp_hal::peripherals::Peripherals;
use esp_hal::spi::{master::{Config as SpiConfig, Spi}, Mode};
use esp_hal::time::Rate;
use esp_hal::Blocking;
use log::info;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
};

pub type EpaperSpi<'d> = ExclusiveDevice<
    Spi<'d, Blocking>,
    Output<'d>,
    Delay,
>;

pub type DisplayError = DeviceError<esp_hal::spi::Error, core::convert::Infallible>;

pub struct HeltecDisplay<'d> {
    pub spi: EpaperSpi<'d>,
    pub busy: Input<'d>,
    pub rst: Output<'d>,
    pub dc: Output<'d>,
    pub buffer: [u8; 4000],
}

impl<'d> HeltecDisplay<'d> {
    pub fn new(
        spi: EpaperSpi<'d>,
        busy: Input<'d>,
        rst: Output<'d>,
        dc: Output<'d>,
    ) -> Self {
        Self {
            spi,
            busy,
            rst,
            dc,
            buffer: [0u8; 4000],
        }
    }

    pub fn send_command(&mut self, cmd: u8) -> Result<(), DisplayError> {
        self.dc.set_low();
        embedded_hal::spi::SpiDevice::write(&mut self.spi, &[cmd])?;
        Ok(())
    }

    pub fn send_data(&mut self, data: &[u8]) -> Result<(), DisplayError> {
        self.dc.set_high();
        embedded_hal::spi::SpiDevice::write(&mut self.spi, data)?;
        Ok(())
    }

    pub fn reset(&mut self, delay: &mut Delay) -> Result<(), DisplayError> {
        self.rst.set_low();
        delay.delay_ms(10);
        self.rst.set_high();
        delay.delay_ms(10);
        self.wait_until_idle();

        self.send_command(0x12)?;
        self.wait_until_idle();
        Ok(())
    }

    pub fn wait_until_idle(&self) {
        while self.busy.is_high() {
            // Spin wait
        }
    }

    pub fn init(&mut self, delay: &mut Delay) -> Result<(), DisplayError> {
        self.reset(delay)?;

        // configFull
        self.send_command(0x37)?;
        self.send_data(&[0x00, 0x80, 0x03, 0x0E])?;

        self.send_command(0x3C)?;
        self.send_data(&[0x01])?;

        self.wait_until_idle();
        Ok(())
    }

    pub fn clear_buffer(&mut self, color: BinaryColor) {
        let val = if color.is_on() { 0xFF } else { 0x00 };
        self.buffer.fill(val);
    }

    pub fn refresh(&mut self) -> Result<(), DisplayError> {
        self.do_refresh(false)
    }

    pub fn refresh_fast(&mut self) -> Result<(), DisplayError> {
        self.do_refresh(true)
    }

    fn do_refresh(&mut self, fast: bool) -> Result<(), DisplayError> {
        let mut out_buf = [0u8; 4000];
        let mut idx = 0;
        for x in 0..250 {
            for y in (0..16).rev() {
                let current_byte = self.buffer[x + y * 250];
                let shifted = if y == 0 {
                    current_byte << 6
                } else {
                    let prev_byte = self.buffer[x + (y - 1) * 250];
                    (current_byte << 6) | (prev_byte >> 2)
                };
                out_buf[idx] = !shifted;
                idx += 1;
            }
        }

        // Configure waveforms
        if fast {
            self.send_command(0x37)?;
            self.send_data(&[0x00, 0x80, 0x03, 0x0E])?;
            self.send_command(0x3C)?;
            self.send_data(&[0x80])?;
        } else {
            self.send_command(0x37)?;
            self.send_data(&[0x00, 0x80, 0x03, 0x0E])?;
            self.send_command(0x3C)?;
            self.send_data(&[0x01])?;
        }
        self.wait_until_idle();

        // Set data entry mode
        self.send_command(0x11)?;
        self.send_data(&[0x03])?; // Left to Right, Top to Bottom

        // Set memory area (X: 0..15, Y: 0..249)
        self.send_command(0x44)?;
        self.send_data(&[0x00, 0x0F])?; // 16 bytes wide
        self.send_command(0x45)?;
        self.send_data(&[0x00, 0xF9])?; // 250 pixels tall (Y start, Y end)

        // Set memory cursor to 0,0
        self.send_command(0x4E)?;
        self.send_data(&[0x00])?;
        self.send_command(0x4F)?;
        self.send_data(&[0x00])?;

        // Send black data (new frame)
        self.send_command(0x24)?;
        self.send_data(&out_buf)?;

        if !fast {
            // Set memory cursor back to 0,0 for second buffer
            self.send_command(0x4E)?;
            self.send_data(&[0x00])?;
            self.send_command(0x4F)?;
            self.send_data(&[0x00])?;
            
            self.send_command(0x26)?;
            self.send_data(&out_buf)?;
        }

        // Activate update
        self.send_command(0x22)?;
        if fast {
            self.send_data(&[0xFF])?;
        } else {
            self.send_data(&[0xF7])?;
        }

        self.send_command(0x20)?;
        self.wait_until_idle();

        if fast {
            // Set memory cursor back to 0,0 for red buffer
            self.send_command(0x4E)?;
            self.send_data(&[0x00])?;
            self.send_command(0x4F)?;
            self.send_data(&[0x00])?;

            // For fast refresh, store the new frame into the red memory buffer 
            // so it can be used as the "previous frame" for the NEXT partial update.
            self.send_command(0x26)?;
            self.send_data(&out_buf)?;
            // Terminate frame write silently
            self.send_command(0x7F)?;
            self.wait_until_idle();
        }

        Ok(())
    }
}

impl<'d> DrawTarget for HeltecDisplay<'d> {
    type Color = BinaryColor;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            let x = point.x;
            let y = point.y;
            if x >= 0 && x < 250 && y >= 0 && y < 122 {
                let x = x as usize;
                let y = y as usize;
                // Rotate 180 degrees to match correct physical display orientation
                let rx = 249 - x;
                let ry = 121 - y;

                let page = ry / 8;
                let bit = ry % 8;
                let idx = rx + page * 250;

                if color.is_on() {
                    self.buffer[idx] |= 1 << bit;
                } else {
                    self.buffer[idx] &= !(1 << bit);
                }
            }
        }
        Ok(())
    }
}

impl<'d> OriginDimensions for HeltecDisplay<'d> {
    fn size(&self) -> Size {
        Size::new(250, 122)
    }
}

pub struct HeltecWirelessPaper<'d> {
    pub display: HeltecDisplay<'d>,
    pub button: Input<'d>,
    pub adc2: esp_hal::peripherals::ADC2<'d>,
    pub battery_adc: esp_hal::peripherals::GPIO20<'d>,
    pub battery_ctrl: Output<'d>,
    pub vext: Output<'d>,
    pub uart0: esp_hal::peripherals::UART0<'d>,
    pub tx_pin: esp_hal::peripherals::GPIO43<'d>,
    pub rx_pin: esp_hal::peripherals::GPIO44<'d>,
}

impl<'d> HeltecWirelessPaper<'d> {
    pub fn new(peripherals: Peripherals) -> Self {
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

        info!("BSP: Initializing SPI config...");
        // 2. Setup SPI Config for E0213A367 (6MHz Mode 0)
        let spi_config = SpiConfig::default()
            .with_frequency(Rate::from_mhz(6))
            .with_mode(Mode::_0);

        info!("BSP: Initializing SPI peripheral...");
        // 3. Initialize SPI bus (SCK = GPIO3, MOSI = GPIO2)
        let spi_bus = Spi::new(peripherals.SPI2, spi_config)
            .unwrap()
            .with_sck(peripherals.GPIO3)
            .with_mosi(peripherals.GPIO2);

        info!("BSP: Initializing Chip Select pin...");
        // 4. CS = GPIO4 (Active LOW)
        let cs = Output::new(
            peripherals.GPIO4,
            Level::High,
            OutputConfig::default(),
        );

        // 5. Wrap SPI and CS in ExclusiveDevice
        let spi_device = ExclusiveDevice::new(spi_bus, cs, Delay::new()).unwrap();

        info!("BSP: Initializing E-ink control pins...");
        // 6. Initialize display control pins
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
        );

        display.init(&mut delay).unwrap();

        info!("BSP: Initializing buttons and battery reader...");
        // 8. Initialize other board components
        let button = Input::new(
            peripherals.GPIO0,
            InputConfig::default().with_pull(Pull::Up),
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
            adc2,
            battery_adc,
            battery_ctrl,
            vext,
            uart0: peripherals.UART0,
            tx_pin: peripherals.GPIO43,
            rx_pin: peripherals.GPIO44,
        }
    }
}
