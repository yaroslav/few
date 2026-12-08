//! Text strings a PDF holds (a title, an outline's bookmark, a page label's
//! prefix), read as people read them.

/// A PDF text string as people read it, its first `most` characters: UTF-16BE
/// after its byte order mark (or UTF-16LE after its own), UTF-8 after its,
/// else PDFDocEncoding. Language marks (from one U+001B to the next) are left
/// out, as are control characters but for line breaks and tabs, which become
/// spaces. `None` when nothing but spaces is left. Only the bytes those
/// characters can take are read: a long string is never decoded whole.
pub(crate) fn text_string(bytes: &[u8], most: usize) -> Option<String> {
    // Four bytes a character at most, after a three-byte mark.
    let bytes =
        &bytes[..bytes.len().min(most.saturating_mul(4).saturating_add(3))];
    let utf16 = |units: &mut dyn Iterator<Item = u16>| -> Vec<char> {
        char::decode_utf16(units)
            .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect()
    };
    // A last odd byte of UTF-16 is no character.
    let chars: Vec<char> = if let Some(be) = bytes.strip_prefix(&[0xfe, 0xff])
    {
        utf16(
            &mut be
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| u16::from_be_bytes(pair)),
        )
    } else if let Some(le) = bytes.strip_prefix(&[0xff, 0xfe]) {
        // Not in the standard, but written by some programs and read by
        // viewers.
        utf16(
            &mut le
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| u16::from_le_bytes(pair)),
        )
    } else if let Some(utf8) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        String::from_utf8_lossy(utf8).chars().collect()
    } else {
        bytes
            .iter()
            .filter_map(|&byte| pdf_doc_char(byte))
            .collect()
    };
    let mut text = String::with_capacity(chars.len());
    let mut rest = &chars[..];
    while let Some((&c, after)) = rest.split_first() {
        rest = after;
        match c {
            // A language mark runs to the next ESC; one that never ends is a
            // stray control character.
            '\u{1b}' => {
                if let Some(end) = rest.iter().position(|&c| c == '\u{1b}') {
                    rest = &rest[end + 1..];
                }
            }
            '\t' | '\n' | '\r' => text.push(' '),
            _ if c.is_control() => {}
            _ => text.push(c),
        }
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(most).collect())
}

/// The character a PDFDocEncoding byte stands for; `None` for the bytes it
/// leaves undefined.
fn pdf_doc_char(byte: u8) -> Option<char> {
    /// 0x18 to 0x1F: accents on their own.
    const ACCENTS: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    /// 0x80 to 0x9E: punctuation, ligatures and letters Latin-1 lacks.
    const HIGH: [char; 31] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“',
        '”', '‘', '’', '‚', '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł',
        'œ', 'š', 'ž',
    ];
    match byte {
        0x18..=0x1f => Some(ACCENTS[usize::from(byte - 0x18)]),
        0x7f | 0x9f | 0xad => None,
        0x80..=0x9e => Some(HIGH[usize::from(byte - 0x80)]),
        0xa0 => Some('€'),
        // The rest is ASCII and Latin-1 (control characters are left out
        // later).
        _ => Some(char::from(byte)),
    }
}
