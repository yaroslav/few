//! Laying a table row out: each cell's lines within its column, the row as
//! tall as its tallest cell.

use std::ops::{ControlFlow, Range};
use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation;

use super::glyphs::COLUMN_GAP;
use super::grid::{Grid, GridCell, Solved};
use super::{FramedRow, TableRow};
use crate::layout::{Columns, Layout, LayoutOpts, Row, Wrap, wrap_rows};

/// One line of a cell as it shows: the bytes drawn, and whether a `…`
/// follows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellLine {
    /// The first byte drawn, in the row's text.
    pub start: u32,
    /// The byte after the last one drawn.
    pub end: u32,
    /// The columns the bytes drawn take (tabs to stops counted from the
    /// cell's left edge), without the `…`.
    pub width: u16,
    /// Whether a `…` follows them: the line was cut, or the cell or its
    /// source holds more than the row shows.
    pub ellipsis: bool,
    /// Where the bytes the `…` stands for end: the line's end when it was
    /// cut, the cell's end when it holds more lines; `end` without a `…`.
    pub hidden_end: u32,
}

impl CellLine {
    fn of(start: usize, end: usize) -> CellLine {
        CellLine {
            start: start as u32,
            end: end as u32,
            width: 0,
            ellipsis: false,
            hidden_end: end as u32,
        }
    }

    /// The bytes the `…` after the line stands for, when it ends with one
    /// (empty when only the source holds more).
    #[must_use]
    pub fn hidden(&self) -> Option<Range<u32>> {
        self.ellipsis.then_some(self.end..self.hidden_end)
    }
}

/// How a table row's cells lie on its screen rows: each cell's lines (at
/// most the row's height of them), what each cell measures, and whether a
/// rule follows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLayout {
    generation: u32,
    tab_width: u8,
    height: usize,
    /// A rule follows the cells' lines, on a screen row of its own.
    ruled: bool,
    /// The row was made from a guess about where it starts in its source.
    guess: bool,
    /// The length of the row's text.
    text_len: u32,
    natural: Box<[u16]>,
    /// Where each cell's lines start in `lines`, and their end: one more
    /// than the cells.
    first_line: Box<[u32]>,
    lines: Box<[CellLine]>,
    /// The widths a framed table's row was laid out in; `None` for any
    /// other table's.
    solved: Option<Arc<Solved>>,
}

impl RowLayout {
    /// The generation of the columns' widths the row was laid out in.
    #[must_use]
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// The column widths a framed table's row was laid out in, which it is
    /// drawn in too ([`Grid::view`]); `None` for any other table's.
    #[must_use]
    pub fn solved(&self) -> Option<&Arc<Solved>> {
        self.solved.as_ref()
    }

    /// Each cell's own width: its widest line, lines the row doesn't show
    /// included, tabs reaching stops counted from the cell's left edge.
    #[must_use]
    pub fn natural(&self) -> &[u16] {
        &self.natural
    }

    /// The screen rows the row's cells take: as many as its tallest cell has
    /// lines shown, at least one. A rule under them takes one more.
    #[must_use]
    pub fn height(&self) -> usize {
        self.height
    }

    /// Whether a rule follows the cells' lines, on a screen row of its own:
    /// the layout's last.
    #[must_use]
    pub fn ruled(&self) -> bool {
        self.ruled
    }

    /// Whether the row laid out was made from a guess about where it starts
    /// in its source ([`TableRow::is_guess`]): it may be no row of it.
    #[must_use]
    pub fn is_guess(&self) -> bool {
        self.guess
    }

    /// The lines of cell `cell` shown, top first: at least one for a cell
    /// of the row, none past them.
    #[must_use]
    pub fn lines_of(&self, cell: usize) -> &[CellLine] {
        match (self.first_line.get(cell), self.first_line.get(cell + 1)) {
            (Some(&from), Some(&to)) => {
                &self.lines[from as usize..to as usize]
            }
            _ => &[],
        }
    }

