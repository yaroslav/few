//! Links found in a line's display text: web addresses, `file:` URLs and
//! references to local files with the line and column after them.
//!
//! [`find_links`] reads the text once, left to right. Web addresses come
//! first; references to files are looked for in the text between them. A
//! candidate is a run of the characters it may hold, ended by the first
//! other one, and each run is read once, so the pass is linear in the text.

use std::ops::Range;

use unicode_segmentation::GraphemeCursor;

/// The most links one block holds; the scan stops there.
pub const MAX_LINKS_PER_BLOCK: usize = 256;

/// The most bytes one link takes; a longer one is no link.
pub const MAX_LINK_LEN: usize = 4096;

/// A link found in a line's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundLink {
    /// The bytes drawn as the link.
    pub at: Range<u32>,
    /// What it points at.
    pub target: FoundTarget,
}

/// What a found link points at; every range is bytes of the line's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoundTarget {
    /// An address as written (http, https, ftp, mailto); `www`: a host
    /// without a scheme, reached at `http://` + the text.
    Web {
        /// Whether the address is a `www.` host without a scheme.
        www: bool,
    },
    /// A `file:` URL: its host (empty for none) and its path, as written.
    FileUrl {
        /// The host, between `//` and the path.
        host: Range<u32>,
        /// The path, from its first `/` on.
        path: Range<u32>,
    },
    /// A reference to a local file: the path as written, then the line and
    /// column after it.
    File {
        /// The path as written.
        path: Range<u32>,
        /// The line after it, if any.
        line: Option<u64>,
        /// The column after the line, if any.
        column: Option<u32>,
    },
}

/// Finds the links in `text` into `out`, which it clears first: sorted,
/// disjoint, at most [`MAX_LINKS_PER_BLOCK`] (the first ones), none longer
/// than [`MAX_LINK_LEN`] bytes, each starting and ending between graphemes.
///
/// A run takes whole graphemes: a character that doesn't start one (a
/// combining mark, a virama) goes on any run the character before it is in.
///
/// - A web address starts at `http://`, `https://`, `ftp://`, `file://` or
///   `mailto:` (in any case) where no letter or digit comes before it, or at
///   `www.` and a letter or digit where none of those nor `. _ - @ /` comes
///   before it. It runs over ASCII letters, digits and
///   `- . _ ~ : / ? # [ ] @ ! $ & ' ( ) * + , ; = %` and other letters and
///   digits. At its end, `. , ; : ! ? ' " *`, a `)` or `]` that nothing in
///   it opened, and a `_` or `~` when that character comes right before the
///   address (emphasis around it) are left out, again and again. Then
///   `http`, `https` and `ftp` need a host starting with a letter, a digit
///   or `[` and holding a letter or digit before any `/ ? #`; `mailto:` a
///   letter or digit on each side of an `@`; `file://` a `/` after its host.
///   No address starts inside the run of another, taken or not.
/// - In the text no address covers, a reference to a file is a run of ASCII
///   letters and digits, `. _ - + ~ / @` and other letters and digits, less
///   its last dots, holding a letter or digit and a `/`, or else ending in
///   an extension of 1 to 10 letters or digits with an ASCII letter among
///   them. None is found from a refused address start up to the next space,
///   control character, quote, angle bracket or backtick (a broken or
///   templated address), in a run starting `//` (the rest of an address not
///   taken, or a comment), in a name without `/` whose first part is
///   three or more `w`s (a host), or in a tag's name: a run right after `<`
///   that starts or ends with `/` (`</svg>`, `<br/>`).
///   `:LINE` and then `:COLUMN` after it join it (each 1 to 9 digits, no
///   letter after), as does `(LINE)` or `(LINE,COLUMN)` before a `:`, a
///   space or the end; other text in brackets right after it makes it a
///   call, no reference. Python's `File "PATH", line N` where a run starts
///   is read whole: PATH, linked to line N.
pub fn find_links(text: &str, out: &mut Vec<FoundLink>) {
    out.clear();
    let mut addresses = Addresses { text, at: 0 };
    let mut from = 0;
    while out.len() < MAX_LINKS_PER_BLOCK {
        let address = addresses.next();
        let until = address
            .as_ref()
            .map_or(text.len(), |link| link.at.start as usize);
        references(text, from, until, out);
        match address {
            Some(link) if out.len() < MAX_LINKS_PER_BLOCK => {
                from = link.at.end as usize;
                out.push(link);
            }
            _ => break,
        }
    }
}

