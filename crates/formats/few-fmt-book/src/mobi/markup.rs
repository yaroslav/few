//! A part of a MOBI's text made ready for the lowering, so it names what it
//! holds as an EPUB's chapter does: its pictures by names the book's files
//! answer (`embed/N`, `flow/N`), its links within the part as `#id`, KF8's
//! `srcset` gone (it names files the book doesn't hold), MOBI 6's `</br>` and
//! page breaks gone and a line for each of its blocks, and all of it UTF-8
//! behind a byte order mark, whatever its `<meta>` says. One scan, tag by
//! tag; text is copied as it is (decoded from windows-1252 where the book is
//! in it).

use encoding_rs::{Encoding, UTF_8};

/// The byte order mark the part is put behind.
const BOM: &[u8] = b"\xEF\xBB\xBF";

/// The elements a MOBI 6 part gets a line feed before (outside `pre`).
const BLOCKS: &[&[u8]] = &[
    b"p",
    b"div",
    b"h1",
    b"h2",
    b"h3",
    b"h4",
    b"h5",
    b"h6",
    b"li",
    b"ul",
    b"ol",
    b"dl",
    b"dt",
    b"dd",
    b"blockquote",
    b"table",
    b"tr",
    b"hr",
    b"pre",
    b"center",
];

/// Which markup a part is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Markup {
    /// KF8's XHTML: `kindle:embed` pictures, `kindle:flow` SVG pictures,
    /// `kindle:pos` links.
    Kf8,
    /// MOBI 6's HTML: `recindex` pictures, `filepos` links, page breaks.
    Mobi6,
}

/// Where a link of the book leads, as the book writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A byte of the whole text (MOBI 6's `filepos`).
    Byte(u32),
    /// A byte of a KF8 fragment (`kindle:pos:fid:F:off:O`).
    Pos { fragment: u32, offset: u32 },
}

/// A part made ready.
#[derive(Debug, Default)]
pub(crate) struct Prepared {
    /// Its bytes, UTF-8 behind a byte order mark.
    pub(crate) bytes: Vec<u8>,
    /// Where each byte asked for is in them.
    pub(crate) places: Vec<u32>,
    /// How many pictures it names (`<img>`, SVG's `<image>`).
    pub(crate) pictures: u32,
}

/// `part` made ready to lower: its bytes in `encoding` (UTF-8 or
/// windows-1252) as UTF-8 behind a byte order mark; its pictures named
/// `embed/N` (and KF8's SVG flows `flow/N`, `srcset` left out); each link
/// `links` says leads to a byte of this part where a tag with an `id` starts,
/// as `#id`; and for MOBI 6, `</br>` and page breaks left out and a line feed
/// before each block's start tag outside `pre`. `wanted`, bytes of the part
/// in ascending order, are mapped to where they are in the result (a byte of
/// a tag to where the tag starts).
pub(crate) fn prepared(
    part: &[u8],
    markup: Markup,
    encoding: &'static Encoding,
    links: &dyn Fn(Target) -> Option<u32>,
    wanted: &[u32],
) -> Prepared {
    let ids = if leads_somewhere(part, markup) {
        ids(part)
    } else {
        Vec::new()
    };
    let mut out = Out {
        bytes: Vec::with_capacity(part.len() + part.len() / 32 + BOM.len()),
        encoding,
        wanted,
        next: 0,
        places: Vec::with_capacity(wanted.len()),
    };
    out.bytes.extend_from_slice(BOM);
    let mut pictures = 0;
    let mut pre = 0u32;
    let mut at = 0;
    while let Some(i) = memchr::memchr(b'<', &part[at..]) {
        let lt = at + i;
        out.text(part, at, lt);
        let Some(tag) = Tag::at(part, lt) else {
            // A `<` that starts no markup is text.
            out.text(part, lt, lt + 1);
            at = lt + 1;
            continue;
        };
        at = tag.end;
        let raw = &part[lt..tag.end];
        if tag.markup {
            out.markup(raw, tag.end);
            continue;
        }
        let name = &part[tag.name.clone()];
        let is = |n: &[u8]| name.eq_ignore_ascii_case(n);
        if markup == Markup::Mobi6 {
            // `</br>`, which HTML reads as a second `<br>`; and a page break,
            // which shows nothing and which HTML reads as an element left
            // open, so what comes after it nests deeper with each one.
            if (tag.closing && is(b"br")) || is(b"mbp:pagebreak") {
                out.markup(b"", tag.end);
                continue;
            }
            if !tag.closing && pre == 0 && BLOCKS.iter().any(|b| is(b)) {
                out.bytes.push(b'\n');
            }
        }
        if is(b"pre") {
            pre = if tag.closing {
                pre.saturating_sub(1)
            } else {
                pre + 1
            };
        }
        if !tag.closing && (is(b"img") || is(b"image")) {
            pictures += 1;
        }
        let rewritten = if tag.closing {
            None
        } else {
            rewritten(raw, &tag, markup, &|target| {
                let at = links(target)?;
                let found = ids
                    .binary_search_by_key(&at, |&(start, _)| start)
                    .ok()?;
                Some(ids[found].1)
            })
        };
        match rewritten {
            Some(new) => out.markup(&new, tag.end),
            None => out.markup(raw, tag.end),
        }
    }
    out.text(part, at, part.len());
    // Bytes asked for past the part: its end.
    let end = out.bytes.len() as u32;
    out.places.resize(wanted.len(), end);
    Prepared {
        bytes: out.bytes,
        places: out.places,
        pictures,
    }
}

