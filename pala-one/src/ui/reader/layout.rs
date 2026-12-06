use crate::book_stream::BookStream;
use crate::settings::DeviceSettings;
use crate::ui::fonts::ReaderFont;
use alloc::vec::Vec;
use embedded_graphics::{pixelcolor::BinaryColor, prelude::*, text::Text};
use heltec_wireless_paper::HeltecDisplay;
use littlefs2::io::Write as _;
use pala_core::page_cache::{
    MAX_CACHED_PAGES, PageCacheLayout, PageOffsetTable, decode_page_cache, encode_page_cache,
};
use pala_core::text_util::{is_ignorable_char, map_reader_char};
use u8g2_fonts::{U8g2TextStyle, fonts};

const PARA_INDENT_PX: i32 = 12;

struct LineWord {
    start: usize,
    len: usize,
    width: i32,
    trailing_space: bool,
}

#[allow(clippy::too_many_arguments)]
fn flush_line_words(
    display: &mut Option<&mut HeltecDisplay>,
    font: &ReaderFont,
    fg_color: BinaryColor,
    bionic: bool,
    words: &mut Vec<LineWord>,
    line_text: &mut Vec<u8>,
    line_start_x: i32,
    margin_x: i32,
    max_width: i32,
    space_width: i32,
    cursor_y: i32,
    justify_line: bool,
) {
    if words.is_empty() {
        return;
    }
    if let Some(disp) = display.as_deref_mut() {
        let count = words.len();
        let gaps = words[..count.saturating_sub(1)]
            .iter()
            .filter(|w| w.trailing_space)
            .count() as i32;
        let words_width: i32 = words.iter().map(|w| w.width).sum();
        let slack = max_width - (line_start_x - margin_x) - words_width - gaps * space_width;
        let (extra_base, extra_rem) = if justify_line && gaps > 0 && slack > 0 && slack <= max_width / 3 {
            (slack / gaps, slack % gaps)
        } else {
            (0, 0)
        };

        let mut x = line_start_x;
        let mut gap_idx = 0;
        for (idx, w) in words.iter().enumerate() {
            let word_str = core::str::from_utf8(&line_text[w.start..w.start + w.len]).unwrap_or("");
            let adv = font
                .draw_word(word_str, Point::new(x, cursor_y), fg_color, bionic, disp)
                .max(w.width);
            x += adv;
            if idx + 1 < count && w.trailing_space {
                let extra = if gap_idx < extra_rem {
                    extra_base + 1
                } else {
                    extra_base
                };
                x += space_width + extra;
                gap_idx += 1;
            }
        }
    }
    words.clear();
    line_text.clear();
}

pub(super) fn show_status_notice(
    display: &mut HeltecDisplay,
    fg_color: BinaryColor,
    bg_color: BinaryColor,
    message: &str,
) {
    display.clear_buffer(bg_color);
    let style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);
    let _ = Text::new(message, Point::new(48, 66), style).draw(display);
    let _ = display.refresh_fast();
}

pub(super) fn show_indexing_notice(
    display: &mut HeltecDisplay,
    fg_color: BinaryColor,
    bg_color: BinaryColor,
) {
    show_status_notice(display, fg_color, bg_color, "Indexing pages...");
}

pub(super) fn read_aligned_utf8_slice<'a>(
    stream: &mut BookStream,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    text_buf: &'a mut Vec<u8>,
    offset: usize,
) -> (usize, &'a str, usize) {
    if text_buf.len() != 1024 {
        text_buf.resize(1024, 0);
    }
    let read_len = stream.read_at(fs, offset, text_buf);
    let mut skip = 0;
    while skip < read_len && skip < 3 && (text_buf[skip] & 0xC0) == 0x80 {
        skip += 1;
    }
    let slice = &text_buf[skip..read_len];
    let valid_str = match core::str::from_utf8(slice) {
        Ok(s) => s,
        Err(e) => core::str::from_utf8(&slice[..e.valid_up_to()]).unwrap_or(""),
    };
    (skip, valid_str, read_len)
}

