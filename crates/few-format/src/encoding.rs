//! What an input's text is encoded in, told from its first bytes: by name, by
//! a byte-order mark, by reading as UTF-8, else by a guess (chardetng) that
//! must read the head clean.

use std::borrow::Cow;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{
    BIG5, DecoderResult, EUC_JP, EUC_KR, Encoding, GB18030, GBK, ISO_2022_JP,
    SHIFT_JIS, UTF_8, UTF_16BE, UTF_16LE,
};
use few_stream::EncodedLines;

use crate::PROBE_LEN;

/// What an input's text is encoded in, and how few knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextEncoding {
    encoding: &'static Encoding,
    told: Told,
}

/// How an encoding was told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    /// `--encoding` named it.
    Named,
    /// A byte-order mark: UTF-8, UTF-16LE or UTF-16BE.
    ByteOrderMark,
    /// The head reads as UTF-8 (a few stray bytes aside), or tells nothing
    /// else: it holds a NUL byte, or bytes no guess reads clean.
    Utf8,
    /// chardetng guessed it from the head.
    Guessed,
}

/// What `--encoding` says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncodingSetting {
    /// Tell it from the text.
    #[default]
    Auto,
    /// This encoding, whatever the text holds.
    Named(&'static Encoding),
}

/// The most of a head chardetng is given, from just before its first byte
/// that isn't ASCII.
pub const GUESS_WINDOW: usize = 16 * 1024;

/// A head that isn't UTF-8 still reads as UTF-8, its stray bytes shown as
/// such, when it holds this many valid characters of more than a byte for
/// each byte that is no character's: text in another encoding holds well
/// under one (a third at most), while a UTF-8 log with a stray byte here and
/// there holds one or more.
const STRAY_BYTES: usize = 1;

/// What follows the ESC of each of ISO-2022-JP's escapes to its two-byte
/// mode, which no other text holds. Its escapes back to one byte a character
/// (`ESC ( B`, `ESC ( J`) prove nothing: `tput sgr0` ends a colour with one.
const TWO_BYTE_ESCAPES: [&[u8]; 2] = [b"$@", b"$B"];

impl Default for TextEncoding {
    fn default() -> Self {
        TextEncoding::UTF_8
    }
}

impl TextEncoding {
    /// UTF-8, told by its text: what few reads unless told otherwise.
    pub const UTF_8: TextEncoding = TextEncoding {
        encoding: UTF_8,
        told: Told::Utf8,
    };

    /// The encoding of an input whose first bytes are `head` (all of it when
    /// `whole`), in order: the one `setting` names; a byte-order mark's;
    /// UTF-8 for a head holding a NUL byte (no text, every byte shown as it
    /// is); for an all-ASCII head, ISO-2022-JP when it holds an escape to
    /// ISO-2022-JP's two-byte mode and chardetng guesses so from that escape
    /// on, else UTF-8 (so an all-ASCII head is UTF-8 whatever comes after
    /// it); UTF-8 when the head reads as UTF-8 (a character cut short at the
    /// end of a head that goes on, or a few stray bytes, aside); else
    /// chardetng's guess from just before the first byte that isn't ASCII;
    /// else UTF-8. chardetng is given at most [`GUESS_WINDOW`] bytes of the
    /// head, and its guess stands only when those read clean in it (nothing
    /// malformed, no C1 control).
    #[must_use]
    pub fn tell(
        setting: EncodingSetting,
        head: &[u8],
        whole: bool,
    ) -> TextEncoding {
        let told = |encoding, told| TextEncoding { encoding, told };
        if let EncodingSetting::Named(encoding) = setting {
            return told(encoding, Told::Named);
        }
        if let Some((encoding, _)) = Encoding::for_bom(head) {
            return told(encoding, Told::ByteOrderMark);
        }
        if memchr::memchr(0, head).is_some() {
            return TextEncoding::UTF_8;
        }
        let guessed = if head.is_ascii() {
            two_byte_escape(head)
                .and_then(|at| guess(head, at, whole))
                .filter(|&encoding| encoding == ISO_2022_JP)
        } else if reads_as_utf8(head, whole) {
            None
        } else {
            let first = head.iter().position(|b| !b.is_ascii()).unwrap_or(0);
            guess(head, first.saturating_sub(2), whole)
        };
        guessed.map_or(TextEncoding::UTF_8, |encoding| {
            told(encoding, Told::Guessed)
        })
    }

