//! Marks, the previous position, file switching and read errors.

use super::*;

// ---- marks ----

// ---- files ----

// ---- read errors ----

#[test]
fn recovering_from_read_errors_shows_the_real_text() {
    // While reads fail a block is laid out as its (longer) error line; that
    // layout must not be applied to the real text afterwards. Three lines fit
    // either way, so the layout width (the cache key) stays the same.
    let store = FlakyStore::new(&refs(&numbered(3)));
    store.fail(true);
    let fv = file_over("x.txt", store.clone(), false);
    let mut a = App::new(vec![fv], opts_for(Preset::Default), (80, 10));
    assert!(row_text(&frame(&mut a), 0).starts_with("Can't read: eio"));
    store.fail(false);
    let f = frame(&mut a);
    assert!(
        row_text(&f, 0).starts_with("line 1 "),
        "{:?}",
        row_text(&f, 0)
    );
    assert!(row_text(&f, 1).starts_with("line 2 "));
}
