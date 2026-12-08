//! What opening a DjVu, drawing one of its pages and reading one page's text
//! cost.

use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::ImageSource;
use few_doc::book::{ReadUnit, UnitReader};
use few_fmt_djvu::{DjvuFile, DjvuPageImage};
use few_stream::HeldBytes;

/// `alice.djvu`'s bytes: three pages of a book scanned at 500 dpi, with their
/// hidden text.
fn alice() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/alice.djvu");
    std::fs::read(path).unwrap()
}

fn djvu(c: &mut Criterion) {
    let mut group = c.benchmark_group("djvu");

    // The three pages bundled 667 times over: a book of 2,001 pages, parsed,
    // none drawn.
    let alice = alice();
    let pages: Vec<&[u8]> = (0..667).map(|_| alice.as_slice()).collect();
    let book: Arc<[u8]> = djvu_rs::djvm::merge(&pages).unwrap().into();
    group.bench_function("open_2000_pages", |b| {
        b.iter(|| {
            let file =
                DjvuFile::open(HeldBytes::Memory(Arc::clone(&book)), None)
                    .unwrap();
            black_box(file.count())
        });
    });

    // Its second page drawn 1,224 pixels wide (a Retina screen's column),
    // decoded anew each time: few keeps drawings, never what djvu-rs
    // decoded for them.
    let file = DjvuFile::open(HeldBytes::Memory(alice.into()), None).unwrap();
    let page = DjvuPageImage::new(Arc::clone(&file), 1).unwrap();
    group.bench_function("draw_page_1224", |b| {
        b.iter(|| black_box(page.render((1224, 1994)).unwrap().pixels.len()));
    });

    // The page's hidden text unpacked, read and shaped anew each time,
    // nothing kept.
    group.bench_function("read_text_page", |b| {
        b.iter(|| black_box(file.layer().read(&file, 1, false).len()));
    });

    group.finish();
}

criterion_group!(benches, djvu);
criterion_main!(benches);
