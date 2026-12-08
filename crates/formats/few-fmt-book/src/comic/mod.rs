//! Comic books and manga: CBZ (zip), CBT (tar) and CB7 (7z) archives of
//! pictures, read in place, never held whole. A comic's pages are its
//! pictures in the order readers show them; its `ComicInfo.xml` (ComicRack's)
//! says its title, series, writers and language, which way it reads, and
//! which pages stand alone, are left out or bookmarked. An EPUB laid out
//! fixed whose every page is a picture is a comic too, read from the book's
//! own archive, its pages paired as the book says they sit; so is such an
//! AZW3, read from its picture records, its pages paired by their shapes.

mod archives;
mod arrangement;
mod census;
mod document;
mod format;
mod info;
mod order;
mod sevenz;
mod spread;
mod tar;

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use few_doc::book::{Reading, UnitPlace, titled};
use few_doc::{Heading, HeadingAt, ImageError, ImageSource};
use few_fmt_image::{Fetch, picture_fetched, picture_size};
use few_stream::{ByteStore, FileStamp};

pub use self::document::{ComicBook, ComicDocument};
pub use self::format::ComicFormat;

pub(crate) use self::archives::{ArchivedFile, PictureArchive, Ready};
use self::archives::{AtOpen, News, Zipped};
use self::arrangement::Arrangement;
use self::info::ComicInfo;
use self::order::{pages_of, passed_over};
use self::sevenz::{STILL_UNPACKING, SevenZip};
use self::tar::TarIndex;
use crate::archive::{Archive, Held, InPlace};
use crate::epub::MAX_PACKAGE_BYTES;
use crate::shared::joined;

/// The most bytes of a page that are read: a larger page is too large to
/// show.
pub(crate) const MAX_PICTURE_BYTES: u64 = 256 << 20;

/// How much of a page is read first to tell its size, and then, when that is
/// not enough.
pub(crate) const FIRST_HEAD: u64 = 4 << 10;
pub(crate) const SECOND_HEAD: u64 = 64 << 10;

/// The deepest a comic's folders go in its contents.
const DEEPEST: usize = 6;

/// Why a comic can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComicError {
    /// It is a RAR archive, which few doesn't read.
    Rar,
    /// Its archive holds no picture few reads.
    NoPictures,
    /// Its pages, or its archive, are locked with a password.
    Locked,
    /// It has more entries, files or pages, or a larger directory, than few
    /// reads.
    TooLarge,
    /// Its 7z data needs a dictionary larger than few decodes with.
    TooMuchMemory,
    /// Its bytes make no archive few can read.
    Damaged,
}

impl fmt::Display for ComicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ComicError::Rar => "few can't read RAR archives",
            ComicError::NoPictures => "this comic holds no pictures",
            ComicError::Locked => "this comic is locked with a password",
            ComicError::TooLarge => "this comic is too large to show",
            ComicError::TooMuchMemory => "the 7z data needs too much memory",
            ComicError::Damaged => "the file is damaged",
        })
    }
}

impl std::error::Error for ComicError {}

/// The archives a comic comes in, told by their first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Container {
    Zip,
    Tar,
    SevenZip,
    Rar,
}

impl Container {
    /// What the info box calls a comic in it.
    fn format(self) -> &'static str {
        match self {
            Container::Zip => "CBZ",
            Container::Tar => "CBT",
            Container::SevenZip => "CB7",
            Container::Rar => "CBR",
        }
    }
}

/// The archive `head`, a file's first bytes (512 at least where there are as
/// many), starts: a zip (a local header, or an empty archive's end), a 7z, a
/// RAR, or a tar (`ustar` at 257, or an old header whose checksum agrees);
/// `None` for anything else.
pub(crate) fn container_of(head: &[u8]) -> Option<Container> {
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        Some(Container::Zip)
    } else if head.starts_with(sevenz::SIGNATURE) {
        Some(Container::SevenZip)
    } else if head.starts_with(b"Rar!\x1A\x07") {
        Some(Container::Rar)
    } else if is_tar(head) {
        Some(Container::Tar)
    } else {
        None
    }
}

