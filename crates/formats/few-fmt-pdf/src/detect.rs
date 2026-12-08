//! Telling a PDF by its first bytes.

/// How far into a file a PDF's header may start: viewers accept one anywhere
/// in the first kibibyte, after whatever came before it (a mail's or a
/// download's leftovers).
const HEADER_WITHIN: usize = 1024;

/// Whether `head`, a file's first bytes, holds a PDF's header with its
/// version (`%PDF-1.7`) wholly within its first 1 KiB, and the start of an
/// object (`1 0 obj`) anywhere in it: text that merely mentions a header
/// stays text. The file's name has no say.
#[must_use]
pub fn is_pdf(head: &[u8]) -> bool {
    has_header(head)
        && head
            .windows(3)
            .enumerate()
            .any(|(at, word)| word == b"obj" && starts_an_object(head, at))
}

/// Whether `head`, a file's first bytes, holds a PDF's header with its
/// version (`%PDF-1.7`) wholly within its first 1 KiB: what every PDF starts
/// with, whether few reads the rest or not.
#[must_use]
pub fn has_header(head: &[u8]) -> bool {
    head[..head.len().min(HEADER_WITHIN)]
        .windows(8)
        .any(|start| {
            start.starts_with(b"%PDF-")
                && start[5].is_ascii_digit()
                && start[6] == b'.'
                && start[7].is_ascii_digit()
        })
}

/// Whether `head`, the first bytes of a stream still arriving, may turn out a
/// PDF: a header starts within its first 1 KiB (its version, or its first
/// object, may still be on the way), or all of it is the start of one
/// (`%PDF`).
#[must_use]
pub fn may_be_a_pdf(head: &[u8]) -> bool {
    const START: &[u8] = b"%PDF-";
    let within = &head[..head.len().min(HEADER_WITHIN)];
    within.windows(START.len()).any(|start| start == START)
        || (!head.is_empty()
            && head.len() < START.len()
            && START.starts_with(head))
}

/// Whether the `obj` at `at` in `head` starts an object: an object number and
/// a generation number before it, each after white space, and no letter or
/// digit right after it.
fn starts_an_object(head: &[u8], at: usize) -> bool {
    if head.get(at + 3).is_some_and(u8::is_ascii_alphanumeric) {
        return false;
    }
    let before = &head[..at];
    let Some(before) = after_some(before, is_white_space) else {
        return false;
    };
    let Some(before) = after_some(before, u8::is_ascii_digit) else {
        return false;
    };
    let Some(before) = after_some(before, is_white_space) else {
        return false;
    };
    after_some(before, u8::is_ascii_digit).is_some()
}

/// `bytes` less the bytes at its end that `kind` takes, when there is at
/// least one.
fn after_some(bytes: &[u8], kind: impl Fn(&u8) -> bool) -> Option<&[u8]> {
    let kept = bytes
        .iter()
        .rposition(|byte| !kind(byte))
        .map_or(0, |last| last + 1);
    (kept < bytes.len()).then(|| &bytes[..kept])
}

/// Whether `byte` is white space to a PDF.
fn is_white_space(byte: &u8) -> bool {
    matches!(byte, b'\0' | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}
