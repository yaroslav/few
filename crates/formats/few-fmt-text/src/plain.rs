//! Plain-text styling: ordinary text passes through, and everything that
//! would corrupt the display (control characters, invalid UTF-8 bytes, C1
//! code points) is replaced by a visible marker in reverse video, as in less.

use few_doc::{StyledLine, Styler};
use ratatui_core::style::Style;

/// Plain text with less-style visible markers for control characters,
/// invalid UTF-8 bytes and C1 code points.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlainStyler;

/// Every marker's style: reverse video, as in less.
pub const MARKER_STYLE: Style = Style::new().reversed();

const CARET: [&str; 32] = [
    "^@", "^A", "^B", "^C", "^D", "^E", "^F", "^G", "^H", "^I", "^J", "^K",
    "^L", "^M", "^N", "^O", "^P", "^Q", "^R", "^S", "^T", "^U", "^V", "^W",
    "^X", "^Y", "^Z", "^[", "^\\", "^]", "^^", "^_",
];

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// The two uppercase hex digits of `byte`.
fn hex(byte: u8) -> [u8; 2] {
    [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]
}

/// The marker a byte that is no character's shows as: `<XX>`, its two
/// uppercase hex digits.
#[must_use]
pub fn invalid_marker(byte: u8) -> [u8; 4] {
    let [hi, lo] = hex(byte);
    [b'<', hi, lo, b'>']
}

/// Emits `marker`, which is ASCII, as a marker piece.
fn emit_ascii(marker: &[u8], emit: &mut impl FnMut(&str, bool)) {
    emit(
        std::str::from_utf8(marker).expect("markers are ASCII"),
        true,
    );
}

/// One visible marker.
#[derive(Clone, Copy)]
enum Marker {
    /// A C0 control or DEL, shown in caret notation.
    Caret(u8),
    /// The code point U+0080..=U+009F whose low byte is given, shown as
    /// `<U+00XX>`.
    C1(u8),
    /// A byte that is not valid UTF-8, shown as `<XX>`.
    Invalid(u8),
}

impl Marker {
    /// The marker at `b[i]` of valid UTF-8 and how many bytes it covers;
    /// `None` for ordinary text (a tab included).
    #[inline]
    fn at(b: &[u8], i: usize) -> Option<(Self, usize)> {
        let c = b[i];
        match c {
            0..0x20 if c != b'\t' => Some((Self::Caret(c), 1)),
            0x7f => Some((Self::Caret(0x7f), 1)),
            // A valid U+0080..=U+009F is the two bytes C2 80..=9F. In valid
            // UTF-8 a C2 lead byte is always followed by a continuation
            // byte, so `b[i + 1]` exists.
            0xc2 if b[i + 1] <= 0x9f => Some((Self::C1(b[i + 1]), 2)),
            _ => None,
        }
    }

    /// Emits the marker's text as a marker piece.
    fn emit(self, emit: &mut impl FnMut(&str, bool)) {
        match self {
            Self::Caret(0x7f) => emit("^?", true),
            Self::Caret(c) => emit(CARET[usize::from(c)], true),
            Self::C1(low) => {
                let [hi, lo] = hex(low);
                emit_ascii(
                    &[b'<', b'U', b'+', b'0', b'0', hi, lo, b'>'],
                    emit,
                );
            }
            Self::Invalid(byte) => {
                let [hi, lo] = hex(byte);
                emit_ascii(&[b'<', hi, lo, b'>'], emit);
            }
        }
    }
}

/// Walks `line` once, calling `emit(piece, is_marker)` for each run of
/// ordinary text and each visible marker, in order: the display text plain
/// text has, which formats built on it show for the bytes they don't
/// interpret themselves.
pub fn walk(line: &[u8], mut emit: impl FnMut(&str, bool)) {
    walk_bytes(line, |piece, is_marker, _| emit(piece, is_marker));
}

/// [`walk`], handing each piece's bytes too: `emit(piece, is_marker,
/// bytes)`. A run of ordinary text is its own bytes; a marker stands for one
/// control character (one byte, or two for a C1 code point) or one invalid
/// byte.
pub fn walk_bytes(line: &[u8], mut emit: impl FnMut(&str, bool, &[u8])) {
    for chunk in line.utf8_chunks() {
        let valid = chunk.valid();
        let b = valid.as_bytes();
        let mut run = 0;
        let mut i = 0;
        while i < b.len() {
            let Some((marker, width)) = Marker::at(b, i) else {
                i += 1;
                continue;
            };
            if run < i {
                emit(&valid[run..i], false, &b[run..i]);
            }
            marker.emit(&mut |piece, is_marker| {
                emit(piece, is_marker, &b[i..i + width])
            });
            i += width;
            run = i;
        }
        if run < b.len() {
            emit(&valid[run..], false, &b[run..]);
        }
        for byte in chunk.invalid() {
            Marker::Invalid(*byte).emit(&mut |piece, is_marker| {
                emit(piece, is_marker, std::slice::from_ref(byte));
            });
        }
    }
}

impl Styler for PlainStyler {
    type State = ();

    fn initial(&self) {}

    fn advance(&self, _line: &[u8], _st: &mut ()) {}

    fn style(&self, line: &[u8], _st: &mut (), out: &mut StyledLine) {
        walk(line, |piece, is_marker| {
            out.push(
                piece,
                if is_marker {
                    MARKER_STYLE
                } else {
                    Style::new()
                },
            );
        });
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        walk(line, |piece, _| out.push_str(piece));
    }
}
