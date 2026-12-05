//! Unified random-access book stream supporting plain `.txt` and PBT1-compressed `.pbt` files.
//!
//! Maintains a 2 KiB RAM read cache for `.txt` books and at most one decoded 4096-byte
//! block in RAM at a time for `.pbt` books.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use littlefs2::fs::Filesystem;
use littlefs2::io::SeekFrom;
use littlefs2::path::Path;
use pala_core::pbt::{PBT_BLOCK_SIZE, PbtDecoder, PbtError, PbtHeader, decode_block, is_pbt_filename};

use crate::storage::PalaStorage;

fn build_root_path<'a>(filename: &str, buf: &'a mut [u8; 64]) -> Option<&'a Path> {
    buf[0] = b'/';
    let name_bytes = filename.as_bytes();
    let mut copy_len = core::cmp::min(name_bytes.len(), 62);
    while copy_len > 0 && !filename.is_char_boundary(copy_len) {
        copy_len -= 1;
    }
    buf[1..=copy_len].copy_from_slice(&name_bytes[..copy_len]);
    buf[1 + copy_len] = 0;
    let s = core::str::from_utf8(&buf[..=(1 + copy_len)]).ok()?;
    Path::from_str_with_nul(s).ok()
}

/// Fast logical byte size lookup for `.txt` or `.pbt` files (reads only 16 bytes for `.pbt`).
#[must_use]
pub fn logical_book_size(filename: &str, fs: &mut Filesystem<'_, PalaStorage>) -> Option<usize> {
    let mut path_buf = [0u8; 64];
    let path = build_root_path(filename, &mut path_buf)?;
    let mut result = None;
    let _ = fs.open_file_and_then(path, |file| {
        if is_pbt_filename(filename) {
            let mut prefix = [0u8; 16];
            if read_exact_file(file, &mut prefix) == 16
                && let Ok((decoded_size, _, _)) = PbtHeader::parse_prefix(&prefix)
            {
                result = Some(decoded_size as usize);
            }
        } else if let Ok(len) = file.len() {
            result = Some(len);
        }
        Ok(())
    });
    result
}

/// Result of one incremental `.pbt` validation step.
pub enum PbtValidationStep {
    InProgress,
    Valid(u32),
    Invalid(PbtError),
}

/// Incremental `.pbt` file validator that verifies a few blocks per tick to avoid blocking.
pub struct PbtValidator {
    header: PbtHeader,
    next_block: usize,
    record_buf: Vec<u8>,
    decoder: PbtDecoder,
}

impl PbtValidator {
    /// Open `path`, validate its PBT1 header and offset table, and prepare block verification.
    pub fn begin(path: &Path, fs: &mut Filesystem<'_, PalaStorage>) -> Result<Self, PbtError> {
        let mut header_result: Result<PbtHeader, PbtError> = Err(PbtError::Truncated);
        let _ = fs.open_file_and_then(path, |file| {
            let physical_size = file.len().unwrap_or(0) as u32;
            let mut prefix = [0u8; 16];
            if read_exact_file(file, &mut prefix) != 16 {
                header_result = Err(PbtError::Truncated);
                return Ok(());
            }
            let (_decoded_size, _block_count, table_end) = match PbtHeader::parse_prefix(&prefix) {
                Ok(v) => v,
                Err(e) => {
                    header_result = Err(e);
                    return Ok(());
                }
            };
            let mut hdr_buf = vec![0u8; table_end as usize];
            hdr_buf[..16].copy_from_slice(&prefix);
            let rest_len = (table_end as usize) - 16;
            if rest_len > 0 && read_exact_file(file, &mut hdr_buf[16..]) != rest_len {
                header_result = Err(PbtError::Truncated);
                return Ok(());
            }
            header_result = PbtHeader::parse_full(&hdr_buf, physical_size);
            Ok(())
        });
        let header = header_result?;
        Ok(Self {
            header,
            next_block: 0,
            record_buf: vec![0u8; (PBT_BLOCK_SIZE as usize) + 8],
            decoder: PbtDecoder::new(),
        })
    }

