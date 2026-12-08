//! MOBI books: a Palm database whose records hold a text (MOBI 6's HTML, or
//! KF8's XHTML in an AZW3, or both in a `.mobi`), packed record by record,
//! its pictures, and indexes of its contents. Read as one continuous text:
//! few's front (the cover, the title, the authors), then each part.
//!
//! When the book opens, its headers are read (a locked book is refused before
//! any text is read: record 0's, and a KF8 text's beside it), then the text
//! it shows (KF8 when it has it, else MOBI 6, and MOBI 6 too when the KF8
//! text's tables can't be read) once, a record and a part at a time: where
//! each record's text starts is counted, KF8's parts are rebuilt from their
//! skeletons and fragments ([`kf8`]) or MOBI 6's text cut at its page breaks,
//! and each part is made ready ([`markup`]) to find its first text, its
//! weight and where the entries of the book's contents lead in it, then let
//! go of. A part is read again, and lowered as a page is, when it is first
//! shown. A KF8 book laid out fixed whose every part is a page of pictures is
//! a comic instead ([`comic`]).

mod comic;
mod detect;
mod format;
mod header;
mod huff;
mod index;
mod kf8;
mod markup;
mod palmdoc;
mod pdb;
mod text;

use std::fmt;
use std::io;
use std::ops::Range;
use std::sync::Arc;

use encoding_rs::Encoding;
use few_doc::book::{
    BookReader, ReadUnit, Unit, UnitPlace, UnitReader, Units, Weights, titled,
};
use few_doc::{Heading, HeadingAt};
use few_fmt_html::{
    BookFile, BookFiles, Chapter, HtmlDocument, HtmlSettings, Parser,
};
use few_fmt_image::Fetch;
use few_stream::HeldBytes;

use self::comic::Pictures;
use self::header::{Header, begun, exth};
use self::index::{Index, Past};
use self::kf8::Kf8;
use self::markup::{Markup, Prepared, Target, prepared};
use self::pdb::Pdb;
use self::text::{Reading, TextRecords};
use crate::comic::{ComicFile, FixedBook};
use crate::epub::{BookError, ChapterText, MAX_CHAPTER_BYTES, MAX_UNITS};
use crate::shared::{
    CHAPTER_MEMORY, COVER_PAGE_BYTES, FRONT_WEIGHT, LineStart, MAX_CONTENTS,
    MAX_PICTURE_BYTES, Said, TEXT_STACK, TEXT_THREAD, cover_href, first_text,
    front_page, line_share,
};

pub use detect::is_mobi;
pub(crate) use detect::may_be_mobi;
pub use format::{MobiDocument, MobiFormat};
pub use text::MAX_TEXT_BYTES;

/// The most bytes of a MOBI 6 section a part holds: past it, the section is
/// cut at a paragraph's start.
const MAX_SECTION: u32 = MAX_CHAPTER_BYTES as u32;

/// The deepest level a heading has.
const DEEPEST: u8 = 6;

/// The most bytes of contents entries' strings their titles are read from,
/// all of them together (each one at most 4 KiB): entries past them are left
/// out.
const MOST_TITLES: usize = 4 << 20;

/// What starts a MOBI 6 page break, and the most bytes its tag may run to.
const PAGE_BREAK: &[u8] = b"<mbp:pagebreak";
const MOST_BREAK: usize = 4 << 10;

/// Why a part can't be shown, in its place.
const TOO_LARGE_PART: &str = "this chapter is too large to show";
const DAMAGED_PART: &str = "the file is damaged";

/// What a unit of the book shows.
#[derive(Debug)]
enum Part {
    /// few's front: the cover, the title, the authors.
    Front,
    /// A MOBI 6 section between page breaks, or a piece of one too large: its
    /// bytes of the text.
    Section { range: Range<u32> },
    /// A KF8 part: its skeleton, among the text's, and why it can't be read
    /// when the book's opening found it can't.
    Kf8 {
        part: u32,
        failed: Option<&'static str>,
    },
}

/// Each unit's rule's title: none for a plain rule.
type Rules = Box<[Option<Box<str>>]>;

/// What the book says of itself.
#[derive(Debug, Default)]
struct Meta {
    title: Option<Box<str>>,
    authors: Vec<Box<str>>,
    language: Option<Box<str>>,
    publisher: Option<Box<str>>,
}

/// An entry of the book's contents, in its index's order.
#[derive(Debug)]
struct Listed {
    /// Where it leads: a byte of the text (MOBI 6), or of a fragment (KF8).
    to: Target,
    /// 1 for the top level, at most 6.
    level: u8,
    title: Box<str>,
}

/// Where an entry of the contents leads in the parts: its unit, the share of
/// the part before its line, and whether it leads to the part's top (before
/// any of its text).
#[derive(Clone, Copy, Debug)]
struct Placed {
    unit: u32,
    y: f32,
    top: bool,
}

/// A MOBI book read from its bytes held whole: its headers and its parts
/// found at open, its parts read when asked for (and kept, as [`Units`] keeps
/// them).
pub struct MobiFile {
    /// Its bytes, shared with what fetches its pictures when they are drawn.
    held: Arc<HeldBytes>,
    pdb: Arc<Pdb>,
    text: Arc<TextRecords>,
    /// A KF8 text's tables, when that is the text shown.
    kf8: Option<Arc<Kf8>>,
    markup: Markup,
    /// What its text is in.
    encoding: &'static Encoding,
    /// The record of its first picture: picture `N` is the `N`-th record from
    /// it.
    first_image: Option<u32>,
    parts: Box<[Part]>,
    /// The title each unit's rule shows (none: a plain rule), from its
    /// contents.
    rules: Rules,
    contents: Option<Arc<[Heading]>>,
    weights: Weights,
    meta: Meta,
    /// Its cover, by the picture's number.
    cover: Option<u32>,
    /// Whether its bytes are the file itself, mapped.
    in_place: bool,
    /// How many bytes it is.
    len: u64,
    /// What it is called where it says no title: its file's name.
    name: Box<str>,
    settings: HtmlSettings,
    layer: Units<MobiFile>,
}

