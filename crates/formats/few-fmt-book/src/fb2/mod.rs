//! FictionBook (FB2) books: `.fb2`, and `.fb2.zip` or `.fbz` holding one, in
//! whatever encoding their XML declaration names (windows-1251 when they name
//! none and aren't UTF-8). Read as one continuous text: few's front (the
//! cover, the title and the authors), then what leads the main body, then
//! each of its sections a part, then each body after it (its notes) a part of
//! its own, each section of which is an item marked `[1]`.
//!
//! At open a scan of the bytes finds the description, the bodies, every
//! section and its title and every binary ([`outline`]); no tree is made of
//! the book. A part is parsed (by few-fmt-html's tree, its slice wrapped in
//! the root's own start tag so its prefixes keep their namespaces) and built
//! ([`build`]) only when it is read, its pictures decoded then
//! ([`binaries`]). FB2's elements map straight onto the shared document look.

mod binaries;
mod build;
mod detect;
mod encoding;
mod format;
mod outline;
mod rendered;

use std::ops::Range;
use std::sync::{Arc, OnceLock};

use encoding_rs::{Encoding, UTF_8};
use few_doc::book::{
    BookReader, ReadUnit, Unit, UnitReader, Units, Weights, titled,
};
use few_doc::look::{DocLooks, DocLooksSource, Part};
use few_doc::{
    Block, Heading, HeadingAt, Rendered, StyledLine, UnitPlace, catch_panic,
};
use few_fmt_html::{NodeId, Tree, parse_package};
use few_stream::HeldBytes;
use regex::Regex;

use crate::archive::Archive;
use crate::epub::{BookError, MAX_UNITS};
use crate::shared::{
    FRONT_WEIGHT, Said, TEXT_STACK, TEXT_THREAD, children_named, joined,
    text_of,
};
use binaries::Binaries;
use build::{Blocks, Kind, PartKind, Walk, each_from, marked, share};
use encoding::decoded;
use outline::Outline;

pub use binaries::MAX_BINARY_BYTES;
pub use build::Fb2Part;
pub(crate) use detect::may_be_an_fb2;
pub use detect::{is_fb2, is_zipped_fb2};
pub use format::{Fb2Document, Fb2Format};

/// The most an FB2 in a zip may unpack to.
pub const MAX_ZIPPED_FB2: u64 = 256 << 20;

/// The most bytes of the book a part may come from: past them, it says it is
/// too large to show in its place.
pub const MAX_PART_BYTES: usize = 8 << 20;

/// The most a part's build may hold, planned before it is parsed (as a page's
/// lowering plans): its source in UTF-8, its text, and 64 bytes for every
/// node twice over. Its pictures take what that leaves, each once however
/// often it is named; one past it is too large to show.
pub const PART_MEMORY: u64 = 128 << 20;

/// The most bytes of its description read.
const MAX_DESCRIPTION: usize = 4 << 20;

/// The most a book in UTF-16 (or another encoding not ASCII's kin) may come
/// to once read as UTF-8.
const MAX_DECODED: u64 = 256 << 20;

/// What a part too large to read says in its place.
const PART_TOO_LARGE: &str = "this part is too large to show";

/// What a part that couldn't be read says.
const PART_DAMAGED: &str = "this part can't be read";

/// A book's bytes: held as few holds a file's, or unpacked (from a zip) or
/// read anew (from UTF-16) into memory of its own.
enum Held {
    File(HeldBytes),
    Owned(Box<[u8]>),
}

impl Held {
    fn bytes(&self) -> &[u8] {
        match self {
            Held::File(bytes) => bytes.bytes(),
            Held::Owned(bytes) => bytes,
        }
    }
}

/// What its description says.
#[derive(Debug, Default)]
struct Meta {
    title: Option<Box<str>>,
    authors: Vec<Box<str>>,
    language: Option<Box<str>>,
    publisher: Option<Box<str>>,
    /// Its series, and its place in it.
    series: Option<(Box<str>, Option<Box<str>>)>,
    /// The picture its cover page names (`#id`).
    cover: Option<String>,
}

