//! What opening a PDF, drawing one of its pages and reading one page's text
//! cost.

use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::ImageSource;
use few_fmt_pdf::test_support::PdfBuilder;
use few_fmt_pdf::{PageImage, PdfFile};
use few_stream::HeldBytes;

/// The bytes of fixture `name`: `fonts.pdf`, a US Letter page of text in
/// several fonts a browser printed; `latex.pdf`, four pages LaTeX typeset.
fn fixture(name: &str) -> Arc<[u8]> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(path).unwrap().into()
}

fn pdf(c: &mut Criterion) {
    let mut group = c.benchmark_group("pdf");

    // A file of 20,000 pages, each saying its number: its pages listed, none
    // read.
    let pages: Arc<[u8]> = (1..=20_000)
        .fold(PdfBuilder::new(), |pdf, n| {
            pdf.page(612.0, 792.0).text(
                72.0,
                700.0,
                24.0,
                &format!("Page {n}"),
            )
        })
        .build()
        .into();
    group.bench_function("open_20000_pages", |b| {
        b.iter(|| {
            let file =
                PdfFile::open(HeldBytes::Memory(Arc::clone(&pages))).unwrap();
            black_box(file.count())
        });
    });

    // A page of text drawn at twice its size in points, as a Retina screen
    // 1224 pixels wide would show it.
    let file =
        PdfFile::open(HeldBytes::Memory(fixture("fonts.pdf"))).unwrap();
    let page = PageImage::new(Arc::clone(&file), 0).unwrap();
    group.bench_function("draw_letter_page_1224x1584", |b| {
        b.iter(|| black_box(page.render((1224, 1584)).unwrap().pixels.len()));
    });

    // The page's text read anew each time, nothing kept.
    group.bench_function("read_text_page", |b| {
        b.iter(|| {
            black_box(file.text().read(&file, 0, false).blocks().len())
        });
    });

    // A page LaTeX typeset, with headings, lists and code, read anew each
    // time; the pages beside it, whose lines tell its running head, and the
    // outline read once and kept: what reading and shaping a page cost once
    // its neighbours are known, the warm case (a page's first reading also
    // reads its neighbours' lines).
    let latex =
        PdfFile::open(HeldBytes::Memory(fixture("latex.pdf"))).unwrap();
    group.bench_function("read_text_page_latex", |b| {
        b.iter(|| {
            black_box(latex.text().read(&latex, 1, false).blocks().len())
        });
    });
    group.finish();
}

criterion_group!(benches, pdf);
criterion_main!(benches);
