//! Table-of-contents (`/.<book>.toc`) codec and plain-text chapter heading detection.

use alloc::{string::String, vec::Vec};
use core::fmt::Write as _;

/// Maximum number of TOC chapters stored per book.
pub const MAX_TOC_ENTRIES: usize = 256;

const MAX_TITLE_BYTES: usize = 80;

/// Single chapter or section heading entry stored in `/.<book>.toc`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocEntry {
    /// Logical UTF-8 byte offset where the chapter starts.
    pub offset: usize,
    /// Sanitized single-line chapter title (capped at 80 bytes).
    pub title: String,
}

fn push_sanitized_title(out: &mut String, raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut byte_len = 0usize;
    for c in trimmed.chars() {
        let mapped = if c == '\n' || c == '\r' || c == '\t' {
            ' '
        } else {
            c
        };
        let char_len = mapped.len_utf8();
        if byte_len + char_len > MAX_TITLE_BYTES {
            break;
        }
        out.push(mapped);
        byte_len += char_len;
    }
    byte_len > 0
}

fn sanitize_title(raw: &str) -> String {
    let mut cleaned = String::new();
    let _ = push_sanitized_title(&mut cleaned, raw);
    cleaned
}

/// Encode `entries` as `offset\ttitle\n` lines (capped at [`MAX_TOC_ENTRIES`]).
#[must_use]
pub fn encode_toc(entries: &[TocEntry]) -> Vec<u8> {
    let mut out = String::new();
    for entry in entries.iter().take(MAX_TOC_ENTRIES) {
        if entry.title.trim().is_empty() {
            continue;
        }
        let _ = write!(out, "{}\t", entry.offset);
        let _ = push_sanitized_title(&mut out, &entry.title);
        out.push('\n');
    }
    out.into_bytes()
}

/// Decode `offset\ttitle\n` TOC lines sorted by offset, deduplicating identical offsets.
#[must_use]
pub fn decode_toc(data: &[u8]) -> Vec<TocEntry> {
    let Ok(text) = core::str::from_utf8(data) else {
        return Vec::new();
    };
    let mut result: Vec<TocEntry> = Vec::new();
    for line in text.lines() {
        if result.len() >= MAX_TOC_ENTRIES {
            break;
        }
        if line.is_empty() {
            continue;
        }
        let Some((off_str, raw_title)) = line.split_once('\t') else {
            continue;
        };
        let Ok(offset) = off_str.trim().parse::<usize>() else {
            continue;
        };
        let title = sanitize_title(raw_title);
        if title.is_empty() {
            continue;
        }
        if let Err(pos) = result.binary_search_by_key(&offset, |e| e.offset) {
            result.insert(pos, TocEntry { offset, title });
        }
    }
    result
}

/// Return the 0-based chapter index active at `offset` (latest entry with `entry.offset <= offset`).
#[must_use]
pub fn current_chapter_index(entries: &[TocEntry], offset: usize) -> Option<usize> {
    if entries.is_empty() {
        return None;
    }
    let idx = entries.partition_point(|e| e.offset <= offset);
    if idx == 0 { Some(0) } else { Some(idx - 1) }
}

