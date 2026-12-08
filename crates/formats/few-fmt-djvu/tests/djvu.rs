//! DjVu files as few opens them: their pages, outline and facts, and files
//! made to hurt.
//!
//! The fixtures were made with DjVuLibre 3.5.30 and ImageMagick 7.1.2:
//!
//! ```sh
//! # alice.djvu: pages 40-42 of the Internet Archive's
//! # alicesadventures00carrrich.djvu (Alice's Adventures in Wonderland,
//! # ca. 1894, University of California Libraries, not in copyright)
//! djvmcvt -i alicesadventures00carrrich.djvu pages index.djvu
//! djvm -c alice.djvu pages/alicesadventures00carrrich_00{40,41,42}.djvu
//! # made.djvu: four 1275x1650 pages at 150 dpi
//! magick -size 1275x1650 xc:white \
//!     -font '/System/Library/Fonts/Supplemental/Andale Mono.ttf' \
//!     -pointsize 32 -annotate +150+250 @src/words.txt -monochrome words.pbm
//! cjb2 -dpi 150 words.pbm words.djvu
//! magick -size 1275x1650 gradient:'#c81e1e'-'#1e3cc8' photo.ppm \
//!     && c44 -dpi 150 photo.ppm photo.djvu
//! magick -size 1275x1650 xc:white -fill black \
//!     -draw 'rectangle 150,150 600,400' \
//!     -draw 'rectangle 650,150 1100,400' -monochrome mask.pbm \
//!     && cjb2 -dpi 150 mask.pbm mask.djvu
//! djvumake palette.djvu INFO=1275,1650,150 Sjbz=mask.djvu \
//!     'FGbz=#c81e1e:150,1249,451,251#1e3cc8:650,1249,451,251'
//! cp words.djvu turned.djvu && djvused turned.djvu -e 'set-rotation 1' -s
//! djvm -c made.djvu words.djvu photo.djvu palette.djvu turned.djvu
//! djvused made.djvu -s -e 'select 1; set-txt src/words.sexp;
//!     select 4; set-txt src/words.sexp;
//!     select; set-outline src/outline.sexp; set-meta src/meta.txt'
//! mkdir indirect && djvmcvt -i made.djvu indirect index.djvu
//! djvm -c scan.djvu photo.djvu
//! ```
//!
//! The palette page (a red and a blue box, each shape's colour by an index)
//! is made with `djvumake`: `cpaldjvu` 3.5.30 writes indices that DjVuLibre's
//! own `ddjvu` refuses ("Corrupted foreground color palette").
//!
//! `hostile/*.bzz` are payloads packed with djvu-rs's `bzz_encode` (which
//! takes a debug build some two seconds a mebibyte): `parens.bzz`, 16 MiB of
//! `(`; `marks.bzz`, an outline of 65,535 bookmarks `t1` to `t65535`, each
//! leading to `#1`; `outline-tree.bzz`, an outline whose count says one
//! bookmark, which holds 255 bookmarks, each holding 255, each holding 255,
//! every one empty (116 MB).
//!
//! `src/words.sexp` was written by hand: each word's box is where it is drawn
//! on `words.pbm` (its ink, in page pixels from the bottom left corner, as
//! DjVu counts them).

mod common;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use few_doc::book::{BookReader, ReadUnit, UnitReader};
use few_doc::{
    Anchor, BlockId, Cancel, CaseMode, Direction, Document, Flow, Form,
    Heading, HeadingAt, ImageSource, Match, PageRect, Query, Refresh,
    UnitPlace,
};
use few_fmt_djvu::{
    DjvuError, DjvuFile, DjvuPageImage, DjvuTextDocument, MAX_FILE_BYTES,
};
use few_fmt_image::deadline;
use few_format::OpenError;
use few_stream::ByteStore;
use proptest::prelude::*;
use proptest::test_runner::TestRunner;

use common::iff::{
    bundled, chunk, hidden_text, info, packed, page, top_chunks, zone,
};
use common::{
    drawn, fixture, fixture_bytes, open_shown, opened, opened_bytes,
    outlined, page_of, process_cpu_time, refused, zone_bomb,
};