/// The bytes made, and the places of the bytes asked for.
struct Out<'a> {
    bytes: Vec<u8>,
    encoding: &'static Encoding,
    wanted: &'a [u32],
    /// The first byte asked for not placed yet.
    next: usize,
    places: Vec<u32>,
}

impl Out<'_> {
    /// `part[from..to]` copied as text, each byte asked for there placed
    /// where it lands.
    fn text(&mut self, part: &[u8], from: usize, mut to: usize) {
        to = to.min(part.len());
        let mut at = from;
        while let Some(&byte) = self.wanted.get(self.next) {
            let byte = byte as usize;
            if byte >= to {
                break;
            }
            let byte = byte.max(at);
            self.copy(&part[at..byte]);
            self.places.push(self.bytes.len() as u32);
            self.next += 1;
            at = byte;
        }
        self.copy(&part[at..to]);
    }

    /// `made` in place of the markup ending at `to` in the part, every byte
    /// asked for there placed where it starts.
    fn markup(&mut self, made: &[u8], to: usize) {
        while self
            .wanted
            .get(self.next)
            .is_some_and(|&byte| (byte as usize) < to)
        {
            self.places.push(self.bytes.len() as u32);
            self.next += 1;
        }
        self.copy(made);
    }

    /// `bytes` copied, as UTF-8.
    fn copy(&mut self, bytes: &[u8]) {
        if self.encoding == UTF_8 || bytes.is_ascii() {
            self.bytes.extend_from_slice(bytes);
        } else {
            let text = self.encoding.decode_without_bom_handling(bytes).0;
            self.bytes.extend_from_slice(text.as_bytes());
        }
    }
}

/// Whether `part` may hold a link leading within the book.
fn leads_somewhere(part: &[u8], markup: Markup) -> bool {
    let needle: &[u8] = match markup {
        Markup::Mobi6 => b"filepos",
        Markup::Kf8 => b"kindle:pos:",
    };
    memchr::memmem::find(part, needle).is_some()
}

/// Where each tag with an `id` starts in `part`, and the id, in order.
fn ids(part: &[u8]) -> Vec<(u32, &[u8])> {
    let mut ids = Vec::new();
    let mut at = 0;
    while let Some(i) = memchr::memchr(b'<', &part[at..]) {
        let lt = at + i;
        let Some(tag) = Tag::at(part, lt) else {
            at = lt + 1;
            continue;
        };
        at = tag.end;
        if tag.markup || tag.closing {
            continue;
        }
        let raw = &part[lt..tag.end];
        if let Some(id) =
            attributes(raw, &tag).find(|a| a.name.eq_ignore_ascii_case(b"id"))
        {
            ids.push((lt as u32, id.value));
        }
    }
    ids
}

/// A tag (or other markup) of a part.
#[derive(Debug)]
struct Tag {
    /// Where it starts: its `<`.
    start: usize,
    /// Where it ends: past its `>` (the part's end when it has none).
    end: usize,
    /// Its name, in the part.
    name: std::ops::Range<usize>,
    /// Whether it is an end tag.
    closing: bool,
    /// Whether it is markup other than a tag (a comment, a CDATA section, a
    /// declaration, a processing instruction): copied as it is.
    markup: bool,
}

