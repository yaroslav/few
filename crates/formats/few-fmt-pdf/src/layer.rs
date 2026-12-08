//! How a PDF's pages' text is read, for the book layer that keeps it
//! ([`TextLayer`]).
//!
//! A page is read in two steps: its lines, then what they make. What they
//! make depends on the band lines of the pages beside it (its running headers
//! and footers), so a page is shaped once both neighbours' bands are known:
//! their lines are read first, on the same thread, and kept until those pages
//! are read for themselves. A neighbour too slow to read (or one that fails)
//! is given up for good, so every page beside it is shaped alike.

use std::collections::HashSet;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use few_doc::book::{ReadUnit, UnitReader, Units};
use few_doc::look::{DocLooks, DocLooksSource};
use few_fmt_image::deadline::DEADLINE;
use hayro::hayro_interpret::InterpreterCache;
use hayro::hayro_syntax::page::Page;
use lru::LruCache;

use crate::file::{Parse, PdfFile};
use crate::page::DRAW_STACK_BYTES;
use crate::plan::{Halt, MAX_READING_BYTES};
use crate::text::{
    self, Bands, FontMemo, FontTable, Halted, Near, PageLines, PageText,
    TOO_LATE, TOO_SLOW,
};
use crate::text_document::TEXT_THREAD;

/// What is read of a PDF's pages' text, which every view of it shares: the
/// book layer's units, read by [`PdfFile`].
pub type TextLayer = Units<PdfFile>;

/// How many pages a reader reads through one interpreter cache before it
/// makes another, so the fonts it keeps don't pile up; it makes one sooner
/// once the pages read through it held [`MAX_READING_BYTES`] of fonts and
/// colour spaces.
const PAGES_PER_CACHE: usize = 64;

/// Why a page's text is missing when reading it failed (a panic in the
/// interpreter).
const FAILED: &str = "its text could not be read";

/// How long a page's lines may take to read for its neighbour's bands: past
/// it they are given up on for good.
const NEIGHBOUR_WITHIN: Duration = Duration::from_secs(1);

/// How many pages' lines are kept, read for their bands before they are read
/// themselves.
const LINES_PAGES: usize = 8;

/// The most bytes the lines kept may hold.
const LINES_BYTES: usize = 16 << 20;

/// How many pages' band lines are kept.
const BANDS_PAGES: usize = 4096;

#[cfg(feature = "test-support")]
type Hook = Arc<dyn Fn(u32) + Send + Sync>;

/// What reading a PDF's pages' text keeps besides the text: the band lines of
/// the pages beside those read, the fonts' looks, the looks blocks are shown
/// in, and how long a page may take.
pub(crate) struct PageReading {
    /// The pages beside those read: never locked while the book layer's lock
    /// is held.
    neighbours: Mutex<Neighbours>,
    /// How long a page's text may take to read, in nanoseconds.
    within: AtomicU64,
    /// How long a page's lines may take to read for a neighbour, in
    /// nanoseconds.
    neighbour_within: AtomicU64,
    /// Where the looks its blocks are shown in come from.
    looks: OnceLock<DocLooksSource>,
    /// The fonts' looks worked out, once per font of the file.
    fonts: Mutex<FontMemo>,
    #[cfg(feature = "test-support")]
    hook: Mutex<Option<Hook>>,
    /// The device calls readings took once whoever asked for them no longer
    /// wanted them.
    #[cfg(feature = "test-support")]
    calls_unwanted: AtomicU64,
    /// The bytes measuring pages decoded once whoever asked for them no
    /// longer wanted them.
    #[cfg(feature = "test-support")]
    bytes_unwanted: AtomicU64,
}

/// The pages beside those read: their lines and band lines.
struct Neighbours {
    /// Pages' lines read for a neighbour's bands, until the page is read
    /// itself: it is then shaped without being interpreted again.
    lines: LruCache<u32, Arc<PageLines>>,
    /// The bytes the lines kept hold.
    lines_bytes: usize,
    /// Each page's band lines once its lines were read, `None` for a page
    /// that couldn't be read.
    bands: LruCache<u32, Option<Arc<Bands>>>,
    /// Pages whose band lines were given up on (too slow to read, or failed):
    /// for good, so every page beside them is shaped alike.
    no_bands: HashSet<u32>,
}

/// A page's text as reading it went: read, and what reading it and its
/// neighbours' lines left in the interpreter's cache, and whether any of
/// those readings failed (which may leave the cache as it shouldn't be).
struct Read {
    text: PageText,
    held: u64,
    failed: bool,
}

