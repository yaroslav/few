//! A composed screen.

use std::ops::Range;
use std::sync::Arc;

use ratatui_core::buffer::{Buffer, Cell};
use ratatui_core::layout::Rect;

use crate::links::Links;
use crate::picture::Picture;

/// One screen's worth of cells: what the output stage makes the terminal
/// show.
///
/// A grapheme of display width 2 occupies its cell and covers the next one;
/// whatever the covered cell holds is ignored (`Buffer::set_string` resets it
/// to a default blank), its link included: the terminal links both cells
/// with the link of the grapheme's own cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// The cells; its area's origin is always (0, 0), the top-left cell of
    /// the screen.
    pub buf: Buffer,
    /// Graphics protocol commands for this frame only (sending, placing or
    /// deleting images), written before the cells in this order. Empty for
    /// text.
    pub graphics: Vec<Graphic>,
    /// Pictures drawn over the cells (iTerm2's inline images), drawn after
    /// them where the screen does not show them yet. Empty for text.
    pub pictures: Vec<Picture>,
    /// Where the cells link to, written as hyperlinks the terminal opens on
    /// its own click. Made the frame's size by [`Frame::new`]; the links of
    /// a frame whose `buf` was resized since are not drawn.
    pub links: Links,
}

/// Bytes of a terminal graphics protocol, written with the cursor at `at`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Graphic {
    /// Where the cursor goes before the bytes: column, row.
    pub at: (u16, u16),
    /// The command, as the protocol wants it.
    pub bytes: Arc<[u8]>,
}

impl Frame {
    /// A `w` × `h` frame of default blank cells, without graphics, pictures
    /// or links.
    #[must_use]
    pub fn new(w: u16, h: u16) -> Self {
        Self {
            buf: Buffer::empty(Rect::new(0, 0, w, h)),
            graphics: Vec::new(),
            pictures: Vec::new(),
            links: Links::new(w, h),
        }
    }

    /// Its links, if the output draws them: any cell holds one, and the
    /// table is the frame's size.
    pub(crate) fn drawn_links(&self) -> Option<&Links> {
        (!self.links.is_empty() && self.links.fits(self.buf.area))
            .then_some(&self.links)
    }

    /// Width in columns.
    #[must_use]
    pub fn width(&self) -> u16 {
        self.buf.area.width
    }

    /// Height in rows.
    #[must_use]
    pub fn height(&self) -> u16 {
        self.buf.area.height
    }

    /// The cells of row `y`, left to right.
    ///
    /// # Panics
    ///
    /// If `y` is at or past the bottom of a frame at least one column wide;
    /// with overflow checks on, also if `y` is `u16::MAX`.
    pub(crate) fn row(&self, y: u16) -> &[Cell] {
        &self.buf.content[self.cells(y..y + 1)]
    }

    /// The cells of row `y`, left to right, for changing them.
    ///
    /// # Panics
    ///
    /// If `y` is at or past the bottom of a frame at least one column wide;
    /// with overflow checks on, also if `y` is `u16::MAX`.
    pub(crate) fn row_mut(&mut self, y: u16) -> &mut [Cell] {
        self.rows_mut(y..y + 1)
    }

    /// The cells of `rows`, row after row.
    ///
    /// # Panics
    ///
    /// If `rows` is reversed or ends past the bottom of a frame at least one
    /// column wide.
    fn rows_mut(&mut self, rows: Range<u16>) -> &mut [Cell] {
        let cells = self.cells(rows);
        &mut self.buf.content[cells]
    }

    /// Where the cells of `rows` sit in `buf.content`.
    fn cells(&self, rows: Range<u16>) -> Range<usize> {
        let w = usize::from(self.width());
        usize::from(rows.start) * w..usize::from(rows.end) * w
    }

    /// Moves rows `top..bottom` by `rows`: positive moves content up,
    /// negative down, links along with the cells. Rows left vacant become
    /// `Cell::default()` without links. `bottom` is clamped to the frame; an
    /// empty region or `rows == 0` changes nothing.
    pub fn shift_rows(&mut self, top: u16, bottom: u16, rows: i16) {
        let bottom = bottom.min(self.height());
        if top >= bottom || rows == 0 {
            return;
        }
        let w = usize::from(self.width());
        move_rows(self.rows_mut(top..bottom), w, rows)
            .iter_mut()
            .for_each(Cell::reset);
        self.links.shift_rows(top, bottom, rows);
    }
}

/// Moves the rows of `region`, `width` items each, by `rows` (positive: up)
/// and returns the items of the rows left vacant, for the caller to empty.
pub(crate) fn move_rows<T>(
    region: &mut [T],
    width: usize,
    rows: i16,
) -> &mut [T] {
    let moved = (usize::from(rows.unsigned_abs()) * width).min(region.len());
    if rows > 0 {
        region.rotate_left(moved);
        let len = region.len();
        &mut region[len - moved..]
    } else {
        region.rotate_right(moved);
        &mut region[..moved]
    }
}
