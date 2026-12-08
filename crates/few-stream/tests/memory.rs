//! What few-stream takes from the heap, measured through the global
//! allocator: its own binary.
//!
//! - Walking blocks is a hot path: every scroll step and every line laid
//!   out asks for the block before or after one. The segmenter reads
//!   through a buffer of its own, so finding a block allocates nothing
//!   (counted on the test's thread only).
//! - A spool keeps the first bytes of a stream in memory mapped from the
//!   system, not taken from the heap: the heap's allocator keeps freed
//!   blocks of that size for reuse, so a spool given up (a picture that
//!   came through it opened and holds its own copy) would stay in the
//!   process's memory (counted for the whole process).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use few_stream::{ByteStore, MemStore, Segmenter, Spool, Spooled};

/// Counts the allocations of a thread while it asks to be counted, and the
/// bytes the process holds.
struct Counted;

thread_local! {
    /// Whether this thread's allocations are counted.
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    /// The allocations counted on this thread.
    static MADE: Cell<usize> = const { Cell::new(0) };
}

/// The bytes the process holds from the heap.
static HELD: AtomicUsize = AtomicUsize::new(0);

fn count() {
    let _ = COUNTING.try_with(|counting| {
        if counting.get() {
            let _ = MADE.try_with(|made| made.set(made.get() + 1));
        }
    });
}

// SAFETY: every call goes to the system allocator as it is; only counts
// are kept besides, in an atomic and in thread-locals that never allocate.
// Zeroed allocations and reallocations go through `alloc` and `dealloc`.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: as the caller promised for `layout`.
        let at = unsafe { System.alloc(layout) };
        if !at.is_null() {
            HELD.fetch_add(layout.size(), Ordering::SeqCst);
        }
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: as the caller promised for `at` and `layout`.
        unsafe { System.dealloc(at, layout) };
        HELD.fetch_sub(layout.size(), Ordering::SeqCst);
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// The allocations `f` makes on this thread.
fn allocations(f: impl FnOnce()) -> usize {
    MADE.with(|made| made.set(0));
    COUNTING.with(|counting| counting.set(true));
    f();
    COUNTING.with(|counting| counting.set(false));
    MADE.with(Cell::get)
}

/// Short lines, then a line of 300 KiB (cut into segments), then short
/// lines again, with a few `\r\n` endings among them.
fn text() -> Vec<u8> {
    let mut bytes = Vec::new();
    for i in 0..2000 {
        let ending: &[u8] = if i % 7 == 0 { b"\r\n" } else { b"\n" };
        bytes.extend_from_slice(format!("line {i} of some text").as_bytes());
        bytes.extend_from_slice(ending);
    }
    bytes.extend(std::iter::repeat_n(b'x', 300 * 1024));
    bytes.push(b'\n');
    for i in 0..2000 {
        bytes.extend_from_slice(format!("after {i}\n").as_bytes());
    }
    bytes
}

#[test]
fn finding_blocks_allocates_nothing() {
    let store = MemStore::new(text());
    let len = store.len();
    let segmenter = Segmenter::default();
    // Every block start, walked forward before counting.
    let mut starts = Vec::new();
    let mut at = segmenter.first(&store);
    while let Some(id) = at {
        starts.push(id);
        at = segmenter.next(&store, id).unwrap();
    }
    assert!(starts.len() > 4000, "{} blocks", starts.len());
    let middle_of_the_long_line = starts[2000] + 100 * 1024 + 17;

    let made = allocations(|| {
        for &id in &starts {
            segmenter.next(&store, id).unwrap();
            segmenter.prev(&store, id).unwrap();
            segmenter.range(&store, id).unwrap();
            segmenter.is_line_start(&store, id).unwrap();
        }
        for offset in [0, 5, middle_of_the_long_line, len - 1, len, len + 10]
        {
            segmenter.start_of(&store, offset).unwrap();
            segmenter.next(&store, offset).unwrap();
            segmenter.prev(&store, offset).unwrap();
        }
        segmenter.last(&store).unwrap();
    });
    assert_eq!(made, 0, "allocations while finding blocks");
}

#[test]
fn a_spool_keeps_its_memory_part_off_the_heap() {
    const MIB: u64 = 1 << 20;
    let before = HELD.load(Ordering::SeqCst);
    // 16 MiB, all kept in memory, from a source that holds nothing.
    let (tell, told) = mpsc::channel();
    let store = Spool::new()
        .memory_limit(16 * MIB)
        .start(io::repeat(b'x').take(16 * MIB), move |report| {
            let _ = tell.send(report);
        })
        .unwrap();
    loop {
        match told.recv_timeout(Duration::from_secs(10)) {
            Ok(Spooled::Ended { error, .. }) => {
                break assert_eq!(error, None);
            }
            Ok(Spooled::Grew { .. }) => {}
            Err(e) => panic!("the spooler said nothing: {e}"),
        }
    }
    store.refresh().unwrap();
    assert_eq!(store.in_memory(), 16 * MIB);
    // At most the spooler's read buffer, if its thread has not ended yet,
    // and a little besides.
    let held = HELD.load(Ordering::SeqCst).saturating_sub(before);
    assert!(held < 2 * MIB as usize, "{held} bytes of the heap held");
}
