//! Overstrikes, as a typewriter and `man` write bold and underline: a
//! character, a backspace and another character printed over it.

use few_fmt_text::walk_bytes;
use memchr::memchr;
use ratatui_core::style::Modifier;

/// The byte that moves back over the character before it.
pub(crate) const BACKSPACE: u8 = 0x08;

/// What a plus struck by an o shows.
const BULLET: &str = "\u{2022}";

/// How a piece of display text looks.
#[derive(Clone, Copy)]
pub(crate) enum Look {
    /// Text, with the attributes overstrikes gave it (none for text nothing
    /// struck).
    Text(Modifier),
    /// A marker for a control character or an invalid byte, as plain text
    /// shows it.
    Marker,
}

/// The character at the start of `bytes` when it is a printable one (no
/// control character, no invalid UTF-8), as a backspace's either side must be
/// to make an overstrike. Reads at most four bytes.
pub(crate) fn first_char(bytes: &[u8]) -> Option<&str> {
    let len = match *bytes.first()? {
        0..0x80 => 1,
        0xc0..0xe0 => 2,
        0xe0..0xf0 => 3,
        0xf0..0xf8 => 4,
        _ => return None,
    };
    printable(bytes.get(..len)?)
}

/// The printable character at the end of `bytes`, as [`first_char`] reads
/// one. Reads at most four bytes.
pub(crate) fn last_char(bytes: &[u8]) -> Option<&str> {
    // A character starts with a byte that is not a continuation byte, and has
    // at most three after it.
    let start = (bytes.len().saturating_sub(4)..bytes.len())
        .rev()
        .find(|&i| bytes[i] & 0xc0 != 0x80)?;
    printable(&bytes[start..])
}

/// `bytes` as a character, when they are exactly one and it is not a control
/// character.
fn printable(bytes: &[u8]) -> Option<&str> {
    let s = std::str::from_utf8(bytes).ok()?;
    let mut chars = s.chars();
    let c = chars.next()?;
    (chars.next().is_none() && !c.is_control()).then_some(s)
}

/// A character overstrikes have struck, and what it has come to show.
struct Cell<'a> {
    /// The character shown: the one struck first, one that covered it, or the
    /// bullet.
    shown: &'a str,
    /// Bold, underlined or both.
    attrs: Modifier,
    /// Where its bytes start in the text decoded: at the character struck
    /// first.
    start: usize,
}

impl<'a> Cell<'a> {
    /// Strikes the cell with `with`. `before` is the look of the overstrike
    /// before it on the line, which decides an underscore struck by an
    /// underscore.
    fn strike(&mut self, with: &'a str, before: Modifier) {
        let bullet_part = with == "+" || with == "o";
        if with == self.shown || (self.shown == BULLET && bullet_part) {
            // Struck with itself: bold. An underscore struck with an
            // underscore is bold or underlined: both when the cell is already
            // either, else as the overstrike before it, else bold.
            self.attrs |= if with != "_" {
                Modifier::BOLD
            } else if !self.attrs.is_empty() {
                Modifier::BOLD | Modifier::UNDERLINED
            } else if !before.is_empty() {
                before
            } else {
                Modifier::BOLD
            };
        } else if with == "_" {
            self.attrs |= Modifier::UNDERLINED;
        } else if self.shown == "_" {
            self.attrs |= Modifier::UNDERLINED;
            self.shown = with;
        } else if bullet_part && (self.shown == "+" || self.shown == "o") {
            self.shown = BULLET;
        } else {
            // A later character covers an earlier one, as on a terminal.
            self.shown = with;
        }
    }
}

/// Calls `emit(piece, look, bytes)` for each piece of `text`'s display text
/// in order, with its look and the bytes of `text` it shows: overstruck
/// characters as what they show, and everything else as plain text shows it,
/// a backspace that strikes nothing as `^H`. `before` is the look of the last
/// overstrike on the line so far, and is updated.
///
/// An overstrike is a printable character, a backspace and another printable
/// character (struck again any number of times): `c BS c` bold, `_ BS c` and
/// `c BS _` underlined, `_ BS c BS c` both, `+ BS o` a bullet.
pub(crate) fn decode<'a>(
    text: &'a [u8],
    before: &mut Modifier,
    emit: &mut impl FnMut(&str, Look, &[u8]),
) {
    let mut rest = text;
    let mut cell: Option<Cell<'a>> = None;
    // Where `rest` starts in `text`.
    let at = |rest: &[u8]| text.len() - rest.len();
    while let Some(bs) = memchr(BACKSPACE, rest) {
        let (head, tail) = (&rest[..bs], &rest[bs + 1..]);
        if let Some(with) = first_char(tail) {
            if head.is_empty()
                && let Some(struck) = &mut cell
            {
                struck.strike(with, *before);
                rest = &tail[with.len()..];
                continue;
            }
            if let Some(base) = last_char(head) {
                finish(cell.take(), &text[..at(rest)], before, emit);
                let unstruck = head.len() - base.len();
                plain(&head[..unstruck], emit);
                let mut struck = Cell {
                    shown: base,
                    attrs: Modifier::empty(),
                    start: at(rest) + unstruck,
                };
                struck.strike(with, *before);
                cell = Some(struck);
                rest = &tail[with.len()..];
                continue;
            }
        }
        // Nothing to strike, or nothing to strike it with.
        finish(cell.take(), &text[..at(rest)], before, emit);
        plain(&rest[..=bs], emit);
        rest = tail;
    }
    finish(cell, &text[..at(rest)], before, emit);
    plain(rest, emit);
}

/// Emits a struck cell, whose bytes end where `upto` (the text decoded so
/// far) does; it becomes the overstrike before the next.
fn finish(
    cell: Option<Cell<'_>>,
    upto: &[u8],
    before: &mut Modifier,
    emit: &mut impl FnMut(&str, Look, &[u8]),
) {
    if let Some(cell) = cell {
        if !cell.attrs.is_empty() {
            *before = cell.attrs;
        }
        emit(cell.shown, Look::Text(cell.attrs), &upto[cell.start..]);
    }
}

/// Emits `bytes` as plain text shows them.
fn plain(bytes: &[u8], emit: &mut impl FnMut(&str, Look, &[u8])) {
    walk_bytes(bytes, |shown, marker, bytes| {
        let look = if marker {
            Look::Marker
        } else {
            Look::Text(Modifier::empty())
        };
        emit(shown, look, bytes);
    });
}
