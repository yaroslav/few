//! What lands where on a screen row of a framed table's row: the border on
//! each side, each cell's line aligned in the columns it spans, lines
//! between cells only where two cells meet, and the rows of lines across
//! the table (its top and bottom borders, the rules between its rows) with
//! junctions where the lines meet, as the cells around them decide.
//!
//! CSV's walker ([`TableRow::glyphs`]) is a separate one; this one walks a
//! cell's line the same way (graphemes, tabs to stops from the cell's left
//! edge, a `…` after a cut line).

use std::ops::Range;

use ratatui_core::style::Style;
use unicode_segmentation::{GraphemeIndices, UnicodeSegmentation};

use super::glyphs::{COLUMN_GAP, CellPart, ColumnView, TableGlyph};
use super::grid::{BORDER, CellAlign, Grid, GridCell};
use super::layout::{RowLayout, span_width};
use super::{FramedRow, TableRow};
use crate::layout::{Columns, Layout};
use crate::styled::Extras;

impl TableRow {
    /// What screen row `row` of this framed table's row (laid out as
    /// `layout`) shows in `view` ([`Grid::view`], from the widths the row
    /// was laid out in), left to right:
    ///
    /// - on a row of cells, a `│` at the text area's left edge (also when
    ///   the table is panned: `first` past 0, or `into` it), each cell's
    ///   line aligned in the columns it spans and the gaps between them (a
    ///   cell starting in a column scrolled away, or in the first one
    ///   scrolled into, shows what lies past it), a `│` between two columns
    ///   only where two cells meet, nothing where a cell from a row above
    ///   spans down, and a `│` after the last column;
    /// - on the top and bottom borders and on a rule, a line across every
    ///   column a cell above closes, and where lines meet the box-drawing
    ///   symbol joining just the lines that meet there (double under the
    ///   rows naming the columns).
    ///
    /// Cut at the view's edges (a wide character crossing one left out).
    /// Nothing for a row of no framed table, or a view starting past the
    /// last column. Blank cells are not given. Allocates nothing.
    pub fn framed_glyphs<'a>(
        &'a self,
        layout: &'a Layout,
        row: usize,
        view: &'a ColumnView<'a>,
    ) -> impl Iterator<Item = TableGlyph<'a>> + 'a {
        let walk = match (
            self.framed_row(),
            self.columns().grid(),
            layout.table(),
        ) {
            (Some(part), Some(grid), Some(table)) => {
                Some(FramedGlyphs::new(self, part, grid, table, row, view))
            }
            _ => None,
        };
        walk.into_iter().flatten()
    }
}

/// The symbol joining the lines that meet at a point, from above, from
/// below, from the left and from the right; the horizontal ones double
/// when `double`. `None` where none meet. (One line alone never comes:
/// with no line between the columns above a point, one cell covers both,
/// so the rule under it runs on both sides of the point or on neither; and
/// likewise below.)
fn junction(
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    double: bool,
) -> Option<&'static str> {
    const SINGLE: [&str; 16] = [
        " ", "╵", "╷", "│", "╴", "┘", "┐", "┤", "╶", "└", "┌", "├", "─", "┴",
        "┬", "┼",
    ];
    const DOUBLE: [&str; 16] = [
        " ", "╵", "╷", "│", "╴", "╛", "╕", "╡", "╶", "╘", "╒", "╞", "═", "╧",
        "╤", "╪",
    ];
    let at = usize::from(up)
        | usize::from(down) << 1
        | usize::from(left) << 2
        | usize::from(right) << 3;
    (at != 0).then(|| if double { DOUBLE[at] } else { SINGLE[at] })
}

/// A row of lines across a framed table.
#[derive(Clone, Copy)]
enum Across {
    /// Its top border.
    Top,
    /// Its bottom border.
    Bottom,
    /// The rule under row `row` of its grid; double under the last row
    /// naming the columns.
    Under { row: usize, double: bool },
}

/// What a screen row of a framed table's row shows.
#[derive(Clone, Copy)]
enum Kind {
    /// Line `line` of row `row`'s cells.
    Cells { row: usize, line: usize },
    /// A row of lines across the table.
    Across(Across),
}

/// Where a [`FramedGlyphs`] walk is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The left border, or a line's left end.
    Start,
    /// About to take the next column.
    Column,
    /// A cell's line.
    Text,
    /// The `…` after it.
    Ellipsis,
    /// The line under a column, across a row of lines.
    Under,
    /// After the column: a line between it and the next where one runs, a
    /// junction, or the right border.
    Gap,
    /// Past the last column or the view's edge.
    Done,
}

