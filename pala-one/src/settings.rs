use littlefs2::fs::Filesystem;
use crate::storage::PalaStorage;
pub use pala_core::settings_codec::DeviceSettings;

pub fn load_settings(fs: &Filesystem<'_, PalaStorage>) -> DeviceSettings {
    let mut settings = DeviceSettings::default();
    let _ = fs.open_file_and_then(littlefs2::path!(".settings"), |file| {
        let mut buf = [0u8; DeviceSettings::SERIALIZED_LEN];
        let n = file.read(&mut buf).unwrap_or(0);
        if n >= 4 {
            settings = DeviceSettings::from_bytes(&buf[..n]);
        }
        Ok(())
    });
    settings
}

pub fn save_settings(settings: &DeviceSettings, fs: &Filesystem<'_, PalaStorage>) {
    let _ = fs.open_file_with_options_and_then(
        |o| o.read(true).write(true).create(true).truncate(true),
        littlefs2::path!(".settings"),
        |file| {
            let buf = settings.to_bytes();
            file.write(&buf)?;
            Ok(())
        },
    );
}

pub fn load_wifi_credentials(
    fs: &Filesystem<'_, PalaStorage>
) -> Option<(alloc::string::String, alloc::string::String)> {
    let mut ssid = alloc::string::String::new();
    let mut password = alloc::string::String::new();

    let ssid_ok = fs.open_file_and_then(littlefs2::path!(".wifi_ssid"), |file| {
        let mut buf = [0u8; 128];
        let bytes_read = file.read(&mut buf).unwrap_or(0);
        if bytes_read > 0
            && let Ok(s) = alloc::string::String::from_utf8(buf[..bytes_read].to_vec()) {
                ssid = s;
                return Ok(true);
            }
        Ok(false)
    }).unwrap_or(false);

    let _ = fs.open_file_and_then(littlefs2::path!(".wifi_pass"), |file| {
        let mut buf = [0u8; 128];
        let bytes_read = file.read(&mut buf).unwrap_or(0);
        if bytes_read > 0
            && let Ok(s) = alloc::string::String::from_utf8(buf[..bytes_read].to_vec()) {
                password = s;
                return Ok(true);
            }
        Ok(false)
    });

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

