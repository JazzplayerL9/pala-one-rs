//! Layout-stamped per-book page offset table and CRC-32 cache codec.
//!
//! Tracks exact byte offsets of consecutive pages for a specific typography
//! configuration so forward/backward page turns, bookmark jumps, and saved
//! reading positions always land on deterministic page boundaries.

use alloc::vec;
use alloc::vec::Vec;

use crate::pbt::crc32;
use crate::settings_codec::DeviceSettings;

/// Maximum consecutive page offsets retained in RAM (`4096 * 4 = 16 KiB`).
/// Books longer than `MAX_CACHED_PAGES` remain supported via a sliding window.
pub const MAX_CACHED_PAGES: usize = 4096;
/// On-disk page cache magic header (`PC01`).
pub const PAGE_CACHE_MAGIC: [u8; 4] = *b"PC01";

const HEADER_LEN: usize = 28;
const TRAILER_CRC_LEN: usize = 4;

/// Subset of [`DeviceSettings`] that affects text wrapping and lines per page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct PageCacheLayout {
    /// Font size preset index (`0..=3`).
    pub font_size: u8,
    /// Font family index (`0` = Helvetica, `1` = `OpenDyslexic`).
    pub font_family: u8,
    /// Margin preset (`0` = Narrow, `1` = Normal, `2` = Wide).
    pub margins: u8,
    /// Extra inter-line spacing in pixels (`0..=3`).
    pub line_spacing: u8,
    /// Reader status bar mode (`0` = Full, `1` = Minimal, `2` = Hidden).
    pub status_bar_mode: u8,
    /// Half-height blank lines between paragraphs.
    pub half_para_gaps: bool,
    /// Bold leading word prefixes (Bionic Reading).
    pub bionic_reading: bool,
    /// 12px first-line paragraph indentation.
    pub para_indent: bool,
}

impl PageCacheLayout {
    /// Extract the pagination-affecting fields from active device settings.
    #[must_use]
    pub const fn from_settings(s: &DeviceSettings) -> Self {
        Self {
            font_size: s.font_size,
            font_family: s.font_family,
            margins: s.margins,
            line_spacing: s.line_spacing,
            status_bar_mode: s.status_bar_mode,
            half_para_gaps: s.half_para_gaps,
            bionic_reading: s.bionic_reading,
            para_indent: s.para_indent,
        }
    }

    /// Encode this layout tuple into its canonical 8-byte header stamp.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; 8] {
        [
            self.font_size,
            self.font_family,
            self.margins,
            self.line_spacing,
            self.status_bar_mode,
            self.half_para_gaps as u8,
            self.bionic_reading as u8,
            self.para_indent as u8,
        ]
    }
}

/// Sliding window of consecutive page-start byte offsets for one layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageOffsetTable {
    first_page: usize,
    offsets: Vec<u32>,
    eof_reached: bool,
}

impl Default for PageOffsetTable {
    fn default() -> Self {
        Self::new()
    }
}

