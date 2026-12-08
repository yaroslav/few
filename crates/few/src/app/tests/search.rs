//! The find prompt, searches, `n`/`N`, worker results and highlights.

use super::*;
use crate::ui::test_support::assert_cells;

fn doc_with_foo() -> App {
    // "foo" on lines 5, 20 and 40 of 50.
    let mut lines = numbered(50);
    for n in [5, 20, 40] {
        lines[n - 1] = format!("foo {n}");
    }
    app_with(&refs(&lines), 40, 10, Preset::Default)
}

fn prompt(a: &App) -> Option<&PromptState> {
    match &a.mode {
        Mode::Prompt(p) => Some(p),
        _ => None,
    }
}

/// The columns of row `y` drawn reversed.
fn lit(a: &mut App, y: u16) -> Vec<u16> {
    let f = frame(a);
    (0..f.width()).filter(|&x| reversed(&f, x, y)).collect()
}

/// The one search `c` starts, for the current generation: where (line,
/// offset), which way, whether it wraps, and its pattern.
fn started_at(
    a: &App,
    c: &[Command],
) -> ((u64, u32), Direction, bool, String) {
    let s = starts(c);
    assert_eq!(s.len(), 1, "one search: {s:?}");
    let (g, from, dir, wrap, pattern) = s[0].clone();
    assert_eq!(g, generation(a), "the current generation");
    ((line_of(a, from.block), from.offset), dir, wrap, pattern)
}

// ---- the prompts ----

// ---- editing and live counts ----

#[test]
fn the_latest_count_shows_in_the_prompt() {
    let mut a = app_with(&["foo"; 3], 60, 10, Preset::Default);
    // (what happens, the count that arrives, the bottom row, the count as
    // shown and its colour)
    type Step<'a> = (
        Vec<AppEvent>,
        Option<u64>,
        &'a str,
        Option<(&'a str, Color)>,
    );
    let steps: Vec<Step> = vec![
        (
            keys("/foo"),
            Some(3),
            "Find: foo              Enter search · Esc cancel · 3 matches",
            Some(("3 matches", Color::Green)),
        ),
        // Typing makes it unknown again.
        (
            keys("x"),
            None,
            "Find: foox                         Enter search · Esc cancel",
            None,
        ),
        (
            vec![backspace()],
            Some(1),
            "Find: foo                Enter search · Esc cancel · 1 match",
            Some(("1 match", Color::Green)),
        ),
        (
            vec![backspace()],
            Some(0),
            "Find: fo               Enter search · Esc cancel · 0 matches",
            Some(("0 matches", Color::Red)),
        ),
    ];
    for (events, count, row, shown) in steps {
        feed(&mut a, events.clone());
        if let Some(n) = count {
            let d = done(&a, n, None);
            feed(&mut a, [d]);
        }
        let f = frame(&mut a);
        assert_eq!(row_text(&f, 9), row, "{events:?}");
        if let Some((text, fg)) = shown {
            assert_cells(&f, 9, text, fg, false);
        }
    }
}

// ---- starting searches ----