/// Whether `head` starts with a tar header: `ustar` at 257, or a header whose
/// checksum (its bytes added, the checksum's own field taken as spaces) is
/// the octal number it holds.
fn is_tar(head: &[u8]) -> bool {
    let Some(header) = head.get(..512) else {
        return false;
    };
    if header.get(257..262) == Some(b"ustar") {
        return true;
    }
    let field = &header[148..156];
    let digits = field
        .iter()
        .skip_while(|&&b| b == b' ')
        .take_while(|&&b| (b'0'..=b'7').contains(&b));
    let mut told = 0u32;
    let mut any = false;
    for &digit in digits {
        told = told * 8 + u32::from(digit - b'0');
        any = true;
    }
    let sum: u32 = header
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u32::from(b)
            }
        })
        .sum();
    any && told == sum && header.iter().any(|&b| b != 0)
}

/// A picture's size in pixels, width and height.
pub(crate) type Size = (u32, u32);

/// A comic: its archive, its pages in reading order, what it says of itself,
/// and which way it reads now.
pub struct ComicFile {
    archive: Box<dyn PictureArchive>,
    /// What the info box calls its format: `CBZ`, `EPUB 3.0`.
    format: Box<str>,
    /// What a book of its kind is called in what few says of it.
    called: &'static str,
    /// The file of the archive each page is.
    pages: Box<[usize]>,
    /// What its `ComicInfo.xml` says, and its contents: told at open, or
    /// later when its `ComicInfo.xml` lies in a solid 7z block and comes as
    /// the block is unpacked.
    said: Mutex<Said>,
    /// Its `ComicInfo.xml` when it was not read at open, and whether it has
    /// been since.
    info_file: Option<usize>,
    info_taken: AtomicBool,
    right_to_left: AtomicBool,
    /// Whether the reader chose the way it reads: its `ComicInfo.xml` coming
    /// late then leaves it.
    reading_chosen: AtomicBool,
    /// What is known of each page's size, and which stand alone.
    shapes: Mutex<Shapes>,
    /// Why pages could not be drawn the last time they were, by page.
    failed: Mutex<HashMap<u32, String>>,
    /// Told when a page's bytes come or its size is told by its drawing.
    pub(crate) news: Arc<News>,
    /// Pages asked for while still being unpacked: their spreads are made
    /// anew once they come, so what was drawn of them is drawn again.
    awaited: Mutex<BTreeSet<u32>>,
    /// The spreads as last paired, and as told made anew, each with the pages
    /// it changed.
    arranged: Mutex<Arranged>,
    from: Option<FileStamp>,
    len: u64,
    name: Box<str>,
    /// Whether its bytes are the file itself, mapped (an EPUB's).
    in_place: bool,
}

/// What a comic says of itself.
struct Said {
    info: ComicInfo,
    contents: Option<Arc<[Heading]>>,
}

/// What is known of a comic's pages' sizes: each one's as its own bytes told
/// it, as its `ComicInfo.xml` gives it; and which stand alone.
struct Shapes {
    told: Box<[Option<Size>]>,
    assumed: Box<[Option<Size>]>,
    alone: Box<[bool]>,
    /// Whether each page pairs with the next, where the book says (an EPUB
    /// laid out fixed).
    pairs: Option<Box<[bool]>>,
}

/// What a comic is made of, whatever it comes in.
struct Parts {
    archive: Box<dyn PictureArchive>,
    format: Box<str>,
    called: &'static str,
    info: ComicInfo,
    info_file: Option<usize>,
    contents: Option<Arc<[Heading]>>,
    assumed: Box<[Option<Size>]>,
    alone: Box<[bool]>,
    pairs: Option<Box<[bool]>>,
    pages: Box<[usize]>,
    news: Arc<News>,
    from: Option<FileStamp>,
    len: u64,
    name: Box<str>,
    in_place: bool,
}

/// What a book laid out fixed, every page of it a picture, says of the comic
/// it makes.
pub(crate) struct FixedBook {
    /// Its pages: each one's picture among its archive's entries, in reading
    /// order (at least one).
    pub pages: Vec<usize>,
    /// The size its page gives each picture, where it gives one.
    pub sizes: Vec<Option<Size>>,
    /// Whether each page pairs with the next, where the book says where its
    /// pages sit.
    pub pairs: Option<Box<[bool]>>,
    pub right_to_left: bool,
    /// Its format and version: `EPUB 3.0`.
    pub format: String,
    pub title: Option<Box<str>>,
    pub authors: Vec<Box<str>>,
    pub language: Option<Box<str>>,
    pub publisher: Option<Box<str>>,
    /// Its series, and its place in it.
    pub series: Option<(Box<str>, Option<Box<str>>)>,
    /// Its contents, each entry at its page's first picture.
    pub contents: Option<Arc<[Heading]>>,
    /// Whether its bytes are the file itself, mapped.
    pub in_place: bool,
    pub len: u64,
    /// What it is called where it says nothing of itself: its file's name.
    pub name: String,
}

