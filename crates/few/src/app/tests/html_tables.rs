//! Framed tables in a page's preview: each pans on its own, within what it
//! has to show, `w` shows them at their widest or fitted to the window, a
//! search hit shows its column and flashes its cells, and the text around
//! them never moves sideways.

use super::anim::{fake_clock, run_like_the_runtime};
use super::colours::{Dir, options};
use super::html::showing;
use super::table::find;
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// Two tables wider than a window of 40 columns, between paragraphs: every
/// cell a word.
const TABLES: &str = "<!doctype html><title>Tables</title>
<p>Before the tables.</p>
<table><tr><th>alpha<th>bravo<th>charlie<th>delta<th>echo<th>foxtrot<th>golf\
    <th>hotel
<tr><td>a1<td>b1<td>c1<td>d1<td>e1<td>f1<td>g1<td>h1</table>
<p>Between them.</p>
<table><tr><th>one<th>two<th>three<th>four<th>five<th>six<th>seven<th>eight
<tr><td>1st<td>2nd<td>3rd<td>4th<td>5th<td>6th<td>7th<td>8th</table>
<p>After the tables.</p>
";

/// The text rows of a frame of `a` (all but the bottom row), trailing blanks
/// cut.
fn text_rows(a: &mut App) -> Vec<String> {
    let f = frame(a);
    (0..f.height() - 1)
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect()
}

/// The row of `rows` holding `text`.
fn row_with(rows: &[String], text: &str) -> usize {
    (rows.iter().position(|r| r.contains(text)))
        .unwrap_or_else(|| panic!("{text}: {rows:#?}"))
}

#[test]
fn two_wide_tables_on_one_screen_pan_apart_while_the_text_stays() {
    let dir = Dir::new("html-tables-pan");
    let page = dir.file("tables.html", TABLES.as_bytes());
    let mut a = showing(&page, &[], (40, 16), &mut Vec::new());
    let before = text_rows(&mut a);
    let (first, second) =
        (row_with(&before, "alpha"), row_with(&before, "│ one │"));
    assert!(
        before[first].starts_with("│ alpha │ bravo │"),
        "{before:#?}"
    );
    // Three columns on, each table from its fourth.
    press(&mut a, "3l");
    let after = text_rows(&mut a);
    assert!(after[first].starts_with("│ delta │ echo │"), "{after:#?}");
    assert!(after[second].starts_with("│ four │ five │"), "{after:#?}");
    // The text never moves sideways.
    for text in ["Before the tables.", "Between them."] {
        assert_eq!(after[row_with(&before, text)], text);
    }
    assert_eq!(a.file().hscroll, 0);
    // No further than where every column on its right shows.
    press(&mut a, "9l");
    let most = text_rows(&mut a);
    assert!(most[first].starts_with("│ echo │ foxtrot │"), "{most:#?}");
    assert!(most[second].starts_with("│ four │ five │"), "{most:#?}");
    press(&mut a, "9h");
    assert_eq!(text_rows(&mut a), before);
}

#[test]
fn a_hit_in_a_far_column_shows_it_in_its_table_alone_and_flashes_its_cells() {
    let dir = Dir::new("html-tables-hit");
    let page = dir.file("tables.html", TABLES.as_bytes());
    let opts = Options {
        animation: true,
        ..options(&[])
    };
    let origin =
        FileOrigin::new(page).with_highlighting(Highlighting::of(&opts));
    let view =
        FileView::open("tables.html".to_owned(), Arc::new(origin)).unwrap();
    let mut a = App::new(vec![view], opts, (40, 16));
    fake_clock(&mut a);
    a.start_commands(&mut Vec::new());
    frame(&mut a);
    find(&mut a, "golf");
    let frames = run_like_the_runtime(&mut a);
    let last = frames.last().unwrap();
    let rows: Vec<String> =
        (0..last.height() - 1).map(|y| row_text(last, y)).collect();
    // Its table shows from the column after which golf's shows whole; the
    // other stays.
    let y = row_with(&rows, "golf");
    assert!(
        rows[y].starts_with("│ delta │ echo │ foxtrot │ golf │"),
        "{rows:#?}"
    );
    assert!(rows[row_with(&rows, "│ one │")].starts_with("│ one │ two │"));
    // Lit once it stands still; dark for a moment while it flashes where it
    // landed, its four cells and no other.
    let chars: Vec<char> = rows[y].chars().collect();
    let at = (chars.windows(4).position(|w| w == ['g', 'o', 'l', 'f']))
        .unwrap() as u16;
    let cells: Vec<u16> = (at..at + 4).collect();
    let y = y as u16;
    assert!(cells.iter().all(|&x| reversed(last, x, y)));
    let dark = frames
        .iter()
        .filter(|f| row_text(f, y) == rows[usize::from(y)])
        .find(|f| cells.iter().all(|&x| !reversed(f, x, y)))
        .expect("the hit flashed");
    let lit_elsewhere = (0..dark.height() - 1)
        .flat_map(|row| (0..dark.width()).map(move |col| (col, row)))
        .any(|(col, row)| reversed(dark, col, row));
    assert!(!lit_elsewhere, "only the hit's cells change");
}

#[test]
fn w_shows_the_tables_at_their_widest_and_back() {
    let dir = Dir::new("html-tables-widest");
    let page = dir.file(
        "shells.html",
        b"<!doctype html><table><tr><th>Shell<th>Line
          <tr><td>bash<td>export PAGER=few in your bashrc file</table>",
    );
    let mut a = showing(&page, &[], (40, 10), &mut Vec::new());
    // Fitted: the long cell wraps in the window.
    let fitted = text_rows(&mut a);
    let y = row_with(&fitted, "bash");
    assert!(!fitted[y].contains("file"), "{fitted:#?}");
    assert!(fitted[y + 1].contains("file"), "{fitted:#?}");
    // At their widest: each cell's line whole, the table going on past the
    // window.
    press(&mut a, "w");
    assert_eq!(a.message(), Some("Table cells at their widest"));
    let widest = text_rows(&mut a);
    assert!(
        widest[y].ends_with("│ export PAGER=few in your bashr"),
        "{widest:#?}"
    );
    assert!(widest[y + 1].starts_with('└'), "{widest:#?}");
    // Panned to the long cell, then into it: its end and the table's right
    // edge show.
    press(&mut a, "ll");
    let panned = text_rows(&mut a);
    assert!(panned[y].ends_with("in your bashrc file │"), "{panned:#?}");
    press(&mut a, "hh");
    assert_eq!(text_rows(&mut a), widest);
    press(&mut a, "w");
    assert_eq!(a.message(), Some("Table cells fitted to the window"));
    assert_eq!(text_rows(&mut a), fitted);

    // Help says what the keys do here.
    let mut a = showing(&page, &[], (120, 60), &mut Vec::new());
    press(&mut a, "?");
    let help = text_rows(&mut a).join("\n");
    for said in [
        "Scroll tables left column by column",
        "Scroll tables right column by column",
        "Show table cells at their widest or fitted",
    ] {
        assert!(help.contains(said), "{said}: {help}");
    }
}
