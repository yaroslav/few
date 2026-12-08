//! A page's framed tables in its preview: each pans on its own by whole
//! columns, and through a column wider than the text by half the text at a
//! time, no further than where its right edge shows; `w` and `-S` show them
//! all at their widest or fitted to the window; a search hit shows its
//! column, or itself in a column wider than the text. The text around them
//! never moves sideways.

use few_doc::table::{CellPart, ColumnView};
use few_doc::{Direction, Match};

use super::App;
use crate::ui::{TablePan, framed_view};

impl App {
    /// `←` / `→` in a preview: each framed table on screen takes `count`
    /// steps (one by default) from where it shows (see [`stepped`]); a table
    /// off screen keeps its place. Whether any moved.
    pub(super) fn pan_tables(
        &mut self,
        dir: Direction,
        count: Option<u64>,
    ) -> bool {
        let steps = count.unwrap_or(1);
        let place = self.placement();
        let width = place.left.text_area(place.area, place.opts.width).width;
        // As far as a long line's text scrolls.
        let by = (place.opts.width / 2).max(1);
        let fv = self.file_mut();
        let pans = fv.table_pans.clone();
        let (v, mut p) = fv.parts(place.opts);
        // Each table once, however many of its rows show.
        let mut moves: Vec<(u32, TablePan)> = Vec::new();
        for vr in v.visible_rows(&mut p) {
            let block = p.doc.block(vr.block);
            let Some(grid) =
                block.as_table_row().and_then(|row| row.columns().grid())
            else {
                continue;
            };
            if moves.iter().any(|&(number, _)| number == grid.number()) {
                continue;
            }
            let solved = grid.solved(place.opts.width);
            let (view, _) = framed_view(grid, &solved, &pans, width);
            moves.push((grid.number(), stepped(&view, dir, steps, by)));
        }
        let mut moved = false;
        for (number, pan) in moves {
            moved |= self.set_pan(number, pan);
        }
        moved
    }

    /// Table `number` of the current page shows from `pan`; whether that
    /// moved it.
    fn set_pan(&mut self, number: u32, pan: TablePan) -> bool {
        let fv = self.file_mut();
        let shown = fv.table_pans.get(&number).copied().unwrap_or_default();
        if shown == pan {
            return false;
        }
        fv.table_pans.insert(number, pan);
        fv.pans_moved = fv.pans_moved.wrapping_add(1);
        true
    }

    /// In a preview, shows the column of a framed table's cell holding `m`
    /// whole when it doesn't show whole, with as many columns before it as
    /// fit; in a column wider than the text, shows the hit in it,
    /// `--match-shift` cells in (from the column's start when the hit lies in
    /// its first screen). That table alone moves. Whether it moved.
    pub(super) fn show_hit_in_its_table(&mut self, m: Match) -> bool {
        let place = self.placement();
        let width = place.left.text_area(place.area, place.opts.width).width;
        let fv = self.file_mut();
        let block = fv.doc.block(m.anchor.block);
        let Some(row) = block.as_table_row() else {
            return false;
        };
        let Some(grid) = row.columns().grid() else {
            return false;
        };
        let layout = fv.layouts.get(&*fv.doc, m.anchor.block, place.opts);
        let cell = layout
            .table()
            .and_then(|table| table.cell_of(m.anchor.offset));
        let in_grid = match row.framed_row() {
            Some(few_doc::table::FramedRow::Cells(r)) => {
                grid.row_cells(r as usize)
            }
            _ => &[],
        };
        let Some(column) = cell
            .and_then(|c| in_grid.get(c))
            .map(|c| usize::from(c.column))
        else {
            return false;
        };
        let solved = grid.solved(place.opts.width);
        let (shown, _) = framed_view(grid, &solved, &fv.table_pans, width);
        let number = grid.number();
        let past = shown.most_into(column);
        if past == 0 {
            let first = shown.first_showing(column);
            // From `first` on up to the column itself, the column shows
            // whole.
            if (first..=column).contains(&shown.first) {
                return false;
            }
            return self.set_pan(number, pan_at(first, 0));
        }
        // A column wider than the text: where the hit lies in it, and the
        // cells of it the view holds.
        let room = u32::from(solved.widths[column]) - u32::from(past);
        let alone = grid.view(&solved, column, u16::MAX);
        let (start, end) = (0..layout.rows.len())
            .flat_map(|line| row.framed_glyphs(&layout, line, &alone))
            .filter_map(|g| {
                hit_cells(&alone, column, m, &g.part, g.x, g.width)
            })
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
            .unwrap_or((0, 0));
        let into = u32::from(shown.into);
        if shown.first == column && start >= into && end <= into + room {
            return false;
        }
        let shift = self
            .opts
            .match_shift_columns(room)
            .min(room.saturating_sub(1));
        let into = if end <= room {
            0
        } else {
            start.saturating_sub(shift)
        };
        let into = u16::try_from(into).unwrap_or(u16::MAX).min(past);
        self.set_pan(number, pan_at(column, into))
    }