/// Whether `link`, found in `text`, may go on past the text's end: only
/// what a link's end leaves out lies after it. For an address that is the
/// rest of its run (the punctuation trimmed off its end); for a file, its
/// last dots, or a `:` that a line or column may follow.
pub(crate) fn may_go_on_past_the_end(text: &str, link: &FoundLink) -> bool {
    let after = &text.as_bytes()[link.at.end as usize..];
    match link.target {
        FoundTarget::Web { .. } | FoundTarget::FileUrl { .. } => after
            .iter()
            .all(|&b| b.is_ascii() && ASCII[usize::from(b)] & ADDRESS != 0),
        FoundTarget::File { .. } => {
            after.iter().all(|&b| matches!(b, b'.' | b':'))
        }
    }
}

/// An ASCII character an address may hold.
const ADDRESS: u8 = 1;
/// An ASCII character a file's name may hold.
const NAME: u8 = 2;

/// What each ASCII character may be part of.
const ASCII: [u8; 128] = {
    let mut table = [0; 128];
    let mut c = 0;
    while c < 128 {
        if (c as u8).is_ascii_alphanumeric() {
            table[c] = ADDRESS | NAME;
        }
        c += 1;
    }
    let address = b"-._~:/?#[]@!$&'()*+,;=%";
    let mut i = 0;
    while i < address.len() {
        table[address[i] as usize] |= ADDRESS;
        i += 1;
    }
    let name = b"._-+~/@";
    let mut i = 0;
    while i < name.len() {
        table[name[i] as usize] |= NAME;
        i += 1;
    }
    table
};

/// Whether the character at byte `at` of `text` may start a run of `kind`
/// ([`ADDRESS`] or [`NAME`]), and its length in bytes. Any letter or digit
/// beyond ASCII may.
fn starts_run(text: &str, at: usize, kind: u8) -> (bool, usize) {
    let b = text.as_bytes()[at];
    if b.is_ascii() {
        (ASCII[usize::from(b)] & kind != 0, 1)
    } else {
        let c = text[at..].chars().next().unwrap_or_default();
        (c.is_alphanumeric(), c.len_utf8())
    }
}

/// Whether the character at byte `at` of `text` goes on a run of `kind`
/// that the character before it is in, and its length in bytes: one that
/// may start such a run, or one that starts no grapheme (a mark on the
/// character before it).
fn goes_on_run(text: &str, at: usize, kind: u8) -> (bool, usize) {
    let b = text.as_bytes()[at];
    if b.is_ascii() {
        (ASCII[usize::from(b)] & kind != 0, 1)
    } else {
        goes_on_beyond_ascii(text, at)
    }
}

/// [`goes_on_run`] for a character beyond ASCII. Kept out of line: inlined,
/// its grapheme check slows the ASCII path of the run loops by about a
/// sixth (`layout/screen_120x50_links`).
#[inline(never)]
fn goes_on_beyond_ascii(text: &str, at: usize) -> (bool, usize) {
    let c = text[at..].chars().next().unwrap_or_default();
    let goes_on = c.is_alphanumeric() || !between_graphemes(text, at);
    (goes_on, c.len_utf8())
}

/// The end of the run of `kind` going on from byte `from`, at `until` at
/// most.
fn run_end(text: &str, kind: u8, from: usize, until: usize) -> usize {
    let mut at = from;
    while at < until {
        let (goes_on, len) = goes_on_run(text, at, kind);
        if !goes_on {
            break;
        }
        at += len;
    }
    at
}

/// Whether byte `at` of `text` lies between two graphemes.
fn between_graphemes(text: &str, at: usize) -> bool {
    GraphemeCursor::new(at, text.len(), true)
        .is_boundary(text, 0)
        .unwrap_or(false)
}

/// Whether bytes `start..end` of `text` may be a link: short enough, and
/// starting and ending between graphemes (a link is never stretched to a
/// whole grapheme).
fn fits(text: &str, start: usize, end: usize) -> bool {
    end - start <= MAX_LINK_LEN
        && between_graphemes(text, start)
        && between_graphemes(text, end)
}

/// Keeps `link` if it [`fits`].
fn keep(text: &str, link: FoundLink, out: &mut Vec<FoundLink>) {
    if fits(text, link.at.start as usize, link.at.end as usize) {
        out.push(link);
    }
}

/// Bytes `start..end` as a link's range.
fn span(start: usize, end: usize) -> Range<u32> {
    start as u32..end as u32
}

/// How an address starts.
#[derive(Clone, Copy)]
enum Start {
    /// `http://`, `https://` or `ftp://`, this many bytes long.
    Web(usize),
    /// `file://`.
    File,
    /// `mailto:`.
    Mail,
    /// `www.`, a host without a scheme.
    Www,
}

