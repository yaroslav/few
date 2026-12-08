//! What opening a large markdown file holds: its own binary, with an
//! allocator that counts.
//!
//! `tests/fixtures/doc.md` is a small document made for tests, shaped like a
//! project's README.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use few_doc::Document;
use few_fmt_md::{MAX_MARKDOWN_BYTES, MarkdownFormat};
use few_fmt_syntax::{SyntaxAssets, global};
use few_format::{Format, Input, OpenCx, OpenError};
use few_stream::MemStore;

/// The system's allocator, counting the bytes held and the most held since
/// the last [`reset`].
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is passed on unchanged.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let held = HELD.fetch_add(layout.size(), Ordering::Relaxed)
                + layout.size();
            PEAK.fetch_max(held, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) };
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(
        &self,
        ptr: *mut u8,
        layout: Layout,
        new_size: usize,
    ) -> *mut u8 {
        // SAFETY: the caller's contract is passed on unchanged.
        let moved = unsafe { System.realloc(ptr, layout, new_size) };
        if !moved.is_null() {
            HELD.fetch_sub(layout.size(), Ordering::Relaxed);
            let held = HELD.fetch_add(new_size, Ordering::Relaxed) + new_size;
            PEAK.fetch_max(held, Ordering::Relaxed);
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The bytes held now, and the most held since then.
fn reset() -> usize {
    let held = HELD.load(Ordering::Relaxed);
    PEAK.store(held, Ordering::Relaxed);
    held
}

/// The most a preview may hold while it opens.
const PLAN: usize = 1 << 30;

/// Markdown `text` opened by `format` as standard input is once it is all in:
/// the outcome, the most held meanwhile and what is held once it is open.
fn opened_by(
    format: &MarkdownFormat,
    text: String,
) -> (Result<Arc<dyn Document>, OpenError>, usize, usize) {
    // The syntax assets a code block loads once for the whole process: not
    // the file's.
    global().get_or_init(SyntaxAssets::load);
    let store = Arc::new(MemStore::new(text.into_bytes()));
    let before = reset();
    let doc = format.open(
        Input::Stream {
            store,
            name: "stdin".to_owned(),
            hint: None,
        },
        &OpenCx::default(),
    );
    let peak = PEAK.load(Ordering::Relaxed) - before;
    let held = HELD.load(Ordering::Relaxed).saturating_sub(before);
    (doc, peak, held)
}

/// Markdown `text` opened as few opens it.
fn opened(
    text: String,
) -> (Result<Arc<dyn Document>, OpenError>, usize, usize) {
    opened_by(&MarkdownFormat::default(), text)
}

/// `n` KiB of one-letter table cells, two hundred a row.
fn cells(kib: usize) -> String {
    let mut cells = format!("|{}\n|{}\n", "a|".repeat(200), "-|".repeat(200));
    while cells.len() < kib << 10 {
        cells.push('|');
        cells.push_str(&"b|".repeat(200));
        cells.push('\n');
    }
    cells
}

#[test]
fn markdown_opens_within_what_a_preview_may_hold() {
    // Documentation: a README-shaped document again and again, 8 MiB of it.
    // What opening it holds at most, and once open, grows with the file: at
    // the largest file shown as a preview, it stays within the gigabyte a
    // preview may hold.
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/doc.md");
    let shaped = std::fs::read_to_string(path).unwrap();
    let mut text = String::new();
    while text.len() < 8 << 20 {
        text.push_str(&shaped);
        text.push_str("\n\n");
    }
    let at_the_largest = MAX_MARKDOWN_BYTES as f64 / text.len() as f64;
    let (doc, peak, held) = opened(text);
    let doc = doc.unwrap();
    let (peak, held) =
        (peak as f64 * at_the_largest, held as f64 * at_the_largest);
    println!(
        "doc-like markdown at the largest: peak {} MiB, held {} MiB",
        peak as usize >> 20,
        held as usize >> 20
    );
    let lines = doc.total_lines().unwrap();
    assert!(lines > 50_000, "{lines} lines");
    assert!(peak < PLAN as f64, "peak {} MiB", peak as usize >> 20);
    assert!(held < PLAN as f64, "held {} MiB", held as usize >> 20);
    drop(doc);
    // Dense markup costs the page's tree hundreds of bytes a character.
    // One-letter table cells, from a size that opens within 64 MiB to one the
    // plan refuses, hold no more than that and an eighth for what the plan
    // doesn't count (the parser's events in flight, the looks, rounding),
    // whether they open or not.
    let within = 64 << 20;
    let format = MarkdownFormat::default().with_memory(within as u64);
    let (mut open, mut refused) = (false, false);
    for kib in (256..=512).step_by(32) {
        let (doc, peak, _) = opened_by(&format, cells(kib));
        println!(
            "{kib} KiB of cells: peak {} MiB, open {}",
            peak >> 20,
            doc.is_ok()
        );
        assert!(
            peak <= within + within / 8,
            "{kib} KiB: peak {} MiB",
            peak >> 20
        );
        match doc {
            Ok(_) => open = true,
            Err(OpenError::TooLarge(_)) => refused = true,
            Err(e) => panic!("{kib} KiB: {e}"),
        }
    }
    assert!(open && refused, "the plan binds between the sizes tried");
    // Sixteen megabytes of emphasis are refused before they are parsed.
    let emphasis = "*a* ".repeat(4 << 20);
    let size = emphasis.len();
    let (doc, peak, _) = opened(emphasis);
    println!("dense emphasis: peak {} MiB", peak >> 20);
    assert!(matches!(doc, Err(OpenError::TooLarge(_))));
    assert!(peak < 2 * size, "peak {} MiB", peak >> 20);
}