#[test]
fn a_djvu_opens_as_its_pages_with_its_outline_and_facts() {
    let doc = open_shown(&fixture("made.djvu")).unwrap();
    let book = doc.book().expect("a DjVu is a book");
    assert_eq!(book.units(), 4);
    // 1275 by 1650 pixels at 150 dpi, shown at 96: 816 by 1056; the fourth
    // turned a quarter.
    let sizes: Vec<(u32, u32)> = (0..4).map(|u| book.page_px(u)).collect();
    assert_eq!(sizes, [(816, 1056), (816, 1056), (816, 1056), (1056, 816)]);
    for u in 0..4 {
        assert_eq!(page_of(&*doc, u).size_px(), sizes[u as usize]);
    }
    // The pages stacked at one width: 1056/816 each for the first three,
    // 816/1056 the last.
    let first: f64 = 1056.0 / 816.0 / (3.0 * 1056.0 / 816.0 + 816.0 / 1056.0);
    assert!((first - 0.2780).abs() < 5e-5, "{first}");
    assert!((doc.fraction(BlockId(0)) - 0.2780).abs() < 5e-5);
    assert_eq!(doc.fraction(BlockId(3)), 1.0);

    let facts = [
        ("Format", "DjVu"),
        ("Title", "A Small Book"),
        ("Author", "Ann Example"),
        ("Pages", "4"),
    ];
    let said: Vec<(&str, String)> = book.facts();
    let said: Vec<(&str, &str)> =
        said.iter().map(|(k, v)| (*k, v.as_str())).collect();
    assert_eq!(said, facts);
    assert_eq!(doc.title().as_deref(), Some("A Small Book"));

    // The outline, its web address left out.
    let heading = |level, unit, title: &str| Heading {
        level,
        at: HeadingAt::Unit(UnitPlace { unit, y: 0.0 }),
        title: title.into(),
    };
    let contents = doc.headings().expect("an outline").list();
    assert_eq!(
        &*contents,
        [
            heading(1, 0, "Chapter I. Into the Woods"),
            heading(2, 0, "A Section"),
            heading(1, 3, "Turned"),
        ]
    );

    // Its pages kept in files beside an index draw as the bundle's do.
    let indirect = open_shown(&fixture("indirect/index.djvu")).unwrap();
    let pages = indirect.book().unwrap();
    assert_eq!((0..4).map(|u| pages.page_px(u)).collect::<Vec<_>>(), sizes);
    let bundled_page = drawn(&*page_of(&*doc, 0), (400, 518));
    let indirect_page = drawn(&*page_of(&*indirect, 0), (400, 518));
    assert!(
        bundled_page.pixels == indirect_page.pixels,
        "the indirect page draws otherwise"
    );
    assert!(
        bundled_page.pixels.chunks(4).any(|p| p[0] < 128),
        "words drawn"
    );

    // A damaged outline is left out; the pages stay.
    let mut damaged = fixture_bytes("made.djvu");
    let (_, navm) = top_chunks(&damaged)
        .into_iter()
        .find(|(id, _)| id == b"NAVM")
        .expect("an outline");
    let half = navm.start + navm.len() / 2;
    for byte in &mut damaged[half..navm.end] {
        *byte ^= 0xFF;
    }
    let file = opened_bytes(damaged);
    assert_eq!(file.count(), 4);
    assert!(BookReader::contents(&*file).is_none());

    // An outline whose count says two bookmarks, holding a third under the
    // second: two are read, as DjVuLibre reads them.
    let mut navm = vec![0, 2];
    for (holds, title) in [(1u8, "A"), (1, "B"), (0, "C")] {
        navm.push(holds);
        navm.extend_from_slice(&[0, 0, 1]);
        navm.extend_from_slice(title.as_bytes());
        navm.extend_from_slice(&[0, 0, 2]);
        navm.extend_from_slice(b"#2");
    }
    let counted =
        opened_bytes(outlined(&djvu_rs::bzz_encode::bzz_encode(&navm), 1));
    let contents = BookReader::contents(&*counted).expect("an outline");
    assert_eq!(&*contents, [heading(1, 1, "A"), heading(2, 1, "B")]);

    // An index naming a file outside its own folder.
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(fixture("made.djvu"), dir.path().join("made.djvu"))
        .unwrap();
    std::fs::create_dir(dir.path().join("inner")).unwrap();
    let index = dir.path().join("inner/index.djvu");
    std::fs::write(
        &index,
        djvu_rs::djvm::create_indirect(&["../made.djvu"]).unwrap(),
    )
    .unwrap();
    assert_unreadable(
        open_shown(&index),
        "this DjVu keeps its pages in ../made.djvu, which few can't read",
    );

    // An index read where its folder isn't known, as from a stream.
    let index = fixture_bytes("indirect/index.djvu");
    match DjvuFile::open(few_stream::HeldBytes::Memory(index.into()), None) {
        Err(why) => assert_eq!(why, DjvuError::Elsewhere),
        Ok(_) => panic!("an index read with no folder opened"),
    }
    assert_eq!(
        DjvuError::Elsewhere.to_string(),
        "this DjVu keeps its pages in other files"
    );

    // A scan with no hidden text.
    let scan = open_shown(&fixture("scan.djvu")).unwrap();
    let scan = scan.book().unwrap();
    assert_eq!(scan.units(), 1);
    assert_eq!(scan.has_text(Duration::from_secs(1)), Some(false));
}

