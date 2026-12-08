//! EPUB books: their package, their contents and their parts, read as few
//! reads them.
//!
//! The fixtures in `tests/fixtures/` were made with ImageMagick and pandoc
//! 3.12.1, from `small.md` and `guide.md` (both made up for these tests: a
//! short book, and a guide to twenty lighthouses, a chapter each):
//!
//! ```sh
//! magick -size 80x120 xc:'#c81e1e' cover.png
//! export SOURCE_DATE_EPOCH=1700000000
//! pandoc small.md -t epub3 --epub-cover-image=cover.png -o small3.epub
//! pandoc small.md -t epub2 --epub-cover-image=cover.png -o small2.epub
//! pandoc guide.md -t epub3 --epub-cover-image=cover.png -o guide.epub
//! ```
//!
//! `locked.epub` (for the app's tests: a book a store locked,
//! `META-INF/rights.xml`, beside a container, a package and one chapter
//! written by hand) was packed with Info-ZIP's `zip`, its `mimetype` first
//! and stored:
//!
//! ```sh
//! zip -X0 locked.epub mimetype
//! zip -X9r locked.epub META-INF OPS
//! ```

mod common;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use common::zip::{Item, Zip};
use common::{book, cpu_time, fixture, open_named, opened};
use few_doc::book::{
    BookReader, RULE, ReadUnit, SAID, UnitReader, UnitText, block_id, split,
};
use few_doc::{
    Anchor, Block, BookView, Cancel, CaseMode, Direction, Document, Flow,
    Form, Heading, HeadingAt, ImageKind, LineNumber, Match, Query, Reading,
    Unit, UnitPlace,
};
use few_fmt_book::{EpubBook, EpubFile, EpubFormat, MobiFormat};
use few_fmt_html::HtmlSettings;
use few_format::{Format, Input, OpenCx};
use few_stream::{HeldBytes, MemStore};
use proptest::prelude::*;
use ratatui_core::style::Modifier;

/// How long a part's text is waited for.
const WAIT: Duration = Duration::from_secs(10);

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
fn shown(doc: &UnitText<EpubFile>, u: u32) -> Vec<String> {
    let first = doc.block_holding(block_id(u, RULE)).unwrap();
    std::iter::successors(Some(first), |&id| doc.next(id))
        .take_while(|&id| split(id).0 == u)
        .map(|id| seen(&doc.block(id)))
        .collect()
}

/// `file` with every unit read and kept.
fn read_whole(file: &Arc<EpubFile>) -> UnitText<EpubFile> {
    for u in 0..file.count() {
        file.layer().read(file, u, true);
    }
    UnitText::new(Arc::clone(file))
}

/// Every match of `pattern` (case kept) in `doc` from `from` going `dir`.
fn found(
    doc: &dyn Document,
    pattern: &str,
    from: Anchor,
    dir: Direction,
) -> Vec<Match> {
    let q = Query::new(pattern, CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut hits = Vec::new();
    doc.search(&q, from, dir, &cancel, &mut |m| {
        hits.push(m);
        Flow::Continue
    });
    hits
}

/// The first match of `pattern` in `doc` from `from` going `dir`, where the
/// search stops.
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

/// The units of `file` kept now.
fn kept(file: &Arc<EpubFile>) -> Vec<u32> {
    (0..file.count())
        .filter(|&u| file.layer().cached(u).is_some())
        .collect()
}

#[test]
fn a_book_opens_at_its_cover_with_its_title_authors_and_chapters() {
    let file = opened("small3.epub");
    let doc = read_whole(&file);
    // The front: the cover as a cover, the title, the author; no rule, no
    // number.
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
        ]
    );
    // pandoc's cover page is left out: the title page comes next, under a
    // plain rule (the contents name no title for it).
    assert_eq!(
        shown(&doc, 1),
        [
            "────",
            "",
            "# A Small Book",
            "═",
            "",
            "Ada Example",
            "",
            "Least Press",
            ""
        ]
    );
    // Each chapter under the title its contents give it, its notes gathered
    // after it, marked as their first links mark them.
    assert_eq!(
        shown(&doc, 2),
        [
            "── Chapter I. Into the Woods ──",
            "",
            "# Chapter I. Into the Woods",
            "═",
            "",
            "The path went into the woods, as paths do.[1] See the web or \
             the second chapter.",
            "",
            "## A Clearing",
            "─",
            "",
            "A clearing opened.[2] The trees stood back.",
            "",
            "",
            "Tree | Height",
            "Oak | 20 m",
            "Ash | 15 m",
            "",
            "",
            "[rule]",
            "",
            "[2] A note in the middle of the chapter.",
            "[1] The first note.",
            ""
        ]
    );
    assert_eq!(
        shown(&doc, 3),
        [
            "── Chapter II. Out Again ──",
            "",
            "# Chapter II. Out Again",
            "═",
            "",
            "They came out again at dusk.[1]",
            "",
            "[picture 80×120]",
            "A red cover",
            "",
            "## The Road Home",
            "─",
            "",
            "The road went home.",
            "",
            "[rule]",
            "",
            "[1] The second note."
        ]
    );
    // Emphasis in its look, the web link a link, the link into the book
    // plain.
    let paragraph = doc.block(block_id(2, SAID + 3));
    let line = paragraph.as_line().unwrap();
    let at = |piece: &str| line.text().find(piece).unwrap() as u32;
    let italic = line.style_at(at("into the woods")).0.add_modifier;
    assert!(italic.contains(Modifier::ITALIC));
    let link = |piece| {
        line.style_at(at(piece))
            .1
            .link
            .and_then(|id| line.link_target(id))
    };
    assert_eq!(link("the web"), Some("https://example.org/woods"));
    assert_eq!(link("the second chapter"), None);
    // A search finds the heading, never the rule that says the same.
    let top = Anchor::start(doc.first().unwrap());
    let woods: Vec<(u32, u32, u32)> =
        found(&doc, "Woods", top, Direction::Forward)
            .iter()
            .map(|m| {
                (
                    split(m.anchor.block).0,
                    split(m.anchor.block).1,
                    m.anchor.offset,
                )
            })
            .collect();
    assert_eq!(woods, [(2, SAID, 20)]);
    // The parts are numbered from 1, the front going with the first.
    assert_eq!(doc.line_holding(block_id(3, RULE)), LineNumber::Known(3));
    assert_eq!(doc.line_holding(block_id(0, SAID)), LineNumber::Known(1));
    let book = doc.book().unwrap();
    assert_eq!(book.unit(), Unit::Part);
    assert!(book.has(BookView::Text) && !book.has(BookView::Pages));
    let facts = [
        ("Format", "EPUB 3.0"),
        ("Title", "A Small Book"),
        ("Author", "Ada Example"),
        ("Language", "en-GB"),
        ("Publisher", "Least Press"),
        ("Parts", "3"),
    ]
    .map(|(fact, value)| (fact, value.to_owned()));
    assert_eq!(book.facts(), facts);
    assert_eq!(book.title().as_deref(), Some("A Small Book"));
    assert_eq!(doc.title().as_deref(), Some("A Small Book"));

    // With pictures shown as their lines, a search finds a picture by its
    // line in a part it reads without keeping, as in one kept: here beside
    // its caption.
    let file = opened("small3.epub");
    let doc = UnitText::new(Arc::clone(&file));
    doc.rendered().unwrap().pictures_as_lines(true);
    let top = Anchor::start(doc.first().unwrap());
    let parts = |hits: Vec<Match>| {
        hits.iter()
            .map(|m| split(m.anchor.block).0)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        parts(found(&doc, "red cover", top, Direction::Forward)),
        [3, 3]
    );
    assert_eq!(kept(&file), [0]);
}