/// Where a part comes from.
#[derive(Debug)]
struct PartSource {
    /// Its bytes in the book's text.
    range: Range<usize>,
    /// The body it is of.
    body: usize,
    kind: PartKind,
    /// The title its rule shows.
    rule: Option<Box<str>>,
    /// How many notes of its body come before it.
    note_from: u32,
    /// How deep in sections it starts: 1 for a piece of a section too large
    /// for one part, which starts at one of that section's own; else 0.
    within: u32,
    /// The sections the outline recorded that start in it: those it numbers,
    /// the rest its content.
    sections: u32,
}

/// An FB2 book: its bytes, where its parts are, what it says of itself, and
/// the parts read so far.
pub struct Fb2File {
    /// Its bytes, shared with what fetches its pictures when they are drawn.
    held: Arc<Held>,
    /// Where its text starts: past a byte order mark.
    start: usize,
    /// What its text is in: ASCII's kin (UTF-8 for one read anew).
    encoding: &'static Encoding,
    /// Its text is the file's own bytes, mapped as they are.
    in_place: bool,
    /// Its size on disk (a zip's, when it is in one).
    len: u64,
    /// The root's start tag, and each body's.
    root: Range<usize>,
    body_tags: Vec<Range<usize>>,
    parts: Vec<PartSource>,
    contents: Option<Arc<[Heading]>>,
    meta: Meta,
    weights: Weights,
    binaries: Binaries,
    tables: bool,
    looks: Option<DocLooksSource>,
    resolved: OnceLock<DocLooks>,
    layer: Units<Fb2File>,
}

impl Fb2File {
    /// The book in `bytes` (an `.fb2`, or a zip holding one), in plain looks.
    ///
    /// # Errors
    /// [`BookError::Damaged`] when its bytes hold no FictionBook (a zip, no
    /// `.fb2`, or one that can't be read, or that ends before its body);
    /// [`BookError::TooLarge`] past its bounds; [`BookError::Locked`] for one
    /// an encrypted zip holds.
    pub fn open(bytes: HeldBytes) -> Result<Fb2File, BookError> {
        Fb2File::open_in(bytes, None)
    }

    /// The book in `bytes`, its parts in the looks `looks` gives (asked when
    /// a part is first built).
    ///
    /// # Errors
    /// As [`open`](Fb2File::open).
    pub fn open_in(
        bytes: HeldBytes,
        looks: Option<DocLooksSource>,
    ) -> Result<Fb2File, BookError> {
        let len = bytes.len();
        let held = if bytes.bytes().starts_with(b"PK\x03\x04") {
            Held::Owned(unzipped(bytes)?)
        } else {
            Held::File(bytes)
        };
        let (encoding, bom) = encoding::decide(held.bytes());
        let (held, start, encoding) = if encoding.is_ascii_compatible() {
            (held, bom, encoding)
        } else {
            let text = &held.bytes()[bom..];
            if text.len() as u64 * 3 / 2 > MAX_DECODED {
                return Err(BookError::TooLarge);
            }
            let read =
                encoding.decode_without_bom_handling(text).0.into_owned();
            (Held::Owned(read.into_bytes().into_boxed_slice()), 0, UTF_8)
        };
        // Its text is the file's only when neither unzipped nor read anew.
        let in_place = matches!(held, Held::File(HeldBytes::Mapped(_)));
        let text = &held.bytes()[start..];
        let outline = outline::scan(text, encoding)?;
        let parts = parts_of(&outline);
        let contents = contents_of(&outline, &parts);
        let mut sums = Vec::with_capacity(parts.len() + 2);
        sums.extend([0, FRONT_WEIGHT]);
        for part in &parts {
            let last = sums[sums.len() - 1];
            sums.push(last + part.range.len().max(1) as u64);
        }
        let meta = meta_of(text, encoding, &outline);
        let file = Fb2File {
            start,
            encoding,
            in_place,
            len,
            root: outline.root.clone(),
            body_tags: outline
                .bodies
                .iter()
                .map(|b| b.start_tag.clone())
                .collect(),
            contents,
            meta,
            weights: Weights::Prefix(sums.into_boxed_slice()),
            binaries: Binaries::new(&outline.binaries),
            tables: outline.tables,
            looks,
            resolved: OnceLock::new(),
            layer: Units::new(parts.len() as u32 + 1),
            parts,
            held: Arc::new(held),
        };
        // The front is kept from the start: it never shows a placeholder.
        file.layer.keep(0, Arc::new(file.front()));
        Ok(file)
    }