/// A neighbour's band lines as reading them went.
struct Neighbour {
    /// Its band lines; `None` for a page given up on, or whose lines couldn't
    /// be read.
    bands: Option<Arc<Bands>>,
    /// What reading its lines left in the interpreter's cache.
    held: u64,
    /// Whether reading them failed now.
    failed: bool,
}

/// A page's lines, as reading them went.
enum Lines {
    /// Read, and what reading them left in the interpreter's cache.
    Read(Arc<PageLines>, u64),
    /// Not read, for this reason.
    Failed(&'static str),
    /// Given up on: no longer wanted.
    Unwanted,
}

impl Neighbours {
    /// Keeps `lines`, page `page`'s, read for a neighbour, the pages read
    /// longest ago going past the bound of pages or bytes; lines larger than
    /// the bound are kept nowhere.
    fn keep_lines(&mut self, page: u32, lines: Arc<PageLines>) {
        let bytes = lines.bytes();
        if bytes > LINES_BYTES {
            return;
        }
        if let Some((_, gone)) = self.lines.push(page, lines) {
            self.lines_bytes -= gone.bytes();
        }
        self.lines_bytes += bytes;
        while self.lines_bytes > LINES_BYTES {
            let Some((_, gone)) = self.lines.pop_lru() else {
                break;
            };
            self.lines_bytes -= gone.bytes();
        }
    }

    /// Page `page`'s lines kept for its neighbour, taken out to be shaped.
    fn take_lines(&mut self, page: u32) -> Option<Arc<PageLines>> {
        let lines = self.lines.pop(&page)?;
        self.lines_bytes -= lines.bytes();
        Some(lines)
    }
}

impl UnitReader for PdfFile {
    type Read = PageText;

    fn count(&self) -> u32 {
        PdfFile::count(self)
    }

    fn layer(&self) -> &TextLayer {
        self.text()
    }

    /// `few-pdf-text`, with a deep stack: forms within forms are read by
    /// recursion.
    fn reading_thread(&self) -> (&'static str, usize) {
        (TEXT_THREAD, DRAW_STACK_BYTES)
    }

    /// Reads through one interpreter cache for a number of pages at a time.
    fn read_units(
        &self,
        next: &mut dyn FnMut() -> Option<u32>,
        came: &mut dyn FnMut(u32, Option<PageText>),
        unwanted: &dyn Fn() -> bool,
    ) {
        let reading = self.reading();
        loop {
            let parse = self.parse();
            let pages = parse.pdf.pages();
            let cache = InterpreterCache::new();
            let mut held = 0u64;
            for _ in 0..PAGES_PER_CACHE {
                let Some(page) = next() else {
                    return;
                };
                let Some(read) = reading
                    .read_page(self, &parse, pages, page, &cache, unwanted)
                else {
                    // Given up on, unread: no longer wanted.
                    came(page, None);
                    return;
                };
                let failed = read.failed || read.text.failed().is_some();
                came(page, Some(read.text));
                held = held.saturating_add(read.held);
                // A reading that failed, the page's own or a neighbour's, may
                // leave the cache as it shouldn't be; a parse swapped for a
                // new one is read no further.
                if failed
                    || held > MAX_READING_BYTES
                    || !Arc::ptr_eq(&parse, &self.parse())
                {
                    break;
                }
            }
        }
    }
}

impl PageReading {
    /// Nothing read yet.
    pub(crate) fn new() -> PageReading {
        PageReading {
            neighbours: Mutex::new(Neighbours {
                lines: LruCache::new(
                    NonZeroUsize::new(LINES_PAGES).expect("lines are kept"),
                ),
                lines_bytes: 0,
                bands: LruCache::new(
                    NonZeroUsize::new(BANDS_PAGES).expect("bands are kept"),
                ),
                no_bands: HashSet::new(),
            }),
            within: AtomicU64::new(DEADLINE.as_nanos() as u64),
            neighbour_within: AtomicU64::new(
                NEIGHBOUR_WITHIN.as_nanos() as u64
            ),
            looks: OnceLock::new(),
            fonts: Mutex::new(FontMemo::new()),
            #[cfg(feature = "test-support")]
            hook: Mutex::new(None),
            #[cfg(feature = "test-support")]
            calls_unwanted: AtomicU64::new(0),
            #[cfg(feature = "test-support")]
            bytes_unwanted: AtomicU64::new(0),
        }
    }

    /// Gives a page's text `limit` to be read in.
    #[cfg(feature = "test-support")]
    pub(crate) fn set_within(&self, limit: Duration) {
        self.within
            .store(limit.as_nanos() as u64, Ordering::Relaxed);
    }

