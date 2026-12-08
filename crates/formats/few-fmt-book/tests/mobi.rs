//! MOBI books (MOBI 6, and KF8 in an AZW3 or beside MOBI 6 text in a
//! `.mobi`), read as few reads them: their records, their text, their parts
//! and their contents. Its own binary, with an allocator that counts what a
//! thread holds.
//!
//! `tests/common/mobi.rs` writes the MOBI 6 books these tests make, in every
//! shape the format allows. The fixtures in `tests/fixtures/mobi/` were made
//! with kindling 0.45.6 (`cargo install kindling-mobi`) from the EPUB
//! fixtures beside them, in `tests/fixtures` (kindling writes the time it
//! built a book into bytes 36 to 44, which no test reads):
//!
//! ```sh
//! kindling-cli build --no-embed-source small3.epub -o mobi/small.azw3
//! kindling-cli build --no-embed-source --legacy-mobi small3.epub \
//!   -o mobi/small.mobi
//! kindling-cli build --no-embed-source guide.epub -o mobi/guide.azw3
//! KINDLING_HUFFDIC=1 kindling-cli build --no-embed-source mobi/words.opf \
//!   -o mobi/words.mobi
//! mkdir three && cp comic/pages/page1.png comic/pages/page2.png \
//!   comic/pages/page3.png three/
//! kindling-cli comic three --no-optimize --no-split --no-panel-view \
//!   --title "Three Pages" --author "A. Writer" -o mobi/pages.azw3 \
//!   && rm -r three
//! kindling-cli build --no-embed-source mobi/night/OEBPS/content.opf \
//!   -o mobi/night.azw3
//! ```
//!
//! `pages.azw3` is laid out fixed (EXTH 122 `true`), three of the comic
//! fixtures' pages, each a page of its own, made JPEG; `night.azw3` is laid
//! out fixed too, from a made-up book of a picture's page, a page of text and
//! another picture's page (`night/`).
//!
//! `small.azw3` holds KF8 text alone; `small.mobi` MOBI 6 text and KF8 text
//! after it, the record EXTH 121 names; `guide.azw3` a guide of twenty-one
//! parts. `words.mobi` is a made-up dictionary of 280 lighthouse words
//! (`words.opf`, `words.html`), its text packed with HUFF/CDIC by kindling's
//! own encoder: kindling packs a text so only past 64 KiB, and only where
//! that beats PalmDOC, so the entries are long words drawn from a few dozen.
//! `tiny.mobi` is `MobiBook::new("<p>A short book.</p>").bytes()` of the
//! writer, written once: a book so small that its bytes as text fit a screen
//! (few's `-F` tests use it).

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use common::mobi::{
    Compression, Encoding, MobiBook, cdic, cdic_sharing, huff_of_bytes,
    kf8_book, kf8_claimed, png,
};
use common::{cpu_time, fixture, opened};
use few_doc::book::{
    BookReader, RULE, ReadUnit, SAID, UnitReader, UnitText, block_id, split,
};
use few_doc::{
    Anchor, Block, BookView, Cancel, CaseMode, Direction, Document, Flow,
    Form, Heading, HeadingAt, ImageKind, Match, Query, Unit,
};
use few_fmt_book::{
    BookError, MAX_UNITS, MobiFile, MobiFormat, is_book, is_mobi,
    may_be_a_book,
};
use few_fmt_html::HtmlSettings;
use few_format::{Format, Input, OpenCx};
use few_stream::{HeldBytes, MemStore};
use proptest::prelude::*;
use proptest::test_runner::TestRunner;
use ratatui_core::style::Modifier;

/// How long a part's text is waited for.
const WAIT: Duration = Duration::from_secs(10);

/// Counts what a thread holds from the heap while it asks to be counted, and
/// the most.
struct Counted;

