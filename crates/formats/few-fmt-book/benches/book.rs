//! What opening a book and reading one of its chapters cost: an EPUB, and the
//! same book as an AZW3.

use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::book::{BookReader, ReadUnit, UnitReader};
use few_fmt_book::{EpubFile, MobiFile};
use few_fmt_html::HtmlSettings;
use few_stream::HeldBytes;

/// The bytes of fixture `name`: `guide.epub`, a made-up guide to twenty
/// lighthouses, a chapter each.
fn fixture(name: &str) -> Arc<[u8]> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(path).unwrap().into()
}

fn book(c: &mut Criterion) {
    let mut group = c.benchmark_group("book");
    let guide = fixture("guide.epub");
    let settings = HtmlSettings::default();

    // Its archive, package, contents and front read; no chapter.
    group.bench_function("open_readme_epub", |b| {
        b.iter(|| {
            let held = HeldBytes::Memory(Arc::clone(&guide));
            let file = EpubFile::open(held, &settings, "guide.epub").unwrap();
            black_box(file.count())
        });
    });

    // Its longest chapter, a firth's lights (a long list and a table),
    // inflated and lowered anew each time, nothing kept.
    let file =
        EpubFile::open(HeldBytes::Memory(guide), &settings, "guide.epub")
            .unwrap();
    let longest = 12;
    assert_eq!(
        file.rule(longest).as_deref(),
        Some("── Western Approaches ──")
    );
    group.bench_function("read_chapter_readme", |b| {
        b.iter(|| black_box(file.layer().read(&file, longest, false).len()));
    });
    group.finish();
}

fn mobi(c: &mut Criterion) {
    let mut group = c.benchmark_group("mobi");
    // The same guide made into an AZW3 (`tests/fixtures/mobi/guide.azw3`).
    let guide = fixture("mobi/guide.azw3");
    let settings = HtmlSettings::default();

    // Its headers, indexes and contents, its text read once to find its
    // parts, and its front lowered.
    group.bench_function("open_guide_azw3", |b| {
        b.iter(|| {
            let held = HeldBytes::Memory(Arc::clone(&guide));
            let file = MobiFile::open(held, &settings, "guide.azw3").unwrap();
            black_box(file.count())
        });
    });

    // Its longest part decoded, rebuilt from its skeleton and fragments, made
    // ready and lowered anew each time, nothing kept.
    let file =
        MobiFile::open(HeldBytes::Memory(guide), &settings, "guide.azw3")
            .unwrap();
    let longest = 12;
    assert_eq!(
        file.rule(longest).as_deref(),
        Some("── Western Approaches ──")
    );
    group.bench_function("read_part_guide", |b| {
        b.iter(|| black_box(file.layer().read(&file, longest, false).len()));
    });
    group.finish();
}

criterion_group!(benches, book, mobi);
criterion_main!(benches);
