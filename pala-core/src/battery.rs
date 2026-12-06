//! `LiPo` Open-Circuit Voltage (OCV) battery gauge, trimmed-median ADC filtering,
//! EMA smoothing, and charging / low-battery state tracking.
//!
//! Curve and thresholds adapted from `pala-one-firmware/Pala_One_2_1/src/hal/battery.cpp`.

/// Static voltage threshold (in mV) above a rested unplugged `LiPo` (4.20 V max),
/// indicating active USB/charger float voltage.
pub const CHARGING_VOLTAGE_MV: u32 = 4230;
/// Hysteresis release threshold (in mV) below which static high-voltage charging clears.
const CHARGING_RELEASE_MV: u32 = 4205;
/// Sudden upward voltage jump (in mV) indicating USB was plugged in mid-session.
const PLUG_JUMP_MV: u32 = 40;
/// Sudden downward voltage drop (in mV) indicating USB was unplugged.
const UNPLUG_DROP_MV: u32 = 35;

/// 20-point single-cell `LiPo` OCV table (millivolts -> percentage), descending by voltage.
const OCV_LUT: &[(u32, u8)] = &[
    (4200, 100),
    (4150, 95),
    (4110, 90),
    (4080, 85),
    (4050, 80),
    (4020, 75),
    (3990, 70),
    (3960, 62),
    (3930, 55),
    (3900, 48),
    (3870, 40),
    (3840, 32),
    (3810, 24),
    (3780, 18),
    (3750, 13),
    (3720, 9),
    (3690, 6),
    (3650, 4),
    (3550, 2),
    (3400, 0),
];

/// Compute trimmed mean from 11 ADC samples (drop 2 lowest and 2 highest, average middle 7).
#[must_use]
pub fn trimmed_mean_mv(mut samples: [u16; 11]) -> u32 {
    crate::insertion_sort_by(&mut samples, Ord::cmp);
    let mut sum: u32 = 0;
    for &v in &samples[2..9] {
        sum += u32::from(v);
    }
    sum / 7
}

/// Convert battery cell voltage in millivolts to state-of-charge percentage (0..=100)
/// via piecewise linear interpolation over the `LiPo` OCV lookup table.
#[must_use]
pub fn battery_percent_from_ocv_mv(mv: u32) -> u8 {
    if mv >= OCV_LUT[0].0 {
        return 100;
    }
    if mv <= OCV_LUT[OCV_LUT.len() - 1].0 {
        return 0;
    }
    for pair in OCV_LUT.windows(2) {
        let (v_hi, p_hi) = pair[0];
        let (v_lo, p_lo) = pair[1];
        if mv <= v_hi && mv >= v_lo {
            let span_v = v_hi - v_lo;
            let span_p = u32::from(p_hi - p_lo);
            let numer = (mv - v_lo) * span_p + (span_v / 2);
            let pct = u32::from(p_lo) + (numer / span_v);
            return pct.min(100) as u8;
        }
    }
    0
}

/// Filtered battery telemetry snapshot returned by [`BatteryMonitor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryStatus {
    /// Smoothed state-of-charge percentage (`0..=100`).
    pub percent: u8,
    /// Filtered battery terminal voltage in millivolts.
    pub voltage_mv: u32,
    /// `true` while charging or recently jumped on USB power.
    pub charging: bool,
    /// `true` when battery percentage is at or below the low-battery hysteresis threshold.
    pub low: bool,
}

