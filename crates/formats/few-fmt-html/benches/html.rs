//! What opening a page costs: its bytes decoded, parsed and lowered into
//! blocks.

use std::hint::black_box;
use std::path::Path;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::Document;
use few_fmt_html::{HtmlDocument, HtmlSettings};

/// `page` with its body repeated until it is about `size` bytes long.
fn repeated(page: &str, size: usize) -> String {
    let body = page.find("<body>").unwrap() + "<body>".len();
    let end = page.rfind("</body>").unwrap();
    let mut out = page[..body].to_owned();
    while out.len() < size {
        out.push_str(&page[body..end]);
    }
    out.push_str(&page[end..]);
    out
}

fn html(c: &mut Criterion) {
    let mut group = c.benchmark_group("html");

    // A README-shaped document made for the bench (the name is from when it
    // opened few's own README): `tests/fixtures/doc.html`, headings,
    // paragraphs, lists, a table, code highlighted, a quote, a picture and a
    // footnote as pandoc writes them, its body repeated to about 64 KiB, a
    // long README's size, read from memory each time.
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/doc.html");
    let shaped = std::fs::read_to_string(&path).unwrap();
    let readme = repeated(&shaped, 64 << 10).into_bytes();
    let settings = HtmlSettings::default();
    group.bench_function("open_readme", |b| {
        b.iter(|| {
            let doc = HtmlDocument::lower(
                black_box(&readme),
                Some(&path),
                &settings,
            )
            .unwrap();
            black_box(doc.total_lines())
        });
    });

    // A 4 MiB page of documentation: the same body again and again (its code
    // blocks highlighted while the page's budget lasts).
    let page = repeated(&shaped, 4 << 20);
    group.sample_size(20);
    group.bench_function("open_generated_4mib", |b| {
        b.iter(|| {
            let doc = HtmlDocument::lower(
                black_box(page.as_bytes()),
                Some(&path),
                &settings,
            )
            .unwrap();
            black_box(doc.total_lines())
        });
    });
    group.finish();
}

criterion_group!(benches, html);
criterion_main!(benches);