    /// The book's text.
    fn text(&self) -> &[u8] {
        &self.held.bytes()[self.start..]
    }

    /// The looks its parts are built in, asked for once.
    fn looks(&self) -> DocLooks {
        *self.resolved.get_or_init(|| {
            self.looks.as_ref().map_or_else(DocLooks::plain, |l| l())
        })
    }

    /// The front: the cover its cover page names (a picture of its own, whole
    /// on the first screen; its line saying why where it can't be shown), the
    /// title, then the authors.
    fn front(&self) -> Fb2Part {
        let looks = self.looks();
        let mut blocks = Blocks::new(&looks);
        if let Some(cover) = &self.meta.cover {
            let opened = self.binaries.picture(&self.held, self.start, cover);
            blocks.picture("Cover", opened, 0, true);
        }
        if let Some(title) = &self.meta.title {
            blocks.emit(
                Part::Heading { level: 1 },
                marked(title, ratatui_core::style::Style::new()),
                0,
            );
        }
        if !self.meta.authors.is_empty() {
            let authors = joined(&self.meta.authors);
            blocks.emit(
                Part::Paragraph,
                marked(&authors, ratatui_core::style::Style::new()),
                0,
            );
        }
        blocks.finish()
    }

    /// Unit `u` read: the front, or a part built from its bytes.
    fn read(&self, u: u32) -> Fb2Part {
        if u == 0 {
            return self.front();
        }
        let Some(part) = self.parts.get(u as usize - 1) else {
            return Fb2Part::default();
        };
        if part.range.len() > MAX_PART_BYTES {
            return Fb2Part::failed_for(PART_TOO_LARGE);
        }
        catch_panic(|| self.build(u, part))
            .unwrap_or_else(|_| Fb2Part::failed_for(PART_DAMAGED))
    }

    /// Part `part` (unit `u`) built: its bytes read as text, wrapped in the
    /// root's and its body's start tags, parsed, and walked into blocks.
    fn build(&self, u: u32, part: &PartSource) -> Fb2Part {
        let text = self.text();
        let mut source =
            decoded(self.encoding, &text[self.root.clone()]).into_owned();
        source.push_str(&decoded(
            self.encoding,
            &text[self.body_tags[part.body].clone()],
        ));
        source.push_str(&decoded(self.encoding, &text[part.range.clone()]));
        let nodes =
            memchr::memchr_iter(b'<', source.as_bytes()).count() as u64;
        let planned = 2 * source.len() as u64 + (2 * nodes + 1) * 64;
        if planned > PART_MEMORY {
            return Fb2Part::failed_for(PART_TOO_LARGE);
        }
        let tree = parse_package(source.as_bytes());
        drop(source);
        let looks = self.looks();
        let walk = Walk::new(
            &tree,
            &looks,
            (&self.held, self.start, &self.binaries),
            (part.kind, part.within, part.sections),
            u << 16,
            part.note_from,
        );
        walk.build()
    }
}

/// The first `.fb2` the zip in `bytes` holds, unpacked.
fn unzipped(bytes: HeldBytes) -> Result<Box<[u8]>, BookError> {
    let archive = Archive::open(bytes)?;
    let entry = archive
        .entries()
        .iter()
        .find(|e| e.name().to_ascii_lowercase().ends_with(".fb2"))
        .ok_or(BookError::Damaged)?;
    Ok(archive
        .read(entry, MAX_ZIPPED_FB2)?
        .into_owned()
        .into_boxed_slice())
}