    /// Verify up to `max_blocks` blocks of `path` and return current validation progress.
    pub fn step(
        &mut self,
        path: &Path,
        fs: &mut Filesystem<'_, PalaStorage>,
        max_blocks: usize,
    ) -> PbtValidationStep {
        let total = self.header.block_count as usize;
        if self.next_block >= total {
            return PbtValidationStep::Valid(self.header.decoded_size);
        }
        let target_end = self.next_block.saturating_add(max_blocks).min(total);
        let mut step_err: Option<PbtError> = None;
        let opened = fs.open_file_and_then(path, |file| {
            while self.next_block < target_end {
                let i = self.next_block;
                let Some((start, len)) = self.header.block_physical_range(i) else {
                    step_err = Some(PbtError::InvalidOffsetTable);
                    return Ok(());
                };
                if file.seek(SeekFrom::Start(start)).is_err()
                    || read_exact_file(file, &mut self.record_buf[..len]) != len
                {
                    step_err = Some(PbtError::Truncated);
                    return Ok(());
                }
                if let Err(e) = self
                    .decoder
                    .decode_block(&self.record_buf[..len], self.header.expected_block_len(i))
                {
                    step_err = Some(e);
                    return Ok(());
                }
                self.next_block += 1;
            }
            Ok(())
        });

        if opened.is_err() {
            return PbtValidationStep::Invalid(PbtError::Truncated);
        }
        if let Some(err) = step_err {
            return PbtValidationStep::Invalid(err);
        }
        if self.next_block >= total {
            PbtValidationStep::Valid(self.header.decoded_size)
        } else {
            PbtValidationStep::InProgress
        }
    }
}

/// Validate a complete `.pbt` file on disk (header, offset table, and every block's CRC-32).
pub fn validate_pbt_file(
    path: &Path,
    fs: &mut Filesystem<'_, PalaStorage>,
) -> Result<u32, PbtError> {
    let mut validator = PbtValidator::begin(path, fs)?;
    loop {
        match validator.step(path, fs, usize::MAX) {
            PbtValidationStep::InProgress => {}
            PbtValidationStep::Valid(size) => return Ok(size),
            PbtValidationStep::Invalid(err) => return Err(err),
        }
    }
}

fn read_exact_file(
    file: &littlefs2::fs::File<'_, '_, PalaStorage>,
    mut dst: &mut [u8],
) -> usize {
    let mut total = 0;
    while !dst.is_empty() {
        match file.read(dst) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                total += n;
                dst = &mut dst[n..];
            }
        }
    }
    total
}

/// Random-access reader over either a `.txt` or `.pbt` book with single-block caching.
pub struct BookStream {
    filename: String,
    pbt_header: Option<PbtHeader>,
    cached_block_idx: Option<usize>,
    cached_block_data: Vec<u8>,
    txt_cache_offset: Option<usize>,
    logical_size: usize,
}

const TXT_CACHE_BYTES: usize = 2048;

impl BookStream {
    /// Open and inspect `filename` from the filesystem root.
    #[must_use]
    pub fn open(filename: &str, fs: &mut Filesystem<'_, PalaStorage>) -> Option<Self> {
        let mut path_buf = [0u8; 64];
        let path = build_root_path(filename, &mut path_buf)?;

        let mut pbt_header = None;
        let mut logical_size = None;

        let _ = fs.open_file_and_then(path, |file| {
            let physical_size = file.len().unwrap_or(0);
            if is_pbt_filename(filename) {
                let mut prefix = [0u8; 16];
                if read_exact_file(file, &mut prefix) == 16
                    && let Ok((_, _, table_end)) = PbtHeader::parse_prefix(&prefix)
                {
                    let mut hdr_buf = vec![0u8; table_end as usize];
                    hdr_buf[..16].copy_from_slice(&prefix);
                    let rest_len = (table_end as usize) - 16;
                    if (rest_len == 0 || read_exact_file(file, &mut hdr_buf[16..]) == rest_len)
                        && let Ok(hdr) = PbtHeader::parse_full(&hdr_buf, physical_size as u32)
                    {
                        logical_size = Some(hdr.decoded_size as usize);
                        pbt_header = Some(hdr);
                    }
                }
            } else {
                logical_size = Some(physical_size);
            }
            Ok(())
        });

        let logical_size = logical_size?;
        Some(Self {
            filename: String::from(filename),
            pbt_header,
            cached_block_idx: None,
            cached_block_data: Vec::new(),
            txt_cache_offset: None,
            logical_size,
        })
    }