thread_local! {
    /// Whether this thread's allocations are counted.
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    /// The bytes this thread took less those it gave back, while counted.
    static HELD: Cell<isize> = const { Cell::new(0) };
    /// The most it held while counted.
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

/// Counts `bytes` taken (or, below 0, given back).
fn count(bytes: isize) {
    let _ = COUNTING.try_with(|counting| {
        if counting.get() {
            let _ = HELD.try_with(|held| {
                held.set(held.get() + bytes);
                let _ = PEAK
                    .try_with(|peak| peak.set(peak.get().max(held.get())));
            });
        }
    });
}

// SAFETY: every call goes to the system allocator as it is; only counts are
// kept besides, in thread-locals that never allocate. Zeroed allocations and
// reallocations go through `alloc` and `dealloc`.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(isize::try_from(layout.size()).unwrap_or(isize::MAX));
        // SAFETY: as the caller promised for `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(-isize::try_from(layout.size()).unwrap_or(isize::MAX));
        // SAFETY: as the caller promised for `at` and `layout`.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

/// What `f` gives, and the most this thread held while it ran beside what it
/// held before.
fn peak_of<T>(f: impl FnOnce() -> T) -> (T, usize) {
    HELD.with(|held| held.set(0));
    PEAK.with(|peak| peak.set(0));
    COUNTING.with(|counting| counting.set(true));
    let out = f();
    COUNTING.with(|counting| counting.set(false));
    (out, usize::try_from(PEAK.with(Cell::get)).unwrap_or(0))
}

/// The book in `bytes`, named `name`, in plain looks.
fn open(bytes: Vec<u8>, name: &str) -> Result<Arc<MobiFile>, BookError> {
    let held = HeldBytes::Memory(bytes.into());
    MobiFile::open(held, &HtmlSettings::default(), name).map(Arc::new)
}

/// A block as a reader sees it: a picture by its kind and size, a table's row
/// by its cells, a rule by its character (a rule across the text as
/// `[rule]`), a line with what goes before it (a heading's marks, a note's).
fn seen(block: &Block) -> String {
    match block {
        Block::Image(image) => {
            let (w, h) = image.source.size_px();
            match image.kind {
                ImageKind::Cover => format!("[cover {w}×{h}]"),
                _ => format!("[picture {w}×{h}]"),
            }
        }
        Block::TableRow(row) => {
            let cells = (0..row.cells()).map(|c| {
                let cell = row.cell(c);
                &row.text()[cell.start as usize..cell.end as usize]
            });
            cells.collect::<Vec<_>>().join(" | ")
        }
        Block::Formed(formed) => match formed.form() {
            Form::Rule { width: None, .. } => "[rule]".to_owned(),
            Form::Rule { ch, .. } => ch.to_string(),
            _ => {
                let lead: String =
                    formed.lead().row(0, 0).map(|g| g.symbol).collect();
                format!("{lead}{}", formed.line().text())
            }
        },
        block => block
            .as_line()
            .map_or_else(String::new, |l| l.text().to_owned()),
    }
}

/// Unit `u` of `doc` as it shows now, block by block from its first.
fn shown<R: BookReader>(doc: &UnitText<R>, u: u32) -> Vec<String> {
    let first = doc.block_holding(block_id(u, RULE)).unwrap();
    std::iter::successors(Some(first), |&id| doc.next(id))
        .take_while(|&id| split(id).0 == u)
        .map(|id| seen(&doc.block(id)))
        .collect()
}

/// `file` with every unit read and kept.
fn read_whole<R: BookReader>(file: &Arc<R>) -> UnitText<R> {
    for u in 0..file.count() {
        file.layer().read(file, u, true);
    }
    UnitText::new(Arc::clone(file))
}

/// `book`'s contents, each heading with its level, its title, its unit and
/// the text of the block its place lands on.
fn landed<R: BookReader>(file: &Arc<R>) -> Vec<(u8, String, u32, String)> {
    let doc = UnitText::new(Arc::clone(file));
    let book = doc.book().expect("a book");
    let contents = book.contents().expect("contents").list();
    contents
        .iter()
        .map(|heading: &Heading| {
            let HeadingAt::Unit(place) = heading.at else {
                panic!("a book's heading is in a unit: {heading:?}");
            };
            let at = book.text_at(place, WAIT);
            let block = doc.block(at.block);
            let text = block
                .as_line()
                .map_or_else(String::new, |l| l.text().to_owned());
            (heading.level, heading.title.to_string(), place.unit, text)
        })
        .collect()
}

/// Each unit's rule, the front's none.
fn rules<R: BookReader>(file: &Arc<R>) -> Vec<Option<String>> {
    let doc = UnitText::new(Arc::clone(file));
    (0..file.count())
        .map(|u| {
            file.rule(u).map(|_| {
                let block = doc.block(block_id(u, RULE));
                block.as_line().unwrap().text().to_owned()
            })
        })
        .collect()
}

/// A sentence of accented words and dashes, said again and again in the
/// second section.
const FRENCH: &str = "Le café du port — déjà fermé — gardait sa façade \
                      éclairée ; à \
                      l’intérieur, la crème brûlée refroidissait.";

/// How many times the second section says it.
const TIMES: usize = 60;

/// The made-up book `lanterns` writes, its note's link leading to byte
/// `note`.
fn lanterns_html(note: u32) -> String {
    let french = [FRENCH; TIMES].join(" ");
    format!(
        "<html><head><title>Lanterns</title></head><body>\
         <h1>Chapter One</h1>\
         <p><b>Bold</b> and <i>italic</i><br></br>side by side.</p>\
         <p><img recindex=\"00001\"></p>\
         <p>A lamp was lit.<a filepos={note:010}>1</a></p>\
         <aside epub:type=\"footnote\" id=\"n1\"><p>A note on the \
         lamp.</p></aside>\
         <mbp:pagebreak/>\
         <p>The harbour lay very quiet.</p>\
         <h2>Harbour Lights</h2>\
         <p>{french}</p>\
         <mbp:pagebreak/>\
         <h1>Chapter Three</h1>\
         <p>The end of the book.</p>\
         </body></html>"
    )
}

/// The made-up book in `encoding`: three sections between page breaks, the
/// first with a picture (4×2 pixels) and a note its text links to, the second
/// a heading after its first paragraph, and contents naming the first and the
/// third at their tops and that heading.
fn lanterns(encoding: Encoding) -> MobiBook {
    let draft = MobiBook::new(&lanterns_html(0)).encoding(encoding);
    let note = draft.position("<aside");
    let book = MobiBook::new(&lanterns_html(note)).encoding(encoding);
    let at = |needle| book.position(needle);
    let contents = [
        (at("<h1>Chapter One"), 1, "Chapter One"),
        (at("<h2>Harbour Lights"), 2, "Harbour Lights"),
        (at("<h1>Chapter Three"), 1, "Chapter Three"),
    ];
    book.clone()
        .ncx(&contents)
        .pictures(vec![png(4, 2, [200, 30, 30])])
        .exth(100, b"Ada Example")
        .exth(503, b"Lanterns")
        .exth(524, b"en")
}

#[test]
fn text_reads_the_same_whatever_compression_encoding_and_trailing_entries() {
    // Records end inside a character of the second section in UTF-8.
    let utf8 = lanterns(Encoding::Utf8).text();
    let cut = |at: usize| utf8.get(at).is_some_and(|&b| b & 0xC0 == 0x80);
    assert!(cut(4096) || cut(8192), "a record ends inside a character");
    let french = [FRENCH; TIMES].join(" ");
    let units: [Vec<&str>; 4] = [
        vec!["# Lanterns", "═", "", "Ada Example", ""],
        vec![
            "── Chapter One ──",
            "",
            "# Chapter One",
            "═",
            "",
            "Bold and italic",
            "side by side.",
            "",
            "[picture 4×2]",
            "",
            "A lamp was lit.[1]",
            "",
            "[rule]",
            "",
            "[1] A note on the lamp.",
            "",
        ],
        vec![
            "────",
            "",
            "The harbour lay very quiet.",
            "",
            "## Harbour Lights",
            "─",
            "",
            &french,
            "",
        ],
        vec![
            "── Chapter Three ──",
            "",
            "# Chapter Three",
            "═",
            "",
            "The end of the book.",
        ],
    ];
    let contents = [
        (1, "Chapter One", 1),
        (2, "Harbour Lights", 2),
        (1, "Chapter Three", 3),
    ]
    .map(|(level, title, unit)| {
        (level, title.to_owned(), unit, title.to_owned())
    });
    let facts = [
        ("Format", "MOBI"),
        ("Title", "Lanterns"),
        ("Author", "Ada Example"),
        ("Language", "en"),
        ("Parts", "3"),
    ]
    .map(|(fact, value)| (fact, value.to_owned()));
    let rule = |text: &str| Some(text.to_owned());
    for compression in
        [Compression::None, Compression::PalmDoc, Compression::Huff]
    {
        for encoding in [Encoding::Utf8, Encoding::Cp1252] {
            for flags in 0..4 {
                let made = lanterns(encoding)
                    .compression(compression)
                    .trailing(flags);
                let variant = format!(
                    "{compression:?}, {encoding:?}, trailing {flags}"
                );
                let file =
                    open(made.bytes(), "lanterns.mobi").expect(&variant);
                let doc = read_whole(&file);
                for (u, want) in units.iter().enumerate() {
                    assert_eq!(
                        &shown(&doc, u as u32),
                        want,
                        "{variant}: unit {u}"
                    );
                }
                // The picture is one among the lines; the first paragraph's
                // looks stay.
                let picture = doc.block(block_id(1, SAID + 6));
                let Block::Image(image) = &*picture else {
                    panic!("{variant}: a picture, not {picture:?}");
                };
                assert!(
                    matches!(image.kind, ImageKind::Inline { .. }),
                    "{variant}"
                );
                let looks = doc.block(block_id(1, SAID + 3));
                let line = looks.as_line().unwrap();
                let look = |piece: &str| {
                    let at = line.text().find(piece).unwrap() as u32;
                    line.style_at(at).0.add_modifier
                };
                assert!(look("Bold").contains(Modifier::BOLD), "{variant}");
                assert!(
                    look("italic").contains(Modifier::ITALIC),
                    "{variant}"
                );
                assert_eq!(
                    rules(&file),
                    [
                        None,
                        rule("── Chapter One ──"),
                        rule("────"),
                        rule("── Chapter Three ──")
                    ],
                    "{variant}"
                );
                assert_eq!(landed(&file), contents, "{variant}");
                let book = doc.book().unwrap();
                assert_eq!(book.unit(), Unit::Part, "{variant}");
                assert_eq!(book.facts(), facts, "{variant}");
                assert_eq!(
                    book.title().as_deref(),
                    Some("Lanterns"),
                    "{variant}"
                );
            }
        }
    }
    // Before version 5 of the format a record has no trailing entries,
    // whatever its header's flags say.
    let mut old = lanterns(Encoding::Utf8)
        .compression(Compression::PalmDoc)
        .min_version(4)
        .bytes();
    let flags = record(&old, 0) + 0xF2;
    old[flags..flags + 2].copy_from_slice(&3u16.to_be_bytes());
    let doc = read_whole(&open(old, "old.mobi").unwrap());
    for (u, want) in units.iter().enumerate() {
        assert_eq!(&shown(&doc, u as u32), want, "version 4: unit {u}");
    }
    // A dictionary kindling packed with HUFF/CDIC: every entry as its source
    // says it.
    let source = String::from_utf8(fixture("mobi/words.html")).unwrap();
    let entry =
        regex::Regex::new(r"<b>(\w+)</b></idx:orth> ([^<]+)</idx:entry>")
            .unwrap();
    let entries: Vec<String> = (entry.captures_iter(&source))
        .map(|c| format!("{} {}", &c[1], &c[2]))
        .collect();
    assert_eq!(entries.len(), 280);
    let file = open(fixture("mobi/words.mobi"), "words.mobi").unwrap();
    let said: Vec<String> = (1..file.count())
        .flat_map(|u| {
            let part = file.layer().read(&file, u, false);
            (0..part.len()).map(move |n| part.text(n).to_owned())
        })
        .filter(|line| entries.contains(line))
        .collect();
    assert_eq!(said, entries);
}

/// `bytes`, a book whose text records are packed with PalmDOC, its text
/// records' bytes made garbage: pairs reaching before any text.
fn garbled(mut bytes: Vec<u8>) -> Vec<u8> {
    let start = |i: usize| {
        let at = 78 + 8 * i;
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    };
    let (first, end) = (start(1), start(2));
    for (n, byte) in bytes[first..end].iter_mut().enumerate() {
        *byte = if n % 2 == 0 { 0xBF } else { 0xFF };
    }
    bytes
}

/// `bytes`, a book whose text records are packed with PalmDOC, its first text
/// record made a letter and then copies of it, ten bytes each: far more text
/// than a record holds.
fn overlong(mut bytes: Vec<u8>) -> Vec<u8> {
    let start = |i: usize| {
        let at = 78 + 8 * i;
        u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    };
    let (first, end) = (start(1), start(2));
    bytes[first] = b'a';
    for (n, byte) in bytes[first + 1..end].iter_mut().enumerate() {
        // The pair 0x800F: one byte back, ten bytes long.
        *byte = if n % 2 == 0 { 0x80 } else { 0x0F };
    }
    bytes
}

#[test]
fn a_locked_or_damaged_mobi_says_why_and_one_laid_out_fixed_reads_as_text() {
    let book = || lanterns(Encoding::Utf8);
    const LOCKED: &str = "this book is locked (DRM)";
    const DAMAGED: &str = "the file is damaged";
    const TOO_LARGE: &str = "this book is too large to show";
    let rows: Vec<(&str, Vec<u8>, &str)> = vec![
        (
            "old Mobipocket encryption",
            book().encryption(1).bytes(),
            LOCKED,
        ),
        (
            "Mobipocket encryption",
            book().encryption(2).bytes(),
            LOCKED,
        ),
        (
            "encryption, its text garbage",
            garbled(
                book()
                    .compression(Compression::PalmDoc)
                    .encryption(2)
                    .bytes(),
            ),
            LOCKED,
        ),
        (
            "record offsets going backwards",
            book().offsets_backwards().bytes(),
            DAMAGED,
        ),
        (
            "text records past the database",
            book().records_past_the_end().bytes(),
            DAMAGED,
        ),
        ("compression 3", book().compression_code(3).bytes(), DAMAGED),
        (
            "PalmDOC copies reaching before the record's text",
            garbled(book().compression(Compression::PalmDoc).bytes()),
            DAMAGED,
        ),
        (
            "PalmDOC text past what a record holds",
            overlong(book().compression(Compression::PalmDoc).bytes()),
            DAMAGED,
        ),
        (
            "KF8 text locked beside MOBI 6 text that isn't",
            kf8_locked(fixture("mobi/small.mobi")),
            LOCKED,
        ),
    ];
    for (row, bytes, why) in rows {
        let said = open(bytes, "row.mobi").map(|_| ());
        assert_eq!(
            said.map_err(|e| e.to_string()),
            Err(why.to_owned()),
            "{row}"
        );
    }
    // A text said to be 2 GiB is refused before any of it is decoded.
    let bytes = garbled(
        book()
            .compression(Compression::PalmDoc)
            .text_length(2 << 30)
            .bytes(),
    );
    let held = HeldBytes::Memory(bytes.into());
    let settings = HtmlSettings::default();
    let (said, peak) =
        peak_of(|| MobiFile::open(held, &settings, "huge.mobi").map(|_| ()));
    assert_eq!(said.map_err(|e| e.to_string()), Err(TOO_LARGE.to_owned()));
    assert!(peak < 1 << 20, "{peak} bytes held");
    // KF8 text whose skeletons can't be read: the MOBI 6 text beside it is
    // shown.
    let file = open(
        skeletons_claiming_all(fixture("mobi/small.mobi")),
        "row.mobi",
    )
    .unwrap();
    let doc = read_whole(&file);
    assert_eq!(
        doc.book().unwrap().facts()[0],
        ("Format", "MOBI".to_owned())
    );
    assert_eq!(rules(&file)[1].as_deref(), Some("────"));
    // MOBI 6 text laid out fixed (EXTH 122 `true`) reads as the same text not
    // laid out so.
    let fixed =
        open(book().exth(122, b"true").bytes(), "fixed.mobi").unwrap();
    let flowing = open(book().bytes(), "flowing.mobi").unwrap();
    assert_eq!(fixed.count(), flowing.count());
    let (fixed, flowing) = (read_whole(&fixed), read_whole(&flowing));
    for u in 0..3 {
        assert_eq!(shown(&fixed, u), shown(&flowing, u), "part {u}");
    }
    // So an AZW3 laid out fixed with a page of text among its pictures,
    // through the format too: its cover on the front (its page left out),
    // then its text and its last picture.
    let night = fixture("mobi/night.azw3");
    let input = Input::Stream {
        store: Arc::new(MemStore::new(night.clone())),
        name: "stdin".to_owned(),
        hint: None,
    };
    let doc = MobiFormat::default()
        .open(input, &OpenCx::default())
        .unwrap();
    assert!(doc.book().unwrap().has(BookView::Text), "read as text");
    let file = open(night, "night.azw3").unwrap();
    let doc = read_whole(&file);
    assert_eq!(file.count(), 3);
    assert_eq!(
        shown(&doc, 0),
        [
            "[cover 60×90]",
            "",
            "# A Night Shift",
            "═",
            "",
            "C. Writer",
            ""
        ]
    );
    assert_eq!(
        shown(&doc, 1),
        ["── The Stairs ──", "", "The keeper climbed the stairs.", ""]
    );
    assert_eq!(shown(&doc, 2), ["── The Sea ──", "", "[picture 60×90]"]);
    // A MOBI is told by `BOOKMOBI` at byte 60, a stream that may still be one
    // by a name padded with NULs.
    let bytes = book().bytes();
    assert!(is_mobi(&bytes) && is_book(&bytes));
    let mut palm_doc = bytes.clone();
    palm_doc[60..68].copy_from_slice(b"TEXtREAd");
    assert!(!is_mobi(&palm_doc));
    assert!(!is_mobi(&bytes[..67]));
    assert!(may_be_a_book(&bytes[..40]) && may_be_a_book(&bytes[..67]));
    // From byte 68 on, a stream says whether it is a MOBI: one that isn't is
    // no book.
    assert!(!may_be_a_book(&palm_doc[..68]));
    assert!(!may_be_a_book(
        &b"Forty bytes of plain text, and no more.\n"[..40]
    ));
}

/// The big-endian 32-bit number at `at` in `bytes`.
fn be32(bytes: &[u8], at: usize) -> usize {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

/// Where record `i` of the database `bytes` starts.
fn record(bytes: &[u8], i: usize) -> usize {
    be32(bytes, 78 + 8 * i)
}

/// Where the value of record 0's EXTH entry of type `kind` is.
fn exth_entry(bytes: &[u8], kind: usize) -> usize {
    let first = record(bytes, 0);
    let mut at = first + 16 + be32(bytes, first + 20);
    assert_eq!(&bytes[at..at + 4], b"EXTH");
    let count = be32(bytes, at + 8);
    at += 12;
    for _ in 0..count {
        if be32(bytes, at) == kind {
            return at + 8;
        }
        at += be32(bytes, at + 4);
    }
    panic!("no EXTH entry {kind}");
}

/// The record of the KF8 text's record 0 in `bytes`, a file holding MOBI 6
/// text and KF8.
fn kf8_record(bytes: &[u8]) -> usize {
    be32(bytes, exth_entry(bytes, 121))
}

/// `bytes` with record 0's EXTH entry of type `kind` made one of type
/// `other`.
fn exth_retyped(mut bytes: Vec<u8>, kind: usize, other: u32) -> Vec<u8> {
    let at = exth_entry(&bytes, kind) - 8;
    bytes[at..at + 4].copy_from_slice(&other.to_be_bytes());
    bytes
}

/// `bytes`, a file holding both texts, its KF8 text no longer named: its MOBI
/// 6 alone.
fn without_kf8(mut bytes: Vec<u8>) -> Vec<u8> {
    let at = exth_entry(&bytes, 121);
    bytes[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    bytes
}

/// `bytes`, a file holding both texts, its KF8 header (alone) saying its text
/// is encrypted.
fn kf8_locked(mut bytes: Vec<u8>) -> Vec<u8> {
    let header = record(&bytes, kf8_record(&bytes));
    bytes[header + 12..header + 14].copy_from_slice(&2u16.to_be_bytes());
    bytes
}

/// `bytes`, a file holding both texts, its KF8 skeleton index's record of
/// entries claiming 2^32 − 1 of them.
fn skeletons_claiming_all(mut bytes: Vec<u8>) -> Vec<u8> {
    let base = kf8_record(&bytes);
    let index = base + be32(&bytes, record(&bytes, base) + 0xFC);
    let entries = record(&bytes, index + 1);
    assert_eq!(&bytes[entries..entries + 4], b"INDX");
    bytes[entries + 0x18..entries + 0x1C]
        .copy_from_slice(&u32::MAX.to_be_bytes());
    bytes
}

/// Unit `u` of `doc` past its rule: what it says (all of it for the front).
fn said<R: BookReader>(doc: &UnitText<R>, u: u32) -> Vec<String> {
    let shown = shown(doc, u);
    let past = if u == 0 { 0 } else { 2 };
    shown[past..].to_vec()
}

/// The first match of `pattern` in `doc` from `from` going `dir`.
fn first_found(
    doc: &dyn Document,
    pattern: &str,
    from: Anchor,
    dir: Direction,
) -> Option<Match> {
    let q = Query::new(pattern, CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut hit = None;
    doc.search(&q, from, dir, &cancel, &mut |m| {
        hit = Some(m);
        Flow::Stop
    });
    hit
}

#[test]
fn an_azw3_and_its_mobi_twin_read_as_the_epub_they_were_made_from() {
    let epub = read_whole(&opened("small3.epub"));
    let heading = |level, title: &str, unit| {
        (level, title.to_owned(), unit, title.to_owned())
    };
    let listed = vec![
        heading(1, "A Small Book", 1),
        heading(1, "Chapter I. Into the Woods", 2),
        heading(2, "A Clearing", 2),
        heading(1, "Chapter II. Out Again", 3),
        heading(2, "The Road Home", 3),
    ];
    // With no contents of its own, the headings found in its parts stand in:
    // the front's title among them.
    let mut found = vec![heading(1, "A Small Book", 0)];
    found.extend(listed.iter().cloned());
    let rule = |text: &str| Some(text.to_owned());
    let kf8_rules = vec![
        None,
        rule("── A Small Book ──"),
        rule("── Chapter I. Into the Woods ──"),
        rule("── Chapter II. Out Again ──"),
    ];
    let plain_rules = vec![None, rule("────"), rule("────"), rule("────")];
    let books = [
        ("small.azw3", fixture("mobi/small.azw3"), "AZW3"),
        ("small.mobi", fixture("mobi/small.mobi"), "AZW3"),
        (
            "small.mobi, its MOBI 6 text",
            without_kf8(fixture("mobi/small.mobi")),
            "MOBI",
        ),
        (
            "small.azw3, its cover named by EXTH 129 alone",
            exth_retyped(fixture("mobi/small.azw3"), 201, 999),
            "AZW3",
        ),
    ];
    for (name, bytes, format) in books {
        let file = open(bytes, name).expect(name);
        let doc = read_whole(&file);
        assert_eq!(file.count(), 4, "{name}");
        for u in 0..4 {
            assert_eq!(said(&doc, u), said(&epub, u), "{name}: part {u}");
        }
        assert_eq!(
            shown(&doc, 0),
            [
                "[cover 80×120]",
                "",
                "# A Small Book",
                "═",
                "",
                "Ada Example",
                ""
            ],
            "{name}"
        );
        let Block::Image(cover) = &*doc.block(block_id(0, SAID)) else {
            panic!("{name}: the cover first");
        };
        assert_eq!(cover.kind, ImageKind::Cover, "{name}");
        let book = doc.book().unwrap();
        assert_eq!(book.unit(), Unit::Part, "{name}");
        let facts = [
            ("Format", format),
            ("Title", "A Small Book"),
            ("Author", "Ada Example"),
            ("Language", "en-GB"),
            ("Parts", "3"),
        ]
        .map(|(fact, value)| (fact, value.to_owned()));
        assert_eq!(book.facts(), facts, "{name}");
        if format == "AZW3" {
            assert_eq!(rules(&file), kf8_rules, "{name}");
            assert_eq!(landed(&file), listed, "{name}");
        } else {
            assert_eq!(rules(&file), plain_rules, "{name}");
            assert_eq!(landed(&file), found, "{name}");
        }
    }
    // EXTH 129 alone, naming a record that holds no picture (as kindlegen's
    // books name the record after the cover): no cover. It names
    // `kindle:embed:N` (N in base 32), the Nth picture's record counted from
    // the first, record 0's at 0x6C; its signature made zeros.
    let mut bytes = exth_retyped(fixture("mobi/small.azw3"), 201, 999);
    let at = exth_entry(&bytes, 129);
    let len = be32(&bytes, at - 4) - 8;
    let name = std::str::from_utf8(&bytes[at..at + len]).unwrap();
    let n = usize::from_str_radix(
        name.strip_prefix("kindle:embed:").unwrap(),
        32,
    )
    .unwrap();
    let first = be32(&bytes, record(&bytes, 0) + 0x6C);
    let named = record(&bytes, first + n - 1);
    bytes[named..named + 8].fill(0);
    let doc = read_whole(&open(bytes, "uncovered.azw3").unwrap());
    assert_eq!(
        shown(&doc, 0),
        ["# A Small Book", "═", "", "Ada Example", ""]
    );
    // A guide of twenty-one parts, each as the EPUB's; a word of the last
    // alone is found from the top.
    let epub = read_whole(&opened("guide.epub"));
    let file = open(fixture("mobi/guide.azw3"), "guide.azw3").unwrap();
    assert_eq!(file.count(), 22);
    let doc = read_whole(&file);
    for u in 0..22 {
        assert_eq!(said(&doc, u), said(&epub, u), "part {u}");
    }
    let file = open(fixture("mobi/guide.azw3"), "guide.azw3").unwrap();
    let doc = UnitText::new(Arc::clone(&file));
    let top = Anchor::start(doc.first().unwrap());
    let hit =
        first_found(&doc, "albatross", top, Direction::Forward).unwrap();
    assert_eq!(split(hit.anchor.block).0, 21);
}

/// Why a MOBI can't be read.
const BOOK_REASONS: [&str; 3] = [
    "this book is locked (DRM)",
    "the file is damaged",
    "this book is too large to show",
];

/// Why a part of one can't be, said in its place.
const PART_REASONS: [&str; 2] =
    ["this chapter is too large to show", "the file is damaged"];

/// Panics anywhere in the process so far, whether caught or not.
static PANICS: AtomicUsize = AtomicUsize::new(0);

/// How many panics there have been so far, counted from the first call.
fn panics() -> usize {
    static COUNTING: Once = Once::new();
    COUNTING.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICS.fetch_add(1, Ordering::SeqCst);
            before(info);
        }));
    });
    PANICS.load(Ordering::SeqCst)
}

