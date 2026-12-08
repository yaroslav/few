//! A document that is one table, as the app shows it: its long cells cut
//! or wrapped, how large its cells may grow, its header pinned above its
//! rows, and its columns widening to what the rows drawn need.
//!
//! Columns only ever widen, and only from what a frame draws: before a
//! frame, the rows on screen and the header are laid out, the columns widen
//! to what their cells measure, and when anything widened every layout goes
//! and the screen is laid out again, until nothing does. Rows laid out
//! ahead never widen anything. The reading position is a place in a row, so
//! the row on top stays on top while the rows change height.
//!
//! The same step rules the table's rows, a dotted rule under each, once a
//! row on screen is taller than one line, so rows of different heights stay
//! apart; that too only goes one way, until the table is read anew or `w`
//! wraps or cuts its cells, when the rows shown decide again.
//!
//! Past where the walk through the records got, rows are found by a guess:
//! once the walk went past the first row laid out from one, every layout
//! goes and the places kept in rows move to where their records start. A
//! row found by a guess may be no record (a line inside a quoted cell), so
//! it widens no column and rules no table: it shows in the columns as they
//! are, and the rows found for sure decide once the walk got there.

use std::sync::Arc;

use few_doc::table::{ColumnView, Sheet, TableColumns};
use few_doc::{
    BlockId, Direction, Document, Layout, LineNumber, Match, TableOpts,
    Viewport, Wrap,
};
use few_opts::Options;
use ratatui_core::layout::Rect;

use super::compose::Placement;
use super::marks::Lines;
use super::{App, FileView};

/// A document that is one table, as its view shows it.
pub(super) struct TableView {
    sheet: Arc<dyn Sheet>,
    /// Long cells wrap within their column; else (at first) they are cut
    /// with `…`.
    pub(super) wrapped: bool,
    /// The leftmost column shown.
    pub(super) first_column: usize,
    /// The columns' widths and alignment as the last frame took them, kept
    /// from frame to frame.
    widths: Vec<u16>,
    right_aligned: Vec<bool>,
}

impl TableView {
    /// The view of `doc` when it is one table, its long cells cut.
    pub(super) fn of(doc: &dyn Document) -> Option<TableView> {
        Some(TableView {
            sheet: doc.sheet()?,
            wrapped: false,
            first_column: 0,
            widths: Vec::new(),
            right_aligned: Vec::new(),
        })
    }

    /// The table's columns, shared by its rows.
    pub(super) fn columns(&self) -> &Arc<TableColumns> {
        self.sheet.columns()
    }

    /// The row naming the columns, which is pinned above the others; `None`
    /// when the first row is data.
    pub(super) fn header(&self) -> Option<BlockId> {
        self.sheet.header()
    }

    /// What the info box tells about the table.
    pub(super) fn facts(&self) -> Vec<(&'static str, String)> {
        self.sheet.facts()
    }

    /// The line of the file row `id` starts on, as far as it is known.
    pub(super) fn source_line(&self, id: BlockId) -> LineNumber {
        self.sheet.source_line(id)
    }

    /// How rows are laid out: wrapped as text wraps (between words with
    /// `--wordwrap`), or cut.
    fn wrap(&self, wordwrap: bool) -> Wrap {
        match (self.wrapped, wordwrap) {
            (false, _) => Wrap::Chop,
            (true, true) => Wrap::Words,
            (true, false) => Wrap::Anywhere,
        }
    }

    /// Takes the columns' widths under `cap`, and their alignment, for a
    /// frame to show; their generation.
    pub(super) fn take_widths(&mut self, cap: u16) -> u32 {
        self.sheet.columns().shown(
            cap,
            &mut self.widths,
            &mut self.right_aligned,
        )
    }