/// The book's parts: what leads the main body when anything does, then each
/// of its sections (with what follows it up to the next), then each body
/// after it. A section or a body larger than [`MAX_PART_BYTES`] is cut at its
/// own sections into parts within it where it can be. Past the parts a book
/// may have (its front aside), the rest of the body is its last part's.
fn parts_of(outline: &Outline) -> Vec<PartSource> {
    let mut parts = Vec::new();
    for (b, body) in outline.bodies.iter().enumerate() {
        let tops: Vec<usize> = (body.sections.clone())
            .filter(|&s| outline.sections[s].depth == 1)
            .collect();
        let start_of = |s: usize| outline.sections[s].start;
        let end_of = |k: usize| {
            tops.get(k + 1).map_or(body.content.end, |&n| start_of(n))
        };
        let part = |range: Range<usize>,
                    kind,
                    rule: Option<Box<str>>,
                    note_from,
                    within| PartSource {
            range,
            body: b,
            kind,
            rule,
            note_from,
            within,
            sections: 0,
        };
        if b == 0 {
            if body.leading {
                let first =
                    tops.first().map_or(body.content.end, |&s| start_of(s));
                let range = body.content.start..first;
                parts.push(part(range, PartKind::Leading, None, 0, 0));
            }
            for (k, &s) in tops.iter().enumerate() {
                // A section too large is cut at its own sections.
                let own: Vec<usize> =
                    if end_of(k) - start_of(s) > MAX_PART_BYTES {
                        (s + 1..body.sections.end)
                            .take_while(|&t| start_of(t) < end_of(k))
                            .filter(|&t| outline.sections[t].depth == 2)
                            .collect()
                    } else {
                        Vec::new()
                    };
                let end = |j: usize| {
                    own.get(j + 1).map_or(end_of(k), |&n| start_of(n))
                };
                let (mut start, mut rule, mut within) =
                    (start_of(s), &outline.sections[s].title, 0);
                for (j, &t) in own.iter().enumerate() {
                    if end(j) - start > MAX_PART_BYTES && start_of(t) > start
                    {
                        parts.push(part(
                            start..start_of(t),
                            PartKind::Section,
                            rule.clone(),
                            0,
                            within,
                        ));
                        (start, rule, within) =
                            (start_of(t), &outline.sections[t].title, 1);
                    }
                }
                parts.push(part(
                    start..end_of(k),
                    PartKind::Section,
                    rule.clone(),
                    0,
                    within,
                ));
            }
            continue;
        }
        if !body.leading && tops.is_empty() {
            continue;
        }
        let mut start = body.content.start;
        let mut from = 0;
        for (k, &s) in tops.iter().enumerate() {
            if end_of(k) - start > MAX_PART_BYTES && start_of(s) > start {
                parts.push(part(
                    start..start_of(s),
                    PartKind::Notes,
                    body.title.clone(),
                    from,
                    0,
                ));
                start = start_of(s);
                from = k as u32;
            }
        }
        parts.push(part(
            start..body.content.end,
            PartKind::Notes,
            body.title.clone(),
            from,
            0,
        ));
    }
    // Its front and its parts are at most as many units as a book may have.
    let most = MAX_UNITS - 1;
    if parts.len() > most {
        let last = &parts[most - 1];
        let end = (parts[most..].iter())
            .take_while(|p| p.body == last.body)
            .last()
            .map(|p| p.range.end);
        parts.truncate(most);
        if let Some(end) = end {
            parts[most - 1].range.end = end;
        }
    }
    for part in &mut parts {
        let first = (outline.sections)
            .partition_point(|s| s.start < part.range.start);
        let past =
            (outline.sections).partition_point(|s| s.start < part.range.end);
        part.sections = (past - first) as u32;
    }
    parts
}

/// The book's own contents: each titled section of the main body by its depth
/// (6 at most), and each later body's title, each where its part places it;
/// `None` when no section of it has a title.
fn contents_of(
    outline: &Outline,
    parts: &[PartSource],
) -> Option<Arc<[Heading]>> {
    let mut contents = Vec::new();
    let mut titled_body = vec![false; outline.bodies.len()];
    for (p, part) in parts.iter().enumerate() {
        let unit = p as u32 + 1;
        // The sections starting in the part.
        let first = outline
            .sections
            .partition_point(|s| s.start < part.range.start);
        let past = outline
            .sections
            .partition_point(|s| s.start < part.range.end);
        let own = usize::from(part.kind != PartKind::Section);
        let count = past - first + own;
        if part.body == 0 {
            for (k, section) in
                outline.sections[first..past].iter().enumerate()
            {
                if let Some(title) = &section.title {
                    contents.push(Heading {
                        level: section.depth.min(6) as u8,
                        at: HeadingAt::Unit(UnitPlace {
                            unit,
                            y: share(k + own, 0, 1, count),
                        }),
                        title: title.clone(),
                    });
                }
            }
        } else if let Some(title) = &outline.bodies[part.body].title
            && !std::mem::replace(&mut titled_body[part.body], true)
        {
            contents.push(Heading {
                level: 1,
                at: HeadingAt::Unit(UnitPlace { unit, y: 0.0 }),
                title: title.clone(),
            });
        }
    }
    let main_titled = outline.bodies.first().is_some_and(|b| {
        outline.sections[b.sections.clone()]
            .iter()
            .any(|s| s.title.is_some())
    });
    (main_titled && !contents.is_empty()).then(|| contents.into())
}