#[test]
fn a_scans_mask_is_drawn_at_its_own_size_and_anything_else_at_the_size_asked()
{
    // made.djvu's pages are 1275 by 1650 pixels: the first a mask of words,
    // the second a photograph with no mask.
    let file = opened(&fixture("made.djvu"));
    let own = (1275, 1650);
    let sizes_drawn = |u: u32, deadline: Duration, slow: bool| {
        let sizes = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&sizes);
        let page = DjvuPageImage::new(Arc::clone(&file), u)
            .unwrap()
            .with_hook(deadline, move |size| {
                seen.lock().unwrap().push(size);
                if slow && size == own {
                    std::thread::sleep(3 * deadline);
                }
            });
        (page, sizes)
    };
    let taken = |sizes: &Mutex<Vec<(u32, u32)>>| {
        std::mem::take(&mut *sizes.lock().unwrap())
    };
    for (u, asked, at) in [
        // A mask is drawn whole and brought down, or up: djvu-rs's own
        // drawing of one at another size puts its shapes a few per cent off.
        (0, (459, 594), own),
        (0, (1913, 2475), own),
        (0, own, own),
        // Anything else is drawn as asked.
        (1, (459, 594), (459, 594)),
    ] {
        let (page, sizes) = sizes_drawn(u, deadline::DEADLINE, false);
        drawn(&page, asked);
        assert_eq!(taken(&sizes), [at], "page {} at {asked:?}", u + 1);
    }

    // A mask whose drawing at its own size took too long: drawn at the size
    // asked at once, and from then on, never refused for it.
    let (page, sizes) = sizes_drawn(0, Duration::from_secs(1), true);
    drawn(&page, (459, 594));
    assert_eq!(taken(&sizes), [own, (459, 594)]);
    assert!(page.can_draw_at((300, 388)));
    drawn(&page, (300, 388));
    assert_eq!(taken(&sizes), [(300, 388)]);
}

/// What `doc` shows, a row for each block: a line's text, a formed line's
/// lead and text, a rule as three of its character.
fn rows(doc: &dyn Document) -> Vec<String> {
    let mut shown = Vec::new();
    let mut at = doc.first();
    while let Some(id) = at {
        let block = doc.block(id);
        shown.push(match block.formed() {
            Some(formed) => {
                let lead: String = formed
                    .lead()
                    .row(0, 0)
                    .map(|glyph| glyph.symbol)
                    .collect();
                match formed.form() {
                    Form::Rule { ch, .. } => lead + &ch.to_string().repeat(3),
                    _ => lead + formed.line().text(),
                }
            }
            None => block.as_line().expect("text").text().to_owned(),
        });
        at = doc.next(id);
    }
    shown
}

/// The text view's block `k` of page `page` (from 0).
fn id(page: u64, k: u64) -> BlockId {
    BlockId(page << 32 | k)
}

