//! A table that `-F` prints: measured and drawn as few first shows it, at
//! the terminal's full width.

use std::sync::Arc;

use few_doc::table::{ColumnView, Sheet};
use few_doc::{
    BlockId, Document, ImageZoom, LayoutCache, LayoutOpts, PageMargins, Pane,
    TableOpts, Viewport, Wrap,
};
use few_opts::Options;
use few_term::Frame;
use ratatui_core::layout::Rect;

use crate::app::cell_caps;
use crate::ui::{
    ContentStyle, LinkSource, draw_content_with, draw_table_header,
};

/// A table as few first shows it in a text area as wide as the terminal
/// (no gutter, no scrollbar) and `rows` rows tall: its long cells cut, its
/// columns and rows no larger than the app lets them grow there, its rows
/// ruled as the app rules them, its header above its rows with a rule under
/// it.
pub(super) struct ScreenTable<'d> {
    doc: &'d dyn Document,
    sheet: Arc<dyn Sheet>,
    layouts: LayoutCache,
    opts: LayoutOpts,
    rows: u16,
}

impl<'d> ScreenTable<'d> {
    /// `doc`, when it is a table, on a terminal `w` columns wide whose text
    /// gets `rows` rows, as `opts` say: the links in its cells found unless
    /// they say not to.
    pub(super) fn of(
        doc: &'d dyn Document,
        w: u16,
        rows: u16,
        opts: &Options,
    ) -> Option<ScreenTable<'d>> {
        // The header and a row more than the screen holds, at most.
        let mut layouts = LayoutCache::new(usize::from(rows) + 2);
        layouts.detect_links(opts.links);
        Some(ScreenTable {
            doc,
            sheet: doc.sheet()?,
            layouts,
            opts: LayoutOpts {
                width: w,
                wrap: Wrap::Chop,
                tab_width: opts.tab_width,
                cell_px: (0, 0),
                image_scale: 1,
                image_zoom: ImageZoom::Fit,
                table: TableOpts {
                    rules: doc.sheet()?.columns().ruled(),
                    ..cell_caps(w, rows, opts)
                },
                page_margins: PageMargins::default(),
            },
            rows,
        })
    }

    /// Whether all of it shows on the screen: its header, the rule under it
    /// and its rows (the rule row few leaves blank under the last one
    /// aside) take no more of the text rows, and all its columns, as
    /// wide as they need (see [`ScreenTable::settle`]), show side by side
    /// from the first, none going on past the right edge; and none of its
    /// rows was found by a guess. (Printed, a column past the edge could
    /// never be scrolled to, and one cut at the edge could read as less
    /// than it holds.)
    pub(super) fn fits(&mut self) -> bool {
        let rows = self
            .settle()
            .is_some_and(|taken| taken <= u32::from(self.rows));
        let (widths, right_aligned) = self.widths();
        rows && !self.view(&widths, &right_aligned).goes_on_right()
    }

    /// Draws it into `f`, whose rows are the text rows, from its first row
    /// as [`ScreenTable::fits`] measured it: the header and its rule on top,
    /// the rows below in the widths it settled, the links in all their
    /// cells as `links` gives them. How many rows it drew, down to the last
    /// row's last line: the rule row left blank under it is nothing to
    /// print.
    pub(super) fn draw(
        &mut self,
        f: &mut Frame,
        links: &mut impl LinkSource,
    ) -> u16 {
        // Measured already, it widens nothing more: this lays out what the
        // measuring laid out, in the same widths.
        let _ = self.settle();
        let (widths, right_aligned) = self.widths();
        let view = self.view(&widths, &right_aligned);
        let style = ContentStyle {
            pans: &crate::ui::NO_PANS,
            marks: &[],
            gutter: 0,
            marks_hidden: 0,
            gutter_hidden: 0,
            hscroll: 0,
            highlight: None,
            table: Some(&view),
            // Of the terminal's colours, which nothing has asked for.
            stripe: None,
        };
        let mut pane = Pane {
            doc: self.doc,
            layouts: &mut self.layouts,
            opts: self.opts,
        };
        let area = f.buf.area;
        let header = self.sheet.header();
        let header_rows = header.map_or(0, |id| {
            let rows =
                u16::try_from(pane.layout(id).rows.len()).unwrap_or(u16::MAX);
            rows.saturating_add(1).min(area.height)
        });
        let below = Rect::new(
            area.x,
            area.y + header_rows,
            area.width,
            area.height - header_rows,
        );
        let viewport = Viewport::new(self.doc, below.height);
        draw_content_with(
            f,
            below,
            &viewport,
            &mut pane,
            &style,
            links,
            &mut Vec::new(),
        );
        if let Some(id) = header {
            let pinned = Rect::new(area.x, area.y, area.width, header_rows);
            draw_table_header(f, pinned, &mut pane, id, &style, links);
        }
        let shown = viewport.visible_rows(&mut pane);
        let blank_rule = shown.last().is_some_and(|last| {
            let rule = (pane.layout(last.block).table())
                .is_some_and(|row| row.ruled() && last.row == row.height());
            rule && self.doc.next(last.block).is_none()
        });
        let rows = shown.len() - usize::from(blank_rule);
        header_rows + u16::try_from(rows).unwrap_or(u16::MAX)
    }

    /// The columns' widths under the cap and whether each aligns right, as
    /// they are now.
    fn widths(&self) -> (Vec<u16>, Vec<bool>) {
        let (mut widths, mut right_aligned) = (Vec::new(), Vec::new());
        let cap = self.opts.table.column_cap;
        self.sheet
            .columns()
            .shown(cap, &mut widths, &mut right_aligned);
        (widths, right_aligned)
    }

    /// The columns in `widths` as the screen shows them, from the first.
    fn view<'v>(
        &self,
        widths: &'v [u16],
        right_aligned: &'v [bool],
    ) -> ColumnView<'v> {
        ColumnView {
            widths,
            right_aligned,
            first: 0,
            into: 0,
            width: self.opts.width,
            border: false,
        }
    }

    /// Lays the header and the rows out, the columns widening to what they
    /// need, and again in the widths they widened to, until nothing widens,
    /// as the app settles a frame: wider columns make no row taller, so each
    /// round after the first widens only for rows that come into what the
    /// screen holds, and a round more than the screen has rows is enough.
    /// Once nothing widens, a row on the screen taller than one line rules
    /// the rows, as the app's first frame rules them, and they are laid out
    /// once more. The rows they take, the rule under the header and the rows'
    /// rules included but the blank one under the last row, counted until
    /// they are more than the screen holds;
    /// `None` when a row was made from a guess about where its record starts
    /// (the walk through the records, which tells, runs only in the pager).
    fn settle(&mut self) -> Option<u32> {
        let mut taken = None;
        for _ in 0..=self.rows.saturating_add(1) {
            let (again, tall);
            (taken, again, tall) = self.lay_out();
            let rule = !again && tall && !self.opts.table.rules;
            if !again && !rule {
                break;
            }
            self.opts.table.rules |= rule;
            self.layouts.clear();
        }
        taken
    }

    /// One round of [`ScreenTable::settle`]: the rows taken (`None`: a row
    /// laid out from a guess, in this round or before); whether to go round
    /// again: a column widened, or a row was laid out in other widths than
    /// the columns have now; and whether a row laid out, the header aside,
    /// is taller than one line.
    fn lay_out(&mut self) -> (Option<u32>, bool, bool) {
        let doc = self.doc;
        let columns = Arc::clone(self.sheet.columns());
        let generation = columns.generation();
        let (opts, cap) = (self.opts, self.opts.table.column_cap);
        let (mut again, mut tall) = (false, false);
        let mut measure = |id: BlockId| {
            let layout = self.layouts.get(doc, id, opts);
            let (mut taller, mut ruled) = (false, false);
            if let Some(row) = layout.table() {
                again |= row.generation() != generation;
                again |= columns.widen(row.natural(), cap);
                taller = row.height() > 1;
                ruled = row.ruled();
            }
            let rows = u32::try_from(layout.rows.len()).unwrap_or(u32::MAX);
            (rows, taller, ruled)
        };
        let mut taken = 0u32;
        if let Some(id) = self.sheet.header() {
            taken = measure(id).0.saturating_add(1);
        }
        let mut next = doc.first();
        let mut last_ruled = false;
        while let Some(id) = next
            && taken <= u32::from(self.rows)
        {
            // A tall row starting just below the screen rules nothing that
            // shows: the table doesn't fit then, ruled or not.
            let (rows, taller, ruled) = measure(id);
            tall |= taller;
            taken = taken.saturating_add(rows);
            last_ruled = ruled;
            next = doc.next(id);
        }
        // The table's last row: its rule row, left blank, takes no room.
        if next.is_none() && last_ruled {
            taken -= 1;
        }
        let guessed = self.layouts.first_guess().is_some();
        ((!guessed).then_some(taken), again, tall)
    }
}
