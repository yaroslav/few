//! Reading the trees of a book's package documents: elements by name, their
//! text, and the paths their hrefs name in the archive.

pub(crate) use crate::shared::{
    children_named, elements, encoded, escaped, named, text_of,
};

/// Whether the space-separated list `tokens` holds `token`.
pub(crate) fn has_token(tokens: &str, token: &str) -> bool {
    tokens.split_ascii_whitespace().any(|t| t == token)
}

/// What `href` names from the document at `base` (its path in the archive):
/// the path in the archive and the fragment, if any. `None` for an href with
/// a scheme (`http:`, `data:`): no file of the book. Percent-escapes are
/// decoded; `.` and `..` are walked, `..` never above the archive's root; an
/// href of a fragment alone names `base` itself.
pub(crate) fn resolve(
    base: &str,
    href: &str,
) -> Option<(String, Option<String>)> {
    let href = href.trim();
    let (href, fragment) = match href.split_once('#') {
        Some((href, fragment)) => (href, Some(decoded(fragment)?)),
        None => (href, None),
    };
    let href = href.split_once('?').map_or(href, |(path, _)| path);
    let scheme = href.find(':');
    if scheme.is_some_and(|at| !href[..at].contains('/')) {
        return None;
    }
    if href.is_empty() {
        return Some((base.to_owned(), fragment));
    }
    let href = decoded(href)?;
    let mut parts: Vec<&str> = Vec::new();
    if !href.starts_with('/') {
        parts.extend(base.split('/'));
        // The document's own name: its folder is the base.
        parts.pop();
    }
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.retain(|part| !part.is_empty());
    Some((parts.join("/"), fragment))
}

/// `text` with its percent-escapes decoded (a `%` without two hex digits kept
/// as it is); `None` when that is no UTF-8.
pub(crate) fn decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        if bytes[at] == b'%'
            && let (Some(&high), Some(&low)) =
                (bytes.get(at + 1), bytes.get(at + 2))
            && let (Some(high), Some(low)) = (hex(high), hex(low))
        {
            out.push((high * 16 + low) as u8);
            at += 3;
            continue;
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8(out).ok()
}