/// The matches of `pattern` in `doc` from its start, each as a find goes on
/// to the next.
fn found(doc: &dyn Document, pattern: &str) -> Vec<Match> {
    let query = Query::new(pattern, CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut hits = Vec::new();
    doc.search(
        &query,
        Anchor::start(doc.first().unwrap()),
        Direction::Forward,
        &cancel,
        &mut |m| {
            hits.push(m);
            Flow::Continue
        },
    );
    hits
}

/// Whether two boxes are the same to within a hundredth of a pixel of a page
/// 1650 tall.
fn same_box(a: PageRect, b: PageRect) -> bool {
    let near = |x: f32, y: f32| (x - y).abs() < 1e-5;
    near(a.x0, b.x0)
        && near(a.y0, b.y0)
        && near(a.x1, b.x1)
        && near(a.y1, b.y1)
}

#[test]
fn its_hidden_text_reads_in_paragraphs_and_a_hit_is_boxed_on_its_page() {
    let file = opened(&fixture("made.djvu"));
    for page in 0..file.count() {
        file.layer().read(&*file, page, true);
    }
    let doc = DjvuTextDocument::new(Arc::clone(&file));
    // Written from src/words.sexp: its first paragraph names the outline's
    // first bookmark, on the bookmark's page, so it is a heading; its second
    // runs over two lines, a word broken at the first's end. Pages 2 and 3
    // say nothing; page 4 is page 1 turned, whose bookmark names no
    // paragraph.
    let paragraph = "The path went on through the trees, and the \
                     conversations of the birds \
                     grew quiet as she walked.";
    let woods = "Deep in the Woods a small house stood alone.";
    assert_eq!(
        rows(&doc),
        [
            "── page 1 ──",
            "",
            "# Chapter I. Into the Woods",
            "═══",
            "",
            paragraph,
            "",
            woods,
            "",
            "── page 2 ──",
            "",
            "── page 3 ──",
            "",
            "── page 4 ──",
            "",
            "Chapter I. Into the Woods",
            "",
            paragraph,
            "",
            woods,
        ]
    );

    // "Woods" first in the heading, then in the last paragraph, on page 1 and
    // on page 4.
    let hits = found(&doc, "Woods");
    let heading = Match {
        anchor: Anchor {
            block: id(0, 2),
            offset: 20,
        },
        len: 5,
    };
    assert_eq!(hits.first(), Some(&heading));
    let book = doc.book().unwrap();
    let last = hits
        .iter()
        .find(|hit| hit.anchor.block == id(0, 7))
        .expect("Woods in the last paragraph");
    // Its box in the zones, 379 to 469 from the left of a page 1275 wide and
    // 1215 to 1237 from the bottom of one 1650 tall, from the top left
    // corner.
    let boxed = PageRect {
        x0: 379.0 / 1275.0,
        y0: (1650.0 - 1237.0) / 1650.0,
        x1: 469.0 / 1275.0,
        y1: (1650.0 - 1215.0) / 1650.0,
    };
    let boxes = book.boxes(*last);
    assert!(boxes.len() == 1 && same_box(boxes[0], boxed), "{boxes:?}");
    // On page 4, turned a quarter to the left: what was its left edge is now
    // its bottom.
    let turned = hits
        .iter()
        .find(|hit| hit.anchor.block == id(3, 6))
        .expect("Woods on page 4");
    let turned_box = PageRect {
        x0: (1650.0 - 1237.0) / 1650.0,
        y0: 1.0 - 469.0 / 1275.0,
        x1: (1650.0 - 1215.0) / 1650.0,
        y1: 1.0 - 379.0 / 1275.0,
    };
    let boxes = book.boxes(*turned);
    assert!(
        boxes.len() == 1 && same_box(boxes[0], turned_box),
        "{boxes:?}"
    );

    // The first word of each line leads to its line's top, and back.
    for (page, k, offset) in [
        (0, 2, 0),
        (0, 5, 0),
        (0, 5, 47),
        (0, 7, 0),
        (3, 2, 0),
        (3, 4, 0),
        (3, 4, 47),
        (3, 6, 0),
    ] {
        let at = Anchor {
            block: id(page, k),
            offset,
        };
        let place = book.place_of(at);
        assert_eq!(place.unit, page as u32);
        assert_eq!(
            book.text_at(place, Duration::ZERO),
            at,
            "{at:?} at {place:?}"
        );
    }

    // A page of a scanned book: its running head a paragraph like any, then
    // its paragraphs, a word broken at a line's end joined.
    let alice = opened(&fixture("alice.djvu"));
    let read = alice.layer().read(&*alice, 1, false);
    let said: Vec<&str> = (0..read.len()).map(|n| read.text(n)).collect();
    assert_eq!(said[0], "OF TEARS. 25");
    assert!(!read.holds_text(1), "a blank between");
    assert_eq!(
        said[2],
        "and seemed to her to wink with one of its little eyes, but it said \
         nothing."
    );
    assert!(
        said.iter().any(|text| text.starts_with(
            "\"Well, perhaps not,\" said Alice in a soothing tone"
        )),
        "{said:?}"
    );

    // A word whose text holds a line end, as some OCR writes one: read with a
    // space there.
    let text = "entrevu\nà vu".as_bytes();
    let zones = [
        zone(1, [0, 0, 100, 100], 0, 13, 1),
        zone(4, [0, 0, 100, 100], 0, 13, 1),
        zone(5, [0, 0, 100, 100], 0, 13, 2),
        zone(6, [0, 0, 50, 10], 0, 10, 0),
        zone(6, [0, 0, 20, 10], 1, 2, 0),
    ];
    let spaced = opened_bytes(page(&[
        info(100, 100, 300, 1),
        chunk(b"TXTa", &hidden_text(text, &zones)),
    ]));
    let read = spaced.layer().read(&*spaced, 0, false);
    assert_eq!(read.text(0), "entrevu à vu");
}

/// Whether `opened` failed as unreadable, for `reason`.
fn assert_unreadable(
    opened: Result<Arc<dyn Document>, OpenError>,
    reason: &str,
) {
    match opened {
        Err(OpenError::Unreadable(said)) => assert_eq!(said, reason),
        Err(other) => panic!("{other:?}, not unreadable"),
        Ok(_) => panic!("it opened"),
    }
}

/// How many panics there were in this process, on any thread, caught or not.
static PANICS: AtomicUsize = AtomicUsize::new(0);

/// Counts every panic from now on, then does what was done before.
fn count_panics() {
    static HOOKED: Once = Once::new();
    HOOKED.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICS.fetch_add(1, Ordering::SeqCst);
            before(info);
        }));
    });
}

