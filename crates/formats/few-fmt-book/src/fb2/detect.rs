//! Telling an FB2 by its first bytes, or by its name.

use std::borrow::Cow;
use std::path::Path;

use encoding_rs::{UTF_16BE, UTF_16LE};

/// The root element's local name.
const ROOT: &[u8] = b"FictionBook";

/// A zip entry's local header: its signature, where its name's length is, and
/// its size before its name.
const LOCAL: &[u8] = b"PK\x03\x04";
const NAME_LEN_AT: usize = 26;
const LOCAL_LEN: usize = 30;

/// Whether `head`, a file's first bytes, starts a FictionBook: after a byte
/// order mark, the XML declaration, comments, processing instructions and a
/// DOCTYPE, a root element whose local name is `FictionBook`. In UTF-16 too.
/// The file's name has no say.
#[must_use]
pub fn is_fb2(head: &[u8]) -> bool {
    root_is_fiction_book(&as_ascii(head)) == Some(true)
}

/// Whether `head`, the first bytes of a stream still arriving, may turn out
/// an FB2: all of it is as an FB2 starts as far as it goes (the declaration,
/// comments and the like cut short, or the root's name cut short within
/// `FictionBook`), or it is one already.
pub(crate) fn may_be_an_fb2(head: &[u8]) -> bool {
    root_is_fiction_book(&as_ascii(head)) != Some(false)
}

/// Whether `head` starts a zipped FB2 (`.fb2.zip`, `.fbz`): a zip whose first
/// entry's name ends in `.fb2`, in any case.
#[must_use]
pub fn is_zipped_fb2(head: &[u8]) -> bool {
    if !head.starts_with(LOCAL) {
        return false;
    }
    let Some(len) = head.get(NAME_LEN_AT..NAME_LEN_AT + 2) else {
        return false;
    };
    let len = usize::from(u16::from_le_bytes([len[0], len[1]]));
    head.get(LOCAL_LEN..LOCAL_LEN + len)
        .is_some_and(|name| ends_with_ignoring_case(name, b".fb2"))
}

/// Whether `path` names an FB2 (`.fb2`) or a zipped one (`.fbz`, `.fb2.zip`),
/// in any case, and `head` starts as such a file does: XML (`<` after a byte
/// order mark and white space, or UTF-16 text) for `.fb2`, a zip for the
/// others. Then the name tells it, though its root may lie further in than a
/// head shows.
#[must_use]
pub(crate) fn named_fb2(path: &Path, head: &[u8]) -> bool {
    let Some(name) = path.file_name().map(|n| n.as_encoded_bytes()) else {
        return false;
    };
    if ends_with_ignoring_case(name, b".fb2") {
        let text = as_ascii(head);
        return text.trim_ascii_start().starts_with(b"<");
    }
    (ends_with_ignoring_case(name, b".fbz")
        || ends_with_ignoring_case(name, b".fb2.zip"))
        && head.starts_with(LOCAL)
}

/// Whether `bytes` ends in `suffix`, ASCII letters in any case.
fn ends_with_ignoring_case(bytes: &[u8], suffix: &[u8]) -> bool {
    bytes.len() >= suffix.len()
        && bytes[bytes.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// `head` with any byte order mark left out, UTF-16 text decoded (with or
/// without a mark): what a root is looked for in.
fn as_ascii(head: &[u8]) -> Cow<'_, [u8]> {
    if let Some(rest) = head.strip_prefix(b"\xEF\xBB\xBF") {
        return Cow::Borrowed(rest);
    }
    let utf16 = match head {
        [0xFF, 0xFE, ..] | [b'<', 0, ..] => Some(UTF_16LE),
        [0xFE, 0xFF, ..] | [0, b'<', ..] => Some(UTF_16BE),
        _ => None,
    };
    match utf16 {
        Some(encoding) => {
            let (text, _, _) = encoding.decode(head);
            Cow::Owned(text.into_owned().into_bytes())
        }
        None => Cow::Borrowed(head),
    }
}

/// Whether the first element of `text` is called `FictionBook`, whatever its
/// prefix, after white space, the declaration, comments, processing
/// instructions and a DOCTYPE: `None` while `text`, cut short, can't tell and
/// all of it is as an FB2 starts.
fn root_is_fiction_book(text: &[u8]) -> Option<bool> {
    let mut at = 0;
    let mut passed = false;
    loop {
        at += text[at..].len() - text[at..].trim_ascii_start().len();
        let rest = &text[at..];
        if rest.is_empty() {
            // White space alone starts nothing; after markup, more may come.
            return if passed { None } else { Some(false) };
        }
        passed = true;
        if rest.starts_with(b"<?") {
            at += find(rest, b"?>")? + 2;
        } else if rest.starts_with(b"<!--") {
            at += 4 + find(&rest[4..], b"-->")? + 3;
        } else if rest.starts_with(b"<!") {
            at += declaration_end(rest)?;
        } else if let Some(tag) = rest.strip_prefix(b"<") {
            let name_len = tag
                .iter()
                .position(|&b| {
                    b.is_ascii_whitespace() || b == b'>' || b == b'/'
                })
                .unwrap_or(tag.len());
            let name = &tag[..name_len];
            let local = name.rsplit(|&b| b == b':').next().unwrap_or(name);
            if name_len == tag.len() {
                // Cut short in the name: it may still be the one.
                return (!ROOT.starts_with(local)).then_some(false);
            }
            return Some(local == ROOT);
        } else {
            return Some(false);
        }
    }
}

/// Where a declaration starting `rest` (`<!DOCTYPE …>`) ends, past its `>`:
/// its internal subset in brackets and its quoted strings passed over.
pub(crate) fn declaration_end(rest: &[u8]) -> Option<usize> {
    let mut quote: Option<u8> = None;
    let mut subset = false;
    for (i, &b) in rest.iter().enumerate().skip(2) {
        match (quote, b) {
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'[') => subset = true,
            (None, b']') => subset = false,
            (None, b'>') if !subset => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// Where `needle` first is in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    memchr::memmem::find(hay, needle)
}
