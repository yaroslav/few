//! What lands where on a screen row of a table row: its cells' text in
//! their columns, the `…` of cut cells, the `·` of empty ones, the
//! separators between columns, and the rule under a ruled row.

use std::iter;
use std::ops::Range;

use ratatui_core::style::Style;
use unicode_segmentation::{GraphemeIndices, UnicodeSegmentation};

use super::TableRow;
use super::grid::BORDER;
use super::layout::RowLayout;
use crate::layout::{Columns, Layout};
use crate::styled::Extras;

/// The cells between two columns: a space, the separator `│`, a space.
pub const COLUMN_GAP: u16 = 3;

/// The columns of a table as one frame shows them.
#[derive(Clone, Copy, Debug)]
pub struct ColumnView<'a> {
    /// Each column's width, from
    /// [`TableColumns::shown`](super::TableColumns::shown); a column past
    /// them is one cell wide.
    pub widths: &'a [u16],
    /// Whether each column aligns right; a column past them aligns left.
    pub right_aligned: &'a [bool],
    /// The leftmost column shown: whole, or from [`into`](ColumnView::into)
    /// on.
    pub first: usize,
    /// How many cells of column `first` are scrolled past a framed
    /// table's left border, so that the view shows a column wider than
    /// itself from there on; at most the column's width less one (more
    /// counts as that). Only [`TableRow::framed_glyphs`] draws from it, and
    /// CSV's tables leave it 0.
    pub into: u16,
    /// The text area's width: nothing is drawn past it.
    pub width: u16,
    /// Whether a border runs round the columns, a framed table's: a line and
    /// a space before the first column shown and after the last, which
    /// [`x_of`](ColumnView::x_of),
    /// [`goes_on_right`](ColumnView::goes_on_right),
    /// [`first_showing`](ColumnView::first_showing) and
    /// [`most_first`](ColumnView::most_first) count. CSV's tables have none.
    pub border: bool,
}

impl<'a> ColumnView<'a> {
    /// Column `column`'s width.
    pub(super) fn width_of(&self, column: usize) -> u32 {
        self.widths
            .get(column)
            .map_or(1, |&width| u32::from(width.max(1)))
    }

    fn aligns_right(&self, column: usize) -> bool {
        self.right_aligned.get(column) == Some(&true)
    }

    /// The cells the border takes on each side; none without one.
    pub(super) fn margin(&self) -> u32 {
        if self.border { u32::from(BORDER) } else { 0 }
    }

    /// The cells of column `first` scrolled past: [`into`](ColumnView::into),
    /// leaving at least one of them.
    pub(super) fn scrolled(&self) -> u32 {
        u32::from(self.into).min(self.width_of(self.first) - 1)
    }

    /// The cells between the border's lines: the columns' room.
    fn room(&self) -> u32 {
        u32::from(self.width).saturating_sub(2 * self.margin())
    }

    /// Where column `column` starts on the screen, counted from the text
    /// area's left edge, as [`TableRow::glyphs`] draws it: a column past
    /// [`widths`](ColumnView::widths) counts as one cell wide. `None` for a
    /// column scrolled away, also in part (the first,
    /// [`into`](ColumnView::into) it), or starting at or past the right edge.
    #[must_use]
    pub fn x_of(&self, column: usize) -> Option<u32> {
        if column < self.first
            || (column == self.first && self.scrolled() > 0)
        {
            return None;
        }
        let edge = u32::from(self.width);
        let mut x = self.margin();
        // Every column takes at least one cell and its gap, so this stops
        // within a few steps of the edge whatever column is asked for.
        for c in self.first..column {
            x += self.width_of(c) + u32::from(COLUMN_GAP);
            if c == self.first {
                x -= self.scrolled();
            }
            if x >= edge {
                return None;
            }
        }
        (x < edge).then_some(x)
    }

    /// Whether columns go on past the right edge: some of them don't show.
    #[must_use]
    pub fn goes_on_right(&self) -> bool {
        let columns = self.widths.len();
        if self.first >= columns {
            return false;
        }
        let gaps = (columns - self.first - 1) as u32 * u32::from(COLUMN_GAP);
        let wide: u32 = (self.first..columns).map(|c| self.width_of(c)).sum();
        wide - self.scrolled() + gaps + 2 * self.margin()
            > u32::from(self.width)
    }

