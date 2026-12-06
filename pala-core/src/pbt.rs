//! PBT1 packed text book format (`docs/PBT1.md` from `pala-one-firmware`).
//!
//! Stores exact UTF-8 text in independently seekable 4096-byte blocks, each
//! optionally zlib-compressed and verified with IEEE CRC-32 (`0xEDB88320`).

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

/// 4-byte PBT1 container magic header (`b"PBT1"`).
pub const PBT_MAGIC: [u8; 4] = *b"PBT1";
/// Fixed uncompressed logical size of every non-final PBT1 block (4096 bytes).
pub const PBT_BLOCK_SIZE: u32 = 4096;
/// Maximum allowed uncompressed book payload size (2 MiB).
pub const PBT_MAX_DECODED_BYTES: u32 = 2_097_152;
/// Maximum number of blocks permitted per PBT1 container (`512`).
pub const PBT_MAX_BLOCKS: usize = 512;
/// Maximum valid physical PBT1 file size on flash.
pub const PBT_MAX_PHYSICAL_BYTES: u32 = 2_103_316;
/// Bit flag set in a block record length word when stored uncompressed.
pub const PBT_RAW_FLAG: u32 = 1 << 31;

/// Returns `true` if `name` ends with `.pbt` (ASCII case-insensitive).
#[must_use]
pub fn is_pbt_filename(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() > 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".pbt")
}

/// Returns `true` if `name` is a supported book (`.txt` or `.pbt`, ASCII case-insensitive).
#[must_use]
pub fn is_book_filename(name: &str) -> bool {
    let b = name.as_bytes();
    is_pbt_filename(name) || (b.len() > 4 && b[b.len() - 4..].eq_ignore_ascii_case(b".txt"))
}

/// Standard IEEE 802.3 CRC-32 (reflected polynomial `0xEDB88320`).
#[must_use]
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Errors returned while parsing or decoding a PBT1 container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PbtError {
    /// Missing `PBT1` magic header bytes.
    BadMagic,
    /// File ended before the expected header or block record completed.
    Truncated,
    /// Invalid decoded size, block size, block count, or physical file limit.
    InvalidHeader,
    /// Offset table is non-monotonic, misaligned, or overflows block bounds.
    InvalidOffsetTable,
    /// Zlib inflation failed inside a compressed block record.
    DecompressFailed,
    /// Block record length disagrees with the header or expected decoded bytes.
    LengthMismatch,
    /// Decoded block payload failed IEEE CRC-32 verification.
    CrcMismatch,
}

/// Parsed and validated PBT1 container header and physical block offset table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PbtHeader {
    /// Total uncompressed UTF-8 text length in bytes.
    pub decoded_size: u32,
    /// Fixed logical block size (`PBT_BLOCK_SIZE`).
    pub block_size: u32,
    /// Number of 4 KiB blocks in this container.
    pub block_count: u32,
    /// `block_count + 1` monotonically increasing file offsets delimiting physical records.
    pub offsets: Vec<u32>,
}

impl PbtHeader {
    /// Parse the 16-byte fixed header prefix and return `(decoded_size, block_count, table_end)`.
    pub fn parse_prefix(prefix: &[u8; 16]) -> Result<(u32, u32, u32), PbtError> {
        if prefix[0..4] != PBT_MAGIC {
            return Err(PbtError::BadMagic);
        }
        let decoded_size = u32::from_le_bytes([prefix[4], prefix[5], prefix[6], prefix[7]]);
        let block_size = u32::from_le_bytes([prefix[8], prefix[9], prefix[10], prefix[11]]);
        let block_count = u32::from_le_bytes([prefix[12], prefix[13], prefix[14], prefix[15]]);

        if decoded_size == 0 || decoded_size > PBT_MAX_DECODED_BYTES {
            return Err(PbtError::InvalidHeader);
        }
        if block_size != PBT_BLOCK_SIZE {
            return Err(PbtError::InvalidHeader);
        }
        let expected_blocks = decoded_size.div_ceil(PBT_BLOCK_SIZE);
        if block_count != expected_blocks || (block_count as usize) > PBT_MAX_BLOCKS {
            return Err(PbtError::InvalidHeader);
        }
        let table_end = 16u32
            .checked_add((block_count + 1).checked_mul(4).ok_or(PbtError::InvalidHeader)?)
            .ok_or(PbtError::InvalidHeader)?;
        Ok((decoded_size, block_count, table_end))
    }

