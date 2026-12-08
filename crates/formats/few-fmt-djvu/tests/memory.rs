//! What drawing a page holds, measured: every allocation of the process
//! counted, and the most it holds at once while a page is drawn compared with
//! what few planned before drawing it, for each kind of page DjVu has.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use djvu_rs::Bitmap;
use few_doc::ImageSource;
use few_doc::book::{ReadUnit, UnitReader};
use few_fmt_djvu::{DjvuFile, DjvuPageImage};
use few_stream::MemStore;
use image::codecs::jpeg::JpegEncoder;

use common::iff::{bundled, chunk, info, packed, page, with_chunk};
use common::{fixture, lines_page, outlined, paragraphs_page, words_page};

/// Counts the bytes the process holds, and the most it held.
struct Counted;

static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

fn grown(by: usize) {
    let now = HELD.fetch_add(by, Ordering::SeqCst) + by;
    MOST.fetch_max(now, Ordering::SeqCst);
}

fn shrunk(by: usize) {
    HELD.fetch_sub(by, Ordering::SeqCst);
}

// SAFETY: every call goes to the system allocator as it is; only the counts
// are kept besides.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised for `layout`.
        let at = unsafe { System.alloc(layout) };
        if !at.is_null() {
            grown(layout.size());
        }
        at
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised for `layout`.
        let at = unsafe { System.alloc_zeroed(layout) };
        if !at.is_null() {
            grown(layout.size());
        }
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: as the caller promised for `at` and `layout`.
        unsafe { System.dealloc(at, layout) };
        shrunk(layout.size());
    }

    unsafe fn realloc(
        &self,
        at: *mut u8,
        layout: Layout,
        size: usize,
    ) -> *mut u8 {
        // SAFETY: as the caller promised for `at`, `layout` and `size`.
        let moved = unsafe { System.realloc(at, layout, size) };
        if !moved.is_null() {
            // Growing, the old block and the new one are both held for a
            // moment.
            if size > layout.size() {
                grown(size);
                shrunk(layout.size());
            } else {
                shrunk(layout.size() - size);
            }
        }
        moved
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

/// Taken by each test while it measures: the counts are the whole process's.
static MEASURING: Mutex<()> = Mutex::new(());

/// What a drawing may leave held besides its picture: djvu-rs notes each
/// drawing's layers in a list of its own, a few words each, pruned as it
/// grows.
const LEFT_BEHIND: usize = 64 << 10;

/// A page whose background is the JPEG of a picture `width` by `height`, at
/// 300 dpi.
fn jpeg_page(width: u32, height: u32) -> Vec<u8> {
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|i| {
            [(i % 251) as u8, (i % 241) as u8, (i / width % 239) as u8]
        })
        .collect();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), 80)
        .encode(&pixels, width, height, image::ExtendedColorType::Rgb8)
        .unwrap();
    page(&[
        info(width as u16, height as u16, 300, 1),
        chunk(b"BGjp", &jpeg),
    ])
}

/// The pages of the file in `bytes`.
fn opened(bytes: Vec<u8>) -> Arc<DjvuFile> {
    DjvuFile::open(few_stream::HeldBytes::Memory(bytes.into()), None).unwrap()
}