/// The most CPU time a hostile file may take to open, read and draw in a
/// debug build.
const WITHIN: Duration = Duration::from_secs(2);

/// Opens `bytes`, reads each page's text and draws each page 100 pixels wide:
/// whatever it says, it says it without a panic, within [`WITHIN`].
fn opens_reads_and_draws(bytes: Vec<u8>) {
    let took = open_read_and_draw(bytes);
    assert!(took < WITHIN, "took {took:?}");
}

/// Opens `bytes`, reads each page's text and draws each page 100 pixels wide,
/// without a panic whatever it says, and gives the CPU time that took.
fn open_read_and_draw(bytes: Vec<u8>) -> Duration {
    let started = process_cpu_time();
    if let Ok(file) =
        DjvuFile::open(few_stream::HeldBytes::Memory(bytes.into()), None)
    {
        for u in 0..file.count() {
            let _ = file.layer().read(&*file, u, false);
            let page = DjvuPageImage::new(Arc::clone(&file), u).unwrap();
            let (w, h) = page.size_px();
            let tall =
                (u64::from(h) * 100 / u64::from(w)).clamp(1, 16_384) as u32;
            let _ = page.render((100, tall));
        }
    }
    let took = process_cpu_time() - started;
    assert_eq!(PANICS.load(Ordering::SeqCst), 0, "a panic");
    took
}

/// A way to damage a file.
#[derive(Clone, Debug)]
enum Damage {
    /// Its bytes from here on gone.
    Cut(usize),
    /// Bytes at these places flipped by these bits.
    Flip(Vec<(usize, u8)>),
    /// `len` of its bytes from `from` put in again at `to`.
    Splice { from: usize, len: usize, to: usize },
}

