//! Manual pages, coloured as the `Manpage` syntax reads them in the `ansi`
//! syntax theme: styling a screen of a page formatted with overstrikes,
//! carrying the state over a megabyte of it, and a highlighter walking that
//! megabyte as it does in a document.

use std::hint::black_box;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use few_doc::{Document, Progress, StyledLine, Styler};
use few_fmt_man::{HighlightedManStyler, ManStyler};
use few_fmt_syntax::{SyntaxAssets, global};
use few_stream::{MemStore, StreamDocument};

/// A page of a made-up directory lister, as `mandoc -T ascii` formats it.
const PAGE: &[u8] = include_bytes!("../tests/fixtures/lsdemo.man");

/// The lines of `bytes`, without their ends.
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .collect()
}

/// The styler a man page opens with.
fn highlighted() -> HighlightedManStyler {
    let assets = global().get_or_init(SyntaxAssets::load);
    let theme = assets.syntax_theme("ansi").expect("the ansi syntax theme");
    ManStyler::highlighted(assets, theme).expect("the Manpage syntax")
}

fn man(c: &mut Criterion) {
    let styler = highlighted();
    let page = lines(PAGE);
    let mut group = c.benchmark_group("man");
    group.measurement_time(Duration::from_secs(5));

    // A screenful from the middle of the page.
    let screen = &page[(page.len() - 50) / 2..][..50];
    group.bench_function("style_screen_ls", |b| {
        b.iter_batched(
            || (styler.initial(), StyledLine::default()),
            |(mut st, mut out)| {
                for line in screen {
                    styler.style(black_box(line), &mut st, &mut out);
                }
                (st, out)
            },
            BatchSize::SmallInput,
        );
    });

    let big = PAGE.repeat((1 << 20) / PAGE.len() + 1);
    let big_lines = lines(&big);
    group.bench_function("advance_1mib_ls", |b| {
        b.iter(|| {
            let mut st = styler.initial();
            for line in &big_lines {
                styler.advance(black_box(line), &mut st);
            }
            st
        });
    });

    // From starting the highlighter to its last report, on a thread of its
    // own: the syntax reading every line, and the lines it keeps styled.
    group.bench_function("highlight_1mib_ls", |b| {
        b.iter_batched(
            || {
                StreamDocument::new(
                    Arc::new(MemStore::new(big.clone())),
                    highlighted(),
                )
            },
            |doc| {
                let (tx, rx) = mpsc::channel();
                let highlighter = doc.start_styling(Arc::new(move |p| {
                    let _ = tx.send(p);
                }));
                let total = big.len() as u64;
                while rx.recv().unwrap()
                    != (Progress::Styled { upto: total, total })
                {
                }
                drop(highlighter);
                doc
            },
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(benches, man);
criterion_main!(benches);
