//! A PDF's pages as a document: a page to a block, numbered as lines are, its
//! fractions by the pages' heights, its facet; and how it tells that its file
//! changed.

mod common;

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::iter::successors;
use std::sync::Arc;
use std::time::Duration;

use few_doc::{
    Block, BlockId, BookView, Document, ImageKind, ImageSource, LineNumber,
    Refresh,
};
use few_fmt_pdf::test_support::PdfBuilder;
use few_fmt_pdf::{PdfDocument, PdfFormat, PdfOpens};
use few_format::{Format, Input, OpenCx};

use common::{RED, WHITE, opened, page, pixel};

const A4: (f32, f32) = (595.28, 841.89);

fn pages_of(builder: PdfBuilder) -> PdfDocument {
    PdfDocument::new(opened(builder.build()))
}

/// The ids met walking from `start` with `step`.
fn walk(
    start: Option<BlockId>,
    step: impl Fn(BlockId) -> Option<BlockId>,
) -> Vec<u64> {
    successors(start, |&id| step(id)).map(|id| id.0).collect()
}

#[test]
fn pages_are_numbered_like_lines() {
    let doc = pages_of(
        PdfBuilder::new()
            .page(200.0, 100.0)
            .page(200.0, 100.0)
            .page(200.0, 100.0),
    );

    assert_eq!(walk(doc.first(), |id| doc.next(id)), [0, 1, 2]);
    assert_eq!(walk(doc.last(), |id| doc.prev(id)), [2, 1, 0]);
    assert_eq!(doc.total_lines(), Some(3));
    for n in 0..3 {
        let id = BlockId(n);
        assert_eq!(doc.line_number(id), LineNumber::Known(n + 1));
        assert_eq!(doc.line_holding(id), LineNumber::Known(n + 1));
        assert_eq!(doc.block_for_line(n + 1), Some(id));
        assert_eq!(doc.block_holding(id), Some(id));
    }
    assert_eq!(doc.block_for_line(0), None);
    assert_eq!(doc.block_for_line(4), None);
    assert_eq!(doc.block_holding(BlockId(3)), None, "past the last page");

    // A page tree with no pages: nothing to show.
    let none = pages_of(PdfBuilder::new());
    assert_eq!((none.first(), none.last()), (None, None));
    assert_eq!(none.total_lines(), Some(0));
    assert_eq!(none.block_for_line(1), None);
    assert_eq!(none.seek_fraction(0.5), None);
}

#[test]
fn the_document_is_one_image_block_per_page() {
    let bytes = PdfBuilder::new()
        .page(A4.0, A4.1)
        .page(792.0, 612.0)
        .rect(0.0, 0.0, 792.0, 612.0, [255, 0, 0])
        .page(A4.0, A4.1)
        .rotate(90)
        .title("Pages")
        .author("Anonymous")
        .build();
    let file = opened(bytes.clone());
    let doc = PdfDocument::new(Arc::clone(&file));

    for n in 0..3 {
        let block = doc.block(BlockId(n));
        let Block::Image(image) = &*block else {
            panic!("page {n} is no picture: {block:?}");
        };
        assert_eq!(image.kind, ImageKind::Page, "page {n}");
        assert_eq!(image.source.format(), "PDF");
        assert_eq!(
            image.source.size_px(),
            page(&file, n as u32).size_px(),
            "page {n}"
        );
    }
    // Each block draws its own page: the second is red all over, the first
    // white.
    let drawn = |n| {
        let block = doc.block(BlockId(n));
        let image =
            block.as_image().unwrap().source.render((40, 30)).unwrap();
        pixel(&image, 20, 15)
    };
    assert_eq!((drawn(0), drawn(1)), (WHITE, RED));
    assert_eq!(doc.len_bytes(), bytes.len() as u64);

    // Its facet: the pages, the widest of them, and what the file says of
    // itself.
    let pages = doc.book().expect("a PDF is a document of pages");
    assert_eq!(pages.units(), 3);
    assert_eq!(pages.shows(), BookView::Pages);
    assert_eq!(
        pages.widest_px(),
        (1123, 794),
        "the A4 page turned on its side"
    );
    let facts: Vec<(&str, String)> = pages.facts();
    let facts: Vec<(&str, &str)> =
        facts.iter().map(|(k, v)| (*k, v.as_str())).collect();
    assert_eq!(
        facts,
        [
            ("Format", "PDF 1.7"),
            ("Title", "Pages"),
            ("Author", "Anonymous"),
            ("Pages", "3")
        ]
    );
}

#[test]
fn growth_is_never_taken_in_quietly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("paper.pdf");
    let bytes = PdfBuilder::new()
        .page(200.0, 100.0)
        .rect(0.0, 0.0, 200.0, 100.0, [255, 0, 0])
        .build();
    std::fs::write(&path, &bytes).unwrap();
    let doc = PdfFormat::new(PdfOpens::Pages)
        .open(Input::File(path.clone()), &OpenCx::default())
        .unwrap();
    let opened_at = File::open(&path)
        .unwrap()
        .metadata()
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(doc.refresh(), Refresh::Unchanged);

    // A save appends a new cross-reference section that may change any page:
    // the file is read anew, never taken in as lines added.
    let mut appended = OpenOptions::new().append(true).open(&path).unwrap();
    appended.write_all(b"\n% a later revision\n").unwrap();
    drop(appended);
    assert_eq!(doc.refresh(), Refresh::Rewritten);
    // Shorter than it was.
    std::fs::write(&path, &bytes[..bytes.len() - 20]).unwrap();
    assert_eq!(doc.refresh(), Refresh::Shrank);
    // Written again at its length, at another time.
    std::fs::write(&path, &bytes).unwrap();
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(opened_at - Duration::from_secs(3600))
        .unwrap();
    assert_eq!(doc.refresh(), Refresh::Rewritten);
    // As it was when opened: unchanged.
    file.set_modified(opened_at).unwrap();
    assert_eq!(doc.refresh(), Refresh::Unchanged);

    // Through all of it the pages are those it opened with.
    let block = doc.block(BlockId(0));
    let image = block.as_image().unwrap().source.render((20, 10)).unwrap();
    assert_eq!(pixel(&image, 10, 5), RED);
}