impl fmt::Debug for MobiFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MobiFile")
            .field("title", &self.meta.title)
            .field("units", &self.parts.len())
            .finish_non_exhaustive()
    }
}

/// A MOBI book as few reads it.
#[derive(Debug)]
pub enum MobiBook {
    /// Its text, part after part.
    Text(Box<MobiFile>),
    /// Its pages, pictures: a comic laid out fixed.
    Pictures(Box<ComicFile>),
}

impl MobiFile {
    /// The book in `bytes` (named `name` where it says no title) as what it
    /// is: a KF8 book laid out fixed whose every part is a page of pictures
    /// as its pictures, each a page, paired by their shapes (see
    /// [`ComicFile`]); any other, those laid out fixed among them, as its
    /// text (see [`MobiFile::open`]).
    ///
    /// # Errors
    /// As [`MobiFile::open`].
    pub fn open_book(
        bytes: HeldBytes,
        settings: &HtmlSettings,
        name: &str,
    ) -> Result<MobiBook, BookError> {
        MobiFile::opened(bytes, settings, name, true)
    }

    /// The book in `bytes` (named `name` where it says no title) as its text,
    /// whatever its layout, its parts to be lowered in `settings`' looks: its
    /// headers, its contents and its front read now, and the text it shows
    /// once to find its parts (its KF8 text when it has one, else, or when
    /// that can't be read, its MOBI 6 text); its parts read when they are
    /// asked for.
    ///
    /// # Errors
    /// [`BookError::Locked`] for a book whose text is encrypted, either text
    /// of a file holding both (nothing of it is read);
    /// [`BookError::TooLarge`] for one whose headers say more than
    /// [`MAX_TEXT_BYTES`] of text; [`BookError::Damaged`] otherwise (a panic
    /// while reading it counts as damage).
    pub fn open(
        bytes: HeldBytes,
        settings: &HtmlSettings,
        name: &str,
    ) -> Result<MobiFile, BookError> {
        match MobiFile::opened(bytes, settings, name, false)? {
            MobiBook::Text(book) => Ok(*book),
            MobiBook::Pictures(_) => {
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
    ) -> Result<MobiBook, BookError> {
        let in_place = matches!(bytes, HeldBytes::Mapped(_));
        let len = bytes.len();
        let held = Arc::new(bytes);
        let settings = settings.clone();
        let read = (in_place, len, pictures);
        let book = few_doc::catch_panic(move || {
            MobiFile::read(held, read, settings, name)
        })
        .unwrap_or(Err(BookError::Damaged))?;
        if let MobiBook::Text(book) = &book {
            // The front is never a placeholder.
            let front =
                book.read_part(0, &|| false).expect("read while wanted");
            book.layer.keep(0, Arc::new(front));
        }
        Ok(book)
    }

    /// The book `held` holds, read up to its parts; a comic when `pictures`
    /// and it is one.
    fn read(
        held: Arc<HeldBytes>,
        (in_place, len, pictures): (bool, u64, bool),
        settings: HtmlSettings,
        name: &str,
    ) -> Result<MobiBook, BookError> {
        let bytes = held.bytes();
        let pdb = Pdb::open(bytes)?;
        let header =
            Header::read(pdb.record(bytes, 0).ok_or(BookError::Damaged)?)?;
        // The KF8 text: record 0's own, else the one EXTH 121 names beside
        // MOBI 6 text.
        let kf8_at = if header.version >= 8 {
            Some(0)
        } else {
            (header.exth.number(exth::KF8))
                .map(|at| at as usize)
                .filter(|&at| at > 0 && at < pdb.len())
        };
        let beside = (kf8_at.filter(|&at| at > 0))
            .and_then(|at| Header::read(pdb.record(bytes, at)?).ok());
        let headers = || std::iter::once(&header).chain(&beside);
        if headers().any(|h| h.encryption != 0) {
            return Err(BookError::Locked);
        }
        // A KF8 text laid out fixed may be a comic: its parts' pictures are
        // looked for.
        let fixed = pictures && headers().any(Header::fixed_layout);
        let cover = cover_of(&pdb, &header, bytes);
        let has_cover = cover.is_some();
        let kf8 = match kf8_at {
            Some(0) => {
                Some(Shown::kf8(bytes, &pdb, &header, 0, (has_cover, fixed)))
            }
            Some(at) => (beside.as_ref())
                .map(|h| Shown::kf8(bytes, &pdb, h, at, (has_cover, fixed))),
            None => None,
        };
        // A KF8 text that can't be read gives way to the MOBI 6 text beside
        // it.
        let shown = match kf8 {
            Some(Ok(shown)) => shown,
            Some(Err(e)) if header.version >= 8 => return Err(e),
            _ => Shown::mobi6(bytes, &pdb, &header, cover.is_some())?,
        };
        let Shown {
            text,
            kf8,
            markup,
            encoding,
            listed,
            opened,
            pictured,
        } = shown;
        let meta = meta_of(&header, bytes);
        if let (Some(pages), Some(kf8), Some(first_image)) =
            (pictured, &kf8, header.first_image)
        {
            let right_to_left = headers().any(Header::right_to_left);
            let made = comic::book(
                &pdb,
                first_image,
                &pages,
                (kf8, &listed),
                &meta,
                right_to_left,
            );
            if let Some((book, files)) = made {
                let book = FixedBook {
                    in_place,
                    len,
                    name: name.to_owned(),
                    ..book
                };
                let records = comic::Records::new(Arc::clone(&held), files);
                let comic =
                    ComicFile::of_book(Box::new(records), book, "MOBI")?;
                return Ok(MobiBook::Pictures(Box::new(comic)));
            }
        }
        let parts = opened.parts;
        let mut sums = Vec::with_capacity(parts.len() + 1);
        sums.push(0u64);
        let mut last = 0;
        for weight in &opened.weights {
            last += weight;
            sums.push(last);
        }
        let (rules, contents) =
            contents(parts.len(), &listed, &opened.placed, &opened.pieces);
        let layer = Units::new(parts.len() as u32);
        Ok(MobiBook::Text(Box::new(MobiFile {
            held: Arc::clone(&held),
            pdb: Arc::new(pdb),
            text: Arc::new(text),
            kf8: kf8.map(Arc::new),
            markup,
            encoding,
            first_image: header.first_image,
            parts: parts.into_boxed_slice(),
            rules,
            contents,
            weights: Weights::Prefix(sums.into_boxed_slice()),
            meta,
            cover,
            in_place,
            len,
            name: name.into(),
            settings,
            layer,
        })))
    }

    /// Unit `u` read: the front lowered from the page few writes, a part
    /// from its text, or why it can't be shown; `None` when given up on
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
                let title = self.meta.title.as_deref().unwrap_or(&self.name);
                let cover = self.cover.map(|n| format!("embed/{n}"));
                let page =
                    front_page(cover.as_deref(), title, &self.meta.authors);
                let cover = cover.as_deref().map(cover_href);
                let page = page.as_bytes();
                self.lowered(
                    page,
                    Parser::Xhtml,
                    u,
                    cover.as_deref(),
                    unwanted,
                )
            }
            Part::Section { range } => {
                if range.len() > MAX_CHAPTER_BYTES as usize {
                    return Some(ChapterText::failed_for(TOO_LARGE_PART));
                }
                let mut source = Vec::new();
                let bytes = self.held.bytes();
                if self
                    .text
                    .text(bytes, &self.pdb, range.clone(), &mut source)
                    .is_err()
                {
                    return Some(ChapterText::failed_for(DAMAGED_PART));
                }
                let made = prepared(
                    &source,
                    self.markup,
                    self.encoding,
                    &within(range.clone()),
                    &[],
                );
                drop(source);
                self.lowered(&made.bytes, Parser::Html, u, None, unwanted)
            }
            Part::Kf8 {
                failed: Some(reason),
                ..
            } => Some(ChapterText::failed_for(reason)),
            Part::Kf8 { part, failed: None } => match self.kf8_part(*part) {
                Ok(made) => self.lowered(
                    &made.bytes,
                    Parser::Xhtml,
                    u,
                    None,
                    unwanted,
                ),
                Err(reason) => Some(ChapterText::failed_for(reason)),
            },
        });
        read.unwrap_or_else(|_| Some(ChapterText::failed_for(DAMAGED_PART)))
    }

    /// KF8 part `part` rebuilt and made ready to lower; else why it can't be
    /// shown.
    fn kf8_part(&self, part: u32) -> Result<Prepared, &'static str> {
        let kf8 = self.kf8.as_ref().ok_or(DAMAGED_PART)?;
        let range = kf8.range(part as usize).ok_or(DAMAGED_PART)?;
        if range.end - range.start > MAX_CHAPTER_BYTES {
            return Err(TOO_LARGE_PART);
        }
        if range.end > u64::from(kf8.flow0_end(self.text.len())) {
            return Err(DAMAGED_PART);
        }
        let mut source = Vec::new();
        let range = range.start as u32..range.end as u32;
        (self
            .text
            .text(self.held.bytes(), &self.pdb, range, &mut source))
        .map_err(|_| DAMAGED_PART)?;
        let rebuilt =
            kf8.part(part as usize, &source).map_err(|_| DAMAGED_PART)?;
        drop(source);
        Ok(prepared(
            &rebuilt,
            Markup::Kf8,
            self.encoding,
            &leading_into(kf8, part),
            &[],
        ))
    }

    /// `bytes`, a page, lowered as unit `u`'s, its pictures read from the
    /// book (the one `cover` names as the cover); `None` once `unwanted` says
    /// yes.
    fn lowered(
        &self,
        bytes: &[u8],
        parser: Parser,
        u: u32,
        cover: Option<&str>,
        unwanted: &dyn Fn() -> bool,
    ) -> Option<ChapterText> {
        let files = MobiFiles {
            held: &self.held,
            pdb: &self.pdb,
            first_image: self.first_image,
            text: &self.text,
            kf8: self.kf8.as_deref(),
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

/// Where a link of a MOBI 6 section of `range` leads in it: a byte of the
/// section.
fn within(range: Range<u32>) -> impl Fn(Target) -> Option<u32> {
    move |target| match target {
        Target::Byte(at) if range.contains(&at) => Some(at - range.start),
        Target::Byte(_) | Target::Pos { .. } => None,
    }
}

/// Where a link of KF8 part `part` leads in it: a byte of the part as
/// rebuilt.
fn leading_into(kf8: &Kf8, part: u32) -> impl Fn(Target) -> Option<u32> + '_ {
    move |target| match target {
        Target::Pos { fragment, offset } => (kf8.target(fragment, offset))
            .filter(|&(p, _)| p == part)
            .map(|(_, at)| at),
        Target::Byte(_) => None,
    }
}

/// The entries of the contents index whose header is record `first`: each
/// one's target (a byte of the text for MOBI 6, of a fragment for KF8), level
/// and title, in the index's order; none when the index can't be read.
fn listed(
    bytes: &[u8],
    pdb: &Pdb,
    first: usize,
    encoding: &'static Encoding,
    markup: Markup,
) -> Vec<Listed> {
    let Ok(index) = Index::read(bytes, pdb, first, MAX_CONTENTS, Past::Stop)
    else {
        return Vec::new();
    };
    let mut listed = Vec::new();
    let mut read = 0;
    for n in 0..index.len() {
        if listed.len() >= MAX_CONTENTS || read >= MOST_TITLES {
            break;
        }
        let tag = |t| index.tag(n, t);
        let to = match markup {
            Markup::Mobi6 => {
                tag(1).and_then(|v| v.first().copied()).map(Target::Byte)
            }
            Markup::Kf8 => tag(6).and_then(|v| match v {
                &[fragment, offset, ..] => {
                    Some(Target::Pos { fragment, offset })
                }
                _ => None,
            }),
        };
        let title = (tag(3).and_then(|v| v.first().copied()))
            .and_then(|offset| index.text(offset))
            .map(|text| {
                let text = begun(text, encoding);
                read += text.len();
                titled(&encoding.decode_without_bom_handling(text).0)
            });
        let depth = tag(4).and_then(|v| v.first().copied()).unwrap_or(0);
        if let (Some(to), Some(title)) = (to, title)
            && !title.is_empty()
        {
            let level = u8::try_from(depth.saturating_add(1))
                .map_or(DEEPEST, |l| l.min(DEEPEST));
            listed.push(Listed { to, level, title });
        }
    }
    listed
}

/// The book's cover, by its picture's number: EXTH 201's, counted from the
/// first picture's record, else EXTH 129's `kindle:embed` when the record it
/// names starts as a JPEG, PNG or GIF does (kindlegen's books name the record
/// after the cover's, which holds none); when that record is in the book.
fn cover_of(pdb: &Pdb, header: &Header, bytes: &[u8]) -> Option<u32> {
    let first = header.first_image?;
    let record = |number: u32| first.checked_add(number.checked_sub(1)?);
    let number = (header
        .exth
        .number(exth::COVER)
        .and_then(|offset| offset.checked_add(1)))
    .or_else(|| {
        let named = header.exth.text(exth::KF8_COVER, header.encoding)?;
        let number =
            markup::kindle_number(named.as_bytes(), b"kindle:embed:")?;
        let held = pdb.record(bytes, record(number)? as usize)?;
        is_picture(held).then_some(number)
    })
    .filter(|&n| n > 0)?;
    ((record(number)? as usize) < pdb.len()).then_some(number)
}

/// Whether `held` starts as a JPEG, a PNG or a GIF does.
fn is_picture(held: &[u8]) -> bool {
    const SIGNATURES: [&[u8]; 3] =
        [b"\xFF\xD8\xFF", b"\x89PNG\r\n\x1A\n", b"GIF8"];
    SIGNATURES
        .iter()
        .any(|signature| held.starts_with(signature))
}

/// What the book says of itself: its title (EXTH 503, else the header's full
/// name, else the database's name with its underscores as spaces), its
/// authors, language and publisher.
fn meta_of(header: &Header, bytes: &[u8]) -> Meta {
    let encoding = header.encoding;
    let read = |raw: &[u8]| {
        let said = titled(&encoding.decode_without_bom_handling(raw).0);
        (!said.is_empty()).then_some(said)
    };
    let title = (header.exth.text(exth::TITLE, encoding).map(Into::into))
        .or_else(|| read(&header.full_name))
        .or_else(|| {
            let name: Vec<u8> = pdb::name(bytes)
                .iter()
                .map(|&b| if b == b'_' { b' ' } else { b })
                .collect();
            read(&name)
        });
    Meta {
        title,
        authors: header.exth.texts(exth::AUTHOR, encoding),
        language: header.exth.text(exth::LANGUAGE, encoding).map(Into::into),
        publisher: header
            .exth
            .text(exth::PUBLISHER, encoding)
            .map(Into::into),
    }
}

/// Each unit's rule's title, and the book's contents placed in its parts:
/// each part's rule titled by the first entry, in the contents' own order,
/// leading to its top (none for a piece of a section after its first), else
/// plain; each entry at its place, in reading order.
fn contents(
    units: usize,
    listed: &[Listed],
    placed: &[Option<Placed>],
    pieces: &[bool],
) -> (Rules, Option<Arc<[Heading]>>) {
    let mut rules: Vec<Option<Box<str>>> = vec![None; units];
    let mut headings = Vec::new();
    for (entry, place) in listed.iter().zip(placed) {
        let Some(place) = place else {
            continue;
        };
        let u = place.unit as usize;
        if place.top && !pieces.get(u).copied().unwrap_or(false) {
            rules[u].get_or_insert_with(|| entry.title.clone());
        }
        headings.push(Heading {
            level: entry.level,
            at: HeadingAt::Unit(UnitPlace {
                unit: place.unit,
                y: place.y,
            }),
            title: entry.title.clone(),
        });
    }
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

/// The text a book shows, read up to its parts: its records, its KF8 tables,
/// its markup and encoding, its contents' entries, and what the open pass
/// found.
struct Shown {
    text: TextRecords,
    kf8: Option<Kf8>,
    markup: Markup,
    encoding: &'static Encoding,
    listed: Vec<Listed>,
    opened: Opened,
    /// A KF8 text laid out fixed whose every part is a page of pictures: each
    /// part's.
    pictured: Option<Vec<Pictures>>,
}

impl Shown {
    /// The KF8 text whose record 0, saying `header`, is record `base` of
    /// `pdb` (the file `bytes`); its first part left out when it is a cover's
    /// page and the book `has_cover`; each part's pictures looked for when it
    /// is laid out `fixed`.
    ///
    /// # Errors
    /// As [`TextRecords::new`] and [`Kf8::read`] say, or for a record that
    /// can't be unpacked; [`BookError::Damaged`] for a header that isn't
    /// KF8's.
    fn kf8(
        bytes: &[u8],
        pdb: &Pdb,
        header: &Header,
        base: usize,
        (has_cover, fixed): (bool, bool),
    ) -> Result<Shown, BookError> {
        let fields = header.kf8.ok_or(BookError::Damaged)?;
        let mut text = TextRecords::new(bytes, pdb, header, base)?;
        let kf8 = Kf8::read(bytes, pdb, base, &fields)?;
        let encoding = header.encoding;
        let listed = (header.ncx)
            .map(|ncx| {
                listed(bytes, pdb, base + ncx as usize, encoding, Markup::Kf8)
            })
            .unwrap_or_default();
        let mut pictured = fixed.then(|| vec![Pictures::new(); kf8.len()]);
        let read = (&text, bytes, pdb);
        let mut opened = Opened::parts(
            &kf8,
            read,
            encoding,
            &listed,
            has_cover,
            &mut pictured,
        )?;
        text.counted(std::mem::take(&mut opened.starts));
        Ok(Shown {
            text,
            kf8: Some(kf8),
            markup: Markup::Kf8,
            encoding,
            listed,
            opened,
            pictured: pictured
                .filter(|parts| parts.iter().all(|part| !part.is_empty())),
        })
    }

    /// The MOBI 6 text whose record 0, saying `header`, is the file's first;
    /// its first section left out when it is a cover's page and the book
    /// `has_cover`.
    ///
    /// # Errors
    /// As [`TextRecords::new`] says, or for a record that can't be unpacked.
    fn mobi6(
        bytes: &[u8],
        pdb: &Pdb,
        header: &Header,
        has_cover: bool,
    ) -> Result<Shown, BookError> {
        let mut text = TextRecords::new(bytes, pdb, header, 0)?;
        let encoding = header.encoding;
        let listed = (header.ncx)
            .map(|ncx| {
                listed(bytes, pdb, ncx as usize, encoding, Markup::Mobi6)
            })
            .unwrap_or_default();
        let mut opened = Opened::sections(
            &text, bytes, pdb, encoding, &listed, has_cover,
        )?;
        text.counted(std::mem::take(&mut opened.starts));
        Ok(Shown {
            text,
            kf8: None,
            markup: Markup::Mobi6,
            encoding,
            listed,
            opened,
            pictured: None,
        })
    }
}

/// What the open pass found: the units, each one's weight, whether each is a
/// later piece of a section, where each entry of the contents leads, and
/// where each record's text starts.
struct Opened {
    parts: Vec<Part>,
    weights: Vec<u64>,
    pieces: Vec<bool>,
    placed: Vec<Option<Placed>>,
    starts: Vec<u32>,
}

/// What a KF8 part held when the open pass made it ready: its weight, whether
/// it is a cover's page, and each entry leading into it (its place in the
/// contents, `y`, and whether it leads to the part's top).
struct Took {
    weight: u64,
    cover_page: bool,
    places: Vec<(usize, f32, bool)>,
}

/// A part found by the open pass, made ready once to learn what it holds.
struct Found<'a> {
    range: Range<u32>,
    /// Whether it is a piece of a section after its first.
    piece: bool,
    /// The entries of the contents leading into it: their indexes in the
    /// contents, and the bytes of the part they lead to.
    entries: &'a [(usize, u32)],
}

impl Opened {
    /// The MOBI 6 text of `records`: cut at its page breaks (and a section
    /// too large at a paragraph's start), each section made ready once and
    /// let go of, the empty ones left out, and the first left out when it is
    /// a cover's page and the book `has_cover`.
    fn sections(
        records: &TextRecords,
        bytes: &[u8],
        pdb: &Pdb,
        encoding: &'static Encoding,
        listed: &[Listed],
        has_cover: bool,
    ) -> Result<Opened, BookError> {
        // The entries in the order of the bytes they lead to.
        let mut targets: Vec<(usize, u32)> = (listed.iter().enumerate())
            .filter_map(|(n, entry)| match entry.to {
                Target::Byte(at) => Some((n, at)),
                Target::Pos { .. } => None,
            })
            .collect();
        targets.sort_by_key(|&(_, at)| at);
        let mut opened = Opened {
            parts: vec![Part::Front],
            weights: vec![FRONT_WEIGHT],
            pieces: vec![false],
            placed: vec![None; listed.len()],
            starts: Vec::new(),
        };
        let mut reading = records.reading(bytes, pdb);
        let mut start = 0u32;
        let mut scan = 0u32;
        let mut first = true;
        let mut piece = false;
        let mut next = 0;
        let mut found =
            |reading: &Reading<'_>, range: Range<u32>, piece: bool| {
                let begin = next;
                while next < targets.len() && targets[next].1 < range.end {
                    next += 1;
                }
                let entries = &targets[begin..next];
                let found = Found {
                    range,
                    piece,
                    entries,
                };
                opened.take(
                    reading,
                    &found,
                    encoding,
                    std::mem::take(&mut first) && has_cover,
                );
            };
        loop {
            let end = reading.end();
            match page_break(reading.bytes(scan..end)) {
                Search::Found(after) => {
                    let after = scan + after;
                    found(&reading, start..after, std::mem::take(&mut piece));
                    reading.forget_before(after);
                    start = after;
                    scan = after;
                    continue;
                }
                Search::Partial(at) => scan += at,
                Search::None => scan = end,
            }
            if end - start > MAX_SECTION {
                let cut = start
                    + paragraph_cut(
                        reading.bytes(start..start + MAX_SECTION),
                    );
                found(
                    &reading,
                    start..cut,
                    std::mem::replace(&mut piece, true),
                );
                reading.forget_before(cut);
                start = cut;
                scan = scan.max(cut);
                continue;
            }
            if !reading.more()? {
                let end = reading.end();
                if start < end {
                    found(&reading, start..end, piece);
                }
                break;
            }
        }
        opened.starts = reading.finish()?;
        Ok(opened)
    }

    /// The KF8 text of `records`, its parts as `kf8`'s tables say: each
    /// rebuilt and made ready once, in the order of their bytes, and let go
    /// of; the first left out when it is a cover's page and the book
    /// `has_cover` (with the entries leading into it). A part too large, past
    /// flow 0, starting before the end of the part before it (a book's parts
    /// follow one another) or that can't be rebuilt stays, saying why when it
    /// is read. So no byte of the text is rebuilt twice, and all rebuilt at
    /// most [`MAX_TEXT_BYTES`].
    ///
    /// While `pictured` holds each part's pictures (a book laid out fixed),
    /// each part rebuilt has its page's pictures found too, until one names
    /// none: then it is `None`, the book no comic.
    fn parts(
        kf8: &Kf8,
        (records, bytes, pdb): (&TextRecords, &[u8], &Pdb),
        encoding: &'static Encoding,
        listed: &[Listed],
        has_cover: bool,
        pictured: &mut Option<Vec<Pictures>>,
    ) -> Result<Opened, BookError> {
        // Each entry's part and byte, in their order.
        let mut targets: Vec<(u32, u32, usize)> = (listed.iter().enumerate())
            .filter_map(|(n, entry)| match entry.to {
                Target::Pos { fragment, offset } => {
                    let (part, at) = kf8.target(fragment, offset)?;
                    Some((part, at, n))
                }
                Target::Byte(_) => None,
            })
            .collect();
        targets.sort_unstable();
        let mut order: Vec<usize> = (0..kf8.len()).collect();
        order.sort_by_key(|&u| {
            kf8.range(u).map_or(u64::MAX, |range| range.start)
        });
        // What each part held: its weight, whether it is a cover's page, its
        // entries' places.
        // A part that can't be read now says why when it is asked for: past
        // flow 0, past the text, overlapping the part before it, or with
        // fragments going outside it.
        let mut took: Vec<Result<Took, &'static str>> =
            (0..kf8.len()).map(|_| Err(DAMAGED_PART)).collect();
        let flow0 = u64::from(kf8.flow0_end(u32::MAX));
        let mut reading = records.reading(bytes, pdb);
        // Where the part before ends, and what is left to rebuild.
        let mut before = 0;
        let mut left = MAX_TEXT_BYTES;
        for &u in &order {
            let Some(range) = kf8.range(u) else {
                continue;
            };
            let len = range.end - range.start;
            if len > MAX_CHAPTER_BYTES {
                took[u] = Err(TOO_LARGE_PART);
                continue;
            }
            if range.end > flow0 || range.start < before || len > left {
                continue;
            }
            before = range.end;
            left -= len;
            let range = range.start as u32..range.end as u32;
            if !reading.reach(range.clone())? {
                continue;
            }
            let Ok(rebuilt) = kf8.part(u, reading.bytes(range)) else {
                continue;
            };
            if let Some(pages) = pictured {
                let found = comic::pictures_of(&rebuilt);
                if found.is_empty() {
                    *pictured = None;
                } else {
                    pages[u] = found;
                }
            }
            let first = targets.partition_point(|t| (t.0 as usize) < u);
            let last = targets.partition_point(|t| (t.0 as usize) <= u);
            let entries = &targets[first..last];
            let wanted: Vec<u32> = entries.iter().map(|t| t.1).collect();
            let links = leading_into(kf8, u as u32);
            let made =
                prepared(&rebuilt, Markup::Kf8, encoding, &links, &wanted);
            let text = first_text(&made.bytes);
            let says_nothing = text >= made.bytes.len();
            let mut line = LineStart::default();
            let places = (entries.iter().zip(&made.places))
                .map(|(t, &place)| {
                    let y =
                        line_share(&made.bytes, place as usize, &mut line);
                    (t.2, y, (place as usize) < text)
                })
                .collect();
            took[u] = Ok(Took {
                weight: made.bytes.len().max(1) as u64,
                cover_page: u == 0
                    && has_cover
                    && is_cover_page(&made, says_nothing, rebuilt.len()),
                places,
            });
        }
        let mut opened = Opened {
            parts: vec![Part::Front],
            weights: vec![FRONT_WEIGHT],
            pieces: vec![false],
            placed: vec![None; listed.len()],
            starts: reading.finish()?,
        };
        for (u, took) in took.into_iter().enumerate() {
            if took.as_ref().is_ok_and(|t| t.cover_page) {
                continue;
            }
            let unit = opened.parts.len() as u32;
            let part = u as u32;
            opened.pieces.push(false);
            let took = match took {
                Ok(took) => took,
                Err(reason) => {
                    let failed = Some(reason);
                    opened.parts.push(Part::Kf8 { part, failed });
                    opened.weights.push(1);
                    continue;
                }
            };
            opened.parts.push(Part::Kf8 { part, failed: None });
            opened.weights.push(took.weight);
            for (n, y, top) in took.places {
                opened.placed[n] = Some(Placed { unit, y, top });
            }
        }
        Ok(opened)
    }

    /// Takes in `found`, a part of the text held by `reading`: made ready to
    /// find its first text, its weight and its entries' places; left out when
    /// it shows nothing, or when it is the book's first and a cover's page
    /// (`cover_page`, when the book has a cover).
    fn take(
        &mut self,
        reading: &Reading<'_>,
        found: &Found<'_>,
        encoding: &'static Encoding,
        cover_page: bool,
    ) {
        let range = found.range.clone();
        let wanted: Vec<u32> = found
            .entries
            .iter()
            .map(|&(_, at)| at - range.start)
            .collect();
        let source = reading.bytes(range.clone());
        let made = prepared(
            source,
            Markup::Mobi6,
            encoding,
            &within(range.clone()),
            &wanted,
        );
        let text = first_text(&made.bytes);
        let says_nothing = text >= made.bytes.len();
        if says_nothing && made.pictures == 0 {
            return;
        }
        if cover_page && is_cover_page(&made, says_nothing, source.len()) {
            return;
        }
        if self.parts.len() >= MAX_UNITS {
            // Past the most units, a part joins the last.
            if let Some(Part::Section { range: last }) = self.parts.last_mut()
            {
                last.end = range.end;
            }
            if let Some(weight) = self.weights.last_mut() {
                *weight += made.bytes.len() as u64;
            }
            return;
        }
        let unit = self.parts.len() as u32;
        let mut line = LineStart::default();
        for (&(n, _), &place) in found.entries.iter().zip(&made.places) {
            self.placed[n] = Some(Placed {
                unit,
                y: line_share(&made.bytes, place as usize, &mut line),
                top: (place as usize) < text,
            });
        }
        self.parts.push(Part::Section { range });
        self.weights.push(made.bytes.len().max(1) as u64);
        self.pieces.push(found.piece);
    }
}