impl Tag {
    /// The tag starting at `lt`, a `<` of `part`; `None` when what follows
    /// starts none.
    fn at(part: &[u8], lt: usize) -> Option<Tag> {
        let rest = &part[lt..];
        let past = |end: &[u8]| {
            memchr::memmem::find(&rest[1..], end)
                .map_or(part.len(), |i| lt + 1 + i + end.len())
        };
        let other = |end| Tag {
            end,
            start: lt,
            name: lt..lt,
            closing: false,
            markup: true,
        };
        if rest.starts_with(b"<!--") {
            return Some(other(past(b"-->")));
        }
        if rest.starts_with(b"<![CDATA[") {
            return Some(other(past(b"]]>")));
        }
        if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
            return Some(other(past(b">")));
        }
        let closing = rest.get(1) == Some(&b'/');
        let start = lt + 1 + usize::from(closing);
        if !part.get(start).is_some_and(u8::is_ascii_alphabetic) {
            return None;
        }
        let len = part[start..]
            .iter()
            .take_while(|&&b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b':' | b'-' | b'_' | b'.')
            })
            .count();
        // Its `>`, outside quotes.
        let mut quote = None;
        let mut end = part.len();
        for (i, &b) in part[start + len..].iter().enumerate() {
            match (quote, b) {
                (None, b'"' | b'\'') => quote = Some(b),
                (Some(q), b) if b == q => quote = None,
                (None, b'>') => {
                    end = start + len + i + 1;
                    break;
                }
                _ => {}
            }
        }
        Some(Tag {
            end,
            start: lt,
            name: start..start + len,
            closing,
            markup: false,
        })
    }
}

/// An attribute of a tag: its name, its value (quotes off), and where all of
/// it is in the tag.
#[derive(Debug)]
struct Attribute<'a> {
    name: &'a [u8],
    value: &'a [u8],
    span: std::ops::Range<usize>,
}

/// The attributes of `raw`, the bytes of `tag`.
fn attributes<'a>(
    raw: &'a [u8],
    tag: &Tag,
) -> impl Iterator<Item = Attribute<'a>> {
    let mut at = tag.name.end - tag.start;
    std::iter::from_fn(move || {
        let space = |b: u8| b.is_ascii_whitespace() || b == b'/';
        while raw.get(at).is_some_and(|&b| space(b)) {
            at += 1;
        }
        let start = at;
        while raw.get(at).is_some_and(|&b| {
            !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/')
        }) {
            at += 1;
        }
        if at == start {
            return None;
        }
        let name = &raw[start..at];
        let mut look = at;
        while raw.get(look).is_some_and(u8::is_ascii_whitespace) {
            look += 1;
        }
        if raw.get(look) != Some(&b'=') {
            return Some(Attribute {
                name,
                value: b"",
                span: start..at,
            });
        }
        look += 1;
        while raw.get(look).is_some_and(u8::is_ascii_whitespace) {
            look += 1;
        }
        let (value, end) = match raw.get(look) {
            Some(&q @ (b'"' | b'\'')) => {
                let from = look + 1;
                let len = memchr::memchr(q, &raw[from..])
                    .unwrap_or(raw.len() - from);
                (&raw[from..from + len], (from + len + 1).min(raw.len()))
            }
            _ => {
                let len = raw[look..]
                    .iter()
                    .take_while(|&&b| !b.is_ascii_whitespace() && b != b'>')
                    .count();
                (&raw[look..look + len], look + len)
            }
        };
        at = end;
        Some(Attribute {
            name,
            value,
            span: start..end,
        })
    })
}