pub(super) fn starts_at_paragraph(
    stream: &mut BookStream,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    offset: usize,
) -> bool {
    if offset == 0 {
        return true;
    }
    let mut prev = [0u8; 1];
    stream.read_at(fs, offset - 1, &mut prev) == 1 && prev[0] == b'\n'
}

pub(super) fn measure_page_at(
    stream: &mut BookStream,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    text_buf: &mut Vec<u8>,
    offset: usize,
    file_size: usize,
    font: &ReaderFont,
    settings: &DeviceSettings,
) -> usize {
    let at_para_start = settings.para_indent && starts_at_paragraph(stream, fs, offset);
    let (skip, valid_str, read_len) = read_aligned_utf8_slice(stream, fs, text_buf, offset);
    let at_eof = offset + read_len >= file_size;
    let mut bytes_consumed = skip
        + layout_page(
            None,
            font,
            BinaryColor::On,
            valid_str,
            settings,
            at_para_start,
            at_eof,
        );
    if bytes_consumed == skip && !valid_str.is_empty() {
        bytes_consumed = skip + valid_str.len();
    }
    offset + bytes_consumed
}

pub(super) fn load_page_cache_for_file(
    filename: &str,
    fs: &littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    file_size: usize,
    layout: PageCacheLayout,
) -> Option<PageOffsetTable> {
    if file_size == 0 {
        return None;
    }
    let mut buf = [0u8; 64];
    let path_str = pala_core::http_util::format_meta_path_nul(filename, b"pc", &mut buf)?;
    let path = littlefs2::path::Path::from_str_with_nul(path_str).ok()?;
    let max_bytes = 28 + MAX_CACHED_PAGES * 4 + 4;
    let mut decoded = None;
    let _ = fs.open_file_and_then(path, |file| {
        let cap = file.len().unwrap_or(0);
        if cap >= 36 && cap <= max_bytes {
            let mut raw = alloc::vec![0u8; cap];
            let len = read_all_into(file, &mut raw);
            decoded = decode_page_cache(&raw[..len], file_size as u32, layout);
        }
        Ok(())
    });
    decoded
}

pub(super) fn save_page_cache_for_file(
    filename: &str,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    file_size: usize,
    layout: PageCacheLayout,
    table: &PageOffsetTable,
) -> bool {
    if table.len() <= 1 || file_size == 0 {
        return false;
    }
    let mut buf = [0u8; 64];
    if let Some(path_str) = pala_core::http_util::format_meta_path_nul(filename, b"pc", &mut buf)
        && let Ok(path) = littlefs2::path::Path::from_str_with_nul(path_str)
    {
        let encoded = encode_page_cache(file_size as u32, layout, table);
        return fs
            .open_file_with_options_and_then(
                |opts| opts.write(true).create(true).truncate(true),
                path,
                |file| {
                    file.write_all(&encoded)?;
                    Ok(())
                },
            )
            .is_ok();
    }
    false
}

/// Return `(current_page_1based, known_pages, eof_reached)` from `/.<book>.pc` if present.
#[must_use]
pub fn read_cached_page_info(
    filename: &str,
    logical_size: usize,
    current_offset: usize,
    fs: &littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    settings: &DeviceSettings,
) -> Option<(usize, usize, bool)> {
    let layout = PageCacheLayout::from_settings(settings);
    let table = load_page_cache_for_file(filename, fs, logical_size, layout)?;
    let clamped = current_offset.min(logical_size.saturating_sub(1));
    if !table.eof_reached() && clamped > table.last_offset().saturating_add(1024) {
        return None;
    }
    let cur_page = table.page_for_offset(clamped)?;
    Some((cur_page + 1, table.end_page(), table.eof_reached()))
}