/// What the book's description says: its `title-info` (the title, the
/// authors, the language, the first series) and its `publish-info` (the
/// publisher).
fn meta_of(
    text: &[u8],
    encoding: &'static Encoding,
    outline: &Outline,
) -> Meta {
    let Some(description) = outline.description.clone() else {
        return Meta::default();
    };
    let end = description.end.min(description.start + MAX_DESCRIPTION);
    let mut source =
        decoded(encoding, &text[outline.root.clone()]).into_owned();
    source.push_str(&decoded(encoding, &text[description.start..end]));
    let tree = parse_package(source.as_bytes());
    drop(source);
    let Some(description) =
        find(&tree, tree.document(), &["FictionBook", "description"])
    else {
        return Meta::default();
    };
    let info = child(&tree, description, "title-info");
    let said = |n: Option<NodeId>| {
        n.map(|n| titled(&text_of(&tree, n)))
            .filter(|t| !t.is_empty())
    };
    let attr = |n: NodeId, name: &str| {
        tree.attr(n, name).map(titled).filter(|t| !t.is_empty())
    };
    let mut meta = Meta::default();
    if let Some(info) = info {
        meta.title = said(child(&tree, info, "book-title"));
        for author in children_named(&tree, info, "author") {
            let names: Vec<Box<str>> =
                ["first-name", "middle-name", "last-name"]
                    .iter()
                    .filter_map(|name| said(child(&tree, author, name)))
                    .collect();
            let name = if names.is_empty() {
                said(child(&tree, author, "nickname"))
            } else {
                Some(names.join(" ").into())
            };
            meta.authors.extend(name);
        }
        meta.language = said(child(&tree, info, "lang"));
        meta.cover =
            find(&tree, info, &["coverpage", "image"]).and_then(|image| {
                let href = tree.attr_in(image, build::XLINK, "href");
                href.or_else(|| tree.attr(image, "href")).map(str::to_owned)
            });
        meta.series = child(&tree, info, "sequence").and_then(|sequence| {
            Some((attr(sequence, "name")?, attr(sequence, "number")))
        });
    }
    meta.publisher = child(&tree, description, "publish-info")
        .and_then(|p| said(child(&tree, p, "publisher")));
    meta
}

/// The element down `path` from `n`, each step the first child of that name.
fn find(tree: &Tree, n: NodeId, path: &[&str]) -> Option<NodeId> {
    path.iter().try_fold(n, |at, name| child(tree, at, name))
}

/// `n`'s first element child called `name`.
fn child(tree: &Tree, n: NodeId, name: &str) -> Option<NodeId> {
    children_named(tree, n, name).next()
}

impl ReadUnit for Fb2Part {
    fn failed_for(reason: &str) -> Fb2Part {
        Fb2Part {
            failed: Some(reason.to_owned()),
            ..Fb2Part::default()
        }
    }

    fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Block `n` as it shows now: a picture as itself, or as its line.
    fn block(&self, n: usize) -> Arc<Block> {
        self.shown(n).map_or_else(
            || Arc::new(Block::Line(StyledLine::default())),
            Arc::clone,
        )
    }

    /// A line or a table's row showing something: not an empty line, a rule,
    /// a border or a picture.
    fn holds_text(&self, n: usize) -> bool {
        match self.kinds.get(n) {
            Some(Kind::Text | Kind::Row) => !self.text(n).is_empty(),
            _ => false,
        }
    }

    fn text(&self, n: usize) -> &str {
        match self.kinds.get(n) {
            Some(Kind::Text | Kind::Picture(_)) => self
                .shown(n)
                .and_then(|b| b.as_line())
                .map_or("", StyledLine::text),
            Some(Kind::Row) => {
                self.blocks[n].as_table_row().map_or("", |row| row.text())
            }
            _ => "",
        }
    }