/// Whether a part, `made` ready from `size` bytes and saying nothing, is a
/// cover's page: small, and naming exactly one picture.
fn is_cover_page(made: &Prepared, says_nothing: bool, size: usize) -> bool {
    says_nothing && made.pictures == 1 && size as u64 <= COVER_PAGE_BYTES
}

/// What a look for a page break found.
enum Search {
    /// One, ending before this byte.
    Found(u32),
    /// What may be one, from this byte: its end not read yet.
    Partial(u32),
    /// None.
    None,
}

/// The first page break in `text`: `<mbp:pagebreak` in any case, to its `>`
/// outside quotes within [`MOST_BREAK`] bytes. One running longer is text,
/// and so is all it looked through: the search goes on past it, so every byte
/// is looked at once, however many starts left open follow one another (and a
/// page break left open is never looked through again with each record read).
fn page_break(text: &[u8]) -> Search {
    let mut from = 0;
    while let Some(found) = memchr::memchr(b'<', &text[from..]) {
        let lt = from + found;
        let rest = &text[lt..];
        let len = rest.len().min(PAGE_BREAK.len());
        if !rest[..len].eq_ignore_ascii_case(&PAGE_BREAK[..len]) {
            from = lt + 1;
            continue;
        }
        if len < PAGE_BREAK.len() {
            return Search::Partial(lt as u32);
        }
        let mut quote = None;
        let tag = &rest[len..rest.len().min(MOST_BREAK)];
        for (i, &b) in tag.iter().enumerate() {
            match (quote, b) {
                (None, b'"' | b'\'') => quote = Some(b),
                (Some(q), b) if b == q => quote = None,
                (None, b'>') => {
                    return Search::Found((lt + len + i + 1) as u32);
                }
                _ => {}
            }
        }
        if rest.len() < MOST_BREAK {
            return Search::Partial(lt as u32);
        }
        from = lt + MOST_BREAK;
    }
    Search::None
}