/// Why a book can't be read.
const BOOK_REASONS: [&str; 3] = [
    "this book is locked (DRM)",
    "the file is damaged",
    "this book is too large to show",
];

/// Why a part of a book can't be read, said in its place.
const PART_REASONS: [&str; 4] = [
    "this chapter is too large to show",
    "few can't show this part of the book",
    "the file is damaged",
    "this book is locked (DRM)",
];

/// Markup that means something to one reader or another, spliced into a file.
const SPLICED: &[&str] = &[
    "<",
    "</",
    ">",
    "/>",
    "\"",
    "'",
    "&",
    "&#x110000;",
    "&amp;",
    "<!--",
    "-->",
    "<![CDATA[",
    "]]>",
    "<!DOCTYPE x [<!ENTITY a \"aaaaaaaa\">]>&a;",
    "\0",
    "\u{feff}",
    "xmlns=\"urn:x\"",
    "<div><div><div><div><div><div><div><div>",
    "<a href=\"../../../../x\">",
    "<a href=\"#fn1\" epub:type=\"noteref\">",
    "<aside epub:type=\"footnote\" id=\"fn1\">",
    "<img src=\"../media/file0.png\"/>",
    "<img src=\"cover.png\"/>",
    "<table><tr><td>",
    "<item id=\"x\" href=\"\" media-type=\"image/png\" \
     properties=\"cover-image\"/>",
    "<itemref idref=\"nav\"/>",
    "<itemref idref=\"missing\"/>",
    "<meta property=\"rendition:layout\">reflowable</meta>",
    "<li><a href=\"text/ch001.xhtml#nowhere\">",
    "%2e%2e/",
];