/// Resolve a 0-based `target_page` to `(byte_offset, clamped_0based_page)`, extending `.pc` if needed.
pub fn resolve_page_offset_for_page(
    filename: &str,
    target_page: usize,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    settings: &DeviceSettings,
) -> Option<(usize, usize)> {
    let mut stream = BookStream::open(filename, fs)?;
    let file_size = stream.logical_size();
    if file_size == 0 {
        return None;
    }

    let layout = PageCacheLayout::from_settings(settings);
    let mut table = load_page_cache_for_file(filename, fs, file_size, layout).unwrap_or_default();
    if target_page < table.first_page() {
        table.reset();
    }

    let font = ReaderFont::new(settings.font_family, settings.font_size);
    let mut text_buf = Vec::new();
    let mut cache_updated = false;
    while !table.eof_reached() && table.end_page() <= target_page {
        let last_off = table.last_offset();
        let next_off = measure_page_at(
            &mut stream,
            fs,
            &mut text_buf,
            last_off,
            file_size,
            &font,
            settings,
        );
        if !table.append(next_off, file_size) {
            cache_updated = true;
            break;
        }
        cache_updated = true;
    }

    if cache_updated {
        save_page_cache_for_file(filename, fs, file_size, layout, &table);
    }

    let resolved_page = target_page.min(table.end_page().saturating_sub(1));
    let offset = table.offset_at(resolved_page)?;
    Some((offset, resolved_page))
}

/// Scan an entire book through `BookStream` and persist the complete `PC01` page cache.
///
/// Returns the total page count once indexed to EOF.
pub fn index_entire_book(
    filename: &str,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
    settings: &DeviceSettings,
) -> Option<usize> {
    let mut stream = BookStream::open(filename, fs)?;
    let file_size = stream.logical_size();
    if file_size == 0 {
        return None;
    }
    let layout = PageCacheLayout::from_settings(settings);
    let mut table = load_page_cache_for_file(filename, fs, file_size, layout).unwrap_or_default();
    let font = ReaderFont::new(settings.font_family, settings.font_size);
    let mut text_buf = Vec::new();
    let mut updated = false;
    while !table.eof_reached() {
        let last_off = table.last_offset();
        let next_off = measure_page_at(
            &mut stream,
            fs,
            &mut text_buf,
            last_off,
            file_size,
            &font,
            settings,
        );
        if !table.append(next_off, file_size) {
            updated = true;
            break;
        }
        updated = true;
    }
    if updated {
        save_page_cache_for_file(filename, fs, file_size, layout, &table);
    }
    let mut toc_buf = [0u8; 64];
    if let Some(toc_path_str) = pala_core::http_util::format_meta_path_nul(filename, b"toc", &mut toc_buf)
        && let Ok(toc_path) = littlefs2::path::Path::from_str_with_nul(toc_path_str)
        && fs.metadata(toc_path).is_err()
    {
        let _ = scan_book_toc(filename, fs);
    }
    Some(table.end_page())
}

/// Scan an open [`BookStream`] for chapter headings and persist `/.<book>.toc` if found.
pub fn scan_book_toc_with_stream(
    filename: &str,
    stream: &mut BookStream,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
) -> Vec<pala_core::toc::TocEntry> {
    let file_size = stream.logical_size();
    if file_size == 0 {
        return Vec::new();
    }

    let mut entries: Vec<pala_core::toc::TocEntry> = Vec::new();
    let mut chunk = [0u8; 1024];
    let mut line_buf = Vec::with_capacity(128);
    let mut line_too_long = false;
    let mut line_start_offset = 0usize;
    let mut pos = 0usize;

    while pos < file_size && entries.len() < pala_core::toc::MAX_TOC_ENTRIES {
        let n = stream.read_at(fs, pos, &mut chunk);
        if n == 0 {
            break;
        }
        for (i, &b) in chunk[..n].iter().enumerate() {
            let abs_off = pos + i;
            if b == b'\n' {
                if !line_too_long
                    && let Ok(line_str) = core::str::from_utf8(&line_buf)
                    && let Some(title) = pala_core::toc::detect_txt_chapter_heading(line_str)
                    && entries.last().is_none_or(|e| e.offset != line_start_offset)
                {
                    entries.push(pala_core::toc::TocEntry {
                        offset: line_start_offset,
                        title: alloc::string::String::from(title),
                    });
                    if entries.len() >= pala_core::toc::MAX_TOC_ENTRIES {
                        break;
                    }
                }
                line_buf.clear();
                line_too_long = false;
                line_start_offset = abs_off + 1;
            } else if !line_too_long {
                if line_buf.len() < 128 {
                    line_buf.push(b);
                } else {
                    line_too_long = true;
                }
            }
        }
        pos += n;
    }

    if !line_too_long
        && !line_buf.is_empty()
        && entries.len() < pala_core::toc::MAX_TOC_ENTRIES
        && let Ok(line_str) = core::str::from_utf8(&line_buf)
        && let Some(title) = pala_core::toc::detect_txt_chapter_heading(line_str)
        && entries.last().is_none_or(|e| e.offset != line_start_offset)
    {
        entries.push(pala_core::toc::TocEntry {
            offset: line_start_offset,
            title: alloc::string::String::from(title),
        });
    }

    if !entries.is_empty() {
        let mut toc_buf = [0u8; 64];
        if let Some(toc_str) = pala_core::http_util::format_meta_path_nul(filename, b"toc", &mut toc_buf)
            && let Ok(toc_path) = littlefs2::path::Path::from_str_with_nul(toc_str)
        {
            let encoded = pala_core::toc::encode_toc(&entries);
            let _ = fs.open_file_with_options_and_then(
                |opts| opts.write(true).create(true).truncate(true),
                toc_path,
                |file| {
                    file.write_all(&encoded)?;
                    Ok(())
                },
            );
        }
    }

    entries
}

