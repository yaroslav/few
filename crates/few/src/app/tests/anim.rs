//! Animation in the app: glides of moves and jumps, the policy that times
//! them, effects, and the frames and deadlines they make. Most tests
//! install a policy of their own; the shipped one is timed end to end.

use std::cell::RefCell;

use proptest::prelude::*;

use super::*;
use crate::anim::{AnimCtx, AnimSpec, Easing, FRAME, MoveKind};

pub(super) fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn spec(n: u64, easing: Easing, max_rows: Option<u32>) -> AnimSpec {
    AnimSpec {
        duration: ms(n),
        easing,
        max_rows,
    }
}

/// Pages and half pages ease over 120 ms; everything else is immediate.
pub(super) fn pages(kind: MoveKind, _: i64, _: &AnimCtx) -> Option<AnimSpec> {
    matches!(kind, MoveKind::Page | MoveKind::HalfPage)
        .then(|| spec(120, Easing::EaseOutCubic, None))
}

/// Jumps ease over 150 ms; everything else is immediate.
pub(super) fn jumps(kind: MoveKind, _: i64, _: &AnimCtx) -> Option<AnimSpec> {
    (kind == MoveKind::Jump).then(|| spec(150, Easing::EaseInOutCubic, None))
}

/// Everything, even `j`, takes 120 ms.
fn everything(_: MoveKind, _: i64, _: &AnimCtx) -> Option<AnimSpec> {
    Some(spec(120, Easing::Linear, None))
}

/// Everything but lines, at most 5 rows of travel.
fn capped(kind: MoveKind, _: i64, _: &AnimCtx) -> Option<AnimSpec> {
    (kind != MoveKind::Line).then(|| spec(120, Easing::Linear, Some(5)))
}

thread_local! {
    static ASKED: RefCell<Vec<(MoveKind, i64, AnimCtx)>> =
        const { RefCell::new(Vec::new()) };
}

/// Animates nothing, remembering what it was asked.
fn recording(kind: MoveKind, rows: i64, cx: &AnimCtx) -> Option<AnimSpec> {
    ASKED.with(|a| a.borrow_mut().push((kind, rows, *cx)));
    None
}

/// The test options with animation on: the same layout as `plain`.
pub(super) fn animated_opts() -> Options {
    Options {
        animation: true,
        ..opts_for(Preset::Default)
    }
}

/// `n` numbered lines at 40x10 (9 content rows) with animation on.
fn animated(n: usize, policy: crate::anim::Policy) -> App {
    let mut a = app_opts(&refs(&numbered(n)), 40, 10, animated_opts());
    fake_clock(&mut a);
    a.set_policy(policy);
    a
}

/// The same, unanimated, for the expected positions.
fn plain(n: usize) -> App {
    app_lines(n, Preset::Default)
}

thread_local! {
    static NOW: std::cell::Cell<Option<Instant>> =
        const { std::cell::Cell::new(None) };
}

/// The fake clock: fixed until a tick moves it.
pub(super) fn now() -> Instant {
    NOW.with(|n| {
        if n.get().is_none() {
            n.set(Some(Instant::now()));
        }
        n.get().unwrap()
    })
}

/// Installs the fake clock, so no test depends on the wall clock.
pub(super) fn fake_clock(a: &mut App) {
    a.set_clock(Arc::new(now));
}

pub(super) fn tick(a: &mut App, at: Instant) {
    NOW.with(|n| n.set(Some(at.max(now()))));
    feed(a, [AppEvent::Tick(at)]);
}

/// What the runtime does while something animates: a tick every 16 ms and
/// a frame after each, until no deadline is left. The frames and their
/// shifts.
pub(super) fn run_frames(a: &mut App) -> Vec<(Frame, Option<Shift>)> {
    let mut frames = vec![];
    let mut t = now();
    while a.next_deadline().is_some() {
        t += FRAME;
        tick(a, t);
        let mut f = Frame::new(a.size.0, a.size.1);
        let shift = a.compose(&mut f);
        frames.push((f, shift));
        assert!(frames.len() < 100, "the animation never ends");
    }
    frames
}

