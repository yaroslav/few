//! Colours from other programs: styling a screen of `git log -p
//! --color=always` output, and carrying the colours over a megabyte of it as
//! a highlighter does.

use std::hint::black_box;
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use few_doc::{StyledLine, Styler};
use few_fmt_text::AnsiStyler;

/// This repository's `git log -p --color=always -n 3 90dcbee`, in git's
/// default colours.
const GIT_LOG_P: &[u8] = include_bytes!("../tests/fixtures/git-log-p.ansi");

/// The lines of `bytes`, without their ends.
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes
        .split(|&b| b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .collect()
}

fn ansi(c: &mut Criterion) {
    let styler = AnsiStyler;
    let log = lines(GIT_LOG_P);
    let mut group = c.benchmark_group("ansi");
    group.measurement_time(Duration::from_secs(5));

    // A screenful from the middle, from the state the lines before it leave.
    let middle = log.len() / 2;
    let mut state = styler.initial();
    for line in &log[..middle] {
        styler.advance(line, &mut state);
    }
    let screen = &log[middle..middle + 50];
    group.bench_function("style_screen_git_log_p", |b| {
        b.iter_batched(
            || (state.clone(), StyledLine::default()),
            |(mut st, mut out)| {
                for line in screen {
                    styler.style(black_box(line), &mut st, &mut out);
                }
                (st, out)
            },
            BatchSize::SmallInput,
        );
    });

    let big = GIT_LOG_P.repeat((1 << 20) / GIT_LOG_P.len() + 1);
    let big = lines(&big);
    group.bench_function("advance_1mib_git_log_p", |b| {
        b.iter(|| {
            let mut st = styler.initial();
            for line in &big {
                styler.advance(black_box(line), &mut st);
            }
            st
        });
    });
    group.finish();
}

criterion_group!(benches, ansi);
criterion_main!(benches);
