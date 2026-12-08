//! Tables: a CSV or TSV file shown as one, its header pinned above its rows,
//! its columns as wide as the cells drawn need, its rows as tall as their
//! tallest cell, long cells cut or wrapped, its rows counted and told of.

use std::path::{Path, PathBuf};

use few_doc::table::TableColumns;
use ratatui_core::style::Color;

use super::colours::{Dir, options};
use super::stdin::{Piped, info, plain_opts, rows, run};
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// A table among few-fmt-csv's fixtures.
pub(super) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-csv/tests/fixtures")
        .join(name)
}

/// The view of the file at `path` as `opts` open it, its records walked.
pub(super) fn view_of(path: &Path, opts: &Options) -> FileView {
    let origin = FileOrigin::new(path.to_owned())
        .with_highlighting(Highlighting::of(opts));
    let stamp = origin.stamp();
    let doc = origin.open().unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let mut view = FileView::new(name, Arc::clone(&doc))
        .with_origin(Arc::new(origin), stamp);
    view.counter = doc.start_background(Arc::new(|_| {}));
    view
}

/// An app showing the file at `path` as `args` say (unanimated, without a
/// scrollbar) in a window of `size`.
pub(super) fn showing(path: &Path, args: &[&str], (w, h): (u16, u16)) -> App {
    let opts = options(args);
    App::new(vec![view_of(path, &opts)], opts, (w, h))
}

/// The first `n` rows of a frame of `a`, trailing blanks cut.
pub(super) fn screen(a: &mut App, n: usize) -> Vec<String> {
    rows(a)[..n].to_vec()
}

/// The table's columns, shared by its rows.
pub(super) fn columns(a: &App) -> Arc<TableColumns> {
    Arc::clone(a.files[a.current].doc.sheet().unwrap().columns())
}

pub(super) fn fg(f: &Frame, x: u16, y: u16) -> Color {
    f.buf.cell((x, y)).unwrap().fg
}

/// A table of columns `a` to `j` and records 1 to `n`, each cell its column's
/// letter then its record's number in four digits (`c0007`), but for the
/// cells `special` gives as (record, column, text).
fn lettered(n: usize, special: &[(usize, usize, &str)]) -> Vec<u8> {
    let letters = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
    let mut text = letters.join(",");
    text.push('\n');
    for record in 1..=n {
        let cells: Vec<String> = (letters.iter().enumerate())
            .map(|(column, letter)| {
                special
                    .iter()
                    .find(|(r, c, _)| (*r, *c) == (record, column))
                    .map_or_else(
                        || format!("{letter}{record:04}"),
                        |s| s.2.to_owned(),
                    )
            })
            .collect();
        text.push_str(&cells.join(","));
        text.push('\n');
    }
    text.into_bytes()
}

/// The header and the first row on screen.
fn header_and_top(a: &mut App) -> [String; 2] {
    let mut shown = rows(a);
    [std::mem::take(&mut shown[0]), std::mem::take(&mut shown[2])]
}

/// Searches for `pattern` as `/` does, its first hit brought in as the
/// runtime brings it.
pub(super) fn find(a: &mut App, pattern: &str) {
    let mut out = press(a, &format!("/{pattern}"));
    out.extend(feed(a, [enter()]));
    run(a, out);
}

/// The current file's sideways scroll, which a table never uses.
fn hscroll(a: &App) -> u32 {
    a.files[a.current].hscroll
}

// ---- guesses, following, reloading and standard input ----

/// A table of `n` records under `id,note`, each with a note on two lines
/// (`0007,"first 0007` then `second 0007"`, 30 bytes).
fn notes(n: usize) -> Vec<u8> {
    let mut bytes = b"id,note\n".to_vec();
    for i in 1..=n {
        bytes.extend(
            format!("{i:04},\"first {i:04}\nsecond {i:04}\"\n").bytes(),
        );
    }
    bytes
}

/// The table in `store` (see [`notes`]), whose rows past where the walk got
/// are found by a guess every KiB: the first line start at or after each
/// multiple of 1024, taken to lie outside quotes. Nothing is walked yet. The
/// app shows it as `args` say at 60×10, unanimated, without a scrollbar.
fn guessed_over(
    store: Arc<MemStore>,
    args: &[&str],
) -> (App, Arc<dyn Document>) {
    let (view, doc) = guessed_view(store);
    (App::new(vec![view], options(args), (60, 10)), doc)
}

/// The view of [`guessed_over`]'s table, and its document.
fn guessed_view(store: Arc<MemStore>) -> (FileView, Arc<dyn Document>) {
    let doc = few_fmt_csv::CsvDocument::open(
        store,
        Path::new("notes.csv"),
        few_fmt_csv::NameHint::Csv,
        few_fmt_csv::CsvSettings::default(),
    )
    .unwrap()
    .with_stride(1024);
    let doc: Arc<dyn Document> = Arc::new(doc);
    let view = FileView::new("notes.csv".to_owned(), Arc::clone(&doc));
    (view, doc)
}

