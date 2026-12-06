//! Dynamic ESP32-S3 CPU frequency scaling (`80 MHz` idle/reading, `240 MHz` bursts).
//!
//! Keeps the `480 MHz` PLL and `80 MHz` `APB_CLK` intact so `SPI2`, `UART0`, `TIMG0`,
//! and `SYSTIMER` timing stay constant across frequency switches while cutting active
//! CPU power draw during reading and e-ink busy waits.

use core::sync::atomic::{AtomicU8, Ordering};

use esp_hal::peripherals::{GPIO, I2C_ANA_MST, LPWR, SENS, SYSTEM, UART0};

unsafe extern "C" {
    fn ets_update_cpu_frequency(ticks_per_us: u32);
    fn ets_delay_us(us: u32);
    fn esp_rom_regi2c_read(block: u8, block_hostid: u8, reg_add: u8) -> u8;
    fn rom_i2c_writeReg(block: u8, block_hostid: u8, reg_add: u8, indata: u8);
}

#[esp_hal::ram]
fn regi2c_write_mask(block: u8, host: u8, reg: u8, msb: u8, lsb: u8, val: u8) {
    let mask = ((1u16 << (msb - lsb + 1)) - 1) as u8;
    let cur = unsafe { esp_rom_regi2c_read(block, host, reg) };
    let next = (cur & !(mask << lsb)) | ((val & mask) << lsb);
    unsafe { rom_i2c_writeReg(block, host, reg, next) };
}

/// Wakeup source that resumed execution from [`enter_light_sleep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightSleepWake {
    /// Physical `GPIO0` user button press (`EXT1` low-level wake or pre-entry press).
    Button,
    /// Scheduled `RTC` sleep timer expired (e.g., pending flash flush or `sleep_timeout`).
    Timer,
    /// Incoming serial byte activity on `UART0` (`Improv` provisioning).
    Uart,
    /// Sleep request was rejected by a pending hardware wake trigger or minimum duration guard.
    Rejected,
}