    /// The cell holding byte `offset` of the row's text; `None` past it.
    #[must_use]
    pub fn cell_of(&self, offset: u32) -> Option<usize> {
        let cells = self.natural.len();
        let (mut low, mut high) = (0, cells);
        while low < high {
            let mid = low + (high - low) / 2;
            if self.cell_end(mid) <= offset {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        (low < cells).then_some(low)
    }

    /// The screen row showing byte `offset`: the line of its cell holding
    /// it (a hidden byte, the line whose `…` stands for it), the cells' last
    /// row at the text's end, and past it the rule's (else the last).
    pub(crate) fn row_of(&self, offset: u32) -> usize {
        if self.ruled && offset > self.text_len {
            return self.height;
        }
        let last = self.height - 1;
        let Some(cell) = self.cell_of(offset) else {
            return last;
        };
        let lines = self.lines_of(cell);
        let line = lines
            .partition_point(|l| l.start <= offset)
            .saturating_sub(1);
        line.min(last)
    }

    /// The bytes it takes from the heap, itself boxed included: what each
    /// cell measures, where its lines start, and its lines.
    pub(crate) fn heap_bytes(&self) -> usize {
        size_of::<RowLayout>()
            + size_of_val::<[u16]>(&self.natural)
            + size_of_val::<[u32]>(&self.first_line)
            + size_of_val::<[CellLine]>(&self.lines)
    }

    /// The columns between tab stops the row was laid out with.
    pub(crate) fn tab_width(&self) -> u8 {
        self.tab_width
    }

    /// Where cell `cell` ends: past its last line, or what that line's `…`
    /// stands for.
    fn cell_end(&self, cell: usize) -> u32 {
        self.lines_of(cell).last().map_or(0, |l| l.hidden_end)
    }

    /// The screen rows, partitioning `len` bytes of text: row 0 from the
    /// start, row `i` from line `i` of the first cell holding one that
    /// starts within it (so it maps back to row `i`), the last row from the
    /// text's end when only empty last lines reach it. A rule's row follows,
    /// holding no text: it starts a byte past the end, the only place that
    /// maps back to it.
    fn rows(&self, len: u32) -> Vec<Row> {
        let mut rows =
            Vec::with_capacity(self.height + usize::from(self.ruled));
        rows.push(Row { start: 0, end: len });
        for i in 1..self.height {
            let start = (0..self.natural.len())
                .find_map(|c| {
                    let line = self.lines_of(c).get(i)?;
                    (line.start < self.cell_end(c)).then_some(line.start)
                })
                .unwrap_or(len);
            if let Some(before) = rows.last_mut() {
                before.end = start;
            }
            rows.push(Row { start, end: len });
        }
        if self.ruled {
            let past = len.saturating_add(1);
            rows.push(Row {
                start: past,
                end: past,
            });
        }
        rows
    }
}

impl TableRow {
    /// The screen rows this row takes under `opts`, with its cells' lines:
    /// as many as its tallest cell has, at most `opts.table.row_cap`
    /// (0: no limit). Each cell is laid out in its column's width, at most
    /// `opts.table.column_cap`; the text area's width plays no part.
    ///
    /// A cell's lines are its own, broken at each `\n`, wrapped within the
    /// column under [`Wrap::Words`] and [`Wrap::Anywhere`]; under
    /// [`Wrap::Chop`], and for a character wider than the column, a line
    /// wider than the column is cut: what fits in one cell less than the
    /// column shows, and `…` right after it (a wide character that doesn't
    /// fit leaves a blank after the `…`). A cell with more lines than the
    /// row shows ends its last line shown with `…` the same way, and so
    /// does the last cell of a row its source holds more of
    /// ([`TableRow::set_cut`]).
    ///
    /// Under [`TableOpts::rules`](crate::TableOpts::rules), a row other than
    /// the header ends with a rule under its cells, on a screen row of its
    /// own ([`RowLayout::ruled`]).
    ///
    /// The cells' rows partition the text, as a line's do, and each row's
    /// start maps back to it ([`Layout::row_containing`]).
    ///
    /// A framed table's row ([`TableRow::framed`]) is laid out as its grid
    /// decides instead: see [`Grid::solved`]. Each of its cells wraps at
    /// words in the columns it spans and the gaps between them (at their
    /// widest, never wrapped, under [`Wrap::Chop`], whose layouts are kept
    /// whatever the text's width); the row is as tall as its tallest cell,
    /// with no cap, and a rule follows it when the table is ruled, and
    /// always under the last row naming the columns, but never under the
    /// last row. Its border rows are one screen row each, holding no text.
    #[must_use]
    pub fn layout(&self, opts: LayoutOpts) -> Layout {
        if let (Some(part), Some(grid)) =
            (self.framed_row(), self.columns().grid())
        {
            return self.framed_layout(grid, part, opts);
        }
        let text = self.text();
        let cells = self.cells();
        // The widths in, overwritten cell by cell with what each measures.
        let (mut natural, generation) =
            self.columns().widths_for(cells, opts.table.column_cap);
        let mut first_line = Vec::with_capacity(cells + 1);
        let mut lines = Vec::with_capacity(cells);
        let mut start = 0;
        for (c, &end) in self.ends().iter().enumerate() {
            first_line.push(lines.len() as u32);
            let cell = Cell {
                text,
                bytes: start..end as usize,
                cols: Columns {
                    width: usize::from(natural[c]),
                    tab_width: usize::from(opts.tab_width),
                },
                wrap: opts.wrap,
                cap: usize::from(opts.table.row_cap),
                goes_on: self.is_cut() && c + 1 == cells,
            };
            natural[c] = cell.lay_out(&mut lines);
            start = end as usize;
        }
        first_line.push(lines.len() as u32);
        let mut table = RowLayout {
            generation,
            tab_width: opts.tab_width,
            height: 1,
            ruled: opts.table.rules && !self.is_header(),
            guess: self.is_guess(),
            text_len: text.len() as u32,
            natural: natural.into(),
            first_line: first_line.into(),
            lines: lines.into(),
            solved: None,
        };
        table.height = (0..cells)
            .map(|c| table.lines_of(c).len())
            .max()
            .unwrap_or(1);
        let rows = table.rows(text.len() as u32);
        Layout::of_table_row(rows, table)
    }

    /// The screen rows of `part` of the framed table `grid` under `opts`.
    #[cold]
    fn framed_layout(
        &self,
        grid: &Grid,
        part: FramedRow,
        opts: LayoutOpts,
    ) -> Layout {
        let widest = opts.wrap == Wrap::Chop || grid.is_widest();
        let solved = grid.solved_as(opts.width, widest);
        let text = self.text();
        let row = match part {
            FramedRow::Cells(row) => Some(row as usize),
            FramedRow::Top | FramedRow::Bottom => None,
        };
        // The grid's cells this row holds the text of.
        let own = row.map_or(&[][..], |row| grid.row_cells(row));
        let cells = own.len().min(self.cells());
        let mut natural = Vec::with_capacity(cells);
        let mut first_line = Vec::with_capacity(cells + 1);
        let mut lines = Vec::with_capacity(cells);
        let mut start = 0;
        for (cell, &end) in own.iter().zip(self.ends()) {
            first_line.push(lines.len() as u32);
            let laid = Cell {
                text,
                bytes: start..end as usize,
                cols: Columns {
                    width: span_width(&solved.widths, cell) as usize,
                    tab_width: usize::from(opts.tab_width),
                },
                wrap: if widest { Wrap::Chop } else { Wrap::Words },
                cap: 0,
                goes_on: false,
            };
            natural.push(laid.lay_out(&mut lines));
            start = end as usize;
        }
        first_line.push(lines.len() as u32);
        let ruled = row.is_some_and(|row| {
            row + 1 < grid.rows()
                && (solved.ruled || row + 1 == grid.header_rows())
        });
        let mut table = RowLayout {
            generation: grid.generation(),
            tab_width: opts.tab_width,
            height: 1,
            ruled,
            guess: false,
            text_len: text.len() as u32,
            natural: natural.into(),
            first_line: first_line.into(),
            lines: lines.into(),
            solved: Some(solved),
        };
        table.height = (0..cells)
            .map(|c| table.lines_of(c).len())
            .max()
            .unwrap_or(1);
        let rows = table.rows(text.len() as u32);
        Layout::of_table_row(rows, table)
    }
}

/// The cells across the columns `cell` spans at `widths`, the gaps between
/// them included; at least one.
pub(super) fn span_width(widths: &[u16], cell: &GridCell) -> u32 {
    let from = usize::from(cell.column);
    let to = (from + usize::from(cell.span)).min(widths.len());
    let wide: u32 = widths
        .get(from..to)
        .map_or(0, |widths| widths.iter().map(|&w| u32::from(w)).sum());
    let gaps = u32::from(COLUMN_GAP)
        * (to.saturating_sub(from).saturating_sub(1)) as u32;
    (wide + gaps).max(1)
}

/// One cell being laid out.
struct Cell<'a> {
    /// The row's text.
    text: &'a str,
    /// The cell's bytes in it.
    bytes: Range<usize>,
    /// The column's width, and the tab stops.
    cols: Columns,
    wrap: Wrap,
    /// The most lines shown; 0: no limit.
    cap: usize,
    /// Its source holds more than the row.
    goes_on: bool,
}

impl Cell<'_> {
    /// Pushes the cell's lines shown onto `lines`, at least one; its
    /// natural width.
    fn lay_out(&self, lines: &mut Vec<CellLine>) -> u16 {
        let first = lines.len();
        let unbounded = Columns {
            width: usize::MAX,
            ..self.cols
        };
        let words = self.wrap == Wrap::Words;
        let mut natural = 0;
        // Whether the cell holds more lines than the row shows.
        let mut more = false;
        let mut start = self.bytes.start;
        loop {
            let end = self.text[start..self.bytes.end]
                .find('\n')
                .map_or(self.bytes.end, |at| start + at);
            let line = &self.text[start..end];
            natural = natural.max(columns_taken(line, unbounded));
            if !more {
                let mut take = |s: usize, e: usize| {
                    if self.cap != 0 && lines.len() - first == self.cap {
                        more = true;
                        return ControlFlow::Break(());
                    }
                    lines.push(CellLine::of(s, e));
                    ControlFlow::Continue(())
                };
                if self.wrap == Wrap::Chop {
                    let _ = take(start, end);
                } else {
                    wrap_rows(line, start, self.cols, words, take);
                }
            }
            if end == self.bytes.end {
                break;
            }
            start = end + 1;
        }
        let last = lines.len() - 1;
        for (i, line) in lines.iter_mut().enumerate().skip(first) {
            self.fit(line, i == last && (more || self.goes_on));
        }
        u16::try_from(natural).unwrap_or(u16::MAX)
    }