#[test]
fn a_page_holds_no_more_than_its_plan() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    let files = [
        ("made.djvu", common::opened(&fixture("made.djvu"))),
        ("alice.djvu", common::opened(&fixture("alice.djvu"))),
        ("a JPEG page", opened(jpeg_page(1200, 1600))),
    ];
    for (name, file) in &files {
        for u in 0..file.count() {
            let (w, h) = file.pixels(u);
            for (share, size) in [
                ("1x", (w, h)),
                ("1/2x", (w.div_ceil(2), h.div_ceil(2))),
                ("1/4x", (w.div_ceil(4), h.div_ceil(4))),
            ] {
                let page = DjvuPageImage::new(Arc::clone(file), u).unwrap();
                let planned = page.planned(size);
                let before = HELD.load(Ordering::SeqCst);
                MOST.store(before, Ordering::SeqCst);
                let drawn = page.render(size).unwrap_or_else(|e| {
                    panic!("{name} page {u} at {share}: {e}")
                });
                let most = MOST.load(Ordering::SeqCst) - before;
                let after =
                    HELD.load(Ordering::SeqCst).saturating_sub(before);
                let picture = drawn.pixels.capacity();
                eprintln!(
                    "{name} page {} at {share} {size:?}: held at \
                     most {most}, planned {planned}",
                    u + 1
                );
                assert!(
                    most as u64 <= planned,
                    "{name} page {} at {share}: held {most}, \
                     planned {planned}",
                    u + 1
                );
                assert!(
                    after <= picture + LEFT_BEHIND,
                    "{name} page {} at {share}: {after} held after, the \
                     picture {picture}",
                    u + 1
                );
                drop(drawn);
            }
        }
    }

    // A page's text of a megabyte with 60,000 lines each claiming all of it:
    // read holding little more than the text.
    let bomb = opened(common::zone_bomb());
    let before = HELD.load(Ordering::SeqCst);
    MOST.store(before, Ordering::SeqCst);
    let read = bomb.layer().read(&*bomb, 0, false);
    let most = MOST.load(Ordering::SeqCst) - before;
    assert!(read.has_text());
    assert!(most < 32 << 20, "reading the zone bomb held {most}");
    drop(read);

    // Files whose outline or metadata unpack to far more than they are: 846
    // bytes of outline holding 16.6 million empty bookmarks (116 MB
    // unpacked), and 99 bytes of metadata unpacking to 16 MiB of `(`. Each
    // opens holding little.
    let outline = outlined(&packed("outline-tree.bzz"), 1);
    let metadata = page(&[
        info(100, 100, 300, 1),
        chunk(b"METz", &packed("parens.bzz")),
    ]);
    for (name, bytes) in
        [("the outline", outline), ("the metadata", metadata)]
    {
        let size = bytes.len();
        let before = HELD.load(Ordering::SeqCst);
        MOST.store(before, Ordering::SeqCst);
        let file = opened(bytes);
        let most = MOST.load(Ordering::SeqCst) - before;
        let held = HELD.load(Ordering::SeqCst).saturating_sub(before);
        eprintln!(
            "opening {name} ({size} bytes): held at most {most}, then {held}"
        );
        assert!(file.title().is_none());
        assert!(few_doc::book::BookReader::contents(&*file).is_none());
        // The file's bytes, the copy djvu-rs parses, and what both pages say.
        assert!(
            most < size * 4 + (1 << 20) && held < size * 2 + (256 << 10),
            "opening {name} held at most {most}, then {held}"
        );
    }

    // A file of 32 MiB with an outline, held as a mapping, as a snapshot of a
    // file is: opened holding the copies djvu-rs makes of its page's chunks
    // and little more. The outline's chunk is renamed in a private copy of
    // the mapping, which takes no copy of the file.
    let navm = djvu_rs::bzz_encode::bzz_encode(&[
        0, 1, 0, 0, 0, 1, b'A', 0, 0, 2, b'#', b'1',
    ]);
    let filler =
        page(&[info(100, 100, 300, 1), chunk(b"Sjbz", &vec![7; 32 << 20])]);
    let bytes = with_chunk(bundled(&[filler]), b"NAVM", &navm);
    let size = bytes.len();
    let held =
        few_stream::HeldBytes::of_store(&MemStore::new(bytes), 0, None)
            .unwrap();
    assert!(matches!(held, few_stream::HeldBytes::Snapshot(_)));
    let before = HELD.load(Ordering::SeqCst);
    MOST.store(before, Ordering::SeqCst);
    let file = DjvuFile::open(held, None).unwrap();
    let most = MOST.load(Ordering::SeqCst) - before;
    eprintln!(
        "opening a mapped file of {size} bytes with an outline: held at \
         most {most}"
    );
    assert!(few_doc::book::BookReader::contents(&*file).is_some());
    assert!(
        most < size + size / 4,
        "opening a mapped file of {size} bytes with an outline held at \
         most {most}"
    );
    drop(file);

    // Pages whose text says more than a page's text may hold (few's bound:
    // 32 MiB): 1,048,000 paragraphs, a paragraph of 1,048,574 lines, 524,287
    // lines of a word. Reading one holds at most its unpacked text, what is
    // made of it, and that again while a list grows; what is kept is within
    // the bound.
    const TEXT_BOUND: usize = 32 << 20;
    for (name, bytes, said) in [
        ("1,048,000 paragraphs", paragraphs_page(1_048_000), None),
        ("1,048,574 lines", lines_page(1_048_574), None),
        ("524,287 lines of a word", words_page(524_287), Some(1)),
    ] {
        let payload = bytes.len();
        let file = opened(bytes);
        let before = HELD.load(Ordering::SeqCst);
        MOST.store(before, Ordering::SeqCst);
        let read = file.layer().read(&*file, 0, false);
        let most = MOST.load(Ordering::SeqCst) - before;
        let held = HELD.load(Ordering::SeqCst).saturating_sub(before);
        eprintln!(
            "reading {name} ({payload} bytes): held at most {most}, \
             then {held}"
        );
        match said {
            Some(blocks) => assert_eq!(read.len(), blocks, "{name}"),
            None => assert_eq!(
                read.failed(),
                Some("its text is too large to read"),
                "{name}"
            ),
        }
        assert!(
            most <= payload + 2 * TEXT_BOUND && held <= TEXT_BOUND,
            "reading {name} held at most {most}, then {held}"
        );
    }

    // Three bundles, each with a dictionary of shapes its page shares: the
    // third dictionary drawn parses the file again, letting go of the first
    // two.
    let bundles: Vec<Vec<u8>> = (0..3u32)
        .map(|n| {
            let mut shape = Bitmap::new(12, 12);
            for i in 0..12 {
                shape.set(i, i, true);
                shape.set(i, (i + n) % 12, true);
            }
            let mut sheet = Bitmap::new(200, 200);
            for at in (10..180u32).step_by(20) {
                for i in 0..12 {
                    sheet.set(at + i, at + i, true);
                    sheet.set(at + i, at + (i + n) % 12, true);
                }
            }
            djvu_rs::jb2_encode::encode_djvm_bundle_jb2_with_shared(
                &[sheet],
                &[shape],
                300,
            )
        })
        .collect();
    let file = opened(bundled(&bundles));
    assert_eq!(file.count(), 3);
    let mut parses = Vec::new();
    for u in 0..3 {
        let page = DjvuPageImage::new(Arc::clone(&file), u).unwrap();
        page.render(page.size_px()).unwrap();
        parses.push(file.parses());
    }
    assert_eq!(parses, [1, 1, 2]);
}
