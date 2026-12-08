//! EPUB books: the package read when the book opens (its metadata, its parts
//! in reading order, its contents), and each part read when it is first
//! shown, lowered as a page is.
//!
//! A book's units are few's front (its cover, title and authors) and then
//! its parts: the spine's linear items in order, then its non-linear ones. A
//! cover page the book opens with is left out, its picture shown on the front
//! instead.

mod chapter;
mod contents;
mod fixed;
mod front;
mod package;
mod xml;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::sync::Arc;

use few_doc::book::{
    BookReader, ReadUnit, Unit, UnitPlace, UnitReader, Units, Weights,
};
use few_doc::{Heading, HeadingAt};
use few_fmt_html::{
    BookFile, BookFiles, Chapter, HtmlDocument, HtmlSettings, Parser,
    xhtml_root,
};
use few_fmt_image::Fetch;
use few_stream::HeldBytes;

pub(crate) use self::fixed::pictures_on;
pub use chapter::ChapterText;
pub(crate) use package::MAX_PACKAGE_BYTES;

use self::contents::{Fragment, Listed, fragments, from_nav, from_ncx};
use self::package::{Item, Package, read_tree};
use self::xml::{elements, named, resolve, text_of};
use crate::archive::{Archive, Held, ZipError};
use crate::comic::{ComicError, ComicFile, FixedBook};
use crate::shared::{
    CHAPTER_MEMORY, COVER_PAGE_BYTES, FRONT_WEIGHT, MAX_PICTURE_BYTES, Said,
    TEXT_STACK, TEXT_THREAD, cover_href, front_page,
};

/// The most units a book may have, its front included.
pub const MAX_UNITS: usize = 65_535;

/// The most bytes of a part's source read: past it the part says it is too
/// large to show.
pub const MAX_CHAPTER_BYTES: u64 = 8 << 20;

/// The most bytes of parts read when the book opens, to find where its
/// contents lead.
const MAX_SCANNED: u64 = 64 << 20;

/// How many steps of a manifest item's fallbacks are followed to something
/// showable.
const FALLBACKS: usize = 8;

/// Why a part can't be shown, in its place.
const TOO_LARGE_PART: &str = "this chapter is too large to show";
const UNSHOWN: &str = "few can't show this part of the book";
const DAMAGED_PART: &str = "the file is damaged";
const LOCKED_PART: &str = "this book is locked (DRM)";

/// Why a book can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookError {
    /// It is locked with a store's DRM, or its files are encrypted.
    Locked,
    /// Its bytes make no book few can read.
    Damaged,
    /// It has more parts, or a larger archive, than few reads.
    TooLarge,
}

impl fmt::Display for BookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BookError::Locked => "this book is locked (DRM)",
            BookError::Damaged => "the file is damaged",
            BookError::TooLarge => "this book is too large to show",
        })
    }
}

impl std::error::Error for BookError {}

impl From<ComicError> for BookError {
    fn from(e: ComicError) -> BookError {
        match e {
            ComicError::Locked => BookError::Locked,
            ComicError::TooLarge => BookError::TooLarge,
            _ => BookError::Damaged,
        }
    }
}

impl From<ZipError> for BookError {
    fn from(e: ZipError) -> BookError {
        match e {
            ZipError::Locked => BookError::Locked,
            ZipError::TooLarge => BookError::TooLarge,
            ZipError::Damaged | ZipError::Unsupported => BookError::Damaged,
        }
    }
}

/// What a unit of the book shows.
#[derive(Debug)]
enum Part {
    /// few's front: the cover, the title, the authors.
    Front,
    /// A page of the book, at its path, XHTML when its media type says so.
    Page { path: String, xhtml: bool },
    /// A picture standing as a part.
    Picture { path: String },
    /// Something few can't show.
    Unshown,
}

