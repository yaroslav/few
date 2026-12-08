//! A framed table: one known whole before it is drawn (a page's, not a
//! file's of separated values), so its columns are measured over all its
//! cells and their widths solved for the text they are shown in.
//!
//! A [`GridBuilder`] places the cells row by row, as HTML places them:
//! each in the first column its row has free, past the cells spanning down
//! into it from above. The [`Grid`] it builds knows which cell covers each
//! slot, which decides where the lines between cells run and how they meet,
//! how each cell aligns, and how narrow and how wide each column may be.

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use unicode_segmentation::UnicodeSegmentation;

use super::glyphs::{COLUMN_GAP, ColumnView};
use crate::cell_width;
use crate::formed::{Lead, LeadGlyphs, MIN_TEXT_COLS};
use crate::layout::Columns;

use super::is_number;

/// The most columns a framed table has, as HTML clamps a cell's span: a
/// cell that would start past them is left out.
pub const MAX_COLUMNS: u16 = 1000;

/// The most rows a cell spans, as HTML clamps them.
pub const MAX_DOWN: u16 = 65534;

/// The most slots (rows times columns) a framed table has: past them a
/// [`GridBuilder`] takes no more rows, and a cell no more columns than the
/// rows have room for.
pub const MAX_SLOTS: usize = 1 << 22;

/// The columns a framed table's border takes on each side of its columns:
/// a line, and a space before the text.
pub(crate) const BORDER: u16 = 2;

/// A slot no cell covers.
const EMPTY: u32 = u32::MAX;

/// How a cell's lines sit in the columns it spans.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellAlign {
    /// Against its left edge.
    #[default]
    Left,
    /// In the middle, the odd column left over on the right.
    Centre,
    /// Against its right edge.
    Right,
}

/// How narrow and how wide a cell's rows may be, as rows wrap it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellNeed {
    /// The narrowest: its widest word with the space or tab after it, so
    /// that rows this wide, wrapped at words, break no word and none starts
    /// with the blank after one.
    pub min: u16,
    /// The widest: its widest line, tabs reaching stops counted from the
    /// cell's left edge.
    pub max: u16,
    /// Its lines: one more than its line breaks.
    pub lines: u16,
}

/// What a cell's text needs (see [`CellNeed`]): words run between spaces
/// and tabs, measured with [`cell_width`], tabs reaching stops every
/// `tab_width` columns from the cell's left edge, as a row of a framed
/// table lays the cell out.
#[must_use]
pub fn measure_cell(text: &str, tab_width: u8) -> CellNeed {
    let cols = Columns {
        width: usize::MAX,
        tab_width: usize::from(tab_width),
    };
    let (mut min, mut max, mut lines) = (0usize, 0usize, 0usize);
    for line in text.split('\n') {
        lines += 1;
        // The columns walked, and the word being walked.
        let (mut col, mut word) = (0usize, 0usize);
        for g in line.graphemes(true) {
            if g == " " || g == "\t" {
                min = min.max(word + 1);
                word = 0;
            } else {
                word += cell_width(g);
            }
            col += cols.place(col, g).1;
        }
        min = min.max(word);
        max = max.max(col);
    }
    let small = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    CellNeed {
        min: small(min),
        max: small(max),
        lines: small(lines),
    }
}

/// What a cell holds, as far as deciding which columns hold numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellKind {
    /// Words.
    #[default]
    Text,
    /// A number ([`is_number`]).
    Number,
    /// Nothing but blanks: it counts neither way.
    Blank,
}

/// A cell given to a [`GridBuilder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewCell {
    /// What its text needs.
    pub need: CellNeed,
    /// The columns it takes: 0 counts as 1, at most [`MAX_COLUMNS`].
    pub span: u16,
    /// The rows it takes: 0 counts as 1, at most [`MAX_DOWN`]; none past
    /// the table's last row.
    pub down: u16,
    /// How its lines align; `None` as its column decides: right in a
    /// column of numbers, else left.
    pub align: Option<CellAlign>,
    /// What it holds.
    pub kind: CellKind,
}

impl Default for NewCell {
    /// A cell of one column and one row holding words that need nothing.
    fn default() -> NewCell {
        NewCell {
            need: CellNeed::default(),
            span: 1,
            down: 1,
            align: None,
            kind: CellKind::Text,
        }
    }
}

