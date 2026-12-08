//! Laying out one 120x50 screen of mixed text: cold (every block laid out)
//! and warm (every layout served from the cache), and cold with links found
//! in text holding an address and a file reference every fourth line. The
//! document's own block cache is warmed first, so the cold figures are layout
//! work, not styling.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use few_doc::{
    BlockId, Document, ImageZoom, LayoutCache, LayoutOpts, PageMargins,
    StyledLine, Styler, TableOpts, Wrap,
};
use few_stream::{MemStore, StreamDocument};
use ratatui_core::style::Style;

const LINES: usize = 50;

struct Plain;

impl Styler for Plain {
    type State = ();
    fn initial(&self) {}
    fn advance(&self, _: &[u8], _: &mut ()) {}
    fn style(&self, line: &[u8], _: &mut (), out: &mut StyledLine) {
        out.push(&String::from_utf8_lossy(line), Style::new());
    }
    fn plain_text(&self, line: &[u8], out: &mut String) {
        out.push_str(&String::from_utf8_lossy(line));
    }
}

/// Fifty lines of 20-200 bytes, cycling through words, tabs and wide
/// characters, so some wrap and some fit on one row.
fn screen_text() -> Vec<u8> {
    screen_text_with(|_| None)
}

/// The same lines, with `https://example.com/N` and `src/lib.rs:N` opening
/// every fourth.
fn linked_screen_text() -> Vec<u8> {
    screen_text_with(|n| {
        (n % 4 == 0)
            .then(|| format!("https://example.com/{n} src/lib.rs:{n} "))
    })
}

/// Fifty lines of mixed text, each opening with what `opening` gives it.
fn screen_text_with(opening: impl Fn(usize) -> Option<String>) -> Vec<u8> {
    const PARTS: [&str; 8] = [
        "lorem",
        "ipsum",
        "\t",
        "界面",
        "dolor",
        "sit",
        "amet",
        "日本語",
    ];
    let mut out = Vec::new();
    for n in 0..LINES {
        if let Some(opening) = opening(n) {
            out.extend_from_slice(opening.as_bytes());
        }
        let target = 20 + (n * 37) % 181;
        let start = out.len();
        let mut i = n;
        while out.len() - start < target {
            out.extend_from_slice(PARTS[i % PARTS.len()].as_bytes());
            out.push(b' ');
            i += 3;
        }
        out.push(b'\n');
    }
    out
}

/// A document of `text` with every block styled and cached, and its blocks.
fn styled_screen(text: Vec<u8>) -> (StreamDocument<Plain>, Vec<BlockId>) {
    let doc = StreamDocument::new(Arc::new(MemStore::new(text)), Plain);
    let mut ids: Vec<BlockId> = Vec::new();
    let mut id = doc.first();
    while let Some(i) = id {
        ids.push(i);
        id = doc.next(i);
    }
    assert_eq!(ids.len(), LINES);
    for &id in &ids {
        doc.block(id);
    }
    (doc, ids)
}

fn layout(c: &mut Criterion) {
    let opts = LayoutOpts {
        width: 120,
        wrap: Wrap::Words,
        tab_width: 8,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts::NONE,
        page_margins: PageMargins::default(),
    };
    let lay_out_screen =
        |cache: &mut LayoutCache, doc: &dyn Document, ids: &[BlockId]| {
            let mut rows = 0;
            for &id in ids {
                rows += cache.get(doc, black_box(id), opts).rows.len();
            }
            rows
        };

    let (doc, ids) = styled_screen(screen_text());
    let mut group = c.benchmark_group("layout");
    group.bench_function("screen_120x50", |b| {
        b.iter_batched_ref(
            || LayoutCache::new(256),
            |cold| lay_out_screen(cold, &doc, &ids),
            BatchSize::SmallInput,
        );
    });
    let mut cache = LayoutCache::new(256);
    lay_out_screen(&mut cache, &doc, &ids);
    group.bench_function("screen_120x50_warm", |b| {
        b.iter(|| lay_out_screen(&mut cache, &doc, &ids));
    });

    let (linked, linked_ids) = styled_screen(linked_screen_text());
    let finding_links = || {
        let mut cache = LayoutCache::new(256);
        cache.detect_links(true);
        cache
    };
    let found: usize = linked_ids
        .iter()
        .map(|&id| finding_links().get(&linked, id, opts).links.len())
        .sum();
    assert_eq!(found, 26, "an address and a reference every fourth line");
    group.bench_function("screen_120x50_links", |b| {
        b.iter_batched_ref(
            finding_links,
            |cold| lay_out_screen(cold, &linked, &linked_ids),
            BatchSize::SmallInput,
        );
    });
    group.finish();
}

criterion_group!(benches, layout);
criterion_main!(benches);
