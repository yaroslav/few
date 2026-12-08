//! A record's cells as a table shows them, and where each byte of the record
//! shows.
//!
//! A cell shows the text [`field_text`](csvwalker::field_text) gives: a
//! quoted cell without its quotes and with each `""` as one `"`. A line feed
//! in it starts a new line of the cell, and a CR right before one shows
//! nothing; any other control byte, and any byte that isn't UTF-8, shows as
//! plain text shows it, as a marker. A byte-order mark before the first
//! record shows nothing. A row's display text is its cells' texts one after
//! another, separators left out.

use std::sync::Arc;

use csvwalker::scan::{Unquoted, unquote};
use csvwalker::{Separator, fields};
use few_doc::DisplayWalk;
use few_doc::table::{TableColumns, TableRow};
use few_fmt_text::{MARKER_STYLE, walk_bytes};
use memchr::memchr;
use ratatui_core::style::Style;

use crate::looks::CsvLooks;

/// What a walk through a record's cells is told, in order.
pub(crate) trait Cells {
    /// The next `bytes` of the record show as `shown`, a marker when
    /// `marker`; `shown` is empty for bytes that show nothing (a quote, a
    /// separator, a byte-order mark, a CR right before a line feed). False
    /// stops the walk.
    fn piece(&mut self, bytes: &[u8], shown: &str, marker: bool) -> bool;

    /// The cell ends. False stops the walk.
    fn cell_end(&mut self) -> bool;
}

/// Walks the cells of `record` (its bytes, with or without its line end; the
/// first `bom` of them a byte-order mark), split by `separator`, telling
/// `cells` each piece and each cell's end. A record has one cell at least.
pub(crate) fn walk_cells(
    record: &[u8],
    bom: usize,
    separator: Separator,
    cells: &mut impl Cells,
) {
    if bom > 0 && !cells.piece(&record[..bom], "", false) {
        return;
    }
    let body = &record[bom..];
    for f in fields(body, separator) {
        let (start, end) = (f.start as usize, f.end as usize);
        if start > 0 && !cells.piece(&body[start - 1..start], "", false) {
            return;
        }
        if !walk_cell(&body[start..end], f.quoted, cells) || !cells.cell_end()
        {
            return;
        }
    }
}

/// Walks one cell's bytes (as [`fields`] gives them, `quoted` when it starts
/// with a quote), its quotes included, telling `cells` each piece; false once
/// told to stop. The quotes come off as [`field_text`](csvwalker::field_text)
/// takes them off.
pub(crate) fn walk_cell(
    bytes: &[u8],
    quoted: bool,
    cells: &mut impl Cells,
) -> bool {
    unquote(bytes, quoted, |piece, what| match what {
        Unquoted::Text => text(piece, cells),
        Unquoted::DoubledQuote => cells.piece(piece, "\"", false),
        Unquoted::Enclosing => cells.piece(piece, "", false),
    })
}

/// Walks text of a cell, a line at a time; false once told to stop.
fn text(mut bytes: &[u8], cells: &mut impl Cells) -> bool {
    loop {
        let (line, feed) = match memchr(b'\n', bytes) {
            Some(at) => (&bytes[..at], true),
            None => (bytes, false),
        };
        let shown = match line.strip_suffix(b"\r") {
            Some(before) if feed => before,
            _ => line,
        };
        if !plain(shown, cells) {
            return false;
        }
        if shown.len() < line.len()
            && !cells.piece(&line[shown.len()..], "", false)
        {
            return false;
        }
        if !feed {
            return true;
        }
        if !cells.piece(&bytes[line.len()..=line.len()], "\n", false) {
            return false;
        }
        bytes = &bytes[line.len() + 1..];
    }
}

/// Walks text without line feeds as plain text shows it; false once told to
/// stop.
fn plain(bytes: &[u8], cells: &mut impl Cells) -> bool {
    let mut going = true;
    walk_bytes(bytes, |shown, marker, bytes| {
        going = going && cells.piece(bytes, shown, marker);
    });
    going
}