    /// The columns as the frame shows them in a text area `width` cells
    /// wide, in the widths [`take_widths`](TableView::take_widths) took.
    pub(super) fn view(&self, width: u16) -> ColumnView<'_> {
        ColumnView {
            widths: &self.widths,
            right_aligned: &self.right_aligned,
            first: self.first_column,
            into: 0,
            width,
            border: false,
        }
    }

    /// When no column would show in a text area `width` cells wide (the
    /// first one shown lies past the last, the table read anew with fewer),
    /// shows from the furthest one worth scrolling to, in the widths
    /// [`take_widths`](TableView::take_widths) took. Otherwise the first
    /// column stays, even past that one: a window made wider shows more.
    pub(super) fn show_a_column(&mut self, width: u16) {
        if self.first_column >= self.widths.len() {
            self.first_column = self.view(width).most_first();
        }
    }

    /// Moves the first column shown `count` whole columns `dir`ward in a
    /// text area `width` cells wide: left no further than the first column,
    /// right no further than the one from which every column to its right
    /// shows, in the widths [`take_widths`](TableView::take_widths) took
    /// (and never back left, when a wider window already shows more than
    /// that). Whether it moved.
    pub(super) fn move_columns(
        &mut self,
        dir: Direction,
        count: usize,
        width: u16,
    ) -> bool {
        let before = self.first_column;
        self.first_column = match dir {
            Direction::Forward => {
                let most = self.view(width).most_first();
                before.saturating_add(count).min(most).max(before)
            }
            Direction::Backward => before.saturating_sub(count),
        };
        self.first_column != before
    }

    /// Shows column `column` whole, in a text area `width` cells wide and
    /// the widths [`take_widths`](TableView::take_widths) took, with as many
    /// columns before it as fit, when it doesn't show whole now. Whether
    /// the first column shown moved.
    pub(super) fn show_whole(&mut self, column: usize, width: u16) -> bool {
        let first = self.view(width).first_showing(column);
        // From `first` on up to the column itself, the column shows whole
        // (or as much of it as a column wider than the text can).
        if (first..=column).contains(&self.first_column) {
            return false;
        }
        self.first_column = first;
        true
    }
}

impl FileView {
    /// The table its document is now, when it is one, its cells cut or
    /// wrapped as before; shown from the column it was shown from when it
    /// is the same table read anew (`same`), else from its first.
    pub(super) fn table_anew(&mut self, same: bool) {
        let old = self.table.as_ref();
        let wrapped = old.is_some_and(|table| table.wrapped);
        let first_column =
            old.filter(|_| same).map_or(0, |table| table.first_column);
        self.table = TableView::of(&*self.doc).map(|table| TableView {
            wrapped,
            first_column,
            ..table
        });
    }
}

/// `percent` of `n`, at least 1.
fn share(n: u16, percent: u8) -> u16 {
    let part = u32::from(n) * u32::from(percent) / 100;
    u16::try_from(part).unwrap_or(u16::MAX).max(1)
}

/// How large a table's cells may grow in a text area `width` cells wide and
/// `rows` rows tall: a column at most `--table-column-width` of the width
/// wide, a row at most `--table-row-height` of the rows tall (the header's
/// rows included, so they can't change it), each at least one; no rules
/// (the table's columns say whether its rows are ruled).
pub(crate) fn cell_caps(width: u16, rows: u16, opts: &Options) -> TableOpts {
    TableOpts {
        column_cap: share(width, opts.table_column_width),
        row_cap: share(rows, opts.table_row_height),
        rules: false,
    }
}

impl App {
    /// The rows the current file's text is laid out in: the text area's,
    /// less a table's pinned header, which is placed for the window as it is
    /// now (a resize or a switch to a table since the last frame counts).
    pub(super) fn view_height(&mut self) -> u16 {
        if self.file().table.is_none() {
            return self.content_height();
        }
        self.placement().area.height
    }