/// An EPUB book read from its bytes held whole: its package read at open, its
/// parts read when asked for (and kept, as [`Units`] keeps them).
pub struct EpubFile {
    /// Its archive, shared with what fetches its pictures when they are
    /// drawn.
    archive: Arc<Archive<Held>>,
    /// Whether its bytes are the file itself, mapped.
    in_place: bool,
    /// How many bytes it is.
    len: u64,
    package: Package,
    parts: Box<[Part]>,
    /// The title each unit's rule shows (none: a plain rule), from its
    /// contents.
    rules: Rules,
    /// Its own contents, when it lists any.
    contents: Option<Arc<[Heading]>>,
    weights: Weights,
    /// Its cover, by its path in the archive.
    cover: Option<String>,
    /// What it is called where it says no title: its file's name.
    name: Box<str>,
    settings: HtmlSettings,
    layer: Units<EpubFile>,
}

impl fmt::Debug for EpubFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EpubFile")
            .field("title", &self.package.title)
            .field("units", &self.parts.len())
            .finish_non_exhaustive()
    }
}

/// An EPUB book as few reads it.
#[derive(Debug)]
pub enum EpubBook {
    /// Its text, part after part.
    Text(Box<EpubFile>),
    /// Its pages, pictures: a comic laid out fixed.
    Pictures(Box<ComicFile>),
}

impl EpubFile {
    /// The book in `bytes` (named `name` where it says no title) as what it
    /// is: a book laid out fixed whose every page is a picture or names one
    /// (a comic, as converters and publishers make them) as its pictures,
    /// each a page, paired as its pages say they sit (see [`ComicFile`]); any
    /// other, those laid out fixed among them, as its text (see
    /// [`EpubFile::open`]).
    ///
    /// # Errors
    /// As [`EpubFile::open`]; [`BookError::Locked`] for a comic's encrypted
    /// picture too.
    pub fn open_book(
        bytes: HeldBytes,
        settings: &HtmlSettings,
        name: &str,
    ) -> Result<EpubBook, BookError> {
        EpubFile::opened(bytes, settings, name, true)
    }

    /// The book in `bytes` (named `name` where it says no title) as its text,
    /// whatever its layout, its parts to be lowered in `settings`' looks: its
    /// archive, its package, its contents and its front read now, its parts
    /// when they are asked for.
    ///
    /// # Errors
    /// [`BookError::Locked`] for a book a store's DRM locks or whose files
    /// are encrypted (obfuscated fonts alone open); [`BookError::TooLarge`]
    /// past the archive's bounds or [`MAX_UNITS`] units;
    /// [`BookError::Damaged`] otherwise (a panic while reading it counts as
    /// damage).
    pub fn open(
        bytes: HeldBytes,
        settings: &HtmlSettings,
        name: &str,
    ) -> Result<EpubFile, BookError> {
        match EpubFile::opened(bytes, settings, name, false)? {
            EpubBook::Text(book) => Ok(*book),
            EpubBook::Pictures(_) => {
                unreachable!("a book is read as pictures only when asked")
            }
        }
    }

    /// The book in `bytes`, as its pictures when `pictures` and it is a comic
    /// laid out fixed, else as its text.
    fn opened(
        bytes: HeldBytes,
        settings: &HtmlSettings,
        name: &str,
        pictures: bool,
    ) -> Result<EpubBook, BookError> {
        let in_place = matches!(bytes, HeldBytes::Mapped(_));
        let len = bytes.len();
        let archive = Archive::open(Held(Arc::new(bytes)))?;
        let settings = settings.clone();
        let book = few_doc::catch_panic(move || {
            let package = package::package(&archive)?;
            if package.spine.len() >= MAX_UNITS {
                return Err(BookError::TooLarge);
            }
            let (listed, landmark) = listed(&archive, &package);
            if pictures
                && let Some(book) = fixed::book(&archive, &package, &listed)
            {
                let book = FixedBook {
                    in_place,
                    len,
                    name: name.to_owned(),
                    ..book
                };
                let comic = ComicFile::of_epub(archive, book)?;
                return Ok(EpubBook::Pictures(Box::new(comic)));
            }
            let said = Read {
                package,
                listed,
                landmark,
                in_place,
                len,
            };
            EpubFile::read(archive, said, settings, name)
                .map(|book| EpubBook::Text(Box::new(book)))
        })
        .unwrap_or(Err(BookError::Damaged))?;
        if let EpubBook::Text(book) = &book {
            // The front is never a placeholder.
            let front =
                book.read_part(0, &|| false).expect("read while wanted");
            book.layer.keep(0, Arc::new(front));
        }
        Ok(book)
    }

