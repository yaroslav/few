//! Whether a page is a scan: what shows of its drawing is pictures alone, and
//! they cover nearly all of it. Told by the walk over what a drawing paints,
//! as it counts it.
//!
//! A grid of 64 by 64 cells over the drawing, a row of cells a word, keeps
//! two things: the cells pictures cover (a cell's middle in a picture), and
//! the cells where other paint may show. Other paint marks every cell its box
//! touches, or every cell when where it lands isn't followed (text, a
//! shading, a stroke); an opaque picture painted over it later (one with no
//! mask of any kind, drawn without a soft mask, transparency or a blend)
//! clears the cells that lie wholly inside it. What is left marked shows.
//! Each picture costs a row of work at most per row of cells it lies across;
//! past [`MAX_PICTURES`] the page is no scan.

use hayro::kurbo::{Affine, Point};

/// The cells of the grid over the drawing, each way.
const GRID: usize = 64;

/// The most pictures looked at: a page painting more is no scan.
pub(crate) const MAX_PICTURES: u32 = 4096;

/// A row of the grid with every cell set.
const FULL: u64 = u64::MAX;

/// How near a corner or an edge a line counts as passing through it, in
/// pixels of the drawing: the rounding of a picture placed edge to edge with
/// the page.
const EPSILON: f64 = 1e-6;

/// The largest picture a scan paints: its pixels, and how it is placed on the
/// drawing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Scan {
    /// The picture's size in pixels, as it decodes.
    pub(crate) picture: (u32, u32),
    /// Where the sides of its unit square go on the drawing, in the drawing's
    /// pixels: its transform's linear part.
    pub(crate) placed: [f64; 4],
}

/// What a drawing's walk has seen paint so far, as far as telling a scan
/// goes.
pub(crate) struct Scanning {
    /// The drawing's size in pixels.
    drawing: (u32, u32),
    /// Its cells' size in pixels.
    cell: (f64, f64),
    /// The page is no scan whatever comes: an annotation shows over it, or it
    /// paints more pictures than are looked at.
    over: bool,
    /// Other paint may show anywhere: as if every cell of `shown` were set.
    everywhere: bool,
    /// The cells where other paint may show.
    shown: [u64; GRID],
    /// The cells pictures cover.
    covered: [u64; GRID],
    /// Every cell is covered: pictures add nothing more to it.
    full: bool,
    /// The pictures looked at.
    pictures: u32,
    /// How many times other paint was marked.
    marks: u64,
    /// The picture of most pixels among those meeting the drawing, and those
    /// pixels.
    largest: Option<(u64, Scan)>,
}

impl Scanning {
    pub(crate) fn new(drawing: (u32, u32)) -> Scanning {
        let side = |pixels: u32| f64::from(pixels.max(1)) / GRID as f64;
        Scanning {
            drawing,
            cell: (side(drawing.0), side(drawing.1)),
            over: false,
            everywhere: false,
            shown: [0; GRID],
            covered: [0; GRID],
            full: false,
            pictures: 0,
            marks: 0,
            largest: None,
        }
    }

    /// The page is no scan, whatever it paints from now on.
    pub(crate) fn never(&mut self) {
        self.over = true;
    }

    /// Something that isn't a picture shows, somewhere on the drawing.
    pub(crate) fn shows_anywhere(&mut self) {
        self.everywhere = true;
        self.marks += 1;
    }

    /// How many times other paint was marked so far: a form drawn again shows
    /// again what it showed the first time.
    pub(crate) fn marks(&self) -> u64 {
        self.marks
    }

    /// Something that isn't a picture shows within `bounds` (left, top,
    /// right, bottom, in the drawing's pixels): every cell the box touches is
    /// marked. Gives the rows of cells it looked at.
    pub(crate) fn shows_within(
        &mut self,
        [left, top, right, bottom]: [f64; 4],
    ) -> u64 {
        self.marks += 1;
        if self.over || self.everywhere {
            return 0;
        }
        if ![left, top, right, bottom].iter().all(|v| v.is_finite()) {
            self.shows_anywhere();
            return 0;
        }
        let (width, height) =
            (f64::from(self.drawing.0), f64::from(self.drawing.1));
        if right < 0.0 || bottom < 0.0 || left > width || top > height {
            return 0;
        }
        let index = |at: f64, cell: f64| {
            (at / cell).floor().clamp(0.0, GRID as f64 - 1.0) as usize
        };
        let columns =
            cells(index(left, self.cell.0), index(right, self.cell.0));
        let rows = index(top, self.cell.1)..=index(bottom, self.cell.1);
        let looked = rows.clone().count() as u64;
        for row in rows {
            self.shown[row] |= columns;
        }
        looked
    }