    /// How far a view from column `column` may scroll into it: the cells of
    /// it past what fits between the border's lines, so that from there its
    /// end shows. 0 for a column that fits.
    #[must_use]
    pub fn most_into(&self, column: usize) -> u16 {
        let past = self.width_of(column).saturating_sub(self.room());
        u16::try_from(past).unwrap_or(u16::MAX)
    }

    /// This view from column `first`, `into` cells into it, no further than
    /// it goes: from [`most_first`](ColumnView::most_first) at most, and
    /// into that column no further than [`most_into`](ColumnView::most_into),
    /// where the table's right edge shows.
    #[must_use]
    pub fn panned(self, first: usize, into: u16) -> ColumnView<'a> {
        let first = first.min(self.most_first());
        let into = into.min(self.most_into(first));
        ColumnView {
            first,
            into,
            ..self
        }
    }

    /// The least first column with which `column` shows whole: the most
    /// columns before it that fit beside it, none when it alone is wider
    /// than the text.
    #[must_use]
    pub fn first_showing(&self, column: usize) -> usize {
        let room = self.room();
        let mut wide = self.width_of(column);
        let mut first = column;
        while first > 0 {
            let more =
                wide + u32::from(COLUMN_GAP) + self.width_of(first - 1);
            if more > room {
                break;
            }
            wide = more;
            first -= 1;
        }
        first
    }

    /// The furthest first column worth scrolling to: from it on every
    /// column shows, so going further would only show fewer; the last when
    /// it alone is wider than the text (a framed table's view then scrolls
    /// into it, [`most_into`](ColumnView::most_into)).
    #[must_use]
    pub fn most_first(&self) -> usize {
        self.widths
            .len()
            .checked_sub(1)
            .map_or(0, |last| self.first_showing(last))
    }

    /// The rule under a header row: `─` across the columns shown, `┼` where
    /// it crosses a separator; each symbol with its place.
    pub fn rule(&self) -> impl Iterator<Item = (u32, &'static str)> + '_ {
        let columns = self.widths.len();
        (self.first..columns)
            .flat_map(move |c| {
                let gap: &[&str] = if c + 1 < columns {
                    &["─", "┼", "─"]
                } else {
                    &[]
                };
                iter::repeat_n("─", self.width_of(c) as usize)
                    .chain(gap.iter().copied())
            })
            .zip(0..u32::from(self.width))
            .map(|(symbol, x)| (x, symbol))
    }
}

/// One thing drawn on a screen row of a table row.
#[derive(Clone, Debug, PartialEq)]
pub struct TableGlyph<'a> {
    /// Where it lands, counted from the text area's left edge.
    pub x: u32,
    /// The grapheme, `" "` for a cell of a tab, `…`, `·`, or a line's
    /// symbol (`│`, `┈`, `┼`, and a framed table's box drawing).
    pub symbol: &'a str,
    /// The cells it takes, at least one.
    pub width: u8,
    /// The style of the text it shows (or stands for); the default for a
    /// separator, a rule and an empty cell's mark.
    pub style: Style,
    /// The attributes a `Style` cannot carry.
    pub extras: Extras,
    /// What it is.
    pub part: CellPart,
}

/// What a [`TableGlyph`] shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CellPart {
    /// A cell's text: the grapheme's first byte in the row's text (every
    /// cell of a tab shares the tab's).
    Text {
        /// The byte.
        offset: u32,
    },
    /// The `…` ending a cut line: the bytes it stands for.
    Ellipsis {
        /// The bytes; empty when only the source holds more.
        hidden: Range<u32>,
    },
    /// The `│` between two columns.
    Separator,
    /// The `·` marking an empty cell, or one the row lacks, on its first
    /// line, where its text would start: no text of the row.
    Empty,
    /// A cell of the rule under a ruled row: CSV's dotted `┈`, and `┼`
    /// where it crosses a separator; a framed table's `─`, or `═` under the
    /// row naming its columns.
    Rule,
    /// A line of a framed table's border: the `│` on each side of its
    /// cells, every symbol of its top and bottom rows, and the ends of a
    /// rule (`├`, `┤`, `╞`, `╡`, or `│` beside a cell going on below).
    Border,
    /// Where a framed table's rule meets the lines between its cells:
    /// `┼`, `┬`, `┴`, `├`, `┤` (`╪`, `╤`, `╧`, `╞`, `╡` under the row naming
    /// its columns); `│` between two cells that both go on below, or the
    /// rule's `─` running on between a cell spanning both sides above and
    /// one spanning both below.
    Junction,
}