fn damage() -> impl Strategy<Value = Damage> {
    prop_oneof![
        any::<usize>().prop_map(Damage::Cut),
        prop::collection::vec((any::<usize>(), 1..=255u8), 1..8)
            .prop_map(Damage::Flip),
        (any::<usize>(), 1..2048usize, any::<usize>())
            .prop_map(|(from, len, to)| Damage::Splice { from, len, to }),
    ]
}

fn damaged(mut bytes: Vec<u8>, damage: &Damage) -> Vec<u8> {
    let n = bytes.len();
    match damage {
        Damage::Cut(at) => bytes.truncate(at % n),
        Damage::Flip(flips) => {
            for (at, bits) in flips {
                bytes[at % n] ^= bits;
            }
        }
        Damage::Splice { from, len, to } => {
            let from = from % n;
            let piece = bytes[from..(from + len).min(n)].to_vec();
            let to = to % n;
            bytes.splice(to..to, piece);
        }
    }
    bytes
}

/// A store of `len` bytes: `head`, then zeros left as they are in the buffer
/// read into, so its bytes read into memory zeroed are never touched past the
/// head.
struct Padded {
    head: Vec<u8>,
    len: u64,
}

impl ByteStore for Padded {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.len.saturating_sub(offset) as usize);
        let head = self.head.get(offset as usize..).unwrap_or_default();
        let from_head = head.len().min(n);
        buf[..from_head].copy_from_slice(&head[..from_head]);
        Ok(n)
    }

    fn refresh(&self) -> std::io::Result<Refresh> {
        Ok(Refresh::Unchanged)
    }
}

/// The first page of the file in `bytes`, which must open.
fn first_page(bytes: Vec<u8>) -> DjvuPageImage {
    DjvuPageImage::new(opened_bytes(bytes), 0).expect("a page")
}

/// An IW44 chunk: `serial` and `slices`, the picture's header on the first
/// (`width` by `height`, in colour), then `data`.
fn iw44(
    serial: u8,
    slices: u8,
    (width, height): (u16, u16),
    data: &[u8],
) -> Vec<u8> {
    let mut out = vec![serial, slices];
    if serial == 0 {
        out.extend_from_slice(&[0, 2]);
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.push(0x80);
    }
    out.extend_from_slice(data);
    chunk(b"BG44", &out)
}

/// 16 MiB of zeros packed as DjVu packs text
/// (`djvu_rs::bzz_encode::bzz_encode`, which takes a debug build half a
/// minute to pack them).
const SIXTEEN_MIB_OF_ZEROS: [u8; 92] = [
    0xbf, 0xff, 0xff, 0x9f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xb8, 0xbd, 0x7f, 0xdf,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xdc, 0xc0, 0x7d, 0x45, 0x87, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xfb, 0xf5, 0x2f, 0x98, 0xdb, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0x7a, 0x1f, 0xff, 0xff, 0xfe, 0x29, 0xbf,
];

/// A JPEG's headers claiming a picture `width` by `height` in colour, and no
/// picture.
fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
    let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 17, 8];
    jpeg.extend_from_slice(&height.to_be_bytes());
    jpeg.extend_from_slice(&width.to_be_bytes());
    jpeg.extend_from_slice(&[
        3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xFF, 0xD9,
    ]);
    jpeg
}

