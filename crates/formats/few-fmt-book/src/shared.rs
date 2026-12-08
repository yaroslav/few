//! What every book few reads shares, whatever its format: the threads
//! reading its parts, the front's share of it and the page few writes for
//! it, how a part's rule and its authors read, where a part's text starts and
//! its lines are, the facts it tells, and reading the trees of what it says
//! of itself.

use few_fmt_html::{NodeId, NodeKind, Tree};

/// The name and the stack of the threads reading a book's parts.
pub(crate) const TEXT_THREAD: &str = "few-book-text";
pub(crate) const TEXT_STACK: usize = 4 << 20;

/// The front's share of a book, beside its parts' source sizes.
pub(crate) const FRONT_WEIGHT: u64 = 1024;

/// The most a part's lowering may hold beside its source and its tree.
pub(crate) const CHAPTER_MEMORY: u64 = 128 << 20;

/// The most bytes of a picture the book holds read.
pub(crate) const MAX_PICTURE_BYTES: u64 = 256 << 20;

/// How large a page with nothing but a picture may be and still count as a
/// cover's page.
pub(crate) const COVER_PAGE_BYTES: u64 = 16 << 10;

/// The most entries a book's contents keep: those past it are dropped.
pub(crate) const MAX_CONTENTS: usize = 1 << 16;

/// The front's page: the cover (at `cover`, its path in the archive) as a
/// picture of its own, the title as the page's heading (the file's name for a
/// book with none), and the authors joined as `A, B and C`.
pub(crate) fn front_page(
    cover: Option<&str>,
    title: &str,
    authors: &[Box<str>],
) -> String {
    let mut page = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <html \
         xmlns=\"http://www.w3.org/1999/xhtml\"><head><title></title></head>\
         <body>\n",
    );
    if let Some(cover) = cover {
        page.push_str(&format!(
            "<div><img src=\"{}\" alt=\"Cover\"/></div>\n",
            escaped(&encoded(cover))
        ));
    }
    page.push_str(&format!("<h1>{}</h1>\n", escaped(title)));
    if !authors.is_empty() {
        page.push_str(&format!("<p>{}</p>\n", escaped(&joined(authors))));
    }
    page.push_str("</body></html>\n");
    page
}

/// The href the front's page names its cover by: what [`front_page`] writes.
pub(crate) fn cover_href(cover: &str) -> String {
    encoded(cover)
}

/// `path` as an href: each byte outside letters, digits, `-._~/`
/// percent-escaped.
pub(crate) fn encoded(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `text` safe in XML's text and attribute values.
pub(crate) fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// Where the first text of a part's body is in `source`: the first letter or
/// digit from its `<body` on that no tag, comment, script, style or character
/// reference holds (the source's length when it has none).
pub(crate) fn first_text(source: &[u8]) -> usize {
    let mut at = memchr::memmem::find(source, b"<body").unwrap_or(0);
    let past = |at: usize, end: &[u8]| {
        memchr::memmem::find(&source[at..], end)
            .map_or(source.len(), |i| at + i + end.len())
    };
    while at < source.len() {
        let rest = &source[at..];
        match rest[0] {
            b'<' if rest.starts_with(b"<!--") => at = past(at, b"-->"),
            b'<' if rest.starts_with(b"<script") => {
                at = past(at, b"</script")
            }
            b'<' if rest.starts_with(b"<style") => at = past(at, b"</style"),
            b'<' => at = past(at, b">"),
            b'&' => {
                // A character reference shows a character, not a word.
                let end = rest.iter().take(32).position(|&b| b == b';');
                at += end.map_or(1, |end| end + 1);
            }
            byte if byte.is_ascii_alphanumeric() => return at,
            byte if byte >= 0x80 => {
                let len = rest
                    .iter()
                    .skip(1)
                    .take_while(|&&b| b & 0xC0 == 0x80)
                    .count()
                    + 1;
                let shown = std::str::from_utf8(&rest[..len])
                    .ok()
                    .and_then(|s| s.chars().next());
                if shown.is_some_and(char::is_alphanumeric) {
                    return at;
                }
                at += len;
            }
            _ => at += 1,
        }
    }
    source.len()
}

/// The line [`line_share`] found last in a part's source: where it starts,
/// and how far the source was looked through for it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct LineStart {
    line: usize,
    looked: usize,
}

