//! What the pictures drawn over the cells left on the screen: each cell
//! that shows a cell of a picture says which, so a cell that already shows
//! what the next frame wants is not drawn again, and a shift of the screen
//! carries that along.

use ratatui_core::buffer::Cell;
use ratatui_core::layout::Rect;

use super::glyph::Glyph;
use super::pen::Pen;
use super::{OutputStage, cursor};
use crate::frame::Frame;
use crate::picture::{Layer, Picture};
use crate::seq::push_csi;

/// A cell of a picture: which picture, its column and its row, and where
/// the terminal keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PictureCell {
    id: u64,
    col: u16,
    row: u32,
    layer: Layer,
}

/// What each cell of the screen shows of a picture, row after row (`None`:
/// a frame's cell, drawn as such). Empty while no cell shows one.
#[derive(Debug, Default)]
pub(super) struct Painted {
    width: usize,
    cells: Vec<Option<PictureCell>>,
    /// What the frame being drawn wants each cell to show (scratch).
    wanted: Vec<Option<PictureCell>>,
    /// The cells of pictures over the cells ([`Layer::Overlay`]) that the
    /// frame being drawn takes back, and those pictures (scratch).
    given_back: Vec<bool>,
    given_back_ids: Vec<u64>,
    /// Per row, the column right of the last cell given back there by a
    /// picture over the cells (scratch; empty when there is none).
    given_back_end: Vec<u16>,
    /// The parts of a picture over the cells, in the order they are drawn
    /// (scratch).
    in_order: Vec<Rect>,
}

impl Painted {
    /// Whether any cell shows a picture.
    pub(super) fn any(&self) -> bool {
        !self.cells.is_empty()
    }

    /// Whether any cell shows a picture kept over the cells, which a shift
    /// of the screen would leave behind.
    pub(super) fn holds_overlay(&self) -> bool {
        self.cells
            .iter()
            .any(|c| c.is_some_and(|c| c.layer == Layer::Overlay))
    }

    /// Whether a picture over the cells gives back any cell in the frame
    /// being drawn.
    pub(super) fn gives_back(&self) -> bool {
        !self.given_back_end.is_empty()
    }

    /// The column right of the last cell of row `y` a picture over the
    /// cells gives back in the frame being drawn: they are written, not
    /// erased to the row's end (an erase may leave such a picture). 0 when
    /// there is none.
    pub(super) fn given_back_end(&self, y: u16) -> usize {
        self.given_back_end
            .get(usize::from(y))
            .map_or(0, |&end| usize::from(end))
    }

    /// The frame is drawn: what it gave back is forgotten.
    pub(super) fn frame_done(&mut self) {
        self.given_back_end.clear();
        self.given_back_ids.clear();
    }

    /// The screen was cleared: no cell shows a picture.
    pub(super) fn forget(&mut self) {
        self.cells.clear();
    }

    /// The terminal shifted rows `top..bottom` by `rows` (positive: up),
    /// carrying the pictures' cells along; the rows it vacated show none.
    pub(super) fn shift(&mut self, top: u16, bottom: u16, rows: i16) {
        if self.cells.is_empty() {
            return;
        }
        let height = self.cells.len() / self.width.max(1);
        let (top, bottom) =
            (usize::from(top), usize::from(bottom).min(height));
        if top >= bottom || rows == 0 {
            return;
        }
        let region = &mut self.cells[top * self.width..bottom * self.width];
        let moved =
            usize::from(rows.unsigned_abs()).min(bottom - top) * self.width;
        let vacated = if rows > 0 {
            region.rotate_left(moved);
            let len = region.len();
            &mut region[len - moved..]
        } else {
            region.rotate_right(moved);
            &mut region[..moved]
        };
        vacated.fill(None);
    }
}

