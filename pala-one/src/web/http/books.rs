use alloc::vec::Vec;
use alloc::{format, string::String};
use core::fmt::Write as _;
use littlefs2::fs::Filesystem;
use littlefs2::io::Write as _;
use pala_core::bookmarks::{Bookmark, decode_bookmarks, encode_bookmarks};
use pala_core::http_util::{
    escape_html, escape_json_str, format_bytes, format_meta_path_nul, sanitize_flat_filename,
    validate_rename_names,
};
use pala_core::pbt::is_pbt_filename;
use pala_core::toc::{TocEntry, decode_toc, encode_toc};

use crate::book_stream::{BookStream, logical_book_size};

const SIDECAR_EXTS: [&[u8]; 5] = [b"p", b"h", b"bm", b"pc", b"toc"];
const MAX_BOOKMARKS: usize = 48;
const MAX_BOOKMARK_LABEL_BYTES: usize = 64;

pub(super) fn build_lfs_path<'a>(
    filename: &str,
    path_buf: &'a mut [u8; 64],
) -> Option<&'a littlefs2::path::Path> {
    let clean = sanitize_flat_filename(filename)?;
    let name_bytes = clean.as_bytes();
    path_buf[0] = b'/';
    path_buf[1..=name_bytes.len()].copy_from_slice(name_bytes);
    path_buf[1 + name_bytes.len()] = 0;
    let path_str = core::str::from_utf8(&path_buf[..=(1 + name_bytes.len())]).ok()?;
    littlefs2::path::Path::from_str_with_nul(path_str).ok()
}

pub(super) fn build_meta_path<'a>(
    filename: &str,
    ext: &[u8],
    buf: &'a mut [u8; 64],
) -> Option<&'a littlefs2::path::Path> {
    let clean = sanitize_flat_filename(filename)?;
    let path_str = format_meta_path_nul(clean, ext, buf)?;
    littlefs2::path::Path::from_str_with_nul(path_str).ok()
}

pub(super) fn free_space_bytes(fs: &Filesystem<'_, crate::storage::PalaStorage>) -> usize {
    fs.available_blocks()
        .map_or(0, |blocks| blocks * crate::storage::BLOCK_SIZE)
}

pub(super) fn free_space_str(fs: &Filesystem<'_, crate::storage::PalaStorage>) -> String {
    match fs.available_blocks() {
        Ok(blocks) => format_bytes(blocks * crate::storage::BLOCK_SIZE),
        Err(_) => String::from("Unknown"),
    }
}

pub(super) fn remove_book_sidecars(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) {
    for ext in SIDECAR_EXTS {
        let mut meta_buf = [0u8; 64];
        if let Some(meta_path) = build_meta_path(filename, ext, &mut meta_buf) {
            let _ = fs.remove(meta_path);
        }
    }
}

fn read_all_file(
    file: &littlefs2::fs::File<'_, '_, crate::storage::PalaStorage>,
    buf: &mut [u8],
) -> usize {
    let mut total = 0;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
    total
}