    /// Parse and validate the full header + offset table given `header_bytes` (length `table_end`)
    /// and the physical file size on disk.
    pub fn parse_full(header_bytes: &[u8], physical_size: u32) -> Result<Self, PbtError> {
        if header_bytes.len() < 16 {
            return Err(PbtError::Truncated);
        }
        if physical_size > PBT_MAX_PHYSICAL_BYTES {
            return Err(PbtError::InvalidHeader);
        }
        let prefix: [u8; 16] = header_bytes[0..16]
            .try_into()
            .map_err(|_| PbtError::Truncated)?;
        let (decoded_size, block_count, table_end) = Self::parse_prefix(&prefix)?;
        if header_bytes.len() < table_end as usize {
            return Err(PbtError::Truncated);
        }

        let count = (block_count as usize) + 1;
        let mut offsets = Vec::with_capacity(count);
        for i in 0..count {
            let start = 16 + i * 4;
            let off = u32::from_le_bytes([
                header_bytes[start],
                header_bytes[start + 1],
                header_bytes[start + 2],
                header_bytes[start + 3],
            ]);
            offsets.push(off);
        }

        if offsets[0] != table_end {
            return Err(PbtError::InvalidOffsetTable);
        }
        if *offsets.last().ok_or(PbtError::InvalidOffsetTable)? != physical_size {
            return Err(PbtError::InvalidOffsetTable);
        }

        for i in 0..(block_count as usize) {
            let start = offsets[i];
            let end = offsets[i + 1];
            if end <= start {
                return Err(PbtError::InvalidOffsetTable);
            }
            let record_len = end - start;
            if record_len < 8 || record_len - 8 > PBT_BLOCK_SIZE {
                return Err(PbtError::InvalidOffsetTable);
            }
        }

        Ok(Self {
            decoded_size,
            block_size: PBT_BLOCK_SIZE,
            block_count,
            offsets,
        })
    }

    /// Expected decoded byte length of `block_idx` (`0..block_count`).
    #[must_use]
    pub fn expected_block_len(&self, block_idx: usize) -> usize {
        let start = u32::try_from(block_idx)
            .unwrap_or(u32::MAX)
            .saturating_mul(self.block_size);
        let rem = self.decoded_size.saturating_sub(start);
        rem.min(self.block_size) as usize
    }

    /// Physical byte range `(start, len)` for `block_idx`.
    #[must_use]
    pub fn block_physical_range(&self, block_idx: usize) -> Option<(u32, usize)> {
        if block_idx >= self.block_count as usize {
            return None;
        }
        let start = self.offsets[block_idx];
        let end = self.offsets[block_idx + 1];
        Some((start, (end - start) as usize))
    }
}

fn parse_record_header(record: &[u8], expected_len: usize) -> Result<(bool, u32, &[u8]), PbtError> {
    if expected_len > PBT_BLOCK_SIZE as usize {
        return Err(PbtError::LengthMismatch);
    }
    if record.len() < 8 {
        return Err(PbtError::Truncated);
    }
    let len_word = u32::from_le_bytes([record[0], record[1], record[2], record[3]]);
    let expected_crc = u32::from_le_bytes([record[4], record[5], record[6], record[7]]);
    let is_raw = (len_word & PBT_RAW_FLAG) != 0;
    let payload_len = (len_word & !PBT_RAW_FLAG) as usize;
    if record.len() != 8 + payload_len {
        return Err(PbtError::LengthMismatch);
    }
    Ok((is_raw, expected_crc, &record[8..]))
}

/// Decode and CRC-verify one physical PBT1 block record (`[len_word:4][crc:4][payload]`).
pub fn decode_block(record: &[u8], expected_len: usize) -> Result<Vec<u8>, PbtError> {
    PbtDecoder::new()
        .decode_block(record, expected_len)
        .map(<[u8]>::to_vec)
}