    /// Gives a page's lines `limit` to be read in for a neighbour.
    #[cfg(feature = "test-support")]
    pub(crate) fn set_neighbours_within(&self, limit: Duration) {
        self.neighbour_within
            .store(limit.as_nanos() as u64, Ordering::Relaxed);
    }

    /// Shows the blocks of pages read from now on in the looks `looks` gives:
    /// the first looks given hold, and pages read before keep theirs.
    pub(crate) fn set_looks(&self, looks: DocLooksSource) {
        let _ = self.looks.set(looks);
    }

    /// The looks blocks are shown in: plain until some are given.
    fn looks(&self) -> DocLooks {
        self.looks
            .get()
            .map_or_else(DocLooks::plain, |looks| looks())
    }

    /// The pages beside those read, locked: never while the book layer's lock
    /// is held.
    fn neighbours(&self) -> MutexGuard<'_, Neighbours> {
        self.neighbours
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `hook` with the page's number first whenever a page's text is
    /// read.
    #[cfg(feature = "test-support")]
    pub(crate) fn set_hook(
        &self,
        hook: impl Fn(u32) + Send + Sync + 'static,
    ) {
        *self.hook.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(Arc::new(hook));
    }

    /// The device calls readings took once whoever asked for them no longer
    /// wanted them.
    #[cfg(feature = "test-support")]
    pub(crate) fn calls_unwanted(&self) -> u64 {
        self.calls_unwanted.load(Ordering::Relaxed)
    }

    /// The bytes measuring pages decoded once whoever asked for them no
    /// longer wanted them.
    #[cfg(feature = "test-support")]
    pub(crate) fn bytes_unwanted(&self) -> u64 {
        self.bytes_unwanted.load(Ordering::Relaxed)
    }

    /// Page `page` of `parse` (among its `pages`) read through `cache`. A
    /// panic leaves it unread, and so does running past its time or its work
    /// (each says why in its place). `None` when `unwanted` said yes
    /// meanwhile.
    fn read_page<'a>(
        &self,
        file: &PdfFile,
        parse: &Arc<Parse>,
        pages: &[Page<'a>],
        page: u32,
        cache: &InterpreterCache<'a>,
        unwanted: &dyn Fn() -> bool,
    ) -> Option<Read> {
        let failed = |reason: &str| {
            Some(Read {
                text: PageText::failed_for(reason),
                held: 0,
                failed: true,
            })
        };
        let within =
            Duration::from_nanos(self.within.load(Ordering::Relaxed));
        let kept = self.neighbours().take_lines(page);
        let (lines, mut held) = match kept {
            Some(lines) => (lines, 0),
            None => match self
                .lines_of(file, parse, pages, page, cache, within, unwanted)
            {
                Lines::Read(lines, held) => (lines, held),
                Lines::Failed(reason) => {
                    self.neighbours().bands.put(page, None);
                    return failed(reason);
                }
                Lines::Unwanted => return None,
            },
        };
        let own = self.bands_of(file, page, &lines);
        let mut broke = false;
        // The pages beside it: their band lines, kept or read now; and the
        // pages past them where the page has lines in a band they have none
        // in.
        let mut near: [[Option<Arc<Bands>>; 2]; 2] = Default::default();
        let count = file.count();
        for (side, step) in near.iter_mut().zip([-1i64, 1]) {
            let at = |far: i64| {
                u32::try_from(i64::from(page) + step * far)
                    .ok()
                    .filter(|&q| q < count)
            };
            for (slot, far) in [(0, 1), (1, 2)] {
                let Some(q) = at(far) else {
                    break;
                };
                // The page past the next only where the next repeats not all
                // of its lines on its bands' outermost rows that may be
                // running lines.
                if slot == 1
                    && !side[0]
                        .as_ref()
                        .is_some_and(|next| own.wants_past(next))
                {
                    break;
                }
                let read =
                    self.neighbour(file, parse, pages, q, cache, unwanted)?;
                side[slot] = read.bands;
                held = held.saturating_add(read.held);
                broke |= read.failed;
            }
        }
        let looks = self.looks();
        // The outline, read here the first time, on a reading thread.
        let outline = file.outline();
        let marks = outline.on(page);
        let outlined = !outline.bookmarks().is_empty();
        let [before, after] = &near;
        let near = Near {
            own: &own,
            before: [before[0].as_deref(), before[1].as_deref()],
            after: [after[0].as_deref(), after[1].as_deref()],
        };
        let read = few_doc::catch_panic(|| {
            text::shape(&lines, near, marks, outlined, &looks)
        });
        match read {
            Ok(text) => Some(Read {
                text,
                held,
                failed: broke,
            }),
            Err(_) => failed(FAILED),
        }
    }

