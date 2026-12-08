//! What the layouts a [`LayoutCache`] keeps take from the heap, measured
//! through the global allocator: its own binary. A table row's layout takes
//! bytes for every cell, so a row of many cells takes megabytes, and the
//! cache keeps such layouts within a budget of 64 MiB.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use few_doc::table::{TableColumns, TableRow};
use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Document, Flow, FormedLine,
    ImageZoom, LayoutCache, LayoutOpts, Lead, LineNumber,
    MAX_LINKS_PER_BLOCK, Match, PageMargins, Query, Refresh, StyledLine,
    TableOpts, Wrap,
};
use ratatui_core::style::Style;

/// Counts the bytes a thread takes from the heap and gives back, while it
/// asks to be counted.
struct Counted;

thread_local! {
    /// Whether this thread's allocations are counted.
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    /// The bytes this thread took from the heap less those it gave back,
    /// while counted.
    static HELD: Cell<isize> = const { Cell::new(0) };
}

/// Counts `bytes` taken (or, below 0, given back).
fn count(bytes: isize) {
    let _ = COUNTING.try_with(|counting| {
        if counting.get() {
            let _ = HELD.try_with(|held| held.set(held.get() + bytes));
        }
    });
}

/// A size as a count of bytes taken.
fn taken(size: usize) -> isize {
    isize::try_from(size).unwrap_or(isize::MAX)
}

// SAFETY: every call goes to the system allocator as it is; only counts are
// kept besides, in thread-locals that never allocate. Zeroed allocations and
// reallocations go through `alloc` and `dealloc`.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(taken(layout.size()));
        // SAFETY: as the caller promised for `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(-taken(layout.size()));
        // SAFETY: as the caller promised for `at` and `layout`.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// The bytes `f` takes from the heap on this thread and holds on to.
fn held(f: impl FnOnce()) -> isize {
    HELD.with(|held| held.set(0));
    COUNTING.with(|counting| counting.set(true));
    f();
    COUNTING.with(|counting| counting.set(false));
    HELD.with(Cell::get)
}

/// The budget the cache keeps table rows' layouts within.
const BUDGET: isize = 64 << 20;

/// A document of `n` table rows, every one of them `row`, block ids their
/// indices.
struct Rows {
    row: Arc<Block>,
    n: u64,
}

impl Rows {
    /// `n` rows of `cells` empty cells each.
    fn of_empty_cells(cells: usize, n: u64) -> Rows {
        Rows::of_cells(&vec![""; cells], n)
    }

    /// `n` rows of the cells `cells`.
    fn of_cells(cells: &[&str], n: u64) -> Rows {
        let mut row = TableRow::new(Arc::new(TableColumns::new(
            Vec::new(),
            Vec::new(),
        )));
        for cell in cells {
            row.push(cell, Style::new());
            row.end_cell();
        }
        Rows {
            row: Arc::new(Block::TableRow(Box::new(row))),
            n,
        }
    }
}

impl Document for Rows {
    fn first(&self) -> Option<BlockId> {
        (self.n > 0).then_some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        self.n.checked_sub(1).map(BlockId)
    }
    fn next(&self, id: BlockId) -> Option<BlockId> {
        (id.0 + 1 < self.n).then_some(BlockId(id.0 + 1))
    }
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        id.0.checked_sub(1).map(BlockId)
    }
    fn block(&self, _: BlockId) -> Arc<Block> {
        Arc::clone(&self.row)
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        self.first()
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.n as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        LineNumber::Known(id.0 + 1)
    }
    fn block_for_line(&self, _: u64) -> Option<BlockId> {
        None
    }
    fn total_lines(&self) -> Option<u64> {
        Some(self.n)
    }
    fn len_bytes(&self) -> u64 {
        0
    }
    fn is_complete(&self) -> bool {
        true
    }
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
}

/// Cells cut, a column up to 10 cells wide, a row up to 10 lines tall.
fn opts() -> LayoutOpts {
    LayoutOpts {
        width: 80,
        wrap: Wrap::Chop,
        tab_width: 8,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts {
            column_cap: 10,
            row_cap: 10,
            rules: false,
        },
        page_margins: PageMargins::default(),
    }
}

/// Whether asking `cache` for block `id` of `doc` laid it out anew, rather
/// than finding it kept.
fn laid_out_anew(cache: &mut LayoutCache, doc: &Rows, id: u64) -> bool {
    let before = cache.rows_laid_out();
    let _ = cache.get(doc, BlockId(id), opts());
    cache.rows_laid_out() > before
}

