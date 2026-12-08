//! Follow mode: polling, growth, truncation and leaving it.

use super::*;

fn followed(lines: &[&str], w: u16, h: u16) -> (App, Arc<MemStore>) {
    let store = mem(lines);
    let fv = file_over("log.txt", store.clone(), true);
    let mut a = App::new(vec![fv], opts_for(Preset::Default), (w, h));
    press(&mut a, "F");
    (a, store)
}

/// Appends `lines` to the store (reported by its next `refresh`).
fn grow(store: &MemStore, lines: &[&str]) {
    let mut bytes = vec![0; store.len() as usize];
    let n = store.read_at(0, &mut bytes).unwrap();
    assert_eq!(n, bytes.len());
    bytes.extend(lines_text(lines));
    store.set(bytes);
}

fn following(a: &mut App) -> bool {
    status(a).contains("following")
}

/// What the status line's percentage slot shows: its percentage, or
/// `following`.
fn slot(a: &mut App) -> String {
    let s = status(a);
    let words = s.split_whitespace();
    let mut said = words.filter(|w| w.ends_with('%') || *w == "following");
    let shown = said.next().unwrap_or_else(|| panic!("no slot in {s:?}"));
    assert_eq!(said.next(), None, "{s:?}");
    shown.to_owned()
}

#[test]
fn the_percentage_is_where_the_top_is_and_f_puts_following_in_its_place() {
    // The share of the document before the top row, so `<n>%` reads n%; the
    // end, once it shows. 100 lines of 7 to 9 bytes, 9 on screen: line 52
    // is the first to start past the middle.
    let lines = numbered(100);
    let long = numbered(1001);
    // One line of 4000 characters wraps over more than 100 rows.
    let wrapped = "w".repeat(4000);
    // (what is shown, the keys, the slot)
    let rows: [(&[&str], &str, &str); 5] = [
        (&refs(&lines), "", "0%"),
        (&refs(&lines), "50%", "50%"),
        (&refs(&lines), "G", "100%"),
        // The line holding the middle byte starts before it.
        (&refs(&long), "50%", "50%"),
        (&[wrapped.as_str()], "50%", "50%"),
    ];
    for (shown, keys, want) in rows {
        let mut a = app_with(shown, 40, 10, Preset::Default);
        press(&mut a, keys);
        assert_eq!(slot(&mut a), want, "{} lines, {keys:?}", shown.len());
    }
    // A picture 150 rows tall, its row 75 on top: half of it lies above.
    let (_, view) = super::images::picture((100, 3000));
    let mut a = super::images::kitty_app(vec![view], (40, 10));
    press(&mut a, "75j");
    assert_eq!(slot(&mut a), "50%");

    let (mut a, _) = followed(&refs(&numbered(50)), 40, 10);
    assert_eq!(top_line(&a), 42);
    let s = status(&mut a);
    assert!(s.contains("following"), "{s:?}");
    assert!(!s.contains('%'), "no percentage while following: {s:?}");
    assert_eq!(
        status_style(&mut a, "following"),
        (ratatui_core::style::Color::Yellow, false)
    );
}

// ---- the scrollbar's estimate across refreshes ----

#[test]
fn a_search_hit_leaves_follow_mode() {
    let (mut a, _) = followed(&["foo"; 50], 40, 10);
    press(&mut a, "/foo");
    feed(&mut a, [enter()]);
    assert!(following(&mut a), "searching alone does not stop following");
    let evs = [hit(&a, 10, 0, 3)];
    feed(&mut a, evs);
    assert!(!following(&mut a));
    assert_eq!(top_line(&a), 10);
}

#[test]
fn truncation_cancels_a_running_search() {
    let (mut a, store) = followed(&["foo"; 50], 40, 10);
    press(&mut a, "/foo");
    feed(&mut a, [enter()]);
    let late = hit(&a, 40, 0, 3);
    let before = generation(&a);
    store.set(lines_text(&["only"]));
    feed(&mut a, [AppEvent::Tick(Instant::now())]);
    assert!(generation(&a) > before);
    feed(&mut a, [late]);
    assert!(row_text(&frame(&mut a), 0).starts_with("only"));
}

// Pins the reset of the last count seen (a shorter file's estimate must not
// stay at the old count).
#[test]
fn a_reload_after_truncation_forgets_the_old_line_count() {
    let (mut a, store) = followed(&refs(&numbered(100)), 40, 10);
    assert_eq!(thumb(&frame(&mut a)).len(), 1, "counted: 81 / 100");
    let few = numbered(12);
    store.set(lines_text(&refs(&few)));
    feed(&mut a, [AppEvent::Tick(Instant::now())]);
    assert_eq!(a.files[0].doc.total_lines(), None);
    // 12 lines estimated: 81 / 12 rounds to 7, not the old count's 1.
    assert_eq!(thumb(&frame(&mut a)).len(), 7);
}

#[test]
fn the_thumb_does_not_grow_while_a_grown_file_is_recounted() {
    let (mut a, store) = followed(&refs(&numbered(30)), 40, 10);
    let counted = thumb(&frame(&mut a)).len();
    assert_eq!(counted, 3, "81 / 30 lines");
    let long = "x".repeat(2000);
    grow(&store, &[long.as_str(); 3]);
    feed(&mut a, [AppEvent::Tick(Instant::now())]);
    assert_eq!(a.files[0].doc.total_lines(), None, "recount pending");
    // The screen now shows only 2000-byte lines: the byte estimate alone
    // would say about four lines and stretch the thumb.
    assert_eq!(thumb(&frame(&mut a)).len(), counted);
}