/// What is done to a file in a book, or to the whole book's bytes.
#[derive(Clone, Debug)]
enum Harm {
    /// Cut short there.
    Cut(prop::sample::Index),
    /// A byte flipped there.
    Flip(prop::sample::Index, u8),
    /// Markup spliced in there.
    Splice(prop::sample::Index, &'static str),
}

fn harm() -> impl Strategy<Value = Harm> {
    prop_oneof![
        any::<prop::sample::Index>().prop_map(Harm::Cut),
        (any::<prop::sample::Index>(), 1..=u8::MAX)
            .prop_map(|(at, bits)| Harm::Flip(at, bits)),
        (any::<prop::sample::Index>(), prop::sample::select(SPLICED))
            .prop_map(|(at, piece)| Harm::Splice(at, piece)),
    ]
}

/// `bytes` with `harms` done to them, one after another.
fn harmed(mut bytes: Vec<u8>, harms: &[Harm]) -> Vec<u8> {
    for harm in harms {
        let at = |index: &prop::sample::Index| index.index(bytes.len() + 1);
        match harm {
            Harm::Cut(index) => bytes.truncate(at(index)),
            Harm::Flip(index, bits) => {
                if !bytes.is_empty() {
                    let at = index.index(bytes.len());
                    bytes[at] ^= bits;
                }
            }
            Harm::Splice(index, piece) => {
                let at = at(index);
                bytes.splice(at..at, piece.bytes());
            }
        }
    }
    bytes
}

/// `small3.epub` with `harms` done to its bytes (`file` none), or to its file
/// `file` in the archive, which is then packed again whole.
fn harmed_book(file: Option<prop::sample::Index>, harms: &[Harm]) -> Vec<u8> {
    let bytes = fixture("small3.epub");
    let Some(file) = file else {
        return harmed(bytes, harms);
    };
    let archive = few_fmt_book::Archive::open(&bytes[..]).unwrap();
    let entries = archive.entries();
    let chosen = file.index(entries.len());
    let zip =
        entries
            .iter()
            .enumerate()
            .fold(Zip::new(), |zip, (n, entry)| {
                let mut read =
                    archive.read(entry, u64::MAX).unwrap().into_owned();
                if n == chosen {
                    read = harmed(read, harms);
                }
                let item = if n == 0 {
                    Item::stored(entry.name(), &read)
                } else {
                    Item::deflated(entry.name(), &read)
                };
                zip.with(item)
            });
    zip.build()
}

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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn any_bytes_open_as_a_book_or_say_why(
        file in prop::option::of(any::<prop::sample::Index>()),
        harms in prop::collection::vec(harm(), 1..6),
    ) {
        let bytes = harmed_book(file, &harms);
        let before = panics();
        // On a thread with the stack the book's own reading threads have.
        let outcome = std::thread::Builder::new()
            .stack_size(4 << 20)
            .spawn(move || {
                let started = cpu_time();
                let said = match open_named(bytes, "harmed.epub") {
                    Ok(file) => {
                        let _ =
                            (file.facts(), file.contents().map(|c| c.len()));
                        let parts = (0..file.count()).map(|u| {
                            let read = file.layer().read(&file, u, false);
                            read.failed().map(str::to_owned)
                        });
                        Ok(parts.collect::<Vec<_>>())
                    }
                    Err(e) => Err(e.to_string()),
                };
                (said, cpu_time() - started)
            })
            .unwrap()
            .join();
        let (said, took) = outcome.expect("no panic reaches the reader");
        match said {
            Ok(parts) => {
                for why in parts.iter().flatten() {
                    prop_assert!(
                        PART_REASONS.contains(&why.as_str()),
                        "{why}"
                    );
                }
            }
            Err(why) => {
                prop_assert!(BOOK_REASONS.contains(&why.as_str()), "{why}")
            }
        }
        prop_assert_eq!(panics(), before, "a panic, caught or not");
        prop_assert!(took < Duration::from_secs(2), "{took:?}");
    }
}

#[test]
fn contents_point_into_their_chapters_and_search_reaches_every_one() {
    let file = opened("guide.epub");
    // Every entry of the contents lands on its heading.
    for (level, title, unit, text) in landed(&file) {
        assert_eq!(text, title, "level {level} in part {unit}");
    }
    // A word in the last part alone, found from the top and from the end:
    // only that part is kept (the front always is).
    let file = opened("guide.epub");
    let doc = UnitText::new(Arc::clone(&file));
    let last = file.count() - 1;
    let top = Anchor::start(doc.first().unwrap());
    let forward =
        first_found(&doc, "albatross", top, Direction::Forward).unwrap();
    assert_eq!(split(forward.anchor.block).0, last);
    assert_eq!(kept(&file), [0, last]);
    let end = Anchor {
        block: doc.last().unwrap(),
        offset: u32::MAX,
    };
    let backward =
        first_found(&doc, "albatross", end, Direction::Backward).unwrap();
    assert_eq!(backward, forward);
    assert_eq!(kept(&file), [0, last]);
    // A reading no longer wanted a few blocks into a part gives up between
    // its blocks: nothing comes of it, and nothing is kept.
    let asked = AtomicUsize::new(0);
    let unwanted = || asked.fetch_add(1, Ordering::SeqCst) >= 3;
    assert!(
        file.layer()
            .read_while(&file, 12, true, &unwanted)
            .is_none()
    );
    assert!(asked.load(Ordering::SeqCst) > 4, "asked between blocks");
    assert_eq!(kept(&file), [0, last]);
}

/// What a heading of a book's contents is: its level, its title, its unit,
/// and the text of the block where it lands.
type Landed = (u8, String, u32, String);

