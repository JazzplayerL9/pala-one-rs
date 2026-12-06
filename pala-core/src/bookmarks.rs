use alloc::{string::String, vec::Vec};
use core::fmt::Write as _;

/// A single saved reading bookmark pointing to an exact byte offset in a book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    /// Logical UTF-8 byte offset of the bookmarked page start.
    pub offset: usize,
    /// Human-readable snippet or label shown in bookmark menus.
    pub label: String,
}

/// Encode bookmarks as line-delimited `offset\tlabel\n` records.
#[must_use]
pub fn encode_bookmarks(bookmarks: &[Bookmark]) -> Vec<u8> {
    let mut out = String::new();
    for b in bookmarks {
        let _ = write!(out, "{}\t", b.offset);
        for c in b.label.chars() {
            out.push(if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c });
        }
        out.push('\n');
    }
    out.into_bytes()
}

/// Decode bookmarks from `offset\tlabel\n` records sorted and deduplicated by offset.
#[must_use]
pub fn decode_bookmarks(data: &[u8]) -> Vec<Bookmark> {
    let Ok(text) = core::str::from_utf8(data) else {
        return Vec::new();
    };
    let mut result: Vec<Bookmark> = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        if let Some((off_str, label)) = line.split_once('\t')
            && let Ok(offset) = off_str.trim().parse::<usize>()
            && let Err(pos) = result.binary_search_by_key(&offset, |b| b.offset)
        {
            result.insert(
                pos,
                Bookmark {
                    offset,
                    label: String::from(label),
                },
            );
        }
    }
    result
}

/// Toggle a bookmark at `offset`: removes it if already present, otherwise inserts it sorted by offset.
/// Returns `true` if added, `false` if removed.
pub fn toggle_bookmark(bookmarks: &mut Vec<Bookmark>, offset: usize, label: String) -> bool {
    match bookmarks.binary_search_by_key(&offset, |b| b.offset) {
        Ok(pos) => {
            bookmarks.remove(pos);
            false
        }
        Err(pos) => {
            bookmarks.insert(pos, Bookmark { offset, label });
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_bookmarks() {
        let items = alloc::vec![
            Bookmark {
                offset: 120,
                label: String::from("Chapter 1"),
            },
            Bookmark {
                offset: 4096,
                label: String::from("Good\tquote\nhere"),
            },
        ];
        let encoded = encode_bookmarks(&items);
        let decoded = decode_bookmarks(&encoded);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0], items[0]);
        assert_eq!(decoded[1].offset, 4096);
        assert_eq!(decoded[1].label, "Good quote here");
    }

    #[test]
    fn toggle_adds_and_removes_sorted() {
        let mut list = alloc::vec![Bookmark {
            offset: 500,
            label: String::from("p2"),
        }];
        assert!(toggle_bookmark(&mut list, 100, String::from("p1")));
        assert!(toggle_bookmark(&mut list, 750, String::from("p3")));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].offset, 100);
        assert_eq!(list[1].offset, 500);
        assert_eq!(list[2].offset, 750);
        assert!(!toggle_bookmark(&mut list, 100, String::from("p1")));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].offset, 500);
    }

    #[test]
    fn decode_sorts_unsorted_records_and_dedups() {
        let decoded = decode_bookmarks(b"900\tEnd\n100\tStart\n400\tMid\n100\tDup\n");
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[0].offset, 100);
        assert_eq!(decoded[0].label, "Start");
        assert_eq!(decoded[1].offset, 400);
        assert_eq!(decoded[2].offset, 900);
    }
}