impl Start {
    /// The bytes of the start itself.
    fn len(self) -> usize {
        match self {
            Start::Web(len) => len,
            Start::File | Start::Mail => 7,
            Start::Www => 4,
        }
    }
}

/// The address start at byte `at`, in any case, whatever comes before it:
/// `http://`, `https://`, `ftp://`, `file://`, `mailto:` or `www.`.
fn start_at(bytes: &[u8], at: usize) -> Option<Start> {
    let rest = &bytes[at..];
    let starts = |prefix: &[u8]| {
        rest.get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
    };
    let web =
        |scheme: &[u8]| starts(scheme).then_some(Start::Web(scheme.len()));
    match rest.first()?.to_ascii_lowercase() {
        b'h' => web(b"http://").or_else(|| web(b"https://")),
        b'f' => web(b"ftp://")
            .or_else(|| starts(b"file://").then_some(Start::File)),
        b'm' => starts(b"mailto:").then_some(Start::Mail),
        b'w' => starts(b"www.").then_some(Start::Www),
        _ => None,
    }
}

/// Whether an address starting at byte `at` may start there: a scheme
/// never right after a letter or digit, `www.` neither after one of
/// `. _ - @ /` (part of a longer host, an address or a path), and `www.`
/// only before a letter or digit.
fn may_start(text: &str, at: usize, start: Start) -> bool {
    let www = matches!(start, Start::Www);
    let after = |c: char| {
        !c.is_alphanumeric()
            && !(www && matches!(c, '.' | '_' | '-' | '@' | '/'))
    };
    let www_before_name = || {
        text[at + 4..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric)
    };
    text[..at].chars().next_back().is_none_or(after)
        && (!www || www_before_name())
}

/// The end of an address starting at byte `start`, whose start ends at
/// `head` and whose run ends at `end`, once trimmed. Left out at its end,
/// again and again: `. , ; : ! ? ' " *`, a `)` or `]` while it closes more
/// than it opens, and a `_` or `~` when that character comes right before
/// the address, as emphasis around it does. The start itself is never
/// trimmed.
fn trimmed(text: &str, start: usize, head: usize, end: usize) -> usize {
    let opener = text[..start].chars().next_back();
    let (mut parens, mut brackets) = (0isize, 0isize);
    for b in &text.as_bytes()[head..end] {
        match b {
            b'(' => parens -= 1,
            b')' => parens += 1,
            b'[' => brackets -= 1,
            b']' => brackets += 1,
            _ => {}
        }
    }
    let mut end = end;
    while end > head {
        match char::from(text.as_bytes()[end - 1]) {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '*' => {}
            ')' if parens > 0 => parens -= 1,
            ']' if brackets > 0 => brackets -= 1,
            c @ ('_' | '~') if opener == Some(c) => {}
            _ => break,
        }
        end -= 1;
    }
    end
}

/// Whether `s` holds a letter or digit.
fn has_alphanumeric(s: &str) -> bool {
    s.chars().any(char::is_alphanumeric)
}

/// What the address `start..end` (trimmed) points at, if it is one: a
/// web address needs a host and a mail address both its sides.
fn target(
    text: &str,
    start: usize,
    kind: Start,
    end: usize,
) -> Option<FoundTarget> {
    let head = start + kind.len();
    let rest = &text[head..end];
    match kind {
        Start::Www => Some(FoundTarget::Web { www: true }),
        Start::Web(_) => {
            let host =
                &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
            let first = host.chars().next();
            let opens =
                first.is_some_and(|c| c.is_alphanumeric() || c == '[');
            (opens && has_alphanumeric(host))
                .then_some(FoundTarget::Web { www: false })
        }
        Start::Mail => {
            let (local, domain) = rest.split_once('@')?;
            let domain =
                &domain[..domain.find(['?', '#']).unwrap_or(domain.len())];
            (has_alphanumeric(local) && has_alphanumeric(domain))
                .then_some(FoundTarget::Web { www: false })
        }
        Start::File => {
            let slash = head + rest.find('/')?;
            Some(FoundTarget::FileUrl {
                host: span(head, slash),
                path: span(slash, end),
            })
        }
    }
}

/// The web addresses of a text in order, each candidate's run passed
/// whether it is taken or not, so no address starts inside another.
struct Addresses<'t> {
    text: &'t str,
    /// Where the next address may start.
    at: usize,
}