/// [`notes`] of `n` records, shown as [`guessed_over`] says.
fn guessed(n: usize) -> (App, Arc<dyn Document>) {
    guessed_over(Arc::new(MemStore::new(notes(n))), &[])
}

/// Walks `doc` through its records without telling the app.
fn walk_quietly(doc: &dyn Document) {
    let walking = doc.start_background(Arc::new(|_| {})).unwrap();
    assert!(walking.is_finished(), "a small table is walked at once");
}

/// What the walk of all of `a`'s current file tells.
fn walked_to_the_end(a: &App) -> AppEvent {
    let len = a.files[a.current].doc.len_bytes();
    AppEvent::Indexed {
        file: a.current,
        upto: len,
        total: len,
    }
}

#[test]
fn a_hit_in_a_column_off_screen_scrolls_to_it() {
    let dir = Dir::new("table-hit-column");
    let words = [
        (12, 8, "needle"),
        (20, 1, "bee"),
        (25, 4, "cat"),
        (28, 6, "elk"),
        (40, 9, "j"),
        // Past the records the columns start from: column g widens when it
        // shows.
        (1050, 6, "g-much-wider"),
        (1050, 8, "far"),
    ];
    let path = dir.file("letters.csv", &lettered(1100, &words));
    let mut a = showing(&path, &[], (36, 10));
    // (keys first, the pattern, the record on top, the header and the row on
    // screen)
    for (keys, pattern, record, header, row) in [
        // Off to the right: as many columns before it as fit.
        (
            "",
            "needle",
            12,
            "f     │ g     │ h     │ i      │ j",
            "f0012 │ g0012 │ h0012 │ needle │ j00",
        ),
        // Off to the left.
        (
            "",
            "bee",
            20,
            "a     │ b     │ c     │ d     │ e",
            "a0020 │ bee   │ c0020 │ d0020 │ e002",
        ),
        // Shown whole: the view stays, though e would show with b before it.
        (
            "2l",
            "cat",
            25,
            "c     │ d     │ e     │ f     │ g",
            "c0025 │ d0025 │ cat   │ f0025 │ g002",
        ),
        // Shown in part.
        (
            "",
            "elk",
            28,
            "d     │ e     │ f     │ g     │ h",
            "d0028 │ e0028 │ f0028 │ elk   │ h002",
        ),
        // The header names a column `j` too, but a hit lands on a row.
        (
            "",
            "^j$",
            40,
            "g     │ h     │ i      │ j",
            "g0040 │ h0040 │ i0040  │ j",
        ),
    ] {
        press(&mut a, keys);
        find(&mut a, pattern);
        assert_eq!(top_line(&a), record, "{pattern}");
        assert_eq!(header_and_top(&mut a), [header, row], "{pattern}");
    }
    // Both `j`s are lit.
    let f = frame(&mut a);
    assert!(reversed(&f, 25, 0) && reversed(&f, 25, 2));
    // A hit whose row widens a column before it: it shows whole in the widths
    // it is drawn in.
    press(&mut a, "9h");
    find(&mut a, "far");
    assert_eq!(top_line(&a), 1050);
    assert_eq!(
        header_and_top(&mut a),
        [
            "g            │ h     │ i      │ j",
            "g-much-wider │ h1050 │ far    │ j105",
        ]
    );
    assert_eq!(hscroll(&a), 0);
}

