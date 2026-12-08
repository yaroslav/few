//! Without the status line (`--no-status-line`): the text fills the whole
//! window, and messages and prompts borrow its bottom row while they show.

use super::*;
use crate::ui::test_support::assert_cells;

/// Unanimated, without the status line or the scrollbar.
fn bare() -> Options {
    Options {
        status_line: false,
        scrollbar: false,
        ..opts_for(Preset::Default)
    }
}

/// `n` numbered lines at 40×10, without the status line.
fn bare_lines(n: usize) -> App {
    app_opts(&refs(&numbered(n)), 40, 10, bare())
}

/// The rows of `f`, without trailing blanks.
fn rows(f: &Frame) -> Vec<String> {
    (0..f.height())
        .map(|y| row_text(f, y).trim_end().to_owned())
        .collect()
}

/// `line from` to `line to`.
fn lines(from: usize, to: usize) -> Vec<String> {
    (from..=to).map(|i| format!("line {i}")).collect()
}

#[test]
fn a_message_covers_the_bottom_row_until_the_next_key() {
    let mut a = bare_lines(100);
    // (keys, the message, its colour, the first line on screen; the next
    // key, the first line on screen after it)
    for (keys, text, fg, top, then, next_top) in [
        ("n", "No previous search", Color::Red, 1, "j", 2),
        ("w", "Wrapping off", Color::Yellow, 2, "k", 1),
    ] {
        press(&mut a, keys);
        let f = frame(&mut a);
        let mut want = lines(top, top + 8);
        want.push(format!(" {text}"));
        assert_eq!(rows(&f), want, "{keys:?}");
        assert_cells(&f, 9, text, fg, false);
        press(&mut a, then);
        let after = lines(next_top, next_top + 9);
        assert_eq!(rows(&frame(&mut a)), after, "{keys:?} then {then:?}");
    }
    // Neither the percentage nor the hints come with it, and a message
    // longer than the row is cut at its end.
    a.show_error("x".repeat(60));
    let f = frame(&mut a);
    assert_eq!(row_text(&f, 9), format!(" {}… ", "x".repeat(37)));
    // A row with no room for any of it is blank while the message shows.
    let mut a = app_opts(&refs(&numbered(5)), 2, 3, bare());
    press(&mut a, "n");
    assert_eq!(rows(&frame(&mut a)), ["li", "ne", ""]);
}