/// Reusable PBT1 block decoder that allocates its `DecompressorOxide` and 4 KiB output
/// buffer once instead of reallocating on every block during full-file validation.
pub struct PbtDecoder {
    decomp: Box<miniz_oxide::inflate::core::DecompressorOxide>,
    out: Vec<u8>,
}

impl Default for PbtDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl PbtDecoder {
    /// Allocate a reusable PBT1 block decoder.
    #[must_use]
    pub fn new() -> Self {
        Self {
            decomp: Box::default(),
            out: vec![0u8; PBT_BLOCK_SIZE as usize],
        }
    }

    /// Decode and CRC-verify one physical PBT1 block record into the internal buffer.
    pub fn decode_block(
        &mut self,
        record: &[u8],
        expected_len: usize,
    ) -> Result<&[u8], PbtError> {
        let (is_raw, expected_crc, payload) = parse_record_header(record, expected_len)?;

        if is_raw {
            if payload.len() != expected_len {
                return Err(PbtError::LengthMismatch);
            }
            self.out[..expected_len].copy_from_slice(payload);
        } else {
            self.decomp.init();
            let flags = miniz_oxide::inflate::core::inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
                | miniz_oxide::inflate::core::inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
            let (status, _in_consumed, out_consumed) = miniz_oxide::inflate::core::decompress(
                &mut self.decomp,
                payload,
                &mut self.out[..expected_len],
                0,
                flags,
            );
            if status != miniz_oxide::inflate::TINFLStatus::Done {
                return Err(PbtError::DecompressFailed);
            }
            if out_consumed != expected_len {
                return Err(PbtError::LengthMismatch);
            }
        }

        if crc32(&self.out[..expected_len]) != expected_crc {
            return Err(PbtError::CrcMismatch);
        }

        Ok(&self.out[..expected_len])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_pbt_test(input: &[u8], compress: bool) -> Vec<u8> {
        let block_count = input.len().div_ceil(PBT_BLOCK_SIZE as usize);
        let table_end = 16 + (block_count + 1) * 4;
        let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(block_count);

        for chunk in input.chunks(PBT_BLOCK_SIZE as usize) {
            let c = crc32(chunk);
            let mut rec = Vec::new();
            if compress {
                let z = miniz_oxide::deflate::compress_to_vec_zlib(chunk, 6);
                if z.len() < chunk.len() {
                    rec.extend_from_slice(&(z.len() as u32).to_le_bytes());
                    rec.extend_from_slice(&c.to_le_bytes());
                    rec.extend_from_slice(&z);
                    blocks.push(rec);
                    continue;
                }
            }
            rec.extend_from_slice(&((chunk.len() as u32) | PBT_RAW_FLAG).to_le_bytes());
            rec.extend_from_slice(&c.to_le_bytes());
            rec.extend_from_slice(chunk);
            blocks.push(rec);
        }

        let mut out = Vec::new();
        out.extend_from_slice(&PBT_MAGIC);
        out.extend_from_slice(&(input.len() as u32).to_le_bytes());
        out.extend_from_slice(&PBT_BLOCK_SIZE.to_le_bytes());
        out.extend_from_slice(&(block_count as u32).to_le_bytes());

        let mut pos = table_end as u32;
        out.extend_from_slice(&pos.to_le_bytes());
        for b in &blocks {
            pos += b.len() as u32;
            out.extend_from_slice(&pos.to_le_bytes());
        }
        for b in blocks {
            out.extend_from_slice(&b);
        }
        out
    }

    #[test]
    fn crc32_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn roundtrips_compressed_and_raw_pbt() {
        let mut text = Vec::new();
        for _ in 0..300 {
            text.extend_from_slice(b"The quick brown fox jumps over the lazy dog.\n");
        }
        for compress in [false, true] {
            let pbt = pack_pbt_test(&text, compress);
            if compress {
                assert!(pbt.len() < text.len() / 5);
            }
            let prefix: [u8; 16] = pbt[..16].try_into().unwrap();
            let (_, _, table_end) = PbtHeader::parse_prefix(&prefix).unwrap();
            let hdr = PbtHeader::parse_full(&pbt[..table_end as usize], pbt.len() as u32).unwrap();
            assert_eq!(hdr.decoded_size as usize, text.len());

            let mut decoded = Vec::new();
            for i in 0..hdr.block_count as usize {
                let (start, len) = hdr.block_physical_range(i).unwrap();
                let blk = decode_block(
                    &pbt[start as usize..start as usize + len],
                    hdr.expected_block_len(i),
                )
                .unwrap();
                decoded.extend_from_slice(&blk);
            }
            assert_eq!(decoded, text);
        }
    }

    #[test]
    fn rejects_corrupted_crc() {
        let text = b"Hello Pala One packed text!";
        let mut pbt = pack_pbt_test(text, false);
        let last = pbt.len() - 1;
        pbt[last] ^= 0x01;
        let prefix: [u8; 16] = pbt[..16].try_into().unwrap();
        let (_, _, table_end) = PbtHeader::parse_prefix(&prefix).unwrap();
        let hdr = PbtHeader::parse_full(&pbt[..table_end as usize], pbt.len() as u32).unwrap();
        let (start, len) = hdr.block_physical_range(0).unwrap();
        assert_eq!(
            decode_block(&pbt[start as usize..start as usize + len], hdr.expected_block_len(0)),
            Err(PbtError::CrcMismatch)
        );
    }

    #[test]
    fn book_filename_helpers() {
        assert!(is_book_filename("novel.txt"));
        assert!(is_book_filename("novel.PBT"));
        assert!(is_pbt_filename("novel.pbt"));
        assert!(!is_pbt_filename("novel.txt"));
        assert!(!is_book_filename(".txt"));
        assert!(!is_book_filename("sleep.bin"));
        // Multi-byte UTF-8 where len - 4 is mid-character must not panic
        assert!(!is_pbt_filename("日本"));
        assert!(!is_book_filename("日本"));
        assert!(is_pbt_filename("日本.pbt"));
    }

    #[test]
    fn reusable_decoder_validates_multiple_blocks_and_errors() {
        let mut text = Vec::new();
        for i in 0..400 {
            text.extend_from_slice(b"Block validation line ");
            text.push(b'0' + (i % 10) as u8);
            text.push(b'\n');
        }
        let mut decoder = PbtDecoder::new();
        for compress in [true, false] {
            let pbt = pack_pbt_test(&text, compress);
            let prefix: [u8; 16] = pbt[..16].try_into().unwrap();
            let (_, _, table_end) = PbtHeader::parse_prefix(&prefix).unwrap();
            let hdr = PbtHeader::parse_full(&pbt[..table_end as usize], pbt.len() as u32).unwrap();
            assert!(hdr.block_count >= 2);

            let mut decoded = Vec::new();
            for i in 0..hdr.block_count as usize {
                let (start, len) = hdr.block_physical_range(i).unwrap();
                let blk = decoder
                    .decode_block(
                        &pbt[start as usize..start as usize + len],
                        hdr.expected_block_len(i),
                    )
                    .unwrap();
                decoded.extend_from_slice(blk);
            }
            assert_eq!(decoded, text);
        }

        // Verify error detection on truncated and corrupted records
        let pbt = pack_pbt_test(&text, true);
        let prefix: [u8; 16] = pbt[..16].try_into().unwrap();
        let (_, _, table_end) = PbtHeader::parse_prefix(&prefix).unwrap();
        let hdr = PbtHeader::parse_full(&pbt[..table_end as usize], pbt.len() as u32).unwrap();
        let (start, len) = hdr.block_physical_range(0).unwrap();
        let rec = &pbt[start as usize..start as usize + len];
        assert_eq!(decoder.decode_block(&rec[..4], hdr.expected_block_len(0)), Err(PbtError::Truncated));

        let mut bad_crc = rec.to_vec();
        bad_crc[4] ^= 0xFF;
        assert_eq!(decoder.decode_block(&bad_crc, hdr.expected_block_len(0)), Err(PbtError::CrcMismatch));

        let mut bad_payload = rec.to_vec();
        bad_payload[9] ^= 0xFF;
        assert!(decoder.decode_block(&bad_payload, hdr.expected_block_len(0)).is_err());
    }
}
