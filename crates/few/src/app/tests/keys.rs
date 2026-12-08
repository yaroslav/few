//! Keys and actions in both presets: quitting, moving, counts, sideways
//! scrolling, toggles, the help and info overlays, resizing and the start
//! commands.

use super::*;

// ---- quitting ----

#[test]
fn esc_and_ctrl_c_cancel_work_before_quitting() {
    // (preset, key, whether it quits once nothing runs): Ctrl+C only
    // interrupts in the less preset; Esc quits in both.
    let rows = [
        (Preset::Default, ctrl('c'), true),
        (Preset::Less, ctrl('c'), false),
        (Preset::Default, esc(), true),
        (Preset::Less, esc(), true),
    ];
    for (p, k, quits_when_idle) in rows {
        let ctx = format!("{p:?} {k:?}");
        // A search.
        let mut a = app_with(&["foo"; 30], 40, 10, p);
        press(&mut a, "/foo");
        feed(&mut a, [enter()]);
        let running = generation(&a);
        let c = feed(&mut a, [k.clone()]);
        assert!(!quits(&c), "{ctx}: quit while a search was running");
        assert!(c.is_empty(), "{ctx}");
        assert!(generation(&a) > running, "{ctx}: the search is cancelled");
        assert_eq!(a.message(), None, "{ctx}");
        assert_eq!(
            quits(&feed(&mut a, [k.clone()])),
            quits_when_idle,
            "{ctx}"
        );
        // Following.
        let mut a = app_lines(50, p);
        press(&mut a, "F");
        assert!(status(&mut a).contains("following"), "{ctx}");
        let c = feed(&mut a, [k.clone()]);
        assert!(!quits(&c), "{ctx}: quit while following");
        assert!(!status(&mut a).contains("following"), "{ctx}");
        assert_eq!(top_line(&a), 42, "{ctx}: the view stays at the end");
        assert_eq!(
            quits(&feed(&mut a, [k.clone()])),
            quits_when_idle,
            "{ctx}"
        );
        // Waiting for the lines to be counted.
        let fv = file_over("big.txt", mem(&refs(&numbered(100))), false);
        let mut a = App::new(vec![fv], opts_for(p), (40, 10));
        press(&mut a, "50g");
        assert_eq!(a.message(), Some("Counting lines… 0%"), "{ctx}");
        let c = feed(&mut a, [k.clone()]);
        assert!(!quits(&c), "{ctx}: quit while waiting for line 50");
        assert_eq!(a.message(), None, "{ctx}");
        // The wait is over: the count landing moves nothing.
        let doc = a.files[0].doc.clone();
        a.files[0].counter = doc.start_background(Arc::new(|_| {}));
        let counted = AppEvent::Indexed {
            file: 0,
            upto: 792,
            total: 792,
        };
        feed(&mut a, [counted]);
        assert_eq!(top_line(&a), 1, "{ctx}");
        assert_eq!(
            quits(&feed(&mut a, [k.clone()])),
            quits_when_idle,
            "{ctx}"
        );
    }
}

// ---- moving ----

// ---- options ----

// ---- the help and info overlays ----

// ---- other keys and events ----

// ---- resizing ----

// ---- start commands ----

// ---- scrollbars in boxes ----