#[test]
fn a_jump_shows_guessed_rows_then_the_true_ones_once_walked() {
    let (mut a, doc) = guessed(1000);
    // A tenth of the way: record 101 on top, the first to start past a tenth
    // of the bytes (record 100 starts just before it). Record 103 runs across
    // the guess at 3072, made at its second line, so it shows cut there, and
    // its second line as a row of its own, in the columns as wide as the
    // first rows made them: what it holds is cut too.
    press(&mut a, "10%");
    let header = ["  id │ note", "─────┼────────────"];
    let mut want = header.to_vec();
    want.extend([
        "0101 │ first 0101…",
        "0102 │ first 0102…",
        "0103 │ first 0103",
        "sec… │ ·",
        "0104 │ first 0104…",
        "0105 │ first 0105…",
        "0106 │ first 0106…",
    ]);
    assert_eq!(screen(&mut a, 9), want);
    assert!(
        status(&mut a).contains("…–…/…"),
        "guessed rows have no numbers"
    );
    // The second line on top, and marked.
    press(&mut a, "3j");
    assert_eq!(screen(&mut a, 3)[2], "sec… │ ·");
    press(&mut a, "ma");
    assert_eq!(screen(&mut a, 3)[2], "⚑a sec… │ ·");

    // The walk goes past them; a frame drawn before its word comes reads the
    // rows it passed as they are, from where they were guessed to start, the
    // second line still on top.
    walk_quietly(&*doc);
    assert_eq!(screen(&mut a, 3)[2], "⚑a sec… │ ·");
    // Its word comes: the record holding the top row is on top, whole, and so
    // is the mark. The guess widened nothing: the columns are as wide as the
    // records need.
    let walked = walked_to_the_end(&a);
    feed(&mut a, [walked]);
    let mut want = vec![
        "     id │ note".to_owned(),
        "   ─────┼────────────".to_owned(),
        "⚑a 0103 │ first 0103…".to_owned(),
    ];
    want.extend((104..=109).map(|i| format!("   {i:04} │ first {i:04}…")));
    assert_eq!(screen(&mut a, 9), want);
    let s = status(&mut a);
    assert!(s.contains(" 103–109/1000 "), "the rows are numbered: {s:?}");
    press(&mut a, "G'a");
    assert_eq!(screen(&mut a, 3)[2], "⚑a 0103 │ first 0103…");

    // Jumped away from the second line, to the first rows, found for sure:
    // the place to go back to moves to the record's start too once the walk
    // says it went past.
    let (mut a, doc) = guessed(1000);
    press(&mut a, "10%");
    frame(&mut a);
    press(&mut a, "3j");
    frame(&mut a);
    press(&mut a, "g");
    assert_eq!(screen(&mut a, 3)[2], "0001 │ first 0001…");
    walk_quietly(&*doc);
    let walked = walked_to_the_end(&a);
    feed(&mut a, [walked]);
    press(&mut a, "''");
    assert_eq!(screen(&mut a, 3)[2], "0103 │ first 0103…");

    // The walk went past the second line on top, and before its word came a
    // frame laid every row out again (in columns decided anew), now from rows
    // found for sure: the word still puts the record on top.
    let (mut a, doc) = guessed(1000);
    press(&mut a, "10%3j");
    assert_eq!(screen(&mut a, 3)[2], "sec… │ ·");
    walk_quietly(&*doc);
    columns(&a).restart(vec![1, 1], vec![true, false]);
    assert_eq!(screen(&mut a, 3)[2], "second 0103\" │ ·");
    let walked = walked_to_the_end(&a);
    feed(&mut a, [walked]);
    assert_eq!(screen(&mut a, 3)[2], "        0103 │ first 0103…");
}

/// `fruit` records `id,fruit,qty` from `from` to `to`, `N,fruitN,N mod 10`.
fn fruit(from: usize, to: usize) -> Vec<u8> {
    (from..=to)
        .flat_map(|i| format!("{i},fruit{i},{}\n", i % 10).into_bytes())
        .collect()
}

#[test]
fn piped_csv_becomes_a_table_once_three_records_came() {
    // Three records in the first read: a table at once, its rows so far.
    let mut p = Piped::new(plain_opts(), 40, 10);
    let mut first = b"id,fruit,qty\n".to_vec();
    first.extend(fruit(1, 2));
    p.write(&first);
    let header = ["id │ fruit  │ qty", "───┼────────┼────"];
    let mut want = header.to_vec();
    want.extend([" 1 │ fruit1 │   1", " 2 │ fruit2 │   2", ""]);
    assert_eq!(screen(&mut p.app, 5), want);
    let s = status(&mut p.app);
    assert!(s.contains(" 1–2/… ") && !s.contains('%'), "{s:?}");
    assert_eq!(info(&mut p.app, "Format").as_deref(), Some("CSV"));
    assert_eq!(info(&mut p.app, "Rows").as_deref(), Some("2 so far"));
    assert_eq!(info(&mut p.app, "Size").as_deref(), Some("35 bytes so far"));
    // More, then the end.
    p.write(&fruit(3, 3));
    p.end(None);
    want.insert(4, " 3 │ fruit3 │   3");
    assert_eq!(screen(&mut p.app, 6), want);
    let s = status(&mut p.app);
    assert!(s.contains(" 1–3/3   100% "), "{s:?}");
    assert_eq!(info(&mut p.app, "Rows").as_deref(), Some("3"));

    // Two records at first: text. The look once all of it came finds a table,
    // and the row the reader has on top, and the mark on it, stay.
    let mut p = Piped::new(plain_opts(), 40, 10);
    let mut first = b"id,fruit,qty\n".to_vec();
    first.extend(fruit(1, 1));
    p.write(&first);
    p.write(&fruit(2, 40));
    press(&mut p.app, "21gma");
    assert_eq!(
        screen(&mut p.app, 2),
        ["⚑a 20,fruit20,0", "   21,fruit21,1"]
    );
    p.end(None);
    assert_eq!(info(&mut p.app, "Format").as_deref(), Some("CSV"));
    let marked = [
        "   id │ fruit   │ qty",
        "   ───┼─────────┼────",
        "⚑a 20 │ fruit20 │   0",
        "   21 │ fruit21 │   1",
    ];
    assert_eq!(screen(&mut p.app, 4), marked);
    press(&mut p.app, "g'a");
    assert_eq!(screen(&mut p.app, 4), marked);
}