    /// The encoding.
    #[must_use]
    pub fn encoding(self) -> &'static Encoding {
        self.encoding
    }

    /// How it was told.
    #[must_use]
    pub fn told(self) -> Told {
        self.told
    }

    /// Whether it is UTF-8.
    #[must_use]
    pub fn is_utf8(self) -> bool {
        self.encoding == UTF_8
    }

    /// For the info box: `windows-1251 (guessed)`, `UTF-16LE`, `UTF-8`.
    #[must_use]
    pub fn said(self) -> String {
        let name = self.encoding.name();
        match self.told {
            Told::Guessed => format!("{name} (guessed)"),
            Told::Named | Told::ByteOrderMark | Told::Utf8 => name.to_owned(),
        }
    }

    /// `head` decoded to UTF-8 for detection (malformed bytes as U+FFFD, a
    /// byte-order mark as U+FEFF), at most [`PROBE_LEN`] bytes of it and
    /// ending on a character; borrowed for UTF-8.
    #[must_use]
    pub fn text_head(self, head: &[u8]) -> Cow<'_, [u8]> {
        if self.is_utf8() {
            return Cow::Borrowed(head);
        }
        let mut decoder = self.encoding.new_decoder_without_bom_handling();
        let most = decoder
            .max_utf8_buffer_length(head.len())
            .unwrap_or(PROBE_LEN);
        let mut text = String::with_capacity(most);
        // A character cut short at the end of the head is left out.
        let _ = decoder.decode_to_string(head, &mut text, false);
        text.truncate(text.floor_char_boundary(PROBE_LEN));
        Cow::Owned(text.into_bytes())
    }

    /// How its lines are found and long ones cut: `None` for UTF-8, which a
    /// document reads as it always does.
    #[must_use]
    pub fn line_ends(self) -> Option<EncodedLines> {
        let encoding = self.encoding;
        Some(if encoding == UTF_8 {
            return None;
        } else if encoding == UTF_16LE {
            EncodedLines::UTF_16LE
        } else if encoding == UTF_16BE {
            EncodedLines::UTF_16BE
        } else if encoding == ISO_2022_JP {
            EncodedLines::ISO_2022_JP
        } else if [SHIFT_JIS, EUC_JP, EUC_KR, GBK, GB18030, BIG5]
            .contains(&encoding)
        {
            EncodedLines::MULTI_BYTE
        } else {
            EncodedLines::SINGLE_BYTE
        })
    }

    /// Whether its text can be read as a table: not UTF-16, whose units hold
    /// separators' bytes inside characters.
    #[must_use]
    pub fn reads_tables(self) -> bool {
        self.encoding != UTF_16LE && self.encoding != UTF_16BE
    }
}

/// Whether `head` reads as UTF-8: valid, or cut short in its last character
/// when more comes after it, or holding only a few stray bytes among many
/// characters of more than a byte.
fn reads_as_utf8(head: &[u8], whole: bool) -> bool {
    let error = match std::str::from_utf8(head) {
        Ok(_) => return true,
        Err(error) => error,
    };
    if error.error_len().is_none() && !whole {
        return true;
    }
    let (mut characters, mut stray, mut seen) = (0, 0, 0);
    let mut chunks = head.utf8_chunks().peekable();
    while let Some(chunk) = chunks.next() {
        characters += chunk.valid().bytes().filter(|&b| b >= 0xC0).count();
        let invalid = chunk.invalid();
        seen += chunk.valid().len() + invalid.len();
        let cut_short = chunks.peek().is_none()
            && !whole
            && std::str::from_utf8(invalid)
                .is_err_and(|e| e.error_len().is_none());
        if !cut_short {
            stray += invalid.len();
        }
        // The rest holds a character of more than a byte per two bytes at
        // most: text in another encoding is told within its first stray
        // bytes.
        if STRAY_BYTES * stray > characters + (head.len() - seen) / 2 {
            return false;
        }
    }
    characters >= STRAY_BYTES * stray
}

/// Where in `head` its first escape to ISO-2022-JP's two-byte mode starts.
fn two_byte_escape(head: &[u8]) -> Option<usize> {
    memchr::memchr_iter(0x1B, head).find(|&at| {
        head.get(at + 1..at + 3)
            .is_some_and(|after| TWO_BYTE_ESCAPES.contains(&after))
    })
}

/// chardetng's guess at the encoding of `head` from `start` on, for at most
/// [`GUESS_WINDOW`] bytes, when those bytes read clean in it.
fn guess(
    head: &[u8],
    start: usize,
    whole: bool,
) -> Option<&'static Encoding> {
    let end = start.saturating_add(GUESS_WINDOW).min(head.len());
    let window = &head[start..end];
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    detector.feed(window, whole && end == head.len());
    let encoding = detector.guess(None, Utf8Detection::Deny);
    reads_clean(encoding, window).then_some(encoding)
}

/// Whether `bytes` decode in `encoding` with nothing malformed and no C1
/// control, a character cut short at their end aside.
fn reads_clean(encoding: &'static Encoding, bytes: &[u8]) -> bool {
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let Some(most) =
        decoder.max_utf8_buffer_length_without_replacement(bytes.len())
    else {
        return false;
    };
    let mut text = String::with_capacity(most);
    let (result, _) =
        decoder.decode_to_string_without_replacement(bytes, &mut text, false);
    result == DecoderResult::InputEmpty
        && !text.chars().any(|c| matches!(c, '\u{80}'..='\u{9f}'))
}
