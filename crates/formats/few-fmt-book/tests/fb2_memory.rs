//! An FB2's pictures are held only while they are drawn: none decoded at
//! open, a part told each from its first bytes, none past the bound; and a
//! search through a book of thousands of sections holds what a book keeps.
//! Its own binary, with an allocator that counts.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine;
use common::cpu_time;
use few_doc::book::{RULE, SAID, UnitReader, UnitText, block_id, split};
use few_doc::{
    Anchor, Block, Cancel, CaseMode, Direction, Document, Flow, ImageSource,
    Query,
};
use few_fmt_book::{Fb2File, MAX_BINARY_BYTES};
use few_stream::HeldBytes;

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
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            if new_size >= layout.size() {
                let held = HELD
                    .fetch_add(new_size - layout.size(), Ordering::Relaxed)
                    + new_size
                    - layout.size();
                PEAK.fetch_max(held, Ordering::Relaxed);
            } else {
                HELD.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The bytes held now; the most held since then starts from here.
fn reset() -> usize {
    let held = HELD.load(Ordering::Relaxed);
    PEAK.store(held, Ordering::Relaxed);
    held
}

fn held() -> usize {
    HELD.load(Ordering::Relaxed)
}

fn peak() -> usize {
    PEAK.load(Ordering::Relaxed)
}

/// How large each generated picture is.
const PICTURE: usize = 128 << 10;

/// A picture few reads (an 8×8 PNG), with more bytes after its end, `size`
/// in all.
fn picture(size: usize) -> Vec<u8> {
    let png = base64::engine::general_purpose::STANDARD
        .decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAIAQMAAAD+wSzIAAAAA1BMVEXw0CCo6Kvd\
             AAAAC0lEQVQI12NgQAUAABAAAaHFIcEAAAAASUVORK5CYII=",
        )
        .unwrap();
    let mut picture = png;
    picture.resize(size, 0);
    picture
}

/// Binary `id` holding `base64`.
fn binary(id: &str, base64: &str) -> String {
    format!(
        "<binary id=\"{id}\" content-type=\"image/png\">{base64}</binary>"
    )
}

/// What unit `u` of `doc` says, block by block, its empty lines left out: a
/// picture as `<picture>`, a line as its text after its lead (a heading's
/// `#`).
fn said(doc: &dyn Document, u: u32) -> Vec<String> {
    let mut said = Vec::new();
    let mut at = Some(block_id(u, SAID));
    while let Some(id) = at.filter(|&id| split(id).0 == u) {
        match &*doc.block(id) {
            Block::Image(_) => said.push("<picture>".to_owned()),
            Block::Formed(formed) => {
                let lead: String =
                    formed.lead().row(0, 0).map(|g| g.symbol).collect();
                said.push(lead + formed.line().text());
            }
            block => {
                said.extend(block.as_line().map(|l| l.text().to_owned()))
            }
        }
        at = doc.next(id);
    }
    said.retain(|s| !s.is_empty());
    said
}

/// A book of `sections` in its main body, then `binaries`.
fn book(sections: &str, binaries: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FictionBook \
         xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\" \
         xmlns:l=\"http://www.w3.org/1999/xlink\"><description><title-info>\
         <book-title>Generated</book-title></title-info></description>\
         <body>{sections}</body>{binaries}</FictionBook>"
    )
    .into_bytes()
}

/// The text of unit `u`'s first block of what it says.
fn first_said(doc: &dyn Document, u: u32) -> String {
    doc.block(block_id(u, SAID))
        .as_line()
        .map_or_else(String::new, |l| l.text().to_owned())
}

/// The source of the first picture unit `u` of `doc` shows.
fn picture_of(doc: &dyn Document, u: u32) -> Arc<dyn ImageSource> {
    let mut at = Some(block_id(u, SAID));
    while let Some(id) = at.filter(|&id| split(id).0 == u) {
        if let Some(image) = doc.block(id).as_image() {
            return Arc::clone(&image.source);
        }
        at = doc.next(id);
    }
    panic!("no picture in unit {u}")
}

