//! Which inputs are HTML pages, and which parser reads each.

use std::borrow::Cow;
use std::path::Path;

use encoding_rs::{UTF_16BE, UTF_16LE};

/// The parser a page is read with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parser {
    /// HTML's own, as browsers parse a page.
    Html,
    /// XML's, for XHTML: HTML's would let `<title/>` take the rest of the
    /// page as its text.
    Xhtml,
}

/// The XHTML namespace.
const XHTML_NAMESPACE: &[u8] = b"http://www.w3.org/1999/xhtml";

/// Whether `head`, a page's first bytes, starts as an HTML page: after a byte
/// order mark, white space and comments, with `<!doctype html` or `<html`
/// (any case).
#[must_use]
pub fn is_html(head: &[u8]) -> bool {
    let text = without_bom(head);
    let rest = after_comments(&text);
    starts_tag(rest, b"<!doctype") && {
        let after = trim_start(&rest[b"<!doctype".len()..]);
        after.len() < rest.len() - b"<!doctype".len()
            && starts_tag(after, b"html")
    } || starts_tag(rest, b"<html")
}

/// Whether `head`, a stream's first bytes, may still turn out a page once
/// more of it comes: after a byte order mark, white space and comments (as a
/// browser starts a page it saved), what follows is the start of `<!doctype
/// html` or `<html` (any case) cut short, or nothing after a comment; or an
/// XML declaration and what may follow it in an XHTML page (see
/// [`xhtml_root`]), cut short before its root's start tag ends.
#[must_use]
pub fn may_be_a_page(head: &[u8]) -> bool {
    let text = without_bom(head);
    let start = trim_start(&text);
    let mut rest = start;
    while rest.starts_with(b"<!--") {
        match past(&rest[4..], b"-->") {
            Some(after) => rest = trim_start(after),
            None => return true,
        }
    }
    let cut_short = |whole: &[u8]| {
        rest.len() < whole.len()
            && whole[..rest.len()].eq_ignore_ascii_case(rest)
    };
    // Comments alone, so far.
    if rest.is_empty() {
        return !start.is_empty();
    }
    if cut_short(b"<!doctype html")
        || cut_short(b"<html")
        || cut_short(b"<?xml ")
    {
        return true;
    }
    if !rest.starts_with(b"<?xml")
        || !rest.get(5).is_some_and(u8::is_ascii_whitespace)
    {
        return false;
    }
    let Some(after) = past(rest, b"?>") else {
        return true;
    };
    let Some(root) = past_prolog(after) else {
        return true;
    };
    root.len() <= 5 && b"<html".starts_with(root)
        || root.starts_with(b"<html")
            && root[5].is_ascii_whitespace()
            && !root.contains(&b'>')
}

/// Whether `head` is an XHTML page by content: an XML declaration, then (past
/// comments, processing instructions and a doctype) an `html` root in the
/// XHTML namespace.
#[must_use]
pub fn xhtml_root(head: &[u8]) -> bool {
    let text = without_bom(head);
    let rest = trim_start(&text);
    if !rest.starts_with(b"<?xml")
        || !rest.get(5).is_some_and(u8::is_ascii_whitespace)
    {
        return false;
    }
    let Some(rest) = past(rest, b"?>").and_then(past_prolog) else {
        return false;
    };
    if !(rest.starts_with(b"<html")
        && rest.get(5).is_some_and(|&b| {
            b.is_ascii_whitespace() || b == b'>' || b == b'/'
        }))
    {
        return false;
    }
    root_namespace(&rest[5..]) == Some(XHTML_NAMESPACE)
}

/// The parser a page's name asks for: `.html` and `.htm` HTML's, `.xhtml`
/// XML's (any case).
pub(crate) fn by_name(path: &Path) -> Option<Parser> {
    let extension = path.extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("html")
        || extension.eq_ignore_ascii_case("htm")
    {
        Some(Parser::Html)
    } else if extension.eq_ignore_ascii_case("xhtml") {
        Some(Parser::Xhtml)
    } else {
        None
    }
}