/// [`run_frames`]: how many, and the rows their shifts add up to.
fn run_out(a: &mut App) -> (usize, i64) {
    let frames = run_frames(a);
    let sum = frames
        .iter()
        .filter_map(|(_, s)| s.map(|s| i64::from(s.rows)))
        .sum();
    (frames.len(), sum)
}

/// What the runtime does after events: a tick when a deadline has come, then
/// a frame only when the app says it changed; again at each deadline until
/// none is left. Only the frames composed.
pub(super) fn run_like_the_runtime(a: &mut App) -> Vec<Frame> {
    let mut frames = vec![];
    let mut t = now();
    for turn in 0.. {
        if a.next_deadline().is_some_and(|due| due <= t) {
            tick(a, t);
        }
        if a.dirty() {
            frames.push(frame(a));
        }
        let Some(due) = a.next_deadline() else {
            break;
        };
        t = t.max(due);
        assert!(turn < 100, "the animation never ends");
    }
    frames
}

/// The cells of the content rows drawn reversed.
fn lit(f: &Frame) -> Vec<(u16, u16)> {
    (0..f.height() - 1)
        .flat_map(|y| (0..f.width()).map(move |x| (x, y)))
        .filter(|&(x, y)| reversed(f, x, y))
        .collect()
}

// ---- the policy is asked, or not ----

// ---- relative moves ----

// ---- jumps ----

// ---- exact anchors ----

/// One long line (wrapping to several rows) among short ones; the match is
/// deep inside the long line.
fn wrapped_doc() -> Vec<String> {
    let mut v = numbered(300);
    v[149] = format!("{} NEEDLE tail", "word ".repeat(60));
    v
}

fn search_needle(a: &mut App) -> Match {
    press(a, "/");
    feed(a, keys("NEEDLE"));
    feed(a, [enter()]);
    let b = a.files[0].doc.block_for_line(150).unwrap();
    let m = Match {
        anchor: Anchor {
            block: b,
            offset: 300,
        },
        len: 6,
    };
    feed(
        a,
        [AppEvent::SearchHit {
            generation: generation(a),
            m,
        }],
    );
    m
}

/// [`wrapped_doc`] animated under `policy`.
fn wrapped(policy: crate::anim::Policy) -> App {
    let mut a = app_opts(&refs(&wrapped_doc()), 40, 10, animated_opts());
    fake_clock(&mut a);
    a.set_policy(policy);
    a
}

#[test]
fn quote_quote_after_an_interrupted_jump_returns_to_the_exact_match() {
    for interrupt in ["1g", "g", "G", "50%"] {
        let mut a = wrapped(jumps);
        let m = search_needle(&mut a);
        tick(&mut a, now() + ms(16));
        press(&mut a, interrupt);
        run_out(&mut a);
        press(&mut a, "''");
        run_out(&mut a);
        assert_eq!(a.files[0].viewport.top(), m.anchor, "{interrupt}");
    }
}

// ---- effects ----

fn set_colors(a: &mut App) {
    feed(
        a,
        [osc(10, "rgb:ffff/ffff/ffff"), osc(11, "rgb:0000/0000/0000")],
    );
}

fn two_files(n: usize) -> App {
    let views = ["a.txt", "b.txt"]
        .into_iter()
        .map(|name| file_over(name, mem(&refs(&numbered(n))), true))
        .collect();
    let mut a = App::new(views, animated_opts(), (40, 10));
    fake_clock(&mut a);
    a.set_policy(pages);
    a
}

/// A hit on line 50 of 100 lines, pulsing on the top row.
fn pulsing() -> App {
    pulsing_for("line 50", 7)
}

/// A search for `pattern` landed on line 50, where it matches `len` bytes.
fn pulsing_for(pattern: &str, len: u32) -> App {
    let mut a = animated(100, recording);
    search_hit_on_50(&mut a, pattern, len);
    a
}

