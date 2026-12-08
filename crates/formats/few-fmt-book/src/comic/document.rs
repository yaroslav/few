//! A comic as a document of spreads, and as a book of pages with no text.

use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use few_doc::book::{Book, BookView, Reading, Unit, UnitPlace};
use few_doc::{
    Anchor, Background, Block, BlockId, Cancel, Direction, Document, Flow,
    Heading, Headings, ImageBlock, ImageKind, LineNumber, Match, Notify,
    Query, Refresh,
};

use super::arrangement::{Arrangement, span};
use super::census::census;
use super::spread::Spread;
use super::{ComicFile, lock};

/// The name and the stack of the thread telling a comic's pages' sizes.
const CENSUS_THREAD: &str = "few-comic";
const CENSUS_STACK: usize = 4 << 20;

/// A comic's pages view: its spreads one after another, each a picture of one
/// page or two ([`ImageKind::Page`]), its id its first page's index (from 0),
/// its lines its pages. It shows the pairing it last took in until it takes
/// in one its census told made anew ([`Document::take_remade`]).
pub struct ComicDocument {
    file: Arc<ComicFile>,
    shown: Mutex<Arc<Shown>>,
}

/// A pairing shown, with its spreads' blocks, each made when first asked for.
struct Shown {
    arrangement: Arc<Arrangement>,
    blocks: Box<[OnceLock<Arc<Block>>]>,
}

impl Shown {
    fn of(arrangement: Arc<Arrangement>) -> Shown {
        let blocks =
            (0..arrangement.len()).map(|_| OnceLock::new()).collect();
        Shown {
            arrangement,
            blocks,
        }
    }
}

impl ComicDocument {
    /// The spreads of `file`, as they are paired now.
    #[must_use]
    pub fn new(file: Arc<ComicFile>) -> ComicDocument {
        let shown = Shown::of(file.arrangement());
        ComicDocument {
            file,
            shown: Mutex::new(Arc::new(shown)),
        }
    }

    fn shown(&self) -> Arc<Shown> {
        Arc::clone(&lock(&self.shown))
    }

    /// The first page of spread `n` of what is shown, as a block id.
    fn id(shown: &Shown, n: usize) -> BlockId {
        BlockId(u64::from(shown.arrangement.firsts()[n]))
    }

    /// Whether `id` names one of its pages.
    fn holds(&self, shown: &Shown, id: BlockId) -> bool {
        id.0 < u64::from(shown.arrangement.pages())
    }
}

impl Document for ComicDocument {
    fn first(&self) -> Option<BlockId> {
        let shown = self.shown();
        (shown.arrangement.len() > 0).then(|| ComicDocument::id(&shown, 0))
    }

    fn last(&self) -> Option<BlockId> {
        let shown = self.shown();
        let last = shown.arrangement.len().checked_sub(1)?;
        Some(ComicDocument::id(&shown, last))
    }

    fn next(&self, id: BlockId) -> Option<BlockId> {
        let shown = self.shown();
        let n = shown.arrangement.holding(id.0) + 1;
        (n < shown.arrangement.len()).then(|| ComicDocument::id(&shown, n))
    }

    fn prev(&self, id: BlockId) -> Option<BlockId> {
        let shown = self.shown();
        let n = shown.arrangement.holding(id.0);
        let holding = ComicDocument::id(&shown, n);
        if holding < id {
            return Some(holding);
        }
        n.checked_sub(1).map(|n| ComicDocument::id(&shown, n))
    }

    /// The spread holding page `id`, made once a pairing.
    fn block(&self, id: BlockId) -> Arc<Block> {
        let shown = self.shown();
        let n = shown.arrangement.holding(id.0);
        let block = shown.blocks[n].get_or_init(|| {
            let arrangement = &shown.arrangement;
            let spread = Spread::new(
                Arc::clone(&self.file),
                arrangement.spread(n),
                |page| arrangement.size(page),
            );
            Arc::new(Block::Image(ImageBlock {
                source: Arc::new(spread),
                kind: ImageKind::Page,
            }))
        });
        Arc::clone(block)
    }

