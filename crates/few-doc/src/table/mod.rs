//! Tables: rows of cells laid out in columns shared by the whole table.
//!
//! - A [`TableRow`] is one row: its cells' display text one after another
//!   and where each cell ends. It is a block of its own
//!   ([`Block::TableRow`](crate::Block::TableRow)).
//! - [`TableColumns`] are the table's columns, shared by its rows: widths
//!   that only grow, up to a cap, which columns align right, and whether
//!   the rows are ruled.
//! - [`TableRow::layout`] lays a row out as tall as its tallest cell, up to
//!   a cap ([`TableOpts`](crate::TableOpts)): each cell is cut with `…` or
//!   wrapped within its column, and a ruled row has a dotted rule under its
//!   cells. The [`RowLayout`] rides in the row's [`Layout`](crate::Layout),
//!   so a row of several screen rows scrolls as a wrapped line does.
//! - [`TableRow::glyphs`] says what lands where on a screen row, for the
//!   columns a frame shows ([`ColumnView`]), scrolled by whole columns: an
//!   empty cell shows a `·`, which is no text of the row.
//! - [`cell_matches`] finds a search's matches cell by cell, and a
//!   [`LayoutCache`](crate::LayoutCache) that looks for links finds a row's
//!   cell by cell too, so neither runs from one cell into the next.
//! - A document that is one table answers
//!   [`Document::sheet`](crate::Document::sheet) with a [`Sheet`].
//!
//! A framed table (a page's: HTML, markdown) is known whole before it is
//! drawn. Its [`Grid`] places cells spanning columns and rows, measures
//! each column over all its cells and solves their widths for the text it
//! shows in; its rows ([`TableRow::framed`]) lay out in those widths and
//! draw with a border round them, the lines between cells meeting at
//! junctions ([`TableRow::framed_glyphs`]), scrolled by whole columns and
//! into a column wider than the text ([`ColumnView::into`]). CSV's tables
//! never have one.

mod columns;
mod framed;
mod glyphs;
mod grid;
mod layout;
mod links;
mod matches;

use std::ops::Range;
use std::sync::Arc;

use ratatui_core::style::Style;

use crate::ids::{BlockId, LineNumber};
use crate::styled::StyledLine;

pub use columns::TableColumns;
pub use glyphs::{COLUMN_GAP, CellPart, ColumnView, TableGlyph};
pub use grid::{
    CellAlign, CellKind, CellNeed, Grid, GridBuilder, GridCell, MAX_COLUMNS,
    MAX_DOWN, MAX_SLOTS, NewCell, Solved, measure_cell,
};
pub use layout::{CellLine, RowLayout};
pub use matches::cell_matches;
// csvwalker's reading, which a CSV file's header is told by: one reading for
// every table.
pub use csvwalker::is_number;

/// Which row of a framed table a [`TableRow`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramedRow {
    /// The border above its rows, `┌─┬─┐`: no cells.
    Top,
    /// Row `n` of its [`Grid`], from 0: its cells, pushed in the order the
    /// grid placed them.
    Cells(u32),
    /// The border below its rows, `└─┴─┘`: no cells.
    Bottom,
}

/// One row of a table: its cells' display text one after another (styled),
/// where each cell ends, and the columns it is laid out in.
#[derive(Clone, Debug)]
pub struct TableRow {
    line: StyledLine,
    /// Where each cell ends in the text, the last one taking text still.
    ends: Vec<u32>,
    /// Whether text pushed goes on the last cell.
    open: bool,
    columns: Arc<TableColumns>,
    /// Which row of a framed table it is; `None` for any other table's.
    part: Option<FramedRow>,
    header: bool,
    cut: bool,
    guess: bool,
}

impl TableRow {
    /// An empty row of the table whose columns are `columns`.
    #[must_use]
    pub fn new(columns: Arc<TableColumns>) -> TableRow {
        TableRow {
            line: StyledLine::default(),
            ends: Vec::new(),
            open: false,
            columns,
            part: None,
            header: false,
            cut: false,
            guess: false,
        }
    }

    /// An empty row of the framed table whose columns are `columns`
    /// ([`TableColumns::framed`]), as `part` of it: a row of its grid names
    /// the columns when it is one of the grid's header rows.
    #[must_use]
    pub fn framed(columns: Arc<TableColumns>, part: FramedRow) -> TableRow {
        let header = match (part, columns.grid()) {
            (FramedRow::Cells(row), Some(grid)) => {
                (row as usize) < grid.header_rows()
            }
            _ => false,
        };
        TableRow {
            part: Some(part),
            header,
            ..TableRow::new(columns)
        }
    }

    /// Which row of a framed table it is; `None` for any other table's.
    #[must_use]
    pub fn framed_row(&self) -> Option<FramedRow> {
        self.part
    }

    /// Appends `s` in `style` to the current cell; a `\n` in it starts a
    /// new line of the cell.
    pub fn push(&mut self, s: &str, style: Style) {
        if s.is_empty() {
            return;
        }
        self.line.push(s, style);
        self.pushed();
    }