/// The spreads as a comic's census last paired them, and the pairings it told
/// made anew that a view has not taken in yet (the newest last), with the
/// pages each changed.
struct Arranged {
    latest: Arc<Arrangement>,
    told: VecDeque<(Range<u64>, Arc<Arrangement>)>,
}

/// How many pairings told made anew are kept for views to take in.
const TOLD_KEPT: usize = 64;

/// The shape a page is taken to be when no page before it has said its size:
/// a portrait, two by three.
const PORTRAIT: Size = (2000, 3000);

impl fmt::Debug for ComicFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComicFile")
            .field("format", &self.format)
            .field("pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

impl ComicFile {
    /// The comic in `store` (a file read in place, stamped by `from`, or a
    /// stream that has all come), called `name` where it says nothing of
    /// itself: its archive's directory, its pages, and its `ComicInfo.xml`
    /// and its first page's size where they can be read now. Nothing of a
    /// solid 7z block is unpacked at open, but for a `ComicInfo.xml` near its
    /// start; one further in is read when the block's unpacking reaches it,
    /// and a page is unpacked when it is first asked for.
    ///
    /// # Errors
    /// Why it can't be read: a RAR archive, no archive few reads, one past
    /// few's bounds, one locked with a password, or one holding no
    /// pictures.
    pub fn open(
        store: Arc<dyn ByteStore>,
        from: Option<FileStamp>,
        name: &str,
    ) -> Result<ComicFile, ComicError> {
        let mut head = [0; 512];
        let n = first_bytes(&*store, &mut head);
        let container =
            container_of(&head[..n]).ok_or(ComicError::Damaged)?;
        let len = store.len();
        let news = Arc::new(News::default());
        let archive: Box<dyn PictureArchive> = match container {
            Container::Rar => return Err(ComicError::Rar),
            Container::Zip => {
                Box::new(Zipped::new(Archive::open(InPlace(store))?))
            }
            Container::Tar => Box::new(TarIndex::open(store)?),
            Container::SevenZip => {
                Box::new(SevenZip::open(store, Arc::clone(&news))?)
            }
        };
        let files = archive.files();
        let pictures = pages_of(files).ok_or(ComicError::TooLarge)?;
        let (info, info_file) = match comic_info(&*archive) {
            Found::Read(info) => (info, None),
            Found::Later(file) => (ComicInfo::default(), Some(file)),
            Found::None => (ComicInfo::default(), None),
        };
        // What ComicInfo says of a page counts its pictures, those it leaves
        // out included.
        let n = pictures.len();
        let (mut alone, mut assumed) = (vec![false; n], vec![None; n]);
        let (mut deleted, mut marks) = (vec![false; n], vec![None; n]);
        for said in &info.pages {
            let at = said.image as usize;
            if at < n {
                alone[at] |= said.alone;
                assumed[at] = said.size.or(assumed[at]);
                deleted[at] |= said.deleted;
                if said.bookmark.is_some() {
                    marks[at].clone_from(&said.bookmark);
                }
            }
        }
        let kept: Vec<usize> = (0..n).filter(|&at| !deleted[at]).collect();
        if kept.is_empty() {
            return Err(ComicError::NoPictures);
        }
        let pages: Box<[usize]> =
            kept.iter().map(|&at| pictures[at]).collect();
        if pages.iter().any(|&file| archive.locked(file)) {
            return Err(ComicError::Locked);
        }
        let marked: Vec<Heading> = kept
            .iter()
            .enumerate()
            .filter_map(|(page, &at)| {
                Some(heading(1, page, marks[at].clone()?))
            })
            .collect();
        let contents = if marked.is_empty() {
            folders(&pages, files)
        } else {
            Some(marked.into())
        };
        Ok(ComicFile::assembled(Parts {
            archive,
            format: container.format().into(),
            called: "comic",
            info,
            info_file,
            contents,
            assumed: kept.iter().map(|&at| assumed[at]).collect(),
            alone: kept.iter().map(|&at| alone[at]).collect(),
            pairs: None,
            pages,
            news,
            from,
            len,
            name: name.into(),
            in_place: false,
        }))
    }

    /// The comic a book laid out fixed makes of its pictures, each a page
    /// (`book`), read from the book's own archive.
    ///
    /// # Errors
    /// [`ComicError::Locked`] when a picture is encrypted.
    pub(crate) fn of_epub(
        archive: Archive<Held>,
        book: FixedBook,
    ) -> Result<ComicFile, ComicError> {
        ComicFile::of_book(Box::new(Zipped::new(archive)), book, "EPUB")
    }

    /// The comic a book laid out fixed makes of its pictures, each a page
    /// (`book`), read from where the book keeps them (`archive`); a book of
    /// its kind called `called`.
    ///
    /// # Errors
    /// [`ComicError::Locked`] when a picture is encrypted.
    pub(crate) fn of_book(
        archive: Box<dyn PictureArchive>,
        book: FixedBook,
        called: &'static str,
    ) -> Result<ComicFile, ComicError> {
        if book.pages.iter().any(|&file| archive.locked(file)) {
            return Err(ComicError::Locked);
        }
        let (series, number) =
            book.series.map_or((None, None), |(s, n)| (Some(s), n));
        let info = ComicInfo {
            title: book.title,
            series,
            number,
            writers: book.authors,
            publisher: book.publisher,
            language: book.language,
            right_to_left: book.right_to_left,
            pages: Vec::new(),
        };
        let n = book.pages.len();
        Ok(ComicFile::assembled(Parts {
            archive,
            format: book.format.into(),
            called,
            info,
            info_file: None,
            contents: book.contents,
            assumed: book.sizes.into(),
            alone: vec![false; n].into(),
            pairs: book.pairs,
            pages: book.pages.into(),
            news: Arc::default(),
            from: None,
            len: book.len,
            name: book.name.into(),
            in_place: book.in_place,
        }))
    }

    /// The comic `parts` make: its first page's size told from its first
    /// bytes when they can be read now, and its pages paired.
    fn assembled(parts: Parts) -> ComicFile {
        let mut told = vec![None; parts.pages.len()].into_boxed_slice();
        told[0] = size_at_open(&*parts.archive, parts.pages[0]);
        let shapes = Shapes {
            told,
            assumed: parts.assumed,
            alone: parts.alone,
            pairs: parts.pairs,
        };
        let latest = Arc::new(shapes.arranged());
        ComicFile {
            archive: parts.archive,
            format: parts.format,
            called: parts.called,
            pages: parts.pages,
            right_to_left: AtomicBool::new(parts.info.right_to_left),
            said: Mutex::new(Said {
                info: parts.info,
                contents: parts.contents,
            }),
            info_file: parts.info_file,
            info_taken: AtomicBool::new(false),
            reading_chosen: AtomicBool::new(false),
            shapes: Mutex::new(shapes),
            failed: Mutex::default(),
            news: parts.news,
            awaited: Mutex::default(),
            arranged: Mutex::new(Arranged {
                latest,
                told: VecDeque::new(),
            }),
            from: parts.from,
            len: parts.len,
            name: parts.name,
            in_place: parts.in_place,
        }
    }

    /// This comic, read from the file `from` stamps.
    pub(crate) fn stamped(self, from: Option<FileStamp>) -> ComicFile {
        ComicFile { from, ..self }
    }

    /// What a book of its kind is called in what few says of it: `comic`,
    /// `EPUB`.
    pub(crate) fn called(&self) -> &'static str {
        self.called
    }

    /// The spreads as last paired.
    pub(crate) fn arrangement(&self) -> Arc<Arrangement> {
        Arc::clone(&lock(&self.arranged).latest)
    }

    /// The pairing told made anew for the pages `blocks` (the newest so
    /// told), for a view to take in; those told before it are let go of.
    pub(crate) fn remade(
        &self,
        blocks: &Range<u64>,
    ) -> Option<Arc<Arrangement>> {
        let mut arranged = lock(&self.arranged);
        let at =
            arranged.told.iter().rposition(|(told, _)| told == blocks)?;
        let (_, arrangement) = arranged.told.drain(..=at).next_back()?;
        Some(arrangement)
    }

    /// Pairs the pages anew from what is known of them: the pages whose
    /// spreads changed, or whose bytes came after they were asked for, or
    /// every page when `all` (they read the other way now), when any did; the
    /// pairing is then kept to be taken in.
    pub(crate) fn rearrange(&self, all: bool) -> Option<Range<u64>> {
        let pairing = lock(&self.shapes).arranged();
        let mut came = Vec::new();
        lock(&self.awaited).retain(|&page| {
            let waits = self.archive.arrived(self.pages[page as usize])
                == Ready::Unpacking;
            if !waits {
                came.push(page);
            }
            waits
        });
        let mut arranged = lock(&self.arranged);
        let mut changed = if all {
            Some(0..u64::from(pairing.pages()))
        } else {
            pairing.changed_from(&arranged.latest)
        };
        for page in came {
            let spread = arrangement::span(
                &pairing.spread(pairing.holding(u64::from(page))),
            );
            changed = Some(match changed {
                Some(seen) => {
                    seen.start.min(spread.start)..seen.end.max(spread.end)
                }
                None => spread,
            });
        }
        let changed = changed?;
        let pairing = Arc::new(pairing);
        arranged.latest = Arc::clone(&pairing);
        if arranged.told.len() == TOLD_KEPT {
            arranged.told.pop_front();
        }
        arranged.told.push_back((changed.clone(), pairing));
        Some(changed)
    }

    /// Page `page`'s size as its first bytes, or its drawing, told it: kept,
    /// and, unless `quietly` (the census telling it, which looks again
    /// anyway), told as news when it is new.
    pub(crate) fn tell(&self, page: u32, size: Size, quietly: bool) {
        let mut shapes = lock(&self.shapes);
        let Some(slot) = shapes.told.get_mut(page as usize) else {
            return;
        };
        if *slot != Some(size) {
            *slot = Some(size);
            drop(shapes);
            if !quietly {
                self.news.tell();
            }
        }
    }

    /// Reads its `ComicInfo.xml` when it was not read at open and has come
    /// since (its solid block unpacked that far): what it says of itself,
    /// which pages stand alone and how large they are, its bookmarks, and
    /// which way it reads unless the reader chose (pages it leaves out stay:
    /// the pages are as they were opened). Whether that turned the way it
    /// reads, so every spread is to be drawn anew.
    pub(crate) fn take_late_info(&self) -> bool {
        let Some(file) = self.info_file else {
            return false;
        };
        if self.info_taken.load(Ordering::Acquire) {
            return false;
        }
        match self.archive.arrived(file) {
            Ready::Unpacking => return false,
            Ready::Never(_) => {
                self.info_taken.store(true, Ordering::Release);
                return false;
            }
            Ready::Now => self.info_taken.store(true, Ordering::Release),
        }
        if self.archive.files()[file].size > MAX_PACKAGE_BYTES {
            return false;
        }
        let Ok(bytes) = self.archive.read(file, MAX_PACKAGE_BYTES) else {
            return false;
        };
        let info = ComicInfo::read(&bytes);
        let n = self.pages.len();
        let mut marked = Vec::new();
        {
            let mut shapes = lock(&self.shapes);
            for said in
                info.pages.iter().filter(|said| (said.image as usize) < n)
            {
                let at = said.image as usize;
                shapes.alone[at] |= said.alone;
                shapes.assumed[at] = said.size.or(shapes.assumed[at]);
                if let Some(mark) = &said.bookmark {
                    marked.push(heading(1, at, mark.clone()));
                }
            }
        }
        marked.sort_by_key(|h| match h.at {
            HeadingAt::Unit(at) => at.unit,
            HeadingAt::Text(_) => 0,
        });
        let turns = !self.reading_chosen.load(Ordering::Acquire)
            && self
                .right_to_left
                .swap(info.right_to_left, Ordering::AcqRel)
                != info.right_to_left;
        let mut said = lock(&self.said);
        if !marked.is_empty() {
            said.contents = Some(marked.into());
        }
        said.info = info;
        turns
    }

    /// Whether pages may come later without anything telling the census: a
    /// solid 7z block may be let go of and unpacked again, its
    /// `ComicInfo.xml` may still come.
    pub(crate) fn may_come_later(&self) -> bool {
        self.archive.unpacks()
            || (self.info_file.is_some()
                && !self.info_taken.load(Ordering::Acquire))
    }

    /// Whether page `page` can be read now; else why not (and, when it is
    /// still being unpacked, asked for, its spread to be made anew when it
    /// comes).
    pub(crate) fn readiness(&self, page: u32) -> Result<(), String> {
        let Some(&file) = self.pages.get(page as usize) else {
            return Err("no such page".to_owned());
        };
        if self.archive.files()[file].size > MAX_PICTURE_BYTES {
            return Err("too large to show".to_owned());
        }
        match self.archive.ready(file) {
            Ready::Now => Ok(()),
            Ready::Unpacking => {
                lock(&self.awaited).insert(page);
                Err(STILL_UNPACKING.to_owned())
            }
            Ready::Never(why) => Err(why.to_owned()),
        }
    }

    /// Page `page` as a picture, its bytes fetched from the archive each time
    /// it is drawn and let go of after.
    pub(crate) fn picture(
        self: &Arc<Self>,
        page: u32,
    ) -> Result<Arc<dyn ImageSource>, ImageError> {
        self.readiness(page).map_err(ImageError)?;
        let file = Arc::clone(self);
        let fetch: Fetch = Arc::new(move |first| {
            let bytes = match first {
                Some(n) => file.head(page, n),
                None => file.page(page),
            };
            bytes.map_err(io::Error::other)
        });
        let entry = &self.archive.files()[self.pages[page as usize]];
        picture_fetched(fetch, entry.size, Path::new(&*entry.name))
    }

    /// Records how page `page`'s last drawing went: why it failed, or that it
    /// drew.
    pub(crate) fn drawn(&self, page: u32, failed: Option<&str>) {
        let mut said = lock(&self.failed);
        match failed {
            Some(why) => {
                said.insert(page, why.to_owned());
            }
            None => {
                said.remove(&page);
            }
        }
    }

    /// Why page `page`'s last drawing failed, when it did.
    pub(crate) fn failure(&self, page: u32) -> Option<String> {
        lock(&self.failed).get(&page).cloned()
    }

    /// Whether page `page`'s last drawing failed.
    pub(crate) fn failed(&self, page: u32) -> bool {
        lock(&self.failed).contains_key(&page)
    }

    /// Whether its contents may still come: from its `ComicInfo.xml`, not
    /// read yet.
    pub(crate) fn contents_may_come(&self) -> bool {
        self.info_file.is_some() && !self.info_taken.load(Ordering::Acquire)
    }

    /// The first `n` bytes of page `page` (all of them when it holds fewer).
    fn head(&self, page: u32, n: u64) -> Result<Arc<[u8]>, String> {
        self.readiness(page)?;
        let file = self.pages[page as usize];
        let head = self.archive.head(file, n).map_err(|e| e.to_string())?;
        Ok(head.into())
    }

    /// The file of the archive page `page` is.
    pub(crate) fn file_of(&self, page: u32) -> usize {
        self.pages[page as usize]
    }

    /// What the comic's pages are kept in.
    pub(crate) fn archive(&self) -> &dyn PictureArchive {
        &*self.archive
    }

    /// Pages asked for while still being unpacked, whose spreads are still to
    /// be made anew.
    pub(crate) fn awaits(&self) -> bool {
        !lock(&self.awaited).is_empty()
    }

    /// How many pages it has.
    #[must_use]
    pub fn pages(&self) -> u32 {
        self.pages.len() as u32
    }

    /// The name page `page` (from 0) has in its archive, its folders before
    /// it.
    #[must_use]
    pub fn page_name(&self, page: u32) -> Option<&str> {
        let &file = self.pages.get(page as usize)?;
        Some(&self.archive.files()[file].name)
    }

    /// The bytes of page `page` (from 0), read from its archive now; or why
    /// they can't be: still being unpacked (asked for, so they come), too
    /// large to show, or why the archive can't give them.
    ///
    /// # Errors
    /// Why the page can't be read now, for people.
    pub fn page(&self, page: u32) -> Result<Arc<[u8]>, String> {
        self.readiness(page)?;
        let file = self.pages[page as usize];
        self.archive
            .read(file, MAX_PICTURE_BYTES)
            .map_err(|e| e.to_string())
    }

    /// The size page `page` (from 0) has as its own first bytes, or its
    /// drawing, told it, when they have.
    #[must_use]
    pub fn told_size(&self, page: u32) -> Option<Size> {
        lock(&self.shapes)
            .told
            .get(page as usize)
            .copied()
            .flatten()
    }

    /// What it says of itself, a row each for the info box: its format,
    /// title, series, writers, publisher, language, which way it reads, and
    /// its pages.
    #[must_use]
    pub fn facts(&self) -> Vec<(&'static str, String)> {
        let said = lock(&self.said);
        let info = &said.info;
        let mut rows = vec![("Format", self.format.to_string())];
        if let Some(title) = &info.title {
            rows.push(("Title", title.to_string()));
        }
        if let Some(series) = &info.series {
            let series = match &info.number {
                Some(number) => format!("{series}, {number}"),
                None => series.to_string(),
            };
            rows.push(("Series", series));
        }
        match &info.writers[..] {
            [] => {}
            [one] => rows.push(("Author", one.to_string())),
            writers => rows.push(("Authors", joined(writers))),
        }
        if let Some(publisher) = &info.publisher {
            rows.push(("Publisher", publisher.to_string()));
        }
        if let Some(language) = &info.language {
            rows.push(("Language", language.to_string()));
        }
        rows.push(("Reading", self.reading().name().to_owned()));
        rows.push(("Pages", self.pages.len().to_string()));
        if self.in_place {
            let note = "read from the file itself: changing it while it \
                        shows may close few";
            rows.push(("Note", note.to_owned()));
        }
        rows
    }

    /// Its own title: its `ComicInfo.xml`'s `Title`, else its series and
    /// number as `Series #Number`; none when it says neither (or has not said
    /// yet).
    #[must_use]
    pub fn title(&self) -> Option<String> {
        let said = lock(&self.said);
        let info = &said.info;
        if let Some(title) = &info.title {
            return Some(title.to_string());
        }
        let series = info.series.as_ref()?;
        Some(match &info.number {
            Some(number) => format!("{series} #{number}"),
            None => series.to_string(),
        })
    }

    /// Its contents: its `ComicInfo.xml`'s bookmarks, each at its page's top;
    /// else, when its pages lie in two folders or more, each folder at its
    /// first page, as deep as it lies; else none.
    #[must_use]
    pub fn contents(&self) -> Option<Arc<[Heading]>> {
        lock(&self.said).contents.clone()
    }

    /// Which way its pages read side by side now.
    #[must_use]
    pub fn reading(&self) -> Reading {
        if self.right_to_left.load(Ordering::Acquire) {
            Reading::RightToLeft
        } else {
            Reading::LeftToRight
        }
    }

    /// Reads its pages `reading` from now on, the reader's choice (a
    /// `ComicInfo.xml` coming later leaves it): whether that changed
    /// anything.
    pub fn set_reading(&self, reading: Reading) -> bool {
        self.reading_chosen.store(true, Ordering::Release);
        let right_to_left = reading == Reading::RightToLeft;
        self.right_to_left.swap(right_to_left, Ordering::AcqRel)
            != right_to_left
    }

    /// What it is called where it says nothing of itself: its file's name, or
    /// its stream's.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The length of the bytes it was read from.
    #[must_use]
    pub fn len_bytes(&self) -> u64 {
        self.len
    }

    /// The file it was read from, as it was then; none for a stream's bytes.
    #[must_use]
    pub fn stamp(&self) -> Option<&FileStamp> {
        self.from.as_ref()
    }
}

