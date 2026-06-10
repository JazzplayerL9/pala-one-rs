use littlefs2::fs::Filesystem;
use crate::storage::PalaStorage;

#[derive(Clone, Copy)]
pub struct DeviceSettings {
    pub font_size: u8,         // 0=Small, 1=Medium, 2=Large
    pub sleep_timeout: u8,     // Minutes: 1, 5, 15, 30, 0=Never
    pub dark_mode: bool,       // true=Black bg, false=White bg
    pub margins: u8,           // 0=Narrow, 1=Normal, 2=Wide
    pub is_locked: bool,       // true=Screen is locked
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            font_size: 1,
            sleep_timeout: 15,
            dark_mode: false,
            margins: 1,
            is_locked: false,
        }
    }
}

impl DeviceSettings {
    pub fn load(fs: &Filesystem<'_, PalaStorage>) -> Self {
        let mut settings = Self::default();
        let _ = fs.open_file_and_then(littlefs2::path!(".settings"), |file| {
            let mut buf = [0u8; 5];
            if file.read(&mut buf).unwrap_or(0) >= 4 {
                settings.font_size = buf[0];
                settings.sleep_timeout = buf[1];
                settings.dark_mode = buf[2] != 0;
                settings.margins = buf[3];
                if buf.len() > 4 {
                    settings.is_locked = buf[4] != 0;
                }
            }
            Ok(())
        });
        settings
    }

    pub fn save(&self, fs: &Filesystem<'_, PalaStorage>) {
        let _ = fs.open_file_with_options_and_then(
            |o| o.read(true).write(true).create(true).truncate(true),
            littlefs2::path!(".settings"),
            |file| {
                let buf = [
                    self.font_size,
                    self.sleep_timeout,
                    self.dark_mode as u8,
                    self.margins,
                    self.is_locked as u8,
                ];
                file.write(&buf)?;
                Ok(())
            }
        );
    }
}

pub fn load_wifi_credentials(
    fs: &Filesystem<'_, PalaStorage>
) -> Option<(alloc::string::String, alloc::string::String)> {
    let mut ssid = alloc::string::String::new();
    let mut password = alloc::string::String::new();

    let ssid_ok = fs.open_file_and_then(littlefs2::path!(".wifi_ssid"), |file| {
        use littlefs2::io::Read;
        let mut buf = [0u8; 128];
        let bytes_read = file.read(&mut buf).unwrap_or(0);
        if bytes_read > 0 {
            if let Ok(s) = alloc::string::String::from_utf8(buf[..bytes_read].to_vec()) {
                ssid = s;
                return Ok(true);
            }
        }
        Ok(false)
    }).unwrap_or(false);

    let pass_ok = fs.open_file_and_then(littlefs2::path!(".wifi_pass"), |file| {
        use littlefs2::io::Read;
        let mut buf = [0u8; 128];
        let bytes_read = file.read(&mut buf).unwrap_or(0);
        if bytes_read > 0 {
            if let Ok(s) = alloc::string::String::from_utf8(buf[..bytes_read].to_vec()) {
                password = s;
                return Ok(true);
            }
        }
        Ok(false)
    }).unwrap_or(false);

    if ssid_ok {
        Some((ssid, password))
    } else {
        None
    }
}

pub fn save_wifi_credentials(
    fs: &Filesystem<'_, PalaStorage>,
    ssid: &str,
    password: &str,
) {
    let _ = fs.open_file_with_options_and_then(
        |o| o.read(true).write(true).create(true).truncate(true),
        littlefs2::path!(".wifi_ssid"),
        |file| {
            file.write(ssid.as_bytes())?;
            Ok(())
        }
    );
    let _ = fs.open_file_with_options_and_then(
        |o| o.read(true).write(true).create(true).truncate(true),
        littlefs2::path!(".wifi_pass"),
        |file| {
            file.write(password.as_bytes())?;
            Ok(())
        }
    );
}

