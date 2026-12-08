//! A PDF file parsed once: its pages' sizes, what it says of itself, and the
//! parse the pages are drawn from.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use few_doc::book::{PageStack, shown_size, titled};
use few_doc::look::DocLooksSource;
use few_doc::{Heading, HeadingAt, UnitPlace};
use few_stream::HeldBytes;
use hayro::hayro_syntax::{
    DecryptionError, LoadPdfError, Pdf, PdfData, PdfVersion,
};

use crate::labels::PageLabels;
use crate::layer::{PageReading, TextLayer};
use crate::outline::Outline;
use crate::page_tree::{self, Listed};
use crate::strings::text_string;

/// What a parse's pages may hold of decoded content streams before the file
/// is parsed again: hayro keeps each page's content stream, once read, for as
/// long as its parse lives. A parse again holds a second page list until the
/// old parse goes, so the bound is never below what the list takes (see
/// [`PAGE_ENTRY_BYTES`]).
const STREAMS_HELD: u64 = 64 << 20;

/// What hayro 0.8.0 keeps for each page of a parse from the start, measured:
/// about 2.2 KB.
const PAGE_ENTRY_BYTES: u64 = 2_250;

/// The most pages a PDF may have: what hayro keeps of them comes to at most a
/// gibibyte (477,218 pages).
const MAX_PAGES: u32 = ((1u64 << 30) / PAGE_ENTRY_BYTES) as u32;

/// Why a PDF can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfError {
    /// It opens only with a password.
    Password,
    /// It is encrypted in a way few can't undo.
    Encryption,
    /// Its bytes make no PDF.
    Damaged,
    /// It has more pages than few keeps.
    TooManyPages,
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PdfError::Password => "this PDF needs a password",
            PdfError::Encryption => "few can't read this PDF's encryption",
            PdfError::Damaged => "the file is damaged",
            PdfError::TooManyPages => "this PDF has too many pages to show",
        })
    }
}

impl std::error::Error for PdfError {}

/// What a PDF says of itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Its PDF version, such as `"1.7"`: the catalog's, else its header's.
    pub version: &'static str,
    /// Its title, as people read it; `None` when it has none or it says
    /// nothing.
    pub title: Option<String>,
    /// Its author, likewise.
    pub author: Option<String>,
}

/// One parse of the file, and which of its pages hold their content streams.
pub(crate) struct Parse {
    pub(crate) pdf: Pdf,
    /// Set once a page's content stream is counted as held by this parse.
    counted: Box<[AtomicBool]>,
}

impl Parse {
    fn of(pdf: Pdf) -> Parse {
        let counted = (0..pdf.pages().len()).map(|_| AtomicBool::new(false));
        Parse {
            counted: counted.collect(),
            pdf,
        }
    }
}

/// A PDF file parsed once, which every view of it and every drawing of its
/// pages shares.
///
/// hayro keeps an entry for every page from the start (about 2.2 KB each)
/// and, once a page has been drawn, its decoded content stream for as long as
/// the parse lives. So the file is parsed again, and the old parse let go
/// once its last drawing ends, when its pages hold 64 MiB of content streams.
pub struct PdfFile {
    data: PdfData,
    /// Whether its bytes are the file itself, mapped: no snapshot of it could
    /// be made, and it is too large to read into memory.
    in_place: bool,
    parse: Mutex<Arc<Parse>>,
    /// The bytes of content streams the current parse's pages hold, as
    /// counted.
    streams: AtomicU64,
    /// What they may come to before the file is parsed again.
    streams_held: u64,
    /// Whether a thread is parsing the file again.
    parsing_again: AtomicBool,
    /// Each page's size in points as shown, its turn taken.
    sizes: Box<[(f32, f32)]>,
    /// The pages stacked as few shows them.
    stack: PageStack,
    facts: Facts,
    /// What is read of its pages' text.
    text: TextLayer,
    /// What reading its pages' text keeps besides the text.
    reading: PageReading,
    /// Its outline, read the first time it is asked for.
    outline: OnceLock<Outline>,
    /// Its outline's bookmarks as its headings, made the first time they are
    /// asked for.
    bookmarked: OnceLock<Arc<[Heading]>>,
    /// Its page labels, read the first time they are asked for.
    labels: OnceLock<PageLabels>,
    #[cfg(feature = "test-support")]
    parses: std::sync::atomic::AtomicU32,
    /// Run first whenever the file is parsed again.
    #[cfg(feature = "test-support")]
    parsing_hook: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
}