pub(super) fn read_book_offset(
    fs: &Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> usize {
    let mut buf = [0u8; 64];
    let Some(path) = build_meta_path(filename, b"p", &mut buf) else {
        return 0;
    };
    let mut offset = 0;
    let _ = fs.open_file_and_then(path, |file| {
        let mut raw = [0u8; 16];
        let len = read_all_file(file, &mut raw);
        if let Ok(s) = core::str::from_utf8(&raw[..len])
            && let Ok(val) = s.trim().parse::<usize>()
        {
            offset = val;
        }
        Ok(())
    });
    offset
}

pub(super) fn set_book_progress(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    settings: &crate::settings::DeviceSettings,
    filename: &str,
    target_pct: Option<usize>,
    target_byte_offset: Option<usize>,
    target_page: Option<usize>,
) -> bool {
    let final_offset = if let Some(page_1based) = target_page {
        if page_1based == 0 {
            return false;
        }
        let Some((offset, _resolved)) = crate::ui::reader::resolve_page_offset_for_page(
            filename,
            page_1based - 1,
            fs,
            settings,
        ) else {
            return false;
        };
        offset
    } else {
        let Some(mut stream) = BookStream::open(filename, fs) else {
            return false;
        };
        let logical_size = stream.logical_size();

        let (raw_offset, snap_word) = if let Some(off) = target_byte_offset {
            (off.min(logical_size.saturating_sub(1)), false)
        } else if let Some(pct) = target_pct {
            let clamped_pct = pct.min(100);
            if clamped_pct == 100 {
                (logical_size.saturating_sub(256), logical_size > 256)
            } else {
                (
                    ((logical_size as u64 * clamped_pct as u64) / 100) as usize,
                    clamped_pct > 0,
                )
            }
        } else {
            return false;
        };

        let mut probe = [0u8; 64];
        let read_len = stream.read_at(fs, raw_offset, &mut probe);
        let mut adj = 0usize;
        while adj < read_len && (probe[adj] & 0xC0) == 0x80 {
            adj += 1;
        }
        if snap_word {
            let mut ws = adj;
            while ws < read_len && ws < adj + 32 && !probe[ws].is_ascii_whitespace() {
                ws += 1;
            }
            while ws < read_len && ws < adj + 40 && probe[ws].is_ascii_whitespace() {
                ws += 1;
            }
            if ws < read_len {
                adj = ws;
            }
        }
        (raw_offset + adj).min(logical_size)
    };

    let mut prog_buf = [0u8; 64];
    let Some(prog_path) = build_meta_path(filename, b"p", &mut prog_buf) else {
        return false;
    };
    let offset_str = format!("{final_offset}");
    let saved = fs
        .open_file_with_options_and_then(
            |opts| opts.write(true).create(true).truncate(true),
            prog_path,
            |file| {
                file.write_all(offset_str.as_bytes())?;
                Ok(())
            },
        )
        .is_ok();

    let mut hist_buf = [0u8; 64];
    if let Some(hist_path) = build_meta_path(filename, b"h", &mut hist_buf) {
        let _ = fs.remove(hist_path);
    }
    saved
}

pub(super) fn reset_book_progress(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> bool {
    let mut path_buf = [0u8; 64];
    let Some(path) = build_lfs_path(filename, &mut path_buf) else {
        return false;
    };
    if fs.metadata(path).is_err() {
        return false;
    }
    for ext in [b"p".as_slice(), b"h".as_slice()] {
        let mut meta_buf = [0u8; 64];
        if let Some(meta_path) = build_meta_path(filename, ext, &mut meta_buf) {
            let _ = fs.remove(meta_path);
        }
    }
    true
}

pub(super) fn rename_book(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    old_name: &str,
    new_name: &str,
) -> Result<(), (&'static str, &'static str)> {
    let (old_clean, new_clean) = validate_rename_names(old_name, new_name)?;
    let mut old_buf = [0u8; 64];
    let Some(old_path) = build_lfs_path(old_clean, &mut old_buf) else {
        return Err(("400 Bad Request", "Invalid source filename."));
    };
    let mut new_buf = [0u8; 64];
    let Some(new_path) = build_lfs_path(new_clean, &mut new_buf) else {
        return Err(("400 Bad Request", "Target filename is too long."));
    };
    if fs.metadata(old_path).is_err() {
        return Err(("404 Not Found", "Source book not found."));
    }
    if old_clean == new_clean {
        return Ok(());
    }
    if fs.metadata(new_path).is_ok() {
        return Err(("409 Conflict", "A file with that name already exists."));
    }
    if fs.rename(old_path, new_path).is_err() {
        return Err(("500 Internal Server Error", "Failed to rename book."));
    }
    for ext in SIDECAR_EXTS {
        let mut old_mp_buf = [0u8; 64];
        if let Some(old_mp) = build_meta_path(old_clean, ext, &mut old_mp_buf)
            && fs.metadata(old_mp).is_ok()
        {
            let mut new_mp_buf = [0u8; 64];
            if let Some(new_mp) = build_meta_path(new_clean, ext, &mut new_mp_buf) {
                let _ = fs.rename(old_mp, new_mp);
            } else {
                let _ = fs.remove(old_mp);
            }
        }
    }
    crate::settings::rename_last_book_if_matches(fs, old_clean, new_clean);
    Ok(())
}

pub(super) fn clear_all_page_caches(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
) -> usize {
    let mut targets: Vec<String> = Vec::new();
    let _ = fs.read_dir_and_then(littlefs2::path!("/"), |dir| {
        for entry in dir.flatten() {
            if entry.file_type().is_file() {
                let name: &str = entry.file_name().as_ref();
                if name.starts_with('.') && name.as_bytes().ends_with(b".pc") {
                    targets.push(String::from(name));
                }
            }
        }
        Ok(())
    });
    let mut removed = 0usize;
    for name in targets {
        let mut buf = [0u8; 64];
        let bytes = name.as_bytes();
        if bytes.len() <= 62 {
            buf[0] = b'/';
            buf[1..=bytes.len()].copy_from_slice(bytes);
            buf[1 + bytes.len()] = 0;
            if let Ok(path_str) = core::str::from_utf8(&buf[..=1 + bytes.len()])
                && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
                && fs.remove(path).is_ok()
            {
                removed += 1;
            }
        }
    }
    removed
}

pub(super) fn safe_disposition_stem(filename: &str) -> String {
    let stem = filename
        .strip_suffix(".txt")
        .or_else(|| filename.strip_suffix(".pbt"))
        .or_else(|| filename.strip_suffix(".TXT"))
        .or_else(|| filename.strip_suffix(".PBT"))
        .unwrap_or(filename);
    let mut out = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ' ' | '.') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        String::from("book")
    } else {
        out
    }
}

