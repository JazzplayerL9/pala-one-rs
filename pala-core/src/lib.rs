//! Pure, hardware-independent (`no_std`) core logic for the Pala One E-Reader.
//!
//! Houses `LiPo` OCV battery monitoring ([`battery`]), bookmark persistence
//! ([`bookmarks`]), HTTP/URL/JSON utilities ([`http_util`]), Improv Wi-Fi Serial
//! framing ([`improv`]), timestamped gesture classification ([`input`]), mDNS/DNS-SD
//! packet handling ([`mdns`]), `PC01` page offset caching ([`page_cache`]), `PBT1`
//! packed-book codecs ([`pbt`]), settings serialization ([`settings_codec`]),
//! Unicode typography normalization ([`text_util`]), and table-of-contents codecs
//! ([`toc`]), shared between `pala-one` and host unit tests.

#![no_std]
#![warn(missing_docs)]

extern crate alloc;

pub mod battery;
/// Bookmark record serialization and sorted manipulation.
pub mod bookmarks;
/// Query-parameter, Content-Length, path-sanitization, and JSON formatting helpers.
pub mod http_util;
pub mod improv;
pub mod input;
pub mod mdns;
pub mod page_cache;
pub mod pbt;
/// Compact binary serialization for [`settings_codec::DeviceSettings`].
pub mod settings_codec;
pub mod text_util;
pub mod toc;

/// Compact in-place insertion sort for small UI/HTTP lists (avoids quicksort binary bloat).
pub fn insertion_sort_by<T, F>(slice: &mut [T], mut compare: F)
where
    F: FnMut(&T, &T) -> core::cmp::Ordering,
{
    for i in 1..slice.len() {
        let mut j = i;
        while j > 0 && compare(&slice[j], &slice[j - 1]) == core::cmp::Ordering::Less {
            slice.swap(j, j - 1);
            j -= 1;
        }
    }
}

/// Compute integer reading progress percentage (`0..=100`) without overflow.
#[must_use]
pub const fn progress_percent(offset: usize, total: usize) -> u8 {
    if total == 0 {
        return 0;
    }
    if offset >= total {
        return 100;
    }
    #[cfg(target_pointer_width = "64")]
    {
        (((offset as u128) * 100) / (total as u128)) as u8
    }
    #[cfg(not(target_pointer_width = "64"))]
    {
        (((offset as u64) * 100) / (total as u64)) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::{insertion_sort_by, progress_percent};

    #[test]
    fn insertion_sort_orders_slices() {
        let mut items = ["zeta", "Alpha", "beta", "alpha2"];
        insertion_sort_by(&mut items, |a, b| {
            a.bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
        });
        assert_eq!(items, ["Alpha", "alpha2", "beta", "zeta"]);

        let mut empty: [i32; 0] = [];
        insertion_sort_by(&mut empty, Ord::cmp);
        assert!(empty.is_empty());
    }

    #[test]
    fn progress_percent_avoids_overflow_and_clamps() {
        assert_eq!(progress_percent(0, 0), 0);
        assert_eq!(progress_percent(100, 0), 0);
        assert_eq!(progress_percent(50_000_000, 100_000_000), 50);
        assert_eq!(progress_percent(150, 100), 100);
        assert_eq!(progress_percent(usize::MAX, usize::MAX), 100);
    }
}