#[test]
fn where_searches_start() {
    use Direction::{Backward, Forward};
    // A new search: forward from the top row's start.
    let mut a = doc_with_foo();
    press(&mut a, "3j/foo");
    let c = feed(&mut a, [enter()]);
    assert_eq!(started_at(&a, &c), ((4, 0), Forward, true, "foo".into()));
    assert_eq!(a.mode, Mode::Normal);
    // Once a match is on screen: `n` goes on just past it, `N` back from
    // it, and so does an empty prompt in its direction.
    let evs = [hit(&a, 20, 0, 3), done(&a, 1, None)];
    feed(&mut a, evs);
    for (events, from, dir) in [
        (keys("n"), (20, 1), Forward),
        (keys("N"), (20, 0), Backward),
        (vec![key('/'), enter()], (20, 1), Forward),
    ] {
        let c = feed(&mut a, events.clone());
        assert_eq!(
            started_at(&a, &c),
            (from, dir, true, "foo".into()),
            "{events:?}"
        );
        let evs = [hit(&a, 20, 0, 3)];
        feed(&mut a, evs);
    }
    // Out of sight (lines 42–50 shown), it searches from the screen again.
    press(&mut a, "30j");
    let c = press(&mut a, "n");
    assert_eq!(started_at(&a, &c).0, (42, 0));
    // An empty prompt without an earlier search just closes.
    let mut a = doc_with_foo();
    press(&mut a, "/");
    assert!(feed(&mut a, [enter()]).is_empty());
    assert!(prompt(&a).is_none());

    // The less preset never wraps; backward searches start at the end of
    // the screen's last row, so they find what is on it, and `n` keeps
    // their direction.
    let mut l = app_with(&refs(&numbered(50)), 40, 10, Preset::Less);
    let c = feed(&mut l, [key('/'), key('l'), enter()]);
    assert_eq!(started_at(&l, &c), ((1, 0), Forward, false, "l".into()));
    let c = feed(&mut l, [key('?'), key('l'), enter()]);
    assert_eq!(started_at(&l, &c), ((9, 6), Backward, false, "l".into()));
    press(&mut l, "G?line");
    feed(&mut l, [enter()]);
    let evs = [hit(&l, 45, 0, 4)];
    feed(&mut l, evs);
    for (events, from, dir) in [
        (keys("n"), (45, 0), Backward),
        (keys("N"), (45, 1), Forward),
        (vec![key('?'), enter()], (45, 0), Backward),
    ] {
        let c = feed(&mut l, events.clone());
        assert_eq!(
            started_at(&l, &c),
            (from, dir, false, "line".into()),
            "{events:?}"
        );
        let evs = [hit(&l, 45, 0, 4)];
        feed(&mut l, evs);
    }
    // A wrapped line whose first row only is on screen: up to that row.
    let mut lines = numbered(30);
    lines[8] = "y".repeat(100);
    let mut l = app_with(&refs(&lines), 40, 10, Preset::Less);
    let c = feed(&mut l, [key('?'), key('y'), enter()]);
    // 30 lines do not fit: 39 text columns.
    assert_eq!(started_at(&l, &c).0, (9, 39));

    // A match deep in a long line becomes the top row; a new search starts
    // at that row's start.
    let mut lines = numbered(30);
    lines[9] = format!("{}needle", "x".repeat(100));
    let mut a = app_with(&refs(&lines), 40, 10, Preset::Default);
    press(&mut a, "/needle");
    feed(&mut a, [enter()]);
    let evs = [hit(&a, 10, 100, 6)];
    feed(&mut a, evs);
    let c = feed(&mut a, [key('/'), key('x'), enter()]);
    // The top row shows bytes 78..106 of line 10.
    assert_eq!(started_at(&a, &c).0, (10, 78));

    // `n` through empty matches: never stuck on the same one.
    let mut a = app_with(&["ab"], 40, 10, Preset::Default);
    press(&mut a, "/x*");
    feed(&mut a, [enter()]);
    for offset in 0..3u32 {
        let evs = [hit(&a, 1, offset, 0)];
        feed(&mut a, evs);
        let c = press(&mut a, "n");
        assert_eq!(started_at(&a, &c).0, (1, offset + 1));
    }
}

#[test]
fn case_rules_decide_what_is_highlighted() {
    let insensitive = |p| Options {
        case: Some(CaseOpt::Insensitive),
        ..opts_for(p)
    };
    let sensitive = |p| Options {
        case: Some(CaseOpt::Sensitive),
        ..opts_for(p)
    };
    // (options, keys first, the pattern, the columns of "FOO foo" it
    // highlights): smart case in the default preset, case-sensitive in
    // less, `-i` toggling the two, `-I` ignoring case always.
    let rows: Vec<(Options, &str, &str, Vec<u16>)> = vec![
        (opts_for(Preset::Default), "", "foo", vec![0, 1, 2, 4, 5, 6]),
        (opts_for(Preset::Default), "", "Foo", vec![]),
        (opts_for(Preset::Default), "", "FOO", vec![0, 1, 2]),
        (opts_for(Preset::Default), "-i", "foo", vec![4, 5, 6]),
        (opts_for(Preset::Less), "", "foo", vec![4, 5, 6]),
        (opts_for(Preset::Less), "-i", "foo", vec![0, 1, 2, 4, 5, 6]),
        (opts_for(Preset::Less), "-i", "Foo", vec![]),
        (
            insensitive(Preset::Default),
            "",
            "Foo",
            vec![0, 1, 2, 4, 5, 6],
        ),
        (insensitive(Preset::Less), "", "Foo", vec![0, 1, 2, 4, 5, 6]),
        // `case = "sensitive"` in the config file keeps the default preset
        // exact, and `-i` then turns smart case on.
        (sensitive(Preset::Default), "", "foo", vec![4, 5, 6]),
        (
            sensitive(Preset::Default),
            "-i",
            "foo",
            vec![0, 1, 2, 4, 5, 6],
        ),
    ];
    for (opts, first, pattern, want) in rows {
        let ctx = format!(
            "{:?} {:?} {first:?} {pattern:?}",
            opts.preset, opts.case
        );
        let mut a = app_opts(&["FOO foo"; 3], 40, 10, opts);
        press(&mut a, first);
        press(&mut a, &format!("/{pattern}"));
        assert_eq!(lit(&mut a, 0), want, "{ctx}: live");
        feed(&mut a, [enter()]);
        assert_eq!(lit(&mut a, 0), want, "{ctx}: searched");
    }
    // Toggling the case highlights the last search anew.
    let mut a = app_with(&["FOO foo"; 3], 40, 10, Preset::Less);
    press(&mut a, "/foo");
    feed(&mut a, [enter()]);
    assert_eq!(lit(&mut a, 0), [4, 5, 6]);
    press(&mut a, "-i");
    assert_eq!(lit(&mut a, 0), [0, 1, 2, 4, 5, 6]);
}

// ---- results ----

// ---- a hit off-screen sideways shifts into view ----