    /// Appends `s` in `style` to the current cell as a link to `target`
    /// (see [`StyledLine::push_linked`]).
    pub fn push_linked(&mut self, s: &str, style: Style, target: &str) {
        if s.is_empty() {
            return;
        }
        self.line.push_linked(s, style, target);
        self.pushed();
    }

    /// The current cell runs to the text's end.
    fn pushed(&mut self) {
        let end = self.line.text().len() as u32;
        match self.ends.last_mut() {
            Some(last) if self.open => *last = end,
            _ => self.ends.push(end),
        }
        self.open = true;
    }

    /// Ends the current cell (an empty one when nothing was pushed since the
    /// last); text pushed after it goes in the next.
    pub fn end_cell(&mut self) {
        if !self.open {
            self.ends.push(self.line.text().len() as u32);
        }
        self.open = false;
    }

    /// Marks the row as the one naming the columns.
    pub fn set_header(&mut self, header: bool) {
        self.header = header;
    }

    /// Marks that the source row holds more than this one: its last cell
    /// ends with `…`.
    pub fn set_cut(&mut self, cut: bool) {
        self.cut = cut;
    }

    /// Marks the row as made from a guess about where it starts in its
    /// source, which a later look may correct.
    pub fn set_guess(&mut self, guess: bool) {
        self.guess = guess;
    }

    /// The cells' display text, one after another.
    #[must_use]
    pub fn text(&self) -> &str {
        self.line.text()
    }

    /// The cells' display text as one styled line, one cell after another:
    /// the [`text`](TableRow::text) with its styles, for drawing what a
    /// line would, such as its links.
    #[must_use]
    pub fn styled(&self) -> &StyledLine {
        &self.line
    }

    /// Where each cell ends in the text, in order: cell `i` runs from the
    /// end of the one before it (0 for the first).
    #[must_use]
    pub fn ends(&self) -> &[u32] {
        &self.ends
    }

    /// How many cells the row has; text pushed after the last
    /// [`end_cell`](TableRow::end_cell) makes one too.
    #[must_use]
    pub fn cells(&self) -> usize {
        self.ends.len()
    }

    /// The bytes of cell `i` in the text; empty past the last cell.
    #[must_use]
    pub fn cell(&self, i: usize) -> Range<u32> {
        let Some(&end) = self.ends.get(i) else {
            let len = self.line.text().len() as u32;
            return len..len;
        };
        let start = i.checked_sub(1).map_or(0, |before| self.ends[before]);
        start..end
    }

    /// The columns the row is laid out in.
    #[must_use]
    pub fn columns(&self) -> &Arc<TableColumns> {
        &self.columns
    }

    /// Whether the row names the columns.
    #[must_use]
    pub fn is_header(&self) -> bool {
        self.header
    }

    /// Whether its source row holds more than it.
    #[must_use]
    pub fn is_cut(&self) -> bool {
        self.cut
    }

    /// Whether it was made from a guess.
    #[must_use]
    pub fn is_guess(&self) -> bool {
        self.guess
    }

    /// The bytes the row takes from the heap, itself boxed included: its
    /// text, spans, links and cell ends as allocated, room they grew into but
    /// don't use included. For a document keeping rows within a budget.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        size_of::<TableRow>()
            + self.line.heap_bytes()
            + self.ends.capacity() * size_of::<u32>()
    }

    /// Lets go of the room its text, spans, links and cell ends grew into and
    /// don't use: for a row kept long, once its cells are all in.
    pub fn shrink_to_fit(&mut self) {
        self.line.shrink_to_fit();
        self.ends.shrink_to_fit();
    }
}

/// Rows are equal when they hold the same cells, marked alike, in the same
/// table.
impl PartialEq for TableRow {
    fn eq(&self, other: &TableRow) -> bool {
        self.line == other.line
            && self.ends == other.ends
            && self.part == other.part
            && self.header == other.header
            && self.cut == other.cut
            && self.guess == other.guess
            && Arc::ptr_eq(&self.columns, &other.columns)
    }
}

/// A document that is one table: its columns, the row naming them, and
/// what the viewer tells about it.
pub trait Sheet: Send + Sync {
    /// The table's columns, shared by its rows.
    fn columns(&self) -> &Arc<TableColumns>;
    /// The row that names the columns, shown apart from the document's
    /// blocks; `None` when the first row is data. It may change when the
    /// document reads its source anew.
    fn header(&self) -> Option<BlockId>;
    /// What the info box tells about the table, in order: (label, value).
    fn facts(&self) -> Vec<(&'static str, String)>;
    /// The line of the source block `id` starts on, as far as it is known
    /// (for an editor).
    fn source_line(&self, id: BlockId) -> LineNumber;
    /// The byte between the cells of a row in the source, for a table read
    /// from separated values (CSV, TSV): its text is coloured by it. `None`
    /// (the default) for any other table.
    fn separator(&self) -> Option<u8> {
        None
    }
}
