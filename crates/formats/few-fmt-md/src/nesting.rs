//! Nesting kept within [`MAX_NESTING`] before the parser reads it: the parser
//! looks again at every container open on each line it reads, so a line
//! opening thousands of lists or quotes (`1. 1. 1. …`, `> > > …`), followed
//! by many lines, costs it their product. Past the cap the markers on a line
//! are written as text, so what they would open is never opened: the page
//! leaves those containers out anyway (it flattens past the cap), and now
//! shows their markers among the text.
//!
//! Nesting reaches as deep only through the markers at a line's start and its
//! indentation: each level of a list indents its items' lines at least two
//! columns, so a line in lists built by indentation alone lies within two
//! columns a level of its depth. Both are counted, each four columns of
//! indentation a level, so nesting stays within twice the cap (lists indented
//! four columns a level, a common style, reach the cap at its own depth, past
//! what the page shows nested anyway) and a line costs the parser no more
//! than that many containers. Inside a fenced code block nothing is changed.

use std::borrow::Cow;

use crate::write::MAX_NESTING;

/// `body`, markdown, with every container marker at a line's start past
/// [`MAX_NESTING`] levels written as text (a backslash before its
/// punctuation), each level a marker or four columns of indentation: lent as
/// it is when no line nests that deep. Line ends are never added or taken
/// away, so its lines are `body`'s, one for one.
pub(crate) fn capped(body: &str) -> Cow<'_, str> {
    let mut out: Option<String> = None;
    // Where `body` is copied up to into `out`.
    let mut copied = 0;
    let mut fence: Option<(u8, usize)> = None;
    let mut at = 0;
    let bytes = body.as_bytes();
    while at < bytes.len() {
        let end = memchr::memchr(b'\n', &bytes[at..])
            .map_or(bytes.len(), |n| at + n + 1);
        let line = &bytes[at..end];
        let lead = lead_of(line);
        let rest = &line[lead.len..];
        // A fence opens or closes after the containers its line is in.
        if let Some((ch, len)) = fence {
            if run_of(rest, ch) >= len {
                fence = None;
            }
        } else if let Some(opened) = fence_opening(rest) {
            fence = Some(opened);
        } else if !lead.past.is_empty() && !is_rule(line) {
            let out = out.get_or_insert_with(|| {
                String::with_capacity(body.len() + 64)
            });
            for &mark in &lead.past {
                out.push_str(&body[copied..at + mark]);
                out.push('\\');
                copied = at + mark;
            }
        }
        at = end;
    }
    match out {
        Some(mut out) => {
            out.push_str(&body[copied..]);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(body),
    }
}

/// A line's run of indentation and container markers.
struct Lead {
    /// Its length in bytes.
    len: usize,
    /// Where, from the line's start, each marker past the cap has the
    /// punctuation a backslash makes text of.
    past: Vec<usize>,
}

/// The run of white space and container markers `line` starts with: quote
/// markers (`>`), bullets (`-`, `*`, `+`) and ordered markers (1 to 9 digits,
/// then `.` or `)`), each followed by white space or the line's end; with the
/// markers that start past [`MAX_NESTING`] levels, counting each marker and
/// each four columns of indentation (the space that ends a marker aside:
/// `1. 1. 1.` is three levels).
fn lead_of(line: &[u8]) -> Lead {
    // Where the line has got to, in bytes and in columns; the columns of
    // indentation; the markers; and whether the next column of white space is
    // a marker's own.
    let (mut i, mut column, mut indent, mut markers) =
        (0, 0usize, 0usize, 0usize);
    let mut ending_marker = false;
    let mut past = Vec::new();
    let mut marker = |at: usize, indent: usize, markers: &mut usize| {
        if *markers + indent / 4 >= MAX_NESTING {
            past.push(at);
        }
        *markers += 1;
    };
    loop {
        match line.get(i) {
            Some(&b @ (b' ' | b'\t')) => {
                let width = if b == b'\t' { 4 - column % 4 } else { 1 };
                column += width;
                indent += width - usize::from(ending_marker);
                ending_marker = false;
                i += 1;
            }
            Some(b'>') => {
                marker(i, indent, &mut markers);
                (column, ending_marker, i) = (column + 1, true, i + 1);
            }
            Some(b'-' | b'*' | b'+') if ends_marker(line.get(i + 1)) => {
                marker(i, indent, &mut markers);
                (column, ending_marker, i) = (column + 1, true, i + 1);
            }
            Some(b'0'..=b'9') => {
                let digits = line[i..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                let delimiter = i + digits;
                let ordered = digits <= 9
                    && matches!(line.get(delimiter), Some(b'.' | b')'))
                    && ends_marker(line.get(delimiter + 1));
                if !ordered {
                    break;
                }
                marker(delimiter, indent, &mut markers);
                (column, ending_marker, i) =
                    (column + digits + 1, true, delimiter + 1);
            }
            _ => break,
        }
    }
    Lead { len: i, past }
}

/// Whether what follows a marker lets it be one: white space, or the line's
/// end.
fn ends_marker(next: Option<&u8>) -> bool {
    matches!(next, None | Some(b' ' | b'\t' | b'\n' | b'\r'))
}

/// Whether `line` is a thematic break (`- - - -`, `* * *`): three or more of
/// one of `-`, `*`, `_` and nothing but white space, a rule however many
/// there are.
fn is_rule(line: &[u8]) -> bool {
    let shown: Vec<u8> = (line.iter())
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    shown.len() >= 3
        && matches!(shown[0], b'-' | b'*' | b'_')
        && shown.iter().all(|&b| b == shown[0])
}

/// The fence `rest` (a line past its containers) opens, its character and
/// length: three or more backticks or tildes, indented at most three spaces.
fn fence_opening(rest: &[u8]) -> Option<(u8, usize)> {
    let indent = rest.iter().take_while(|&&b| b == b' ').count();
    if indent > 3 {
        return None;
    }
    let ch = *rest.get(indent)?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = run_of(rest, ch);
    (len >= 3).then_some((ch, len))
}

/// How many of `ch` `rest` starts with, after at most three spaces.
fn run_of(rest: &[u8], ch: u8) -> usize {
    let indent = rest.iter().take_while(|&&b| b == b' ').count();
    if indent > 3 {
        return 0;
    }
    rest[indent..].iter().take_while(|&&b| b == ch).count()
}