impl PageOffsetTable {
    /// Construct a fresh table starting at page `0` -> offset `0`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            first_page: 0,
            offsets: vec![0],
            eof_reached: false,
        }
    }

    /// Reset back to page `0` -> offset `0`.
    pub fn reset(&mut self) {
        self.first_page = 0;
        self.offsets.clear();
        self.offsets.push(0);
        self.eof_reached = false;
    }

    /// Number of page starts currently cached in RAM.
    #[must_use]
    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    /// Returns `true` when no page offsets exist (normally non-empty after `new`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }

    /// Absolute 0-based index of the first page present in the window.
    #[must_use]
    pub const fn first_page(&self) -> usize {
        self.first_page
    }

    /// Exclusive upper bound of page indices present in the window.
    #[must_use]
    pub fn end_page(&self) -> usize {
        self.first_page + self.offsets.len()
    }

    /// Returns `true` once pagination has reached end-of-file.
    #[must_use]
    pub const fn eof_reached(&self) -> bool {
        self.eof_reached
    }

    /// Returns `true` if `page` is currently covered by this window.
    #[must_use]
    pub fn contains(&self, page: usize) -> bool {
        page >= self.first_page && page < self.end_page()
    }

    /// Byte offset where `page` begins, if covered by this window.
    #[must_use]
    pub fn offset_at(&self, page: usize) -> Option<usize> {
        if !self.contains(page) {
            return None;
        }
        self.offsets.get(page - self.first_page).map(|&v| v as usize)
    }

    /// Byte offset of the latest known page start in this table.
    #[must_use]
    pub fn last_offset(&self) -> usize {
        self.offsets.last().copied().unwrap_or(0) as usize
    }

    /// Append the start offset of the page following `end_page() - 1`.
    pub fn append(&mut self, next_offset: usize, file_size: usize) -> bool {
        if self.eof_reached || self.offsets.is_empty() {
            return false;
        }
        if next_offset <= self.last_offset() || next_offset >= file_size {
            self.eof_reached = true;
            return false;
        }
        let Ok(next_u32) = u32::try_from(next_offset) else {
            self.eof_reached = true;
            return false;
        };
        if self.offsets.len() >= MAX_CACHED_PAGES {
            let drop = MAX_CACHED_PAGES / 2;
            self.offsets.drain(..drop);
            self.first_page += drop;
        }
        self.offsets.push(next_u32);
        true
    }

    /// Find the 0-based page index containing `target_offset` within this window.
    #[must_use]
    pub fn page_for_offset(&self, target_offset: usize) -> Option<usize> {
        if self.offsets.is_empty() || target_offset < self.offsets[0] as usize {
            return None;
        }
        let idx = self
            .offsets
            .partition_point(|&off| (off as usize) <= target_offset);
        if idx == 0 {
            None
        } else {
            Some(self.first_page + idx - 1)
        }
    }
}

/// Serialize `table` stamped with `file_size` and `layout` plus trailing IEEE CRC-32.
#[must_use]
pub fn encode_page_cache(
    file_size: u32,
    layout: PageCacheLayout,
    table: &PageOffsetTable,
) -> Vec<u8> {
    let count = table.offsets.len();
    let total_len = HEADER_LEN + count * 4 + TRAILER_CRC_LEN;
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&PAGE_CACHE_MAGIC);
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&layout.to_bytes());
    out.extend_from_slice(&(table.first_page as u32).to_le_bytes());
    out.extend_from_slice(&(count as u32).to_le_bytes());
    out.extend_from_slice(&[u8::from(table.eof_reached), 0, 0, 0]);
    for &off in &table.offsets {
        out.extend_from_slice(&off.to_le_bytes());
    }
    let checksum = crc32(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    out
}