impl TableRow {
    /// What screen row `row` of this row (laid out as `layout`) shows in
    /// `view`, left to right: its cells from the view's first column on,
    /// right-aligned in columns that align right, cut at the view's edge
    /// (a wide character crossing it left out). An empty cell, and a cell
    /// the row lacks, shows a `·` on the first line. The rule's row of a
    /// ruled row shows the rule, through the same columns. Blank cells are
    /// not given. Allocates nothing.
    pub fn glyphs<'a>(
        &'a self,
        layout: &'a Layout,
        row: usize,
        view: &'a ColumnView<'a>,
    ) -> impl Iterator<Item = TableGlyph<'a>> + 'a {
        Glyphs::new(self, layout.table(), row, view)
    }

    /// Where the bytes `span` show in `view`: runs of cells as (screen row
    /// of this row, x, cells), top to bottom and left to right. The `…`
    /// standing for a byte of it is one of them.
    pub fn span_cells<'a>(
        &'a self,
        layout: &'a Layout,
        view: &'a ColumnView<'a>,
        span: Range<u32>,
    ) -> impl Iterator<Item = (usize, u32, u32)> + 'a {
        SpanCells {
            row: self,
            table: layout.table(),
            view,
            span,
            line: 0,
            glyphs: Glyphs::new(self, layout.table(), 0, view),
            run: None,
        }
    }
}

/// Where a [`Glyphs`] walk is within a column.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// About to take the next column's line.
    Column,
    /// The mark of an empty cell.
    Empty,
    /// The line's text.
    Text,
    /// The `…` after it.
    Ellipsis,
    /// The separator after the column.
    Separator,
    /// The rule's row: its next cell.
    Rule,
    /// Past the last column or the view's edge.
    Done,
}

/// The glyphs of one screen row of a table row.
struct Glyphs<'a> {
    row: &'a TableRow,
    table: Option<&'a RowLayout>,
    view: &'a ColumnView<'a>,
    /// The screen row of the table row.
    line: usize,
    /// The columns to go through: the table's, or the row's cells if more.
    columns: usize,
    column: usize,
    /// The column's left edge.
    left: u32,
    stage: Stage,
    /// The column's line: its graphemes, from byte `base`.
    graphemes: GraphemeIndices<'a>,
    base: usize,
    /// Where the line's text starts, and the columns walked from there.
    text_x: u32,
    col: usize,
    /// No glyph reaches past it: the column's right edge, or the view's.
    limit: u32,
    cols: Columns,
    /// Cells of the tab being given, and its byte.
    tab_left: usize,
    tab_offset: u32,
    /// What the `…` after the line stands for, if it has one.
    hidden: Option<Range<u32>>,
    /// The line's text met the limit: nothing more of the column shows.
    clipped: bool,
}