/// `book`'s contents, each heading with the text of the block its place lands
/// on.
fn landed(file: &Arc<EpubFile>) -> Vec<Landed> {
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

/// Each part's rule, the front's none.
fn rules(file: &Arc<EpubFile>) -> Vec<Option<String>> {
    let doc = UnitText::new(Arc::clone(file));
    (0..4)
        .map(|u| {
            file.rule(u).map(|_| {
                let block = doc.block(block_id(u, RULE));
                block.as_line().unwrap().text().to_owned()
            })
        })
        .collect()
}

#[test]
fn epub2_and_epub3_give_the_same_contents_and_text() {
    let heading = |level, title: &str, unit| {
        (level, title.to_owned(), unit, title.to_owned())
    };
    let chapters = [
        heading(1, "Chapter I. Into the Woods", 2),
        heading(2, "A Clearing", 2),
        heading(1, "Chapter II. Out Again", 3),
        heading(2, "The Road Home", 3),
    ];
    // EPUB 3's nav names the chapters and their sections; EPUB 2's NCX names
    // the title page too, by the book's title.
    let epub3 = opened("small3.epub");
    let epub2 = opened("small2.epub");
    assert_eq!(landed(&epub3), chapters);
    let mut with_title_page = vec![heading(1, "A Small Book", 1)];
    with_title_page.extend(chapters.iter().cloned());
    assert_eq!(landed(&epub2), with_title_page);
    // Each part's rule is titled by the first entry leading into it; one the
    // contents don't name is plain. The front has none.
    let rule = |text: &str| Some(text.to_owned());
    let into = rule("── Chapter I. Into the Woods ──");
    let out = rule("── Chapter II. Out Again ──");
    assert_eq!(
        rules(&epub3),
        [None, rule("────"), into.clone(), out.clone()]
    );
    assert_eq!(rules(&epub2), [None, rule("── A Small Book ──"), into, out]);
    // The chapters say the same up to their notes, which EPUB 2 marks and
    // gathers its own way: its note marks aren't bracketed.
    let said = |file: &Arc<EpubFile>, u| -> Vec<String> {
        let doc = read_whole(file);
        let lines = shown(&doc, u).into_iter().skip(SAID as usize);
        let before_the_notes = lines.take_while(|line| line != "[rule]");
        before_the_notes
            .map(|line| line.replace(['[', ']'], ""))
            .collect()
    };
    for u in [2, 3] {
        assert_eq!(said(&epub3, u), said(&epub2, u), "part {u}");
    }
    // An entry leading past a part's first text doesn't title its rule.
    let led = |fragment: &str| {
        let nav = format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\" \
             xmlns:epub=\"http://www.idpf.org/2007/ops\">
<body><nav epub:type=\"toc\"><ol><li><a \
    href=\"text/c1.xhtml{fragment}\">Hello</a></li></ol></nav></body></html>"
        );
        let item = concat!(
            r#"<item id="nav" href="nav.xhtml" "#,
            r#"media-type="application/xhtml+xml" properties="nav"/>"#,
        );
        let file = open_named(
            book("", item, vec![("OPS/nav.xhtml", nav.into_bytes())]),
            "made",
        )
        .unwrap();
        file.rule(1)
    };
    assert_eq!(led(""), rule("── Hello ──"));
    assert_eq!(led("#top"), rule("── Hello ──"));
    assert_eq!(led("#later"), rule("────"));
}

