//! The columns left of the text sliding: the line-number gutter in and out
//! when line numbers are toggled while reading, the mark column in with a
//! file's first mark. The frames they draw, what ends them early, and what
//! they leave alone.

use super::anim::{animated_opts, fake_clock, ms, now, run_frames, tick};
use super::*;

/// 60 letters: a shift of the text shows in every column.
fn alphabet() -> String {
    (0..60u8).map(|i| char::from(b'a' + i % 26)).collect()
}

/// A long first line (it wraps) and 99 more: at 40×10 the scrollbar takes
/// column 39 and the 100-line count makes a 4-column gutter.
fn doc() -> Vec<String> {
    let mut lines = numbered(100);
    lines[0] = alphabet();
    lines
}

/// [`doc`] with animation on (the shipped policy) on the test clock.
fn sliding(numbers: bool) -> App {
    let opts = Options {
        line_numbers: numbers,
        ..animated_opts()
    };
    let mut a = app_opts(&refs(&doc()), 40, 10, opts);
    fake_clock(&mut a);
    a
}

/// [`doc`] with animation off: where every slide must end up.
fn still(numbers: bool) -> App {
    let opts = Options {
        line_numbers: numbers,
        ..opts_for(Preset::Default)
    };
    app_opts(&refs(&doc()), 40, 10, opts)
}

// ---- the frames of a slide ----

// ---- what ends a slide early ----

// ---- what a slide leaves alone ----

proptest::proptest! {
    #[test]
    fn toggles_marks_moves_and_ticks_in_any_order_end_on_the_unanimated_frame(
        ops in
            proptest::collection::vec((0usize..7, 0u8..4, 1u64..40), 1..12),
    ) {
        let mut a = sliding(false);
        let mut b = still(false);
        let mut f = Frame::new(40, 10);
        a.compose(&mut f);
        let mut t = now();
        for (op, ticks, jitter) in ops {
            let k = ["#", "#", "j", "f", "w", "ma", "mb"][op];
            press(&mut a, k);
            press(&mut b, k);
            for _ in 0..=ticks {
                let sliding = a.anim.sliding();
                let shift = a.compose(&mut f);
                proptest::prop_assert!(
                    !sliding || shift.is_none(),
                    "a shift mid-slide"
                );
                t += ms(jitter);
                tick(&mut a, t);
            }
        }
        run_frames(&mut a);
        proptest::prop_assert_eq!(frame(&mut a), frame(&mut b));
    }
}
