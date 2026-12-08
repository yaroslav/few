//! A book's outline, found at open by one pass over its bytes, no tree made:
//! its root's start tag, its description, each body and what leads it, every
//! section (to [`MAX_SECTION_DEPTH`] deep, the first [`MAX_SECTIONS`]) with
//! its title, and every binary. Tags are read as XML writes them: comments,
//! CDATA, processing instructions and a DOCTYPE passed over, quoted attribute
//! values honoured, and an end tag closing what it names, those opened inside
//! it with it (as XML5 recovers), or nothing when it names nothing open.
//!
//! Linear in the book: text between tags is passed over at `memchr` speed (a
//! binary's base64 included), each tag read once; what it keeps grows only
//! with what it records, each count of which is bounded.

use std::borrow::Cow;
use std::ops::Range;

use encoding_rs::Encoding;
use few_doc::book::titled;
use memchr::{memchr, memchr3, memmem};

use super::detect::declaration_end;
use super::encoding::decoded;
use crate::epub::BookError;

/// The deepest a section is one of its own: deeper ones are read as content
/// of the one at this depth.
pub(crate) const MAX_SECTION_DEPTH: u32 = 64;

/// The most sections recorded: later ones are read as content of the part
/// they are in, as a section too deep is.
pub(crate) const MAX_SECTIONS: usize = 1 << 16;

/// The most binaries a book may hold.
pub(crate) const MAX_BINARIES: usize = 1 << 16;

/// The most bodies a book may hold (each one at least a part).
pub(crate) const MAX_BODIES: usize = 1 << 12;

/// The most bytes of a title's text read: past them, the rest is left out.
const TITLE_SOURCE: usize = 16 << 10;

/// The most elements the scan follows open; deeper, it counts them and
/// nothing more.
const MOST_OPEN: usize = 4096;

/// How far down the open elements an end tag looks for the one it names.
const END_LOOKS: usize = 64;

/// What a book's bytes hold, by where.
#[derive(Debug, Default)]
pub(crate) struct Outline {
    /// The root's start tag (`<FictionBook xmlns=… xmlns:l=…>`).
    pub root: Range<usize>,
    /// The description, the whole element.
    pub description: Option<Range<usize>>,
    /// The bodies, the main one first.
    pub bodies: Vec<Body>,
    /// Every section of every body to [`MAX_SECTION_DEPTH`], in the order
    /// they start, the first [`MAX_SECTIONS`] of them.
    pub sections: Vec<Section>,
    /// Every binary, in order.
    pub binaries: Vec<Binary>,
    /// Whether a body holds a table.
    pub tables: bool,
}

/// A body of the book.
#[derive(Debug)]
pub(crate) struct Body {
    /// Its start tag.
    pub start_tag: Range<usize>,
    /// What it holds, between its tags.
    pub content: Range<usize>,
    /// Its own title, as text.
    pub title: Option<Box<str>>,
    /// Whether anything comes before its first section (or in it, when it has
    /// none).
    pub leading: bool,
    /// Its sections, in [`Outline::sections`].
    pub sections: Range<usize>,
}

/// A section of a body.
#[derive(Debug)]
pub(crate) struct Section {
    /// Where its start tag starts.
    pub start: usize,
    /// How deep it is: 1 for a body's own sections.
    pub depth: u32,
    /// Its title, as text.
    pub title: Option<Box<str>>,
    /// Whether a title of its own was met (its first `title`), text or none.
    titled: bool,
}

/// A binary: a picture the book holds, in base64.
#[derive(Debug)]
pub(crate) struct Binary {
    /// Its `id`, as pictures name it (`#id`).
    pub id: Box<str>,
    /// Its base64, between its tags.
    pub data: Range<usize>,
}

/// What an element open is to the scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Root,
    Description(usize),
    Body(usize),
    Section(usize),
    /// A section deeper than [`MAX_SECTION_DEPTH`], or past [`MAX_SECTIONS`]:
    /// content.
    DeepSection,
    Title,
    Binary(usize),
    Other,
}