    /// The book `archive` holds, as `said` says it, read up to its parts.
    fn read(
        archive: Archive<Held>,
        said: Read,
        settings: HtmlSettings,
        name: &str,
    ) -> Result<EpubFile, BookError> {
        let Read {
            package,
            listed,
            landmark,
            in_place,
            len,
        } = said;
        let (parts, cover) = parts(&archive, &package, landmark.as_deref())?;
        let mut sizes = vec![FRONT_WEIGHT];
        sizes.extend(parts.iter().skip(1).map(|part| match part {
            Part::Page { path, .. } | Part::Picture { path } => {
                archive.find(path).map_or(1, |entry| entry.size().max(1))
            }
            Part::Front | Part::Unshown => 1,
        }));
        let mut sums = Vec::with_capacity(sizes.len() + 1);
        sums.push(0u64);
        for size in sizes {
            let last = *sums.last().expect("the first sum");
            sums.push(last.saturating_add(size));
        }
        let (rules, contents) = contents(&archive, &parts, &listed);
        let layer = Units::new(parts.len() as u32);
        Ok(EpubFile {
            archive: Arc::new(archive),
            in_place,
            len,
            package,
            parts: parts.into_boxed_slice(),
            rules,
            contents,
            weights: Weights::Prefix(sums.into_boxed_slice()),
            cover,
            name: name.into(),
            settings,
            layer,
        })
    }

    /// Unit `u` read: the front lowered from the page few writes, a part
    /// from its source, or why it can't be shown; `None` when given up on
    /// because `unwanted` said yes.
    fn read_part(
        &self,
        u: u32,
        unwanted: &dyn Fn() -> bool,
    ) -> Option<ChapterText> {
        let Some(part) = self.parts.get(u as usize) else {
            return Some(ChapterText::default());
        };
        let read = few_doc::catch_panic(|| match part {
            Part::Front => {
                let title =
                    self.package.title.as_deref().unwrap_or(&self.name);
                let page = front_page(
                    self.cover.as_deref(),
                    title,
                    &self.package.authors,
                );
                let cover = self.cover.as_deref().map(cover_href);
                let xhtml = Parser::Xhtml;
                self.lowered(
                    page.as_bytes(),
                    xhtml,
                    "",
                    u,
                    cover.as_deref(),
                    unwanted,
                )
            }
            Part::Page { path, xhtml } => match self.source(path) {
                Ok(bytes) => {
                    let parser = parser_of(*xhtml, &bytes);
                    self.lowered(&bytes, parser, path, u, None, unwanted)
                }
                Err(reason) => Some(ChapterText::failed_for(reason)),
            },
            Part::Picture { path } => {
                // A page of the picture alone, at the archive's root.
                let name = path.rsplit('/').next().unwrap_or(path);
                let page = front::picture_page(path, name);
                self.lowered(
                    page.as_bytes(),
                    Parser::Xhtml,
                    "",
                    u,
                    None,
                    unwanted,
                )
            }
            Part::Unshown => Some(ChapterText::failed_for(UNSHOWN)),
        });
        read.unwrap_or_else(|_| Some(ChapterText::failed_for(DAMAGED_PART)))
    }