/// One line of a cell being walked.
struct Walk<'a> {
    graphemes: GraphemeIndices<'a>,
    /// The first byte of the graphemes in the row's text.
    base: usize,
    /// Where the line starts on the screen: before the left border's end
    /// when its cell starts in a column scrolled away.
    text_x: i64,
    /// The columns walked from there.
    col: usize,
    /// No glyph reaches past it: the cell's right edge, or the view's.
    limit: u32,
    cols: Columns,
    /// Cells of the tab being given, and its byte.
    tab_left: usize,
    tab_offset: u32,
    /// What the `…` after the line stands for, if it has one.
    hidden: Option<Range<u32>>,
    /// The line met the limit: nothing more of it shows.
    clipped: bool,
}

/// The glyphs of one screen row of a framed table's row.
struct FramedGlyphs<'a> {
    row: &'a TableRow,
    grid: &'a Grid,
    table: &'a RowLayout,
    view: &'a ColumnView<'a>,
    kind: Kind,
    /// The cells of the grid's row (none across).
    own: &'a [GridCell],
    /// The next of them to draw.
    next: usize,
    columns: usize,
    column: usize,
    /// Where `column` starts on the screen: before the left border's end
    /// for the first column shown, when the view scrolls into it.
    left: i64,
    stage: Stage,
    /// The cells of the line under `column` given.
    under: u32,
    walk: Walk<'a>,
}

