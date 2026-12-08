//! The links the terminal's cells carry, as the output stage left them, and
//! what the cell diff asks of a row's links.
//!
//! The diff is generic over [`RowLinks`]: a frame without links drawn over
//! a screen without links goes through [`NoLinks`], which compares and
//! writes nothing.

use super::Term;
use crate::frame::move_rows;
use crate::links::Links;

/// The id of the link each screen cell carries (0: none), row after row.
/// Empty while no cell carries one.
#[derive(Debug, Default)]
pub(super) struct ScreenLinks {
    width: usize,
    ids: Vec<u64>,
}

impl ScreenLinks {
    /// Whether the links are kept: some cell may carry one.
    pub(super) fn any(&self) -> bool {
        !self.ids.is_empty()
    }

    /// No cell carries a link: the screen was cleared, or a frame without
    /// links was drawn over all of them.
    pub(super) fn forget(&mut self) {
        self.ids.clear();
    }

    /// Keeps the links of a `width` × `height` screen from now on; when
    /// none were kept, no cell carries one.
    pub(super) fn keep(&mut self, width: u16, height: u16) {
        let count = usize::from(width) * usize::from(height);
        if self.ids.len() != count {
            self.ids.clear();
            self.ids.resize(count, 0);
        }
        self.width = usize::from(width);
    }

    /// The ids of row `y`'s cells.
    pub(super) fn row(&self, y: u16) -> &[u64] {
        let start = usize::from(y) * self.width;
        &self.ids[start..start + self.width]
    }

    /// Row `y` now carries `next`'s links (`links`' cells of that row,
    /// empty for none).
    pub(super) fn record(&mut self, y: u16, next: &[u32], links: &Links) {
        let start = usize::from(y) * self.width;
        for (x, id) in
            self.ids[start..start + self.width].iter_mut().enumerate()
        {
            *id = links.id(next.get(x).copied().unwrap_or(0));
        }
    }

    /// Cell `(x, y)` counts as carrying the link `id`.
    pub(super) fn set(&mut self, x: u16, y: u16, id: u64) {
        self.ids[usize::from(y) * self.width + usize::from(x)] = id;
    }

    /// The terminal shifted rows `top..bottom` by `rows` (positive: up),
    /// links and all; the rows it vacated carry none.
    pub(super) fn shift(&mut self, top: u16, bottom: u16, rows: i16) {
        let w = self.width;
        if self.ids.is_empty() || w == 0 {
            return;
        }
        let bottom = usize::from(bottom).min(self.ids.len() / w);
        let top = usize::from(top);
        if top >= bottom || rows == 0 {
            return;
        }
        move_rows(&mut self.ids[top * w..bottom * w], w, rows).fill(0);
    }
}

/// What the cell diff knows of a row's links: those the screen's cells
/// carry and those the frame's are to carry.
pub(super) trait RowLinks {
    /// Whether every cell carries the link it is to carry.
    fn same(&self) -> bool;
    /// Whether the glyph at `x` is to carry another link than it does.
    fn differ(&self, x: usize) -> bool;
    /// Whether the frame's cell `x` carries a link.
    fn linked(&self, x: usize) -> bool;
    /// Makes the link open on the terminal the one cell `x` is to carry.
    fn open(&self, x: usize, term: &mut Term, out: &mut Vec<u8>);
}

/// Neither the screen nor the frame holds links.
pub(super) struct NoLinks;

impl RowLinks for NoLinks {
    fn same(&self) -> bool {
        true
    }

    fn differ(&self, _: usize) -> bool {
        false
    }

    fn linked(&self, _: usize) -> bool {
        false
    }

    fn open(&self, _: usize, _: &mut Term, _: &mut Vec<u8>) {}
}

/// A row whose screen or frame holds links.
pub(super) struct LinkedRow<'a> {
    /// The ids the screen's cells carry.
    pub(super) shown: &'a [u64],
    /// The frame's cells of the row in `links` (empty: none).
    pub(super) next: &'a [u32],
    pub(super) links: &'a Links,
}

impl LinkedRow<'_> {
    fn cell(&self, x: usize) -> u32 {
        self.next.get(x).copied().unwrap_or(0)
    }
}

impl RowLinks for LinkedRow<'_> {
    fn same(&self) -> bool {
        (0..self.shown.len()).all(|x| !self.differ(x))
    }

    fn differ(&self, x: usize) -> bool {
        self.shown[x] != self.links.id(self.cell(x))
    }

    fn linked(&self, x: usize) -> bool {
        self.cell(x) != 0
    }

    fn open(&self, x: usize, term: &mut Term, out: &mut Vec<u8>) {
        self.links.switch_to(self.cell(x), &mut term.link, out);
    }
}