/// `raw`, the start tag `tag`, with its pictures and links named as the
/// lowering names them (`id_at` gives the id a link of the book leads to);
/// `None` when nothing changes.
fn rewritten<'p>(
    raw: &[u8],
    tag: &Tag,
    markup: Markup,
    id_at: &dyn Fn(Target) -> Option<&'p [u8]>,
) -> Option<Vec<u8>> {
    let name = &raw[tag.name.start - tag.start..tag.name.end - tag.start];
    let is = |n: &[u8]| name.eq_ignore_ascii_case(n);
    let (picture, link, source) =
        (is(b"img") || is(b"image"), is(b"a"), is(b"source"));
    if !(picture || link || source) {
        return None;
    }
    let attributes: Vec<Attribute<'_>> = attributes(raw, tag).collect();
    let named =
        |n: &[u8]| attributes.iter().find(|a| a.name.eq_ignore_ascii_case(n));
    // Attributes left out, and those added.
    let mut dropped: Vec<&[u8]> = Vec::new();
    let number = |a: &Attribute<'_>| {
        std::str::from_utf8(a.value)
            .ok()?
            .trim()
            .parse::<u32>()
            .ok()
    };
    let added = match markup {
        Markup::Mobi6 if picture => {
            let index = (named(b"recindex"))
                .or_else(|| named(b"hirecindex"))
                .or_else(|| named(b"lorecindex"))
                .and_then(number)?;
            dropped.extend([
                &b"recindex"[..],
                b"hirecindex",
                b"lorecindex",
                b"src",
            ]);
            format!(" src=\"embed/{index}\"")
        }
        Markup::Mobi6 if link => {
            let at = named(b"filepos").and_then(number)?;
            let id = id_at(Target::Byte(at))?;
            dropped.extend([&b"filepos"[..], b"href"]);
            format!(" href=\"#{}\"", attribute_text(id))
        }
        Markup::Mobi6 => return None,
        Markup::Kf8 => {
            let mut added = String::new();
            for a in &attributes {
                let name = a.name;
                let src = name.eq_ignore_ascii_case(b"src");
                let href = name.eq_ignore_ascii_case(b"href")
                    || name.eq_ignore_ascii_case(b"xlink:href");
                let made = if (picture || source)
                    && name.eq_ignore_ascii_case(b"srcset")
                {
                    Some(String::new())
                } else if (src || href)
                    && let Some(n) = kindle_number(a.value, b"kindle:embed:")
                {
                    Some(format!(
                        " {}=\"embed/{n}\"",
                        String::from_utf8_lossy(name)
                    ))
                } else if src
                    && let Some(n) = kindle_number(a.value, b"kindle:flow:")
                {
                    Some(format!(" src=\"flow/{n}\""))
                } else if link && href {
                    position(a.value).and_then(id_at).map(|id| {
                        format!(" href=\"#{}\"", attribute_text(id))
                    })
                } else {
                    None
                };
                if let Some(made) = made {
                    dropped.push(name);
                    added.push_str(&made);
                }
            }
            if dropped.is_empty() {
                return None;
            }
            added
        }
    };
    let mut out = Vec::with_capacity(raw.len() + added.len());
    out.extend_from_slice(&raw[..tag.name.end - tag.start]);
    for a in &attributes {
        if dropped.iter().any(|d| a.name.eq_ignore_ascii_case(d)) {
            continue;
        }
        out.push(b' ');
        out.extend_from_slice(&raw[a.span.clone()]);
    }
    out.extend_from_slice(added.as_bytes());
    // What closes it: `/>` or `>`.
    let close: &[u8] = if raw.ends_with(b"/>") {
        b"/>"
    } else if raw.ends_with(b">") {
        b">"
    } else {
        b""
    };
    out.extend_from_slice(close);
    Some(out)
}

/// `id` as it may stand in a quoted attribute: a quote as its reference.
fn attribute_text(id: &[u8]) -> String {
    String::from_utf8_lossy(id).replace('"', "&quot;")
}

/// The number written in base 32 after `prefix` in `value`, four digits of
/// it: `kindle:embed:0002?mime=image/png` gives 2.
pub(crate) fn kindle_number(value: &[u8], prefix: &[u8]) -> Option<u32> {
    let value = value.trim_ascii();
    if value.len() < prefix.len()
        || !value[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        return None;
    }
    let rest = &value[prefix.len()..];
    let digits = rest
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric())
        .count();
    base32(&rest[..digits.min(4)])
}

/// Where `kindle:pos:fid:F:off:O` leads: byte `O` of fragment `F`, both in
/// base 32.
fn position(value: &[u8]) -> Option<Target> {
    let value = std::str::from_utf8(value.trim_ascii()).ok()?;
    let rest = value.strip_prefix("kindle:pos:fid:")?;
    let (fragment, offset) = rest.split_once(":off:")?;
    let offset = offset.split(['?', '#']).next()?;
    Some(Target::Pos {
        fragment: base32(fragment.as_bytes())?,
        offset: base32(offset.as_bytes())?,
    })
}

/// `digits` read in base 32: `0` to `9`, then `A` (10) to `V` (31), any case;
/// at most 16 of them, the number at most `u32::MAX`.
fn base32(digits: &[u8]) -> Option<u32> {
    if digits.is_empty() || digits.len() > 16 {
        return None;
    }
    let n = digits.iter().try_fold(0u64, |n, &d| {
        let v = char::from(d).to_digit(32)?;
        n.checked_mul(32)?.checked_add(u64::from(v))
    })?;
    u32::try_from(n).ok()
}