impl Picture {
    /// The screen cells of each of its parts, clipped to its area and to
    /// `screen`; for one over the cells, to all of `screen` but its last
    /// row, as the terminal scrolls the screen for a picture that reaches
    /// it.
    pub(super) fn owned(
        &self,
        screen: Rect,
    ) -> impl Iterator<Item = Rect> + '_ {
        let screen = match self.layer {
            Layer::Cells => screen,
            Layer::Overlay => Rect {
                height: screen.height.saturating_sub(1),
                ..screen
            },
        };
        self.parts
            .iter()
            .map(move |part| {
                part.intersection(self.area).intersection(screen)
            })
            .filter(|part| !part.is_empty())
    }

    /// What screen cell `(x, y)` is to show of it.
    fn wanted_at(&self, x: u16, y: u16) -> PictureCell {
        let (col, row) = self.cell_at(x, y);
        PictureCell {
            id: self.id,
            col,
            row,
            layer: self.layer,
        }
    }
}

impl OutputStage {
    /// Hands the cells `next`'s pictures own to them, and takes back those
    /// shown as a picture's that `next` does not give one. An owned cell
    /// counts as showing what `next` holds there, link included, so the
    /// cell diff never draws it; a cell taken back counts as showing
    /// something else, so it is drawn whatever `next` holds. So does either
    /// half of a wide glyph a picture cuts at its edge, left or right: the
    /// terminal breaks it up.
    pub(super) fn own_cells(&mut self, next: &Frame) {
        let screen = next.buf.area;
        let width = usize::from(screen.width);
        let count = width * usize::from(screen.height);
        let p = &mut self.painted;
        p.width = width;
        p.wanted.clear();
        p.wanted.resize(count, None);
        p.given_back.clear();
        p.given_back.resize(count, false);
        p.given_back_ids.clear();
        p.given_back_end.clear();
        for pic in &next.pictures {
            for part in pic.owned(screen) {
                for y in part.top()..part.bottom() {
                    for x in part.left()..part.right() {
                        p.wanted[usize::from(y) * width + usize::from(x)] =
                            Some(pic.wanted_at(x, y));
                    }
                }
            }
        }
        if p.cells.len() != count {
            p.cells.clear();
            p.cells.resize(count, None);
        }
        for (i, (shows, wanted)) in
            p.cells.iter_mut().zip(&p.wanted).enumerate()
        {
            if let Some(cell) = *shows
                && wanted.is_none()
            {
                self.shown.buf.content[i] = unlike(&next.buf.content[i]);
                *shows = None;
                if cell.layer == Layer::Overlay {
                    p.given_back[i] = true;
                    if !p.given_back_ids.contains(&cell.id) {
                        p.given_back_ids.push(cell.id);
                    }
                }
            }
        }
        if !p.given_back_ids.is_empty() && width > 0 {
            p.given_back_end
                .extend(p.given_back.chunks_exact(width).map(|row| {
                    row.iter().rposition(|&g| g).map_or(0, |x| x as u16 + 1)
                }));
        }
        let wide = |shown: &Frame, x: u16, y: u16| {
            Glyph::at(&shown.buf[(x, y)], usize::from(x), width).width > 1
        };
        let links = next.drawn_links();
        for pic in &next.pictures {
            for part in pic.owned(screen) {
                for y in part.top()..part.bottom() {
                    if part.x > 0 && wide(&self.shown, part.x - 1, y) {
                        let left = (part.x - 1, y);
                        self.shown.buf[left] = unlike(&next.buf[left]);
                    }
                    if part.right() < screen.right()
                        && wide(&self.shown, part.right() - 1, y)
                    {
                        let right = (part.right(), y);
                        self.shown.buf[right] = unlike(&next.buf[right]);
                    }
                    for x in part.left()..part.right() {
                        self.shown.buf[(x, y)].clone_from(&next.buf[(x, y)]);
                        if self.links.any() {
                            let id = links.map_or(0, |l| l.id_at(x, y));
                            self.links.set(x, y, id);
                        }
                    }
                }
            }
        }
        if next.pictures.is_empty() {
            self.painted.forget();
        }
    }

    /// Erases, with the default pen, each run of cells a picture over the
    /// cells gives back, before the cell diff writes them: some terminals
    /// take such a picture apart cell by cell under text written over it,
    /// which an erase of the run does in one go.
    pub(super) fn erase_given_back(&mut self, out: &mut Vec<u8>) {
        let p = &self.painted;
        if p.given_back_ids.is_empty() || p.width == 0 {
            return;
        }
        for (y, row) in (0u16..).zip(p.given_back.chunks_exact(p.width)) {
            let mut x = 0;
            while x < row.len() {
                if !row[x] {
                    x += 1;
                    continue;
                }
                let first = x;
                while x < row.len() && row[x] {
                    x += 1;
                }
                self.term.set_pen(Pen::default(), out);
                cursor::move_to(self.term.cursor, (first as u16, y), out);
                push_csi(out, [(x - first) as u32], b'X');
                self.term.cursor = Some((first as u16, y));
            }
        }
    }