#[test]
fn a_locked_or_fixed_layout_book_says_why() {
    let encrypted = |algorithm: &str, uri: &str| {
        format!(
            "<?xml version=\"1.0\"?>
<encryption xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"
    xmlns:enc=\"http://www.w3.org/2001/04/xmlenc#\">
<enc:EncryptedData><enc:EncryptionMethod Algorithm=\"{algorithm}\"/>
<enc:CipherData><enc:CipherReference \
    URI=\"{uri}\"/></enc:CipherData></enc:EncryptedData>
</encryption>"
        )
        .into_bytes()
    };
    let font =
        r#"<item id="font" href="fonts/a.otf" media-type="font/otf"/>"#;
    const APPLE: &str = "META-INF/com.apple.ibooks.display-options.xml";
    let apple = |fixed: bool| {
        format!(
            "<?xml version=\"1.0\"?><display_options><platform name=\"*\">
<option name=\"specified-fonts\">true</option><option \
    name=\"fixed-layout\">{fixed}</option>
</platform></display_options>"
        )
        .into_bytes()
    };
    let rows: Vec<(&str, Vec<u8>, Result<(), &str>)> = vec![
        (
            "a store's lock",
            book(
                "",
                "",
                vec![("META-INF/rights.xml", b"<rights/>".to_vec())],
            ),
            Err("this book is locked (DRM)"),
        ),
        (
            "a chapter encrypted",
            book(
                "",
                "",
                vec![(
                    "META-INF/encryption.xml",
                    encrypted(
                        "http://www.w3.org/2001/04/xmlenc#aes128-cbc",
                        "OPS/text/c1.xhtml",
                    ),
                )],
            ),
            Err("this book is locked (DRM)"),
        ),
        (
            "a font obfuscated, and nothing else",
            book(
                "",
                font,
                vec![
                    ("OPS/fonts/a.otf", vec![0; 64]),
                    (
                        "META-INF/encryption.xml",
                        encrypted(
                            "http://www.idpf.org/2008/embedding",
                            "OPS/fonts/a.otf",
                        ),
                    ),
                ],
            ),
            Ok(()),
        ),
        // A book laid out fixed whose page holds text reads as that text.
        (
            "a fixed layout",
            book(
                r#"<meta property="rendition:layout">pre-paginated</meta>"#,
                "",
                vec![],
            ),
            Ok(()),
        ),
        (
            "a fixed layout as EPUB 2 says it",
            book(r#"<meta name="fixed-layout" content="true"/>"#, "", vec![]),
            Ok(()),
        ),
        (
            "a fixed layout as Apple's display options say it",
            book("", "", vec![(APPLE, apple(true))]),
            Ok(()),
        ),
        (
            "Apple's display options saying no fixed layout",
            book("", "", vec![(APPLE, apple(false))]),
            Ok(()),
        ),
        (
            "no container",
            Zip::new()
                .with(Item::stored("mimetype", b"application/epub+zip"))
                .with(Item::stored("OPS/content.opf", b"<package/>"))
                .build(),
            Err("the file is damaged"),
        ),
    ];
    for (what, bytes, want) in rows {
        let got = open_named(bytes, "made.epub").map(|_| ());
        let want = want.map_err(str::to_owned);
        assert_eq!(got.map_err(|e| e.to_string()), want, "{what}");
    }
}

/// A book of `files` (paths under `OEBPS/`) whose package document,
/// `OEBPS/content.opf`, is `opf`: `mimetype` first, then the container, the
/// package and the files, as the converters pack them.
fn packed(opf: &str, files: Vec<(String, Vec<u8>)>) -> Vec<u8> {
    let container = "<?xml version=\"1.0\"?>
<container version=\"1.0\" \
    xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">
<rootfiles><rootfile full-path=\"OEBPS/content.opf\" \
    media-type=\"application/oebps-package+xml\"/></rootfiles>
</container>";
    let zip = Zip::new()
        .with(Item::stored("mimetype", b"application/epub+zip"))
        .with(Item::deflated(
            "META-INF/container.xml",
            container.as_bytes(),
        ))
        .with(Item::deflated("OEBPS/content.opf", opf.as_bytes()));
    files
        .into_iter()
        .fold(zip, |zip, (path, bytes)| {
            zip.with(Item::stored(&format!("OEBPS/{path}"), &bytes))
        })
        .build()
}

/// A page as Kindle Comic Converter writes one: its size in a `viewport`, its
/// pictures (two when it split a page) in a centred box, a dot for Kindles,
/// and its first picture again in the hidden boxes of Kindle's panel view.
fn kcc_page(viewport: (u32, u32), pictures: &[&str]) -> Vec<u8> {
    let (w, h) = viewport;
    let shown: String = pictures
        .iter()
        .map(|p| format!(r#"<img style="width:100%" src="../Images/{p}"/>"#))
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE html>
<html xmlns=\"http://www.w3.org/1999/xhtml\" \
    xmlns:epub=\"http://www.idpf.org/2007/ops\">
<head><title>Page</title><link href=\"../Text/style.css\" type=\"text/css\" \
    rel=\"stylesheet\"/>
<meta name=\"viewport\" content=\"width={w}, height={h}\"/></head>
<body><div style=\"text-align:center;top:0.0%;\">{shown}</div>
<div class=\"kindle\"><p>.</p></div>
<div id=\"PV\"><div id=\"PV-TL\"><div id=\"PV-TL-P\" class=\"PV-P\">
<img style=\"position:absolute;left:0;top:0;\" src=\"../Images/{first}\" \
    width=\"{w2}\" height=\"{h2}\"/>
</div></div></div>
</body></html>",
        first = pictures[0],
        w2 = w * 2,
        h2 = h * 2,
    )
    .into_bytes()
}

/// A page as Japanese publishers write one: an SVG of `view_box`'s size
/// holding its picture, and a `viewport` when given.
fn svg_page(
    view_box: (u32, u32),
    viewport: Option<(u32, u32)>,
    picture: &str,
) -> Vec<u8> {
    let (w, h) = view_box;
    let viewport = viewport.map_or_else(String::new, |(w, h)| {
        format!(r#"<meta name="viewport" content="width={w}, height={h}"/>"#)
    });
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE html>
<html xmlns=\"http://www.w3.org/1999/xhtml\" \
    xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"ja\">
<head><meta charset=\"UTF-8\"/><title>Page</title>{viewport}</head>
<body epub:type=\"bodymatter\"><div class=\"main\">
<svg xmlns=\"http://www.w3.org/2000/svg\" version=\"1.1\" \
    xmlns:xlink=\"http://www.w3.org/1999/xlink\"
 width=\"100%\" height=\"100%\" viewBox=\"0 0 {w} {h}\">
<image width=\"{w}\" height=\"{h}\" xlink:href=\"../image/{picture}\"/>
</svg></div></body></html>"
    )
    .into_bytes()
}

/// What a comic book laid out fixed should read as.
struct FixedComic {
    name: &'static str,
    bytes: Vec<u8>,
    /// Each spread's first page, and its pages (by their fixture's number) as
    /// they sit left to right.
    printed: Vec<(u64, Vec<usize>)>,
    /// Pages' sizes before any page's bytes but the first's are read.
    sizes: Vec<(u32, (u32, u32))>,
    facts: Vec<(&'static str, String)>,
    contents: Vec<Heading>,
}

/// A page of a book laid out fixed: its name, its viewport, its pictures and
/// its side.
type KccPage = (
    &'static str,
    (u32, u32),
    &'static [&'static str],
    &'static str,
);

#[test]
fn a_fixed_layout_comic_reads_as_its_pages() {
    // Kindle Comic Converter's way: a page an `img` (page 5 split into two),
    // right to left, every page saying its side; its contents in a nav.
    let kcc_pages: [KccPage; 7] = [
        (
            "p1",
            (60, 90),
            &["page1.png"],
            "rendition:page-spread-center",
        ),
        ("p2", (600, 900), &["page2.png"], "page-spread-right"),
        ("p3", (60, 90), &["page3.png"], "page-spread-left"),
        ("p4", (60, 90), &["page4.png"], "page-spread-right"),
        (
            "p5",
            (60, 90),
            &["page5.png", "page7.png"],
            "page-spread-left",
        ),
        ("p6", (60, 90), &["page8.png"], "page-spread-right"),
        ("p7", (60, 90), &["page9.png"], "page-spread-left"),
    ];
    let mut items = String::new();
    let mut spine = String::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, viewport, pictures, side) in kcc_pages {
        items.push_str(&format!(
            "<item id=\"{name}\" href=\"Text/{name}.xhtml\" \
             media-type=\"application/xhtml+xml\"/>"
        ));
        spine.push_str(&format!(
            r#"<itemref idref="{name}" properties="{side}"/>"#
        ));
        files.push((
            format!("Text/{name}.xhtml"),
            kcc_page(viewport, pictures),
        ));
    }
    for n in [1, 2, 3, 4, 5, 7, 8, 9] {
        items.push_str(&format!(
            "<item id=\"img{n}\" href=\"Images/page{n}.png\" \
             media-type=\"image/png\"/>"
        ));
        files.push((format!("Images/page{n}.png"), common::comic_page(n)));
    }
    let nav = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE html>
<html xmlns=\"http://www.w3.org/1999/xhtml\" \
    xmlns:epub=\"http://www.idpf.org/2007/ops\">
<head><title>Harbour Lights</title></head>
<body><nav epub:type=\"toc\" id=\"toc\"><ol>
<li><a href=\"Text/p2.xhtml\">Chapter One</a></li>
<li><a href=\"Text/p5.xhtml\">Chapter Two</a><ol><li><a \
    href=\"Text/p6.xhtml#top\">A Scene</a></li></ol></li>
</ol></nav></body></html>";
    files.push(("nav.xhtml".to_owned(), nav.as_bytes().to_vec()));
    let kcc = packed(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<package version=\"3.0\" unique-identifier=\"BookID\" \
    xmlns=\"http://www.idpf.org/2007/opf\">
<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">
<dc:title>Harbour Lights</dc:title>
<dc:language>ja</dc:language>
<dc:identifier \
    id=\"BookID\">urn:uuid:33333333-3333-4333-8333-333333333333\
    </dc:identifier>
<dc:creator>A. Writer</dc:creator>
<meta property=\"rendition:layout\">pre-paginated</meta>
<meta property=\"rendition:spread\">landscape</meta>
<meta property=\"rendition:orientation\">portrait</meta>
</metadata>
<manifest><item id=\"nav\" href=\"nav.xhtml\" properties=\"nav\" \
    media-type=\"application/xhtml+xml\"/>{items}</manifest>
<spine page-progression-direction=\"rtl\">{spine}</spine>
</package>"
        ),
        files,
    );

    // The Japanese publishers' way: a page an SVG holding its picture (one
    // with no viewport, sized by its SVG), the last a picture alone; the
    // cover alone, then the left page alone, then pairs; its contents in an
    // NCX.
    let ebpaj = |spread: &str| {
        // Each page's name, its SVG's size, its viewport, its picture and its
        // side.
        let svg_pages = [
            (
                "p-cover",
                (60, 90),
                Some((60, 90)),
                "i-001.png",
                "rendition:page-spread-center",
            ),
            (
                "p-001",
                (60, 90),
                Some((60, 90)),
                "i-002.png",
                "page-spread-left",
            ),
            (
                "p-002",
                (60, 90),
                Some((60, 90)),
                "i-003.png",
                "page-spread-right",
            ),
            ("p-003", (480, 720), None, "i-004.png", "page-spread-left"),
            (
                "p-004",
                (60, 90),
                Some((60, 90)),
                "i-005.png",
                "page-spread-right",
            ),
        ];
        let mut items = String::new();
        let mut spine = String::new();
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for (name, view_box, viewport, picture, side) in svg_pages {
            items.push_str(&format!(
                "<item id=\"{name}\" href=\"xhtml/{name}.xhtml\" \
                 media-type=\"application/xhtml+xml\" properties=\"svg\"/>"
            ));
            spine.push_str(&format!(
                "<itemref linear=\"yes\" idref=\"{name}\" \
                 properties=\"{side}\"/>"
            ));
            files.push((
                format!("xhtml/{name}.xhtml"),
                svg_page(view_box, viewport, picture),
            ));
        }
        for (n, page) in [(1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 7)] {
            items.push_str(&format!(
                "<item id=\"i-{n:03}\" href=\"image/i-{n:03}.png\" \
                 media-type=\"image/png\"/>"
            ));
            files.push((
                format!("image/i-{n:03}.png"),
                common::comic_page(page),
            ));
        }
        spine.push_str(concat!(
            r#"<itemref linear="yes" idref="i-006" "#,
            r#"properties="page-spread-left"/>"#,
        ));
        let ncx = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" \
    version=\"2005-1\"><navMap>
<navPoint id=\"n1\"><navLabel><text>Cover</text></navLabel><content \
    src=\"xhtml/p-cover.xhtml\"/></navPoint>
<navPoint id=\"n2\"><navLabel><text>Chapter 1</text></navLabel><content \
    src=\"xhtml/p-002.xhtml#c1\"/></navPoint>
<navPoint id=\"n3\"><navLabel><text>Chapter 2</text></navLabel><content \
    src=\"xhtml/p-004.xhtml\"/></navPoint>
</navMap></ncx>";
        files.push(("toc.ncx".to_owned(), ncx.as_bytes().to_vec()));
        packed(
            &format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" \
    xml:lang=\"ja\" unique-identifier=\"unique-id\">
<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">
<dc:title id=\"title\">Tide Tables</dc:title>
<dc:creator id=\"creator01\">B. Artist</dc:creator>
<meta refines=\"#creator01\" property=\"role\" \
    scheme=\"marc:relators\">aut</meta>
<dc:language>ja</dc:language>
<dc:identifier \
    id=\"unique-id\">urn:uuid:44444444-4444-4444-8444-444444444444\
    </dc:identifier>
<meta property=\"rendition:layout\">pre-paginated</meta>
<meta property=\"rendition:spread\">{spread}</meta>
</metadata>
<manifest><item id=\"ncx\" href=\"toc.ncx\" \
    media-type=\"application/x-dtbncx+xml\"/>{items}</manifest>
<spine page-progression-direction=\"rtl\" toc=\"ncx\">{spine}</spine>
</package>"
            ),
            files,
        )
    };

    let heading = |level: u8, title: &str, unit: u32| Heading {
        level,
        at: HeadingAt::Unit(UnitPlace { unit, y: 0.0 }),
        title: title.into(),
    };
    let said = |title: &str,
                author: &str,
                pages: &str|
     -> Vec<(&'static str, String)> {
        [
            ("Format", "EPUB 3.0"),
            ("Title", title),
            ("Author", author),
            ("Language", "ja"),
            ("Reading", "right to left"),
            ("Pages", pages),
        ]
        .map(|(key, value)| (key, value.to_owned()))
        .to_vec()
    };
    let ebpaj_contents = vec![
        heading(1, "Cover", 0),
        heading(1, "Chapter 1", 2),
        heading(1, "Chapter 2", 4),
    ];
    let comics = [
        FixedComic {
            name: "a Kindle Comic Converter book",
            bytes: kcc,
            printed: vec![
                (0, vec![1]),
                (1, vec![3, 2]),
                (3, vec![5, 4]),
                (5, vec![7]),
                (6, vec![9, 8]),
            ],
            sizes: vec![(0, (60, 90)), (1, (600, 900)), (2, (60, 90))],
            facts: said("Harbour Lights", "A. Writer", "8"),
            contents: vec![
                heading(1, "Chapter One", 1),
                heading(1, "Chapter Two", 4),
                heading(2, "A Scene", 6),
            ],
        },
        FixedComic {
            name: "a publisher's book of SVG pages",
            bytes: ebpaj("landscape"),
            printed: vec![
                (0, vec![1]),
                (1, vec![2]),
                (2, vec![4, 3]),
                (4, vec![7, 5]),
            ],
            sizes: vec![(0, (60, 90)), (3, (480, 720))],
            facts: said("Tide Tables", "B. Artist", "6"),
            contents: ebpaj_contents.clone(),
        },
        FixedComic {
            name: "a publisher's book of SVG pages shown one at a time",
            bytes: ebpaj("none"),
            printed: vec![
                (0, vec![1]),
                (1, vec![2]),
                (2, vec![3]),
                (3, vec![4]),
                (4, vec![5]),
                (5, vec![7]),
            ],
            sizes: vec![],
            facts: said("Tide Tables", "B. Artist", "6"),
            contents: ebpaj_contents,
        },
    ];
    for comic in comics {
        let name = comic.name;
        let book = EpubFile::open_book(
            HeldBytes::Memory(comic.bytes.clone().into()),
            &HtmlSettings::default(),
            "made.epub",
        );
        assert!(matches!(book, Ok(EpubBook::Pictures(_))), "{name}");
        let input = Input::Stream {
            store: Arc::new(MemStore::new(comic.bytes)),
            name: "stdin".to_owned(),
            hint: Some("made.epub".into()),
        };
        let doc = EpubFormat::default()
            .open(input, &OpenCx::default())
            .unwrap();
        let book = doc.book().unwrap();
        assert_eq!(book.called(), "EPUB", "{name}");
        assert!(!book.has(BookView::Text) && book.has(BookView::Pages));
        assert_eq!(book.reading(), Some(Reading::RightToLeft), "{name}");
        for (page, size) in comic.sizes {
            assert_eq!(book.page_px(page), size, "{name}: page {page}");
        }
        assert_eq!(book.facts(), comic.facts, "{name}");
        assert_eq!(doc.title(), Some(comic.facts[1].1.clone()), "{name}");
        assert_eq!(
            *doc.headings().unwrap().list(),
            *comic.contents,
            "{name}"
        );
        // Its spreads as the book says its pages sit, the earlier on the
        // right.
        let firsts: Vec<u64> =
            comic.printed.iter().map(|(id, _)| *id).collect();
        let census = common::settled(&*doc, &firsts);
        for (id, pages) in &comic.printed {
            let want: Vec<[u8; 3]> =
                pages.iter().map(|&p| common::colour(p)).collect();
            assert_eq!(
                common::drawn(&*doc, *id),
                want,
                "{name}: spread {id}"
            );
        }
        drop(census);
    }

    // So an AZW3 laid out fixed whose every page is a picture (kindling's,
    // its pages made JPEG, so their colours within a few levels): paired by
    // their shapes, the cover alone, the earlier page on the left as it reads
    // (its EXTH 527 `ltr`); said to read right to left (`rtl`), on the right.
    let azw3 = fixture("mobi/pages.azw3");
    let ltr = azw3.windows(3).position(|w| w == b"ltr").unwrap();
    assert_eq!(azw3.windows(3).filter(|w| *w == b"ltr").count(), 1);
    let mut manga = azw3.clone();
    manga[ltr..ltr + 3].copy_from_slice(b"rtl");
    let near = |drawn: &[[u8; 3]], pages: &[usize]| {
        drawn.len() == pages.len()
            && (drawn.iter().zip(pages)).all(|(got, &p)| {
                got.iter()
                    .zip(common::colour(p))
                    .all(|(a, b)| a.abs_diff(b) <= 8)
            })
    };
    for (bytes, reading, said, second) in [
        (azw3, Reading::LeftToRight, "left to right", [2, 3]),
        (manga, Reading::RightToLeft, "right to left", [3, 2]),
    ] {
        let input = Input::Stream {
            store: Arc::new(MemStore::new(bytes)),
            name: "stdin".to_owned(),
            hint: None,
        };
        let doc = MobiFormat::default()
            .open(input, &OpenCx::default())
            .unwrap();
        let book = doc.book().unwrap();
        assert_eq!(book.called(), "MOBI");
        assert!(!book.has(BookView::Text) && book.has(BookView::Pages));
        assert_eq!(book.reading(), Some(reading));
        assert_eq!(book.page_px(0), (60, 90));
        let facts = [
            ("Format", "AZW3"),
            ("Title", "Three Pages"),
            ("Author", "A. Writer"),
            ("Language", "en"),
            ("Reading", said),
            ("Pages", "3"),
        ];
        assert_eq!(book.facts(), facts.map(|(k, v)| (k, v.to_owned())));
        let census = common::settled(&*doc, &[0, 1]);
        let (cover, spread) =
            (common::drawn(&*doc, 0), common::drawn(&*doc, 1));
        assert!(near(&cover, &[1]), "{cover:?}");
        assert!(near(&spread, &second), "{reading:?}: {spread:?}");
        drop(census);
    }

    // A book laid out fixed with a page of text alone reads as text, part by
    // part: its cover's page on the front, then its text, then its page of a
    // picture.
    let page = |body: &str| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>Page</title>