#[test]
fn the_table_layouts_kept_and_their_links_stay_within_their_budget() {
    // Rows of 900,000 cells, whose layouts take about 19 MiB each: three are
    // kept.
    let doc = Rows::of_empty_cells(900_000, 6);
    let mut cache = LayoutCache::new(1024);
    let one = held(|| assert!(laid_out_anew(&mut cache, &doc, 0)));
    let more = held(|| {
        assert!(laid_out_anew(&mut cache, &doc, 1));
        assert!(laid_out_anew(&mut cache, &doc, 2));
        // Row 0 used again: row 1 is now the one used longest ago, and goes
        // for row 3.
        assert!(!laid_out_anew(&mut cache, &doc, 0));
        assert!(laid_out_anew(&mut cache, &doc, 3));
        for kept in [0, 2, 3] {
            assert!(
                !laid_out_anew(&mut cache, &doc, kept),
                "row {kept} is kept"
            );
        }
        assert!(laid_out_anew(&mut cache, &doc, 1), "row 1 went");
        assert!(laid_out_anew(&mut cache, &doc, 4));
        assert!(laid_out_anew(&mut cache, &doc, 5));
    });
    let mib = |bytes: isize| bytes as f64 / f64::from(1 << 20);
    assert!(
        one + more <= BUDGET + one,
        "{:.1} MiB held, {:.1} MiB a layout",
        mib(one + more),
        mib(one)
    );

    {
        // Rows of one cell naming as many files as a row links: the links
        // take nearly all of a row's layout, about 10 KiB, so the 8,000 rows
        // laid out would take a quarter more than the budget.
        let cell = "a/b ".repeat(MAX_LINKS_PER_BLOCK);
        let rows = 8_000;
        let doc = Rows::of_cells(&[&cell], rows);
        let mut cache = LayoutCache::new(10_000);
        cache.detect_links(true);
        let one = held(|| {
            let laid = cache.get(&doc, BlockId(0), opts());
            assert_eq!(laid.links.len(), MAX_LINKS_PER_BLOCK);
        });
        let more = held(|| {
            for id in 1..rows {
                let _ = cache.get(&doc, BlockId(id), opts());
            }
        });
        // The cache's own entries, a hundred bytes or so each, are no
        // layout's.
        let entries = 1 << 20;
        let mib = |bytes: isize| bytes as f64 / f64::from(1 << 20);
        assert!(
            one + more <= BUDGET + one + entries,
            "{:.1} MiB held, {:.1} KiB a layout",
            mib(one + more),
            one as f64 / 1024.0
        );
    }

    {
        // A row of ten cells, kept; then one of 3,500,000 cells, whose layout
        // takes about 73 MiB.
        let small = Rows::of_empty_cells(10, 1);
        let huge = Rows::of_empty_cells(3_500_000, 2);
        let mut cache = LayoutCache::new(1024);
        assert!(laid_out_anew(&mut cache, &small, 0));
        let kept = held(|| {
            let laid = cache.get(&huge, BlockId(1), opts());
            let row = laid.table().expect("a table row's layout");
            assert_eq!(
                row.natural().len(),
                3_500_000,
                "all of it is laid out"
            );
        });
        assert!(
            kept < 1 << 20,
            "{kept} bytes held after the layout was let go"
        );
        assert!(laid_out_anew(&mut cache, &huge, 1), "laid out again");
        // What was kept stays.
        assert!(!laid_out_anew(&mut cache, &small, 0));
    }
}

#[test]
fn a_formed_lines_heap_bytes_are_the_bytes_it_holds() {
    // A list item's text in two spans, one of them a link, under a lead of
    // two styles: a quote's bar, then a bullet.
    let mut formed = None;
    let held = held(|| {
        let mut line = StyledLine::default();
        line.push("an item that says ", Style::new());
        line.push_linked(
            "where to look",
            Style::new().bold(),
            "https://example.com/a",
        );
        let lead = Lead::new(
            &[("│ ", Style::new().dim()), ("• ", Style::new())],
            &[("│ ", Style::new().dim())],
        );
        formed = Some(Box::new(FormedLine::new(line, lead)));
    });
    let formed = formed.expect("made");
    assert_eq!(
        formed.heap_bytes(),
        usize::try_from(held).expect("held some")
    );
}
