//! A DjVu file parsed once: its pages' sizes, what it says of itself, its
//! outline, and the parse its pages are drawn from.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use djvu_rs::{DjVuDocument, Rotation};
use few_doc::book::{PageStack, Units, shown_size};
use few_doc::look::DocLooksSource;
use few_doc::{Heading, HeadingAt};
use few_stream::HeldBytes;

use crate::facts::{self, Facts};
use crate::open::{self, Parsed};
use crate::outline;
use crate::plan::{DICTS_HELD, Layers};

/// Why a DjVu can't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DjvuError {
    /// Its bytes make no DjVu few reads.
    Damaged,
    /// It is larger than few holds (with the files it names).
    TooLarge,
    /// It keeps its pages in files beside it, and few can't read this one
    /// (named as the file names it).
    Missing(String),
    /// It keeps its pages in files beside it, and where it is isn't known (it
    /// came through standard input).
    Elsewhere,
}

impl fmt::Display for DjvuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DjvuError::Damaged => f.write_str("the file is damaged"),
            DjvuError::TooLarge => {
                f.write_str("this DjVu is too large to show")
            }
            DjvuError::Missing(name) => write!(
                f,
                "this DjVu keeps its pages in {name}, which few can't read"
            ),
            DjvuError::Elsewhere => {
                f.write_str("this DjVu keeps its pages in other files")
            }
        }
    }
}

impl std::error::Error for DjvuError {}

/// The most characters of a file's name shown in a reason.
const MOST_NAME: usize = 256;

/// `name`, a name a file gives, as a reason shows it: its control characters
/// left out, its first characters alone.
pub(crate) fn shown_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(MOST_NAME)
        .collect()
}

/// One parse of the file, and the shared dictionaries of shapes its drawings
/// decoded, which it keeps for as long as it lives.
pub(crate) struct Parse {
    pub(crate) doc: DjVuDocument,
    dictionaries: Mutex<HashSet<Box<str>>>,
}

impl Parse {
    fn of(doc: DjVuDocument) -> Parse {
        Parse {
            doc,
            dictionaries: Mutex::new(HashSet::new()),
        }
    }

    /// Whether a drawing from it decoded the dictionary `id`.
    pub(crate) fn decoded(&self, id: &str) -> bool {
        self.dictionaries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }
}

/// A page's sizes.
#[derive(Clone, Copy, Debug)]
struct PageSize {
    /// Its own size in pixels, as its picture is stored (before its turn).
    own: (u32, u32),
    /// Whether it is turned a quarter either way.
    across: bool,
    /// Its size in points as few shows it, turned.
    points: (f32, f32),
}

/// A DjVu file parsed once, which every view of it and every drawing of its
/// pages shares.
///
/// djvu-rs keeps each shared dictionary of shapes a drawing decoded for as
/// long as its parse lives (pages of a scan share one each ten or twenty
/// pages): past [`DICTS_HELD`] of them the file is parsed again, and the old
/// parse let go once its last drawing ends.
pub struct DjvuFile {
    /// The bytes it is parsed again from.
    bytes: HeldBytes,
    /// Where the files it names are, for an index.
    folder: Option<PathBuf>,
    /// Whether its bytes are the file itself, mapped.
    in_place: bool,
    len: u64,
    parse: Mutex<Arc<Parse>>,
    /// Whether a thread is parsing it again.
    parsing_again: AtomicBool,
    /// The shared components that hold a dictionary of shapes.
    dictionaries: HashSet<Box<str>>,
    sizes: Box<[PageSize]>,
    stack: PageStack,
    facts: Facts,
    contents: Option<Arc<[Heading]>>,
    /// What each page's layers' headers say, read the first time a drawing of
    /// it is asked about.
    layers: Box<[OnceLock<Layers>]>,
    /// What is read of its pages' text.
    text: Units<DjvuFile>,
    /// The looks its text is shown in.
    looks: OnceLock<DocLooksSource>,
    #[cfg(feature = "test-support")]
    parses: std::sync::atomic::AtomicU32,
    /// How many zones its pages' text readings read.
    #[cfg(feature = "test-support")]
    zones: std::sync::atomic::AtomicU64,
}

/// The resolution taken for a page that gives none DjVuLibre believes:
/// outside 25 to 6,000 dots an inch, 300.
fn resolution(dpi: u16) -> u32 {
    if (25..=6000).contains(&dpi) {
        u32::from(dpi)
    } else {
        300
    }
}