    /// Page `page`'s band lines, from `lines`, its own, kept for its
    /// neighbours.
    fn bands_of(
        &self,
        file: &PdfFile,
        page: u32,
        lines: &PageLines,
    ) -> Arc<Bands> {
        let bands =
            Arc::new(Bands::of(lines, page, file.label(page).as_deref()));
        self.neighbours().bands.put(page, Some(Arc::clone(&bands)));
        bands
    }

    /// Page `q`'s band lines, for its neighbour: kept, else its lines read
    /// now within the neighbours' time and kept until it is read itself.
    /// `None` as a whole when `unwanted` said yes meanwhile.
    fn neighbour<'a>(
        &self,
        file: &PdfFile,
        parse: &Arc<Parse>,
        pages: &[Page<'a>],
        q: u32,
        cache: &InterpreterCache<'a>,
        unwanted: &dyn Fn() -> bool,
    ) -> Option<Neighbour> {
        let known = |bands| {
            Some(Neighbour {
                bands,
                held: 0,
                failed: false,
            })
        };
        {
            let mut neighbours = self.neighbours();
            if neighbours.no_bands.contains(&q) {
                return known(None);
            }
            if let Some(bands) = neighbours.bands.get(&q) {
                return known(bands.clone());
            }
        }
        let within = Duration::from_nanos(
            self.neighbour_within.load(Ordering::Relaxed),
        )
        .min(Duration::from_nanos(self.within.load(Ordering::Relaxed)));
        match self.lines_of(file, parse, pages, q, cache, within, unwanted) {
            Lines::Read(lines, held) => {
                let bands = self.bands_of(file, q, &lines);
                self.neighbours().keep_lines(q, lines);
                Some(Neighbour {
                    bands: Some(bands),
                    held,
                    failed: false,
                })
            }
            Lines::Failed(_) => {
                self.neighbours().no_bands.insert(q);
                Some(Neighbour {
                    bands: None,
                    held: 0,
                    failed: true,
                })
            }
            Lines::Unwanted => None,
        }
    }

    /// Page `page`'s lines read through `cache` within `within`: measured
    /// first (a page refused there is never interpreted, nor its content
    /// read), then interpreted.
    #[allow(clippy::too_many_arguments)]
    fn lines_of<'a>(
        &self,
        file: &PdfFile,
        parse: &Arc<Parse>,
        pages: &[Page<'a>],
        page: u32,
        cache: &InterpreterCache<'a>,
        within: Duration,
        unwanted: &dyn Fn() -> bool,
    ) -> Lines {
        let shown = &pages[page as usize];
        let size = file.size_pt(page);
        #[cfg(feature = "test-support")]
        let hook = self
            .hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let until = Instant::now() + within;
        let halt = Halt { until, unwanted };
        let measured =
            few_doc::catch_panic(|| text::measured(shown, halt, &self.fonts));
        #[cfg(feature = "test-support")]
        self.bytes_unwanted
            .fetch_add(crate::plan::take_bytes_unwanted(), Ordering::Relaxed);
        let reading = match measured {
            Ok(Ok(reading)) => reading,
            Ok(Err(Some(reason))) => return Lines::Failed(reason),
            Ok(Err(None)) => return Lines::Unwanted,
            Err(_) => return Lines::Failed(FAILED),
        };
        let fonts = FontTable::of(&reading.fonts, &self.fonts);
        let read = few_doc::catch_panic(|| {
            #[cfg(feature = "test-support")]
            if let Some(hook) = &hook {
                hook(page);
            }
            // Past its time already: not begun.
            if Instant::now() > until {
                std::panic::resume_unwind(Box::new(Halted::Late));
            }
            text::read_lines(shown, cache, size, halt, &fonts)
        });
        #[cfg(feature = "test-support")]
        self.calls_unwanted
            .fetch_add(text::take_calls_unwanted(), Ordering::Relaxed);
        // Reading interprets the page, which keeps its content stream.
        file.held(parse, page, shown.page_stream().map_or(0, <[u8]>::len));
        match read {
            Ok(lines) => Lines::Read(Arc::new(lines), reading.held),
            Err(stopped) => match stopped.downcast_ref::<Halted>() {
                Some(Halted::Unwanted) => Lines::Unwanted,
                Some(Halted::Late) => Lines::Failed(TOO_LATE),
                Some(Halted::Slow) => Lines::Failed(TOO_SLOW),
                None => Lines::Failed(FAILED),
            },
        }
    }
}