impl NewCell {
    /// A cell of one column and one row holding `text`, measured with tabs
    /// every `tab_width` columns.
    #[must_use]
    pub fn of(text: &str, tab_width: u8) -> NewCell {
        let kind = if text.trim().is_empty() {
            CellKind::Blank
        } else if is_number(text) {
            CellKind::Number
        } else {
            CellKind::Text
        };
        NewCell {
            need: measure_cell(text, tab_width),
            kind,
            ..NewCell::default()
        }
    }
}

/// A cell placed in a [`Grid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCell {
    /// The first column it takes.
    pub column: u16,
    /// The columns it takes, at least one.
    pub span: u16,
    /// The rows it takes, at least one; its text lies in the first.
    pub down: u16,
    /// How its lines sit in the columns it spans.
    pub align: CellAlign,
    /// How narrow its rows may be ([`CellNeed::min`]).
    pub min: u16,
    /// How wide its rows may be ([`CellNeed::max`]).
    pub max: u16,
    /// Its lines.
    pub lines: u16,
}

/// Places a framed table's cells, row by row, and builds its [`Grid`].
#[derive(Debug)]
pub struct GridBuilder {
    number: u32,
    header_rows: u32,
    /// Where each row's cells start in `cells`.
    row_cells: Vec<u32>,
    cells: Vec<GridCell>,
    /// Each cell's row, alignment as told, and what it holds.
    rows_of: Vec<u32>,
    told: Vec<Option<CellAlign>>,
    kinds: Vec<CellKind>,
    /// Each column's first row that no cell spanning down from above takes.
    free_from: Vec<u32>,
    /// The next cell of the current row goes in this column or past it.
    next: usize,
    columns: usize,
    lead: Lead,
}

impl GridBuilder {
    /// A table with no rows yet, the `number`th of its document's tables.
    #[must_use]
    pub fn new(number: u32) -> GridBuilder {
        GridBuilder {
            number,
            header_rows: 0,
            row_cells: Vec::new(),
            cells: Vec::new(),
            rows_of: Vec::new(),
            told: Vec::new(),
            kinds: Vec::new(),
            free_from: Vec::new(),
            next: 0,
            columns: 0,
            lead: Lead::default(),
        }
    }

    /// Puts `lead` before every row of the table (a quote's bar, a list's
    /// indent): its rows' second lead, drawn before each, its columns off
    /// the text the widths are solved in.
    pub fn lead(&mut self, lead: Lead) {
        self.lead = lead;
    }

    /// The slots its rows take so far: rows times columns. A document of
    /// many tables keeps to a budget of them.
    #[must_use]
    pub fn slots(&self) -> usize {
        self.rows() * self.columns
    }

    /// Makes the first `rows` rows the ones naming the columns: drawn bold,
    /// under a double rule, left out when deciding which columns hold
    /// numbers.
    pub fn header_rows(&mut self, rows: u32) {
        self.header_rows = rows;
    }

    fn rows(&self) -> usize {
        self.row_cells.len()
    }

    /// Starts the next row; false when the table has no room for another
    /// ([`MAX_SLOTS`]), and the cells given then go on the row before.
    pub fn row(&mut self) -> bool {
        if (self.rows() + 1) * self.columns.max(1) > MAX_SLOTS {
            return false;
        }
        self.row_cells.push(self.cells.len() as u32);
        self.next = 0;
        true
    }

