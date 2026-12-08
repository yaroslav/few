//! What a long book holds while it opens and is read: its own binary, with an
//! allocator that counts.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use common::cpu_time;
use common::mobi::{
    Compression, MobiBook, database_of, entry, index_records, record0,
};
use common::zip::{Item, Zip};
use few_doc::book::{BookReader, ReadUnit, UnitReader, UnitText, split};
use few_doc::{Anchor, Cancel, CaseMode, Direction, Document, Flow, Query};
use few_fmt_book::{BookError, EpubFile, MAX_CHAPTER_BYTES, MobiFile};
use few_fmt_html::HtmlSettings;
use few_stream::HeldBytes;
use flate2::write::GzEncoder;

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

/// The bytes held now, and the most held from now on.
fn reset() -> usize {
    let held = HELD.load(Ordering::Relaxed);
    PEAK.store(held, Ordering::Relaxed);
    held
}

/// A book of `parts` (each a name and its XHTML, in reading order) whose nav
/// lists `nav` (each an `href` and a title).
fn epub(parts: &[(String, String)], nav: &[(String, String)]) -> Vec<u8> {
    epub_with(parts, nav, Vec::new())
}

/// [`epub`], its archive holding `files` too.
fn epub_with(
    parts: &[(String, String)],
    nav: &[(String, String)],
    files: Vec<Item>,
) -> Vec<u8> {
    let container = "<?xml version=\"1.0\"?>
<container version=\"1.0\" \
    xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">
<rootfiles><rootfile full-path=\"OPS/content.opf\" \
    media-type=\"application/oebps-package+xml\"/></rootfiles>
</container>";
    let mut items = String::new();
    let mut spine = String::new();
    for (n, (name, _)) in parts.iter().enumerate() {
        items.push_str(&format!(
            "<item id=\"p{n}\" href=\"{name}\" \
             media-type=\"application/xhtml+xml\"/>"
        ));
        spine.push_str(&format!(r#"<itemref idref="p{n}"/>"#));
    }
    let mut listed = String::from(
        "<?xml version=\"1.0\"?>
<html xmlns=\"http://www.w3.org/1999/xhtml\" \
    xmlns:epub=\"http://www.idpf.org/2007/ops\">
<head><title>Contents</title></head><body><nav epub:type=\"toc\"><ol>",
    );
    for (href, title) in nav {
        listed.push_str(&format!(r#"<li><a href="{href}">{title}</a></li>"#));
    }
    listed.push_str("</ol></nav></body></html>");
    let package = format!(
        "<?xml version=\"1.0\"?>
<package version=\"3.0\" xmlns=\"http://www.idpf.org/2007/opf\" \
    unique-identifier=\"id\">
<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">
<dc:identifier \
    id=\"id\">urn:uuid:33333333-3333-4333-8333-333333333333</dc:identifier>
<dc:title>A Long Book</dc:title>
</metadata>
<manifest>
<item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" \
    properties=\"nav\"/>
{items}
</manifest>
<spine>{spine}</spine>
</package>"
    );
    let zip = Zip::new()
        .with(Item::stored("mimetype", b"application/epub+zip"))
        .with(Item::deflated(
            "META-INF/container.xml",
            container.as_bytes(),
        ))
        .with(Item::deflated("OPS/content.opf", package.as_bytes()))
        .with(Item::deflated("OPS/nav.xhtml", listed.as_bytes()));
    let zip = parts.iter().fold(zip, |zip, (name, page)| {
        zip.with(Item::deflated(&format!("OPS/{name}"), page.as_bytes()))
    });
    files.into_iter().fold(zip, Zip::with).build()
}

/// A black picture `width` by `height` pixels, as a BMP file of 24-bit rows.
fn bmp(width: u32, height: u32) -> Vec<u8> {
    let row = (width * 3).div_ceil(4) * 4;
    let size = row * height;
    let mut bytes = Vec::with_capacity(54 + size as usize);
    bytes.extend_from_slice(b"BM");
    for value in [54 + size, 0, 54, 40, width, height] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&24u16.to_le_bytes());
    for value in [0, size, 2835, 2835, 0, 0] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.resize(54 + size as usize, 0);
    bytes
}

/// The source of the first picture unit `u` of `doc` shows.
fn picture_of(doc: &dyn Document, u: u32) -> Arc<dyn few_doc::ImageSource> {
    let mut at = doc.first();
    while let Some(id) = at {
        if split(id).0 == u
            && let Some(image) = doc.block(id).as_image()
        {
            return Arc::clone(&image.source);
        }
        at = doc.next(id);
    }
    panic!("no picture in unit {u}")
}

/// A page whose body is `body`.
fn page(title: &str, body: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?>
<html \
    xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>{title}</title>\
    </head><body>{body}</body></html>"
    )
}

/// A book of `chapters` chapters, each a heading and `paragraphs` paragraphs,
/// listed in its nav; chapter `huge` holds a paragraph making its source one
/// byte past what few lowers.
fn long_book(chapters: usize, paragraphs: usize, huge: usize) -> Vec<u8> {
    let parts: Vec<(String, String)> = (1..=chapters)
        .map(|n| {
            let mut body = format!("<h1>Chapter {n}</h1>");
            for p in 0..paragraphs {
                body.push_str(&format!(
                    "<p>Paragraph {p} of chapter {n}, where the road went on \
                     and on \
                     through the trees and over the hills, as roads do in \
                     books.</p>\n"
                ));
            }
            if n == huge {
                let len = page("", &body).len() + "<p></p>".len();
                let filler = MAX_CHAPTER_BYTES as usize + 1
                    - len
                    - n.to_string().len();
                body.push_str(&format!("<p>{}</p>", "a".repeat(filler)));
            }
            (format!("c{n}.xhtml"), page(&n.to_string(), &body))
        })
        .collect();
    let nav: Vec<(String, String)> = (1..=chapters)
        .map(|n| (format!("c{n}.xhtml"), format!("Chapter {n}")))
        .collect();
    epub(&parts, &nav)
}

#[test]
fn a_long_book_opens_at_once_and_reads_within_its_bounds() {
    const CHAPTERS: usize = 5_000;
    const PARAGRAPHS: usize = 45;
    const HUGE: usize = 2_500;
    let bytes: Arc<[u8]> = long_book(CHAPTERS, PARAGRAPHS, HUGE).into();

    // Opening reads the package and the contents, and no chapter.
    let (file, took) = opened(bytes);
    assert!(took < Duration::from_secs(1), "opened in {took:?}");
    // The front, then the chapters.
    assert_eq!(file.count() as usize, CHAPTERS + 1);
    assert_eq!(file.contents().unwrap().len(), CHAPTERS);

    // The chapters lowered together would hold more than the bound below.
    let bound = <EpubFile as UnitReader>::KEPT_BYTES + (8 << 20);
    let chapter = file.layer().read(&file, 1, false).bytes();
    assert!(chapter * CHAPTERS > bound, "{chapter} bytes a chapter");

    // Words only the last chapter says, looked for through all of them: one
    // chapter lowered at a time (and the next beside it), none kept.
    let doc = UnitText::new(Arc::clone(&file));
    let q =
        Query::new(&format!("of chapter {CHAPTERS},"), CaseMode::Sensitive)
            .unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let top = Anchor::start(doc.first().unwrap());
    let before = reset();
    let mut units = Vec::new();
    doc.search(&q, top, Direction::Forward, &cancel, &mut |hit| {
        units.push(split(hit.anchor.block).0);
        Flow::Continue
    });
    let held = PEAK.load(Ordering::Relaxed) - before;
    assert_eq!(units, [CHAPTERS as u32; PARAGRAPHS]);
    assert!(held <= bound, "held {held} bytes");

    // The chapter one byte too long says why in its place, and the search
    // went past it.
    let huge = file.layer().read(&file, HUGE as u32, false);
    assert_eq!(huge.failed(), Some("this chapter is too large to show"));

    // Contents of 65,536 entries leading into one part of 8 MiB on one line,
    // every other one to an element that isn't there: the part is read once.
    let entries = 1 << 16;
    let mut body = String::new();
    for n in (0..entries).step_by(2) {
        body.push_str(&format!(r#"<p id="f{n}">Paragraph {n}.</p>"#));
    }
    let fill =
        MAX_CHAPTER_BYTES as usize - page("1", &body).len() - "<p></p>".len();
    body.push_str(&format!("<p>{}</p>", "a".repeat(fill)));
    let nav: Vec<(String, String)> = (0..entries)
        .map(|n| (format!("c1.xhtml#f{n}"), format!("Part {n}")))
        .collect();
    let part = [("c1.xhtml".to_owned(), page("1", &body))];
    let (file, took) = opened(epub(&part, &nav).into());
    assert!(took < Duration::from_secs(4), "opened in {took:?}");
    assert_eq!(file.contents().unwrap().len(), entries);

    // A part showing a picture of 12 MiB, stored in the book, holds no more
    // than its text once read: the picture is told from its first bytes, and
    // read from the book only while it is drawn.
    let plate = bmp(1024, 4096);
    let plate_page = page(
        "Plate",
        r#"<p>A plate.</p><img src="plate.bmp" alt="A plate"/>"#,
    );
    let parts = [("c1.xhtml".to_owned(), plate_page)];
    let files = vec![Item::stored("OPS/plate.bmp", &plate)];
    let bytes: Arc<[u8]> = epub_with(&parts, &[], files).into();
    drop(plate);
    let (file, _) = opened(bytes);
    let before = reset();
    file.layer().read(&file, 1, true);
    let read = HELD.load(Ordering::Relaxed) - before;
    assert!(read < 1 << 20, "{read} bytes held once the part was read");
    let doc = UnitText::new(Arc::clone(&file));
    let source = picture_of(&doc, 1);
    assert_eq!(source.size_px(), (1024, 4096));
    let drawing = reset();
    source.render((32, 128)).unwrap();
    let drew = PEAK.load(Ordering::Relaxed) - drawing;
    let after = HELD.load(Ordering::Relaxed).saturating_sub(drawing);
    assert!(drew >= 12 << 20, "drawn from {drew} bytes");
    assert!(after < 64 << 10, "{after} bytes held once drawn");

    // A part naming an SVG of 16 MiB 200 times in a line, and an SVGZ of 8
    // MiB unpacked as often: each picture is sized once, from its root
    // element, the plain one never read whole. The part is read quickly,
    // holding little.
    let svg = |padding: usize| {
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" \
             height=\"16\">{}</svg>",
            "<!-- padding -->".repeat(padding / 16)
        )
    };
    let mut packed =
        GzEncoder::new(Vec::new(), flate2::Compression::default());
    packed.write_all(svg(8 << 20).as_bytes()).unwrap();
    let files = vec![
        Item::stored("OPS/big.svg", svg(16 << 20).as_bytes()),
        Item::stored("OPS/packed.svgz", &packed.finish().unwrap()),
    ];
    for name in ["big.svg", "packed.svgz"] {
        let named =
            format!(r#"<img src="{name}" alt="A mark"/>"#).repeat(200);
        let marks = page("Marks", &format!("<p>Marks: {named}</p>"));
        let bytes =
            epub_with(&[("c1.xhtml".to_owned(), marks)], &[], files.clone());
        let (file, _) = opened(bytes.into());
        let before = reset();
        let started = cpu_time();
        let read = file.layer().read(&file, 1, true);
        let took = cpu_time() - started;
        let held = PEAK.load(Ordering::Relaxed) - before;
        assert!(took < Duration::from_secs(1), "{name}: read in {took:?}");
        assert_eq!(read.failed(), None, "{name}");
        // Each 16 px tall, so its text in the line.
        let line =
            (0..read.len()).find(|&n| read.text(n).starts_with("Marks: "));
        let line = read.text(line.expect("the line"));
        assert!(line.starts_with("Marks: A markA mark"), "{name}: {line}");
        if name == "big.svg" {
            assert!(held < 4 << 20, "{name}: held {held} bytes");
        }
    }
}

/// The book in `bytes`, and the work opening it took.
fn opened(bytes: Arc<[u8]>) -> (Arc<EpubFile>, Duration) {
    let started = cpu_time();
    let file = EpubFile::open(
        HeldBytes::Memory(bytes),
        &HtmlSettings::default(),
        "long.epub",
    );
    (Arc::new(file.unwrap()), cpu_time() - started)
}

/// The MOBI in `bytes` opened, the work it took, and the most it held while
/// it opened beside what was held before (`bytes` among it).
fn mobi_opened(
    bytes: Vec<u8>,
) -> (Result<Arc<MobiFile>, BookError>, Duration, usize) {
    let held = HeldBytes::Memory(bytes.into());
    let settings = HtmlSettings::default();
    let before = reset();
    let started = cpu_time();
    let file = MobiFile::open(held, &settings, "long.mobi").map(Arc::new);
    let took = cpu_time() - started;
    (file, took, PEAK.load(Ordering::Relaxed) - before)
}

/// The paragraphs of section `n` of a long MOBI.
fn section(n: usize, paragraphs: usize) -> String {
    let mut section = format!("<h1>Section {n}</h1>");
    for p in 0..paragraphs {
        section.push_str(&format!(
            "<p>Paragraph {p} of section {n}, where the road went on and on \
             through the \
             trees and over the hills, as roads do in books.</p>"
        ));
    }
    section
}

/// An index of `records` records of 32,000 entries each, each entry naming
/// none of the index's 63 tags but saying nothing of them.
fn empty_entries(records: usize) -> Vec<Vec<u8>> {
    let tags: Vec<[u8; 4]> = (1..=63).map(|t| [t, 0, 1, 0]).collect();
    let entries = vec![entry(b"", &[1], &[]); 32_000 * records];
    index_records(&tags, 1, &entries, &[])
}

#[test]
fn a_long_mobi_opens_at_once_and_reads_within_its_bounds() {
    const SECTIONS: usize = 5_000;
    const PARAGRAPHS: usize = 14;
    let mut html: String = (1..=SECTIONS)
        .map(|n| section(n, PARAGRAPHS) + "<mbp:pagebreak/>")
        .collect();
    html.truncate(html.len() - "<mbp:pagebreak/>".len());
    assert!(html.len() > 8 << 20, "{} bytes of text", html.len());
    let book = MobiBook::new(&html)
        .compression(Compression::PalmDoc)
        .bytes();
    drop(html);

    // Opening reads the text once, a part at a time, keeping none of it.
    let (file, took, held) = mobi_opened(book);
    let file = file.unwrap();
    assert!(took < Duration::from_secs(1), "opened in {took:?}");
    assert!(held < 16 << 20, "held {held} bytes while it opened");
    assert_eq!(file.count() as usize, SECTIONS + 1);

    // A word the book doesn't say, looked for through all of it: a part at a
    // time, none kept, so far less than the parts lowered together.
    let bound = <MobiFile as UnitReader>::KEPT_BYTES + (8 << 20);
    let part = file.layer().read(&file, 1, false).bytes();
    let doc = UnitText::new(Arc::clone(&file));
    let q = Query::new("albatross", CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let top = Anchor::start(doc.first().unwrap());
    let before = reset();
    let mut hits = 0;
    doc.search(&q, top, Direction::Forward, &cancel, &mut |_| {
        hits += 1;
        Flow::Continue
    });
    let held = PEAK.load(Ordering::Relaxed) - before;
    assert_eq!(hits, 0);
    assert!(
        held <= bound && held < part * SECTIONS / 4,
        "held {held} bytes"
    );
    drop((doc, file));

    // A section one byte past the most a part holds shows in two parts.
    let most = MAX_CHAPTER_BYTES as usize;
    let mut huge = section(1, 1);
    for p in 0.. {
        if huge.len() > most - 256 {
            break;
        }
        huge.push_str(&format!("<p>Paragraph {p} of a long section.</p>"));
    }
    huge.push_str(&"a".repeat(most + 1 - huge.len()));
    let (file, _, _) = mobi_opened(MobiBook::new(&huge).bytes());
    assert_eq!(file.unwrap().count(), 3);

    // Indexes of a million entries saying nothing, as the contents of MOBI 6
    // text and as a KF8 text's fragments: each read holding little.
    let text = b"<html><body><p>Hello.</p></body></html>".to_vec();
    let mut records =
        vec![record0(6, text.len(), 1, &[(0xF4, 2)]), text.clone()];
    records.extend(empty_entries(32));
    let (file, took, held) = mobi_opened(database_of(&records));
    assert!(took < Duration::from_secs(2), "opened in {took:?}");
    assert!(held < 16 << 20, "held {held} bytes while it opened");
    assert_eq!(file.unwrap().count(), 2);
    let skeleton = index_records(
        &[[1, 1, 0x03, 0], [6, 2, 0x0C, 0]],
        1,
        &[entry(b"SKEL0", &[0x05], &[0, 0, text.len() as u32])],
        &[],
    );
    let fields = [(0xFC, 2), (0xF8, 2 + skeleton.len() as u32)];
    let mut records = vec![record0(8, text.len(), 1, &fields), text];
    records.extend(skeleton);
    records.extend(empty_entries(32));
    let (file, took, held) = mobi_opened(database_of(&records));
    assert!(took < Duration::from_secs(2), "opened in {took:?}");
    assert!(held < 16 << 20, "held {held} bytes while it opened");
    assert_eq!(file.err(), Some(BookError::Damaged));
}