impl Addresses<'_> {
    fn next(&mut self) -> Option<FoundLink> {
        let text = self.text;
        let bytes = text.as_bytes();
        while self.at < bytes.len() {
            // Every start begins with two of these letters, in either case
            // (`| 0x20` lowers an ASCII letter and makes no other byte one).
            let Some(skip) = bytes[self.at..].windows(2).position(|two| {
                matches!(
                    (two[0] | 0x20, two[1] | 0x20),
                    (b'h', b't')
                        | (b'f', b't' | b'i')
                        | (b'm', b'a')
                        | (b'w', b'w')
                )
            }) else {
                self.at = bytes.len();
                break;
            };
            let start = self.at + skip;
            let Some(kind) = start_at(bytes, start) else {
                self.at = start + 1;
                continue;
            };
            let head = start + kind.len();
            if !may_start(text, start, kind) {
                // No other start begins inside this one.
                self.at = head;
                continue;
            }
            let run = run_end(text, ADDRESS, head, text.len());
            self.at = run;
            let end = trimmed(text, start, head, run);
            if end - start > MAX_LINK_LEN {
                continue;
            }
            if let Some(target) = target(text, start, kind, end)
                && fits(text, start, end)
            {
                return Some(FoundLink {
                    at: span(start, end),
                    target,
                });
            }
        }
        None
    }
}

/// Finds references to files in `text[from..until]`, which no address
/// covers, until `out` is full.
fn references(
    text: &str,
    from: usize,
    until: usize,
    out: &mut Vec<FoundLink>,
) {
    let bytes = text.as_bytes();
    let mut at = from;
    while at < until && out.len() < MAX_LINKS_PER_BLOCK {
        let (starts, len) = starts_run(text, at, NAME);
        if !starts {
            at += len;
            continue;
        }
        if bytes[at] == b'F'
            && let Some((link, end)) = python_frame(text, at, until)
        {
            keep(text, link, out);
            at = end;
            continue;
        }
        if matches!(bytes[at] | 0x20, b'h' | b'f' | b'm' | b'w')
            && let Some(start) = start_at(bytes, at)
            && may_start(text, at, start)
        {
            // An address starts here, refused: the rest of the word is a
            // broken or templated address (`https://%s/x`,
            // `http://{host}/x`), no file.
            at = word_end(text, at, until);
            continue;
        }
        let (run, marked) = name_run(text, at, until);
        at = if marked && !is_tag(bytes, at, run) {
            reference(text, at, run, until, out)
        } else {
            // Without a `/` or a `.` a run is a plain word.
            run
        };
    }
}

/// Whether the run `start..run` of `bytes` is a tag's name in HTML or XML:
/// right after `<`, starting with `/` (`</svg>`, `</w:p>`) or ending with
/// it (`<br/>`). A closing tag may go on with a namespace or a space, or
/// past the line's end, so what follows the run doesn't count.
fn is_tag(bytes: &[u8], start: usize, run: usize) -> bool {
    start > 0
        && bytes[start - 1] == b'<'
        && (bytes[start] == b'/' || bytes[run - 1] == b'/')
}

/// The end of the word from byte `from`, at `until` at most: the first
/// space, control character, quote, angle bracket or backtick.
fn word_end(text: &str, from: usize, until: usize) -> usize {
    text[from..until]
        .char_indices()
        .find(|&(_, c)| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '"' | '<' | '>' | '`')
        })
        .map_or(until, |(at, _)| from + at)
}

/// The end of the run of a name's characters from byte `from`, at `until`
/// at most, and whether it holds a `/` or a `.`.
fn name_run(text: &str, from: usize, until: usize) -> (usize, bool) {
    let (mut at, mut marked) = (from, false);
    while at < until {
        let (goes_on, len) = goes_on_run(text, at, NAME);
        if !goes_on {
            break;
        }
        marked |= matches!(text.as_bytes()[at], b'/' | b'.');
        at += len;
    }
    (at, marked)
}

/// The reference of the run `start..run` with the line and column after it,
/// if it is one, kept in `out`; gives where the scan goes on.
fn reference(
    text: &str,
    start: usize,
    run: usize,
    until: usize,
    out: &mut Vec<FoundLink>,
) -> usize {
    let name_end = start + text[start..run].trim_end_matches('.').len();
    let name = &text[start..name_end];
    if name.len() > MAX_LINK_LEN || !names_a_file(name) {
        return run;
    }
    let after = &text[name_end..until];
    let (len, line, column) = if after.starts_with('(') {
        let place = in_brackets(after).filter(|&(len, ..)| {
            // As compilers write it: `x.c(12): error`, `x.pas(12,5) Error`.
            text[name_end + len..]
                .chars()
                .next()
                .is_none_or(|c| c == ':' || c.is_whitespace())
        });
        match place {
            Some(place) => place,
            // A call such as `foo.bar(x)` or `sys.exit(1);`.
            None => return run,
        }
    } else {
        after_colons(after)
    };
    let end = name_end + len;
    let link = FoundLink {
        at: span(start, end),
        target: FoundTarget::File {
            path: span(start, name_end),
            line,
            column,
        },
    };
    keep(text, link, out);
    end.max(run)
}