    /// Lays the current file, a table, out in `place`: its cells cut or
    /// wrapped, a column at most `--table-column-width` of the text's width
    /// wide and a row at most `--table-row-height` of the text area's height
    /// tall (the header's rows included, so they can't change it), its rows
    /// ruled once the table is, and its header pinned on top with a rule
    /// under it while at least two rows show below them. The text is laid
    /// out in the rows left, and the view is that tall.
    pub(super) fn place_table(&mut self, place: &mut Placement) {
        let wordwrap = self.opts.wordwrap;
        let text_rows = place.area.height;
        let caps = cell_caps(place.opts.width, text_rows, &self.opts);
        let fv = &mut self.files[self.current];
        let Some(table) = &fv.table else {
            return;
        };
        place.opts.wrap = table.wrap(wordwrap);
        place.opts.table = TableOpts {
            rules: table.columns().ruled(),
            ..caps
        };
        let header = table.header().map_or(0, |id| {
            let rows = fv.layouts.get(&*fv.doc, id, place.opts).rows.len();
            u16::try_from(rows + 1).unwrap_or(u16::MAX)
        });
        let pinned = if header.saturating_add(2) <= text_rows {
            header
        } else {
            0
        };
        if pinned > 0 {
            let area = place.area;
            place.header =
                Some(Rect::new(area.x, area.y, area.width, pinned));
            place.area = Rect::new(
                area.x,
                area.y + pinned,
                area.width,
                area.height - pinned,
            );
        }
        fv.viewport.set_height(place.area.height);
    }

    /// Before a frame of a table: its columns widen to what the rows on
    /// screen and the pinned header need, its rows are ruled once one on
    /// screen is taller than one line, and the screen is laid out again in
    /// the new widths, until nothing changes (see the module's notes), so
    /// the frame drawn next with nothing changed changes nothing. A row laid
    /// out in other widths than the columns have now is laid out again too,
    /// so a frame draws every row in the widths it shows the columns at.
    pub(super) fn settle_table(&mut self) {
        // Wider columns only make rows shorter, so the rows on screen are
        // never fewer; once they are laid out in the widths they need, only
        // a row coming into view widens anything. A screen holds at most as
        // many rows as the text has, so this many rounds are enough, with
        // one more for the rules, which come once and stay.
        let rounds = usize::from(self.content_height()) + 2;
        for _ in 0..rounds {
            let place = self.placement();
            if !self.widen_columns(&place) {
                break;
            }
            // Rows of other heights (ruled now, or narrower) move the end: a
            // view keeping it goes on showing it.
            if self.follow.keeps_the_end() {
                self.show_the_end();
            }
        }
    }

    /// The current table's columns widen to what the rows `place` shows and
    /// its pinned header need; once nothing widens, its rows are ruled when
    /// one shown (the header aside, which has a rule of its own) is taller
    /// than one line. A row made from a guess about where its record starts
    /// does neither: it may be no record (a line inside a quoted cell, read
    /// as one), and widths and rules only go one way, so it shows in the
    /// columns as they are until the walk finds the records there. When any
    /// of that changed, or a row was laid out in other widths, every layout
    /// goes. Whether they went.
    fn widen_columns(&mut self, place: &Placement) -> bool {
        let fv = &mut self.files[self.current];
        let Some(table) = &fv.table else {
            return false;
        };
        let columns = Arc::clone(table.columns());
        let header = place.header.and(table.header());
        let generation = columns.generation();
        let cap = place.opts.table.column_cap;
        let (v, mut p) = fv.parts(place.opts);
        let (mut widened, mut stale, mut tall) = (false, false, false);
        let mut measure = |layout: &Layout, row_of_rows: bool| {
            if let Some(row) = layout.table() {
                stale |= row.generation() != generation;
                if !row.is_guess() {
                    widened |= columns.widen(row.natural(), cap);
                    tall |= row_of_rows && row.height() > 1;
                }
            }
        };
        if let Some(id) = header {
            measure(&p.layout(id), false);
        }
        let mut last = None;
        for r in v.visible_rows(&mut p) {
            if last.replace(r.block) != Some(r.block) {
                measure(&p.layout(r.block), true);
            }
        }
        // Only rows laid out as they are drawn count: in the widths they
        // need.
        let ruled = tall && !widened && !stale && columns.set_ruled(true);
        let again = widened || stale || ruled;
        if again {
            fv.layouts.clear();
        }
        again
    }