impl DjvuFile {
    /// Opens the DjVu in `bytes`: one page, pages bundled, or an index whose
    /// pages are files in `folder` (none for a stream's bytes). djvu-rs
    /// copies the pages' chunks as it parses them, so drawing never reads the
    /// bytes again; they are kept to parse the file again, which a snapshot
    /// of it holds as a mapping.
    ///
    /// # Errors
    /// When it is damaged beyond reading (a panic in the parser counts as
    /// damage), larger than [`MAX_FILE_BYTES`](crate::MAX_FILE_BYTES) with
    /// the files it names, or keeps its pages in files few can't read.
    pub fn open(
        bytes: HeldBytes,
        folder: Option<&Path>,
    ) -> Result<Arc<DjvuFile>, DjvuError> {
        let in_place = matches!(bytes, HeldBytes::Mapped(_));
        let len = bytes.len();
        let parsed = open::parse(&bytes, folder).map_err(|e| match e {
            DjvuError::Missing(name) => DjvuError::Missing(shown_name(&name)),
            other => other,
        })?;
        let Parsed {
            doc,
            mut dictionaries,
        } = parsed;
        let read = few_doc::catch_panic(|| {
            // Asked once: djvu-rs unpacks its directory anew each time.
            let directory = doc.component_directory().unwrap_or_default();
            dictionaries.extend(open::bundled_dictionaries(
                bytes.bytes(),
                &directory,
            ));
            let sizes: Box<[PageSize]> = (0..doc.page_count())
                .filter_map(|n| doc.page(n).ok())
                .map(|page| {
                    let own =
                        (u32::from(page.width()), u32::from(page.height()));
                    let across = matches!(
                        page.rotation(),
                        Rotation::Cw90 | Rotation::Ccw90
                    );
                    let dpi = resolution(page.dpi()) as f32;
                    let points = |pixels: u32| pixels as f32 * 72.0 / dpi;
                    let points = (points(own.0), points(own.1));
                    let points =
                        if across { (points.1, points.0) } else { points };
                    PageSize {
                        own,
                        across,
                        points: shown_size(points),
                    }
                })
                .collect();
            let facts = facts::read(bytes.bytes(), &directory, folder);
            let count = sizes.len() as u32;
            let contents =
                outline::contents(bytes.bytes(), &directory, count);
            (sizes, facts, contents, dictionaries)
        });
        let (sizes, facts, contents, dictionaries) =
            read.map_err(|_| DjvuError::Damaged)?;
        let count = sizes.len() as u32;
        Ok(Arc::new(DjvuFile {
            bytes,
            folder: folder.map(Path::to_path_buf),
            in_place,
            len,
            parse: Mutex::new(Arc::new(Parse::of(doc))),
            parsing_again: AtomicBool::new(false),
            dictionaries,
            stack: PageStack::of(sizes.iter().map(|size| size.points)),
            layers: (0..count).map(|_| OnceLock::new()).collect(),
            sizes,
            facts,
            contents,
            text: Units::new(count),
            looks: OnceLock::new(),
            #[cfg(feature = "test-support")]
            parses: std::sync::atomic::AtomicU32::new(1),
            #[cfg(feature = "test-support")]
            zones: std::sync::atomic::AtomicU64::new(0),
        }))
    }

    /// How many pages it has.
    #[must_use]
    pub fn count(&self) -> u32 {
        self.sizes.len() as u32
    }

    /// The size of page `page` (from 0) in pixels as its picture is stored,
    /// turned as it is shown.
    ///
    /// # Panics
    /// When the file has no such page.
    #[must_use]
    pub fn pixels(&self, page: u32) -> (u32, u32) {
        let size = self.sizes[page as usize];
        if size.across {
            (size.own.1, size.own.0)
        } else {
            size.own
        }
    }

    /// The size of page `page` in points as few shows it: its pixels at its
    /// resolution, turned, within few's bounds for a page.
    ///
    /// # Panics
    /// When the file has no such page.
    #[must_use]
    pub fn size_pt(&self, page: u32) -> (f32, f32) {
        self.sizes[page as usize].points
    }

    /// Whether page `page` is turned a quarter either way.
    pub(crate) fn across(&self, page: u32) -> bool {
        self.sizes[page as usize].across
    }

    /// The pages stacked as few shows them.
    pub(crate) fn stack(&self) -> &PageStack {
        &self.stack
    }

    /// Whether its bytes are read from the file itself, mapped as it lies:
    /// another program changing the file while it is shown changes what is
    /// parsed again, or ends few.
    #[must_use]
    pub fn read_in_place(&self) -> bool {
        self.in_place
    }

    /// The length of its bytes.
    #[must_use]
    pub fn len_bytes(&self) -> u64 {
        self.len
    }