impl Shapes {
    /// The spreads its pages pair into: a page not told yet is taken to be
    /// the size its `ComicInfo.xml` gives, else that of the nearest page told
    /// before it, else the first page's, else a portrait.
    fn arranged(&self) -> Arrangement {
        let mut before =
            self.told.first().copied().flatten().unwrap_or(PORTRAIT);
        let sizes: Vec<Size> = self
            .told
            .iter()
            .zip(&self.assumed)
            .map(|(told, assumed)| {
                if let Some(told) = told {
                    before = *told;
                }
                told.or(*assumed).unwrap_or(before)
            })
            .collect();
        Arrangement::of(&self.alone, &sizes, self.pairs.as_deref())
    }
}

/// Reads `store`'s first bytes into `head`: how many there were.
fn first_bytes(store: &dyn ByteStore, head: &mut [u8]) -> usize {
    let mut done = 0;
    while done < head.len() {
        match store.read_direct(done as u64, &mut head[done..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => done += n,
        }
    }
    done
}

/// What became of a comic's `ComicInfo.xml` at open.
enum Found {
    /// Read: what it says.
    Read(ComicInfo),
    /// Not come yet (far into a solid 7z block): this file, to be read when
    /// it comes.
    Later(usize),
    /// None, or none few reads.
    None,
}

/// The archive's `ComicInfo.xml` (any case, the shallowest; none in a folder
/// passed over), read when it can be read now and is no larger than a book's
/// package.
fn comic_info(archive: &dyn PictureArchive) -> Found {
    let files = archive.files();
    let found = (0..files.len())
        .filter(|&i| {
            let name = &files[i].name;
            let last = name.rsplit('/').next().unwrap_or_default();
            last.eq_ignore_ascii_case("ComicInfo.xml") && !passed_over(name)
        })
        .min_by_key(|&i| files[i].name.matches('/').count());
    let Some(found) = found else {
        return Found::None;
    };
    if files[found].size > MAX_PACKAGE_BYTES {
        return Found::None;
    }
    match archive.read_at_open(found, MAX_PACKAGE_BYTES) {
        AtOpen::Read(bytes) => Found::Read(ComicInfo::read(&bytes)),
        AtOpen::Later => Found::Later(found),
        AtOpen::Never => Found::None,
    }
}

/// The size of file `i`, a picture, from its first bytes (a few KiB, then
/// more when that is not enough), when they have come: asking for nothing;
/// none when they haven't, or don't tell.
pub(crate) fn size_of(
    archive: &dyn PictureArchive,
    i: usize,
) -> Option<Size> {
    if archive.arrived(i) != Ready::Now {
        return None;
    }
    [FIRST_HEAD, SECOND_HEAD].into_iter().find_map(|n| {
        let head = archive.head(i, n).ok()?;
        picture_size(&head)
    })
}

/// The size of file `i`, a picture, from its first bytes as the comic opens:
/// as [`size_of`], but read now where it can be without unpacking past it
/// (see [`PictureArchive::head_at_open`]).
fn size_at_open(archive: &dyn PictureArchive, i: usize) -> Option<Size> {
    [FIRST_HEAD, SECOND_HEAD].into_iter().find_map(|n| {
        let head = archive.head_at_open(i, n)?;
        picture_size(&head)
    })
}

/// A heading of `level` titled `title` at page `page`'s top.
fn heading(level: u8, page: usize, title: Box<str>) -> Heading {
    Heading {
        level,
        at: HeadingAt::Unit(UnitPlace {
            unit: page as u32,
            y: 0.0,
        }),
        title,
    }
}

/// Its folders as its contents, when its pages lie in two folders or more:
/// each folder at its first page, as deep as it lies below the folders every
/// page shares (at most six deep). What names no folder (`.`, `..`, an empty
/// part) is left out, and a folder's name shows without control characters,
/// those of the writing's direction included.
fn folders(
    pages: &[usize],
    files: &[archives::ArchivedFile],
) -> Option<Arc<[Heading]>> {
    let folders_of = |&file: &usize| -> Vec<&str> {
        let mut parts: Vec<&str> = files[file].name.split('/').collect();
        parts.pop();
        parts.retain(|part| !matches!(*part, "" | "." | ".."));
        parts
    };
    let first = folders_of(&pages[0]);
    let mut shared = first.len();
    let mut different = false;
    for page in &pages[1..] {
        let folders = folders_of(page);
        different |= folders != first;
        shared = shared.min(
            first
                .iter()
                .zip(&folders)
                .take_while(|(a, b)| a == b)
                .count(),
        );
    }
    if !different {
        return None;
    }
    let mut headings = Vec::new();
    let mut before: Vec<&str> = Vec::new();
    for (at, page) in pages.iter().enumerate() {
        let folders = folders_of(page);
        let below = &folders[shared.min(folders.len())..];
        let kept = below
            .iter()
            .zip(&before)
            .take_while(|(a, b)| a == b)
            .count();
        for (depth, folder) in below.iter().enumerate().skip(kept) {
            let shown: String =
                folder.chars().filter(|&c| !is_format_control(c)).collect();
            let title = titled(&shown);
            if depth < DEEPEST && !title.is_empty() {
                headings.push(heading(depth as u8 + 1, at, title));
            }
        }
        before = below.to_vec();
    }
    (!headings.is_empty()).then(|| headings.into())
}

/// Whether `c` steers how text shows rather than showing: the marks and
/// overrides of the writing's direction, and the joiners and spaces of no
/// width.
fn is_format_control(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
