//! Table-of-contents (`/.<book>.toc`) codec and plain-text chapter heading detection.

use alloc::{string::String, vec::Vec};
use core::fmt::Write as _;

/// Maximum number of TOC chapters stored per book.
pub const MAX_TOC_ENTRIES: usize = 256;

const MAX_TITLE_BYTES: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocEntry {
    pub offset: usize,
    pub title: String,
}

fn sanitize_title(raw: &str) -> String {
    let mut cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    if cleaned.len() > MAX_TITLE_BYTES {
        let mut cut = MAX_TITLE_BYTES;
        while cut > 0 && !cleaned.is_char_boundary(cut) {
            cut -= 1;
        }
        cleaned.truncate(cut);
    }
    cleaned
}

/// Encode `entries` as sorted `offset\ttitle\n` lines (capped at [`MAX_TOC_ENTRIES`]).
#[must_use]
pub fn encode_toc(entries: &[TocEntry]) -> Vec<u8> {
    let mut out = String::new();
    for entry in entries.iter().take(MAX_TOC_ENTRIES) {
        let title = sanitize_title(&entry.title);
        if title.is_empty() {
            continue;
        }
        let _ = writeln!(out, "{}\t{title}", entry.offset);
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
        if result.iter().any(|e| e.offset == offset) {
            continue;
        }
        let pos = result
            .iter()
            .position(|e| e.offset > offset)
            .unwrap_or(result.len());
        result.insert(pos, TocEntry { offset, title });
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

fn roman_value(b: u8) -> Option<u16> {
    match b {
        b'I' => Some(1),
        b'V' => Some(5),
        b'X' => Some(10),
        b'L' => Some(50),
        b'C' => Some(100),
        _ => None,
    }
}

fn is_valid_roman_numeral(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 8 {
        return false;
    }
    let mut idx = 0usize;
    let mut total: u16 = 0;
    let mut prev_term: u16 = u16::MAX;
    let mut repeat = 0u8;
    while idx < bytes.len() {
        let Some(v) = roman_value(bytes[idx]) else {
            return false;
        };
        let next_v = bytes.get(idx + 1).copied().and_then(roman_value);
        let term = if let Some(nv) = next_v
            && nv > v
        {
            let valid_sub = matches!((v, nv), (1, 5 | 10) | (10, 50 | 100));
            if !valid_sub {
                return false;
            }
            idx += 2;
            repeat = 0;
            nv - v
        } else {
            idx += 1;
            if v == prev_term {
                repeat += 1;
                let max_rep = if matches!(v, 5 | 50) { 1 } else { 3 };
                if repeat >= max_rep {
                    return false;
                }
            } else {
                repeat = 0;
            }
            v
        };
        if term > prev_term {
            return false;
        }
        prev_term = term;
        total = total.saturating_add(term);
    }
    (1..=399).contains(&total)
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
    let lower = trimmed.to_ascii_lowercase();
    let matches_prefix = lower.starts_with("chapter ")
        || lower.starts_with("part ")
        || lower.starts_with("book ")
        || lower.starts_with("act ")
        || lower.starts_with("section ")
        || lower.starts_with("appendix ")
        || matches!(
            lower.as_str(),
            "prologue"
                | "epilogue"
                | "introduction"
                | "preface"
                | "afterword"
                | "foreword"
                | "interlude"
        )
        || lower.starts_with("prologue:")
        || lower.starts_with("epilogue:")
        || lower.starts_with("preface:")
        || lower.starts_with("foreword:")
        || lower.starts_with("interlude:")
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
    }
}
