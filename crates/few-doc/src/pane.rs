//! What a viewport reads from, and how it moves between screen rows.

use std::sync::Arc;

use crate::document::Document;
use crate::ids::{Anchor, BlockId};
use crate::layout::{Layout, LayoutOpts};
use crate::layout_cache::LayoutCache;
use crate::search::Direction;

/// What a viewport reads from: the document, its layouts and the layout
/// options.
pub struct Pane<'a> {
    /// The document shown.
    pub doc: &'a dyn Document,
    /// The cache its layouts come from.
    pub layouts: &'a mut LayoutCache,
    /// The options rows are laid out under.
    pub opts: LayoutOpts,
}

/// A screen row of the document: block plus row index within its layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleRow {
    /// The block the row belongs to.
    pub block: BlockId,
    /// The row's index in the block's layout.
    pub row: usize,
}

impl Pane<'_> {
    /// The layout of block `id` under this pane's options, from the cache.
    #[inline]
    pub fn layout(&mut self, id: BlockId) -> Arc<Layout> {
        self.layouts.get(self.doc, id, self.opts)
    }

    /// The row below `at`, if any.
    pub(crate) fn step_down(&mut self, at: VisibleRow) -> Option<VisibleRow> {
        let rows = self.layout(at.block).rows.len();
        if at.row + 1 < rows {
            return Some(VisibleRow {
                row: at.row + 1,
                ..at
            });
        }
        self.doc
            .next(at.block)
            .map(|block| VisibleRow { block, row: 0 })
    }

    /// The row above `at`, if any.
    pub(crate) fn step_up(&mut self, at: VisibleRow) -> Option<VisibleRow> {
        if at.row > 0 {
            return Some(VisibleRow {
                row: at.row - 1,
                ..at
            });
        }
        let block = self.doc.prev(at.block)?;
        let rows = self.layout(block).rows.len();
        Some(VisibleRow {
            block,
            row: rows.saturating_sub(1),
        })
    }

    /// Up to `n` rows from `from` in `dir`: where it stopped and how many
    /// rows it moved.
    pub(crate) fn walk(
        &mut self,
        mut from: VisibleRow,
        n: u64,
        dir: Direction,
    ) -> (VisibleRow, u64) {
        let mut moved = 0;
        while moved < n {
            let next = match dir {
                Direction::Forward => self.step_down(from),
                Direction::Backward => self.step_up(from),
            };
            match next {
                Some(next) => from = next,
                None => break,
            }
            moved += 1;
        }
        (from, moved)
    }

    /// The row holding `a.offset`.
    pub(crate) fn row_of(&mut self, a: Anchor) -> VisibleRow {
        let row = self.layout(a.block).row_containing(a.offset);
        VisibleRow {
            block: a.block,
            row,
        }
    }

    /// The reading position at the start of row `at`.
    pub(crate) fn anchor_of(&mut self, at: VisibleRow) -> Anchor {
        let offset = self
            .layout(at.block)
            .rows
            .get(at.row)
            .map_or(0, |r| r.start);
        Anchor {
            block: at.block,
            offset,
        }
    }

    /// Whether the whole document fits `height` rows (stops counting after
    /// `height + 1`).
    #[must_use]
    pub fn fits_one_screen(&mut self, height: u16) -> bool {
        let Some(first) = self.doc.first() else {
            return true;
        };
        let start = VisibleRow {
            block: first,
            row: 0,
        };
        // `height` further steps would mean `height + 1` rows exist.
        let (_, moved) =
            self.walk(start, u64::from(height), Direction::Forward);
        moved < u64::from(height)
    }
}