#[test]
fn binaries_are_decoded_only_when_shown_and_within_bounds() {
    // Two hundred parts, each naming a picture of its own.
    let base64 =
        base64::engine::general_purpose::STANDARD.encode(picture(PICTURE));
    let sections: String = (0..200)
        .map(|i| {
            format!(
                "<section><image l:href=\"#p{i}\" alt=\"p{i}\"/></section>"
            )
        })
        .collect();
    let binaries: String = (0..200)
        .map(|i| {
            format!(
                "<binary id=\"p{i}\" \
                 content-type=\"image/png\">{base64}</binary>"
            )
        })
        .collect();
    let bytes: Arc<[u8]> = book(&sections, &binaries).into();
    drop((sections, binaries, base64));
    let before = reset();
    let file =
        Fb2File::open(HeldBytes::Memory(Arc::clone(&bytes))).expect("an FB2");
    let file = Arc::new(file);
    // Opening decodes none of them.
    let opened = held() - before;
    assert!(opened < PICTURE, "{opened} bytes held once open");
    // Reading part 7 tells its picture from its first bytes and holds none of
    // it: about its text alone.
    file.layer().read(&file, 7, true);
    let read = held() - before - opened;
    assert!(read < 16 << 10, "{read} bytes held for part 7");
    // Drawing it decodes it from the book, and lets it go once drawn.
    let doc = UnitText::new(Arc::clone(&file));
    let source = picture_of(&doc, 7);
    let drawing = reset();
    source.render((8, 8)).unwrap();
    let after = held().saturating_sub(drawing);
    assert!(after < 4 << 10, "{after} bytes held once drawn");
    drop((source, doc, file, bytes));

    // A picture of a hundred mebibytes of base64 is too large to show:
    // refused before anything of it is held.
    let big = format!(
        "<binary id=\"big\" content-type=\"image/png\">{}</binary>",
        "A".repeat(100 << 20)
    );
    let bytes: Arc<[u8]> = book(
        "<section><image l:href=\"#big\" alt=\"big\"/></section>",
        &big,
    )
    .into();
    drop(big);
    let before = reset();
    let file = Arc::new(
        Fb2File::open(HeldBytes::Memory(Arc::clone(&bytes))).expect("an FB2"),
    );
    file.layer().read(&file, 1, true);
    let doc = UnitText::new(Arc::clone(&file));
    let held_most = peak() - before;
    assert_eq!(first_said(&doc, 1), "[image: big — too large to show]");
    assert!(
        (held_most as u64) < MAX_BINARY_BYTES,
        "{held_most} bytes held reading it"
    );
    drop((doc, file, bytes));

    // A part tells each picture it names once, however often it names it, and
    // holds none of it: one of 33 MiB named ten times.
    let base64 =
        base64::engine::general_purpose::STANDARD.encode(picture(33 << 20));
    let images = "<image l:href=\"#big\" alt=\"big\"/>".repeat(10);
    let bytes: Arc<[u8]> = book(
        &format!("<section>{images}</section>"),
        &binary("big", &base64),
    )
    .into();
    let before = reset();
    let file = Arc::new(
        Fb2File::open(HeldBytes::Memory(Arc::clone(&bytes))).expect("an FB2"),
    );
    file.layer().read(&file, 1, true);
    let doc = UnitText::new(Arc::clone(&file));
    assert_eq!(said(&doc, 1), vec!["<picture>"; 10]);
    let read = held() - before;
    assert!(read < 1 << 20, "{read} bytes held for ten of one picture");
    drop((doc, file, bytes));
    // Two such, named in turn twenty times: none of them held either.
    let images =
        "<image l:href=\"#one\" alt=\"one\"/><image l:href=\"#two\" \
         alt=\"two\"/>"
            .repeat(10);
    let bytes: Arc<[u8]> = book(
        &format!("<section>{images}</section>"),
        &(binary("one", &base64) + &binary("two", &base64)),
    )
    .into();
    drop(base64);
    let before = reset();
    let file = Arc::new(
        Fb2File::open(HeldBytes::Memory(Arc::clone(&bytes))).expect("an FB2"),
    );
    file.layer().read(&file, 1, true);
    let doc = UnitText::new(Arc::clone(&file));
    assert_eq!(said(&doc, 1), vec!["<picture>"; 20]);
    let read = held() - before;
    assert!(
        read < 1 << 20,
        "{read} bytes held for two pictures named in turn"
    );
    drop((doc, file, bytes));

    // A section of the main body larger than a part may come from (8 MiB) is
    // cut at its own sections: three chapters of 2.9 MB, two in the first
    // part, the third in the next, under its own rule, its heading at its
    // depth.
    let paragraph = format!("<p>{}</p>", "word ".repeat(12_000));
    let chapters: String = (1..=3)
        .map(|n| {
            format!(
                "<section><title><p>Chapter {n}</p></title>{}</section>",
                paragraph.repeat(48)
            )
        })
        .collect();
    let bytes: Arc<[u8]> = book(
        &format!(
            "<section><title><p>Part One</p></title>{chapters}</section>"
        ),
        "",
    )
    .into();
    drop((paragraph, chapters));
    let file = Arc::new(
        Fb2File::open(HeldBytes::Memory(Arc::clone(&bytes))).expect("an FB2"),
    );
    assert_eq!(file.count(), 3, "the front and two parts");
    for u in 1..3 {
        file.layer().read(&file, u, true);
    }
    let doc = UnitText::new(Arc::clone(&file));
    let rule = doc.block(block_id(2, RULE));
    assert_eq!(rule.as_line().map(|l| l.text()), Some("── Chapter 3 ──"));
    let headings = |u| -> Vec<String> {
        said(&doc, u)
            .into_iter()
            .filter(|s| s.starts_with('#'))
            .collect()
    };
    assert_eq!(headings(1), ["# Part One", "## Chapter 1", "## Chapter 2"]);
    assert_eq!(headings(2), ["## Chapter 3"]);
    drop((doc, file, bytes));

    // A title of a million empty paragraphs: opening holds little more than
    // the book.
    let title = "<p/>".repeat(1_000_000);
    let bytes: Arc<[u8]> = book(
        &format!(
            "<section><title>{title}<p>Chapter</p></title><p>x</p></section>"
        ),
        "",
    )
    .into();
    drop(title);
    let before = reset();
    let file =
        Fb2File::open(HeldBytes::Memory(Arc::clone(&bytes))).expect("an FB2");
    let most = peak() - before;
    assert!(most < 1 << 20, "{most} bytes held opening it");
    drop((file, bytes));

    // Five thousand sections open within a time bound, and a search for a
    // word none of them holds goes through every one holding what a book
    // keeps, and a part's reading.
    let sections: String = (0..5_000)
        .map(|i| {
            format!(
                "<section><title><p>Chapter {i}</p></title><p>The path went \
                 on past the \
                 {i}th gate, under trees.</p><p>Then it turned.</p></section>"
            )
        })
        .collect();
    let bytes: Arc<[u8]> = book(&sections, "").into();
    drop(sections);
    let started = cpu_time();
    let file = Arc::new(
        Fb2File::open(HeldBytes::Memory(Arc::clone(&bytes))).expect("an FB2"),
    );
    let took = cpu_time() - started;
    assert!(took < Duration::from_secs(2), "opened in {took:?} of work");
    let doc = UnitText::new(Arc::clone(&file));
    let before = reset();
    let query = Query::new("owl", CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut found = 0;
    doc.search(
        &query,
        Anchor::start(doc.first().unwrap()),
        Direction::Forward,
        &cancel,
        &mut |_| {
            found += 1;
            Flow::Continue
        },
    );
    assert_eq!(found, 0);
    let held_most = peak() - before;
    assert!(
        held_most <= <Fb2File as UnitReader>::KEPT_BYTES + (8 << 20),
        "{held_most} bytes held searching"
    );
}
