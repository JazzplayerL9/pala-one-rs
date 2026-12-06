use embedded_hal_bus::spi::{ExclusiveDevice, DeviceError};
use embedded_hal::delay::DelayNs;
use esp_hal::delay::Delay;
use esp_hal::gpio::{Input, Output};
use esp_hal::spi::master::Spi;
use esp_hal::Blocking;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
};

use crate::board::BoardRevision;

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
    pub revision: BoardRevision,
    pub rotated: bool,
}

impl<'d> HeltecDisplay<'d> {
    #[must_use]
    pub fn new(
        spi: EpaperSpi<'d>,
        busy: Input<'d>,
        rst: Output<'d>,
        dc: Output<'d>,
        revision: BoardRevision,
    ) -> Self {
        Self {
            spi,
            busy,
            rst,
            dc,
            buffer: [0u8; 4000],
            revision,
            rotated: false,
        }
    }

    pub fn set_rotated(&mut self, rotated: bool) {
        self.rotated = rotated;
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
        let start = esp_hal::time::Instant::now();
        let timeout = esp_hal::time::Duration::from_secs(5);
        match self.revision {
            BoardRevision::V1_1 => {
                while self.busy.is_low() && start.elapsed() < timeout {
                    // Spin wait with safety timeout
                }
            }
            BoardRevision::V1_2 => {
                while self.busy.is_high() && start.elapsed() < timeout {
                    // Spin wait with safety timeout
                }
            }
        }
    }

    pub fn init(&mut self, delay: &mut Delay) -> Result<(), DisplayError> {
        self.reset(delay)?;

        match self.revision {
            BoardRevision::V1_1 => {
                self.send_command(0x00)?; // Panel Setting
                self.send_data(&[0b11 << 6 | 1 << 4 | 1 << 3 | 1 << 2 | 1 << 1 | 1])?;
                self.send_command(0x50)?; // VCOM & Data Interval
                self.send_data(&[0b10 << 6 | 0b11 << 4 | 0b0111])?;
            }
            BoardRevision::V1_2 => {
                // configFull
                self.send_command(0x37)?;
                self.send_data(&[0x00, 0x80, 0x03, 0x0E])?;

                self.send_command(0x3C)?;
                self.send_data(&[0x01])?;
            }
        }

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

    /// Seed the display controller's previous-frame RAM with `self.buffer` without updating
    /// the physical panel, so the next `refresh_fast()` after a Keep-Page wake diffs cleanly.
    pub fn sync_previous_frame(&mut self) -> Result<(), DisplayError> {
        match self.revision {
            BoardRevision::V1_1 => {
                self.send_command(0x10)?;
                self.send_frame_data()?;
            }
            BoardRevision::V1_2 => {
                self.wait_until_idle();
                self.send_command(0x11)?;
                self.send_data(&[0x03])?;
                self.send_command(0x44)?;
                self.send_data(&[0x00, 0x0F])?;
                self.send_command(0x45)?;
                self.send_data(&[0x00, 0xF9])?;
                self.send_command(0x4E)?;
                self.send_data(&[0x00])?;
                self.send_command(0x4F)?;
                self.send_data(&[0x00])?;
                self.send_command(0x26)?;
                self.send_frame_data()?;
                self.send_command(0x7F)?;
                self.wait_until_idle();
            }
        }
        Ok(())
    }

    /// Put the e-ink display controller into hardware deep-sleep mode.
    pub fn sleep(&mut self, delay: &mut Delay) -> Result<(), DisplayError> {
        self.wait_until_idle();
        match self.revision {
            BoardRevision::V1_2 => {
                self.send_command(0x10)?;
                self.send_data(&[0x01])?;
            }
            BoardRevision::V1_1 => {
                self.send_command(0x07)?;
                self.send_data(&[0xA5])?;
            }
        }
        delay.delay_ms(10);
        Ok(())
    }

    fn send_frame_data(&mut self) -> Result<(), DisplayError> {
        // Stream 32 columns (512 bytes) at a time to halve SPI transactions while keeping stack tiny
        let mut chunk = [0u8; 512];
        let mut x = 0;
        while x < 250 {
            let cols = core::cmp::min(32, 250 - x);
            let mut idx = 0;
            for cx in x..(x + cols) {
                for y in (0..16).rev() {
                    let current_byte = self.buffer[cx + y * 250];
                    let shifted = if y == 0 {
                        current_byte << 6
                    } else {
                        let prev_byte = self.buffer[cx + (y - 1) * 250];
                        (current_byte << 6) | (prev_byte >> 2)
                    };
                    chunk[idx] = !shifted;
                    idx += 1;
                }
            }
            self.send_data(&chunk[..idx])?;
            x += cols;
        }
        Ok(())
    }

    fn do_refresh(&mut self, fast: bool) -> Result<(), DisplayError> {
        match self.revision {
            BoardRevision::V1_1 => {
                self.send_command(0x13)?; // Write "RED / NEW" memory
                self.send_frame_data()?;

                if !fast {
                    self.send_command(0x10)?; // Write "BLACK / OLD" memory
                    self.send_frame_data()?;
                }
                
                // Activate
                self.send_command(0x04)?;
                self.wait_until_idle();
                self.send_command(0x12)?;
                self.wait_until_idle();
                self.send_command(0x02)?;
            }
            BoardRevision::V1_2 => {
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
                self.send_frame_data()?;

                if !fast {
                    // Set memory cursor back to 0,0 for second buffer
                    self.send_command(0x4E)?;
                    self.send_data(&[0x00])?;
                    self.send_command(0x4F)?;
                    self.send_data(&[0x00])?;
                    
                    self.send_command(0x26)?;
                    self.send_frame_data()?;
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
                    self.send_frame_data()?;
                    // Terminate frame write silently
                    self.send_command(0x7F)?;
                    self.wait_until_idle();
                }
            }
        }

        Ok(())
    }
}

impl DrawTarget for HeltecDisplay<'_> {
    type Color = BinaryColor;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(point, color) in pixels {
            let x = point.x;
            let y = point.y;
            if (0..250).contains(&x) && (0..122).contains(&y) {
                let x = x as usize;
                let y = y as usize;
                let rx = if self.rotated { 249 - x } else { x };
                let ry = if self.rotated { 121 - y } else { y };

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

    fn clear(&mut self, color: Self::Color) -> Result<(), Self::Error> {
        self.clear_buffer(color);
        Ok(())
    }
}

impl OriginDimensions for HeltecDisplay<'_> {
    fn size(&self) -> Size {
        Size::new(250, 122)
    }
}