    /// The source of the page at `path`, at most [`MAX_CHAPTER_BYTES`] of it;
    /// else why it can't be shown, in its place.
    fn source(
        &self,
        path: &str,
    ) -> Result<std::borrow::Cow<'_, [u8]>, &'static str> {
        let entry = self.archive.find(path).ok_or(DAMAGED_PART)?;
        self.archive
            .read(entry, MAX_CHAPTER_BYTES)
            .map_err(|e| match e {
                ZipError::TooLarge => TOO_LARGE_PART,
                ZipError::Locked => LOCKED_PART,
                ZipError::Unsupported => UNSHOWN,
                ZipError::Damaged => DAMAGED_PART,
            })
    }

    /// `bytes`, a page at `base` in the archive, lowered as unit `u`'s, its
    /// pictures read from the book (the one `cover` names as the cover);
    /// `None` once `unwanted` says yes.
    fn lowered(
        &self,
        bytes: &[u8],
        parser: Parser,
        base: &str,
        u: u32,
        cover: Option<&str>,
        unwanted: &dyn Fn() -> bool,
    ) -> Option<ChapterText> {
        let files = ChapterFiles {
            archive: &self.archive,
            base,
        };
        let chapter = Chapter {
            bytes,
            parser,
            files: &files,
            tables_from: u << 16,
            cover,
            unwanted,
        };
        match HtmlDocument::lower_chapter(
            chapter,
            &self.settings,
            CHAPTER_MEMORY,
        ) {
            Ok(page) => Some(ChapterText::of(page)),
            Err(_) if unwanted() => None,
            Err(_) => Some(ChapterText::failed_for(TOO_LARGE_PART)),
        }
    }
}

/// What a book's package says, read before its parts are: the package, its
/// contents, the page its landmarks name as the cover's; and how its bytes
/// are held.
struct Read {
    package: Package,
    listed: Vec<Listed>,
    landmark: Option<String>,
    in_place: bool,
    len: u64,
}

/// The book's contents, from its nav, else its NCX; and the page its
/// landmarks name as the cover's.
fn listed<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
    package: &Package,
) -> (Vec<Listed>, Option<String>) {
    let (mut listed, landmark) = match package.with_property("nav") {
        Some(nav) => read_tree(archive, &nav.path)
            .map(|tree| from_nav(&tree, &nav.path))
            .unwrap_or_default(),
        None => (Vec::new(), None),
    };
    if listed.is_empty() {
        let ncx = package
            .toc
            .as_deref()
            .and_then(|id| package.item(id))
            .or_else(|| {
                package
                    .items
                    .iter()
                    .find(|item| item.media == "application/x-dtbncx+xml")
            });
        if let Some(ncx) = ncx {
            listed = read_tree(archive, &ncx.path)
                .map(|tree| from_ncx(&tree, &ncx.path))
                .unwrap_or_default();
        }
    }
    (listed, landmark)
}

/// The book's units, the front first, and its cover: its parts as the spine
/// orders them (linear, then non-linear), the cover page it opens with left
/// out where few shows its cover.
fn parts<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
    package: &Package,
    landmark: Option<&str>,
) -> Result<(Vec<Part>, Option<String>), BookError> {
    let cover_image = package
        .with_property("cover-image")
        .map(|item| item.path.clone())
        .or_else(|| {
            let meta = package.cover_meta.as_deref()?;
            match package.item(meta) {
                Some(item) => Some(item.path.clone()),
                // Some tools write its path.
                None => package
                    .items
                    .iter()
                    .find(|item| {
                        item.path == meta
                            || item.path.ends_with(&format!("/{meta}"))
                    })
                    .map(|item| item.path.clone()),
            }
        });
    let spine: Vec<(&Item, bool)> = package
        .spine
        .iter()
        .filter_map(|itemref| {
            Some((package.item(&itemref.idref)?, itemref.linear))
        })
        .collect();
    let linear = spine.iter().filter(|(_, linear)| *linear);
    let others = spine.iter().filter(|(_, linear)| !*linear);
    let mut order: Vec<&Item> =
        linear.chain(others).map(|(item, _)| *item).collect();
    let mut cover = cover_image;
    if let Some(first) = order.first()
        && let Some(found) =
            cover_page(archive, package, first, landmark, cover.as_deref())
    {
        cover = Some(found);
        order.remove(0);
    }
    let mut parts = vec![Part::Front];
    parts.extend(order.into_iter().map(|item| part_of(package, item)));
    if parts.len() > MAX_UNITS {
        return Err(BookError::TooLarge);
    }
    Ok((parts, cover))
}

