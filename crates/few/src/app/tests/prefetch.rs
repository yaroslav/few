//! Styling ahead while idle: after a frame, while no input waits, the screens
//! above and below the view of a highlighted file are styled and laid out a
//! block at a time, the direction of travel first, so paging there finds them
//! ready. Plain text has the next screen in the direction of travel laid out
//! in one idle turn.

use super::*;
use crate::test_styler::{ahead_doc, colour, opened};

/// A view of `doc`, its lines counted and its highlighter started (and run
/// to its end) as the runtime does.
fn shown(doc: Arc<dyn Document>) -> FileView {
    let mut fv = FileView::new("code.rs".to_owned(), doc.clone());
    fv.counter = doc.start_background(Arc::new(|_| {}));
    highlight_to_the_end(&mut fv);
    fv
}

/// Starts `fv`'s highlighter as the runtime does and waits until it has
/// walked to the end.
fn highlight_to_the_end(fv: &mut FileView) {
    fv.restart_highlighter(|doc| doc.start_styling(Arc::new(|_| {})));
    let highlighter = fv.highlighter.as_ref().expect("a highlighter");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !highlighter.is_finished() {
        assert!(
            Instant::now() < deadline,
            "the highlighter walks to the end"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The foreground of the first cell of each text row.
fn colours_of(f: &Frame) -> Vec<Color> {
    (0..f.height() - 1)
        .map(|y| f.buf.cell((0, y)).unwrap().fg)
        .collect()
}

/// Reads that start at byte `from` or later fail.
struct FailsFrom {
    inner: MemStore,
    from: u64,
}

impl ByteStore for FailsFrom {
    fn len(&self) -> u64 {
        self.inner.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset >= self.from {
            return Err(io::Error::other("disk on fire"));
        }
        self.inner.read_at(offset, buf)
    }
    fn refresh(&self) -> io::Result<Refresh> {
        self.inner.refresh()
    }
}

#[test]
fn idle_turns_colour_a_screen_drawn_plain_a_line_each_and_then_rest() {
    // Lines 6 and on can't be read.
    let bytes = opened(200);
    let from = lines_text(&["{ { {", "line 1", "line 2", "line 3", "line 4"])
        .len() as u64;
    let store = FailsFrom {
        inner: MemStore::new(bytes),
        from,
    };
    let (doc, readers) = ahead_doc(store);
    let mut a =
        App::new(vec![shown(doc)], opts_for(Preset::Default), (40, 10));
    // No time at all for styling: the frame is drawn plain.
    a.set_styling_budget(Duration::ZERO);
    a.start_frame();
    let f = frame(&mut a);
    assert_eq!(readers.styled(), 0);
    assert_eq!(colours_of(&f)[..5], [Color::Reset; 5]);
    assert_eq!(row_text(&f, 4).trim_end(), "line 4");
    assert!(row_text(&f, 5).starts_with("Can't read"));

    // Each idle turn styles a line on screen, and the frame is drawn again,
    // styling nothing more; then the turns go on ahead, and come to an end.
    let mut turns = 0;
    let mut shown_styled = Vec::new();
    while a.prefetch() {
        turns += 1;
        assert!(turns < 100, "idle turns come to an end");
        if a.dirty() {
            let before = readers.styled();
            let f = frame(&mut a);
            assert_eq!(readers.styled(), before, "the frame styles nothing");
            shown_styled.push(colours_of(&f)[..5].to_vec());
        }
    }
    let lit = |n: usize| -> Vec<Color> {
        (0..5)
            .map(|y| match y {
                _ if y >= n => Color::Reset,
                0 => colour(0),
                _ => colour(3),
            })
            .collect()
    };
    assert_eq!(shown_styled[..5], (1..=5).map(lit).collect::<Vec<_>>());
    assert!(!a.prefetch(), "nothing left to do");
}
