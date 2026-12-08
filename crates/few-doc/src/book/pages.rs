//! A book's pages as a document: one image block a page, one after another,
//! for every book whose units are drawn (a PDF's pages, a DjVu's).

use std::sync::{Arc, OnceLock};

use super::facet::UnitBook;
use super::{Book, BookReader, BookView, Freshness};
use crate::background::{Background, Notify, Progress};
use crate::block::Block;
use crate::document::{Document, Refresh};
use crate::headings::Headings;
use crate::ids::{Anchor, BlockId, LineNumber};
use crate::image::{ImageBlock, ImageKind, ImageSource};
use crate::search::{Cancel, Direction, Flow, Match, Query};
use crate::styled::StyledLine;

/// What a book whose units are drawn as pages gives its pages view.
pub trait DrawsPages: BookReader {
    /// Unit `u` drawn as a page, an image source; `None` past the last.
    fn page(reader: &Arc<Self>, u: u32) -> Option<Arc<dyn ImageSource>>;
    /// The pages stacked as few shows them, each as wide as the column.
    fn stack(&self) -> &PageStack;
}

/// Where each page ends down the pages stacked, each as wide as the others,
/// and which is the widest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageStack {
    /// Where each page ends down the pages stacked: in widths.
    ends: Box<[f64]>,
    /// The first of the widest pages.
    widest: Option<u32>,
}

impl PageStack {
    /// The pages `sizes` gives (each one's width and height as shown, in any
    /// unit), stacked as few shows them: each as wide as the column, so
    /// each as tall, in the column's widths, as its height over its width.
    pub fn of(sizes: impl IntoIterator<Item = (f32, f32)>) -> PageStack {
        let mut ends = Vec::new();
        let mut widest: Option<(u32, f32)> = None;
        let mut end = 0.0;
        for (page, (width, height)) in sizes.into_iter().enumerate() {
            end += f64::from(height) / f64::from(width);
            ends.push(end);
            // The first of the widest pages.
            if widest.is_none_or(|(_, most)| width.total_cmp(&most).is_gt()) {
                widest = Some((page as u32, width));
            }
        }
        PageStack {
            ends: ends.into_boxed_slice(),
            widest: widest.map(|(page, _)| page),
        }
    }

    /// The share of the pages' height, stacked, down to the foot of page
    /// `page`: the last page's is 1.
    ///
    /// # Panics
    /// When there is no such page.
    #[must_use]
    pub fn fraction_end(&self, page: u32) -> f64 {
        self.ends[page as usize] / self.total_height()
    }

    /// The page at `fraction` of the pages' height, stacked: the first page
    /// whose foot lies below it, so a fraction where one page ends is the
    /// next page's top. Fractions before the first page's top are on it, and
    /// fractions past the end on the last. `None` without pages.
    #[must_use]
    pub fn page_at_fraction(&self, fraction: f64) -> Option<u32> {
        let last = self.ends.len().checked_sub(1)?;
        let total = self.total_height();
        let past = self.ends.partition_point(|&end| end / total <= fraction);
        Some(past.min(last) as u32)
    }

    /// The page with the largest width as shown (the first of them), `None`
    /// without pages.
    #[must_use]
    pub fn widest(&self) -> Option<u32> {
        self.widest
    }

    fn total_height(&self) -> f64 {
        self.ends.last().copied().unwrap_or(0.0)
    }
}

/// The largest side a page is shown with, in points: 200 inches, the most a
/// PDF allows a page in its default units.
pub const MAX_SIDE_PT: f32 = 14_400.0;

/// The tallest a page is shown, in its widths. Fitted to the text's column, a
/// page lays out as a row of the screen for each cell row it fills: one no
/// taller than 32 widths lays out as at most 32 times the column's width in
/// cell heights (6,400 rows at 400 columns of cells twice as tall as wide),
/// however thin its own shape.
pub const MAX_ASPECT: f32 = 32.0;

/// A page's size as few shows it, from `size` as its file gives it (points,
/// turned). A side that isn't a positive finite number makes the page a point
/// square; a page larger than [`MAX_SIDE_PT`] either way is brought down to
/// it, keeping its shape; one taller than [`MAX_ASPECT`] widths is shown that
/// tall.
#[must_use]
pub fn shown_size((width, height): (f32, f32)) -> (f32, f32) {
    if !(width.is_finite()
        && height.is_finite()
        && width > 0.0
        && height > 0.0)
    {
        return (1.0, 1.0);
    }
    // The other side in proportion, worked out in double precision: the
    // larger is exact.
    let within = |side: f32, larger: f32| {
        ((f64::from(side) * f64::from(MAX_SIDE_PT) / f64::from(larger))
            as f32)
            .max(1.0)
    };
    let (width, height) = if width.max(height) <= MAX_SIDE_PT {
        (width, height)
    } else if width >= height {
        (MAX_SIDE_PT, within(height, width))
    } else {
        (within(width, height), MAX_SIDE_PT)
    };
    (width, height.min(width * MAX_ASPECT))
}