/// Decode and validate a persisted page cache against `expected_file_size` and `expected_layout`.
#[must_use]
pub fn decode_page_cache(
    data: &[u8],
    expected_file_size: u32,
    expected_layout: PageCacheLayout,
) -> Option<PageOffsetTable> {
    if data.len() < HEADER_LEN + 4 + TRAILER_CRC_LEN {
        return None;
    }
    if data[0..4] != PAGE_CACHE_MAGIC {
        return None;
    }
    let file_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    if file_size != expected_file_size || expected_file_size == 0 {
        return None;
    }
    if data[8..16] != expected_layout.to_bytes() {
        return None;
    }

    let first_page = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) as usize;
    let count = u32::from_le_bytes([data[20], data[21], data[22], data[23]]) as usize;
    if count == 0 || count > MAX_CACHED_PAGES || first_page.checked_add(count).is_none() {
        return None;
    }

    let expected_len = HEADER_LEN + count * 4 + TRAILER_CRC_LEN;
    if data.len() != expected_len {
        return None;
    }

    let payload_end = HEADER_LEN + count * 4;
    let stored_crc = u32::from_le_bytes([
        data[payload_end],
        data[payload_end + 1],
        data[payload_end + 2],
        data[payload_end + 3],
    ]);
    if crc32(&data[..payload_end]) != stored_crc {
        return None;
    }

    let eof_reached = (data[24] & 1) != 0;
    let mut offsets = Vec::with_capacity(count);
    let mut prev: Option<u32> = None;
    for chunk in data[HEADER_LEN..payload_end].chunks_exact(4) {
        let off = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if off >= expected_file_size {
            return None;
        }
        if let Some(p) = prev {
            if off <= p {
                return None;
            }
        } else if first_page == 0 && off != 0 {
            return None;
        }
        prev = Some(off);
        offsets.push(off);
    }

    Some(PageOffsetTable {
        first_page,
        offsets,
        eof_reached,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_CACHED_PAGES, PageCacheLayout, PageOffsetTable, decode_page_cache, encode_page_cache,
    };
    use crate::settings_codec::DeviceSettings;

    fn sample_layout() -> PageCacheLayout {
        PageCacheLayout::from_settings(&DeviceSettings::default())
    }

    #[test]
    fn roundtrip_valid_page_cache() {
        let layout = sample_layout();
        let mut table = PageOffsetTable::new();
        assert!(table.append(412, 5000));
        assert!(table.append(835, 5000));
        assert!(!table.append(5000, 5000));
        assert!(table.eof_reached());

        let encoded = encode_page_cache(5000, layout, &table);
        let decoded = decode_page_cache(&encoded, 5000, layout).unwrap();
        assert_eq!(decoded, table);
        assert_eq!(decoded.offset_at(0), Some(0));
        assert_eq!(decoded.offset_at(2), Some(835));
        assert_eq!(decoded.end_page(), 3);
    }

    #[test]
    fn rejects_mismatched_layout_or_file_size() {
        let layout = sample_layout();
        let mut table = PageOffsetTable::new();
        assert!(table.append(350, 2000));
        let encoded = encode_page_cache(2000, layout, &table);

        assert_eq!(decode_page_cache(&encoded, 2001, layout), None);

        let mut other_layout = layout;
        other_layout.font_size = 3;
        assert_eq!(decode_page_cache(&encoded, 2000, other_layout), None);

        other_layout = layout;
        other_layout.bionic_reading = true;
        assert_eq!(decode_page_cache(&encoded, 2000, other_layout), None);

        other_layout = layout;
        other_layout.para_indent = true;
        assert_eq!(decode_page_cache(&encoded, 2000, other_layout), None);
    }

    #[test]
    fn rejects_corrupted_crc_and_non_monotonic_offsets() {
        let layout = sample_layout();
        let mut table = PageOffsetTable::new();
        assert!(table.append(400, 2000));
        assert!(table.append(800, 2000));
        let mut encoded = encode_page_cache(2000, layout, &table);

        encoded[30] ^= 0x01;
        assert_eq!(decode_page_cache(&encoded, 2000, layout), None);

        // Construct a valid-CRC payload with non-monotonic offsets [0, 800, 800].
        let bad_table = PageOffsetTable {
            first_page: 0,
            offsets: alloc::vec![0, 800, 800],
            eof_reached: false,
        };
        let bad_encoded = encode_page_cache(2000, layout, &bad_table);
        assert_eq!(decode_page_cache(&bad_encoded, 2000, layout), None);
    }

    #[test]
    fn page_for_offset_binary_search_and_sliding_window() {
        let mut table = PageOffsetTable::new();
        let file_size = (MAX_CACHED_PAGES + 100) * 100;
        for i in 1..=(MAX_CACHED_PAGES + 10) {
            assert!(table.append(i * 100, file_size));
        }
        assert_eq!(table.first_page(), MAX_CACHED_PAGES / 2);
        assert_eq!(table.len(), MAX_CACHED_PAGES / 2 + 11);
        assert_eq!(table.page_for_offset(0), None);

        let first_off = table.offset_at(table.first_page()).unwrap();
        assert_eq!(table.page_for_offset(first_off), Some(table.first_page()));
        assert_eq!(
            table.page_for_offset(first_off + 150),
            Some(table.first_page() + 1)
        );

        // Reject first_page == 0 payloads whose initial offset is non-zero.
        let bad_origin = PageOffsetTable {
            first_page: 0,
            offsets: alloc::vec![10, 400],
            eof_reached: false,
        };
        let bad_encoded = encode_page_cache(2000, sample_layout(), &bad_origin);
        assert_eq!(decode_page_cache(&bad_encoded, 2000, sample_layout()), None);
    }
}