#[test]
fn any_bytes_open_as_a_djvu_or_say_why() {
    count_panics();
    let lap = |what: &str, since: &mut Duration| {
        let now = process_cpu_time();
        assert!(now - *since < WITHIN, "{what} took {:?}", now - *since);
        *since = now;
    };
    let mut since = process_cpu_time();
    assert_eq!(DjvuError::Damaged.to_string(), "the file is damaged");

    // A page claiming the most pixels INFO can say: refused before it is
    // decoded.
    let huge = first_page(page(&[
        info(65_535, 65_535, 300, 1),
        iw44(0, 1, (65_535, 65_535), &[0xFF; 4]),
    ]));
    assert_eq!(refused(&huge, huge.size_px()), "too large to show");
    assert!(!huge.can_draw_at(huge.size_px()));
    lap("a page of 65,535 by 65,535", &mut since);

    // No resolution: taken as 300 dpi, as DjVuLibre takes it. 300 by 600
    // pixels at 96.
    let unresolved = first_page(page(&[info(300, 600, 0, 1)]));
    assert_eq!(unresolved.size_px(), (96, 192));
    drawn(&unresolved, (96, 192));
    lap("a page of no resolution", &mut since);

    // A JPEG background claiming 16,384 by 16,384: refused before it is
    // decoded.
    let claiming = first_page(page(&[
        info(1000, 1000, 100, 1),
        chunk(b"BGjp", &jpeg_claiming(16_384, 16_384)),
    ]));
    assert_eq!(refused(&claiming, claiming.size_px()), "too large to show");
    lap("a JPEG claiming 16,384 by 16,384", &mut since);

    // 25 IW44 chunks over a picture 4800 by 4800, shown at its own size, the
    // 24 after the first of 255 slices each: decoded whole at half size, too
    // much work; at a tenth only the first is decoded (a first chunk of 255
    // slices too would take a debug build many seconds to decode).
    let size = (4800, 4800);
    let mut chunks =
        vec![info(4800, 4800, 96, 1), iw44(0, 10, size, &[0xFF; 4])];
    chunks.extend((1..25).map(|serial| iw44(serial, 255, size, &[0xFF; 4])));
    let slow = first_page(page(&chunks));
    assert_eq!(slow.size_px(), (4800, 4800));
    assert_eq!(
        refused(&slow, (2400, 2400)),
        "the page would take too long to draw"
    );
    drawn(&slow, (480, 480));
    lap("25 chunks of 255 slices", &mut since);

    // Indexes naming files few doesn't read.
    let dir = tempfile::tempdir().unwrap();
    let mut names = vec!["/dev/zero".to_owned(), "../made.djvu".to_owned()];
    let absolute = dir.path().join("made.djvu");
    std::fs::copy(fixture("made.djvu"), &absolute).unwrap();
    names.push(absolute.to_str().unwrap().to_owned());
    #[cfg(unix)]
    {
        let made = std::process::Command::new("mkfifo")
            .arg(dir.path().join("inner-pipe"))
            .status()
            .unwrap();
        assert!(made.success());
        names.push("inner-pipe".to_owned());
    }
    let inner = dir.path().join("inner");
    std::fs::create_dir(&inner).unwrap();
    #[cfg(unix)]
    std::fs::rename(dir.path().join("inner-pipe"), inner.join("inner-pipe"))
        .unwrap();
    for name in names {
        let index = inner.join("index.djvu");
        std::fs::write(
            &index,
            djvu_rs::djvm::create_indirect(&[&name]).unwrap(),
        )
        .unwrap();
        assert_unreadable(
            open_shown(&index),
            &format!(
                "this DjVu keeps its pages in {name}, which few can't read"
            ),
        );
        lap(&name, &mut since);
    }

    // A form claiming 600 MiB in a kibibyte.
    let mut claims =
        page(&[info(100, 100, 300, 1), chunk(b"Sjbz", &[0; 990])]);
    claims[8..12].copy_from_slice(&(600u32 << 20).to_be_bytes());
    assert!(claims.len() < 1100);
    match DjvuFile::open(few_stream::HeldBytes::Memory(claims.into()), None) {
        Err(why) => assert_eq!(why, DjvuError::Damaged),
        Ok(_) => panic!("a form claiming 600 MiB opened"),
    }
    lap("a form claiming 600 MiB", &mut since);

    // A file past the most that few reads, refused by its length: its 513 MiB
    // are never read (they would take far longer than the bound).
    let sparse = dir.path().join("sparse.djvu");
    let bytes = fixture_bytes("made.djvu");
    std::fs::write(&sparse, &bytes).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&sparse)
        .unwrap()
        .set_len(513 << 20)
        .unwrap();
    assert_unreadable(open_shown(&sparse), "this DjVu is too large to show");
    lap("a sparse file of 513 MiB", &mut since);

    // Bytes held in memory with an outline: renaming the outline's chunk
    // copies them, a copy counted against the same bound. Past half of it,
    // too large; its zeros are never read.
    let navm = djvu_rs::bzz_encode::bzz_encode(&[
        0, 1, 0, 0, 0, 1, b'A', 0, 0, 2, b'#', b'1',
    ]);
    let padded = Padded {
        head: outlined(&navm, 1),
        len: MAX_FILE_BYTES / 2 + 1,
    };
    let held =
        few_stream::HeldBytes::of_store(&padded, u64::MAX, None).unwrap();
    assert!(matches!(held, few_stream::HeldBytes::Memory(_)));
    match DjvuFile::open(held, None) {
        Err(why) => assert_eq!(why, DjvuError::TooLarge),
        Ok(_) => panic!(
            "bytes in memory past half the bound, with an outline, opened"
        ),
    }
    lap("an outline in memory past half the bound", &mut since);

    // A page of 2,000 paragraphs under 65,535 bookmarks all leading to it:
    // its text read in time; a reading no longer wanted stops within a
    // thousand zones.
    let marked = opened_bytes(outlined(&packed("marks.bzz"), 2000));
    let contents = BookReader::contents(&*marked).expect("an outline");
    assert_eq!(contents.len(), 65_535);
    let read = marked.layer().read(&*marked, 0, false);
    // Its paragraphs, an empty line between each two: no bookmark names one.
    assert_eq!(read.len(), 2 * 2000 - 1);
    lap("2,000 paragraphs under 65,535 bookmarks", &mut since);
    let before = marked.zones_read();
    let asked = AtomicUsize::new(0);
    let unwanted = || asked.fetch_add(1, Ordering::SeqCst) >= 2;
    let given_up = marked.layer().read_while(&*marked, 0, false, &unwanted);
    assert!(given_up.is_none(), "read to its end");
    let zones = marked.zones_read() - before;
    assert!(zones <= 1024, "{zones} zones read");
    lap("a reading given up on", &mut since);

    // A page's text of 1 MiB with 60,000 lines each claiming all of it: read
    // within its bounds, each line's text taken once.
    let bomb = opened_bytes(zone_bomb());
    let read = bomb.layer().read(&*bomb, 0, false);
    let chars: usize =
        (0..read.len()).map(|n| read.text(n).chars().count()).sum();
    assert!(read.has_text() && chars <= 1 << 20, "{chars}");
    lap("a zone bomb", &mut since);

    // A text of 92 bytes unpacking to 16 MiB of zeros: no zone of any kind.
    let unpacked = opened_bytes(page(&[
        info(100, 100, 300, 1),
        chunk(b"TXTz", &SIXTEEN_MIB_OF_ZEROS),
    ]));
    let read = unpacked.layer().read(&*unpacked, 0, false);
    assert_eq!(read.failed(), Some("its text is damaged"));
    let now = process_cpu_time();
    assert!(now - since < 2 * WITHIN, "unpacking took {:?}", now - since);
    since = now;

    // Zones 17 deep.
    let deep: Vec<Vec<u8>> = (0..17)
        .map(|n| zone(1 + n % 7, [0, 0, 10, 10], 0, 1, u32::from(n < 16)))
        .collect();
    let deep = opened_bytes(page(&[
        info(100, 100, 300, 1),
        chunk(b"TXTa", &hidden_text(b"x", &deep)),
    ]));
    let read = deep.layer().read(&*deep, 0, false);
    assert_eq!(read.failed(), Some("its text is damaged"));
    lap("zones 17 deep", &mut since);

    // Bundled pages of each kind.
    let pages = bundled(&[
        page(&[info(300, 600, 0, 1)]),
        page(&[info(100, 100, 300, 6)]),
    ]);
    opens_reads_and_draws(pages);

    // The file damaged every way, each case opened, read and drawn: 24 of
    // them, a case taking a debug build about a quarter of a second (its
    // masks drawn at their own size) where SIMD code runs as such, and
    // several times that where it runs as plain arrays (x86). A damaged
    // file costs what the whole one costs on the same machine, or a few
    // times that at most.
    let config = ProptestConfig {
        cases: 24,
        source_file: Some(file!()),
        ..ProptestConfig::default()
    };
    let made = fixture_bytes("made.djvu");
    let whole = open_read_and_draw(made.clone());
    let most = WITHIN.max(4 * whole);
    TestRunner::new(config)
        .run(&damage(), |damage| {
            let took = open_read_and_draw(damaged(made.clone(), &damage));
            assert!(took < most, "took {took:?}, the whole file {whole:?}");
            Ok(())
        })
        .unwrap();
}
