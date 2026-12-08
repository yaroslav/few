//! Property tests: no event sequence panics, and moves, shifts, sideways
//! scrolling, resizes and marks agree with simple models.

use proptest::prelude::*;

use super::*;
use crate::test_styler::{Depth, Explodes};

/// Every kind of event the app reacts to, as a small alphabet.
fn any_event() -> impl Strategy<Value = AppEvent> {
    let keys = "jkdubfgG <>%0123456789$wlmaq'`:np/?h=-SNiFx\u{1b}";
    prop_oneof![
        8 => proptest::sample::select(keys.chars().collect::<Vec<_>>())
            .prop_map(|c| match c {
                '\u{1b}' => esc(),
                c => key(c),
            }),
        1 => Just(enter()),
        1 => Just(backspace()),
        1 => Just(ctrl('c')),
        1 => Just(named(KeyCode::Left)),
        1 => Just(named(KeyCode::Right)),
        1 => Just(wheel_down()),
        1 => Just(wheel_up()),
        1 => (0u16..30, 0u16..12).prop_map(|(w, h)| AppEvent::Resize(w, h)),
        1 => (0u64..4).prop_map(|t| AppEvent::Tick(
            Instant::now() + Duration::from_millis(300 * t)
        )),
        1 => (0u64..12, 0u32..10, 0u32..5).prop_map(|(g, o, l)| {
            AppEvent::SearchHit {
                generation: g,
                m: Match {
                    anchor: Anchor {
                        block: BlockId(u64::from(o) * 7),
                        offset: o,
                    },
                    len: l,
                },
            }
        }),
        1 => (0u64..12, 0u64..3, proptest::option::of(prop_oneof![
            Just(Direction::Forward),
            Just(Direction::Backward)
        ])).prop_map(|(g, total, wrapped)| AppEvent::SearchDone {
            generation: g,
            total,
            wrapped,
        }),
        1 => (0usize..3, 0u64..800).prop_map(|(file, upto)| {
            AppEvent::Indexed { file, upto, total: 800 }
        }),
        1 => Just(osc(11, "rgb:1010/2020/3030")),
        1 => Just(AppEvent::Resumed),
    ]
}

fn lines_strategy() -> impl Strategy<Value = Vec<String>> {
    proptest::collection::vec("[a-z \t]{0,50}", 0..40)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn no_event_sequence_panics_and_shifts_stay_in_range(
        lines in lines_strategy(),
        w in 0u16..30, h in 0u16..12,
        less in any::<bool>(),
        chop in any::<bool>(),
        highlighted in any::<bool>(),
        events in proptest::collection::vec(any_event(), 0..60),
    ) {
        let preset = if less { Preset::Less } else { Preset::Default };
        let opts = Options { chop, ..opts_for(preset) };
        let mut a = if highlighted {
            // Styled with state, a highlighter at work beside the app, and
            // idle turns styling ahead.
            let styler = Depth::<64>::new(Explodes::Never);
            let doc: Arc<dyn Document> =
                Arc::new(StreamDocument::new(mem(&refs(&lines)), styler));
            let mut fv = FileView::new("test.rs".to_owned(), doc.clone());
            fv.counter = doc.start_background(Arc::new(|_| {}));
            fv.restart_highlighter(|doc| doc.start_styling(Arc::new(|_| {})));
            App::new(vec![fv], opts, (w, h))
        } else {
            app_opts(&refs(&lines), w, h, opts)
        };
        let mut out = Vec::new();
        for e in events {
            a.handle(e, &mut out);
            let (fw, fh) = a.size;
            let mut f = Frame::new(fw, fh);
            if let Some(s) = a.compose(&mut f) {
                prop_assert_eq!(s.top, 0);
                prop_assert_eq!(s.bottom, fh - 1);
                prop_assert!(s.rows != 0 && s.rows.unsigned_abs() < s.bottom);
            }
            prop_assert!(!a.dirty());
            if let Some(Progress::At(p)) = a.take_progress() {
                prop_assert!(p <= 100);
            }
            a.prefetch();
        }
    }

    #[test]
    fn line_moves_and_shifts_match_a_row_model(
        n in 1usize..60, h in 2u16..16, keys_line in any::<bool>(),
        moves in proptest::collection::vec(-20i64..20, 1..12),
    ) {
        let opts = Options {
            keys_line: Some(keys_line),
            ..opts_for(Preset::Default)
        };
        let mut a = app_opts(&refs(&numbered(n)), 30, h, opts);
        // The status line, and the keys line under it from 12 rows on.
        let bottom = 1 + u16::from(keys_line && h >= 12);
        let content = i64::from(h - bottom);
        let max_top = (n as i64 - content).max(0);
        let mut f = Frame::new(30, h);
        a.compose(&mut f);
        let mut model = 0i64;
        for m in moves {
            if m == 0 {
                continue;
            }
            let k = if m > 0 { 'j' } else { 'k' };
            press(&mut a, &format!("{}{k}", m.abs()));
            let next = (model + m).clamp(0, max_top);
            prop_assert_eq!(top_line(&a) as i64, next + 1);
            let delta = next - model;
            let want =
                (delta != 0 && delta.abs() < content).then_some(Shift {
                    top: 0,
                    bottom: h - bottom,
                    rows: delta as i16,
                });
            prop_assert_eq!(a.compose(&mut f), want);
            model = next;
        }
    }

    #[test]
    fn resizes_never_move_the_reading_position(
        lens in proptest::collection::vec(0usize..120, 1..30),
        down in 0usize..40,
        sizes in proptest::collection::vec((1u16..100, 2u16..30), 1..6),
    ) {
        let lines: Vec<String> =
            lens.iter().map(|n| "r".repeat(*n)).collect();
        let mut a = app_with(&refs(&lines), 50, 12, Preset::Default);
        press(&mut a, &format!("{down}j"));
        let top = a.files[0].viewport.top();
        for (w, h) in sizes {
            feed(&mut a, [AppEvent::Resize(w, h)]);
            frame(&mut a);
            prop_assert_eq!(a.files[0].viewport.top(), top);
        }
    }

    #[test]
    fn a_mark_brings_back_the_exact_position(
        lens in proptest::collection::vec(0usize..120, 1..40),
        first in 0usize..60,
        then in "[jkdubG ]{0,10}",
    ) {
        let lines: Vec<String> =
            lens.iter().map(|n| "m".repeat(*n)).collect();
        let mut a = app_with(&refs(&lines), 30, 8, Preset::Default);
        press(&mut a, &format!("{first}jmz"));
        let marked = a.files[0].viewport.top();
        press(&mut a, &then);
        press(&mut a, "'z");
        prop_assert_eq!(a.files[0].viewport.top(), marked);
    }
}