/// Where a section too large is cut, within `text`, its first bytes: at the
/// last `<p` start tag past its start, else at the last tag's start, else at
/// its end (on a character's start).
fn paragraph_cut(text: &[u8]) -> u32 {
    let mut last_tag = None;
    for lt in memchr::memrchr_iter(b'<', text) {
        if lt == 0 {
            break;
        }
        let rest = &text[lt..];
        let paragraph = rest.len() > 2
            && rest[1].eq_ignore_ascii_case(&b'p')
            && (rest[2].is_ascii_whitespace()
                || matches!(rest[2], b'>' | b'/'));
        if paragraph {
            return lt as u32;
        }
        last_tag.get_or_insert(lt);
    }
    if let Some(lt) = last_tag {
        return lt as u32;
    }
    let mut at = text.len();
    while at > 1 && text[at - 1] & 0xC0 == 0x80 {
        at -= 1;
    }
    at as u32
}

/// Where a part finds the pictures it names: `embed/N`, the `N`-th record
/// from the first picture's; `flow/N`, a KF8 text's flow `N` (an SVG
/// picture).
struct MobiFiles<'a> {
    held: &'a Arc<HeldBytes>,
    pdb: &'a Arc<Pdb>,
    first_image: Option<u32>,
    text: &'a Arc<TextRecords>,
    kf8: Option<&'a Kf8>,
}

