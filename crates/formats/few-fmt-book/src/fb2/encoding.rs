//! The encoding an FB2's bytes are in: its byte order mark, else its XML
//! declaration's `encoding`, else UTF-8 when the bytes are valid UTF-8, else
//! windows-1251 (FB2's own fallback: most books naming no encoding are
//! Russian).

use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1251};

/// How far into a book its XML declaration may end.
const DECLARATION_WITHIN: usize = 1024;

/// The encoding of `bytes`, and how many bytes its byte order mark takes (0
/// for none).
pub(crate) fn decide(bytes: &[u8]) -> (&'static Encoding, usize) {
    if let Some((encoding, bom)) = Encoding::for_bom(bytes) {
        return (encoding, bom);
    }
    // UTF-16 without a mark: its first characters ASCII, every other byte
    // zero.
    match bytes {
        [b'<', 0, c, 0, ..] if *c != 0 => return (UTF_16LE, 0),
        [0, b'<', 0, c, ..] if *c != 0 => return (UTF_16BE, 0),
        _ => {}
    }
    if let Some(label) = declared(bytes)
        && let Some(encoding) = Encoding::for_label(label)
    {
        // A declaration read as ASCII names UTF-16 wrongly: the bytes are
        // ASCII's kin.
        return (encoding.output_encoding(), 0);
    }
    if std::str::from_utf8(bytes).is_ok() {
        (UTF_8, 0)
    } else {
        (WINDOWS_1251, 0)
    }
}

/// The `encoding` its XML declaration names, when it opens with one.
fn declared(bytes: &[u8]) -> Option<&[u8]> {
    let rest = bytes.strip_prefix(b"<?xml")?;
    if !rest.first().is_some_and(u8::is_ascii_whitespace) {
        return None;
    }
    let within = &rest[..rest.len().min(DECLARATION_WITHIN)];
    let end = memchr::memmem::find(within, b"?>")?;
    let declaration = &within[..end];
    let at = memchr::memmem::find(declaration, b"encoding")?;
    let value = declaration[at + b"encoding".len()..].trim_ascii_start();
    let value = value.strip_prefix(b"=")?.trim_ascii_start();
    let quote = *value.first().filter(|&&q| q == b'"' || q == b'\'')?;
    let value = &value[1..];
    let len = memchr::memchr(quote, value)?;
    Some(value[..len].trim_ascii())
}

/// `bytes` in `encoding` as text, no byte order mark looked for: a piece of a
/// book, cut between its tags.
pub(crate) fn decoded<'a>(
    encoding: &'static Encoding,
    bytes: &'a [u8],
) -> Cow<'a, str> {
    encoding.decode_without_bom_handling(bytes).0
}