/// How much of a book [`opens_or_says_why`] reads once it opens.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Read {
    /// Every part, each through the text view's reading, every block of it
    /// asked for (its pictures opened).
    Whole,
    /// Its last part.
    Last,
}

/// `bytes` opened on a thread with the stack the book's own reading threads
/// have, within two seconds of the thread's work (its CPU time, which a busy
/// machine doesn't stretch as it does the clock's), then read as `read` says,
/// within two seconds more: the text of each block read (a part's reason
/// where it can't be read, one of [`PART_REASONS`]), else why it is no book
/// (one of [`BOOK_REASONS`]). Never a panic, caught or not.
fn opens_or_says_why(
    bytes: Vec<u8>,
    read: Read,
) -> Result<Vec<String>, String> {
    let before = panics();
    let outcome = std::thread::Builder::new()
        .stack_size(4 << 20)
        .spawn(move || {
            let started = cpu_time();
            let opened = open(bytes, "hostile.mobi");
            let opening = cpu_time() - started;
            let said = opened.map_err(|e| e.to_string()).map(|file| {
                let units = match read {
                    Read::Whole => 0..file.count(),
                    Read::Last => file.count() - 1..file.count(),
                };
                let mut said = Vec::new();
                for u in units {
                    let part = file.layer().read(&file, u, false);
                    if let Some(why) = part.failed() {
                        assert!(PART_REASONS.contains(&why), "{why}");
                        said.push(why.to_owned());
                    }
                    for n in 0..part.len() {
                        part.block(n);
                        said.push(part.text(n).to_owned());
                    }
                }
                said
            });
            (said, opening, cpu_time() - started - opening)
        })
        .unwrap()
        .join();
    let (said, opening, reading) =
        outcome.expect("no panic reaches the reader");
    assert_eq!(panics(), before, "a panic, caught or not");
    assert!(
        opening < Duration::from_secs(2),
        "opened in {opening:?} of work"
    );
    assert!(
        reading < Duration::from_secs(2),
        "read in {reading:?} of work"
    );
    if let Err(why) = &said {
        assert!(BOOK_REASONS.contains(&why.as_str()), "{why}");
    }
    said
}

