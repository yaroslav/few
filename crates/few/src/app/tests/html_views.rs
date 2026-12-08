//! A page and its source: `v` (`s` in the less preset) shows a page's preview
//! and its source each from where the other was, through the lines the
//! preview's blocks come from. Each view keeps its own marks, `e` in the
//! preview opens the editor at the source line of the row read, and a page
//! written anew keeps the place read through those lines.

use std::path::Path;

use proptest::prelude::*;

use super::colours::{Dir, options};
use super::stdin::run;
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// The page at `path` as few opens a file named on the command line, at
/// `size`, its start commands run (and what they ask for).
fn showing(path: &Path, size: (u16, u16)) -> App {
    let opts = options(&[]);
    let origin = FileOrigin::new(path.to_owned())
        .with_highlighting(Highlighting::of(&opts));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let view = FileView::open(name, Arc::new(origin)).unwrap();
    let mut a = App::new(vec![view], opts, size);
    let mut out = Vec::new();
    a.start_commands(&mut out);
    out.push(Command::RestartIndexing { file: 0 });
    run(&mut a, out);
    a
}

/// Presses `keys` and does what the runtime would of what they ask for
/// (counts, searches).
fn press_run(a: &mut App, keys: &str) -> Vec<Command> {
    let out = press(a, keys);
    run(a, out)
}

/// A page whose paragraph N (from 1) runs over `heights[N - 1]` lines of its
/// source, each line a word, after a doctype on line 1.
fn of_heights(heights: &[usize]) -> String {
    let mut html = String::from("<!doctype html>\n");
    for (i, &height) in heights.iter().enumerate() {
        let words: Vec<String> =
            (0..height).map(|k| format!("w{}x{k}", i + 1)).collect();
        html.push_str(&format!("<p>{}</p>\n", words.join("\n")));
    }
    html
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// From a paragraph on top of the preview, the source shows from the line
    /// it starts on (from its start, for the first); from a line on top of
    /// the source, the preview shows from the paragraph that line belongs to
    /// (the first, for the doctype's). Nothing near the end, where a screen
    /// can't start everywhere.
    #[test]
    fn a_block_and_the_source_line_it_came_from_show_from_each_other(
        heights in proptest::collection::vec(1..=3usize, 14..30),
        paragraph in any::<prop::sample::Index>(),
        line in any::<prop::sample::Index>(),
    ) {
        let dir = Dir::new("html-views-places");
        let page = dir.file("words.html", of_heights(&heights).as_bytes());
        // Where each paragraph starts in the source, and the lines there are.
        let starts: Vec<usize> = heights
            .iter()
            .scan(2, |next, &height| {
                let start = *next;
                *next += height;
                Some(start)
            })
            .collect();
        let lines = 1 + heights.iter().sum::<usize>();
        let rows = 9;
        let mut a = showing(&page, (60, 10));
        // A paragraph is a row and a blank one after it, a source line a row:
        // a screen starts where it leaves no blank rows below the end.
        let count = heights.len();
        let tops_the_preview = |n: usize| 2 * (count - n) + 1 >= rows;
        let tops_the_source = |line: usize| lines - line + 1 >= rows;
        let holding = |line: usize| {
            starts
                .iter()
                .rposition(|&start| start <= line)
                .map_or(1, |i| i + 1)
        };
        let paragraphs: Vec<usize> = (1..=count)
            .filter(|&n| {
                tops_the_preview(n) && tops_the_source(starts[n - 1])
            })
            .collect();
        let n = paragraphs[paragraph.index(paragraphs.len())];
        press_run(&mut a, &format!("{n}g"));
        prop_assert_eq!(top_line(&a), n as u64);
        press_run(&mut a, "v");
        // From the preview's start, the source's.
        let want = if n == 1 { 1 } else { starts[n - 1] };
        prop_assert_eq!(top_line(&a), want as u64, "paragraph {}", n);
        press_run(&mut a, "v");
        prop_assert_eq!(top_line(&a), n as u64, "paragraph {} again", n);

        let source_lines: Vec<usize> = (2..=lines)
            .filter(|&l| tops_the_source(l) && tops_the_preview(holding(l)))
            .collect();
        let l = source_lines[line.index(source_lines.len())];
        press_run(&mut a, "v");
        press_run(&mut a, &format!("{l}g"));
        prop_assert_eq!(top_line(&a), l as u64);
        press_run(&mut a, "v");
        prop_assert_eq!(top_line(&a), holding(l) as u64, "line {}", l);
    }
}
