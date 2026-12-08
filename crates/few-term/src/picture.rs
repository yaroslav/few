//! Pictures drawn over the cells, outside the cell grid (iTerm2's inline
//! images, sixel): what a frame shows of one, and how the output stage gets
//! the bytes that draw any part of it.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use ratatui_core::layout::Rect;

/// Draws parts of a picture, for the output stage to send.
pub trait Slicer: Send + Sync {
    /// The bytes that draw the picture's cells `cols` × `rows` (columns and
    /// rows of the picture's own cells) over a box exactly that many cells
    /// large, from the cursor on. Nothing when there is nothing to draw.
    /// Bytes the slicer holds (a whole picture drawn once) are lent, not
    /// copied.
    fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Cow<'_, [u8]>;
}

/// Where the terminal keeps a picture's pixels, which decides how the
/// output stage draws, moves and erases it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layer {
    /// In the cells it is drawn over (iTerm2's inline images): a shift of
    /// the screen carries it along with them, and erasing a cell erases
    /// its part of it.
    #[default]
    Cells,
    /// Over the cells, where it was drawn (sixel). Terminals differ in what
    /// moves or erases such a picture: a shift may leave it where it was
    /// (xterm), only text written over it may erase it (xterm), any erase
    /// or new picture that touches it may take all of it away (Konsole),
    /// and one that reaches the screen's last row makes the terminal
    /// scroll. So the screen never shifts while one shows; one never takes
    /// the screen's last row; it is drawn whole whenever any of it is to be
    /// drawn or was taken back; the cells it is drawn over, and those it
    /// gives back, are erased and written over with blanks first; and its
    /// parts are drawn from the left (then from the top), as Konsole takes
    /// away a picture lying right of where an erase on its rows starts: a
    /// part drawn after one to its right, on the same rows, would take
    /// that one away.
    Overlay,
}

/// What a frame shows of a picture drawn over the cells.
///
/// The output stage draws the cells of `parts` that do not already show
/// what they should, a run of rows at a time, after the frame's cells; it
/// never writes them otherwise. A shift of the screen carries the cells
/// along, so rows already shown are not drawn again (in [`Layer::Cells`];
/// see [`Layer::Overlay`] for the other).
#[derive(Clone)]
pub struct Picture {
    /// Names its pixels: a cell that shows a cell of a picture with this id
    /// is not drawn again to show that cell. Another picture, or the same
    /// at another size, takes another id.
    pub id: u64,
    /// The cells it takes on screen: the top left one shows its column
    /// `first_col` in row `first_row`, and the rest follow.
    pub area: Rect,
    /// Its row shown in `area`'s top row.
    pub first_row: u32,
    /// Its column shown in `area`'s left column: past 0 when it is wider
    /// than the screen shows and scrolled sideways.
    pub first_col: u16,
    /// The parts of `area` it owns: all of it, or what is left around
    /// something drawn over it. No glyph of the frame may cross their edges;
    /// what the frame holds in them is not drawn.
    pub parts: Vec<Rect>,
    /// Where the terminal keeps its pixels.
    pub layer: Layer,
    /// Draws its parts.
    pub slicer: Arc<dyn Slicer>,
}

impl Picture {
    /// The cell of the picture that screen cell `(x, y)` of `area` shows:
    /// its column and row.
    pub(crate) fn cell_at(&self, x: u16, y: u16) -> (u16, u32) {
        (
            self.first_col.saturating_add(x - self.area.x),
            self.first_row + u32::from(y - self.area.y),
        )
    }
}

/// The same cells of the same picture.
impl PartialEq for Picture {
    fn eq(&self, other: &Picture) -> bool {
        let cells = |p: &Picture| (p.id, p.area, p.first_row, p.first_col);
        (cells(self), &self.parts, self.layer)
            == (cells(other), &other.parts, other.layer)
    }
}

impl Eq for Picture {}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Picture")
            .field("id", &self.id)
            .field("area", &self.area)
            .field("first_row", &self.first_row)
            .field("first_col", &self.first_col)
            .field("parts", &self.parts)
            .field("layer", &self.layer)
            .finish_non_exhaustive()
    }
}
