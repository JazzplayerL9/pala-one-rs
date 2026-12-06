//! `LittleFS2` NOR-flash storage driver for the ESP32-S3 `spiffs` partition.
//!
//! Maps a 6.50 MiB region starting at flash offset `0x180000` (`4096`-byte erase blocks,
//! `128`-byte read/write, `512`-byte cache, `128`-byte lookahead) to [`littlefs2::driver::Storage`].

use esp_storage::FlashStorage;
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use littlefs2::driver::Storage;
use littlefs2::consts;
use littlefs2::io::Write as _;

/// Read as many bytes as possible from `file` into `buf`, returning bytes read.
pub fn read_all(file: &littlefs2::fs::File<'_, '_, PalaStorage>, buf: &mut [u8]) -> usize {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
    total
}

/// Write `data` to `path`, creating or truncating the file. Returns `true` on success.
pub(crate) fn write_truncate(
    fs: &littlefs2::fs::Filesystem<'_, PalaStorage>,
    path: &littlefs2::path::Path,
    data: &[u8],
) -> bool {
    fs.open_file_with_options_and_then(
        |o| o.read(true).write(true).create(true).truncate(true),
        path,
        |file| {
            file.write_all(data)?;
            Ok(())
        },
    )
    .is_ok()
}

pub(crate) const BLOCK_SIZE: usize = 4096;
const READ_SIZE: usize = 128;
const WRITE_SIZE: usize = 128;
const STORAGE_OFFSET: usize = 0x0018_0000;
const STORAGE_SIZE: usize = 0x0068_0000;
const BLOCK_COUNT: usize = STORAGE_SIZE / BLOCK_SIZE;

/// `LittleFS` block device wrapping `esp_storage::FlashStorage` over the `spiffs` partition.
pub struct PalaStorage {
    flash: FlashStorage,
}

impl Default for PalaStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl PalaStorage {
    /// Construct a new [`PalaStorage`] driver bound to internal SPI flash.
    #[must_use]
    pub fn new() -> Self {
        Self {
            flash: FlashStorage::new(),
        }
    }
}

impl Storage for PalaStorage {
    const READ_SIZE: usize = READ_SIZE;
    const WRITE_SIZE: usize = WRITE_SIZE;
    const BLOCK_SIZE: usize = BLOCK_SIZE;
    const BLOCK_COUNT: usize = BLOCK_COUNT;
    const BLOCK_CYCLES: isize = 512;
    
    type CACHE_SIZE = consts::U512;
    type LOOKAHEAD_SIZE = consts::U128;

    fn read(&mut self, offset: usize, buffer: &mut [u8]) -> littlefs2::io::Result<usize> {
        if offset.checked_add(buffer.len()).is_none_or(|end| end > STORAGE_SIZE) {
            return Err(littlefs2::io::Error::IO);
        }
        ReadNorFlash::read(&mut self.flash, (STORAGE_OFFSET + offset) as u32, buffer)
            .map_err(|_| littlefs2::io::Error::IO)?;
        Ok(buffer.len())
    }

    fn write(&mut self, offset: usize, data: &[u8]) -> littlefs2::io::Result<usize> {
        if offset.checked_add(data.len()).is_none_or(|end| end > STORAGE_SIZE) {
            return Err(littlefs2::io::Error::IO);
        }
        NorFlash::write(&mut self.flash, (STORAGE_OFFSET + offset) as u32, data)
            .map_err(|_| littlefs2::io::Error::IO)?;
        Ok(data.len())
    }

    fn erase(&mut self, offset: usize, len: usize) -> littlefs2::io::Result<usize> {
        if offset.checked_add(len).is_none_or(|end| end > STORAGE_SIZE) {
            return Err(littlefs2::io::Error::IO);
        }
        NorFlash::erase(
            &mut self.flash,
            (STORAGE_OFFSET + offset) as u32,
            (STORAGE_OFFSET + offset + len) as u32,
        )
        .map_err(|_| littlefs2::io::Error::IO)?;
        Ok(len)
    }
}
