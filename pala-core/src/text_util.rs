//! Unicode typography normalization and ignorable-character filtering for bitmap fonts.

/// Returns `true` for zero-width / invisible characters that should be skipped rather than drawn
/// or counted as missing glyphs (BOM, soft hyphen, zero-width space/joiners).
#[must_use]
pub const fn is_ignorable_char(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{200B}'..='\u{200D}' | '\u{FEFF}')
}

/// Map rich Unicode typography characters into ASCII / Latin equivalents supported by the bitmap
/// `u8g2` fonts used by the reader.
#[must_use]
pub const fn map_reader_char(c: char) -> char {
    match c {
        '‘' | '’' | '‚' | '‛' | '`' | '\u{2032}' => '\'',
        '“' | '”' | '„' | '‟' | '«' | '»' | '\u{2033}' => '"',
        '—' | '–' | '―' | '−' => '-',
        '…' => '.',
        '\u{00A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\r' => ' ',
        '•' | '‣' | '◦' | '·' => '*',
        '×' => 'x',
        '÷' => '/',
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::{is_ignorable_char, map_reader_char};

    #[test]
    fn detects_ignorable_characters() {
        assert!(is_ignorable_char('\u{00AD}'));
        assert!(is_ignorable_char('\u{200B}'));
        assert!(is_ignorable_char('\u{200C}'));
        assert!(is_ignorable_char('\u{200D}'));
        assert!(is_ignorable_char('\u{FEFF}'));
        assert!(!is_ignorable_char('A'));
        assert!(!is_ignorable_char(' '));
        assert!(!is_ignorable_char('\u{00A0}'));
    }

    #[test]
    fn maps_unicode_punctuation_and_spaces() {
        assert_eq!(map_reader_char('‘'), '\'');
        assert_eq!(map_reader_char('’'), '\'');
        assert_eq!(map_reader_char('\u{2032}'), '\'');
        assert_eq!(map_reader_char('“'), '"');
        assert_eq!(map_reader_char('»'), '"');
        assert_eq!(map_reader_char('—'), '-');
        assert_eq!(map_reader_char('–'), '-');
        assert_eq!(map_reader_char('…'), '.');
        assert_eq!(map_reader_char('\u{00A0}'), ' ');
        assert_eq!(map_reader_char('\u{2009}'), ' ');
        assert_eq!(map_reader_char('•'), '*');
        assert_eq!(map_reader_char('×'), 'x');
        assert_eq!(map_reader_char('÷'), '/');
        assert_eq!(map_reader_char('é'), 'é');
    }
}
