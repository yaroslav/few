//! The output stage allocates nothing per frame once warmed up: the caller's
//! buffer is reused and cells and their links are compared, shifted and
//! copied in place. A frame's links reuse their table once it has grown.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use few_term::{Frame, OutputStage, Shift};
use ratatui_core::style::{Color, Modifier, Style};

struct CountingAlloc;

thread_local! {
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
}

// SAFETY: forwards every call unchanged to the system allocator; the
// thread-local counter is const-initialized and never allocates. Zeroed
// allocations and reallocations go through `alloc` and `dealloc`.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn allocations() -> u64 {
    ALLOCATIONS.with(Cell::get)
}

fn busy_frame(w: u16, h: u16, salt: u16) -> Frame {
    let mut f = Frame::new(w, h);
    for y in 0..h {
        let k = y + salt;
        let bg = [Color::Rgb(1, 2, 3), Color::Reset, Color::Reset]
            [usize::from(k % 3)];
        let looks = [Modifier::BOLD, Modifier::ITALIC][usize::from(k % 2)];
        let style = Style::new()
            .fg(Color::Indexed((k % 256) as u8))
            .bg(bg)
            .add_modifier(looks);
        let line = [
            "short line",
            "a longer line with 界 wide 界 chars and more text",
        ][usize::from(!k.is_multiple_of(4))];
        f.buf.set_string(k % 5, y, line, style);
        // Half of the rows link a run of their text.
        if y.is_multiple_of(2) {
            let link =
                f.links.add(u64::from(k), &["https://example.com/", line]);
            for x in k % 5 + 2..k % 5 + 9 {
                f.links.put(x, y, link);
            }
        }
    }
    f
}

#[test]
fn linking_rendering_and_shifting_allocate_nothing_once_warmed_up() {
    let (a, b) = (busy_frame(80, 24, 0), busy_frame(80, 24, 1));
    // A frame without links between linked ones.
    let mut c = busy_frame(80, 24, 2);
    c.links.clear();
    let mut st = OutputStage::new();
    let mut out = Vec::with_capacity(1 << 16);
    for f in [&a, &b, &c, &a] {
        out.clear();
        st.render(f, None, &mut out);
    }
    out.clear();
    let before = allocations();
    st.render(&b, None, &mut out);
    st.render(&c, None, &mut out);
    st.render(&a, None, &mut out);
    st.render(&a, None, &mut out);
    let after = allocations();
    assert!(!out.is_empty());
    assert_eq!(after - before, 0, "allocations during warmed-up renders");

    let shift = |rows| {
        Some(Shift {
            top: 0,
            bottom: 23,
            rows,
        })
    };
    let (a, b) = (busy_frame(80, 24, 0), scrolled(80, 24, 1));
    let mut st = OutputStage::new();
    let mut out = Vec::with_capacity(1 << 16);
    st.render(&a, None, &mut out);
    st.render(&b, shift(1), &mut out);
    st.render(&a, shift(-1), &mut out);
    out.clear();
    let before = allocations();
    st.render(&b, shift(1), &mut out);
    st.render(&a, shift(-1), &mut out);
    st.render(&b, shift(1), &mut out);
    let after = allocations();
    assert!(!out.is_empty());
    assert_eq!(after - before, 0, "allocations during shifted renders");

    let mut f = Frame::new(80, 24);
    let fill = |f: &mut Frame| {
        for y in 0..24 {
            let link = f
                .links
                .add(u64::from(y), &["https://example.com/", "a/b c", "/é"]);
            for x in 0..40 {
                f.links.put(x, y, link);
            }
        }
    };
    fill(&mut f);
    f.links.clear();
    fill(&mut f);
    f.links.clear();
    let before = allocations();
    fill(&mut f);
    f.links.clear();
    fill(&mut f);
    let after = allocations();
    assert!(!f.links.is_empty());
    assert_eq!(
        after - before,
        0,
        "allocations while linking a cleared frame"
    );
}

/// `busy_frame(w, h, 0)` scrolled up by `by` rows above a status line, with
/// the rows it exposes filled.
fn scrolled(w: u16, h: u16, by: u16) -> Frame {
    let mut f = busy_frame(w, h, 0);
    f.shift_rows(0, h - 1, by as i16);
    for y in h - 1 - by..h - 1 {
        f.buf.set_string(
            0,
            y,
            "a new row with 界 and some styled text",
            Style::new().fg(Color::Indexed(3)),
        );
    }
    f
}