<meta name=\"viewport\" content=\"width=60, \
    height=90\"/></head><body>{body}</body></html>"
        )
        .into_bytes()
    };
    let files = vec![
        (
            "Text/p1.xhtml".to_owned(),
            page(r#"<img src="../Images/page1.png"/>"#),
        ),
        (
            "Text/p2.xhtml".to_owned(),
            page("<p>The keeper climbed the stairs.</p>"),
        ),
        (
            "Text/p3.xhtml".to_owned(),
            page(r#"<img src="../Images/page2.png"/>"#),
        ),
        ("Images/page1.png".to_owned(), common::comic_page(1)),
        ("Images/page2.png".to_owned(), common::comic_page(2)),
    ];
    let pages = ["p1", "p2", "p3"].map(|p| {
        format!(
            "<item id=\"{p}\" href=\"Text/{p}.xhtml\" \
             media-type=\"application/xhtml+xml\"/>"
        )
    });
    let pictures = [1, 2].map(|n| {
        format!(
            "<item id=\"img{n}\" href=\"Images/page{n}.png\" \
             media-type=\"image/png\"/>"
        )
    });
    let items = [pages.concat(), pictures.concat()].concat();
    let text = packed(
        &format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<package version=\"3.0\" unique-identifier=\"BookID\" \
    xmlns=\"http://www.idpf.org/2007/opf\">
<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">
<dc:title>A Night Shift</dc:title>
<dc:identifier \
    id=\"BookID\">urn:uuid:55555555-5555-4555-8555-555555555555\
    </dc:identifier>
<dc:creator>C. Writer</dc:creator>
<meta property=\"rendition:layout\">pre-paginated</meta>
</metadata>
<manifest>{items}</manifest>
<spine page-progression-direction=\"rtl\"><itemref idref=\"p1\" \
    properties=\"page-spread-left\"/>
<itemref idref=\"p2\" properties=\"page-spread-right\"/><itemref \
    idref=\"p3\" properties=\"page-spread-left\"/></spine>
</package>"
        ),
        files,
    );
    let book = EpubFile::open_book(
        HeldBytes::Memory(text.into()),
        &HtmlSettings::default(),
        "made.epub",
    );
    let Ok(EpubBook::Text(file)) = book else {
        panic!("a book with a page of text alone reads as text: {book:?}");
    };
    let doc = read_whole(&Arc::from(file));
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
        ["────", "", "The keeper climbed the stairs.", ""]
    );
    assert_eq!(shown(&doc, 2), ["────", "", "[picture 60×90]"]);
}