    /// The spread holding the page `f` of the way through the pages.
    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let shown = self.shown();
        let pages = shown.arrangement.pages();
        let last = pages.checked_sub(1)?;
        let page =
            (f * f64::from(pages)).floor().clamp(0.0, f64::from(last)) as u64;
        Some(ComicDocument::id(&shown, shown.arrangement.holding(page)))
    }

    /// The share of the pages up to spread `id`'s last.
    fn fraction(&self, id: BlockId) -> f64 {
        let shown = self.shown();
        let pages = shown.arrangement.pages();
        if pages == 0 {
            return 1.0;
        }
        let end =
            span(&shown.arrangement.spread(shown.arrangement.holding(id.0)))
                .end;
        end as f64 / f64::from(pages)
    }

    /// Its first page's number.
    fn line_number(&self, id: BlockId) -> LineNumber {
        let shown = self.shown();
        if !self.holds(&shown, id) {
            return LineNumber::NotApplicable;
        }
        let first =
            ComicDocument::id(&shown, shown.arrangement.holding(id.0));
        LineNumber::Known(first.0 + 1)
    }

    /// Its last page's number: a spread of pages 2 and 3 holds 3.
    fn last_line_holding(&self, id: BlockId) -> LineNumber {
        let shown = self.shown();
        if !self.holds(&shown, id) {
            return LineNumber::NotApplicable;
        }
        let spread =
            shown.arrangement.spread(shown.arrangement.holding(id.0));
        LineNumber::Known(span(&spread).end)
    }

    /// The spread holding page `line`.
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let shown = self.shown();
        let page = line.checked_sub(1)?;
        self.holds(&shown, BlockId(page)).then(|| {
            ComicDocument::id(&shown, shown.arrangement.holding(page))
        })
    }

    fn total_lines(&self) -> Option<u64> {
        Some(u64::from(self.shown().arrangement.pages()))
    }

    fn len_bytes(&self) -> u64 {
        self.file.len_bytes()
    }

    fn is_complete(&self) -> bool {
        true
    }

    /// Whether its file changed since it was read, by its size and time
    /// written: never [`Grew`](Refresh::Grew).
    fn refresh(&self) -> Refresh {
        self.file
            .stamp()
            .map_or(Refresh::Unchanged, |s| s.refresh())
    }

    /// Nothing: a page that can't be drawn says why in its place.
    fn take_error(&self) -> Option<String> {
        None
    }

    /// The spread holding page `id`.
    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        let shown = self.shown();
        self.holds(&shown, id).then(|| {
            ComicDocument::id(&shown, shown.arrangement.holding(id.0))
        })
    }

    /// Nothing: a comic's pages are pictures, with no text.
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }

    /// Its census, on `few-comic`: each page's size told from its first
    /// bytes, in reading order (a solid 7z block's pages as they come), the
    /// pages paired anew as sizes come and told made anew
    /// ([`Progress::Remade`](few_doc::Progress::Remade)), as are the
    /// spreads of pages asked for before they came. It ends once every page
    /// is told, or when it is dropped.
    fn start_background(&self, notify: Notify) -> Option<Background> {
        let file = Arc::clone(&self.file);
        let waking = Arc::clone(&self.file);
        let census = Background::spawn_with_stack(
            CENSUS_THREAD,
            CENSUS_STACK,
            move |stop| {
                census(&file, &notify, stop);
            },
        )
        .ok()?;
        Some(census.waking(move || waking.news.tell()))
    }

    fn book(&self) -> Option<Arc<dyn Book>> {
        Some(Arc::new(ComicBook {
            file: Arc::clone(&self.file),
        }))
    }

    /// Takes in the pairing told made anew for the pages `blocks`: the
    /// spreads it changed are made anew, the others kept as they were made.
    fn take_remade(&self, blocks: Range<u64>) {
        let Some(arrangement) = self.file.remade(&blocks) else {
            return;
        };
        let mut shown = lock(&self.shown);
        let next = Shown::of(arrangement);
        let old = &shown.arrangement;
        for (n, slot) in next.blocks.iter().enumerate() {
            let spread = next.arrangement.spread(n);
            let pages = span(&spread);
            if pages.start < blocks.end && blocks.start < pages.end {
                continue;
            }
            let was = old.holding(pages.start);
            if old.spread(was) == spread
                && let Some(block) = shown.blocks[was].get()
            {
                let _ = slot.set(Arc::clone(block));
            }
        }
        *shown = Arc::new(next);
    }

    /// Its contents, as they are when asked (a `ComicInfo.xml` read late
    /// brings its bookmarks); none when it has none and none can come.
    fn headings(&self) -> Option<Arc<dyn Headings>> {
        contents_of(&self.file)
    }

    fn title(&self) -> Option<String> {
        self.file.title()
    }
}