impl<'a> Glyphs<'a> {
    fn new(
        row: &'a TableRow,
        table: Option<&'a RowLayout>,
        line: usize,
        view: &'a ColumnView<'a>,
    ) -> Glyphs<'a> {
        Glyphs {
            row,
            table,
            view,
            line,
            columns: view.widths.len().max(row.cells()),
            column: view.first,
            left: 0,
            stage: match table {
                Some(table) if table.ruled() && line == table.height() => {
                    Stage::Rule
                }
                Some(_) => Stage::Column,
                None => Stage::Done,
            },
            graphemes: "".grapheme_indices(true),
            base: 0,
            text_x: 0,
            col: 0,
            limit: 0,
            cols: Columns {
                width: 1,
                tab_width: usize::from(table.map_or(8, RowLayout::tab_width)),
            },
            tab_left: 0,
            tab_offset: 0,
            hidden: None,
            clipped: false,
        }
    }

    /// Takes the current column's line, if the cell has one on this row;
    /// what comes next: the mark of an empty cell on its first line, else
    /// the line's text.
    fn enter_column(&mut self, table: &'a RowLayout) -> Stage {
        let width = self.view.width_of(self.column);
        self.limit = (self.left + width).min(u32::from(self.view.width));
        self.cols.width = width as usize;
        self.col = 0;
        self.tab_left = 0;
        self.clipped = false;
        let text = self.row.text();
        match table.lines_of(self.column).get(self.line) {
            Some(line) => {
                let shown = u32::from(line.width) + u32::from(line.ellipsis);
                let pad = if self.view.aligns_right(self.column) {
                    width.saturating_sub(shown)
                } else {
                    0
                };
                self.text_x = self.left + pad;
                let end = text.floor_char_boundary(line.end as usize);
                let start =
                    text.floor_char_boundary((line.start as usize).min(end));
                self.graphemes = text[start..end].grapheme_indices(true);
                self.base = start;
                self.hidden = line.hidden();
            }
            None => {
                self.graphemes = "".grapheme_indices(true);
                self.hidden = None;
            }
        }
        // A cell its source holds more of shows its `…` instead.
        let empty = self.line == 0
            && self.row.cell(self.column).is_empty()
            && self.hidden.is_none();
        if empty { Stage::Empty } else { Stage::Text }
    }

    /// The mark of the column's cell, empty, where its text would start,
    /// when it fits.
    fn empty_mark(&self) -> Option<TableGlyph<'a>> {
        let x = if self.view.aligns_right(self.column) {
            (self.left + self.view.width_of(self.column)).saturating_sub(1)
        } else {
            self.left
        };
        (x < self.limit).then_some(TableGlyph {
            x,
            symbol: "·",
            width: 1,
            style: Style::default(),
            extras: Extras::default(),
            part: CellPart::Empty,
        })
    }

    /// The next cell of the rule under the row: under each column from the
    /// view's first on, and across the gap after it to the next, `┼` where
    /// it crosses the separator, up to the view's edge.
    fn rule(&mut self) -> Option<TableGlyph<'a>> {
        while self.column < self.columns {
            let width = self.view.width_of(self.column);
            let follows = self.column + 1 < self.columns;
            let span = if follows {
                width + u32::from(COLUMN_GAP)
            } else {
                width
            };
            // The cell of the column's span: `col` counts them.
            let at = self.col as u32;
            if at < span {
                let x = self.left + at;
                if x >= u32::from(self.view.width) {
                    return None;
                }
                self.col += 1;
                let symbol = if follows && at == width + 1 {
                    "┼"
                } else {
                    "┈"
                };
                return Some(TableGlyph {
                    x,
                    symbol,
                    width: 1,
                    style: Style::default(),
                    extras: Extras::default(),
                    part: CellPart::Rule,
                });
            }
            self.left += span;
            self.column += 1;
            self.col = 0;
        }
        None
    }

    /// The next glyph of the line's text; `None` at its end or the limit.
    fn text_glyph(&mut self) -> Option<TableGlyph<'a>> {
        if self.clipped {
            return None;
        }
        loop {
            let (symbol, cells, offset) = if self.tab_left > 0 {
                self.tab_left -= 1;
                (" ", 1, self.tab_offset)
            } else {
                let (rel, g) = self.graphemes.next()?;
                let offset = (self.base + rel) as u32;
                let (_, cells) = self.cols.place(self.col, g);
                if g == "\t" {
                    (self.tab_left, self.tab_offset) = (cells, offset);
                    continue;
                }
                (g, cells, offset)
            };
            let x = self.text_x + self.col as u32;
            self.col += cells;
            if cells == 0 {
                continue;
            }
            if x + cells as u32 > self.limit {
                self.clipped = true;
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

    /// The `…` after the line, when it has one and it fits.
    fn ellipsis(&mut self) -> Option<TableGlyph<'a>> {
        let hidden = self.hidden.take()?;
        let x = self.text_x + self.col as u32;
        if self.clipped || x + 1 > self.limit {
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
            x,
            symbol: "…",
            width: 1,
            style,
            extras,
            part: CellPart::Ellipsis { hidden },
        })
    }

    /// The separator after the column, when another column follows and it
    /// shows; moves on to that column.
    fn separator(&mut self) -> Option<TableGlyph<'a>> {
        let width = self.view.width_of(self.column);
        let x = self.left + width + 1;
        let follows = self.column + 1 < self.columns;
        self.left += width + u32::from(COLUMN_GAP);
        self.column += 1;
        (follows && x < u32::from(self.view.width)).then_some(TableGlyph {
            x,
            symbol: "│",
            width: 1,
            style: Style::default(),
            extras: Extras::default(),
            part: CellPart::Separator,
        })
    }
}