/// An element open: its local name's hash, and what it is.
#[derive(Clone, Copy, Debug)]
struct Open {
    name: u64,
    kind: Kind,
}

/// Whose title is being read.
#[derive(Clone, Copy, Debug)]
enum Owner {
    Section(usize),
    Body(usize),
}

/// A title's text as it is read: its raw bytes, and where each paragraph of
/// it starts.
struct TitleText {
    owner: Owner,
    raw: Vec<u8>,
    breaks: Vec<usize>,
}

/// The scan as it goes.
struct Scan<'a> {
    bytes: &'a [u8],
    encoding: &'static Encoding,
    out: Outline,
    open: Vec<Open>,
    /// Elements open past [`MOST_OPEN`], counted alone.
    deeper: usize,
    /// How many sections are open, deep ones included.
    section_depth: u32,
    /// The body open at the root.
    body: Option<usize>,
    /// The title being read.
    title: Option<TitleText>,
    /// Whether the root was met.
    rooted: bool,
}

/// The outline of `bytes`, a book in `encoding` (ASCII's kin: a tag's bytes
/// are ASCII).
///
/// # Errors
/// [`BookError::Damaged`] when its first element is no `FictionBook`, or it
/// holds no `body` (cut short before one); [`BookError::TooLarge`] past
/// [`MAX_BINARIES`] or [`MAX_BODIES`].
pub(crate) fn scan(
    bytes: &[u8],
    encoding: &'static Encoding,
) -> Result<Outline, BookError> {
    let mut scan = Scan {
        bytes,
        encoding,
        out: Outline::default(),
        open: Vec::new(),
        deeper: 0,
        section_depth: 0,
        body: None,
        title: None,
        rooted: false,
    };
    let mut at = 0;
    while let Some(lt) = memchr(b'<', &bytes[at..]) {
        let lt = at + lt;
        scan.text(at..lt);
        at = scan.markup(lt)?;
    }
    scan.text(at..bytes.len());
    while let Some(open) = scan.open.pop() {
        scan.close(open.kind, bytes.len(), bytes.len());
    }
    // A book holds a body at least: one cut short before it is damaged.
    if !scan.rooted || scan.out.bodies.is_empty() {
        return Err(BookError::Damaged);
    }
    Ok(scan.out)
}