impl PdfFile {
    /// Opens the PDF in `bytes`: its cross-reference table and page tree,
    /// each page's size, what it says of itself. Pages are drawn from these
    /// bytes later, never copied: held as a snapshot (or in memory), what
    /// another program does to the file meanwhile changes nothing of what is
    /// drawn.
    ///
    /// # Errors
    /// When it needs a password, is encrypted in a way few can't undo, or
    /// is damaged beyond reading (a panic in the parser counts as damage).
    pub fn open(bytes: HeldBytes) -> Result<Arc<PdfFile>, PdfError> {
        PdfFile::opened(bytes, None, MAX_PAGES)
    }

    /// Opens the PDF in `bytes` as [`open`](PdfFile::open) does, parsing it
    /// again whenever its pages hold `streams_held` bytes of content streams.
    ///
    /// # Errors
    /// As [`open`](PdfFile::open).
    #[cfg(feature = "test-support")]
    pub fn open_holding(
        bytes: HeldBytes,
        streams_held: u64,
    ) -> Result<Arc<PdfFile>, PdfError> {
        PdfFile::opened(bytes, Some(streams_held), MAX_PAGES)
    }

    /// Opens the PDF in `bytes` as [`open`](PdfFile::open) does, keeping at
    /// most `pages`.
    ///
    /// # Errors
    /// As [`open`](PdfFile::open).
    #[cfg(feature = "test-support")]
    pub fn open_with_page_cap(
        bytes: HeldBytes,
        pages: u32,
    ) -> Result<Arc<PdfFile>, PdfError> {
        PdfFile::opened(bytes, None, pages)
    }