    /// Draws each run of rows of `next`'s pictures' parts that does not
    /// show what it should yet: its cells erased with the default pen (a
    /// terminal may keep a cell's text under a picture, to show through
    /// where it is transparent), then the slicer's bytes from the run's top
    /// left corner. A picture over the cells is drawn whole, each part in
    /// one run, when any of it is to be drawn or any of its cells was taken
    /// back. The cursor is not trusted after them.
    pub(super) fn draw_pictures(&mut self, next: &Frame, out: &mut Vec<u8>) {
        let screen = next.buf.area;
        for pic in &next.pictures {
            if pic.layer == Layer::Overlay {
                let disturbed = self.painted.given_back_ids.contains(&pic.id)
                    || pic.owned(screen).any(|part| {
                        (part.top()..part.bottom())
                            .any(|y| !self.row_shows(pic, part, y))
                    });
                if disturbed {
                    // Left to right (see `Layer::Overlay`).
                    let mut parts =
                        std::mem::take(&mut self.painted.in_order);
                    parts.clear();
                    parts.extend(pic.owned(screen));
                    parts.sort_unstable_by_key(|part| (part.x, part.y));
                    for &part in &parts {
                        self.draw_run(pic, part, out);
                    }
                    self.painted.in_order = parts;
                }
                continue;
            }
            for part in pic.owned(screen) {
                let mut y = part.top();
                while y < part.bottom() {
                    if self.row_shows(pic, part, y) {
                        y += 1;
                        continue;
                    }
                    let first = y;
                    while y < part.bottom() && !self.row_shows(pic, part, y) {
                        y += 1;
                    }
                    let run = Rect::new(part.x, first, part.width, y - first);
                    self.draw_run(pic, run, out);
                }
            }
        }
    }

    /// Whether row `y` of `part` shows what `pic` wants there.
    fn row_shows(&self, pic: &Picture, part: Rect, y: u16) -> bool {
        let start = usize::from(y) * self.painted.width;
        (part.left()..part.right()).all(|x| {
            self.painted.cells[start + usize::from(x)]
                == Some(pic.wanted_at(x, y))
        })
    }

    /// Erases the cells of `run` (and, for a picture over the cells, writes
    /// blanks over them: some terminals erase such a picture only under
    /// text written over it) and draws `pic`'s cells there.
    fn draw_run(&mut self, pic: &Picture, run: Rect, out: &mut Vec<u8>) {
        self.term.set_pen(Pen::default(), out);
        for y in run.top()..run.bottom() {
            cursor::move_to(self.term.cursor, (run.x, y), out);
            push_csi(out, [u32::from(run.width)], b'X');
            self.term.cursor = Some((run.x, y));
            if pic.layer == Layer::Overlay {
                out.extend(std::iter::repeat_n(b' ', usize::from(run.width)));
                let end = run.right();
                self.term.cursor = (usize::from(end) < self.painted.width)
                    .then_some((end, y));
            }
        }
        cursor::move_to(self.term.cursor, (run.x, run.y), out);
        let (col, row) = pic.cell_at(run.x, run.y);
        // No column past the most a picture can have.
        let cols = col..col.saturating_add(run.width);
        let bytes = pic.slicer.slice(cols, row..row + u32::from(run.height));
        out.extend_from_slice(&bytes);
        self.term.cursor = None;
        let width = self.painted.width;
        for y in run.top()..run.bottom() {
            for x in run.left()..run.right() {
                self.painted.cells[usize::from(y) * width + usize::from(x)] =
                    Some(pic.wanted_at(x, y));
            }
        }
    }
}

/// A one-column cell whose glyph differs from `cell`'s: drawing `cell`
/// over it always writes it.
fn unlike(cell: &Cell) -> Cell {
    let mut c = Cell::default();
    c.set_symbol(if cell.symbol() == "?" { "!" } else { "?" });
    c
}