    /// Places `cell` in the current row (starting one if there is none), in
    /// the first column from the last cell's end on that no cell above
    /// spans down into, taking as many of its columns as are free there in
    /// a row (at least one); whether it was placed. A cell starting past
    /// [`MAX_COLUMNS`], or past the columns the rows have room for, is not:
    /// its text belongs in no row.
    pub fn cell(&mut self, cell: NewCell) -> bool {
        if self.row_cells.is_empty() && !self.row() {
            return false;
        }
        let row = (self.rows() - 1) as u32;
        let free_from = &self.free_from;
        let free = |column: usize| {
            free_from.get(column).is_none_or(|&from| from <= row)
        };
        let most = usize::from(MAX_COLUMNS).min(MAX_SLOTS / self.rows());
        let Some(column) = (self.next..most).find(|&column| free(column))
        else {
            return false;
        };
        let want = usize::from(cell.span.clamp(1, MAX_COLUMNS));
        let span = 1
            + (column + 1..most.min(column + want))
                .take_while(|&c| free(c))
                .count();
        let down = cell.down.clamp(1, MAX_DOWN);
        if self.free_from.len() < column + span {
            self.free_from.resize(column + span, 0);
        }
        self.free_from[column..column + span].fill(row + u32::from(down));
        self.next = column + span;
        self.columns = self.columns.max(self.next);
        self.cells.push(GridCell {
            column: column as u16,
            span: span as u16,
            down,
            align: CellAlign::Left,
            min: cell.need.min,
            max: cell.need.max,
            lines: cell.need.lines.max(1),
        });
        self.rows_of.push(row);
        self.told.push(cell.align);
        self.kinds.push(cell.kind);
        true
    }

    /// The bytes it holds on the heap so far, room to grow included: for a
    /// document keeping what it makes within a budget.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        (self.row_cells.capacity()
            + self.rows_of.capacity()
            + self.free_from.capacity())
            * size_of::<u32>()
            + self.cells.capacity() * size_of::<GridCell>()
            + self.told.capacity() * size_of::<Option<CellAlign>>()
            + self.kinds.capacity() * size_of::<CellKind>()
            + self.lead.heap_bytes()
    }

    /// The table: its cells cut to the rows it has, aligned, and its
    /// columns measured.
    #[must_use]
    pub fn build(self) -> Grid {
        let rows = self.rows();
        let columns = self.columns.max(1);
        let mut cells = self.cells;
        let mut occupant = vec![EMPTY; rows * columns].into_boxed_slice();
        for (i, cell) in cells.iter_mut().enumerate() {
            let row = self.rows_of[i] as usize;
            cell.down = cell
                .down
                .min((rows - row).min(usize::from(MAX_DOWN)) as u16);
            let column = usize::from(cell.column);
            for r in row..row + usize::from(cell.down) {
                let at = r * columns + column;
                occupant[at..at + usize::from(cell.span)].fill(i as u32);
            }
        }
        // A column of numbers: every cell of its own in it under the header
        // holds one, blanks aside, and one at least does.
        let header = self.header_rows as usize;
        let mut seen = vec![(false, false); columns];
        for (i, cell) in cells.iter().enumerate() {
            if cell.span != 1 || (self.rows_of[i] as usize) < header {
                continue;
            }
            let (numbers, words) = &mut seen[usize::from(cell.column)];
            match self.kinds[i] {
                CellKind::Number => *numbers = true,
                CellKind::Text => *words = true,
                CellKind::Blank => {}
            }
        }
        let numeric: Box<[bool]> = seen
            .iter()
            .map(|&(numbers, words)| numbers && !words)
            .collect();
        for (cell, told) in cells.iter_mut().zip(&self.told) {
            let right = cell.span == 1 && numeric[usize::from(cell.column)];
            cell.align = told.unwrap_or(if right {
                CellAlign::Right
            } else {
                CellAlign::Left
            });
        }
        let (min, max) = column_needs(&cells, columns);
        let mut row_cells = self.row_cells;
        row_cells.push(cells.len() as u32);
        Grid {
            number: self.number,
            columns: columns as u16,
            header_rows: self.header_rows.min(rows as u32),
            row_cells: row_cells.into(),
            cells: cells.into(),
            occupant,
            numeric,
            min,
            max,
            lead: self.lead,
            widest: AtomicBool::new(false),
            generation: AtomicU32::new(0),
            solved: Mutex::new(None),
        }
    }
}

