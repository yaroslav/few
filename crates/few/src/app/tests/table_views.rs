//! A table and its text: `v` (`s` in the less preset) shows a CSV or TSV
//! file's text, its source, and the table again, each time from the record
//! the view left had on top. Each view keeps its own marks and its place
//! before a jump, `e` in a table opens the editor at the line the record on
//! top starts on, and a table piped in has no other view.

use std::path::Path;

use proptest::prelude::*;

use super::colours::{Dir, options};
use super::stdin::{info, run};
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// The file at `path` as few opens it with `opts`, its other view beside
/// it.
fn view_of(path: &Path, opts: &Options) -> FileView {
    let origin = FileOrigin::new(path.to_owned())
        .with_highlighting(Highlighting::of(opts));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    FileView::open(name, Arc::new(origin)).unwrap()
}

/// The file at `path` as `args` say (unanimated, without a scrollbar) at
/// `size`, its records walked, as the runtime has them walked when it starts.
fn showing(path: &Path, args: &[&str], size: (u16, u16)) -> App {
    let opts = options(args);
    let mut a = App::new(vec![view_of(path, &opts)], opts, size);
    run(&mut a, vec![Command::RestartIndexing { file: 0 }]);
    a
}

/// Presses `keys` and does what the runtime would of what they ask for
/// (counts, searches).
fn press_run(a: &mut App, keys: &str) -> Vec<Command> {
    let out = press(a, keys);
    run(a, out)
}

/// A table `id,cell` whose record N (from 1) runs over `heights[N - 1]`
/// lines, its cell `cN` then `.` on each further line.
fn of_heights(heights: &[usize]) -> Vec<u8> {
    let mut text = String::from("id,cell\n");
    for (i, &height) in heights.iter().enumerate() {
        let n = i + 1;
        if height == 1 {
            text.push_str(&format!("{n},c{n}\n"));
        } else {
            text.push_str(&format!(
                "{n},\"c{n}{}\"\n",
                "\n.".repeat(height - 1)
            ));
        }
    }
    text.into_bytes()
}

#[test]
fn the_text_is_coloured_by_the_tables_separator() {
    let dir = Dir::new("table-views-syntax");
    // A table split by `split`, whose second cells hold `other`, another
    // separator: a cell of the text, not a separator between two; a third
    // column, as a table known by its rows alone needs three with commas.
    let table = |split: char, other: char| {
        format!(
            "id{split}word{split}n\n1{split}a{other}b{split}x\n\
             2{split}c{other}d{split}y\n\
             3{split}e{other}f{split}z\n"
        )
    };
    // (the file, the options, the separator and the other, the table's
    // format, the text's syntax, the colour of the other in its first row in
    // the `ansi` theme: a cell's)
    type Row<'a> = (
        &'a str,
        &'a [&'a str],
        char,
        char,
        &'a str,
        &'a str,
        Option<Color>,
    );
    let rows: [Row; 6] = [
        (
            "commas.csv",
            &[],
            ',',
            ';',
            "CSV",
            "Comma Separated Values",
            Some(Color::Cyan),
        ),
        (
            "semicolons.csv",
            &[],
            ';',
            ',',
            "CSV",
            "Semi-Colon Separated Values",
            Some(Color::Cyan),
        ),
        // Its name says crontab to the syntaxes.
        (
            "tabs.tab",
            &[],
            '\t',
            ',',
            "TSV",
            "Tab Separated Values",
            Some(Color::Cyan),
        ),
        // Tables known by their rows alone.
        (
            "pipes.txt",
            &[],
            '|',
            ',',
            "CSV",
            "Pipe Separated Values",
            Some(Color::Cyan),
        ),
        // A separator no syntax splits on: plain.
        (
            "colons.csv",
            &["--csv-separator", ":"],
            ':',
            ',',
            "CSV",
            "plain text",
            Some(Color::Reset),
        ),
        // A language named for a file shown as a table: its text is in that
        // language.
        (
            "rust.csv",
            &["--format", "csv", "-l", "rust"],
            ',',
            ';',
            "CSV",
            "Rust",
            None,
        ),
    ];
    for (name, args, split, other, format, syntax, look) in rows {
        let path = dir.file(name, table(split, other).as_bytes());
        let mut a = showing(&path, args, (80, 10));
        assert_eq!(info(&mut a, "Format").as_deref(), Some(format), "{name}");
        press_run(&mut a, "v");
        assert_eq!(info(&mut a, "Syntax").as_deref(), Some(syntax), "{name}");
        assert_eq!(info(&mut a, "Format"), None, "{name}: no table");
        let f = frame(&mut a);
        assert!(row_text(&f, 0).starts_with("id"), "{name}");
        if let Some(look) = look {
            let x = row_text(&f, 1).find(other).unwrap();
            let x = u16::try_from(x).unwrap();
            assert_eq!(f.buf.cell((x, 1)).unwrap().fg, look, "{name}");
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// From a record on top of the table, the text shows from the line it
    /// starts on (from its start, for the first); from a line on top of the
    /// text, the table shows from the record holding it (the first, for the
    /// header's line). Nothing near the end, where a screen can't start
    /// everywhere.
    #[test]
    fn a_record_and_the_lines_it_takes_show_from_each_other(
        heights in proptest::collection::vec(1..=3usize, 12..30),
        record in any::<prop::sample::Index>(),
        line in any::<prop::sample::Index>(),
    ) {
        let dir = Dir::new("table-views-places");
        let path = dir.file("cells.csv", &of_heights(&heights));
        // Where each record starts, and the lines there are.
        let starts: Vec<usize> = heights
            .iter()
            .scan(2, |next, &height| {
                let start = *next;
                *next += height;
                Some(start)
            })
            .collect();
        let lines = 1 + heights.iter().sum::<usize>();
        // Eleven rows of text, nine of them the table's below its header and
        // rule; rows as tall as their records.
        let rows = 11;
        let mut a = showing(&path, &["--table-row-height", "100"], (30, 12));
        let whole_screens = starts
            .iter()
            .filter(|&&start| lines - start + 1 >= rows)
            .count();
        let n = record.index(whole_screens) + 1;
        press(&mut a, &format!("{n}g"));
        prop_assert_eq!(top_line(&a), n as u64);
        press_run(&mut a, "v");
        let want = if n == 1 { 1 } else { starts[n - 1] };
        prop_assert_eq!(top_line(&a), want as u64, "record {}", n);
        press_run(&mut a, "v");
        prop_assert_eq!(top_line(&a), n as u64, "record {} again", n);

        let l = line.index(lines - rows + 1) + 1;
        press_run(&mut a, "v");
        press(&mut a, &format!("{l}g"));
        prop_assert_eq!(top_line(&a), l as u64);
        press_run(&mut a, "v");
        let holding = starts
            .iter()
            .rposition(|&start| start <= l)
            .map_or(1, |i| i + 1);
        prop_assert_eq!(top_line(&a), holding as u64, "line {}", l);
    }
}