    #[must_use]
    pub const fn logical_size(&self) -> usize {
        self.logical_size
    }

    /// Read up to `out.len()` decoded UTF-8 bytes starting at logical byte `offset`.
    pub fn read_at(
        &mut self,
        fs: &mut Filesystem<'_, PalaStorage>,
        offset: usize,
        out: &mut [u8],
    ) -> usize {
        if offset >= self.logical_size || out.is_empty() {
            return 0;
        }
        let Some(ref header) = self.pbt_header else {
            let max_read = core::cmp::min(out.len(), self.logical_size - offset);
            if let Some(base) = self.txt_cache_offset
                && offset >= base
                && offset.saturating_add(max_read) <= base.saturating_add(self.cached_block_data.len())
            {
                let rel = offset - base;
                out[..max_read].copy_from_slice(&self.cached_block_data[rel..rel + max_read]);
                return max_read;
            }

            let mut path_buf = [0u8; 64];
            let Some(path) = build_root_path(&self.filename, &mut path_buf) else {
                return 0;
            };
            let to_read = core::cmp::min(
                self.logical_size - offset,
                core::cmp::max(max_read, TXT_CACHE_BYTES),
            );
            self.cached_block_data.resize(to_read, 0);
            let mut got = 0;
            let _ = fs.open_file_and_then(path, |file| {
                if file.seek(SeekFrom::Start(offset as u32)).is_ok() {
                    got = read_exact_file(file, &mut self.cached_block_data);
                }
                Ok(())
            });
            self.cached_block_data.truncate(got);
            if got > 0 {
                self.txt_cache_offset = Some(offset);
                let copy_len = core::cmp::min(max_read, got);
                out[..copy_len].copy_from_slice(&self.cached_block_data[..copy_len]);
                return copy_len;
            }
            self.txt_cache_offset = None;
            return 0;
        };

        let block_size = header.block_size as usize;
        let max_read = core::cmp::min(out.len(), self.logical_size - offset);
        let mut written = 0;

        while written < max_read {
            let pos = offset + written;
            let block_idx = pos / block_size;
            let in_block = pos % block_size;

            if self.cached_block_idx != Some(block_idx) {
                let Some((phys_start, phys_len)) = header.block_physical_range(block_idx) else {
                    break;
                };
                let expected_len = header.expected_block_len(block_idx);
                let mut path_buf = [0u8; 64];
                let Some(path) = build_root_path(&self.filename, &mut path_buf) else {
                    break;
                };
                let mut decoded_opt = None;
                let _ = fs.open_file_and_then(path, |file| {
                    if file.seek(SeekFrom::Start(phys_start)).is_ok() {
                        let mut rec = vec![0u8; phys_len];
                        if read_exact_file(file, &mut rec) == phys_len
                            && let Ok(dec) = decode_block(&rec, expected_len)
                        {
                            decoded_opt = Some(dec);
                        }
                    }
                    Ok(())
                });
                let Some(dec) = decoded_opt else {
                    break;
                };
                self.cached_block_data = dec;
                self.cached_block_idx = Some(block_idx);
            }

            if in_block >= self.cached_block_data.len() {
                break;
            }
            let avail = self.cached_block_data.len() - in_block;
            let take = core::cmp::min(avail, max_read - written);
            out[written..written + take]
                .copy_from_slice(&self.cached_block_data[in_block..in_block + take]);
            written += take;
        }

        written
    }
}