    /// Its title, as people read it, when it says one.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.facts.title.as_deref()
    }

    /// Its author, likewise.
    #[must_use]
    pub fn author(&self) -> Option<&str> {
        self.facts.author.as_deref()
    }

    /// Its outline's bookmarks that lead to its pages, as headings; `None`
    /// when none does.
    pub(crate) fn outline(&self) -> Option<Arc<[Heading]>> {
        self.contents.clone()
    }

    /// Shows its text in the looks `looks` gives, worked out on the thread
    /// that first reads a page: set it before any is read. The first looks
    /// given hold; without any, the text is plain.
    pub fn set_looks(&self, looks: DocLooksSource) {
        let _ = self.looks.set(looks);
    }

    /// The looks its text is shown in, when it was given some.
    pub(crate) fn looks(&self) -> Option<&DocLooksSource> {
        self.looks.get()
    }

    /// The bookmarks that lead to page `page`: each one's level and title.
    pub(crate) fn marks(&self, page: u32) -> Vec<(u8, &str)> {
        self.contents
            .iter()
            .flat_map(|contents| contents.iter())
            .filter(|heading| {
                matches!(
                    heading.at,
                    HeadingAt::Unit(place) if place.unit == page
                )
            })
            .map(|heading| (heading.level, &*heading.title))
            .collect()
    }

    /// The words of page `page`'s hidden text as few reads its zones, each
    /// its text and where it is on the page as shown: for comparing with
    /// another reader of them. `Err` says why the text can't be read.
    ///
    /// # Errors
    /// Why the page's text can't be read.
    #[cfg(feature = "test-support")]
    pub fn words(
        &self,
        page: u32,
    ) -> Result<Vec<(String, few_doc::PageRect)>, String> {
        let parse = self.parse();
        let shown =
            parse.doc.page(page as usize).map_err(|e| e.to_string())?;
        crate::text::OcrText::words(shown)
    }

    /// What is read of its pages' text, which every view of it shares.
    pub(crate) fn text(&self) -> &Units<DjvuFile> {
        &self.text
    }

    /// The parse to read and draw from now. A drawing keeps the one it
    /// started with.
    pub(crate) fn parse(&self) -> Arc<Parse> {
        Arc::clone(&self.parse.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// What page `page`'s layers' headers say, read from `parse` the first
    /// time.
    pub(crate) fn layers(&self, parse: &Parse, page: u32) -> &Layers {
        self.layers[page as usize].get_or_init(|| {
            let read = few_doc::catch_panic(|| {
                parse
                    .doc
                    .page(page as usize)
                    .ok()
                    .map(|shown| Layers::of(shown, &self.dictionaries))
            });
            read.ok().flatten().unwrap_or_else(Layers::unreadable)
        })
    }

    /// Page `page` was drawn from `parse`, decoding the shared dictionary
    /// `dictionary`, which that parse now holds. Once the current parse holds
    /// more than [`DICTS_HELD`], the file is parsed again here and the new
    /// parse taken from then on; the old one goes when its last drawing ends.
    pub(crate) fn decoded(&self, parse: &Arc<Parse>, dictionary: &str) {
        if !Arc::ptr_eq(parse, &self.parse()) {
            return;
        }
        let held = {
            let mut decoded = parse
                .dictionaries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            decoded.insert(dictionary.into());
            decoded.len()
        };
        if held <= DICTS_HELD
            || self.parsing_again.swap(true, Ordering::Acquire)
        {
            return;
        }
        // The same bytes parse the same; should they not (an index's files
        // changed), the old parse stays.
        let count = self.sizes.len();
        let again = open::parse(&self.bytes, self.folder.as_deref())
            .ok()
            .filter(|again| {
                few_doc::catch_panic(|| again.doc.page_count() == count)
                    .unwrap_or(false)
            });
        if let Some(again) = again {
            *self.parse.lock().unwrap_or_else(PoisonError::into_inner) =
                Arc::new(Parse::of(again.doc));
            #[cfg(feature = "test-support")]
            self.parses.fetch_add(1, Ordering::Relaxed);
        }
        self.parsing_again.store(false, Ordering::Release);
    }

    /// A reading of a page's text read `zones` zones.
    pub(crate) fn counted_zones(&self, zones: u64) {
        #[cfg(feature = "test-support")]
        self.zones.fetch_add(zones, Ordering::Relaxed);
        #[cfg(not(feature = "test-support"))]
        let _ = zones;
    }

    /// How many zones its pages' text readings have read: the work they took.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn zones_read(&self) -> u64 {
        self.zones.load(Ordering::Relaxed)
    }

    /// How many times the file was parsed, the first time included.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn parses(&self) -> u32 {
        self.parses.load(Ordering::Relaxed)
    }
}

impl fmt::Debug for DjvuFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DjvuFile")
            .field("pages", &self.count())
            .field("title", &self.facts.title)
            .finish_non_exhaustive()
    }
}