/// `bytes` with record `i`'s first `with.len()` bytes as `with`.
fn record_patched(
    mut bytes: Vec<u8>,
    i: usize,
    at: usize,
    with: &[u8],
) -> Vec<u8> {
    let start = record(&bytes, i) + at;
    bytes[start..start + with.len()].copy_from_slice(with);
    bytes
}

/// How a book's bytes are harmed: cut short, a byte changed (in its first 4
/// KiB, where its headers are, or anywhere), or a piece of another book put
/// in.
#[derive(Clone, Debug)]
enum Harm {
    Cut(prop::sample::Index),
    Head(prop::sample::Index, u8),
    Flip(prop::sample::Index, u8),
    Splice(
        prop::sample::Index,
        prop::sample::Index,
        prop::sample::Index,
    ),
}

fn harm() -> impl Strategy<Value = Harm> {
    let index = any::<prop::sample::Index>;
    prop_oneof![
        index().prop_map(Harm::Cut),
        (index(), 1..=u8::MAX).prop_map(|(at, bits)| Harm::Head(at, bits)),
        (index(), 1..=u8::MAX).prop_map(|(at, bits)| Harm::Flip(at, bits)),
        (index(), index(), index())
            .prop_map(|(at, from, len)| Harm::Splice(at, from, len)),
    ]
}