fn read_book_bookmarks(
    fs: &Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> Vec<Bookmark> {
    let mut bm_buf = [0u8; 64];
    let mut marks = Vec::new();
    if let Some(path) = build_meta_path(filename, b"bm", &mut bm_buf) {
        let _ = fs.open_file_and_then(path, |file| {
            let cap = file.len().unwrap_or(0).clamp(1, 4096);
            let mut raw = alloc::vec![0u8; cap];
            let total = read_all_file(file, &mut raw);
            marks = decode_bookmarks(&raw[..total]);
            Ok(())
        });
    }
    marks
}

fn save_book_bookmarks(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
    marks: &[Bookmark],
) -> bool {
    let mut bm_buf = [0u8; 64];
    let Some(path) = build_meta_path(filename, b"bm", &mut bm_buf) else {
        return false;
    };
    if marks.is_empty() {
        let _ = fs.remove(path);
        return true;
    }
    let encoded = encode_bookmarks(marks);
    fs.open_file_with_options_and_then(
        |opts| opts.write(true).create(true).truncate(true),
        path,
        |file| {
            file.write_all(&encoded)?;
            Ok(())
        },
    )
    .is_ok()
}

pub(super) fn add_book_bookmark(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
    offset: usize,
    label: Option<&str>,
) -> bool {
    let Some(logical_size) = logical_book_size(filename, fs) else {
        return false;
    };
    if logical_size == 0 {
        return false;
    }
    let clamped_off = offset.min(logical_size - 1);
    let pct = pala_core::progress_percent(clamped_off, logical_size);
    let mut resolved_label = match label.map(str::trim).filter(|s| !s.is_empty()) {
        Some(l) => String::from(l),
        None => format!("Saved ({pct}%)"),
    };
    if resolved_label.len() > MAX_BOOKMARK_LABEL_BYTES {
        let mut cut = MAX_BOOKMARK_LABEL_BYTES;
        while cut > 0 && !resolved_label.is_char_boundary(cut) {
            cut -= 1;
        }
        resolved_label.truncate(cut);
    }
    let mut marks = read_book_bookmarks(fs, filename);
    if let Some(existing) = marks.iter_mut().find(|b| b.offset == clamped_off) {
        existing.label = resolved_label;
    } else if marks.len() >= MAX_BOOKMARKS {
        return false;
    } else {
        let pos = marks
            .iter()
            .position(|b| b.offset > clamped_off)
            .unwrap_or(marks.len());
        marks.insert(
            pos,
            Bookmark {
                offset: clamped_off,
                label: resolved_label,
            },
        );
    }
    save_book_bookmarks(fs, filename, &marks)
}

pub(super) fn delete_book_bookmark(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
    offset: usize,
) -> bool {
    let mut path_buf = [0u8; 64];
    let Some(book_path) = build_lfs_path(filename, &mut path_buf) else {
        return false;
    };
    if fs.metadata(book_path).is_err() {
        return false;
    }
    let mut marks = read_book_bookmarks(fs, filename);
    let orig_len = marks.len();
    marks.retain(|b| b.offset != offset);
    if marks.len() == orig_len {
        return false;
    }
    save_book_bookmarks(fs, filename, &marks)
}

pub(super) fn read_bookmarks_json(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> String {
    let total = logical_book_size(filename, fs).unwrap_or(0);
    let marks = read_book_bookmarks(fs, filename);
    let mut out = String::from("[");
    for (idx, bm) in marks.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let pct = pala_core::progress_percent(bm.offset, total);
        let esc = escape_json_str(&bm.label);
        let _ = write!(
            out,
            "{{\"offset\":{},\"pct\":{},\"label\":\"{}\"}}",
            bm.offset, pct, esc
        );
    }
    out.push(']');
    out
}

pub(super) fn export_bookmarks_text(
    fs: &Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> String {
    let marks = read_book_bookmarks(fs, filename);
    let mut body = format!("Bookmarks for {filename}\n\n");
    if marks.is_empty() {
        body.push_str("No bookmarks saved.\n");
    } else {
        for bm in marks {
            if bm.label.contains("(byte ") {
                let _ = writeln!(body, "- {}", bm.label);
            } else {
                let _ = writeln!(body, "- {} (byte {})", bm.label, bm.offset);
            }
        }
    }
    body
}

fn read_book_toc(fs: &Filesystem<'_, crate::storage::PalaStorage>, filename: &str) -> Vec<TocEntry> {
    let mut toc_buf = [0u8; 64];
    let mut chapters = Vec::new();
    if let Some(path) = build_meta_path(filename, b"toc", &mut toc_buf) {
        let _ = fs.open_file_and_then(path, |file| {
            let cap = file.len().unwrap_or(0).clamp(1, 16_384);
            let mut raw = alloc::vec![0u8; cap];
            let total = read_all_file(file, &mut raw);
            chapters = decode_toc(&raw[..total]);
            Ok(())
        });
    }
    chapters
}

pub(super) fn format_toc_json(chapters: &[TocEntry], logical_size: usize) -> String {
    let mut out = String::from("[");
    for (idx, ch) in chapters.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let pct = pala_core::progress_percent(ch.offset, logical_size);
        let esc = escape_json_str(&ch.title);
        let _ = write!(
            out,
            "{{\"offset\":{},\"pct\":{},\"title\":\"{}\"}}",
            ch.offset, pct, esc
        );
    }
    out.push(']');
    out
}

pub(super) fn read_toc_json(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
) -> String {
    let total = logical_book_size(filename, fs).unwrap_or(0);
    let chapters = read_book_toc(fs, filename);
    format_toc_json(&chapters, total)
}

pub(super) fn save_book_toc(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    filename: &str,
    raw_body: &[u8],
) -> Result<usize, (&'static str, &'static str)> {
    let Some(logical_size) = logical_book_size(filename, fs) else {
        return Err(("404 Not Found", "Book not found."));
    };
    let mut toc_buf = [0u8; 64];
    let Some(toc_path) = build_meta_path(filename, b"toc", &mut toc_buf) else {
        return Err(("400 Bad Request", "Filename too long."));
    };
    let mut entries = decode_toc(raw_body);
    if entries.is_empty() {
        if raw_body.iter().all(u8::is_ascii_whitespace) {
            let _ = fs.remove(toc_path);
            return Ok(0);
        }
        return Err(("400 Bad Request", "No valid chapter entries found."));
    }
    let max_off = logical_size.saturating_sub(1);
    for entry in &mut entries {
        if entry.offset > max_off {
            entry.offset = max_off;
        }
    }
    entries.dedup_by_key(|e| e.offset);
    let encoded = encode_toc(&entries);
    fs.open_file_with_options_and_then(
        |opts| opts.write(true).create(true).truncate(true),
        toc_path,
        |file| {
            file.write_all(&encoded)?;
            Ok(())
        },
    )
    .map_err(|_| ("500 Internal Server Error", "Failed to save TOC."))?;
    Ok(entries.len())
}

pub(super) fn build_book_list(
    fs: &mut Filesystem<'_, crate::storage::PalaStorage>,
    settings: &crate::settings::DeviceSettings,
) -> String {
    let mut entries: Vec<(String, usize)> = Vec::new();
    let _ = fs.read_dir_and_then(littlefs2::path!("/"), |dir| {
        for entry in dir.flatten() {
            if entry.file_type().is_file() {
                let name_str: &str = entry.file_name().as_ref();
                if !name_str.starts_with('.') {
                    entries.push((String::from(name_str), entry.metadata().len()));
                }
            }
        }
        Ok(())
    });

    pala_core::insertion_sort_by(&mut entries, |(a, _), (b, _)| {
        let a_sleep = a == "sleep.bin";
        let b_sleep = b == "sleep.bin";
        a_sleep.cmp(&b_sleep).then_with(|| {
            a.bytes()
                .map(|c| c.to_ascii_lowercase())
                .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
        })
    });

    let mut book_list = String::new();
    for (name, size) in entries {
        let escaped = escape_html(&name);
        let size_str = format_bytes(size);
        if name == "sleep.bin" {
            let _ = write!(
                book_list,
                "<li class='book-item'><div class='book-info'><span class='book-title'>{escaped}</span><span class='book-meta'>{size_str} &middot; Lock screen</span></div><button class='btn-delete' data-file=\"{escaped}\" onclick=\"deleteBook(this.dataset.file)\">Delete</button></li>"
            );
        } else {
            let logical_size = logical_book_size(&name, fs).unwrap_or(size);
            let offset = read_book_offset(fs, &name);
            let pct = pala_core::progress_percent(offset, logical_size);
            let page_info = crate::ui::reader::read_cached_page_info(
                &name,
                logical_size,
                offset,
                fs,
                settings,
            );
            let progress_meta = match page_info {
                Some((cur, total, true)) => format!("p.{cur}/{total} ({pct}%)"),
                Some((cur, _, false)) => format!("p.{cur} ({pct}%)"),
                None => format!("{pct}% read"),
            };
            let current_page_attr = page_info.map_or(0, |(cur, _, _)| cur);
            let reset_btn = if offset > 0 {
                format!(
                    "<button class='btn-act btn-reset' data-file=\"{escaped}\" onclick=\"resetProgress(this.dataset.file)\">Reset</button>"
                )
            } else {
                String::new()
            };
            let ch_btn = format!(
                "<button class='btn-act btn-ch' data-file=\"{escaped}\" onclick=\"openChapters(this.dataset.file)\">Ch</button>"
            );
            let idx_btn = if matches!(page_info, Some((_, _, true))) {
                String::new()
            } else {
                format!(
                    "<button class='btn-act btn-idx' data-file=\"{escaped}\" onclick=\"indexBook(this.dataset.file, this)\">Index</button>"
                )
            };
            let tag = if is_pbt_filename(&name) {
                " &middot; PBT"
            } else {
                ""
            };
            let _ = write!(
                book_list,
                "<li class='book-item'><div class='book-info'><span class='book-title'>{escaped}</span><span class='book-meta'>{size_str}{tag} &middot; {progress_meta}</span></div><div class='book-actions'><button class='btn-act btn-find' data-file=\"{escaped}\" onclick=\"openSearch(this.dataset.file)\">Find</button><button class='btn-act btn-jump' data-file=\"{escaped}\" data-pct=\"{pct}\" data-page=\"{current_page_attr}\" onclick=\"setProgress(this.dataset.file, Number(this.dataset.pct), Number(this.dataset.page))\">Jump</button>{ch_btn}{idx_btn}{reset_btn}<button class='btn-act btn-rename' data-file=\"{escaped}\" onclick=\"renameBook(this.dataset.file)\">Rename</button><button class='btn-act btn-save' data-file=\"{escaped}\" onclick=\"downloadBook(this.dataset.file)\">Save</button><button class='btn-act btn-bm' data-file=\"{escaped}\" data-offset=\"{offset}\" data-pct=\"{pct}\" onclick=\"openBookmarks(this.dataset.file, Number(this.dataset.offset), Number(this.dataset.pct))\">BM</button><button class='btn-delete' data-file=\"{escaped}\" onclick=\"deleteBook(this.dataset.file)\">Delete</button></div></li>"
            );
        }
    }
    if book_list.is_empty() {
        book_list.push_str("<li class='book-item'><div class='book-info'><span class='book-title'>No books found</span><span class='book-meta'>Upload some!</span></div></li>");
    }
    book_list
}
