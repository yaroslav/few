//! Highlighting that depends on the lines above: what a jump shows before the
//! highlighter gets there is corrected on screen once it does, without a key
//! press, and its failures are said once.

use std::sync::mpsc;

use few_doc::Progress;
use ratatui_core::style::Color;

use super::*;
use crate::test_styler::{Depth, Explodes, colour, depth_doc, opened};

/// A file of `bytes` styled by [`Depth`], its lines counted.
fn depth_file<const STRIDE: u64>(bytes: Vec<u8>) -> FileView {
    let doc = depth_doc::<STRIDE>(bytes, Depth::new(Explodes::Never));
    let mut fv = FileView::new("code.rs".to_owned(), doc.clone());
    fv.counter = doc.start_background(Arc::new(|_| {}));
    fv
}

/// That one file at 40×10.
fn depth_app<const STRIDE: u64>(bytes: Vec<u8>) -> App {
    App::new(
        vec![depth_file::<STRIDE>(bytes)],
        opts_for(Preset::Default),
        (40, 10),
    )
}

/// Starts file `file`'s highlighter as the runtime does and waits until it
/// has walked to the end. The app is told nothing: returns how far each of
/// its reports said the styles are known.
fn highlight(a: &mut App, file: usize) -> Vec<u64> {
    let (tx, rx) = mpsc::channel();
    a.restart_highlighter(file, |doc| {
        doc.start_styling(Arc::new(move |p| {
            let _ = tx.send(p);
        }))
    });
    let highlighter =
        a.files[file].highlighter.as_ref().expect("a highlighter");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !highlighter.is_finished() {
        assert!(
            Instant::now() < deadline,
            "the highlighter walks to the end"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    rx.try_iter()
        .filter_map(|p| match p {
            Progress::Styled { upto, .. } => Some(upto),
            _ => None,
        })
        .collect()
}

fn styled(file: usize, upto: u64) -> AppEvent {
    AppEvent::Styled { file, upto }
}

/// The foreground of the first cell of each text row.
fn colours(f: &Frame) -> Vec<Color> {
    (0..f.height() - 1)
        .map(|y| f.buf.cell((0, y)).unwrap().fg)
        .collect()
}

#[test]
fn speculative_colours_are_corrected_without_a_key_press() {
    let bytes = opened(5000);
    let len = bytes.len() as u64;
    let mut a = depth_app::<4096>(bytes);
    // Far past the first checkpoint's stride, before any highlighter ran:
    // each line is guessed from nothing open before it.
    press(&mut a, "G");
    assert_eq!(colours(&frame(&mut a)), [colour(0); 9]);

    highlight(&mut a, 0);
    assert!(!a.dirty(), "nothing told the app yet");
    let laid_out = a.rows_laid_out();
    feed(&mut a, [styled(0, len)]);
    assert!(a.dirty(), "the report covers the screen");
    assert_eq!(colours(&frame(&mut a)), [colour(3); 9]);
    assert_eq!(
        a.rows_laid_out(),
        laid_out,
        "colours change, rows don't: nothing is laid out again"
    );
}

fn failed(file: usize, reason: &str) -> AppEvent {
    AppEvent::StylingFailed {
        file,
        reason: reason.to_owned(),
    }
}

const BROKE: &str = "Highlighting failed: it broke";

#[test]
fn a_highlighting_failure_leaves_a_search_and_a_pending_line_alone() {
    let lines = numbered(6000);
    let fv = file_over("code.rs", mem(&refs(&lines)), false);
    let mut a = App::new(vec![fv], opts_for(Preset::Default), (40, 10));
    // A search on its way, then a line that waits for the count.
    let search =
        feed(&mut a, keys("/line 4000").into_iter().chain([enter()]));
    let [(generation, ..)] = starts(&search)[..] else {
        panic!("one search: {search:?}")
    };
    press(&mut a, "5000g");
    assert_eq!(a.message(), Some("Counting lines… 0%"));
    feed(&mut a, [failed(0, BROKE)]);
    assert_eq!(a.message(), Some(BROKE));

    // The hit lands...
    let line_4000 = lines_text(&refs(&lines[..3999])).len() as u64;
    let m = Match {
        anchor: Anchor::start(BlockId(line_4000)),
        len: 9,
    };
    feed(&mut a, [AppEvent::SearchHit { generation, m }]);
    assert!(row_text(&frame(&mut a), 0).starts_with("line 4000"));
    // ...and the line, once the lines are counted.
    let doc = a.files[0].doc.clone();
    a.files[0].counter = doc.start_background(Arc::new(|_| {}));
    let len = doc.len_bytes();
    let counted = AppEvent::Indexed {
        file: 0,
        upto: len,
        total: len,
    };
    feed(&mut a, [counted]);
    assert_eq!(top_line(&a), 5000);
}

#[test]
fn progress_that_starts_over_still_corrects_the_screen() {
    let store = Arc::new(MemStore::new(opened(300)));
    let doc: Arc<dyn Document> = Arc::new(StreamDocument::new(
        store.clone(),
        Depth::<64>::new(Explodes::Never),
    ));
    let mut a = App::new(
        vec![FileView::new("log.rs".to_owned(), doc)],
        opts_for(Preset::Default),
        (40, 10),
    );
    press(&mut a, "F");
    let old = *highlight(&mut a, 0).last().unwrap();
    feed(&mut a, [styled(0, old)]);

    // Cut short: every state is forgotten, and the new end is guessed.
    store.set(opened(200));
    let restart = feed(&mut a, [AppEvent::Tick(Instant::now())]);
    assert_eq!(restarts(&restart), [0]);
    let mut shown = frame(&mut a);
    assert_eq!(colours(&shown), [colour(0); 9]);
    // A report of the old text, still on its way, then the new
    // highlighter's, which start again from the top. A frame is drawn
    // whenever one asks for it.
    let reports = highlight(&mut a, 0);
    assert!(reports[0] < old, "{reports:?}");
    for upto in std::iter::once(old).chain(reports) {
        feed(&mut a, [styled(0, upto)]);
        if a.dirty() {
            shown = frame(&mut a);
        }
    }
    assert_eq!(colours(&shown), [colour(3); 9]);
}