/// `bytes` with `harms` done, one after another, pieces put in taken from
/// `other`.
fn harmed(mut bytes: Vec<u8>, other: &[u8], harms: &[Harm]) -> Vec<u8> {
    for harm in harms {
        match harm {
            Harm::Cut(at) => bytes.truncate(at.index(bytes.len() + 1)),
            Harm::Head(at, bits) if !bytes.is_empty() => {
                let at = at.index(bytes.len().min(4096));
                bytes[at] ^= bits;
            }
            Harm::Flip(at, bits) if !bytes.is_empty() => {
                let at = at.index(bytes.len());
                bytes[at] ^= bits;
            }
            Harm::Head(..) | Harm::Flip(..) => {}
            Harm::Splice(at, from, len) => {
                let from = from.index(other.len());
                let len = len.index((other.len() - from).min(4096) + 1);
                let at = at.index(bytes.len() + 1);
                bytes.splice(at..at, other[from..from + len].iter().copied());
            }
        }
    }
    bytes
}

#[test]
fn any_bytes_open_as_a_mobi_or_say_why() {
    let damaged = Err("the file is damaged".to_owned());
    let text = "<html><body><p>Some text.</p></body></html>";
    let huffed = |dictionary| {
        let book = MobiBook::new(text).compression(Compression::Huff);
        book.dictionary(dictionary).bytes()
    };
    // A packed phrase naming itself; phrases each naming the next twice,
    // forty deep (2^40 bytes, were they unpacked); a dictionary of 64 records
    // whose packed phrases each name an empty phrase a quarter of a million
    // times. Code `b` names phrase `255 - b`.
    let itself =
        huffed(vec![huff_of_bytes(), cdic(&[(vec![255], false)], 1)]);
    assert_eq!(opens_or_says_why(itself, Read::Whole), damaged);
    let mut chain: Vec<(Vec<u8>, bool)> =
        (0..40u8).map(|i| (vec![254 - i; 2], false)).collect();
    chain.push((b"x".to_vec(), true));
    let deep = huffed(vec![huff_of_bytes(), cdic(&chain, 41)]);
    assert_eq!(opens_or_says_why(deep, Read::Whole), damaged);
    let mut empty = vec![huff_of_bytes()];
    empty.extend((0..64).map(|_| cdic_sharing(14, &[0xFF; 0x7FFF])));
    assert_eq!(opens_or_says_why(huffed(empty), Read::Whole), damaged);

    // 66,000 sections in records of 64 bytes: the parts past the most a book
    // has join its last.
    let sections = "<p>x</p><mbp:pagebreak/>".repeat(66_000);
    let book = MobiBook::new(&sections).record_size(64).bytes();
    let file = open(book.clone(), "sections.mobi").unwrap();
    assert_eq!(file.count() as usize, MAX_UNITS);
    let last = opens_or_says_why(book, Read::Last).unwrap();
    assert_eq!(
        last.iter().filter(|s| *s == "x").count(),
        66_000 - (MAX_UNITS - 2)
    );

    // A page break whose quote never closes, each 8 MiB, through 32 MiB of
    // text: looked through once. It is no page break, and the text, all of it
    // inside a tag left open, shows nothing: the book is its front.
    // So 8 MiB of page break starts, none of them closed: each byte looked
    // through once.
    let open_break =
        format!("<mbp:pagebreak \"{}", "a".repeat((8 << 20) - 16)).repeat(4);
    let starts = "<mbp:pagebreak".repeat((8 << 20) / 14);
    for (text, name) in [(open_break, "break.mobi"), (starts, "starts.mobi")]
    {
        let book = MobiBook::new(&text).bytes();
        let started = cpu_time();
        let file = open(book, name).unwrap();
        let took = cpu_time() - started;
        assert!(
            took < Duration::from_secs(2),
            "{name}: opened in {took:?} of work"
        );
        assert_eq!(file.count(), 1, "{name}");
    }

    // Contents of 100,000 entries: the first 65,536 kept.
    let entries: Vec<(u32, u8, String)> =
        (0..100_000).map(|n| (0, 1, format!("Part {n}"))).collect();
    let listed: Vec<(u32, u8, &str)> = entries
        .iter()
        .map(|(at, l, t)| (*at, *l, t.as_str()))
        .collect();
    let book = MobiBook::new(text).ncx(&listed).bytes();
    assert!(opens_or_says_why(book.clone(), Read::Whole).is_ok());
    let file = open(book, "contents.mobi").unwrap();
    assert_eq!(file.contents().unwrap().len(), 1 << 16);

    // KF8: a fragment inserted past its skeleton; 65,000 fragments inserted
    // at one place of one part; an FDST claiming 2^32 − 1 flows.
    let skeleton = b"<html><body><p>Start</p></body></html>".to_vec();
    let inside = (skeleton.len() - "</body></html>".len()) as u32;
    let past = kf8_book(&[(
        skeleton.clone(),
        vec![(skeleton.len() as u32 + 10, b"<p>x</p>".to_vec())],
    )]);
    let said = opens_or_says_why(past, Read::Whole).unwrap();
    assert!(said.contains(&"the file is damaged".to_owned()), "{said:?}");
    let fragments = (0..65_000).map(|_| (inside, vec![b'x'; 128])).collect();
    let many = kf8_book(&[(skeleton.clone(), fragments)]);
    let said = opens_or_says_why(many, Read::Whole).unwrap();
    assert!(
        said.iter()
            .any(|s| s.starts_with("Startxxxx") || s.starts_with("xxxx")),
        "{:?}",
        &said[..said.len().min(4)]
    );
    let small = fixture("mobi/small.azw3");
    let fdst = be32(&small, record(&small, 0) + 0xC0);
    let flows = record_patched(small, fdst, 8, &u32::MAX.to_be_bytes());
    assert_eq!(opens_or_says_why(flows, Read::Whole), damaged);
    // 65,534 skeletons each claiming one part of 8 MiB: the part is read
    // once, and every part overlapping the one before it is damaged, saying
    // so in its place.
    let text = format!("<p>{}</p>", "x".repeat((8 << 20) - 7));
    let claimed = kf8_claimed(text.as_bytes(), 65_534);
    assert_eq!(
        opens_or_says_why(claimed, Read::Last),
        Ok(vec!["the file is damaged".to_owned()])
    );

    // The fixtures and the writer's books (PalmDOC, HUFF/CDIC) cut short,
    // their bytes changed, pieces of one put in another.
    let books = [
        fixture("mobi/small.azw3"),
        fixture("mobi/small.mobi"),
        fixture("mobi/guide.azw3"),
        fixture("mobi/words.mobi"),
        lanterns(Encoding::Utf8)
            .compression(Compression::PalmDoc)
            .trailing(3)
            .bytes(),
        lanterns(Encoding::Cp1252)
            .compression(Compression::Huff)
            .bytes(),
    ];
    let mut runner = TestRunner::new(ProptestConfig {
        source_file: Some(file!()),
        ..ProptestConfig::with_cases(256)
    });
    let cases = (
        0..books.len(),
        0..books.len(),
        prop::collection::vec(harm(), 1..6),
    );
    runner
        .run(&cases, |(one, other, harms)| {
            let bytes = harmed(books[one].clone(), &books[other], &harms);
            let _ = opens_or_says_why(bytes, Read::Whole);
            Ok(())
        })
        .unwrap();
}