#[esp_hal::ram]
fn light_sleep_exec_iram(restore_240mhz: bool) -> bool {
    // 1. Switch CPU off the 480 MHz BBPLL onto the 40 MHz XTAL before powering BBPLL down.
    SYSTEM::regs().sysclk_conf().modify(|_, w| unsafe {
        w.pre_div_cnt().bits(0);
        w.soc_clk_sel().bits(0)
    });
    I2C_ANA_MST::regs()
        .ana_config()
        .modify(|_, w| w.bbpll_pd().set_bit());
    LPWR::regs().options0().modify(|_, w| {
        w.bb_i2c_force_pd()
            .set_bit()
            .bbpll_force_pd()
            .set_bit()
            .bbpll_i2c_force_pd()
            .set_bit()
    });

    // 2. Enter hardware light sleep (do NOT set slp_wakeup on entry).
    LPWR::regs()
        .state0()
        .modify(|_, w| w.sleep_en().set_bit());

    // 3. Wait in IRAM until hardware signals slp_wakeup or slp_reject.
    let rejected = loop {
        let raw = LPWR::regs().int_raw().read();
        if raw.slp_wakeup().bit_is_set() {
            break false;
        }
        if raw.slp_reject().bit_is_set() {
            break true;
        }
        core::hint::spin_loop();
    };

    // 4. Re-power and recalibrate the 480 MHz BBPLL (exact ESP32-S3 clocks.rs sequence).
    I2C_ANA_MST::regs()
        .ana_config()
        .modify(|_, w| w.bbpll_pd().clear_bit());
    LPWR::regs().options0().modify(|_, w| {
        w.bb_i2c_force_pd()
            .clear_bit()
            .bbpll_force_pd()
            .clear_bit()
            .bbpll_i2c_force_pd()
            .clear_bit()
    });

    unsafe {
        rom_i2c_writeReg(0x66, 1, 4, 0x6b);
        rom_i2c_writeReg(0x66, 1, 2, 0x50);
        rom_i2c_writeReg(0x66, 1, 3, 8);
    }
    regi2c_write_mask(0x66, 1, 5, 2, 0, 0);
    regi2c_write_mask(0x66, 1, 5, 6, 4, 0);
    unsafe { rom_i2c_writeReg(0x66, 1, 6, 0x73) };
    regi2c_write_mask(0x66, 1, 9, 1, 0, 3);

    I2C_ANA_MST::regs().ana_conf0().modify(|_, w| {
        w.bbpll_stop_force_high().clear_bit();
        w.bbpll_stop_force_low().set_bit()
    });
    while I2C_ANA_MST::regs()
        .ana_conf0()
        .read()
        .bbpll_cal_done()
        .bit_is_clear()
    {}
    unsafe { ets_delay_us(10) };
    I2C_ANA_MST::regs().ana_conf0().modify(|_, w| {
        w.bbpll_stop_force_high().set_bit();
        w.bbpll_stop_force_low().clear_bit()
    });

    // 5. Restore LDO slaves and switch CPU back onto the calibrated 480 MHz BBPLL.
    LPWR::regs()
        .date()
        .modify(|_, w| unsafe { w.ldo_slave().bits(if restore_240mhz { 0 } else { 3 }) });
    SYSTEM::regs().cpu_per_conf().modify(|_, w| {
        unsafe { w.cpuperiod_sel().bits(if restore_240mhz { 2 } else { 0 }) };
        w.pll_freq_sel().set_bit()
    });
    SYSTEM::regs().sysclk_conf().modify(|_, w| unsafe {
        w.pre_div_cnt().bits(0);
        w.soc_clk_sel().bits(1)
    });
    unsafe { ets_update_cpu_frequency(if restore_240mhz { 240 } else { 80 }) };

    rejected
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

/// Enter ESP32-S3 hardware light sleep for up to `duration`, waking on `GPIO0`, timer, or `UART0`.
///
/// Runs the `XTAL` -> `sleep_en` -> `BBPLL` recalibration sequence entirely from `IRAM` so `SPI`
/// flash and digital clocks can power down safely between page turns while preserving full `RAM`.
pub fn enter_light_sleep(
    rtc: &esp_hal::rtc_cntl::Rtc<'_>,
    button: &mut esp_hal::gpio::Input<'_>,
    duration: core::time::Duration,
) -> LightSleepWake {
    use esp_hal::gpio::{Event, RtcFunction, RtcPin as _, RtcPinWithResistors as _};
    use esp_hal::rtc_cntl::sleep::{RtcSleepConfig, TimerWakeupSource, WakeSource as _, WakeTriggers};

    if duration < core::time::Duration::from_millis(20) {
        return LightSleepWake::Rejected;
    }

    // Drain any buffered log/Improv TX bytes before gating UART0 clock.
    for _ in 0..10_000 {
        if UART0::regs().status().read().txfifo_cnt().bits() == 0 {
            break;
        }
        core::hint::spin_loop();
    }

    critical_section::with(|_| {
        if button.is_low() || crate::input::has_queued_edges() {
            return LightSleepWake::Button;
        }

        button.unlisten();
        button.clear_interrupt();

        SENS::regs()
            .sar_peri_clk_gate_conf()
            .modify(|_, w| w.iomux_clk_en().set_bit());

        // Route GPIO0 to the RTC domain with internal pull-up for reliable EXT1 low-level wake.
        let wakeup_pin = unsafe { esp_hal::gpio::AnyPin::steal(0) };
        wakeup_pin.rtc_set_config(true, true, RtcFunction::Rtc);
        wakeup_pin.rtcio_pulldown(false);
        wakeup_pin.rtcio_pullup(true);

        let rtc_cntl = LPWR::regs();
        unsafe {
            rtc_cntl
                .ext_wakeup1()
                .modify(|_, w| w.ext_wakeup1_status_clr().set_bit());
            rtc_cntl
                .ext_wakeup1()
                .modify(|_, w| w.ext_wakeup1_sel().bits(1));
            rtc_cntl
                .ext_wakeup_conf()
                .modify(|_, w| w.ext_wakeup1_lv().clear_bit());
        }

        let mut triggers = WakeTriggers::default();
        let mut dummy_cfg = RtcSleepConfig::default();
        TimerWakeupSource::new(duration).apply(rtc, &mut triggers, &mut dummy_cfg);

        let mut wakeup_bits: u32 = (1 << 1) | (1 << 3); // EXT1 | TIMER
        let reject_bits: u32 = (1 << 1) | (1 << 3);
        let rxd0_high = (GPIO::regs().in1().read().bits() & (1 << (44 - 32))) != 0;
        if rxd0_high {
            UART0::regs()
                .sleep_conf()
                .modify(|_, w| unsafe { w.active_threshold().bits(3) });
            wakeup_bits |= 1 << 6; // UART0
        }

        rtc_cntl.dig_pwc().modify(|_, w| {
            w.dg_wrap_pd_en()
                .clear_bit()
                .cpu_top_pd_en()
                .clear_bit()
                .dg_peri_pd_en()
                .clear_bit()
                .wifi_force_pu()
                .clear_bit()
                .wifi_pd_en()
                .set_bit()
                .lslp_mem_force_pu()
                .clear_bit()
        });
        rtc_cntl.dig_iso().modify(|_, w| {
            w.wifi_force_noiso()
                .clear_bit()
                .wifi_force_iso()
                .clear_bit()
        });
        rtc_cntl.pwc().modify(|_, w| w.pd_en().clear_bit());
        rtc_cntl.options0().modify(|_, w| {
            w.bbpll_force_pu()
                .clear_bit()
                .bbpll_i2c_force_pu()
                .clear_bit()
                .bb_i2c_force_pu()
                .clear_bit()
                .xtl_force_pu()
                .clear_bit()
        });
        rtc_cntl.clk_conf().modify(|_, w| {
            w.ck8m_force_pu()
                .clear_bit()
                .xtal_global_force_nogating()
                .clear_bit()
        });
        rtc_cntl.sdio_conf().modify(|_, w| {
            w.sdio_force().clear_bit();
            w.sdio_reg_pd_en().clear_bit()
        });
        rtc_cntl
            .regulator_drv_ctrl()
            .modify(|_, w| unsafe { w.dg_vdd_drv_b_slp().bits(0xF) });
        rtc_cntl.rtc().modify(|_, w| w.regulator_force_pu().clear_bit());
        rtc_cntl.bias_conf().modify(|_, w| unsafe {
            w.dbg_atten_deep_slp()
                .bits(5)
                .bias_sleep_deep_slp()
                .set_bit()
                .pd_cur_deep_slp()
                .set_bit()
                .dbg_atten_monitor()
                .bits(0)
                .bias_sleep_monitor()
                .clear_bit()
                .pd_cur_monitor()
                .clear_bit()
        });

        regi2c_write_mask(0x6d, 1, 5, 4, 0, 23);
        regi2c_write_mask(0x6d, 1, 7, 4, 0, 23);

        unsafe {
            rtc_cntl.slp_reject_conf().modify(|_, w| {
                w.deep_slp_reject_en()
                    .clear_bit()
                    .light_slp_reject_en()
                    .set_bit()
                    .sleep_reject_ena()
                    .bits(reject_bits)
            });
            rtc_cntl
                .wakeup_state()
                .modify(|_, w| w.wakeup_ena().bits(wakeup_bits));
            rtc_cntl
                .reset_state()
                .modify(|_, w| w.procpu_stat_vector_sel().set_bit());
            rtc_cntl.int_clr().write(|w| {
                w.slp_wakeup()
                    .clear_bit_by_one()
                    .slp_reject()
                    .clear_bit_by_one()
            });
            rtc_cntl
                .state0()
                .modify(|_, w| w.slp_wakeup().clear_bit().slp_reject().clear_bit());
        }

        // Re-check GPIO0 just before IRAM entry so a press during setup is never missed.
        if button.is_low() {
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
                rtc_cntl
                    .ext_wakeup1()
                    .modify(|_, w| w.ext_wakeup1_status_clr().set_bit());
                rtc_cntl.wakeup_state().modify(|_, w| w.wakeup_ena().bits(0));
            }
            rtc_cntl
                .dig_iso()
                .modify(|_, w| w.wifi_force_iso().set_bit());
            rtc_cntl
                .dig_pwc()
                .modify(|_, w| w.wifi_force_pd().set_bit());
            wakeup_pin.rtc_set_config(true, false, RtcFunction::Rtc);
            button.clear_interrupt();
            button.listen(Event::AnyEdge);
            return LightSleepWake::Button;
        }

        let rejected = light_sleep_exec_iram(current_cpu_freq() == CpuFreq::High240);
        let cause = rtc_cntl.slp_wakeup_cause().read().wakeup_cause().bits();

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
            rtc_cntl.int_clr().write(|w| {
                w.main_timer()
                    .clear_bit_by_one()
                    .slp_wakeup()
                    .clear_bit_by_one()
                    .slp_reject()
                    .clear_bit_by_one()
            });
            rtc_cntl
                .ext_wakeup1()
                .modify(|_, w| w.ext_wakeup1_status_clr().set_bit());
            rtc_cntl.wakeup_state().modify(|_, w| w.wakeup_ena().bits(0));
            rtc_cntl
                .state0()
                .modify(|_, w| w.slp_wakeup().clear_bit().slp_reject().clear_bit());
        }

        rtc_cntl
            .dig_iso()
            .modify(|_, w| w.wifi_force_iso().set_bit());
        rtc_cntl
            .dig_pwc()
            .modify(|_, w| w.wifi_force_pd().set_bit());

        wakeup_pin.rtc_set_config(true, false, RtcFunction::Rtc);
        button.clear_interrupt();
        button.listen(Event::AnyEdge);

        if button.is_low() || (!rejected && (cause & (1 << 1)) != 0) {
            LightSleepWake::Button
        } else if rejected {
            LightSleepWake::Rejected
        } else if (cause & (1 << 6)) != 0 {
            LightSleepWake::Uart
        } else {
            LightSleepWake::Timer
        }
    })
}