    /// Measures `line`, and cuts it when it is wider than the column or a
    /// `…` must follow it (`ellipsis`: the cell or its source holds more).
    fn fit(&self, line: &mut CellLine, ellipsis: bool) {
        let m = measure(
            self.text,
            line.start as usize,
            line.end as usize,
            self.cols,
        );
        if m.fits && !ellipsis {
            line.width = m.width as u16;
            return;
        }
        if ellipsis {
            line.hidden_end = self.bytes.end as u32;
        }
        line.end = m.short_end as u32;
        line.width = m.short_width as u16;
        line.ellipsis = true;
    }
}

/// The columns `text` takes from column 0.
fn columns_taken(text: &str, cols: Columns) -> usize {
    text.graphemes(true)
        .fold(0, |col, g| col.saturating_add(cols.place(col, g).1))
}

/// How a line fits its column.
struct Measure {
    /// Whether all of it fits.
    fits: bool,
    /// The columns it takes, when it fits.
    width: usize,
    /// The end of its longest start leaving room for a `…`, and the columns
    /// that takes.
    short_end: usize,
    short_width: usize,
}

/// Walks `text[start..end]` from column 0 in `cols.width` columns.
fn measure(text: &str, start: usize, end: usize, cols: Columns) -> Measure {
    let room = cols.width - 1;
    let (mut col, mut short_end, mut short_width) = (0, start, 0);
    for (rel, g) in text[start..end].grapheme_indices(true) {
        let (wrap, cells) = cols.place(col, g);
        let next = col + cells;
        if wrap || next > cols.width {
            return Measure {
                fits: false,
                width: col,
                short_end,
                short_width,
            };
        }
        col = next;
        if col <= room {
            (short_end, short_width) = (start + rel + g.len(), col);
        }
    }
    Measure {
        fits: true,
        width: col,
        short_end,
        short_width,
    }
}