impl MobiFiles<'_> {
    /// Flow `href` names, its text read anew from its records each time it is
    /// fetched: as far as the bytes asked for reach, so a look at its first
    /// bytes reads only those.
    fn flow(&self, n: &str, most: u64) -> Result<BookFile, String> {
        let gone = || "not in the book".to_owned();
        let n: usize = n.parse().map_err(|_| gone())?;
        let range = self.kf8.and_then(|kf8| kf8.flow(n)).ok_or_else(gone)?;
        let len = u64::from(range.end - range.start);
        if len > most.min(MAX_PICTURE_BYTES) {
            return Err("too large to show".to_owned());
        }
        let (held, pdb, text) = (
            Arc::clone(self.held),
            Arc::clone(self.pdb),
            Arc::clone(self.text),
        );
        let fetch: Fetch = Arc::new(move |first: Option<u64>| {
            let end = first.map_or(range.end, |n| {
                let n = u32::try_from(n).unwrap_or(u32::MAX);
                range.end.min(range.start.saturating_add(n))
            });
            let mut out = Vec::new();
            (text.text(held.bytes(), &pdb, range.start..end, &mut out))
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(Arc::from(out))
        });
        Ok(BookFile { fetch, len })
    }
}

impl BookFiles for MobiFiles<'_> {
    /// The record or flow `href` names, told now as too large without a byte
    /// of it read; a record's bytes lent from the book's each time they are
    /// fetched.
    fn file(&self, href: &str, most: u64) -> Result<BookFile, String> {
        let gone = || "not in the book".to_owned();
        if let Some(n) = href.strip_prefix("flow/") {
            return self.flow(n, most);
        }
        let n: u32 = (href.strip_prefix("embed/"))
            .and_then(|n| n.parse().ok())
            .filter(|&n| n > 0)
            .ok_or_else(gone)?;
        let record = self.first_image.ok_or_else(gone)?.checked_add(n - 1);
        let range = record
            .and_then(|r| self.pdb.range(r as usize))
            .ok_or_else(gone)?;
        let len = range.len() as u64;
        if len > most.min(MAX_PICTURE_BYTES) {
            return Err("too large to show".to_owned());
        }
        let held = Arc::clone(self.held);
        let fetch: Fetch = Arc::new(move |first: Option<u64>| {
            let end = first.map_or(range.end, |n| {
                range.end.min(range.start.saturating_add(n as usize))
            });
            let bytes = held.bytes().get(range.start..end);
            let bytes = bytes
                .ok_or_else(|| io::Error::other("the file is damaged"))?;
            Ok(Arc::from(bytes))
        });
        Ok(BookFile { fetch, len })
    }
}