/// Whether a run, less its last dots, names a file: it holds a letter or
/// digit, and a `/` or else an extension. A run starting `//` follows a
/// scheme (`xhttps://…`) or starts a comment; a name with no `/` whose
/// first part is three or more `w`s (`wwww.example.com`) names a host.
fn names_a_file(name: &str) -> bool {
    if name.starts_with("//") || !has_alphanumeric(name) {
        return false;
    }
    if name.contains('/') {
        return true;
    }
    let host = name.split_once('.').is_some_and(|(first, _)| {
        first.len() >= 3
            && first.bytes().all(|b| b.eq_ignore_ascii_case(&b'w'))
    });
    !host && has_extension(name)
}

/// Whether `name` ends in `.EXT`, EXT 1 to 10 letters or digits with an
/// ASCII letter among them.
fn has_extension(name: &str) -> bool {
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    let ext = &name[dot + 1..];
    (1..=10).contains(&ext.chars().count())
        && ext.chars().all(char::is_alphanumeric)
        && ext.bytes().any(|b| b.is_ascii_alphabetic())
}

/// The number of 1 to 9 ASCII digits at byte `from` of `s`, and the byte
/// after them.
fn number(s: &str, from: usize) -> Option<(u64, usize)> {
    let digits = s.as_bytes()[from..]
        .iter()
        .take(10)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let end = from + digits;
    s[from..end].parse().ok().map(|n| (n, end))
}

/// A number at byte `from` of `s` that no letter or digit goes on from.
fn whole_number(s: &str, from: usize) -> Option<(u64, usize)> {
    let (n, end) = number(s, from)?;
    let ends = s[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
    ends.then_some((n, end))
}

/// `:LINE` and then `:COLUMN` at the start of `after`: the bytes they take,
/// the line and the column.
fn after_colons(after: &str) -> (usize, Option<u64>, Option<u32>) {
    let field = |from: usize| {
        after[from..]
            .starts_with(':')
            .then(|| whole_number(after, from + 1))
            .flatten()
    };
    let Some((line, line_end)) = field(0) else {
        return (0, None, None);
    };
    match field(line_end) {
        Some((column, end)) => (end, Some(line), Some(column as u32)),
        None => (line_end, Some(line), None),
    }
}

/// `(LINE)` or `(LINE,COLUMN)` at the start of `after`, as MSVC writes a
/// place: the bytes it takes, the line and the column.
fn in_brackets(after: &str) -> Option<(usize, Option<u64>, Option<u32>)> {
    let (line, line_end) = number(after, 1)?;
    match after.as_bytes().get(line_end) {
        Some(b')') => Some((line_end + 1, Some(line), None)),
        Some(b',') => {
            let (column, end) = number(after, line_end + 1)?;
            (after.as_bytes().get(end) == Some(&b')')).then_some((
                end + 1,
                Some(line),
                Some(column as u32),
            ))
        }
        _ => None,
    }
}

/// Python's `File "PATH", line N` at byte `at`, ending before `until`: PATH
/// is any characters but `"` and control characters, 1 to
/// [`MAX_LINK_LEN`] bytes. Gives the link (PATH at line N) and the byte
/// after N.
fn python_frame(
    text: &str,
    at: usize,
    until: usize,
) -> Option<(FoundLink, usize)> {
    const OPEN: &str = "File \"";
    const LINE: &str = "\", line ";
    let rest = text[at..until].strip_prefix(OPEN)?;
    let mut len = None;
    for (i, c) in rest.char_indices() {
        if i > MAX_LINK_LEN || c.is_control() {
            return None;
        }
        if c == '"' {
            len = Some(i);
            break;
        }
    }
    let len = len.filter(|&len| len > 0)?;
    if !rest[len..].starts_with(LINE) {
        return None;
    }
    let (line, end) = whole_number(rest, len + LINE.len())?;
    let path = span(at + OPEN.len(), at + OPEN.len() + len);
    let link = FoundLink {
        at: path.clone(),
        target: FoundTarget::File {
            path,
            line: Some(line),
            column: None,
        },
    };
    Some((link, at + OPEN.len() + end))
}
