use littlefs2::fs::Filesystem;
use littlefs2::io::Write as _;
use crate::storage::PalaStorage;
pub use pala_core::settings_codec::DeviceSettings;

fn read_all_file(file: &littlefs2::fs::File<'_, '_, PalaStorage>, buf: &mut [u8]) -> usize {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
    total
}

pub fn load_settings(fs: &Filesystem<'_, PalaStorage>) -> DeviceSettings {
    let mut settings = DeviceSettings::default();
    let _ = fs.open_file_and_then(littlefs2::path!(".settings"), |file| {
        let mut buf = [0u8; DeviceSettings::SERIALIZED_LEN];
        let n = read_all_file(file, &mut buf);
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
            file.write_all(&buf)?;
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
        let bytes_read = read_all_file(file, &mut buf);
        if bytes_read > 0
            && let Ok(s) = alloc::string::String::from_utf8(buf[..bytes_read].to_vec()) {
                ssid = s;
                return Ok(true);
            }
        Ok(false)
    }).unwrap_or(false);

    let _ = fs.open_file_and_then(littlefs2::path!(".wifi_pass"), |file| {
        let mut buf = [0u8; 128];
        let bytes_read = read_all_file(file, &mut buf);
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
            file.write_all(ssid.as_bytes())?;
            Ok(())
        }
    );
    let _ = fs.open_file_with_options_and_then(
        |o| o.read(true).write(true).create(true).truncate(true),
        littlefs2::path!(".wifi_pass"),
        |file| {
            file.write_all(password.as_bytes())?;
            Ok(())
        }
    );
}

pub fn clear_wifi_credentials(fs: &Filesystem<'_, PalaStorage>) {
    let _ = fs.remove(littlefs2::path!(".wifi_ssid"));
    let _ = fs.remove(littlefs2::path!(".wifi_pass"));
}

pub fn save_last_book(fs: &Filesystem<'_, PalaStorage>, filename: &str) {
    let _ = fs.open_file_with_options_and_then(
        |o| o.write(true).create(true).truncate(true),
        littlefs2::path!("/.last_book"),
        |file| {
            file.write_all(filename.as_bytes())?;
            Ok(())
        },
    );
}

fn read_book_marker_raw(
    fs: &Filesystem<'_, PalaStorage>,
    marker_path: &littlefs2::path::Path,
) -> Option<alloc::string::String> {
    let mut name = None;
    let _ = fs.open_file_and_then(marker_path, |file| {
        let mut buf = [0u8; 64];
        let len = read_all_file(file, &mut buf);
        if len > 0
            && let Ok(s) = core::str::from_utf8(&buf[..len])
        {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                name = Some(alloc::string::String::from(trimmed));
            }
        }
        Ok(())
    });
    name
}

fn book_exists(fs: &Filesystem<'_, PalaStorage>, book: &str) -> bool {
    let mut path_buf = [0u8; 64];
    path_buf[0] = b'/';
    let bytes = book.as_bytes();
    if bytes.len() > 62 {
        return false;
    }
    path_buf[1..=bytes.len()].copy_from_slice(bytes);
    path_buf[1 + bytes.len()] = 0;
    core::str::from_utf8(&path_buf[..=(1 + bytes.len())])
        .ok()
        .and_then(|s| littlefs2::path::Path::from_str_with_nul(s).ok())
        .is_some_and(|path| fs.metadata(path).is_ok())
}

#[must_use]
pub fn load_last_book(fs: &Filesystem<'_, PalaStorage>) -> Option<alloc::string::String> {
    let book = read_book_marker_raw(fs, littlefs2::path!("/.last_book"))?;
    book_exists(fs, &book).then_some(book)
}

pub fn save_wake_book(fs: &Filesystem<'_, PalaStorage>, filename: &str) {
    let _ = fs.open_file_with_options_and_then(
        |o| o.write(true).create(true).truncate(true),
        littlefs2::path!("/.wake_book"),
        |file| {
            file.write_all(filename.as_bytes())?;
            Ok(())
        },
    );
}

pub fn clear_wake_book(fs: &Filesystem<'_, PalaStorage>) {
    let _ = fs.remove(littlefs2::path!("/.wake_book"));
}

#[must_use]
pub fn take_wake_book(fs: &Filesystem<'_, PalaStorage>) -> Option<alloc::string::String> {
    let book = read_book_marker_raw(fs, littlefs2::path!("/.wake_book"))?;
    clear_wake_book(fs);
    book_exists(fs, &book).then_some(book)
}

pub fn clear_last_book_if_matches(fs: &Filesystem<'_, PalaStorage>, filename: &str) {
    if read_book_marker_raw(fs, littlefs2::path!("/.last_book")).as_deref() == Some(filename) {
        let _ = fs.remove(littlefs2::path!("/.last_book"));
    }
    if read_book_marker_raw(fs, littlefs2::path!("/.wake_book")).as_deref() == Some(filename) {
        clear_wake_book(fs);
    }
}

pub fn rename_last_book_if_matches(
    fs: &Filesystem<'_, PalaStorage>,
    old_name: &str,
    new_name: &str,
) {
    if read_book_marker_raw(fs, littlefs2::path!("/.last_book")).as_deref() == Some(old_name) {
        save_last_book(fs, new_name);
    }
    if read_book_marker_raw(fs, littlefs2::path!("/.wake_book")).as_deref() == Some(old_name) {
        save_wake_book(fs, new_name);
    }
}