    /// How many device calls its pages' text readings took once whoever asked
    /// for them no longer wanted them (a reader dropped, a search cancelled).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn unwanted_text_calls(&self) -> u64 {
        self.reading.calls_unwanted()
    }

    /// How many bytes measuring its pages' text decoded once whoever asked
    /// for it no longer wanted it.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn unwanted_measured_bytes(&self) -> u64 {
        self.reading.bytes_unwanted()
    }

    /// Gives a page's text `limit` to be read in.
    #[cfg(feature = "test-support")]
    pub fn reading_text_within(&self, limit: std::time::Duration) {
        self.reading.set_within(limit);
    }

    /// Gives a page's lines `limit` to be read in for a neighbour's band
    /// lines (a second unless told otherwise; past it, given up on for good).
    #[cfg(feature = "test-support")]
    pub fn reading_neighbours_within(&self, limit: std::time::Duration) {
        self.reading.set_neighbours_within(limit);
    }

    /// How many times the file was parsed, the first time included.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn parses(&self) -> u32 {
        self.parses.load(Ordering::Relaxed)
    }

    /// Runs `hook` first whenever the file is parsed again.
    #[cfg(feature = "test-support")]
    pub fn when_parsed_again(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self
            .parsing_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(hook));
    }

    /// Opens `data`, parsing it again past `streams_held` bytes of content
    /// streams, or by default past [`STREAMS_HELD`] or what its page list
    /// takes, whichever is more. One listing more than `most_pages` pages is
    /// refused: before hayro lists them when its page tree can be read, else
    /// once they are listed.
    fn opened(
        bytes: HeldBytes,
        streams_held: Option<u64>,
        most_pages: u32,
    ) -> Result<Arc<PdfFile>, PdfError> {
        let in_place = matches!(bytes, HeldBytes::Mapped(_));
        let data = PdfData::from(Arc::new(bytes));
        let reading = data.clone();
        let read = few_doc::catch_panic(move || {
            match page_tree::listed(reading.as_ref(), most_pages) {
                Listed::Past => return Err(PdfError::TooManyPages),
                Listed::Damaged => return Err(PdfError::Damaged),
                Listed::Within | Listed::Unknown => {}
            }
            let pdf = Pdf::new(reading).map_err(|e| match e {
                LoadPdfError::Decryption(
                    DecryptionError::PasswordProtected,
                ) => PdfError::Password,
                LoadPdfError::Decryption(_) => PdfError::Encryption,
                LoadPdfError::Invalid => PdfError::Damaged,
            })?;
            if pdf.pages().len() > most_pages as usize {
                return Err(PdfError::TooManyPages);
            }
            let sizes: Box<[(f32, f32)]> = pdf
                .pages()
                .iter()
                .map(|page| shown_size(page.render_dimensions()))
                .collect();
            let facts = facts_of(&pdf);
            Ok((pdf, sizes, facts))
        });
        let (pdf, sizes, facts) = read.unwrap_or(Err(PdfError::Damaged))?;
        let stack = PageStack::of(sizes.iter().copied());
        let count = sizes.len() as u32;
        Ok(Arc::new(PdfFile {
            data,
            in_place,
            parse: Mutex::new(Arc::new(Parse::of(pdf))),
            streams: AtomicU64::new(0),
            streams_held: streams_held.unwrap_or_else(|| {
                STREAMS_HELD.max(
                    (sizes.len() as u64).saturating_mul(PAGE_ENTRY_BYTES),
                )
            }),
            parsing_again: AtomicBool::new(false),
            sizes,
            stack,
            facts,
            text: TextLayer::new(count),
            reading: PageReading::new(),
            outline: OnceLock::new(),
            bookmarked: OnceLock::new(),
            labels: OnceLock::new(),
            #[cfg(feature = "test-support")]
            parses: std::sync::atomic::AtomicU32::new(1),
            #[cfg(feature = "test-support")]
            parsing_hook: Mutex::new(None),
        }))
    }

    /// Whether its bytes are read from the file itself, mapped as it lies:
    /// another program changing the file while it is shown changes what is
    /// read, or ends few.
    #[must_use]
    pub fn read_in_place(&self) -> bool {
        self.in_place
    }

    /// The length of its bytes.
    #[must_use]
    pub fn len_bytes(&self) -> u64 {
        self.data.as_ref().len() as u64
    }

    /// How many pages it has.
    #[must_use]
    pub fn count(&self) -> u32 {
        self.sizes.len() as u32
    }

    /// The size of page `page` (from 0) in points, as a viewer shows it: its
    /// crop box within its media box, turned by its rotation.
    ///
    /// # Panics
    /// When the file has no such page.
    #[must_use]
    pub fn size_pt(&self, page: u32) -> (f32, f32) {
        self.sizes[page as usize]
    }

    /// The page with the largest width as shown (the first of them), `None`
    /// without pages.
    #[must_use]
    pub fn widest(&self) -> Option<u32> {
        self.stack.widest()
    }

    /// The share of the pages' height, stacked, down to the foot of page
    /// `page`: the last page's is 1 ([`PageStack::fraction_end`]).
    ///
    /// # Panics
    /// When the file has no such page.
    #[must_use]
    pub fn fraction_end(&self, page: u32) -> f64 {
        self.stack.fraction_end(page)
    }

    /// The page at `fraction` of the pages' height, stacked
    /// ([`PageStack::page_at_fraction`]). `None` without pages.
    #[must_use]
    pub fn page_at_fraction(&self, fraction: f64) -> Option<u32> {
        self.stack.page_at_fraction(fraction)
    }

    /// The pages stacked as few shows them.
    pub(crate) fn stack(&self) -> &PageStack {
        &self.stack
    }

    /// What the file says of itself.
    #[must_use]
    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    /// Its outline's bookmarks that lead to its pages, read from it the first
    /// time they are asked for (within bounds: a loop or millions of them
    /// read in a bounded time), and kept. A damaged outline, or none, has no
    /// bookmarks. Ask on a thread that may wait.
    pub fn outline(&self) -> &Outline {
        self.outline.get_or_init(|| {
            let parse = self.parse();
            few_doc::catch_panic(|| Outline::read(&parse.pdf))
                .unwrap_or_default()
        })
    }

    /// Its outline's bookmarks as headings, in order, the same for both its
    /// views: each where it leads, a level a step deeper in the outline (6
    /// the deepest). `None` while the outline isn't read, or when it has no
    /// bookmarks: the headings its pages read so far show by their size stand
    /// in. Never waits: the outline counts once it is read, which reading any
    /// page's text does first.
    pub(crate) fn bookmarks(&self) -> Option<Arc<[Heading]>> {
        if let Some(outline) = self.outline.get()
            && !outline.bookmarks().is_empty()
        {
            let made = self.bookmarked.get_or_init(|| {
                let marks = outline.bookmarks().iter();
                marks
                    .map(|mark| Heading {
                        level: mark.depth().saturating_add(1).min(6),
                        at: HeadingAt::Unit(UnitPlace {
                            unit: mark.page(),
                            y: mark.y(),
                        }),
                        title: titled(mark.title()),
                    })
                    .collect()
            });
            return Some(Arc::clone(made));
        }
        None
    }

    /// The labels of its pages, read the first time they are asked for
    /// (within bounds), and kept.
    fn labels(&self) -> &PageLabels {
        self.labels.get_or_init(|| {
            let parse = self.parse();
            few_doc::catch_panic(|| {
                PageLabels::read(&parse.pdf, self.count())
            })
            .unwrap_or_default()
        })
    }

    /// Page `page`'s label, when the PDF numbers it its own way (`iv`,
    /// `A-3`): `None` without labels, past its last page, or when the label
    /// is the page's number from 1 written plainly.
    #[must_use]
    pub fn label(&self, page: u32) -> Option<String> {
        if page >= self.count() {
            return None;
        }
        self.labels().label(page)
    }

    /// Shows the blocks of its text read from now on in the looks `looks`
    /// gives (code in its code look), worked out on the thread that first
    /// reads a page: set it before any is read. The first looks given hold;
    /// without any, the text is plain.
    pub fn set_looks(&self, looks: DocLooksSource) {
        self.reading.set_looks(looks);
    }

    /// What is read of its pages' text, which every view of it shares.
    #[must_use]
    pub fn text(&self) -> &TextLayer {
        &self.text
    }

    /// What reading its pages' text keeps besides the text.
    pub(crate) fn reading(&self) -> &PageReading {
        &self.reading
    }

    /// Runs `hook` with the page's number first whenever a page's text is
    /// read, on the thread reading it, where a panic leaves the page unread.
    #[cfg(feature = "test-support")]
    pub fn when_reading_text(
        &self,
        hook: impl Fn(u32) + Send + Sync + 'static,
    ) {
        self.reading.set_hook(hook);
    }

    /// The parse to read and draw from now. A drawing keeps the one it
    /// started with.
    pub(crate) fn parse(&self) -> Arc<Parse> {
        Arc::clone(&self.parse.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Page `page` of `parse` was drawn: its content stream, `stream` bytes
    /// decoded, is now held by that parse. Once the current parse's pages
    /// hold the bound, the file is parsed again here and the new parse taken
    /// from then on; the old one goes when its last drawing ends.
    pub(crate) fn held(&self, parse: &Arc<Parse>, page: u32, stream: usize) {
        if !Arc::ptr_eq(parse, &self.parse())
            || parse.counted[page as usize].swap(true, Ordering::Relaxed)
        {
            // An old parse, going once its drawings end; or the page was
            // counted already.
            return;
        }
        let held = self.streams.fetch_add(stream as u64, Ordering::Relaxed)
            + stream as u64;
        if held < self.streams_held
            || self.parsing_again.swap(true, Ordering::Acquire)
        {
            return;
        }
        let data = self.data.clone();
        let count = self.sizes.len();
        // The same bytes parse the same; should they not, the old parse
        // stays.
        #[cfg(feature = "test-support")]
        if let Some(hook) = &*self
            .parsing_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            hook();
        }
        let again = few_doc::catch_panic(move || Pdf::new(data).ok())
            .ok()
            .flatten()
            .filter(|pdf| pdf.pages().len() == count);
        let mut current =
            self.parse.lock().unwrap_or_else(PoisonError::into_inner);
        // Counted afresh before the new parse is out, so nothing a drawing of
        // it counts is lost; what the old parse's drawings count goes with
        // it.
        self.streams.store(0, Ordering::Relaxed);
        if let Some(pdf) = again {
            *current = Arc::new(Parse::of(pdf));
            #[cfg(feature = "test-support")]
            self.parses.fetch_add(1, Ordering::Relaxed);
        }
        drop(current);
        self.parsing_again.store(false, Ordering::Release);
    }
}

impl fmt::Debug for PdfFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PdfFile")
            .field("pages", &self.count())
            .field("facts", &self.facts)
            .finish_non_exhaustive()
    }
}

/// The most characters of a PDF's title or author read.
const MAX_FACT_CHARS: usize = 1024;

fn facts_of(pdf: &Pdf) -> Facts {
    let metadata = pdf.metadata();
    Facts {
        version: match pdf.version() {
            PdfVersion::Pdf10 => "1.0",
            PdfVersion::Pdf11 => "1.1",
            PdfVersion::Pdf12 => "1.2",
            PdfVersion::Pdf13 => "1.3",
            PdfVersion::Pdf14 => "1.4",
            PdfVersion::Pdf15 => "1.5",
            PdfVersion::Pdf16 => "1.6",
            PdfVersion::Pdf17 => "1.7",
            PdfVersion::Pdf20 => "2.0",
        },
        title: metadata
            .title
            .as_deref()
            .and_then(|title| text_string(title, MAX_FACT_CHARS)),
        author: metadata
            .author
            .as_deref()
            .and_then(|author| text_string(author, MAX_FACT_CHARS)),
    }
}
