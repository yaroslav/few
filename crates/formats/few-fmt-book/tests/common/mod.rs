//! What the tests of books share.

#![allow(dead_code)]

pub mod mobi;
pub mod sevenz;
pub mod zip;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use few_doc::{Background, BlockId, Document, Notify, Progress};
use few_fmt_book::{BookError, EpubFile};
use few_fmt_html::HtmlSettings;
use few_stream::HeldBytes;

use self::zip::{Item, Zip};

/// The CPU time this thread has run for: the work it has done. Other programs
/// keeping the machine busy hold a thread back, which stretches the time on
/// the clock and never this.
pub fn cpu_time() -> Duration {
    #[cfg(unix)]
    {
        let now =
            rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Duration::try_from(now).expect("a time since the thread started")
    }
    #[cfg(not(unix))]
    {
        // No clock of the thread's own here: the time since the first look.
        static FIRST: std::sync::OnceLock<std::time::Instant> =
            std::sync::OnceLock::new();
        FIRST.get_or_init(std::time::Instant::now).elapsed()
    }
}

/// The bytes of fixture `name`.
pub fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(path).unwrap()
}

/// The book in `bytes`, named `name`, in plain looks.
pub fn open_named(
    bytes: Vec<u8>,
    name: &str,
) -> Result<Arc<EpubFile>, BookError> {
    let held = HeldBytes::Memory(bytes.into());
    EpubFile::open(held, &HtmlSettings::default(), name).map(Arc::new)
}

/// Fixture `name` opened as a book.
pub fn opened(name: &str) -> Arc<EpubFile> {
    open_named(fixture(name), name).unwrap()
}

/// A book whose package's metadata holds `meta` beside a title, whose
/// manifest lists `items` beside its one chapter (`text/c1.xhtml`: a section
/// `top` saying `Hello.` and then, in a paragraph `later`, `Later.`), and
/// whose archive holds `files` beside them: `mimetype` first, then the
/// container, the package and the chapter.
pub fn book(meta: &str, items: &str, files: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let container = "<?xml version=\"1.0\"?>
<container version=\"1.0\" \
    xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">
<rootfiles><rootfile full-path=\"OPS/content.opf\" \
    media-type=\"application/oebps-package+xml\"/></rootfiles>
</container>";
    let package = format!(
        "<?xml version=\"1.0\"?>
<package version=\"3.0\" xmlns=\"http://www.idpf.org/2007/opf\" \
    unique-identifier=\"id\">
<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">
<dc:identifier \
    id=\"id\">urn:uuid:22222222-2222-4222-8222-222222222222</dc:identifier>
<dc:title>A Made Book</dc:title>
{meta}
</metadata>
<manifest>
<item id=\"c1\" href=\"text/c1.xhtml\" media-type=\"application/xhtml+xml\"/>
{items}
</manifest>
<spine><itemref idref=\"c1\"/></spine>
</package>"
    );
    let chapter = "<?xml version=\"1.0\"?>
<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>c1</title></head>
<body><section id=\"top\"><p>Hello.</p><p \
    id=\"later\">Later.</p></section></body></html>";
    let zip = Zip::new()
        .with(Item::stored("mimetype", b"application/epub+zip"))
        .with(Item::deflated(
            "META-INF/container.xml",
            container.as_bytes(),
        ))
        .with(Item::deflated("OPS/content.opf", package.as_bytes()))
        .with(Item::deflated("OPS/text/c1.xhtml", chapter.as_bytes()));
    files
        .into_iter()
        .fold(zip, |zip, (name, bytes)| {
            zip.with(Item::deflated(name, &bytes))
        })
        .build()
}

/// The bytes of the comic page fixture `pageN.png`, `n` from 1 to 10.
pub fn comic_page(n: usize) -> Vec<u8> {
    fixture(&format!("comic/pages/page{n}.png"))
}

/// The colour of comic page fixture `page` (from 1), as it was made (`magick
/// … xc:'#c81e1e'` and so on).
pub fn colour(page: usize) -> [u8; 3] {
    let hex = [
        "c81e1e", "1ec81e", "1e1ec8", "c8c81e", "c81ec8", "1ec8c8", "643214",
        "146432", "321464", "969696",
    ][page - 1];
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
    [byte(0), byte(2), byte(4)]
}

/// Takes in every arrangement `doc`'s census tells until its spreads start at
/// `firsts` (a solid 7z's census never ends: it waits for pages still to
/// come).
pub fn settled(doc: &dyn Document, firsts: &[u64]) -> Option<Background> {
    let (tell, told) = std::sync::mpsc::channel();
    let notify: Notify = Arc::new(move |progress| {
        let _ = tell.send(progress);
    });
    let census = doc.start_background(notify);
    let until = Instant::now() + Duration::from_secs(20);
    while Instant::now() < until && spreads(doc) != firsts {
        if let Ok(Progress::Remade { blocks }) =
            told.recv_timeout(Duration::from_millis(10))
        {
            doc.take_remade(blocks);
        }
    }
    assert_eq!(spreads(doc), firsts);
    census
}

/// The ids of `doc`'s blocks, first to last.
pub fn spreads(doc: &dyn Document) -> Vec<u64> {
    std::iter::successors(doc.first(), |&id| doc.next(id))
        .map(|id| id.0)
        .collect()
}

/// Spread `id` of `doc` drawn at its own size: each page's colour in it, left
/// to right, read half way down in the middle of each page's share.
pub fn drawn(doc: &dyn Document, id: u64) -> Vec<[u8; 3]> {
    let block = doc.block(BlockId(id));
    let source = &block.as_image().unwrap().source;
    let (w, h) = source.size_px();
    let picture = source.render((w, h)).unwrap();
    // A spread of two pages holds two lines.
    let pages = if doc.last_line_holding(BlockId(id))
        == doc.line_number(BlockId(id))
    {
        1
    } else {
        2
    };
    (0..pages)
        .map(|k| {
            let x = (w * (2 * k + 1) / (2 * pages)) as usize;
            let at = (h as usize / 2 * w as usize + x) * 4;
            let p = &picture.pixels[at..at + 3];
            [p[0], p[1], p[2]]
        })
        .collect()
}