impl Default for BatteryStatus {
    fn default() -> Self {
        Self {
            percent: 100,
            voltage_mv: 4200,
            charging: false,
            low: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChargeState {
    Discharging,
    HighVoltage,
    PlugJump,
}

/// Stateful EMA + hysteresis battery monitor with strict charging detection.
#[derive(Clone, Copy, Debug)]
pub struct BatteryMonitor {
    filtered_mv: u32,
    prev_raw_mv: u32,
    peak_charge_mv: u32,
    pct_shown: u8,
    initialized: bool,
    charge_state: ChargeState,
    low: bool,
}

impl Default for BatteryMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl BatteryMonitor {
    /// Construct an uninitialized battery monitor ready for the first ADC reading.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            filtered_mv: 0,
            prev_raw_mv: 0,
            peak_charge_mv: 0,
            pct_shown: 100,
            initialized: false,
            charge_state: ChargeState::Discharging,
            low: false,
        }
    }

    /// Update monitor with a newly sampled battery voltage in millivolts
    /// (already multiplied by the 2:1 board divider).
    pub fn update(&mut self, raw_mv: u32) -> BatteryStatus {
        // Ignore implausible readings (< 2.8V or > 4.6V) once initialized.
        if !(2800..=4600).contains(&raw_mv) {
            return self.status();
        }

        if raw_mv >= CHARGING_VOLTAGE_MV {
            self.charge_state = ChargeState::HighVoltage;
            self.peak_charge_mv = self.peak_charge_mv.max(raw_mv);
        } else if self.initialized {
            match self.charge_state {
                ChargeState::PlugJump => {
                    self.peak_charge_mv = self.peak_charge_mv.max(raw_mv);
                    if raw_mv.saturating_add(UNPLUG_DROP_MV) <= self.prev_raw_mv
                        || raw_mv.saturating_add(UNPLUG_DROP_MV + 10) <= self.peak_charge_mv
                    {
                        self.charge_state = ChargeState::Discharging;
                        self.peak_charge_mv = 0;
                    }
                }
                ChargeState::HighVoltage => {
                    if raw_mv < CHARGING_RELEASE_MV {
                        self.charge_state = ChargeState::Discharging;
                        self.peak_charge_mv = 0;
                    }
                }
                ChargeState::Discharging => {
                    if raw_mv >= self.prev_raw_mv.saturating_add(PLUG_JUMP_MV) {
                        self.charge_state = ChargeState::PlugJump;
                        self.peak_charge_mv = raw_mv;
                    }
                }
            }
        } else {
            self.charge_state = ChargeState::Discharging;
        }
        self.prev_raw_mv = raw_mv;

        let clamped_raw = raw_mv.clamp(3000, 4250);
        if self.initialized {
            // Integer EMA with alpha = 0.22 (22 / 100)
            self.filtered_mv = ((22 * clamped_raw) + (78 * self.filtered_mv) + 50) / 100;
            let pct_raw = battery_percent_from_ocv_mv(self.filtered_mv);
            if pct_raw < self.pct_shown {
                self.pct_shown = self.pct_shown.saturating_sub(1);
            } else if pct_raw > self.pct_shown.saturating_add(2)
                || (pct_raw == 100 && self.pct_shown < 100)
            {
                self.pct_shown = (self.pct_shown + 1).min(100);
            }
        } else {
            self.filtered_mv = clamped_raw;
            self.pct_shown = battery_percent_from_ocv_mv(self.filtered_mv);
            self.initialized = true;
        }

        if !self.low && self.pct_shown <= 8 {
            self.low = true;
        } else if self.low && self.pct_shown >= 12 {
            self.low = false;
        }

        self.status()
    }

    /// Return the latest filtered [`BatteryStatus`] snapshot without sampling the ADC.
    #[must_use]
    pub const fn status(&self) -> BatteryStatus {
        BatteryStatus {
            percent: self.pct_shown,
            voltage_mv: self.filtered_mv,
            charging: !matches!(self.charge_state, ChargeState::Discharging),
            low: self.low,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocv_curve_endpoints_and_midpoint() {
        assert_eq!(battery_percent_from_ocv_mv(4250), 100);
        assert_eq!(battery_percent_from_ocv_mv(4200), 100);
        assert_eq!(battery_percent_from_ocv_mv(3900), 48);
        assert_eq!(battery_percent_from_ocv_mv(3885), 44);
        assert_eq!(battery_percent_from_ocv_mv(3400), 0);
        assert_eq!(battery_percent_from_ocv_mv(3100), 0);
    }

    #[test]
    fn trimmed_mean_drops_outliers() {
        let samples = [100, 150, 2000, 2000, 2000, 2000, 2000, 2000, 2000, 4095, 4095];
        assert_eq!(trimmed_mean_mv(samples), 2000);
    }

    #[test]
    fn monitor_tracks_charging_and_low_hysteresis() {
        let mut mon = BatteryMonitor::new();
        let s = mon.update(3680); // ~5%, unplugged
        assert!(s.low);
        assert!(!s.charging);
        assert!(s.percent <= 8);

        // Plugged in mid-session: sharp upward jump triggers charging
        let s2 = mon.update(3820);
        assert!(s2.charging);

        // Unplugged mid-session: sharp drop clears charging immediately
        let s3 = mon.update(3750);
        assert!(!s3.charging);
    }

    #[test]
    fn freshly_charged_unplugged_battery_does_not_show_charging() {
        let mut mon = BatteryMonitor::new();
        let s = mon.update(4180); // 98% unplugged LiPo
        assert!(!s.charging);
        assert!(s.percent >= 95);

        // Active USB float voltage (> 4.23V) shows charging
        let s2 = mon.update(4240);
        assert!(s2.charging);

        // Unplugging drops back to 4.18V -> clears charging
        let s3 = mon.update(4180);
        assert!(!s3.charging);
    }

    #[test]
    fn reaches_100_percent_from_98_when_charging() {
        let mut mon = BatteryMonitor::new();
        let mut s = mon.update(4175); // ~98%
        assert!(s.percent >= 97 && s.percent < 100);
        for _ in 0..32 {
            s = mon.update(4250);
        }
        assert_eq!(s.percent, 100);
        assert!(s.charging);
    }
}
