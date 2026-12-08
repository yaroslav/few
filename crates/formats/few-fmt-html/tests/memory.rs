//! What opening a large page holds: its own binary, with an allocator that
//! counts.
//!
//! `tests/fixtures/doc.html` is a small document made for tests, shaped like
//! a project's README, made a page: `pandoc -f gfm -t html5 -s --metadata
//! title=Doc doc.md` (pandoc 3.12.1), of few-fmt-md's
//! `tests/fixtures/doc.md`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use few_doc::Document;
use few_fmt_html::{HtmlDocument, HtmlFormat, HtmlSettings};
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

/// A page of about `size` bytes that reads as documentation does: a
/// README-shaped document made a page (`tests/fixtures/doc.html`), its body
/// repeated.
fn doc_like(size: usize) -> Vec<u8> {
    let path =
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/doc.html");
    let shaped = std::fs::read_to_string(path).unwrap();
    let body = shaped.find("<body>").unwrap() + "<body>".len();
    let end = shaped.rfind("</body>").unwrap();
    let mut page = shaped[..body].to_owned();
    while page.len() < size {
        page.push_str(&shaped[body..end]);
    }
    page.push_str(&shaped[end..]);
    page.into_bytes()
}

/// A page of about `size` bytes of tables, a node every few bytes: a line,
/// then a table of forty rows of four short cells, again and again.
fn table_dense(size: usize) -> Vec<u8> {
    let mut page = String::from("<!doctype html><title>Stock</title>\n");
    let mut n = 0u32;
    while page.len() < size {
        page.push_str("<p>The stock this week:</p>\n<table>\n");
        page.push_str(
            "<tr><th>Item</th><th>Qty</th><th>Price</th><th>Note</th></tr>\n",
        );
        for _ in 0..40 {
            n += 1;
            page.push_str(&format!(
                "<tr><td>item {n}</td><td>{}</td><td>{}.{:02}</td><td>in</td>\
                 </tr>\n",
                n % 97,
                n % 50,
                n % 100
            ));
        }
        page.push_str("</table>\n");
    }
    page.into_bytes()
}

/// Opens `page` as a preview: the most held meanwhile and what the document
/// holds, as times the page's size, and its lines.
fn opened(page: &[u8]) -> (f64, f64, usize) {
    // The syntax assets a code block loads once for the whole process: not
    // the page's.
    global().get_or_init(SyntaxAssets::load);
    let before = reset();
    let doc =
        HtmlDocument::lower(page, None, &HtmlSettings::default()).unwrap();
    let peak = PEAK.load(Ordering::Relaxed) - before;
    let held = HELD.load(Ordering::Relaxed) - before;
    let lines = doc.total_lines().unwrap_or(0) as usize;
    drop(doc);
    let size = page.len() as f64;
    (peak as f64 / size, held as f64 / size, lines)
}

/// Opens `page` as few opens a page that came in whole, its preview planned
/// to hold `memory` bytes at most: whether it opened, its lines, and the most
/// held meanwhile.
fn opened_within(page: Vec<u8>, memory: u64) -> (bool, usize, usize) {
    // The syntax assets a code block loads once for the whole process: not
    // the page's.
    global().get_or_init(SyntaxAssets::load);
    let store = Arc::new(MemStore::new(page));
    let before = reset();
    let input = Input::Stream {
        store,
        name: "page".to_owned(),
        hint: None,
    };
    let doc = HtmlFormat::new(HtmlSettings::default())
        .with_memory(memory)
        .open(input, &OpenCx::default());
    let peak = PEAK.load(Ordering::Relaxed) - before;
    match doc {
        Ok(doc) => (true, doc.total_lines().unwrap_or(0) as usize, peak),
        Err(OpenError::TooLarge(_)) => (false, 0, peak),
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn pages_hold_no_more_than_planned_and_dense_tables_a_few_times_their_size() {
    // Documentation, a README-shaped page again and again (highlighted code,
    // links, a table, a picture's line and a footnote), from sizes its plan
    // lets open to sizes it refuses. The plan (the page, its text, a node for
    // each tag and each run of text between them, what is held back, and then
    // what is left for the blocks) is what keeps a preview within what it may
    // hold: opening a page holds no more than that, and an eighth for what
    // the plan doesn't count (the parser's buffers, the looks, rounding),
    // whether it opens or not.
    let within: u64 = 32 << 20;
    let (mut open, mut refused) = (false, false);
    for mib in (1..=7).step_by(2) {
        let page = doc_like(mib << 20);
        let size = page.len();
        let (opened, lines, peak) = opened_within(page, within);
        println!(
            "{mib} MiB of documentation: peak {} MiB, open {opened}",
            peak >> 20
        );
        assert!(
            peak as u64 <= within + within / 8,
            "{mib} MiB: peak {} MiB",
            peak >> 20
        );
        if opened {
            assert!(lines > size / 400, "{mib} MiB: {lines} lines");
            open = true;
        } else {
            refused = true;
        }
    }
    assert!(open && refused, "the plan binds between the sizes tried");
    // A row of four short cells in every 65 bytes: each row a block of its
    // own, its cells in its table's grid, and the page's tree beside them
    // while it is lowered. At the largest page shown as a page, still under a
    // gigabyte at the peak.
    let page = table_dense(4 << 20);
    let (peak, held, lines) = opened(&page);
    println!(
        "table-dense page: peak {peak:.2}×, held {held:.2}×, {lines} lines"
    );
    assert!(lines > page.len() / 100, "{lines} lines");
    assert!(peak < 13.0, "peak {peak:.2}× the page");
    assert!(held < 7.0, "held {held:.2}× the page");
}