impl UnitReader for MobiFile {
    type Read = ChapterText;

    fn count(&self) -> u32 {
        self.parts.len() as u32
    }

    fn layer(&self) -> &Units<MobiFile> {
        &self.layer
    }

    /// `few-book-text`, with a stack of 4 MiB.
    fn reading_thread(&self) -> (&'static str, usize) {
        (TEXT_THREAD, TEXT_STACK)
    }

    /// One part after another, each read and lowered alone.
    fn read_units(
        &self,
        next: &mut dyn FnMut() -> Option<u32>,
        came: &mut dyn FnMut(u32, Option<ChapterText>),
        unwanted: &dyn Fn() -> bool,
    ) {
        while let Some(u) = next() {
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

impl BookReader for MobiFile {
    fn unit(&self) -> Unit {
        Unit::Part
    }

    /// `── TITLE ──`, the contents' title for the part, else a plain `────`;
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

    /// By the size of each part made ready, the front's a kibibyte.
    fn weights(&self) -> &Weights {
        &self.weights
    }

    fn len_bytes(&self) -> u64 {
        self.len
    }

    /// Its format (`MOBI` for MOBI 6 text, `AZW3` for KF8), title, authors,
    /// language and publisher where it says them, and its parts.
    fn facts(&self) -> Vec<(&'static str, String)> {
        let format = match self.markup {
            Markup::Mobi6 => "MOBI",
            Markup::Kf8 => "AZW3",
        };
        Said {
            format: format.to_owned(),
            title: self.meta.title.as_deref(),
            authors: &self.meta.authors,
            language: self.meta.language.as_deref(),
            publisher: self.meta.publisher.as_deref(),
            series: None,
            parts: self.parts.len() - 1,
            in_place: self.in_place,
        }
        .facts()
    }

    fn title(&self) -> Option<String> {
        self.meta.title.as_deref().map(str::to_owned)
    }

    /// Its contents index's entries, placed in its parts.
    fn contents(&self) -> Option<Arc<[Heading]>> {
        self.contents.clone()
    }

    /// Yes: its parts hold pictures and framed tables.
    fn rendered_units(&self) -> bool {
        true
    }
}