/// The row `record` (its bytes as [`walk_cells`] takes them) makes in the
/// table of `columns`: its cells' text, markers in plain text's marker style,
/// and a cell of text alone in the look `looks` give what it holds.
pub(crate) fn row_of(
    record: &[u8],
    bom: usize,
    separator: Separator,
    columns: &Arc<TableColumns>,
    looks: &CsvLooks,
) -> TableRow {
    struct Row<'a> {
        row: &'a mut TableRow,
        looks: &'a CsvLooks,
        /// The cell's text so far, while it shows no marker: it takes its
        /// look once it ends.
        cell: String,
        /// The cell has shown a marker: its text went in as it came.
        marked: bool,
    }
    impl Cells for Row<'_> {
        fn piece(&mut self, _: &[u8], shown: &str, marker: bool) -> bool {
            if !self.marked && !marker {
                self.cell.push_str(shown);
                return true;
            }
            if !self.marked {
                self.row.push(&self.cell, Style::new());
                self.marked = true;
            }
            self.row.push(
                shown,
                if marker { MARKER_STYLE } else { Style::new() },
            );
            true
        }
        fn cell_end(&mut self) -> bool {
            if !self.marked {
                let look = self.looks.of(&self.cell).unwrap_or_default();
                self.row.push(&self.cell, look);
            }
            self.cell.clear();
            self.marked = false;
            self.row.end_cell();
            true
        }
    }
    let mut row = TableRow::new(Arc::clone(columns));
    let mut cells = Row {
        row: &mut row,
        looks,
        cell: String::new(),
        marked: false,
    };
    walk_cells(record, bom, separator, &mut cells);
    row
}

/// A record's bytes and the display text of its cells, in buffers kept from
/// record to record so a search through many allocates nothing for each.
#[derive(Default)]
pub(crate) struct CellText {
    /// The record's bytes, as [`walk_cells`] takes them.
    pub(crate) bytes: Vec<u8>,
    /// Its cells' text, one after another.
    pub(crate) text: String,
    /// Where each cell ends in `text`.
    pub(crate) ends: Vec<u32>,
}

impl CellText {
    /// Makes `text` and `ends` the cells of the record in `bytes`.
    pub(crate) fn take_in(&mut self, bom: usize, separator: Separator) {
        struct Text<'a> {
            text: &'a mut String,
            ends: &'a mut Vec<u32>,
        }
        impl Cells for Text<'_> {
            fn piece(&mut self, _: &[u8], shown: &str, _: bool) -> bool {
                self.text.push_str(shown);
                true
            }
            fn cell_end(&mut self) -> bool {
                self.ends.push(self.text.len() as u32);
                true
            }
        }
        self.text.clear();
        self.ends.clear();
        let mut text = Text {
            text: &mut self.text,
            ends: &mut self.ends,
        };
        walk_cells(&self.bytes, bom, separator, &mut text);
    }
}

/// Walks `record`'s bytes (as [`walk_cells`] takes them) and its row's
/// display text together, as
/// [`Styler::walk_display`](few_doc::Styler::walk_display) walks a line:
/// calls `each(bytes, shown)` at each place where the record's first `bytes`
/// bytes show as the first `shown` bytes of the text, in order, until `each`
/// returns false. A separator, a quote and a byte-order mark show nothing, so
/// the bytes go on there and the text does not; `""` is one piece showing
/// `"`, and a marker one piece too; the end of a cell's last piece is a
/// place, and so is the end of the separator after it. The walk ends where
/// the record's text does, before its line end.
pub(crate) fn walk_fields(
    record: &[u8],
    bom: usize,
    separator: Separator,
    each: &mut dyn FnMut(usize, usize) -> bool,
) {
    struct Places<'a>(DisplayWalk<'a>);
    impl Cells for Places<'_> {
        fn piece(&mut self, bytes: &[u8], shown: &str, _: bool) -> bool {
            self.0.piece(bytes, shown)
        }
        fn cell_end(&mut self) -> bool {
            true
        }
    }
    walk_cells(record, bom, separator, &mut Places(DisplayWalk::new(each)));
}
