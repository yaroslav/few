//! Which input is a manual page: one with overstrikes, or one groff's grotty
//! wrote in SGR sequences under a manual page's title.

use few_fmt_text::ansi::{Piece, Sgr, apply, pieces, style_of};
use memchr::{memchr, memchr_iter};
use ratatui_core::style::Modifier;

use crate::overstrike::{BACKSPACE, first_char, last_char};

/// How many of an input's first lines that hold anything may be its title.
const TITLE_LINES: usize = 3;

/// Whether `head`, the start of an input, has an overstrike pair: the same
/// printable character on both sides of a backspace, or an underscore on one
/// side and a printable character on the other, neither a space, in text
/// outside escape sequences. A stray backspace, two different characters (`a
/// BS b`) or rubbing out (`_ BS SP BS`) is no pair. A head with a NUL byte is
/// binary data, whatever it holds.
#[must_use]
pub fn has_overstrikes(head: &[u8]) -> bool {
    pieces(head)
        .any(|piece| matches!(piece, Piece::Text(text) if has_pair(text)))
        && memchr(0, head).is_none()
}

/// Whether `text` has an overstrike pair, as [`has_overstrikes`] counts them.
fn has_pair(text: &[u8]) -> bool {
    let ink = |c: &str| !c.starts_with(char::is_whitespace);
    memchr_iter(BACKSPACE, text).any(|at| {
        let (Some(struck), Some(with)) =
            (last_char(&text[..at]), first_char(&text[at + 1..]))
        else {
            return false;
        };
        ink(struck)
            && ink(with)
            && (struck == with || struck == "_" || with == "_")
    })
}

/// Whether `head`, the start of an input, is a manual page that groff's
/// grotty wrote with SGR sequences instead of overstrikes (its default on
/// many Linux systems): one of its first three lines that hold anything is a
/// manual page's title, and an SGR sequence in it turns bold, underline or
/// italic on. A head with a NUL byte is binary data, whatever it holds.
///
/// A title is the page's name and section, `NAME(SECTION)` with a section
/// that starts with a digit, at both ends of the line, the same, with at
/// least two spaces between each and the text in the middle:
/// `LS(1)    User Commands    LS(1)`. Escape sequences in the line don't
/// count.
#[must_use]
pub fn is_sgr_man_page(head: &[u8]) -> bool {
    let titled = head
        .split(|&b| b == b'\n')
        .map(shown)
        .filter(|line| {
            line.as_deref().is_none_or(|text| !text.trim().is_empty())
        })
        .take(TITLE_LINES)
        .any(|line| line.as_deref().is_some_and(is_title));
    titled && has_sgr_looks(head) && memchr(0, head).is_none()
}

/// The text `line` shows, leaving its escape sequences out; `None` when it
/// isn't UTF-8.
fn shown(line: &[u8]) -> Option<String> {
    let mut text = String::new();
    for piece in pieces(line) {
        if let Piece::Text(bytes) = piece {
            text.push_str(std::str::from_utf8(bytes).ok()?);
        }
    }
    Some(text)
}

/// Whether `line` is a manual page's title, as [`is_sgr_man_page`] reads one.
fn is_title(line: &str) -> bool {
    let line = line.trim();
    let Some(end) = line.find(char::is_whitespace) else {
        return false;
    };
    let name = &line[..end];
    // Between the name at the start and the same at the end: two spaces or
    // more, text, and two spaces or more.
    let Some(between) = line
        .strip_suffix(name)
        .and_then(|rest| rest.get(name.len()..))
    else {
        return false;
    };
    let gap = |spaces: &mut dyn Iterator<Item = char>| {
        spaces.take_while(|c| c.is_whitespace()).count()
    };
    is_page_name(name)
        && !between.trim().is_empty()
        && gap(&mut between.chars()) >= 2
        && gap(&mut between.chars().rev()) >= 2
}

/// Whether `word` is a page's name and section, `NAME(SECTION)`: a name of
/// anything, and a section that starts with a digit and holds no parenthesis
/// that closes it.
fn is_page_name(word: &str) -> bool {
    let Some(open) = word.strip_suffix(')') else {
        return false;
    };
    open.match_indices('(').any(|(at, _)| {
        let section = &open[at + 1..];
        at > 0
            && section.starts_with(|c: char| c.is_ascii_digit())
            && !section.contains(')')
    })
}

/// Whether `head` has an SGR sequence that turns bold, underline or italic
/// on.
fn has_sgr_looks(head: &[u8]) -> bool {
    let looks = Modifier::BOLD | Modifier::UNDERLINED | Modifier::ITALIC;
    pieces(head).any(|piece| {
        let Piece::Sgr(params) = piece else {
            return false;
        };
        let mut sgr = Sgr::default();
        apply(params, &mut sgr);
        style_of(&sgr).add_modifier.intersects(looks)
    })
}