impl<'a> FramedGlyphs<'a> {
    fn new(
        row: &'a TableRow,
        part: FramedRow,
        grid: &'a Grid,
        table: &'a RowLayout,
        line: usize,
        view: &'a ColumnView<'a>,
    ) -> FramedGlyphs<'a> {
        let kind = match part {
            FramedRow::Top => Kind::Across(Across::Top),
            FramedRow::Bottom => Kind::Across(Across::Bottom),
            FramedRow::Cells(r)
                if table.ruled() && line == table.height() =>
            {
                let r = r as usize;
                Kind::Across(Across::Under {
                    row: r,
                    double: r + 1 == grid.header_rows(),
                })
            }
            FramedRow::Cells(r) => Kind::Cells {
                row: r as usize,
                line,
            },
        };
        let own = match kind {
            Kind::Cells { row, .. } => grid.row_cells(row),
            Kind::Across(_) => &[],
        };
        let first = view.first;
        let columns = grid.columns();
        FramedGlyphs {
            row,
            grid,
            table,
            view,
            kind,
            own,
            // A cell spanning into the first column shown comes first.
            next: own
                .partition_point(|c| usize::from(c.column + c.span) <= first),
            columns,
            column: first,
            left: i64::from(BORDER) - i64::from(view.scrolled()),
            stage: if first < columns && view.width > 0 {
                Stage::Start
            } else {
                Stage::Done
            },
            under: 0,
            walk: Walk {
                graphemes: "".grapheme_indices(true),
                base: 0,
                text_x: 0,
                col: 0,
                limit: 0,
                cols: Columns {
                    width: 1,
                    tab_width: usize::from(table.tab_width()),
                },
                tab_left: 0,
                tab_offset: 0,
                hidden: None,
                clipped: false,
            },
        }
    }

    /// A line's symbol at `x`, when it shows.
    fn line(
        &self,
        x: i64,
        symbol: &'a str,
        part: CellPart,
    ) -> Option<TableGlyph<'a>> {
        (0..i64::from(self.view.width))
            .contains(&x)
            .then(|| TableGlyph {
                x: x as u32,
                symbol,
                width: 1,
                style: Style::default(),
                extras: Extras::default(),
                part,
            })
    }

    /// Whether the line under column `column` runs, across this row: the
    /// cell above it ends there.
    fn closes(&self, across: Across, column: usize) -> bool {
        match across {
            Across::Top | Across::Bottom => true,
            Across::Under { row, .. } => self.grid.closes(row, column),
        }
    }

    /// The lines meeting at the gap after column `column` across this row:
    /// up, down, left and right; at the border on the right after the last.
    fn arms(&self, across: Across, column: usize) -> [bool; 4] {
        let last = column + 1 >= self.columns;
        let left = self.closes(across, column);
        let right = !last && self.closes(across, column + 1);
        let rows = self.grid.rows();
        let (up, down) = match across {
            _ if last => (
                !matches!(across, Across::Top),
                !matches!(across, Across::Bottom),
            ),
            Across::Top => (false, self.grid.separates(0, column)),
            Across::Bottom => {
                (rows > 0 && self.grid.separates(rows - 1, column), false)
            }
            Across::Under { row, .. } => (
                self.grid.separates(row, column),
                self.grid.separates(row + 1, column),
            ),
        };
        [up, down, left, right]
    }

    fn double(across: Across) -> bool {
        matches!(across, Across::Under { double: true, .. })
    }

    /// The part a line across this row is.
    fn part_of(across: Across, inner: CellPart) -> CellPart {
        match across {
            Across::Under { .. } => inner,
            Across::Top | Across::Bottom => CellPart::Border,
        }
    }

    /// The start of the row: the left border on a row of cells, the left
    /// end of a row of lines.
    fn start(&self) -> Option<TableGlyph<'a>> {
        let symbol = match self.kind {
            Kind::Cells { .. } => "│",
            Kind::Across(across) => {
                let up = !matches!(across, Across::Top);
                let down = !matches!(across, Across::Bottom);
                let right = self.closes(across, self.view.first);
                junction(up, down, false, right, Self::double(across))?
            }
        };
        self.line(0, symbol, CellPart::Border)
    }

    /// Takes the cell starting at the current column, or spanning into it
    /// from columns scrolled away: what comes next, its line or the gap
    /// after the column.
    fn enter_column(&mut self) -> Stage {
        let Kind::Cells { line, .. } = self.kind else {
            return Stage::Under;
        };
        let Some(&cell) = self.own.get(self.next) else {
            return Stage::Gap;
        };
        let start = usize::from(cell.column);
        if start > self.column {
            return Stage::Gap;
        }
        let i = self.next;
        self.next += 1;
        // Its left edge, before the border's end when it starts in a column
        // scrolled away; and its last column, where its gap is.
        let mut text_left = self.left;
        for c in start..self.column {
            text_left -=
                i64::from(self.view.width_of(c) + u32::from(COLUMN_GAP));
        }
        let last = start + usize::from(cell.span) - 1;
        for c in self.column..last {
            self.left +=
                i64::from(self.view.width_of(c) + u32::from(COLUMN_GAP));
        }
        self.column = last;
        let width = span_width(self.view.widths, &cell);
        let edge = (text_left + i64::from(width))
            .clamp(0, i64::from(self.view.width));
        let walk = &mut self.walk;
        walk.limit = edge as u32;
        walk.col = 0;
        walk.tab_left = 0;
        walk.clipped = false;
        walk.cols.width = width as usize;
        let text = self.row.text();
        match self.table.lines_of(i).get(line) {
            Some(shown) => {
                let wide = u32::from(shown.width) + u32::from(shown.ellipsis);
                let room = width.saturating_sub(wide);
                let pad = match cell.align {
                    CellAlign::Left => 0,
                    CellAlign::Centre => room / 2,
                    CellAlign::Right => room,
                };
                walk.text_x = text_left + i64::from(pad);
                let end = text.floor_char_boundary(shown.end as usize);
                let from =
                    text.floor_char_boundary((shown.start as usize).min(end));
                walk.graphemes = text[from..end].grapheme_indices(true);
                walk.base = from;
                walk.hidden = shown.hidden();
            }
            None => {
                walk.graphemes = "".grapheme_indices(true);
                walk.hidden = None;
            }
        }
        Stage::Text
    }

    /// The next glyph of the cell's line; `None` at its end or the limit.
    fn text_glyph(&mut self) -> Option<TableGlyph<'a>> {
        let walk = &mut self.walk;
        if walk.clipped {
            return None;
        }
        loop {
            let (symbol, cells, offset) = if walk.tab_left > 0 {
                walk.tab_left -= 1;
                (" ", 1, walk.tab_offset)
            } else {
                let (rel, g) = walk.graphemes.next()?;
                let offset = (walk.base + rel) as u32;
                let (_, cells) = walk.cols.place(walk.col, g);
                if g == "\t" {
                    (walk.tab_left, walk.tab_offset) = (cells, offset);
                    continue;
                }
                (g, cells, offset)
            };
            let x = walk.text_x + walk.col as i64;
            walk.col += cells;
            // Zero-width, or left of the border: what lies in columns
            // scrolled away.
            if cells == 0 || x < i64::from(BORDER) {
                continue;
            }
            let x = x as u32;
            if x + cells as u32 > walk.limit {
                walk.clipped = true;
                return None;
            }
            let (style, extras) = self.row.line.style_at(offset);
            return Some(TableGlyph {
                x,
                symbol,
                width: cells.min(255) as u8,
                style,
                extras,
                part: CellPart::Text { offset },
            });
        }
    }

    /// The `…` after the line, when it has one and it shows.
    fn ellipsis(&mut self) -> Option<TableGlyph<'a>> {
        let walk = &mut self.walk;
        let hidden = walk.hidden.take()?;
        let x = walk.text_x + walk.col as i64;
        if walk.clipped
            || x < i64::from(BORDER)
            || x + 1 > i64::from(walk.limit)
        {
            return None;
        }
        // Drawn as the text it stands for, or as the last shown when it
        // stands for nothing held.
        let at = if hidden.is_empty() {
            hidden.start.saturating_sub(1)
        } else {
            hidden.start
        };
        let (style, extras) = self.row.line.style_at(at);
        Some(TableGlyph {
            x: x as u32,
            symbol: "…",
            width: 1,
            style,
            extras,
            part: CellPart::Ellipsis { hidden },
        })
    }

    /// The next cell of the line under the current column, across a row of
    /// lines: from the cell before the column's text to the one after it,
    /// right of the left end of the row (a column scrolled into starts left
    /// of it).
    fn under_glyph(&mut self, across: Across) -> Option<TableGlyph<'a>> {
        let width = self.view.width_of(self.column);
        // Its cells left of x = 1 lie under the row's left end.
        let under_the_end = u32::try_from(2 - self.left).unwrap_or(0);
        self.under = self.under.max(under_the_end);
        if self.under >= width + 2 || !self.closes(across, self.column) {
            return None;
        }
        let x = self.left - 1 + i64::from(self.under);
        self.under += 1;
        let symbol = if Self::double(across) { "═" } else { "─" };
        self.line(x, symbol, Self::part_of(across, CellPart::Rule))
    }

    /// The gap after the current column: the line between it and the next
    /// where one runs (a junction across a row of lines), or the right
    /// border after the last. Moves on to the next column.
    fn gap(&mut self) -> Option<TableGlyph<'a>> {
        let column = self.column;
        let x = self.left + i64::from(self.view.width_of(column)) + 1;
        let last = column + 1 >= self.columns;
        self.left +=
            i64::from(self.view.width_of(column) + u32::from(COLUMN_GAP));
        self.column += 1;
        self.under = 0;
        if last {
            self.stage = Stage::Done;
        }
        match self.kind {
            Kind::Cells { row, .. } => {
                if last {
                    self.line(x, "│", CellPart::Border)
                } else if self.grid.separates(row, column) {
                    self.line(x, "│", CellPart::Separator)
                } else {
                    None
                }
            }
            Kind::Across(across) => {
                let [up, down, left, right] = self.arms(across, column);
                let symbol =
                    junction(up, down, left, right, Self::double(across))?;
                let part = if last {
                    CellPart::Border
                } else {
                    Self::part_of(across, CellPart::Junction)
                };
                self.line(x, symbol, part)
            }
        }
    }
}