/// Searches `pattern` and lands the hit of `len` bytes on line 50.
fn search_hit_on_50(a: &mut App, pattern: &str, len: u32) {
    let a = &mut *a;
    press(a, "/");
    feed(a, keys(pattern));
    feed(a, [enter()]);
    let h = hit(a, 50, 0, len);
    feed(a, [h]);
}

#[test]
fn what_fades_in_and_for_how_long() {
    // The help: dimmed while it fades in (the colours unknown), 150 ms,
    // the status row never.
    let mut a = animated(100, pages);
    frame(&mut a);
    press(&mut a, "?");
    let f = frame(&mut a);
    assert!(dim(&f, 3, 3) && !dim(&f, 3, 9));
    let frames = run_frames(&mut a).len();
    assert!((8..=11).contains(&frames), "{frames} frames");
    // Closing it starts nothing.
    press(&mut a, "q");
    frame(&mut a);
    assert_eq!(a.next_deadline(), None);
    // The info box fades too, prompts do not.
    let mut a = animated(100, pages);
    press(&mut a, "=");
    assert!(dim(&frame(&mut a), 20, 4));
    let mut a = animated(100, pages);
    press(&mut a, "/");
    frame(&mut a);
    assert_eq!(a.next_deadline(), None);
    // Another file fades in over 200 ms; no other file, no fade.
    let mut a = two_files(100);
    frame(&mut a);
    press(&mut a, ":n");
    let f = frame(&mut a);
    assert!(dim(&f, 0, 0) && !dim(&f, 0, 9));
    let frames = run_frames(&mut a).len();
    assert!((11..=14).contains(&frames), "{frames} frames");
    let mut a = animated(50, pages);
    press(&mut a, ":n");
    frame(&mut a);
    assert_eq!(a.next_deadline(), None);
    // A hit flashes for 400 ms.
    let mut a = pulsing();
    frame(&mut a);
    assert_eq!(run_frames(&mut a).len(), 25);
    // With the terminal's colours: a real colour fade, over the box only.
    let mut a = app_opts(&refs(&numbered(200)), 80, 30, animated_opts());
    fake_clock(&mut a);
    a.set_policy(pages);
    set_colors(&mut a);
    press(&mut a, "=");
    let f = frame(&mut a);
    assert!(matches!(f.buf.cell((40, 15)).unwrap().fg, Color::Rgb(..)));
    assert!(!dim(&f, 40, 15));
    assert!(!matches!(f.buf.cell((0, 0)).unwrap().fg, Color::Rgb(..)));
    // Without them, only the box dims.
    let mut a = app_opts(&refs(&numbered(200)), 80, 30, animated_opts());
    fake_clock(&mut a);
    a.set_policy(pages);
    press(&mut a, "=");
    let f = frame(&mut a);
    assert!(dim(&f, 40, 15) && !dim(&f, 0, 0));
    // Another file, in colour.
    let mut a = two_files(50);
    set_colors(&mut a);
    press(&mut a, ":n");
    let f = frame(&mut a);
    assert!(matches!(f.buf.cell((1, 0)).unwrap().fg, Color::Rgb(..)));
    assert!(!dim(&f, 1, 0));
}

// ---- what interrupts a glide ----

// ---- deadlines ----

// ---- the shipped policy ----

#[test]
fn a_moving_view_drops_the_pulse() {
    // Moving: the flash would invert whatever is there next. Every line
    // matches "line", so a stray flash shows as a gap in the highlight.
    let mut a = pulsing_for("line", 4);
    assert!(!reversed(&frame(&mut a), 0, 0), "flashing");
    press(&mut a, "j");
    assert!(reversed(&frame(&mut a), 0, 0));
    assert!(run_frames(&mut a).iter().all(|(f, _)| reversed(f, 0, 0)));
    assert_eq!(a.next_deadline(), None);
    // Switching files.
    let views = vec![
        file_over("a.txt", mem(&refs(&wrapped_doc())), true),
        file_over("b.txt", mem(&refs(&numbered(50))), true),
    ];
    let mut a = App::new(views, animated_opts(), (40, 10));
    fake_clock(&mut a);
    a.set_policy(recording);
    search_needle(&mut a);
    let f = frame(&mut a);
    let y = (0..9)
        .find(|&y| row_text(&f, y).contains("NEEDLE"))
        .unwrap();
    let x = crate::ui::test_support::col_of(&f, y, "NEEDLE");
    assert!(!reversed(&f, x, y), "flashing");
    press(&mut a, ":n");
    assert!(lit(&frame(&mut a)).is_empty());
    assert!(run_frames(&mut a).iter().all(|(f, _)| lit(f).is_empty()));
}