/// The book's cover, when `item`, the first in its reading order, is its
/// cover's page and few shows a cover: a page the guide or the landmarks
/// name, or a small one holding one picture and no words; the cover the
/// package names (`cover`), else that one picture.
fn cover_page<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
    package: &Package,
    item: &Item,
    landmark: Option<&str>,
    cover: Option<&str>,
) -> Option<String> {
    let named = package.guide_cover.as_deref() == Some(item.path.as_str())
        || landmark == Some(item.path.as_str());
    let size = archive.find(&item.path)?.size();
    if !is_page(&item.media) || (!named && size > COVER_PAGE_BYTES) {
        return None;
    }
    let tree = read_tree(archive, &item.path).ok();
    // Its pictures, and whether its body says anything.
    let (pictures, words) =
        tree.as_ref().map_or((Vec::new(), true), |tree| {
            let body = named_first(tree, "body");
            let pictures: Vec<String> = elements(tree, body)
                .filter_map(|e| match tree.local_name(e)? {
                    "img" => tree.attr(e, "src"),
                    "image" => tree
                        .attr_in(e, "http://www.w3.org/1999/xlink", "href")
                        .or_else(|| tree.attr(e, "href")),
                    _ => None,
                })
                .filter_map(|href| {
                    resolve(&item.path, href).map(|(path, _)| path)
                })
                .collect();
            let words =
                text_of(tree, body).chars().any(char::is_alphanumeric);
            (pictures, words)
        });
    let looks_like =
        size <= COVER_PAGE_BYTES && !words && pictures.len() == 1;
    if !(named || looks_like) {
        return None;
    }
    let own = (pictures.len() == 1).then(|| pictures[0].clone());
    cover.map(str::to_owned).or(own)
}

/// The first element called `local` of `tree`, else its root.
fn named_first(
    tree: &few_fmt_html::Tree,
    local: &str,
) -> few_fmt_html::NodeId {
    named(tree, tree.document(), local)
        .next()
        .unwrap_or_else(|| tree.document())
}

/// Whether `media` is a page few lowers: XHTML or HTML.
fn is_page(media: &str) -> bool {
    matches!(media, "application/xhtml+xml" | "text/html")
}

/// What `item` shows as a part: a page, or through its fallbacks a page; a
/// picture; else nothing few can show.
fn part_of(package: &Package, item: &Item) -> Part {
    let mut at = item;
    for _ in 0..=FALLBACKS {
        if is_page(&at.media) {
            return Part::Page {
                path: at.path.clone(),
                xhtml: at.media == "application/xhtml+xml",
            };
        }
        match at.fallback.as_deref().and_then(|id| package.item(id)) {
            Some(next) => at = next,
            None => break,
        }
    }
    if item.media.starts_with("image/") {
        Part::Picture {
            path: item.path.clone(),
        }
    } else {
        Part::Unshown
    }
}

/// Each unit's rule's title: none for a plain rule.
type Rules = Box<[Option<Box<str>>]>;

