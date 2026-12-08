//! What opening a markdown file costs: read, written as a page, and that page
//! lowered into blocks.

use std::hint::black_box;
use std::path::Path;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use few_fmt_md::MarkdownFormat;
use few_format::{Format, Input, OpenCx};
use few_stream::MemStore;

/// `text` again and again, until it is about `size` bytes long.
fn repeated(text: &str, size: usize) -> String {
    let mut out = String::new();
    while out.len() < size {
        out.push_str(text);
        out.push_str("\n\n");
    }
    out
}

fn md(c: &mut Criterion) {
    let mut group = c.benchmark_group("md");

    // A README-shaped document made for the bench (the name is from when it
    // opened few's own README): `tests/fixtures/doc.md`, headings,
    // paragraphs, lists, a table, code highlighted, a quote, a picture and a
    // footnote, again and again to about 48 KiB, a long README's size, in a
    // file opened each time.
    let shaped = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/doc.md"),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("README.md");
    std::fs::write(&path, repeated(&shaped, 48 << 10)).unwrap();
    let format = MarkdownFormat::default();
    let cx = OpenCx::default();
    group.bench_function("open_readme", |b| {
        b.iter(|| {
            let doc = format.open(Input::File(path.clone()), &cx).unwrap();
            black_box(doc.total_lines())
        });
    });

    // 4 MiB of documentation: the same document again and again (its code
    // blocks highlighted while the page's budget lasts), read from memory.
    let store =
        Arc::new(MemStore::new(repeated(&shaped, 4 << 20).into_bytes()));
    group.sample_size(10);
    group.bench_function("open_generated_4mib", |b| {
        b.iter(|| {
            let input = Input::Stream {
                store: store.clone(),
                name: "generated.md".to_owned(),
                hint: None,
            };
            let doc = format.open(input, &cx).unwrap();
            black_box(doc.total_lines())
        });
    });
    group.finish();
}

criterion_group!(benches, md);
criterion_main!(benches);