#[test]
fn a_zero_size_frame_cancels_the_effects() {
    let mut a = animated(100, pages);
    press(&mut a, "?");
    frame(&mut a);
    assert!(a.next_deadline().is_some());
    let mut z = Frame::new(0, 0);
    a.compose(&mut z);
    assert_eq!(a.next_deadline(), None);
}

#[test]
fn the_help_box_mid_glide_lets_the_glide_run_without_shifts() {
    let mut a = animated(200, jumps);
    let mut f = Frame::new(40, 10);
    a.compose(&mut f);
    press(&mut a, "G");
    tick(&mut a, now() + ms(16));
    press(&mut a, "?");
    let frames = run_frames(&mut a);
    assert!(frames.iter().all(|(_, shift)| shift.is_none()));
    let mut b = plain(200);
    press(&mut b, "G");
    assert_eq!(a.files[0].viewport.top(), b.files[0].viewport.top());
}

// ---- properties over wrapped documents, searches and marks ----

fn op_key(i: u8) -> &'static str {
    [
        "f", "b", "d", "u", "j", "k", "G", "g", "15g", "50%", "3f", "40d",
    ][usize::from(i) % 12]
}

fn long_lines_doc() -> Vec<String> {
    let mut v = numbered(300);
    for i in [60, 149, 220] {
        v[i] = format!("{} NEEDLE tail", "word ".repeat(40 + i % 7));
    }
    v
}

fn op(a: &mut App, i: u8) {
    match i % 15 {
        12 => {
            press(a, "ma");
        }
        13 => {
            press(a, "'a");
        }
        14 => {
            // a search hit on the long line, as the worker would report it
            press(a, "/");
            feed(a, keys("NEEDLE"));
            feed(a, [enter()]);
            let b = a.files[0].doc.block_for_line(150).unwrap();
            let m = Match {
                anchor: Anchor {
                    block: b,
                    offset: 200,
                },
                len: 6,
            };
            feed(
                a,
                [AppEvent::SearchHit {
                    generation: generation(a),
                    m,
                }],
            );
        }
        n => {
            press(a, op_key(n));
        }
    }
}

proptest! {
    #[test]
    fn animated_and_plain_agree_on_the_full_anchor_with_wrapped_lines(
        ops in proptest::collection::vec((0u8..15, 0u8..6, 1u64..70), 1..14),
        policy in 0usize..4,
    ) {
        let doc = long_lines_doc();
        let policy: crate::anim::Policy =
            [pages, jumps, everything, capped][policy];
        let mut a = app_opts(&refs(&doc), 40, 10, animated_opts());
        fake_clock(&mut a);
        a.set_policy(policy);
        let mut b = app_with(&refs(&doc), 40, 10, Preset::Default);
        let mut f = Frame::new(40, 10);
        a.compose(&mut f);
        let mut t = now();
        for (o, ticks, jitter) in ops {
            op(&mut a, o);
            op(&mut b, o);
            for _ in 0..ticks {
                t += ms(jitter);
                tick(&mut a, t);
                a.compose(&mut f);
            }
        }
        run_out(&mut a);
        prop_assert_eq!(a.files[0].viewport.top(), b.files[0].viewport.top());
        prop_assert_eq!(&a.files[0].marks, &b.files[0].marks);
        prop_assert_eq!(a.files[0].prev_pos, b.files[0].prev_pos);
    }

}