/// The share of `source`, a part's bytes, before the start of the line
/// holding byte `at`, as a part's blocks are placed. Asked for bytes in
/// ascending order with the same `last`, the source is read once however many
/// are asked.
pub(crate) fn line_share(
    source: &[u8],
    at: usize,
    last: &mut LineStart,
) -> f32 {
    if at < last.looked {
        *last = LineStart::default();
    }
    if let Some(end) = memchr::memrchr(b'\n', &source[last.looked..at]) {
        last.line = last.looked + end + 1;
    }
    last.looked = at;
    (last.line as f64 / source.len() as f64).min(1.0) as f32
}

/// The rule opening a part: `── TITLE ──`, or a plain `────` for a part
/// nothing names.
pub(crate) fn rule(title: Option<&str>) -> String {
    match title {
        Some(title) => format!("── {title} ──"),
        None => "────".to_owned(),
    }
}

/// `names` joined as people write them: `A`, `A and B`, `A, B and C`.
pub(crate) fn joined(names: &[Box<str>]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// What a book says of itself, for the rows of its facts.
pub(crate) struct Said<'a> {
    /// Its format, with its version where it has one (`EPUB 3.0`, `FB2`).
    pub format: String,
    pub title: Option<&'a str>,
    pub authors: &'a [Box<str>],
    pub language: Option<&'a str>,
    pub publisher: Option<&'a str>,
    /// Its series, and its place in it.
    pub series: Option<(&'a str, Option<&'a str>)>,
    /// How many parts it has, its front aside.
    pub parts: usize,
    /// Whether its bytes are the file itself, mapped.
    pub in_place: bool,
}

impl Said<'_> {
    /// Its format, title, authors, language, publisher and series where it
    /// says them, its parts, and a note when it is read from the file itself.
    pub(crate) fn facts(&self) -> Vec<(&'static str, String)> {
        let mut rows = vec![("Format", self.format.clone())];
        if let Some(title) = self.title {
            rows.push(("Title", title.to_owned()));
        }
        match self.authors {
            [] => {}
            [one] => rows.push(("Author", one.to_string())),
            authors => rows.push(("Authors", joined(authors))),
        }
        if let Some(language) = self.language {
            rows.push(("Language", language.to_owned()));
        }
        if let Some(publisher) = self.publisher {
            rows.push(("Publisher", publisher.to_owned()));
        }
        if let Some((series, place)) = self.series {
            let series = match place {
                Some(place) => format!("{series}, {place}"),
                None => series.to_owned(),
            };
            rows.push(("Series", series));
        }
        rows.push(("Parts", self.parts.to_string()));
        if self.in_place {
            let note = "read from the file itself: changing it while it \
                        shows may close few";
            rows.push(("Note", note.to_owned()));
        }
        rows
    }
}

/// The elements under `n` (`n` itself first when it is one), in document
/// order.
pub(crate) fn elements(
    tree: &Tree,
    n: NodeId,
) -> impl Iterator<Item = NodeId> + '_ {
    let mut stack = vec![n];
    std::iter::from_fn(move || {
        while let Some(at) = stack.pop() {
            stack.extend(tree.children_back(at));
            if tree.kind(at) == NodeKind::Element {
                return Some(at);
            }
        }
        None
    })
}

/// The elements under `n` called `local` (any namespace), in document order.
pub(crate) fn named<'a>(
    tree: &'a Tree,
    n: NodeId,
    local: &'a str,
) -> impl Iterator<Item = NodeId> + 'a {
    elements(tree, n).filter(move |&e| tree.local_name(e) == Some(local))
}

/// The children of `n` that are elements called `local`.
pub(crate) fn children_named<'a>(
    tree: &'a Tree,
    n: NodeId,
    local: &'a str,
) -> impl Iterator<Item = NodeId> + 'a {
    tree.children(n)
        .filter(move |&c| tree.local_name(c) == Some(local))
}

/// The text under `n`, its runs joined as they come.
pub(crate) fn text_of(tree: &Tree, n: NodeId) -> String {
    let mut out = String::new();
    let mut stack = vec![n];
    while let Some(at) = stack.pop() {
        if let Some(text) = tree.text(at) {
            out.push_str(text);
        }
        stack.extend(tree.children_back(at));
    }
    out
}