impl Scan<'_> {
    /// Reads the markup at `lt` (a `<`), and gives where what follows it
    /// starts.
    fn markup(&mut self, lt: usize) -> Result<usize, BookError> {
        let bytes = self.bytes;
        let rest = &bytes[lt..];
        let past = |found: Option<usize>, from: usize, len: usize| {
            found.map_or(bytes.len(), |i| lt + from + i + len)
        };
        if rest.starts_with(b"<!--") {
            return Ok(past(memmem::find(&rest[4..], b"-->"), 4, 3));
        }
        if rest.starts_with(b"<![CDATA[") {
            let end = memmem::find(&rest[9..], b"]]>");
            let text_end = end.map_or(bytes.len(), |i| lt + 9 + i);
            self.text(lt + 9..text_end);
            return Ok(past(end, 9, 3));
        }
        if rest.starts_with(b"<!") {
            return Ok(
                declaration_end(rest).map_or(bytes.len(), |end| lt + end)
            );
        }
        if rest.starts_with(b"<?") {
            return Ok(past(memmem::find(&rest[2..], b"?>"), 2, 2));
        }
        if let Some(tag) = rest.strip_prefix(b"</") {
            let name = name_of(tag);
            let end = past(memchr(b'>', tag), 2, 1);
            self.end_tag(local(name), lt, end);
            return Ok(end);
        }
        let starts_name = rest.get(1).is_some_and(|&b| {
            b.is_ascii_alphabetic() || b == b'_' || b == b':' || b >= 0x80
        });
        if !starts_name {
            // A `<` starting no tag is text.
            self.text(lt..lt + 1);
            return Ok(lt + 1);
        }
        let name = name_of(&rest[1..]);
        let attrs_at = lt + 1 + name.len();
        let end = tag_end(bytes, attrs_at);
        let closed = end >= 2 && bytes[end - 2] == b'/' && end - 1 > attrs_at;
        let attrs = &bytes[attrs_at..end.saturating_sub(1).max(attrs_at)];
        self.start_tag(local(name), attrs, lt..end, closed)?;
        Ok(end)
    }

    /// Text between tags: a title's, or what leads a body.
    fn text(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let text = &self.bytes[range];
        if let Some(title) = &mut self.title {
            let room = TITLE_SOURCE.saturating_sub(title.raw.len());
            title.raw.extend_from_slice(&text[..text.len().min(room)]);
            return;
        }
        if let Some(Open {
            kind: Kind::Body(b),
            ..
        }) = self.open.last()
        {
            let body = &mut self.out.bodies[*b];
            if body.sections.is_empty() && !text.trim_ascii().is_empty() {
                body.leading = true;
            }
        }
    }

    /// A start tag: element `name` with `attrs`, at `tag`, closed at once
    /// when `closed`.
    fn start_tag(
        &mut self,
        name: &[u8],
        attrs: &[u8],
        tag: Range<usize>,
        closed: bool,
    ) -> Result<(), BookError> {
        if self.deeper > 0 || self.open.len() >= MOST_OPEN {
            self.deeper += usize::from(!closed);
            return Ok(());
        }
        let kind = self.kind_of(name, attrs, tag.clone())?;
        if closed {
            self.close(kind, tag.end, tag.end);
        } else {
            self.open.push(Open {
                name: hash(name),
                kind,
            });
        }
        Ok(())
    }

    /// What element `name` is where it opens, and what it starts recording.
    fn kind_of(
        &mut self,
        name: &[u8],
        attrs: &[u8],
        tag: Range<usize>,
    ) -> Result<Kind, BookError> {
        let Some(parent) = self.open.last().map(|o| o.kind) else {
            if self.rooted {
                // After the root: nothing of the book.
                return Ok(Kind::Other);
            }
            if name != b"FictionBook" {
                return Err(BookError::Damaged);
            }
            self.rooted = true;
            self.out.root = tag;
            return Ok(Kind::Root);
        };
        if name == b"binary" {
            if self.out.binaries.len() >= MAX_BINARIES {
                return Err(BookError::TooLarge);
            }
            let id = attr(attrs, b"id").map(|id| text_of(self.encoding, id));
            self.out.binaries.push(Binary {
                id: id.unwrap_or_default().into(),
                data: tag.end..tag.end,
            });
            return Ok(Kind::Binary(self.out.binaries.len() - 1));
        }
        if parent == Kind::Root {
            return Ok(match name {
                b"description" => Kind::Description(tag.start),
                b"body" => {
                    if self.out.bodies.len() >= MAX_BODIES {
                        return Err(BookError::TooLarge);
                    }
                    let sections = self.out.sections.len();
                    self.out.bodies.push(Body {
                        start_tag: tag.clone(),
                        content: tag.end..tag.end,
                        title: None,
                        leading: false,
                        sections: sections..sections,
                    });
                    self.body = Some(self.out.bodies.len() - 1);
                    Kind::Body(self.out.bodies.len() - 1)
                }
                _ => Kind::Other,
            });
        }
        let Some(b) = self.body else {
            return Ok(Kind::Other);
        };
        if let Kind::Body(_) = parent
            && name != b"section"
            && self.out.bodies[b].sections.is_empty()
        {
            self.out.bodies[b].leading = true;
        }
        Ok(match name {
            b"section" => {
                self.section_depth += 1;
                if self.section_depth > MAX_SECTION_DEPTH {
                    Kind::DeepSection
                } else if self.out.sections.len() >= MAX_SECTIONS {
                    // Content of what holds it, which a body of no section of
                    // its own makes a part of.
                    let body = &mut self.out.bodies[b];
                    body.leading |= body.sections.is_empty();
                    Kind::DeepSection
                } else {
                    self.out.sections.push(Section {
                        start: tag.start,
                        depth: self.section_depth,
                        title: None,
                        titled: false,
                    });
                    self.out.bodies[b].sections.end = self.out.sections.len();
                    Kind::Section(self.out.sections.len() - 1)
                }
            }
            b"title" => self.title_of(parent, b),
            b"p" if parent == Kind::Title => {
                // A break where text was read since the last, within what is
                // read.
                if let Some(title) = &mut self.title
                    && title.raw.len() < TITLE_SOURCE
                    && title.breaks.last() != Some(&title.raw.len())
                {
                    title.breaks.push(title.raw.len());
                }
                Kind::Other
            }
            b"table" => {
                self.out.tables = true;
                Kind::Other
            }
            _ => Kind::Other,
        })
    }

    /// A `title` in `parent`: a section's own (its first) or body `b`'s own,
    /// read for its text; any other is no title of anything.
    fn title_of(&mut self, parent: Kind, b: usize) -> Kind {
        let owner = match parent {
            Kind::Section(s) => {
                if self.out.sections[s].titled {
                    return Kind::Other;
                }
                self.out.sections[s].titled = true;
                Owner::Section(s)
            }
            Kind::Body(_) => {
                let body = &self.out.bodies[b];
                if body.title.is_some() || !body.sections.is_empty() {
                    return Kind::Other;
                }
                Owner::Body(b)
            }
            _ => return Kind::Other,
        };
        if self.title.is_some() {
            return Kind::Other;
        }
        self.title = Some(TitleText {
            owner,
            raw: Vec::new(),
            breaks: Vec::new(),
        });
        Kind::Title
    }

    /// An end tag for element `name`, from `lt` to `end`: closes the nearest
    /// element of that name open, and those opened inside it with it; closes
    /// nothing when none is.
    fn end_tag(&mut self, name: &[u8], lt: usize, end: usize) {
        if self.deeper > 0 {
            self.deeper -= 1;
            return;
        }
        let name = hash(name);
        let Some(depth) = (self.open.iter().rev().take(END_LOOKS))
            .position(|o| o.name == name)
        else {
            return;
        };
        for _ in 0..depth {
            if let Some(open) = self.open.pop() {
                self.close(open.kind, lt, lt);
            }
        }
        if let Some(open) = self.open.pop() {
            self.close(open.kind, end, lt);
        }
    }

    /// Closes an element of `kind`: it ends at `end`, its end tag (or what
    /// closed it) starting at `closing`.
    fn close(&mut self, kind: Kind, end: usize, closing: usize) {
        match kind {
            Kind::Description(start) => {
                self.out.description = Some(start..end)
            }
            Kind::Body(b) => {
                let body = &mut self.out.bodies[b];
                body.content.end = closing.max(body.content.start);
                self.body = None;
            }
            Kind::Section(_) | Kind::DeepSection => {
                self.section_depth = self.section_depth.saturating_sub(1);
            }
            Kind::Title => {
                if let Some(title) = self.title.take() {
                    let text =
                        joined(self.encoding, &title.raw, &title.breaks);
                    match title.owner {
                        Owner::Section(s) => {
                            self.out.sections[s].title = text
                        }
                        Owner::Body(b) => self.out.bodies[b].title = text,
                    }
                }
            }
            Kind::Binary(i) => {
                let binary = &mut self.out.binaries[i];
                binary.data.end = closing.max(binary.data.start);
            }
            Kind::Root | Kind::Other => {}
        }
    }
}