/// Each unit's rule's title, and the book's contents placed in its units:
/// `listed`'s entries leading into its parts (those leading elsewhere
/// dropped), each part's rule titled by the first entry, in the contents' own
/// order, leading to its top (with no fragment, or one before any of the
/// part's text), else plain; each entry at the line of the element its
/// fragment names (the part's top without one, or where the parts read to
/// find them pass [`MAX_SCANNED`]), sorted in reading order. Each part is
/// read once, however many entries lead into it.
fn contents<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
    parts: &[Part],
    listed: &[Listed],
) -> (Rules, Option<Arc<[Heading]>>) {
    let mut units: HashMap<&str, u32> = HashMap::new();
    for (u, part) in parts.iter().enumerate() {
        if let Part::Page { path, .. } | Part::Picture { path } = part {
            units.entry(path.as_str()).or_insert(u as u32);
        }
    }
    let placed: Vec<(u32, &Listed)> = listed
        .iter()
        .filter_map(|entry| Some((*units.get(entry.path.as_str())?, entry)))
        .collect();
    // Where each fragment is, a part read at a time.
    let mut scanned = 0u64;
    let mut found: HashMap<(u32, &str), Fragment> = HashMap::new();
    let mut by_unit: Vec<(u32, &str)> = placed
        .iter()
        .filter_map(|(u, entry)| Some((*u, entry.fragment.as_deref()?)))
        .collect();
    by_unit.sort_unstable();
    for wanted in by_unit.chunk_by(|a, b| a.0 == b.0) {
        let u = wanted[0].0;
        let source = match &parts[u as usize] {
            Part::Page { path, .. } => archive
                .find(path)
                .filter(|entry| {
                    scanned.saturating_add(entry.size()) <= MAX_SCANNED
                })
                .and_then(|entry| {
                    scanned += entry.size();
                    archive.read(entry, MAX_CHAPTER_BYTES).ok()
                }),
            _ => None,
        };
        if let Some(source) = source {
            let wanted: HashSet<&str> =
                wanted.iter().map(|&(_, fragment)| fragment).collect();
            for (fragment, at) in fragments(&source, &wanted) {
                found.insert((u, fragment), at);
            }
        }
    }
    let fragment = |u: u32, entry: &Listed| {
        let fragment = entry.fragment.as_deref()?;
        Some(found.get(&(u, fragment)).copied())
    };
    let mut rules: Vec<Option<Box<str>>> = vec![None; parts.len()];
    for &(u, entry) in &placed {
        // No fragment, or one known to come before the part's text.
        let top =
            fragment(u, entry).is_none_or(|at| at.is_some_and(|at| at.top));
        if top {
            rules[u as usize].get_or_insert_with(|| entry.title.clone());
        }
    }
    let mut headings: Vec<Heading> = placed
        .iter()
        .map(|&(u, entry)| Heading {
            level: entry.level,
            at: HeadingAt::Unit(UnitPlace {
                unit: u,
                y: fragment(u, entry).flatten().map_or(0.0, |at| at.share),
            }),
            title: entry.title.clone(),
        })
        .collect();
    let place = |h: &Heading| match h.at {
        HeadingAt::Unit(place) => (place.unit, place.y),
        HeadingAt::Text(_) => (0, 0.0),
    };
    headings.sort_by(|a, b| {
        let (a, b) = (place(a), place(b));
        a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    let contents = (!headings.is_empty()).then(|| Arc::from(headings));
    (rules.into_boxed_slice(), contents)
}

/// Where a part finds the files it names: in the book, from its own path.
struct ChapterFiles<'a> {
    archive: &'a Arc<Archive<Held>>,
    base: &'a str,
}

impl BookFiles for ChapterFiles<'_> {
    /// The entry `href` names, told now as locked, packed another way or too
    /// large without a byte of it read; its bytes read from the archive each
    /// time they are fetched: a start of them inflated no further, or all of
    /// them, checked.
    fn file(&self, href: &str, most: u64) -> Result<BookFile, String> {
        let gone = || "not in the book".to_owned();
        let (path, _) = resolve(self.base, href).ok_or_else(gone)?;
        let entry = self.archive.find(&path).ok_or_else(gone)?.clone();
        let most = most.min(MAX_PICTURE_BYTES);
        if entry.size() > most {
            return Err(ZipError::TooLarge.to_string());
        }
        self.archive
            .read_start(&entry, 0)
            .map_err(|e| e.to_string())?;
        let archive = Arc::clone(self.archive);
        let len = entry.size();
        let fetch: Fetch = Arc::new(move |first: Option<u64>| {
            let read = match first {
                Some(n) if n < entry.size() => {
                    archive.read_start(&entry, n).map(Arc::from)
                }
                _ => {
                    archive.read(&entry, most).map(|bytes| Arc::from(&*bytes))
                }
            };
            read.map_err(|e| io::Error::other(e.to_string()))
        });
        Ok(BookFile { fetch, len })
    }
}