/// How narrow and how wide each column may be: its own cells' widest
/// (at least one cell), then each cell spanning several columns widening
/// them, the narrowest spans first, by what it needs more than they and
/// the gaps between them hold, shared in proportion to how wide each may
/// be.
fn column_needs(
    cells: &[GridCell],
    columns: usize,
) -> (Box<[u16]>, Box<[u16]>) {
    let mut min = vec![1u64; columns];
    let mut max = vec![1u64; columns];
    for cell in cells.iter().filter(|cell| cell.span == 1) {
        let c = usize::from(cell.column);
        min[c] = min[c].max(u64::from(cell.min));
        max[c] = max[c].max(u64::from(cell.max));
    }
    for (max, min) in max.iter_mut().zip(&min) {
        *max = (*max).max(*min);
    }
    let mut spanning: Vec<&GridCell> =
        cells.iter().filter(|cell| cell.span > 1).collect();
    spanning.sort_by_key(|cell| cell.span);
    let mut weights = Vec::new();
    for cell in spanning {
        let at =
            usize::from(cell.column)..usize::from(cell.column + cell.span);
        let gaps = u64::from(COLUMN_GAP) * u64::from(cell.span - 1);
        weights.clear();
        weights.extend_from_slice(&max[at.clone()]);
        widen(&mut min[at.clone()], &weights, u64::from(cell.min), gaps);
        for c in at.clone() {
            max[c] = max[c].max(min[c]);
        }
        weights.clear();
        weights.extend_from_slice(&max[at.clone()]);
        widen(&mut max[at], &weights, u64::from(cell.max), gaps);
    }
    let small = |widths: Vec<u64>| -> Box<[u16]> {
        widths
            .into_iter()
            .map(|w| u16::try_from(w).unwrap_or(u16::MAX))
            .collect()
    };
    (small(min), small(max))
}

/// Widens `widths` so that, with `gaps` between them, they take `need`:
/// what they lack shared in proportion to `weights`.
fn widen(widths: &mut [u64], weights: &[u64], need: u64, gaps: u64) {
    let have = widths.iter().sum::<u64>() + gaps;
    if need > have {
        share(need - have, weights, |i, more| widths[i] += more);
    }
}

/// Shares `amount` out in proportion to `weights`, which aren't all 0: each
/// its whole part, then what is left one by one to the largest remainders,
/// the first of equal ones first.
fn share(amount: u64, weights: &[u64], mut give: impl FnMut(usize, u64)) {
    let total = u128::from(weights.iter().sum::<u64>());
    let mut given = 0;
    let mut remainders = Vec::with_capacity(weights.len());
    for (i, &weight) in weights.iter().enumerate() {
        let product = u128::from(amount) * u128::from(weight);
        let part = (product / total) as u64;
        give(i, part);
        given += part;
        remainders.push((product % total, i));
    }
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for &(_, i) in remainders.iter().take((amount - given) as usize) {
        give(i, 1);
    }
}

/// A framed table's column widths, solved for the width of text it shows
/// in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Solved {
    /// The text's width they were solved for.
    pub width: u16,
    /// Whether they are the columns' widest, every cell's lines whole.
    pub widest: bool,
    /// Each column's width, at least one.
    pub widths: Box<[u16]>,
    /// Whether some cell takes more than one line at these widths, or spans
    /// rows: rules then run between the rows.
    pub ruled: bool,
}

/// A framed table, known whole before it is drawn: which columns and rows
/// each cell takes, how each aligns, how narrow and how wide each column
/// may be, and the widths solved for the text it is shown in.
///
/// Its rows are [`TableRow`](super::TableRow)s made with
/// [`TableRow::framed`](super::TableRow::framed), with a border row above and
/// below them; their columns are
/// [`TableColumns::framed`](super::TableColumns::framed).
pub struct Grid {
    /// The table's place among its document's tables.
    number: u32,
    columns: u16,
    header_rows: u32,
    /// Row `r`'s cells are `cells[row_cells[r]..row_cells[r + 1]]`.
    row_cells: Box<[u32]>,
    cells: Box<[GridCell]>,
    /// Rows times columns: the cell covering each slot, or `EMPTY`.
    occupant: Box<[u32]>,
    /// Each column: whether it holds numbers, so aligns right.
    numeric: Box<[bool]>,
    /// Each column's narrowest and widest.
    min: Box<[u16]>,
    max: Box<[u16]>,
    /// What is drawn before each row.
    lead: Lead,
    /// The cells at their widest, never wrapped.
    widest: AtomicBool,
    generation: AtomicU32,
    /// The widths solved last.
    solved: Mutex<Option<Arc<Solved>>>,
}

impl Grid {
    /// The table's place among its document's tables.
    #[must_use]
    pub fn number(&self) -> u32 {
        self.number
    }

    /// How many columns it has, at least one.
    #[must_use]
    pub fn columns(&self) -> usize {
        usize::from(self.columns)
    }