/// An element's name at the start of `tag` (what follows its `<` or `</`).
fn name_of(tag: &[u8]) -> &[u8] {
    let len = tag
        .iter()
        .position(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
        .unwrap_or(tag.len());
    &tag[..len]
}

/// A name's local part: what follows its prefix.
fn local(name: &[u8]) -> &[u8] {
    name.rsplit(|&b| b == b':').next().unwrap_or(name)
}

/// Where the tag whose attributes start at `from` ends, past its `>`: quoted
/// values passed over; the end of the bytes when it never ends.
fn tag_end(bytes: &[u8], from: usize) -> usize {
    let mut at = from;
    while let Some(i) = memchr3(b'>', b'"', b'\'', &bytes[at..]) {
        let i = at + i;
        if bytes[i] == b'>' {
            return i + 1;
        }
        match memchr(bytes[i], &bytes[i + 1..]) {
            Some(close) => at = i + 1 + close + 1,
            None => return bytes.len(),
        }
    }
    bytes.len()
}

/// A name's hash: FNV-1a, 64 bits.
fn hash(name: &[u8]) -> u64 {
    name.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The raw value of attribute `wanted` (by its local name) among a tag's
/// `attrs`.
pub(crate) fn attr<'a>(attrs: &'a [u8], wanted: &[u8]) -> Option<&'a [u8]> {
    let mut i = 0;
    let len = attrs.len();
    loop {
        while i < len && (attrs[i].is_ascii_whitespace() || attrs[i] == b'/')
        {
            i += 1;
        }
        if i >= len {
            return None;
        }
        let start = i;
        while i < len
            && !attrs[i].is_ascii_whitespace()
            && attrs[i] != b'='
            && attrs[i] != b'/'
        {
            i += 1;
        }
        let name = &attrs[start..i];
        while i < len && attrs[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value: &[u8] = &[];
        if i < len && attrs[i] == b'=' {
            i += 1;
            while i < len && attrs[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && (attrs[i] == b'"' || attrs[i] == b'\'') {
                let quote = attrs[i];
                let from = i + 1;
                let close =
                    memchr(quote, &attrs[from..]).map_or(len, |c| from + c);
                value = &attrs[from..close];
                i = (close + 1).min(len);
            } else {
                let from = i;
                while i < len && !attrs[i].is_ascii_whitespace() {
                    i += 1;
                }
                value = &attrs[from..i];
            }
        }
        if local(name) == wanted {
            return Some(value);
        }
        if i == start {
            i += 1;
        }
    }
}

/// `raw`, a value in a book in `encoding`, as text: its entities read.
pub(crate) fn text_of(encoding: &'static Encoding, raw: &[u8]) -> String {
    unescaped(&decoded(encoding, raw)).into_owned()
}

/// `text` with XML's own entities, the named ones books carry most and
/// character references read; any other `&` kept.
pub(crate) fn unescaped(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let read = rest.get(1..).and_then(|r| {
            let semi = r.find(';').filter(|&s| s <= 10)?;
            let name = &r[..semi];
            let ch = match name {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                // The named ones books carry most, which the parser reads
                // too.
                "nbsp" => '\u{a0}',
                "ndash" => '–',
                "mdash" => '—',
                "laquo" => '«',
                "raquo" => '»',
                "hellip" => '…',
                "copy" => '©',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((ch, semi + 2))
        });
        match read {
            Some((ch, len)) => {
                out.push(ch);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// A title's paragraphs, raw bytes cut at `breaks`, read as text and joined
/// into one line: `Chapter I` and `Into the Woods` make `Chapter I. Into the
/// Woods` (a space alone after a paragraph ending in `.` `!` `?` `:` `…`).
/// `None` when it says nothing.
fn joined(
    encoding: &'static Encoding,
    raw: &[u8],
    breaks: &[usize],
) -> Option<Box<str>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    for &end in breaks.iter().chain(std::iter::once(&raw.len())) {
        let end = end.clamp(start, raw.len());
        pieces.push(titled(&text_of(encoding, &raw[start..end])));
        start = end;
    }
    let text = titled(&join_pieces(pieces.iter().map(|p| &**p)));
    (!text.is_empty()).then_some(text)
}

/// Pieces of a title joined: `. ` between two, a space alone after one ending
/// in `.` `!` `?` `:` `…`; empty ones left out.
pub(crate) fn join_pieces<'a>(
    pieces: impl Iterator<Item = &'a str>,
) -> String {
    let mut out = String::new();
    for piece in pieces.filter(|p| !p.is_empty()) {
        if !out.is_empty() {
            out.push_str(separator(&out));
        }
        out.push_str(piece);
    }
    out
}

/// What goes between a title's paragraph ending as `before` does and the
/// next.
pub(crate) fn separator(before: &str) -> &'static str {
    if before.ends_with(['.', '!', '?', ':', '…']) {
        " "
    } else {
        ". "
    }
}