/// `head` as ASCII-compatible bytes: after a UTF-8 byte order mark, or a
/// UTF-16 one's text decoded.
fn without_bom(head: &[u8]) -> Cow<'_, [u8]> {
    if let Some(rest) = head.strip_prefix(b"\xEF\xBB\xBF") {
        return Cow::Borrowed(rest);
    }
    let encoding = match head {
        [0xFF, 0xFE, ..] => UTF_16LE,
        [0xFE, 0xFF, ..] => UTF_16BE,
        _ => return Cow::Borrowed(head),
    };
    // Enough of it to see past a few comments.
    let piece = &head[2..head.len().min(16 << 10)];
    let (text, _) = encoding.decode_without_bom_handling(piece);
    Cow::Owned(text.into_owned().into_bytes())
}

fn trim_start(bytes: &[u8]) -> &[u8] {
    let skip = bytes.iter().take_while(|b| b.is_ascii_whitespace()).count();
    &bytes[skip..]
}

/// What follows white space and comments at the start of `text`; an unclosed
/// comment leaves nothing.
fn after_comments(text: &[u8]) -> &[u8] {
    let mut rest = trim_start(text);
    while rest.starts_with(b"<!--") {
        rest = match past(&rest[4..], b"-->") {
            Some(after) => trim_start(after),
            None => return &[],
        };
    }
    rest
}

/// Whether `text` starts with `tag` (any case) followed by white space, `>`,
/// `/` or the end.
fn starts_tag(text: &[u8], tag: &[u8]) -> bool {
    text.len() >= tag.len()
        && text[..tag.len()].eq_ignore_ascii_case(tag)
        && text.get(tag.len()).is_none_or(|&b| {
            b.is_ascii_whitespace() || b == b'>' || b == b'/'
        })
}

/// What follows the first `end` in `text`.
fn past<'a>(text: &'a [u8], end: &[u8]) -> Option<&'a [u8]> {
    let at = text.windows(end.len()).position(|w| w == end)?;
    Some(&text[at + end.len()..])
}

/// What follows an XML prolog's rest at the start of `text` (after its
/// declaration): white space, comments, processing instructions and a
/// doctype; `None` when one is cut short.
fn past_prolog(text: &[u8]) -> Option<&[u8]> {
    let mut rest = text;
    loop {
        rest = trim_start(rest);
        rest = if rest.starts_with(b"<!--") {
            past(&rest[4..], b"-->")?
        } else if rest.starts_with(b"<?") {
            past(rest, b"?>")?
        } else if rest.starts_with(b"<!DOCTYPE") {
            past_doctype(rest)?
        } else {
            return Some(rest);
        };
    }
}

/// What follows a doctype at the start of `text`, quoted strings and an
/// internal subset within it.
fn past_doctype(text: &[u8]) -> Option<&[u8]> {
    let mut quote = None;
    let mut subset = false;
    for (i, &b) in text.iter().enumerate() {
        match (quote, b) {
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'[') => subset = true,
            (None, b']') => subset = false,
            (None, b'>') if !subset => return Some(&text[i + 1..]),
            _ => {}
        }
    }
    None
}

/// The value of the default namespace (`xmlns`) a start tag's attributes,
/// from just past its name, declare.
fn root_namespace(attrs: &[u8]) -> Option<&[u8]> {
    let mut rest = attrs;
    loop {
        rest = trim_start(rest);
        let name_len = rest
            .iter()
            .take_while(|&&b| {
                !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/')
            })
            .count();
        if name_len == 0 {
            return None;
        }
        let name = &rest[..name_len];
        rest = trim_start(&rest[name_len..]);
        let Some(after) = rest.strip_prefix(b"=") else {
            continue;
        };
        rest = trim_start(after);
        let (&quote, value) = rest.split_first()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let end = value.iter().position(|&b| b == quote)?;
        if name == b"xmlns" {
            return Some(&value[..end]);
        }
        rest = &value[end + 1..];
    }
}
