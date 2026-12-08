//! Output-stage cost of scrolling a 120×50 screen of styled text by one row:
//! shifting the terminal's screen and drawing the one new row, against
//! diffing every row without the hint, and against a full redraw.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use few_term::{Frame, OutputStage, Shift};
use ratatui_core::style::{Color, Modifier, Style};

const W: u16 = 120;
const H: u16 = 50;

/// Text rows `top..` of a long styled document over a status line.
fn view(top: u16) -> Frame {
    const WORDS: [&str; 6] =
        ["lorem", "ipsum", "dolor", "界面", "sit", "amet"];
    let mut f = Frame::new(W, H);
    for y in 0..H - 1 {
        let n = top + y;
        let line: String = (0..30)
            .map(|i| WORDS[(usize::from(n) + i) % WORDS.len()])
            .collect::<Vec<_>>()
            .join(" ");
        let mut style = Style::new().fg(Color::Indexed((n % 7 + 1) as u8));
        if n.is_multiple_of(3) {
            style = style.add_modifier(Modifier::BOLD);
        }
        f.buf.set_string(0, y, format!("{n:>5} {line}"), style);
    }
    f.buf.set_string(
        0,
        H - 1,
        " status ",
        Style::new().add_modifier(Modifier::REVERSED),
    );
    f
}

fn scroll_one_row(c: &mut Criterion) {
    let (a, b) = (view(0), view(1));
    let shift = |rows| {
        Some(Shift {
            top: 0,
            bottom: H - 1,
            rows,
        })
    };
    let mut group = c.benchmark_group("scroll_one_row_120x50");
    // Each iteration scrolls down one row and back up again.
    group.bench_function("shift", |bench| {
        let mut st = OutputStage::new();
        let mut out = Vec::with_capacity(1 << 16);
        st.render(&a, None, &mut out);
        bench.iter(|| {
            out.clear();
            st.render(black_box(&b), shift(1), &mut out);
            st.render(black_box(&a), shift(-1), &mut out);
            black_box(out.len())
        });
    });
    group.bench_function("diff_without_shift", |bench| {
        let mut st = OutputStage::new();
        let mut out = Vec::with_capacity(1 << 16);
        st.render(&a, None, &mut out);
        bench.iter(|| {
            out.clear();
            st.render(black_box(&b), None, &mut out);
            st.render(black_box(&a), None, &mut out);
            black_box(out.len())
        });
    });
    group.bench_function("full_redraw", |bench| {
        let mut st = OutputStage::new();
        let mut out = Vec::with_capacity(1 << 16);
        st.render(&a, None, &mut out);
        bench.iter(|| {
            out.clear();
            st.invalidate();
            st.render(black_box(&b), None, &mut out);
            st.invalidate();
            st.render(black_box(&a), None, &mut out);
            black_box(out.len())
        });
    });
    group.finish();
}

criterion_group!(benches, scroll_one_row);
criterion_main!(benches);
