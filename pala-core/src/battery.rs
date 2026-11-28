//! `LiPo` Open-Circuit Voltage (OCV) battery gauge, trimmed-median ADC filtering,
//! EMA smoothing, and charging / low-battery state tracking.
//!
//! Curve and thresholds adapted from `pala-one-firmware/Pala_One_2_1/src/hal/battery.cpp`.

/// Voltage threshold (in mV) above which USB/charger power is considered active.
pub const CHARGING_VOLTAGE_MV: u32 = 4090;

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
    samples.sort_unstable();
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryStatus {
    pub percent: u8,
    pub voltage_mv: u32,
    pub charging: bool,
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

/// Stateful EMA + hysteresis battery monitor matching `pala-one-firmware` behavior.
#[derive(Clone, Copy, Debug)]
pub struct BatteryMonitor {
    filtered_mv: u32,
    pct_shown: u8,
    initialized: bool,
    charging: bool,
    low: bool,
}

impl Default for BatteryMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl BatteryMonitor {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            filtered_mv: 0,
            pct_shown: 100,
            initialized: false,
            charging: false,
            low: false,
        }
    }

    /// Update monitor with a newly sampled battery voltage in millivolts
    /// (already multiplied by the 2:1 board divider).
    pub fn update(&mut self, raw_mv: u32) -> BatteryStatus {
        self.charging = raw_mv >= CHARGING_VOLTAGE_MV;

        // Ignore implausible readings (< 2.8V or > 4.5V) once initialized.
        if !(2800..=4500).contains(&raw_mv) {
            return self.status();
        }

        let clamped_raw = raw_mv.clamp(3000, 4250);
        if self.initialized {
            // Integer EMA with alpha = 0.22 (22 / 100)
            self.filtered_mv = ((22 * clamped_raw) + (78 * self.filtered_mv) + 50) / 100;
            let pct_raw = battery_percent_from_ocv_mv(self.filtered_mv);
            if pct_raw < self.pct_shown {
                self.pct_shown = self.pct_shown.saturating_sub(1);
            } else if pct_raw > self.pct_shown.saturating_add(2) {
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

    #[must_use]
    pub const fn status(&self) -> BatteryStatus {
        BatteryStatus {
            percent: self.pct_shown,
            voltage_mv: self.filtered_mv,
            charging: self.charging,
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
        let s = mon.update(3680); // ~5%
        assert!(s.low);
        assert!(!s.charging);
        assert!(s.percent <= 8);

        let s2 = mon.update(4180); // USB plugged in
        assert!(s2.charging);
    }
}