impl UnitReader for EpubFile {
    type Read = ChapterText;

    fn count(&self) -> u32 {
        self.parts.len() as u32
    }

    fn layer(&self) -> &Units<EpubFile> {
        &self.layer
    }

    /// `few-book-text`, with a stack of 4 MiB.
    fn reading_thread(&self) -> (&'static str, usize) {
        (TEXT_THREAD, TEXT_STACK)
    }

    /// One part after another, each lowered alone.
    fn read_units(
        &self,
        next: &mut dyn FnMut() -> Option<u32>,
        came: &mut dyn FnMut(u32, Option<ChapterText>),
        unwanted: &dyn Fn() -> bool,
    ) {
        while let Some(u) = next() {
            // Asked between the blocks of a part as well.
            let read = if unwanted() {
                None
            } else {
                self.read_part(u, unwanted)
            };
            let given_up = read.is_none();
            came(u, read);
            if given_up {
                return;
            }
        }
    }
}

impl BookReader for EpubFile {
    fn unit(&self) -> Unit {
        Unit::Part
    }

    /// `── TITLE ──`, the contents' title for its file, else a plain `────`;
    /// none for the front.
    fn rule(&self, u: u32) -> Option<String> {
        if u == 0 {
            return None;
        }
        let title = self.rules.get(u as usize).and_then(Option::as_deref);
        Some(crate::shared::rule(title))
    }

    /// No: a rule says the title of the heading under it, which is found
    /// there.
    fn rules_searched(&self) -> bool {
        false
    }

    /// The front has no number: the parts are numbered from 1.
    fn numbered_from(&self) -> u32 {
        1
    }

    /// By the size of each part's source, the front's a kibibyte.
    fn weights(&self) -> &Weights {
        &self.weights
    }

    fn len_bytes(&self) -> u64 {
        self.len
    }

    /// Its format and version, title, authors, language, publisher and series
    /// where it says them, and its parts.
    fn facts(&self) -> Vec<(&'static str, String)> {
        let package = &self.package;
        let format = match package.version.as_str() {
            "" => "EPUB".to_owned(),
            version => format!("EPUB {version}"),
        };
        Said {
            format,
            title: package.title.as_deref(),
            authors: &package.authors,
            language: package.language.as_deref(),
            publisher: package.publisher.as_deref(),
            series: (package.series.as_ref())
                .map(|(series, place)| (&**series, place.as_deref())),
            parts: self.parts.len() - 1,
            in_place: self.in_place,
        }
        .facts()
    }

    fn title(&self) -> Option<String> {
        self.package.title.as_deref().map(str::to_owned)
    }

    /// Its nav's or NCX's entries, placed in its parts.
    fn contents(&self) -> Option<Arc<[Heading]>> {
        self.contents.clone()
    }

    /// Yes: its parts hold pictures and framed tables.
    fn rendered_units(&self) -> bool {
        true
    }
}

/// What reads a part: XML's parser for XHTML, by its media type or its first
/// bytes.
fn parser_of(xhtml: bool, bytes: &[u8]) -> Parser {
    if xhtml || xhtml_root(&bytes[..bytes.len().min(1024)]) {
        Parser::Xhtml
    } else {
        Parser::Html
    }
}
