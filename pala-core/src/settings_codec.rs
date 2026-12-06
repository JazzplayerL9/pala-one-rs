/// Persistent user preferences and typography configuration (`/.settings`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct DeviceSettings {
    /// Font size preset (`0` = 8pt, `1` = 10pt, `2` = 12pt, `3` = 14pt).
    pub font_size: u8,
    /// Inactivity sleep timeout in minutes (`1`, `2`, `5`, `15`, `30`, or `0` = Never).
    pub sleep_timeout: u8,
    /// Polarity inversion (`true` = white text on black background).
    pub dark_mode: bool,
    /// Horizontal reading margins (`0` = Narrow, `1` = Normal, `2` = Wide).
    pub margins: u8,
    /// Whether the device requires a wake-hold unlock sequence.
    pub is_locked: bool,
    /// Rotate the 250×122 display framebuffer by 180 degrees.
    pub rotate_180: bool,
    /// Reading status bar visibility (`0` = Full, `1` = Minimal, `2` = Hidden).
    pub status_bar_mode: u8,
    /// Extra pixel spacing added between wrapped lines (`0..=3`).
    pub line_spacing: u8,
    /// Render half-height blank lines between paragraphs.
    pub half_para_gaps: bool,
    /// Bold the leading ~40% of each word for Bionic Reading.
    pub bionic_reading: bool,
    /// Reader font family (`0` = Helvetica, `1` = `OpenDyslexic`).
    pub font_family: u8,
    /// Keep the active reading page visible when entering deep sleep.
    pub keep_page_on_sleep: bool,
    /// Fast-refresh interval between full anti-ghosting refreshes (`0` = Off, `10`, `20`, `50`).
    pub full_refresh_every: u8,
    /// Indent the first line of wrapped paragraphs by 12 px.
    pub para_indent: bool,
    /// Full-justify eligible wrapped prose lines.
    pub justify: bool,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            font_size: 1,
            sleep_timeout: 2,
            dark_mode: false,
            margins: 1,
            is_locked: false,
            rotate_180: false,
            status_bar_mode: 0,
            line_spacing: 0,
            half_para_gaps: false,
            bionic_reading: false,
            font_family: 0,
            keep_page_on_sleep: false,
            full_refresh_every: 20,
            para_indent: false,
            justify: false,
        }
    }
}

impl DeviceSettings {
    /// Binary payload size in bytes (`15`) for current [`DeviceSettings`] records.
    pub const SERIALIZED_LEN: usize = 15;

    const fn normalize_sleep_timeout(raw: u8) -> u8 {
        match raw {
            0 | 1 | 2 | 5 | 15 | 30 => raw,
            _ => 5,
        }
    }

    const fn normalize_full_refresh(raw: u8) -> u8 {
        match raw {
            0 | 10 | 20 | 50 => raw,
            _ => 20,
        }
    }

    /// Decode `DeviceSettings` from `4..=15` bytes, normalizing out-of-range values.
    #[must_use]
    pub fn from_bytes(buf: &[u8]) -> Self {
        let mut settings = Self::default();
        if buf.len() >= 4 {
            settings.font_size = buf[0].min(3);
            settings.sleep_timeout = Self::normalize_sleep_timeout(buf[1]);
            settings.dark_mode = buf[2] != 0;
            settings.margins = buf[3].min(2);
            if buf.len() >= 5 {
                settings.is_locked = buf[4] != 0;
            }
            if buf.len() >= 6 {
                settings.rotate_180 = buf[5] != 0;
            }
            if buf.len() >= 7 {
                settings.status_bar_mode = buf[6].min(2);
            }
            if buf.len() >= 8 {
                settings.line_spacing = buf[7].min(3);
            }
            if buf.len() >= 9 {
                settings.half_para_gaps = buf[8] != 0;
            }
            if buf.len() >= 10 {
                settings.bionic_reading = buf[9] != 0;
            }
            if buf.len() >= 11 {
                settings.font_family = buf[10].min(1);
            }
            if buf.len() >= 12 {
                settings.keep_page_on_sleep = buf[11] != 0;
            }
            if buf.len() >= 13 {
                settings.full_refresh_every = Self::normalize_full_refresh(buf[12]);
            }
            if buf.len() >= 14 {
                settings.para_indent = buf[13] != 0;
            }
            if buf.len() >= 15 {
                settings.justify = buf[14] != 0;
            }
        }
        settings
    }

    /// Encode normalized settings into a fixed 15-byte payload.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; Self::SERIALIZED_LEN] {
        [
            self.font_size.min(3),
            Self::normalize_sleep_timeout(self.sleep_timeout),
            u8::from(self.dark_mode),
            self.margins.min(2),
            u8::from(self.is_locked),
            u8::from(self.rotate_180),
            self.status_bar_mode.min(2),
            self.line_spacing.min(3),
            u8::from(self.half_para_gaps),
            u8::from(self.bionic_reading),
            self.font_family.min(1),
            u8::from(self.keep_page_on_sleep),
            Self::normalize_full_refresh(self.full_refresh_every),
            u8::from(self.para_indent),
            u8::from(self.justify),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_legacy_and_v3_settings() {
        let legacy = [2, 30, 1, 0, 1];
        let parsed = DeviceSettings::from_bytes(&legacy);
        assert_eq!(parsed.font_size, 2);
        assert_eq!(parsed.sleep_timeout, 30);
        assert!(parsed.dark_mode);
        assert_eq!(parsed.margins, 0);
        assert!(parsed.is_locked);
        assert!(!parsed.rotate_180);
        assert_eq!(parsed.status_bar_mode, 0);
        assert_eq!(parsed.line_spacing, 0);
        assert!(!parsed.half_para_gaps);
        assert!(!parsed.bionic_reading);
        assert_eq!(parsed.font_family, 0);
        assert!(!parsed.keep_page_on_sleep);
        assert_eq!(parsed.full_refresh_every, 20);
        assert!(!parsed.para_indent);
        assert!(!parsed.justify);

        let full = DeviceSettings {
            rotate_180: true,
            status_bar_mode: 2,
            line_spacing: 3,
            half_para_gaps: true,
            bionic_reading: true,
            font_family: 1,
            keep_page_on_sleep: true,
            full_refresh_every: 50,
            para_indent: true,
            justify: true,
            ..parsed
        };
        assert_eq!(DeviceSettings::from_bytes(&full.to_bytes()), full);
    }

    #[test]
    fn clamps_out_of_range_values() {
        let garbage = [99, 7, 1, 50, 0, 0, 99, 99, 1, 1, 99, 1, 77];
        let parsed = DeviceSettings::from_bytes(&garbage);
        assert_eq!(parsed.font_size, 3);
        assert_eq!(parsed.sleep_timeout, 5);
        assert_eq!(parsed.margins, 2);
        assert_eq!(parsed.status_bar_mode, 2);
        assert_eq!(parsed.line_spacing, 3);
        assert_eq!(parsed.font_family, 1);
        assert_eq!(parsed.full_refresh_every, 20);
    }
}