impl<'a> Iterator for Glyphs<'a> {
    type Item = TableGlyph<'a>;

    fn next(&mut self) -> Option<TableGlyph<'a>> {
        loop {
            let glyph = match self.stage {
                Stage::Column => {
                    let Some(table) = self.table else {
                        self.stage = Stage::Done;
                        continue;
                    };
                    if self.column >= self.columns
                        || self.left >= u32::from(self.view.width)
                    {
                        self.stage = Stage::Done;
                        continue;
                    }
                    self.stage = self.enter_column(table);
                    continue;
                }
                Stage::Empty => {
                    self.stage = Stage::Separator;
                    self.empty_mark()
                }
                Stage::Text => {
                    let glyph = self.text_glyph();
                    if glyph.is_none() {
                        self.stage = Stage::Ellipsis;
                    }
                    glyph
                }
                Stage::Ellipsis => {
                    self.stage = Stage::Separator;
                    self.ellipsis()
                }
                Stage::Separator => {
                    self.stage = Stage::Column;
                    self.separator()
                }
                Stage::Rule => {
                    let glyph = self.rule();
                    if glyph.is_none() {
                        self.stage = Stage::Done;
                    }
                    glyph
                }
                Stage::Done => return None,
            };
            if glyph.is_some() {
                return glyph;
            }
        }
    }
}

/// The runs of cells a span of bytes shows in, row after row.
struct SpanCells<'a> {
    row: &'a TableRow,
    table: Option<&'a RowLayout>,
    view: &'a ColumnView<'a>,
    span: Range<u32>,
    /// The screen row being walked.
    line: usize,
    glyphs: Glyphs<'a>,
    /// The run being gathered.
    run: Option<(usize, u32, u32)>,
}

impl SpanCells<'_> {
    fn lights(&self, part: &CellPart) -> bool {
        match part {
            CellPart::Text { offset } => self.span.contains(offset),
            CellPart::Ellipsis { hidden } => {
                hidden.start < self.span.end && self.span.start < hidden.end
            }
            CellPart::Separator
            | CellPart::Empty
            | CellPart::Rule
            | CellPart::Border
            | CellPart::Junction => false,
        }
    }
}

impl Iterator for SpanCells<'_> {
    type Item = (usize, u32, u32);

    fn next(&mut self) -> Option<(usize, u32, u32)> {
        loop {
            let Some(g) = self.glyphs.next() else {
                let height = self.table.map_or(0, RowLayout::height);
                if self.line + 1 >= height {
                    return self.run.take();
                }
                self.line += 1;
                self.glyphs =
                    Glyphs::new(self.row, self.table, self.line, self.view);
                match self.run.take() {
                    Some(run) => return Some(run),
                    None => continue,
                }
            };
            if !self.lights(&g.part) {
                match self.run.take() {
                    Some(run) => return Some(run),
                    None => continue,
                }
            }
            let cells = u32::from(g.width);
            match &mut self.run {
                Some((_, x, wide)) if *x + *wide == g.x => *wide += cells,
                run => {
                    if let Some(done) = run.replace((self.line, g.x, cells)) {
                        return Some(done);
                    }
                }
            }
        }
    }
}
