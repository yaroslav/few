//! How a table looks: rules between its rows once one of them is tall, a
//! quiet dot in an empty cell, missing values dimmed, cells coloured by what
//! they hold, and stripes on request.

use ratatui_core::style::Color;

use super::colours::Dir;
use super::stdin::rows;
use super::table::{columns, fg, fixture, screen, showing};
use super::*;

/// The rule under a row of the `id │ note` tables below, two and six cells
/// wide.
const NOTES_RULE: &str = "┈┈┈┼┈┈┈┈┈┈┈";

/// A table `id,note` of `n` records, the first with a note on two lines.
fn notes_table(n: usize) -> Vec<u8> {
    let mut text = String::from("id,note\n1,\"first\nsecond\"\n");
    for i in 2..=n {
        text.push_str(&format!("{i},row {i}\n"));
    }
    text.into_bytes()
}

#[test]
fn rows_get_rules_between_them_once_one_is_tall() {
    // A table of one-line rows looks as before.
    let mut a = showing(&fixture("simple.csv"), &[], (60, 10));
    let shown = rows(&mut a);
    assert!(shown.iter().all(|row| !row.contains('┈')), "{shown:?}");
    assert!(!columns(&a).ruled());

    // A row two lines tall: a rule under every row, the header keeping its
    // own.
    let dir = Dir::new("table-rules");
    let path = dir.file("notes.csv", &notes_table(30));
    let mut a = showing(&path, &["--table-row-height", "25"], (40, 10));
    assert_eq!(
        screen(&mut a, 9),
        [
            "id │ note",
            "───┼───────",
            " 1 │ first",
            "   │ second",
            NOTES_RULE,
            " 2 │ row 2",
            NOTES_RULE,
            " 3 │ row 3",
            NOTES_RULE,
        ]
    );
    // Drawn in the look of the table's lines.
    let f = frame(&mut a);
    assert_eq!(
        (fg(&f, 0, 4), fg(&f, 3, 4)),
        (Color::DarkGray, Color::DarkGray)
    );
    // A line down moves by the rule as by any row; the rows the screen comes
    // to are all one line tall, and still ruled, but for the last: the
    // table's end has no line under it.
    press(&mut a, "j");
    assert_eq!(screen(&mut a, 3)[2], "   │ second");
    press(&mut a, "G");
    assert_eq!(
        screen(&mut a, 9)[2..],
        [
            NOTES_RULE,
            "28 │ row 28",
            NOTES_RULE,
            "29 │ row 29",
            NOTES_RULE,
            "30 │ row 30",
            "",
        ]
    );

    // Cut, a table of long cells has rows of one line; wrapped by `w`, they
    // are ruled, and cut again they are not.
    let path = dir.file(
        "words.csv",
        b"key,text\na,one two three four five six seven eight nine ten \
          eleven\nb,short\n",
    );
    let mut a = showing(&path, &[], (40, 20));
    let cut = [
        "key │ text",
        "────┼─────────────────",
        "a   │ one two three f…",
        "b   │ short",
        "",
    ];
    assert_eq!(screen(&mut a, 5), cut);
    press(&mut a, "w");
    let rule = "┈┈┈┈┼┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈┈";
    assert_eq!(
        screen(&mut a, 9),
        [
            "key │ text",
            "────┼─────────────────",
            "a   │ one two three fo",
            "    │ ur five six seve",
            "    │ n eight nine te…",
            rule,
            "b   │ short",
            "",
            "",
        ]
    );
    press(&mut a, "w");
    assert_eq!(screen(&mut a, 5), cut);
}