fn is_valid_roman_numeral(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 9 {
        return false;
    }
    let mut i = 0usize;

    // Hundreds: C{0,3} (note: no D/M supported -> max 399)
    let mut c_count = 0u8;
    while c_count < 3 && bytes.get(i) == Some(&b'C') {
        i += 1;
        c_count += 1;
    }

    // Tens: XC | XL | L?X{0,3}
    if bytes.get(i..i + 2) == Some(b"XC") || bytes.get(i..i + 2) == Some(b"XL") {
        i += 2;
    } else {
        if bytes.get(i) == Some(&b'L') {
            i += 1;
        }
        let mut x_count = 0u8;
        while x_count < 3 && bytes.get(i) == Some(&b'X') {
            i += 1;
            x_count += 1;
        }
    }

    // Ones: IX | IV | V?I{0,3}
    if bytes.get(i..i + 2) == Some(b"IX") || bytes.get(i..i + 2) == Some(b"IV") {
        i += 2;
    } else {
        if bytes.get(i) == Some(&b'V') {
            i += 1;
        }
        let mut i_count = 0u8;
        while i_count < 3 && bytes.get(i) == Some(&b'I') {
            i += 1;
            i_count += 1;
        }
    }

    i > 0 && i == bytes.len()
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn is_roman_heading(trimmed: &str) -> bool {
    let (head, rest) = trimmed.split_once(char::is_whitespace).unwrap_or((trimmed, ""));
    let had_punct = head.ends_with('.') || head.ends_with(':');
    let numeral = head.trim_end_matches(['.', ':']);
    if numeral.len() == 1 && !had_punct {
        return false;
    }
    if !rest.is_empty() && !had_punct {
        return false;
    }
    is_valid_roman_numeral(numeral)
}

/// Detect whether a standalone line in a `.txt` book looks like a chapter heading.
#[must_use]
pub fn detect_txt_chapter_heading(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let matches_prefix = starts_with_ignore_ascii_case(trimmed, "chapter ")
        || starts_with_ignore_ascii_case(trimmed, "part ")
        || starts_with_ignore_ascii_case(trimmed, "book ")
        || starts_with_ignore_ascii_case(trimmed, "act ")
        || starts_with_ignore_ascii_case(trimmed, "section ")
        || starts_with_ignore_ascii_case(trimmed, "appendix ")
        || [
            "prologue",
            "epilogue",
            "introduction",
            "preface",
            "afterword",
            "foreword",
            "interlude",
        ]
        .iter()
        .any(|kw| trimmed.eq_ignore_ascii_case(kw))
        || starts_with_ignore_ascii_case(trimmed, "prologue:")
        || starts_with_ignore_ascii_case(trimmed, "epilogue:")
        || starts_with_ignore_ascii_case(trimmed, "introduction:")
        || starts_with_ignore_ascii_case(trimmed, "preface:")
        || starts_with_ignore_ascii_case(trimmed, "afterword:")
        || starts_with_ignore_ascii_case(trimmed, "foreword:")
        || starts_with_ignore_ascii_case(trimmed, "interlude:")
        || is_roman_heading(trimmed);
    matches_prefix.then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_sorts_dedups_and_sanitizes() {
        let raw = b"5000\tChapter\tTwo\n100\tPrologue\n5000\tDuplicate\n";
        let decoded = decode_toc(raw);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].offset, 100);
        assert_eq!(decoded[0].title, "Prologue");
        assert_eq!(decoded[1].offset, 5000);
        assert_eq!(decoded[1].title, "Chapter Two");

        let reencoded = encode_toc(&decoded);
        assert_eq!(decode_toc(&reencoded), decoded);
    }

    #[test]
    fn caps_long_titles_cleanly_and_enforces_limit() {
        let long_title = "日".repeat(40);
        let entries = alloc::vec![TocEntry {
            offset: 0,
            title: long_title,
        }];
        let encoded = encode_toc(&entries);
        let decoded = decode_toc(&encoded);
        assert_eq!(decoded.len(), 1);
        assert!(decoded[0].title.len() <= MAX_TITLE_BYTES);
    }

    #[test]
    fn locates_current_chapter_index() {
        let entries = alloc::vec![
            TocEntry {
                offset: 100,
                title: String::from("Ch 1"),
            },
            TocEntry {
                offset: 1000,
                title: String::from("Ch 2"),
            },
            TocEntry {
                offset: 5000,
                title: String::from("Ch 3"),
            },
        ];
        assert_eq!(current_chapter_index(&[], 500), None);
        assert_eq!(current_chapter_index(&entries, 0), Some(0));
        assert_eq!(current_chapter_index(&entries, 100), Some(0));
        assert_eq!(current_chapter_index(&entries, 999), Some(0));
        assert_eq!(current_chapter_index(&entries, 1000), Some(1));
        assert_eq!(current_chapter_index(&entries, 99999), Some(2));
    }

    #[test]
    fn detects_txt_chapter_headings() {
        assert_eq!(
            detect_txt_chapter_heading("  Chapter 4: The Cave  "),
            Some("Chapter 4: The Cave")
        );
        assert_eq!(detect_txt_chapter_heading("PART II"), Some("PART II"));
        assert_eq!(detect_txt_chapter_heading("Prologue"), Some("Prologue"));
        assert_eq!(detect_txt_chapter_heading("Act II"), Some("Act II"));
        assert_eq!(detect_txt_chapter_heading("Foreword"), Some("Foreword"));
        assert_eq!(detect_txt_chapter_heading("IV"), Some("IV"));
        assert_eq!(detect_txt_chapter_heading("I. The Beginning"), Some("I. The Beginning"));
        assert_eq!(detect_txt_chapter_heading("XII: Dawn"), Some("XII: Dawn"));
        assert_eq!(detect_txt_chapter_heading("I"), None);
        assert_eq!(detect_txt_chapter_heading("I went to the store."), None);
        assert_eq!(detect_txt_chapter_heading("CIVIL"), None);
        assert_eq!(
            detect_txt_chapter_heading("Chapter houses were once common in medieval towns across England and beyond."),
            None
        );
        assert_eq!(detect_txt_chapter_heading("It was a dark night."), None);
        assert_eq!(detect_txt_chapter_heading("Introduction: How It Began"), Some("Introduction: How It Began"));
        assert_eq!(detect_txt_chapter_heading("Afterword: Looking Back"), Some("Afterword: Looking Back"));
        assert_eq!(detect_txt_chapter_heading("XLII"), Some("XLII"));
        assert_eq!(detect_txt_chapter_heading("XCIX"), Some("XCIX"));
        assert_eq!(detect_txt_chapter_heading("CCCXCIX"), Some("CCCXCIX"));
        for bad in ["IVI", "IXI", "IVIV", "VIV", "LXL", "XLX", "XCX"] {
            assert_eq!(detect_txt_chapter_heading(bad), None, "should reject {bad}");
        }
    }
}