    /// `w` / `-S` in a preview: its tables show at their widest, each cell's
    /// lines whole (panned to see the rest), or fitted to the window again.
    /// The message says which.
    pub(super) fn toggle_tables_widest(&mut self) -> &'static str {
        let fv = self.file_mut();
        let Some(rendered) = fv.rendered.clone() else {
            return "";
        };
        fv.tables_widest = !fv.tables_widest;
        rendered.set_tables_widest(fv.tables_widest);
        fv.layouts.clear();
        fv.pans_moved = fv.pans_moved.wrapping_add(1);
        if fv.tables_widest {
            "Table cells at their widest"
        } else {
            "Table cells fitted to the window"
        }
    }
}

/// A table showing from column `first`, `into` cells into it.
fn pan_at(first: usize, into: u16) -> TablePan {
    TablePan {
        first: u16::try_from(first).unwrap_or(u16::MAX),
        into,
    }
}

/// Where a table shown in `view` shows from after `steps` steps in `dir`, as
/// far as it goes. A step right goes `by` cells further into the first column
/// shown, while that is wider than the text and its end doesn't show (no
/// further than where it does), and else to the next column, whole or from
/// its start; never past where the table's right edge shows. A step left is
/// its mirror: back towards the column's start, and from there to the column
/// before, whole or from where its end shows.
fn stepped(
    view: &ColumnView,
    dir: Direction,
    steps: u64,
    by: u16,
) -> TablePan {
    let most = view.most_first();
    let (mut first, mut into) = (view.first, view.into);
    for _ in 0..steps {
        let past = view.most_into(first);
        (first, into) = match dir {
            Direction::Forward if into < past => {
                (first, into.saturating_add(by).min(past))
            }
            Direction::Forward if first < most => (first + 1, 0),
            Direction::Backward if into > 0 => {
                (first, into.saturating_sub(by))
            }
            Direction::Backward if first > 0 => {
                (first - 1, view.most_into(first - 1))
            }
            _ => break,
        };
    }
    pan_at(first, into)
}

/// The cells a glyph `part` drawn at `x`, `width` cells wide, in `view` (from
/// column `column` whole) takes of the hit `m`, counted from the column's
/// left edge; `None` for a glyph showing none of it.
fn hit_cells(
    view: &ColumnView,
    column: usize,
    m: Match,
    part: &CellPart,
    x: u32,
    width: u8,
) -> Option<(u32, u32)> {
    let (from, to) = match part {
        CellPart::Text { offset } => (*offset, *offset + 1),
        CellPart::Ellipsis { hidden } if !hidden.is_empty() => {
            (hidden.start, hidden.end)
        }
        _ => return None,
    };
    let end = m.anchor.offset.saturating_add(m.len);
    if to <= m.anchor.offset || from >= end {
        return None;
    }
    let left = view.x_of(column)?;
    let x = x.checked_sub(left)?;
    Some((x, x + u32::from(width)))
}