    /// A line's matches; a table's row looked through cell by cell; a picture
    /// as it shows now (its line, where it is one).
    fn matches_from(
        &self,
        n: usize,
        re: &Regex,
        at: usize,
        each: &mut dyn FnMut(u32, u32),
    ) {
        match self.kinds.get(n) {
            Some(Kind::Row) => {
                let Some(row) = self.blocks[n].as_table_row() else {
                    return;
                };
                let mut start = 0;
                for &end in row.ends() {
                    let Some(cell) = row.text().get(start..end as usize)
                    else {
                        return;
                    };
                    for m in re.find_iter(cell) {
                        if start + m.start() >= at {
                            each((start + m.start()) as u32, m.len() as u32);
                        }
                    }
                    start = end as usize;
                }
            }
            Some(Kind::Text | Kind::Picture(_)) => {
                let text = self.text(n);
                each_from(re, text, at.min(text.len()), each);
            }
            _ => {}
        }
    }

    fn has_text(&self) -> bool {
        true
    }

    fn bytes(&self) -> usize {
        self.bytes
    }

    fn place_of(&self, n: usize, _: u32) -> f32 {
        self.place(n)
    }

    fn text_at(&self, y: f32) -> Option<(usize, u32)> {
        let (mut low, mut high) = (0, self.blocks.len());
        while low < high {
            let mid = low + (high - low) / 2;
            if self.place(mid) < y {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        (low..self.blocks.len())
            .find(|&n| self.holds_text(n))
            .map(|n| (n, 0))
    }

    fn headings(&self) -> Vec<(u8, usize, Box<str>)> {
        self.headings.clone()
    }

    fn rendered(&self) -> Option<Arc<dyn Rendered>> {
        let rendered = Arc::clone(self.rendered.as_ref()?);
        Some(rendered)
    }
}

impl UnitReader for Fb2File {
    type Read = Fb2Part;

    fn count(&self) -> u32 {
        self.parts.len() as u32 + 1
    }

    fn layer(&self) -> &Units<Fb2File> {
        &self.layer
    }

    fn reading_thread(&self) -> (&'static str, usize) {
        (TEXT_THREAD, TEXT_STACK)
    }

    fn read_units(
        &self,
        next: &mut dyn FnMut() -> Option<u32>,
        came: &mut dyn FnMut(u32, Option<Fb2Part>),
        unwanted: &dyn Fn() -> bool,
    ) {
        while let Some(u) = next() {
            if unwanted() {
                came(u, None);
                return;
            }
            came(u, Some(self.read(u)));
        }
    }
}

impl BookReader for Fb2File {
    fn unit(&self) -> Unit {
        Unit::Part
    }

    /// `── Chapter I. Into the Woods ──`: its section's title (a body of
    /// notes', its body's), else the plain `────`; the front has none.
    fn rule(&self, u: u32) -> Option<String> {
        let part = self.parts.get(u.checked_sub(1)? as usize)?;
        Some(crate::shared::rule(part.rule.as_deref()))
    }

    /// No: a rule repeats the heading under it.
    fn rules_searched(&self) -> bool {
        false
    }

    fn numbered_from(&self) -> u32 {
        1
    }

    fn weights(&self) -> &Weights {
        &self.weights
    }

    /// Its size on disk.
    fn len_bytes(&self) -> u64 {
        self.len
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        let meta = &self.meta;
        Said {
            format: "FB2".to_owned(),
            title: meta.title.as_deref(),
            authors: &meta.authors,
            language: meta.language.as_deref(),
            publisher: meta.publisher.as_deref(),
            series: (meta.series.as_ref())
                .map(|(name, place)| (&**name, place.as_deref())),
            parts: self.parts.len(),
            in_place: self.in_place,
        }
        .facts()
    }

    fn title(&self) -> Option<String> {
        self.meta.title.as_deref().map(str::to_owned)
    }

    fn contents(&self) -> Option<Arc<[Heading]>> {
        self.contents.clone()
    }

    /// When it holds pictures or tables.
    fn rendered_units(&self) -> bool {
        !self.binaries.is_empty() || self.tables
    }
}