impl<'a> Iterator for FramedGlyphs<'a> {
    type Item = TableGlyph<'a>;

    fn next(&mut self) -> Option<TableGlyph<'a>> {
        loop {
            let glyph = match self.stage {
                Stage::Start => {
                    self.stage = Stage::Column;
                    self.start()
                }
                Stage::Column => {
                    // A line under the column starts a cell before it.
                    if self.column >= self.columns
                        || self.left > i64::from(self.view.width)
                    {
                        self.stage = Stage::Done;
                        continue;
                    }
                    self.stage = self.enter_column();
                    continue;
                }
                Stage::Text => {
                    let glyph = self.text_glyph();
                    if glyph.is_none() {
                        self.stage = Stage::Ellipsis;
                    }
                    glyph
                }
                Stage::Ellipsis => {
                    self.stage = Stage::Gap;
                    self.ellipsis()
                }
                Stage::Under => {
                    let Kind::Across(across) = self.kind else {
                        self.stage = Stage::Gap;
                        continue;
                    };
                    let glyph = self.under_glyph(across);
                    if glyph.is_none() {
                        self.stage = Stage::Gap;
                    }
                    glyph
                }
                Stage::Gap => {
                    // The last column's gap ends the walk.
                    self.stage = Stage::Column;
                    self.gap()
                }
                Stage::Done => return None,
            };
            if glyph.is_some() {
                return glyph;
            }
        }
    }
}
