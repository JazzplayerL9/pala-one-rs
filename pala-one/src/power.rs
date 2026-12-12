//! Dynamic ESP32-S3 CPU frequency scaling (`80 MHz` idle/reading, `240 MHz` bursts).
//!
//! Keeps the `480 MHz` PLL and `80 MHz` `APB_CLK` intact so `SPI2`, `UART0`, `TIMG0`,
//! and `SYSTIMER` timing stay constant across frequency switches while cutting active
//! CPU power draw during reading and e-ink busy waits.

use core::sync::atomic::{AtomicU8, Ordering};

use esp_hal::peripherals::{APB_SARADC, LPWR, SENS, SYSTEM};

unsafe extern "C" {
    fn ets_update_cpu_frequency(ticks_per_us: u32);
}

/// Supported runtime CPU frequencies on the 480 MHz PLL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CpuFreq {
    /// Power-saving `80 MHz` mode (with LDO slaves stepped down) for reading and idle waits.
    Low80 = 80,
    /// Full-speed `240 MHz` mode for page layout bursts, `.pbt` decoding, and Wi-Fi.
    High240 = 240,
}

static CURRENT_FREQ_MHZ: AtomicU8 = AtomicU8::new(CpuFreq::High240 as u8);

/// Return the currently configured CPU frequency.
#[must_use]
fn current_cpu_freq() -> CpuFreq {
    if CURRENT_FREQ_MHZ.load(Ordering::Relaxed) == CpuFreq::Low80 as u8 {
        CpuFreq::Low80
    } else {
        CpuFreq::High240
    }
}

/// Switch the ESP32-S3 CPU clock between 80 MHz and 240 MHz while keeping APB at 80 MHz.
pub fn set_cpu_freq(target: CpuFreq) {
    critical_section::with(|_| {
        let cur = CURRENT_FREQ_MHZ.load(Ordering::Relaxed);
        if cur == target as u8 {
            return;
        }

        match target {
            CpuFreq::High240 => {
                // Open all 6 LDO slaves (0x7 >> 3 = 0) before raising frequency from 80 -> 240 MHz.
                LPWR::regs()
                    .date()
                    .modify(|_, w| unsafe { w.ldo_slave().bits(0) });
                SYSTEM::regs().cpu_per_conf().modify(|_, w| {
                    unsafe { w.cpuperiod_sel().bits(2) };
                    w.pll_freq_sel().set_bit()
                });
                unsafe { ets_update_cpu_frequency(240) };
                CURRENT_FREQ_MHZ.store(CpuFreq::High240 as u8, Ordering::Relaxed);
            }
            CpuFreq::Low80 => {
                SYSTEM::regs().cpu_per_conf().modify(|_, w| {
                    unsafe { w.cpuperiod_sel().bits(0) };
                    w.pll_freq_sel().set_bit()
                });
                unsafe { ets_update_cpu_frequency(80) };
                // Step LDO slaves down (0x7 >> 1 = 3) once clock is at 80 MHz.
                LPWR::regs()
                    .date()
                    .modify(|_, w| unsafe { w.ldo_slave().bits(3) });
                CURRENT_FREQ_MHZ.store(CpuFreq::Low80 as u8, Ordering::Relaxed);
            }
        }
    });
}

/// RAII guard that boosts CPU frequency to 240 MHz and restores the prior speed on exit.
pub struct CpuBurst {
    previous: CpuFreq,
    active: bool,
}

impl Default for CpuBurst {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuBurst {
    /// Boost to 240 MHz if not already there, saving the previous frequency to restore later.
    #[must_use]
    pub fn new() -> Self {
        let previous = current_cpu_freq();
        if previous != CpuFreq::High240 {
            set_cpu_freq(CpuFreq::High240);
        }
        Self {
            previous,
            active: true,
        }
    }

    /// Restore the saved CPU frequency early (e.g., before an e-ink busy wait).
    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        self.active = false;
        if current_cpu_freq() != self.previous {
            set_cpu_freq(self.previous);
        }
    }
}

impl Drop for CpuBurst {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Gate SAR ADC / TSENS / RTC I2C clocks and force SAR ADC & AMP off for minimal standby/sleep draw.
pub fn power_down_sar_adc() {
    let sensors = SENS::regs();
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

/// Release SAR2 arbitration and restore FSM power + sensor clocks so `esp-phy` / Wi-Fi RF
/// calibration, PWDET TX power tracking, and temperature compensation work normally.
pub fn release_sar_adc_for_wifi() {
    let sensors = SENS::regs();
    sensors
        .sar_meas2_mux()
        .modify(|_, w| w.sar2_rtc_force().clear_bit());
    APB_SARADC::regs()
        .arb_ctrl()
        .modify(|_, w| w.rtc_force().clear_bit());
    sensors.sar_power_xpd_sar().modify(|_, w| unsafe {
        w.sarclk_en().set_bit();
        w.force_xpd_sar().bits(0b00)
    });
    sensors
        .sar_meas1_ctrl1()
        .modify(|_, w| unsafe { w.force_xpd_amp().bits(0b00) });
    sensors.sar_peri_clk_gate_conf().modify(|_, w| {
        w.saradc_clk_en().set_bit();
        w.tsens_clk_en().set_bit();
        w.rtc_i2c_clk_en().set_bit()
    });
}