/// A comic's contents as they are when listed.
struct Contents(Arc<ComicFile>);

impl Headings for Contents {
    fn list(&self) -> Arc<[Heading]> {
        self.0.contents().unwrap_or_else(|| Arc::from([]))
    }
}

/// `file`'s contents, read whenever listed; none when it has none and none
/// can come.
fn contents_of(file: &Arc<ComicFile>) -> Option<Arc<dyn Headings>> {
    (file.contents().is_some() || file.contents_may_come()).then(
        || -> Arc<dyn Headings> { Arc::new(Contents(Arc::clone(file))) },
    )
}

/// A comic as a book: its units are its pages, drawn, with no text.
pub struct ComicBook {
    file: Arc<ComicFile>,
}

impl Book for ComicBook {
    fn units(&self) -> u32 {
        self.file.pages()
    }

    fn unit(&self) -> Unit {
        Unit::Page
    }

    /// `comic`, or `EPUB` for a book laid out fixed.
    fn called(&self) -> &'static str {
        self.file.called()
    }

    /// Its pages; never text.
    fn has(&self, view: BookView) -> bool {
        view == BookView::Pages
    }

    fn shows(&self) -> BookView {
        BookView::Pages
    }

    fn view(&self, view: BookView) -> Option<Arc<dyn Document>> {
        (view == BookView::Pages).then(|| -> Arc<dyn Document> {
            Arc::new(ComicDocument::new(Arc::clone(&self.file)))
        })
    }

    /// Its pages, which a search finds nothing in.
    fn searched(&self) -> Arc<dyn Document> {
        Arc::new(ComicDocument::new(Arc::clone(&self.file)))
    }

    /// Its first page's top: it has no text view to map to.
    fn place_of(&self, _: Anchor) -> UnitPlace {
        UnitPlace { unit: 0, y: 0.0 }
    }

    /// Its first page's: it has no text view.
    fn text_at(&self, _: UnitPlace, _: Duration) -> Anchor {
        Anchor {
            block: BlockId(0),
            offset: 0,
        }
    }

    fn has_text(&self, _: Duration) -> Option<bool> {
        Some(false)
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        self.file.facts()
    }

    fn title(&self) -> Option<String> {
        self.file.title()
    }

    fn contents(&self) -> Option<Arc<dyn Headings>> {
        contents_of(&self.file)
    }

    /// Its widest spread, as paired now.
    fn widest_px(&self) -> (u32, u32) {
        let arrangement = self.file.arrangement();
        (0..arrangement.len())
            .map(|n| arrangement.spread(n).size)
            .max_by_key(|size| size.0)
            .unwrap_or((0, 0))
    }

    /// Page `unit`'s size, as it is taken to be now.
    fn page_px(&self, unit: u32) -> (u32, u32) {
        let arrangement = self.file.arrangement();
        if unit < arrangement.pages() {
            arrangement.size(unit)
        } else {
            (0, 0)
        }
    }

    fn reading(&self) -> Option<Reading> {
        Some(self.file.reading())
    }

    fn set_reading(&self, reading: Reading) -> bool {
        self.file.set_reading(reading)
    }
}