    /// A picture `size` pixels large painted through `ctm` (its unit square
    /// on the drawing), `opaque` when nothing under it shows through (it has
    /// no mask of any kind, and is drawn without a soft mask, transparency or
    /// a blend). One of no area, or wholly off the drawing, paints nothing.
    /// Gives the rows of cells it looked at.
    pub(crate) fn picture(
        &mut self,
        size: (u32, u32),
        ctm: Affine,
        opaque: bool,
    ) -> u64 {
        if self.over {
            return 0;
        }
        self.pictures += 1;
        if self.pictures > MAX_PICTURES {
            self.over = true;
            return 0;
        }
        let [a, b, c, d, e, f] = ctm.as_coeffs();
        let det = a * d - b * c;
        if !([a, b, c, d, e, f].iter().all(|v| v.is_finite())
            && det.abs() > 1e-9)
        {
            return 0;
        }
        let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
            .map(|(x, y)| ctm * Point::new(x, y));
        let low = |side: fn(&Point) -> f64| {
            corners.iter().map(side).fold(f64::MAX, f64::min)
        };
        let high = |side: fn(&Point) -> f64| {
            corners.iter().map(side).fold(f64::MIN, f64::max)
        };
        let (left, top, right, bottom) =
            (low(|p| p.x), low(|p| p.y), high(|p| p.x), high(|p| p.y));
        let (width, height) =
            (f64::from(self.drawing.0), f64::from(self.drawing.1));
        if right <= 0.0 || bottom <= 0.0 || left >= width || top >= height {
            return 0;
        }
        let pixels = u64::from(size.0) * u64::from(size.1);
        if self.largest.is_none_or(|(most, _)| pixels > most) {
            let scan = Scan {
                picture: size,
                placed: [a, b, c, d],
            };
            self.largest = Some((pixels, scan));
        }
        let (cell_w, cell_h) = self.cell;
        // The rows of cells it lies across.
        let first = (top / cell_h).floor().clamp(0.0, GRID as f64) as usize;
        let last = ((bottom / cell_h).ceil().clamp(0.0, GRID as f64)
            as usize)
            .max(first);
        let mut looked = 0;
        if !self.full {
            // A cell is covered when its middle lies in the picture.
            for (row, covered) in
                (first..).zip(&mut self.covered[first..last])
            {
                looked += 1;
                let Some((from, to)) =
                    span(&corners, (row as f64 + 0.5) * cell_h)
                else {
                    continue;
                };
                let first = (from / cell_w - 0.5).ceil().max(0.0);
                let last = (to / cell_w - 0.5).floor().min(GRID as f64 - 1.0);
                if first <= last {
                    *covered |= cells(first as usize, last as usize);
                }
            }
            self.full = self.covered.iter().all(|row| *row == FULL);
        }
        if opaque
            && (self.everywhere || self.shown.iter().any(|row| *row != 0))
        {
            if self.everywhere {
                self.shown = [FULL; GRID];
                self.everywhere = false;
            }
            // A cell is hidden when all of it lies in the picture: the
            // picture is convex, so where it spans both the top and the foot
            // of the cell's row.
            for (row, shown) in (first..).zip(&mut self.shown[first..last]) {
                looked += 1;
                let (upper, lower) =
                    (row as f64 * cell_h, (row + 1) as f64 * cell_h);
                let (Some(at_top), Some(at_foot)) =
                    (span(&corners, upper), span(&corners, lower))
                else {
                    continue;
                };
                let (from, to) =
                    (at_top.0.max(at_foot.0), at_top.1.min(at_foot.1));
                let first = ((from - EPSILON) / cell_w).ceil().max(0.0);
                let last =
                    ((to + EPSILON) / cell_w).floor().min(GRID as f64) - 1.0;
                if first <= last {
                    *shown &= !cells(first as usize, last as usize);
                }
            }
        }
        looked
    }

    /// The page's largest picture, when it is a scan: nothing but pictures
    /// shows, and they cover at least 90% of the drawing.
    pub(crate) fn scan(&self) -> Option<Scan> {
        if self.over
            || self.everywhere
            || self.shown.iter().any(|row| *row != 0)
        {
            return None;
        }
        let covered: usize =
            self.covered.iter().map(|w| w.count_ones() as usize).sum();
        if covered * 10 < GRID * GRID * 9 {
            return None;
        }
        self.largest.map(|(_, scan)| scan)
    }
}

/// The cells from column `first` to column `last` of a row, both included.
fn cells(first: usize, last: usize) -> u64 {
    (FULL >> (63 - (last - first))) << first
}

/// Where the line across the drawing at height `y` meets the quadrilateral of
/// `corners` (each to the next, the last to the first), convex: from its left
/// edge to its right.
fn span(corners: &[Point; 4], y: f64) -> Option<(f64, f64)> {
    let mut from = f64::INFINITY;
    let mut to = f64::NEG_INFINITY;
    let off = |p: &Point| {
        let off = p.y - y;
        if off.abs() < EPSILON { 0.0 } else { off }
    };
    for (i, p) in corners.iter().enumerate() {
        let q = &corners[(i + 1) % 4];
        let (above, below) = (off(p), off(q));
        if above == 0.0 {
            from = from.min(p.x);
            to = to.max(p.x);
        } else if above * below < 0.0 {
            let x = p.x + (q.x - p.x) * (above / (above - below));
            from = from.min(x);
            to = to.max(x);
        }
    }
    (from <= to).then_some((from, to))
}