    /// How many rows it has.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.row_cells.len() - 1
    }

    /// How many of its first rows name the columns.
    #[must_use]
    pub fn header_rows(&self) -> usize {
        self.header_rows as usize
    }

    /// The cells starting in row `row`, left to right; none past the rows.
    #[must_use]
    pub fn row_cells(&self, row: usize) -> &[GridCell] {
        match (self.row_cells.get(row), self.row_cells.get(row + 1)) {
            (Some(&from), Some(&to)) => {
                &self.cells[from as usize..to as usize]
            }
            _ => &[],
        }
    }

    /// Each column: whether it holds numbers.
    #[must_use]
    pub fn numeric(&self) -> &[bool] {
        &self.numeric
    }

    /// The bytes it takes from the heap, the widths it keeps solved included:
    /// for a document keeping its tables within a budget.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        size_of::<Grid>()
            + self.row_cells.len() * size_of::<u32>()
            + self.cells.len() * size_of::<GridCell>()
            + self.occupant.len() * size_of::<u32>()
            + self.numeric.len()
            + (self.min.len() + self.max.len()) * size_of::<u16>()
            + self.lead.heap_bytes()
            + size_of::<Solved>()
            + self.columns() * size_of::<u16>()
    }

    /// What is drawn before each of its rows (a quote's bar, a list's
    /// indent); empty for a table nothing holds.
    #[must_use]
    pub fn lead(&self) -> &Lead {
        &self.lead
    }

    /// The columns of its lead drawn before its rows in a text area
    /// `text_width` cells wide: all of them, or as a formed line's lead,
    /// at most what leaves the table [`MIN_TEXT_COLS`] or half the text
    /// when that is narrower.
    #[must_use]
    pub fn lead_cols(&self, text_width: u16) -> u16 {
        let width = text_width.max(1);
        self.lead
            .cols()
            .min(width - MIN_TEXT_COLS.min(width.div_ceil(2)))
    }

    /// The glyphs of its lead to draw before each of its rows in a text
    /// area `text_width` cells wide, the columns `hscroll` scrolls off left
    /// out: what [`lead_cols`](Grid::lead_cols) cuts from its left, then
    /// those. The table is drawn after them, in a view of the columns they
    /// leave.
    #[must_use]
    pub fn lead_glyphs(
        &self,
        text_width: u16,
        hscroll: u32,
    ) -> LeadGlyphs<'_> {
        let cut = u32::from(self.lead.cols() - self.lead_cols(text_width));
        let skip =
            cut.saturating_add(hscroll).min(u32::from(u16::MAX)) as u16;
        self.lead.row(1, skip)
    }

    /// Whether its cells are at their widest.
    #[must_use]
    pub fn is_widest(&self) -> bool {
        self.widest.load(Ordering::Acquire)
    }

    /// Puts its cells at their widest (each line whole, the table panning
    /// when wider than the text) or fits them to the text again; whether
    /// that changed it. Rows laid out before are laid out anew.
    pub fn set_widest(&self, widest: bool) -> bool {
        let changed = self.widest.swap(widest, Ordering::AcqRel) != widest;
        if changed {
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
        changed
    }

    /// Moves on with every change of how its cells are shown.
    #[must_use]
    pub fn generation(&self) -> u32 {
        self.generation.load(Ordering::Acquire)
    }

    /// Its column widths for a text `text_width` cells wide, its lead
    /// ([`lead_cols`](Grid::lead_cols)), the borders and the gaps between
    /// columns taking theirs:
    ///
    /// - at their widest when its cells are ([`Grid::set_widest`]),
    ///   whatever the width;
    /// - else at their widest when that fits; at their narrowest when even
    ///   that doesn't, the table then wider than the text; otherwise each
    ///   its narrowest and a share of what is left in proportion to how much
    ///   wider it may be (the largest remainders first), so the table is as
    ///   wide as the text.
    ///
    /// Ruled when some cell takes more than one line at them: it has more
    /// than one line, is wider than the columns it spans, or spans rows (else
    /// it would look like a cell over empty ones). The last widths solved are
    /// kept.
    #[must_use]
    pub fn solved(&self, text_width: u16) -> Arc<Solved> {
        self.solved_as(text_width, self.is_widest())
    }

    /// Its column widths for a text `text_width` cells wide, as
    /// [`Grid::solved`] gives them, at their widest when `widest`.
    pub(crate) fn solved_as(
        &self,
        text_width: u16,
        widest: bool,
    ) -> Arc<Solved> {
        let mut last =
            self.solved.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(solved) = &*last
            && solved.width == text_width
            && solved.widest == widest
        {
            return Arc::clone(solved);
        }
        let solved = Arc::new(self.solve(text_width, widest));
        *last = Some(Arc::clone(&solved));
        solved
    }

    fn solve(&self, text_width: u16, widest: bool) -> Solved {
        let columns = self.columns();
        let fixed = u64::from(self.lead_cols(text_width))
            + 2 * u64::from(BORDER)
            + u64::from(COLUMN_GAP) * (columns as u64 - 1);
        let room = u64::from(text_width).saturating_sub(fixed);
        let sum = |widths: &[u16]| {
            widths.iter().map(|&w| u64::from(w)).sum::<u64>()
        };
        let (narrowest, most) = (sum(&self.min), sum(&self.max));
        let widths: Box<[u16]> = if widest || most <= room {
            self.max.clone()
        } else if narrowest >= room {
            self.min.clone()
        } else {
            let mut widths = self.min.clone();
            let more: Vec<u64> = (0..columns)
                .map(|c| u64::from(self.max[c] - self.min[c]))
                .collect();
            share(room - narrowest, &more, |c, extra| {
                widths[c] += extra as u16
            });
            widths
        };
        // Where each column starts, gaps aside: a cell's span from them.
        let mut starts = Vec::with_capacity(columns + 1);
        starts.push(0u64);
        for &w in widths.iter() {
            starts.push(starts[starts.len() - 1] + u64::from(w));
        }
        let ruled = self.cells.iter().any(|cell| {
            let from = usize::from(cell.column);
            let to = from + usize::from(cell.span);
            let gaps = u64::from(COLUMN_GAP) * u64::from(cell.span - 1);
            cell.lines > 1
                || cell.down > 1
                || u64::from(cell.max) > starts[to] - starts[from] + gaps
        });
        Solved {
            width: text_width,
            widest,
            widths,
            ruled,
        }
    }

    /// The columns as a frame shows them at `solved`'s widths, from column
    /// `first` whole ([`ColumnView::panned`] scrolls into it), in a text
    /// area `width` cells wide; with the border counted.
    /// Behind a lead, that is the text area less
    /// [`lead_cols`](Grid::lead_cols), its glyphs drawn that far in.
    #[must_use]
    pub fn view<'a>(
        &'a self,
        solved: &'a Solved,
        first: usize,
        width: u16,
    ) -> ColumnView<'a> {
        ColumnView {
            widths: &solved.widths,
            right_aligned: &self.numeric,
            first,
            into: 0,
            width,
            border: true,
        }
    }

    /// The cell covering row `row`, column `column`; `EMPTY` for none.
    fn occupant(&self, row: usize, column: usize) -> u32 {
        self.occupant[row * self.columns() + column]
    }

    /// Whether a line runs down row `row` between columns `column` and
    /// `column + 1`: two cells meet there (an empty slot is a cell of its
    /// own). None past the rows or the last column.
    pub(crate) fn separates(&self, row: usize, column: usize) -> bool {
        if row >= self.rows() || column + 1 >= self.columns() {
            return false;
        }
        let here = self.occupant(row, column);
        here == EMPTY || here != self.occupant(row, column + 1)
    }

    /// Whether the cell covering row `row`, column `column` ends there, so
    /// a line may run under it: none goes on into the row below.
    pub(crate) fn closes(&self, row: usize, column: usize) -> bool {
        if row + 1 >= self.rows() || column >= self.columns() {
            return true;
        }
        let here = self.occupant(row, column);
        here == EMPTY || here != self.occupant(row + 1, column)
    }
}

impl fmt::Debug for Grid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grid")
            .field("number", &self.number)
            .field("columns", &self.columns)
            .field("rows", &self.rows())
            .field("header_rows", &self.header_rows)
            .field("widest", &self.is_widest())
            .field("generation", &self.generation())
            .finish_non_exhaustive()
    }
}