/// A book's pages, one image block each ([`ImageKind::Page`]), numbered as
/// lines are: page `n` is block `n − 1` and line `n`. How far down the pages
/// a block ends goes by their heights, stacked ([`DrawsPages::stack`]). It
/// shows the bytes it was opened with whatever happens to the file after, and
/// tells from the file's size and time written whether it changed.
pub struct PageView<R: DrawsPages> {
    reader: Arc<R>,
    from: Option<Arc<dyn Freshness>>,
    /// Each page's block, made when first asked for.
    blocks: Box<[OnceLock<Arc<Block>>]>,
}

impl<R: DrawsPages> PageView<R> {
    /// The pages of `reader`, read from no file it could look at again (a
    /// stream's bytes): it never changes.
    #[must_use]
    pub fn new(reader: Arc<R>) -> PageView<R> {
        PageView::over(reader, None)
    }

    /// The pages of `reader`, read from the file `from` stamps (none for a
    /// stream's bytes).
    #[must_use]
    pub fn over(
        reader: Arc<R>,
        from: Option<Arc<dyn Freshness>>,
    ) -> PageView<R> {
        let blocks = (0..reader.count()).map(|_| OnceLock::new()).collect();
        PageView {
            reader,
            from,
            blocks,
        }
    }

    fn count(&self) -> u64 {
        u64::from(self.reader.count())
    }

    /// Whether `id` is one of its pages.
    fn holds(&self, id: BlockId) -> bool {
        id.0 < self.count()
    }
}

impl<R: DrawsPages> Document for PageView<R> {
    fn first(&self) -> Option<BlockId> {
        self.holds(BlockId(0)).then_some(BlockId(0))
    }

    fn last(&self) -> Option<BlockId> {
        self.count().checked_sub(1).map(BlockId)
    }

    fn next(&self, id: BlockId) -> Option<BlockId> {
        let next = BlockId(id.0.checked_add(1)?);
        self.holds(next).then_some(next)
    }

    fn prev(&self, id: BlockId) -> Option<BlockId> {
        let prev = BlockId(id.0.checked_sub(1)?);
        self.holds(prev).then_some(prev)
    }

    /// Page `id`, made once; past the last page, an empty line.
    fn block(&self, id: BlockId) -> Arc<Block> {
        let Some(slot) = usize::try_from(id.0)
            .ok()
            .and_then(|at| self.blocks.get(at))
        else {
            return Arc::new(Block::Line(StyledLine::default()));
        };
        let block = slot.get_or_init(|| {
            let page = R::page(&self.reader, id.0 as u32)
                .expect("a block of the document is one of its pages");
            Arc::new(Block::Image(ImageBlock {
                source: page,
                kind: ImageKind::Page,
            }))
        });
        Arc::clone(block)
    }

    /// The page holding fraction `f` of the pages' height, stacked.
    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        self.reader
            .stack()
            .page_at_fraction(f)
            .map(|page| BlockId(u64::from(page)))
    }

    /// The share of the pages' height, stacked, down to page `id`'s foot.
    fn fraction(&self, id: BlockId) -> f64 {
        match self.last() {
            Some(last) => {
                self.reader.stack().fraction_end(id.0.min(last.0) as u32)
            }
            None => 1.0,
        }
    }

    fn line_number(&self, id: BlockId) -> LineNumber {
        if self.holds(id) {
            LineNumber::Known(id.0 + 1)
        } else {
            LineNumber::NotApplicable
        }
    }

    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        (1..=self.count())
            .contains(&line)
            .then(|| BlockId(line - 1))
    }

    fn total_lines(&self) -> Option<u64> {
        Some(self.count())
    }

    fn len_bytes(&self) -> u64 {
        self.reader.len_bytes()
    }

    fn is_complete(&self) -> bool {
        true
    }

    /// Whether the file it was opened from changed since, by its size and
    /// time written: never [`Grew`](Refresh::Grew).
    fn refresh(&self) -> Refresh {
        self.from
            .as_ref()
            .map_or(Refresh::Unchanged, |from| from.refresh())
    }

    /// Nothing: a page that can't be drawn says why in its place.
    fn take_error(&self) -> Option<String> {
        None
    }

    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        self.holds(id).then_some(id)
    }

    /// Nothing: the pages are pictures. Their text is searched in the text
    /// view.
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }

    /// Looks for whether the book has text, from its first page until one has
    /// some, and ends once that is known.
    fn start_background(&self, notify: Notify) -> Option<Background> {
        let reader = Arc::clone(&self.reader);
        let waking = Arc::clone(&self.reader);
        let (name, stack) = self.reader.reading_thread();
        let census = Background::spawn_with_stack(name, stack, move |stop| {
            notify(Progress::Started);
            reader.layer().look_for_text(&reader, stop);
        })
        .ok()?;
        Some(census.waking(move || waking.layer().wake()))
    }

    fn book(&self) -> Option<Arc<dyn Book>> {
        Some(Arc::new(UnitBook::new(
            Arc::clone(&self.reader),
            self.from.clone(),
            BookView::Pages,
        )))
    }

    /// Its own contents, else the headings its pages read so far show.
    fn headings(&self) -> Option<Arc<dyn Headings>> {
        self.book()?.contents()
    }

    /// Its title.
    fn title(&self) -> Option<String> {
        self.reader.title()
    }
}
