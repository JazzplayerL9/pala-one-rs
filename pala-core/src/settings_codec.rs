#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceSettings {
    pub font_size: u8,     // 0=8pt, 1=10pt, 2=12pt, 3=14pt
    pub sleep_timeout: u8, // Minutes: 1, 5, 15, 30, 0=Never
    pub dark_mode: bool,   // true=Black bg, false=White bg
    pub margins: u8,       // 0=Narrow, 1=Normal, 2=Wide
    pub is_locked: bool,   // true=Screen is locked
    pub rotate_180: bool,  // true=Rotate display 180 degrees
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            font_size: 1,
            sleep_timeout: 15,
            dark_mode: false,
            margins: 1,
            is_locked: false,
            rotate_180: false,
        }
    }
}

impl DeviceSettings {
    #[must_use]
    pub fn from_bytes(buf: &[u8]) -> Self {
        let mut settings = Self::default();
        if buf.len() >= 4 {
            settings.font_size = buf[0];
            settings.sleep_timeout = buf[1];
            settings.dark_mode = buf[2] != 0;
            settings.margins = buf[3];
            if buf.len() >= 5 {
                settings.is_locked = buf[4] != 0;
            }
            if buf.len() >= 6 {
                settings.rotate_180 = buf[5] != 0;
            }
        }
        settings
    }

    #[must_use]
    pub fn to_bytes(&self) -> [u8; 6] {
        [
            self.font_size,
            self.sleep_timeout,
            u8::from(self.dark_mode),
            self.margins,
            u8::from(self.is_locked),
            u8::from(self.rotate_180),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_legacy_and_v2_settings() {
        let legacy = [2, 30, 1, 0, 1];
        let parsed = DeviceSettings::from_bytes(&legacy);
        assert_eq!(parsed.font_size, 2);
        assert_eq!(parsed.sleep_timeout, 30);
        assert!(parsed.dark_mode);
        assert_eq!(parsed.margins, 0);
        assert!(parsed.is_locked);
        assert!(!parsed.rotate_180);

        let full = DeviceSettings {
            rotate_180: true,
            ..parsed
        };
        assert_eq!(DeviceSettings::from_bytes(&full.to_bytes()), full);
    }
}
