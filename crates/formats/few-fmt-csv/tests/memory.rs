//! What a table takes from the heap, measured through the global allocator:
//! its own binary. Searching a table's cells takes nothing per record, and
//! the rows kept stay within their budget.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use few_doc::{
    Anchor, BlockId, Cancel, CaseMode, Direction, Document, Flow, Query,
};
use few_fmt_csv::{CsvDocument, CsvSettings, NameHint};
use few_stream::MemStore;

/// Counts the allocations of a thread, and the bytes it takes and gives back,
/// while it asks to be counted.
struct Counted;

thread_local! {
    /// Whether this thread's allocations are counted.
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    /// The allocations counted on this thread.
    static MADE: Cell<usize> = const { Cell::new(0) };
    /// The bytes this thread took from the heap less those it gave back,
    /// while counted.
    static HELD: Cell<isize> = const { Cell::new(0) };
}

/// Counts `made` allocations, and `bytes` taken (or, below 0, given back).
fn count(made: usize, bytes: isize) {
    let _ = COUNTING.try_with(|counting| {
        if counting.get() {
            let _ = MADE.try_with(|m| m.set(m.get() + made));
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
        count(1, taken(layout.size()));
        // SAFETY: as the caller promised for `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(0, -taken(layout.size()));
        // SAFETY: as the caller promised for `at` and `layout`.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// The allocations `f` makes on this thread, and the bytes it holds on to.
fn counted(f: impl FnOnce()) -> (usize, isize) {
    MADE.with(|made| made.set(0));
    HELD.with(|held| held.set(0));
    COUNTING.with(|counting| counting.set(true));
    f();
    COUNTING.with(|counting| counting.set(false));
    (MADE.with(Cell::get), HELD.with(Cell::get))
}

/// The allocations `f` makes on this thread.
fn allocations_of(f: impl FnOnce()) -> usize {
    counted(f).0
}

/// `bytes` opened as a `.csv` file, walked through.
fn walked(bytes: Vec<u8>) -> CsvDocument {
    let doc = CsvDocument::open(
        Arc::new(MemStore::new(bytes)),
        Path::new("table.csv"),
        NameHint::Csv,
        CsvSettings::default(),
    )
    .unwrap();
    let walking = doc.start_background(Arc::new(|_| {})).unwrap();
    while !walking.is_finished() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    doc
}

#[test]
fn searching_a_table_takes_nothing_per_record() {
    // 200 000 records of two lines each, about 6 MB, walked through.
    let mut bytes = b"n,note,x\n".to_vec();
    for n in 0..200_000 {
        bytes.extend_from_slice(
            format!("{n},\"a note\nover two lines\",x\n").as_bytes(),
        );
    }
    let doc = walked(bytes);
    let query = Query::new("nowhere", CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let search = || {
        let mut hits = 0;
        doc.search(
            &query,
            Anchor::start(BlockId(0)),
            Direction::Forward,
            &cancel,
            &mut |_| {
                hits += 1;
                Flow::Continue
            },
        );
        hits
    };
    // The first search makes the buffers and the pattern's own.
    assert_eq!(search(), 0);
    let made = allocations_of(|| assert_eq!(search(), 0));
    // Fewer than one for each hundred records: only the record starts of each
    // stride, found as the search steps into it.
    assert!(made < 2000, "the search took {made} allocations");
}

#[test]
fn the_rows_kept_hold_no_more_than_their_budget() {
    // 150 records of 8,700 cells, over half a MiB of text each: more than the
    // 64 MiB of rows a table keeps. A row's text and its cells' ends grow
    // cell by cell, so what they take grows past what they hold, up to a MiB
    // of text.
    let cell = format!(",{}", "x".repeat(63));
    let mut bytes = Vec::new();
    for n in 0..150 {
        bytes.extend_from_slice(n.to_string().as_bytes());
        bytes.extend_from_slice(cell.repeat(8700).as_bytes());
        bytes.push(b'\n');
    }
    let doc = walked(bytes);
    let ids: Vec<BlockId> =
        std::iter::successors(doc.first(), |&id| doc.next(id)).collect();
    assert_eq!(ids.len(), 150);
    let (_, held) = counted(|| {
        for &id in &ids {
            drop(doc.block(id));
        }
    });
    // Within the budget, and a row past it while the last one read is kept.
    let most = (64 << 20) + (1 << 20) + (64 << 10);
    assert!(held <= most, "the rows read hold {held} bytes");
}
