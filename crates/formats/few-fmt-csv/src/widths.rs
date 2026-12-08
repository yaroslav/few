//! How wide a table's columns start: as wide as the cells of its first rows
//! show.

use csvwalker::Dialect;
use csvwalker::shape::first_rows_with;
use few_doc::cell_width;

use crate::cells::{Cells, walk_cell};

/// How far apart the tab stops in a cell are when its width is measured: the
/// layout's own unless the viewer is told otherwise. Widths only grow, so
/// with closer stops a column with tabs starts a little wide.
const TAB_STOPS: usize = 8;

/// The columns of the table whose file starts with `head`, as its first rows
/// show them (see [`first_rows`](csvwalker::shape::first_rows), whose
/// `at_end` this takes): each column's width and whether it holds numbers,
/// which align right.
///
/// A column is as wide as its widest cell over the first rows, header
/// included, in character cells, as a row shows it: a control byte or a byte
/// that isn't UTF-8 as its marker, a tab to the next multiple of 8 from the
/// cell's left, a cell over several lines as wide as its widest line; at
/// least 1.
pub(crate) fn first_columns(
    head: &[u8],
    dialect: &Dialect,
    at_end: bool,
) -> (Vec<u16>, Vec<bool>) {
    let mut widths: Vec<usize> = Vec::new();
    let shape =
        first_rows_with(head, *dialect, at_end, |column, record, f| {
            if column >= widths.len() {
                widths.resize(column + 1, 0);
            }
            let cell = &record[f.start as usize..f.end as usize];
            widths[column] = widths[column].max(widest_line(cell, f.quoted));
        });
    let widths = widths
        .iter()
        .map(|&width| u16::try_from(width.max(1)).unwrap_or(u16::MAX))
        .collect();
    (widths, shape.numeric)
}

/// The width of the widest line of the cell `bytes` (`quoted` when it starts
/// with a quote) as a row shows it, in character cells.
fn widest_line(bytes: &[u8], quoted: bool) -> usize {
    /// The line being measured, and the widest so far.
    struct Width {
        line: usize,
        widest: usize,
    }
    impl Cells for Width {
        fn piece(&mut self, _: &[u8], shown: &str, _: bool) -> bool {
            if shown == "\n" {
                self.line = 0;
                return true;
            }
            for (i, part) in shown.split('\t').enumerate() {
                if i > 0 {
                    self.line = (self.line / TAB_STOPS + 1) * TAB_STOPS;
                }
                self.line += cell_width(part);
            }
            self.widest = self.widest.max(self.line);
            true
        }
        fn cell_end(&mut self) -> bool {
            true
        }
    }
    let mut width = Width { line: 0, widest: 0 };
    walk_cell(bytes, quoted, &mut width);
    width.widest
}