    /// The walk through `file`'s records, a table's, reached `upto`. Rows
    /// laid out from a guess about where their record starts (to be drawn,
    /// or ahead of what is drawn) may start or end elsewhere for sure: once
    /// the walk went past the first of them, every layout goes, and the top
    /// row, the marks, the place before the last jump and where a running
    /// find started move to the start of the record now holding them (a
    /// guess may have started a row inside a record, at a line of a cell).
    /// In the file shown, the last match goes when its row no longer starts
    /// where it did. When the screen shows rows the walk went past from their
    /// guess, a glide ends first and the frame is drawn anew (following, the
    /// view stays at the end); guesses passed off the screen (a visit further
    /// on, say) leave a glide alone, the place it ends at moved as the top
    /// is. Nothing happens while no row was laid out from a guess, nor before
    /// the walk got to the first.
    pub(super) fn settle_guesses(&mut self, file: usize, upto: u64) {
        let Some(fv) = self.files.get(file) else {
            return;
        };
        // A jump's target that a guess started inside a record, and that the
        // walk passed before any layout of it was made from the guess, is
        // laid out as no guess: it stays on top until the next move, which
        // steps to where records start. Telling it here would take asking
        // where the top row's record starts on every report of every table's
        // walk, a read each, for a window as short as a key's own frame.
        let Some(first) =
            fv.layouts.first_guess().filter(|first| first.0 < upto)
        else {
            return;
        };
        let current = file == self.current;
        // Whether the last frame shows rows from the first guess up to where
        // the walk got: rows it went past from their guess.
        let shown = current
            && (self.drawn.filter(|d| d.file() == file))
                .and_then(|d| d.edges())
                .is_some_and(|(top, bottom)| {
                    top.block.0 < upto && bottom.block >= first
                });
        if shown {
            // The glide's rows belong to the rows as they were guessed.
            self.finish_scroll();
        }
        let fv = &mut self.files[file];
        fv.layouts.clear();
        fv.layouts.forget_guesses();
        // Every mark lies inside the file: none goes.
        let _ = fv.recheck_marks(Lines::Moved);
        let top = fv.viewport.top();
        let top = fv.still_there(top).unwrap_or(top);
        fv.viewport = Viewport::at(top, fv.viewport.height());
        if !current {
            return;
        }
        let fv = &self.files[file];
        let starts = |m: &Match| {
            fv.doc.block_holding(m.anchor.block) == Some(m.anchor.block)
        };
        let moved = |at| fv.still_there(at).unwrap_or(at);
        self.search.carry(|m| starts(&m).then_some(m), moved);
        self.pending_pulse = self.pending_pulse.filter(starts);
        self.final_anchor = self.final_anchor.map(moved);
        if !shown {
            return;
        }
        if self.follow.keeps_the_end() {
            self.show_the_end();
        } else {
            self.with_view(|v, p| v.goto(p, top));
        }
        self.dirty = true;
        self.redraw = true;
    }

    /// `w` (and `-S`) in a table: its long cells wrap within their columns,
    /// or are cut again; text files keep their own wrapping. Whether its
    /// rows are ruled is decided again from the rows the next frame shows.
    /// What it says.
    pub(super) fn toggle_table_wrap(&mut self) -> &'static str {
        let Some(table) = &mut self.file_mut().table else {
            return "";
        };
        table.wrapped = !table.wrapped;
        table.columns().set_ruled(false);
        if table.wrapped {
            "Wrapping cells on"
        } else {
            "Wrapping cells off"
        }
    }
}