/// Scan an existing book for chapter headings and persist `/.<book>.toc` if found.
pub fn scan_book_toc(
    filename: &str,
    fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
) -> Vec<pala_core::toc::TocEntry> {
    let Some(mut stream) = BookStream::open(filename, fs) else {
        return Vec::new();
    };
    scan_book_toc_with_stream(filename, &mut stream, fs)
}

pub(super) fn format_usize_stack(mut val: usize, buf: &mut [u8; 20]) -> &[u8] {
    if val == 0 {
        buf[19] = b'0';
        return &buf[19..];
    }
    let mut idx = buf.len();
    while val > 0 {
        idx -= 1;
        buf[idx] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    &buf[idx..]
}

pub(super) fn read_all_into(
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

#[allow(clippy::too_many_arguments)]
pub(super) fn layout_page(
    mut display: Option<&mut HeltecDisplay>,
    font: &ReaderFont,
    fg_color: BinaryColor,
    valid_str: &str,
    settings: &DeviceSettings,
    initial_para_start: bool,
    at_eof: bool,
) -> usize {
    let margin_x = match settings.margins {
        0 => 2,
        1 => 8,
        _ => 16,
    };
    let line_height = font.base_line_height() + i32::from(settings.line_spacing);
    let half_para_step = (line_height / 2).max(4);
    let (top_y, bottom_limit) = match settings.status_bar_mode {
        0 => (18, 115),
        1 => (3, 118),
        _ => (3, 120),
    };
    let max_width = 250 - (margin_x * 2);
    let space_width = font.measure_str(" ", false).max(3);
    let bionic = settings.bionic_reading;

    let mut bytes_consumed = 0;
    let mut cursor_y = top_y + font.base_line_height() - 1;
    let mut cursor_x = margin_x;

    let mut word_buf = [0u8; 128];
    let mut word_len_bytes = 0;
    let mut orig_word_bytes = 0;
    let mut word_width_approx = 0;
    let mut current_line_width = 0;
    let mut line_has_content = false;
    let mut page_has_content = false;
    let mut at_para_start = initial_para_start;

    let use_justify = settings.justify && display.is_some();
    let mut line_words: Vec<LineWord> = if use_justify {
        Vec::with_capacity(16)
    } else {
        Vec::new()
    };
    let mut line_text: Vec<u8> = if use_justify {
        Vec::with_capacity(64)
    } else {
        Vec::new()
    };
    let mut line_start_x = margin_x;

    for (byte_idx, c) in valid_str.char_indices() {
        if cursor_y > bottom_limit {
            break;
        }
        // Skip leading blank newlines/CR at the very top of a page (e.g. after a paragraph break straddling pages)
        if !page_has_content && word_len_bytes == 0 && matches!(c, '\n' | '\r') {
            bytes_consumed = byte_idx + c.len_utf8();
            if c == '\n' {
                at_para_start = true;
            }
            continue;
        }
        if is_ignorable_char(c) {
            if !line_has_content && word_len_bytes == 0 {
                bytes_consumed = byte_idx + c.len_utf8();
            } else {
                orig_word_bytes += c.len_utf8();
            }
            continue;
        }

        let mapped_c = map_reader_char(c);
        let is_whitespace = mapped_c.is_whitespace();
        let is_hyphen = mapped_c == '-';

        if is_whitespace || is_hyphen {
            if is_hyphen {
                if settings.para_indent && at_para_start && !line_has_content && word_len_bytes == 0 {
                    cursor_x = margin_x + PARA_INDENT_PX;
                    line_start_x = margin_x + PARA_INDENT_PX;
                    current_line_width = PARA_INDENT_PX;
                    at_para_start = false;
                }
                if word_len_bytes < word_buf.len() {
                    word_buf[word_len_bytes] = b'-';
                    word_len_bytes += 1;
                }
            }

            if word_len_bytes > 0 {
                let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                let word_width = font.measure_word(draw_str, bionic);

                if current_line_width + word_width > max_width && line_has_content {
                    if use_justify {
                        flush_line_words(
                            &mut display,
                            font,
                            fg_color,
                            bionic,
                            &mut line_words,
                            &mut line_text,
                            line_start_x,
                            margin_x,
                            max_width,
                            space_width,
                            cursor_y,
                            true,
                        );
                    }
                    cursor_x = margin_x;
                    line_start_x = margin_x;
                    cursor_y += line_height;
                    current_line_width = 0;
                    line_has_content = false;
                    if cursor_y > bottom_limit {
                        break;
                    }
                }

                let advance = if use_justify {
                    let start = line_text.len();
                    line_text.extend_from_slice(draw_str.as_bytes());
                    line_words.push(LineWord {
                        start,
                        len: draw_str.len(),
                        width: word_width,
                        trailing_space: false,
                    });
                    word_width
                } else if let Some(disp) = display.as_deref_mut() {
                    font.draw_word(
                        draw_str,
                        Point::new(cursor_x, cursor_y),
                        fg_color,
                        bionic,
                        disp,
                    )
                    .max(word_width)
                } else {
                    word_width
                };
                cursor_x += advance;
                current_line_width += advance;
                line_has_content = true;
                page_has_content = true;
                at_para_start = false;
            }

            bytes_consumed = byte_idx + c.len_utf8();
            word_len_bytes = 0;
            orig_word_bytes = 0;
            word_width_approx = 0;

            if mapped_c == '\n' {
                if use_justify {
                    flush_line_words(
                        &mut display,
                        font,
                        fg_color,
                        bionic,
                        &mut line_words,
                        &mut line_text,
                        line_start_x,
                        margin_x,
                        max_width,
                        space_width,
                        cursor_y,
                        false,
                    );
                }
                let step = if !line_has_content && settings.half_para_gaps {
                    half_para_step
                } else {
                    line_height
                };
                cursor_x = margin_x;
                line_start_x = margin_x;
                cursor_y += step;
                current_line_width = 0;
                line_has_content = false;
                at_para_start = true;
            } else if is_whitespace && line_has_content {
                if use_justify && let Some(last) = line_words.last_mut() {
                    last.trailing_space = true;
                }
                cursor_x += space_width;
                current_line_width += space_width;
            }
        } else {
            if settings.para_indent && at_para_start && !line_has_content && word_len_bytes == 0 {
                cursor_x = margin_x + PARA_INDENT_PX;
                line_start_x = margin_x + PARA_INDENT_PX;
                current_line_width = PARA_INDENT_PX;
                at_para_start = false;
            }
            let mut encode_buf = [0u8; 4];
            let encoded = mapped_c.encode_utf8(&mut encode_buf);
            let char_width = font.measure_str(encoded, bionic);

            if (word_width_approx + char_width + 4 > max_width
                || word_len_bytes + encoded.len() > word_buf.len())
                && word_len_bytes > 0
            {
                let current_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
                let current_str_width = font.measure_word(current_str, bionic);
                let exact_char_width = if bionic {
                    font.measure_str(encoded, false)
                } else {
                    char_width
                };
                if current_str_width + exact_char_width > max_width
                    || word_len_bytes + encoded.len() > word_buf.len()
                {
                    if line_has_content && current_line_width + current_str_width > max_width {
                        if use_justify {
                            flush_line_words(
                                &mut display,
                                font,
                                fg_color,
                                bionic,
                                &mut line_words,
                                &mut line_text,
                                line_start_x,
                                margin_x,
                                max_width,
                                space_width,
                                cursor_y,
                                true,
                            );
                        }
                        cursor_x = margin_x;
                        line_start_x = margin_x;
                        cursor_y += line_height;
                        current_line_width = 0;
                        line_has_content = false;
                        if cursor_y > bottom_limit {
                            break;
                        }
                    }
                    if use_justify {
                        let start = line_text.len();
                        line_text.extend_from_slice(current_str.as_bytes());
                        line_words.push(LineWord {
                            start,
                            len: current_str.len(),
                            width: current_str_width,
                            trailing_space: false,
                        });
                        flush_line_words(
                            &mut display,
                            font,
                            fg_color,
                            bionic,
                            &mut line_words,
                            &mut line_text,
                            line_start_x,
                            margin_x,
                            max_width,
                            space_width,
                            cursor_y,
                            false,
                        );
                    } else if let Some(disp) = display.as_deref_mut() {
                        let _ = font.draw_word(
                            current_str,
                            Point::new(cursor_x, cursor_y),
                            fg_color,
                            bionic,
                            disp,
                        );
                    }
                    page_has_content = true;
                    bytes_consumed = byte_idx;
                    cursor_x = margin_x;
                    line_start_x = margin_x;
                    cursor_y += line_height;
                    current_line_width = 0;
                    line_has_content = false;
                    word_len_bytes = 0;
                    orig_word_bytes = 0;
                    word_width_approx = 0;
                    if cursor_y > bottom_limit {
                        break;
                    }
                } else {
                    word_width_approx = current_str_width;
                }
            }

            if word_len_bytes + encoded.len() <= word_buf.len() {
                word_buf[word_len_bytes..word_len_bytes + encoded.len()]
                    .copy_from_slice(encoded.as_bytes());
                word_len_bytes += encoded.len();
                word_width_approx += char_width;
            }
            orig_word_bytes += c.len_utf8();
        }
    }

    if word_len_bytes > 0 && cursor_y <= bottom_limit && (at_eof || bytes_consumed == 0) {
        let draw_str = core::str::from_utf8(&word_buf[..word_len_bytes]).unwrap_or("");
        let word_width = font.measure_word(draw_str, bionic);
        let mut fits = true;
        if current_line_width + word_width > max_width && line_has_content {
            if use_justify {
                flush_line_words(
                    &mut display,
                    font,
                    fg_color,
                    bionic,
                    &mut line_words,
                    &mut line_text,
                    line_start_x,
                    margin_x,
                    max_width,
                    space_width,
                    cursor_y,
                    true,
                );
            }
            cursor_y += line_height;
            if cursor_y > bottom_limit {
                fits = false;
            } else {
                cursor_x = margin_x;
                line_start_x = margin_x;
            }
        }
        if fits {
            if use_justify {
                let start = line_text.len();
                line_text.extend_from_slice(draw_str.as_bytes());
                line_words.push(LineWord {
                    start,
                    len: draw_str.len(),
                    width: word_width,
                    trailing_space: false,
                });
            } else if let Some(disp) = display.as_deref_mut() {
                let _ = font.draw_word(
                    draw_str,
                    Point::new(cursor_x, cursor_y),
                    fg_color,
                    bionic,
                    disp,
                );
            }
            bytes_consumed += orig_word_bytes;
        }
    }

    if use_justify && !line_words.is_empty() && cursor_y <= bottom_limit {
        flush_line_words(
            &mut display,
            font,
            fg_color,
            bionic,
            &mut line_words,
            &mut line_text,
            line_start_x,
            margin_x,
            max_width,
            space_width,
            cursor_y,
            false,
        );
    }

    // Consume trailing whitespace at EOF so books ending in blank lines don't show a blank final page
    if at_eof
        && bytes_consumed < valid_str.len()
        && valid_str[bytes_consumed..].trim().is_empty()
    {
        bytes_consumed = valid_str.len();
    }

    bytes_consumed
}
