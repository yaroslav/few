//! The output stage: the bytes that turn the terminal's screen, assumed to
//! show the previous frame, into the next frame.
//!
//! When the content scrolled, the terminal first shifts its own screen
//! (a scroll region and deleted or inserted lines). Then each changed glyph
//! gets the OSC 8 hyperlink sequence when its link is not the one open, a
//! cursor move (only if the cursor isn't already there), an SGR delta from
//! the current pen, and its text. A row's trailing run of default blanks is
//! erased with `CSI K` when writing the changed blanks one by one would cost
//! more. Every frame is one synchronized update, so it never shows half
//! drawn.

mod ansi;
pub mod cursor;
mod glyph;
mod links;
mod pen;
mod pictures;

use std::ops::Range;

use ratatui_core::buffer::Cell;
use ratatui_core::layout::Rect;

use crate::frame::{Frame, Graphic};
use crate::links::{LINK_CLOSE, Links, close_link};
use crate::picture::Picture;
use crate::seq::{ERASE_TO_EOL, RESET_SCROLL_REGION, SGR_RESET, push_csi};
use glyph::{Glyph, layout_row};
use links::{LinkedRow, NoLinks, RowLinks, ScreenLinks};
use pen::Pen;
use pictures::Painted;

/// Begins a synchronized update (DEC private mode 2026): the terminal keeps
/// showing the old screen until `SYNC_END`. Terminals without the mode
/// ignore it.
pub const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
/// Ends a synchronized update.
pub const SYNC_END: &[u8] = b"\x1b[?2026l";

/// Rows `top..bottom` (`bottom` exclusive) scrolled by `rows` since the
/// previous frame; positive means the content moved up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shift {
    /// First row of the region.
    pub top: u16,
    /// Row just below the region.
    pub bottom: u16,
    /// How far the content moved: up when positive, down when negative.
    pub rows: i16,
}

impl Shift {
    /// This shift with `bottom` clamped to `height`, if the terminal can do
    /// it: at least one row kept, so a region of two rows or more moved by
    /// fewer rows than it has.
    fn within(self, height: u16) -> Option<Self> {
        let bottom = self.bottom.min(height);
        let rows = self.rows.unsigned_abs();
        (rows > 0 && self.top < bottom && rows < bottom - self.top)
            .then_some(Self { bottom, ..self })
    }
}

/// What the output stage has written so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Bytes the last `render` appended.
    pub bytes_last_frame: usize,
    /// Calls to `render` so far.
    pub frames: u64,
}

/// `RESET_SCROLL_REGION`, `SGR_RESET`, home, erase the display: resets any
/// stale scroll region, resets the pen (cleared cells take the current
/// background), homes the cursor and clears the screen.
const CLEAR_SCREEN: &[u8] = b"\x1b[r\x1b[0m\x1b[H\x1b[2J";

/// Keeps a copy of what the terminal shows and writes each new frame as a
/// cell diff against it.
#[derive(Debug)]
pub struct OutputStage {
    /// The terminal's screen; meaningful only while `screen_known`.
    shown: Frame,
    screen_known: bool,
    /// The cells that show a picture's, and which.
    painted: Painted,
    /// The links the screen's cells carry.
    links: ScreenLinks,
    term: Term,
    /// Per-row glyph widths of `shown` and of the next frame (scratch).
    old_widths: Vec<u16>,
    new_widths: Vec<u16>,
    stats: Stats,
}

impl Default for OutputStage {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputStage {
    /// A stage that knows nothing of the screen: the first `render` clears
    /// it and draws everything.
    #[must_use]
    pub fn new() -> Self {
        Self {
            shown: Frame::new(0, 0),
            screen_known: false,
            painted: Painted::default(),
            links: ScreenLinks::default(),
            term: Term::default(),
            old_widths: Vec::new(),
            new_widths: Vec::new(),
            stats: Stats::default(),
        }
    }

    /// Appends to `out` the bytes that make the terminal show `next`, as one
    /// synchronized update (`SYNC_BEGIN` … `SYNC_END`). When the terminal
    /// already shows `next` and it has no graphics, nothing is appended, not
    /// even the markers.
    ///
    /// The first frame, the first after `invalidate`, and any frame whose
    /// size differs from the previous one start with
    /// `ESC[r ESC[0m ESC[H ESC[2J` and are diffed against a blank screen;
    /// when the screen they replace held links, `LINK_CLOSE` comes before.
    ///
    /// `next.graphics` come after that clear (or the shift below) and before
    /// the cells, so an image is there before any cell that shows it: each
    /// after an absolute move to its `at`, then `ESC[0m`; the cursor is not
    /// trusted after them. The stage keeps no graphics: they are written
    /// for the frame that carries them only.
    ///
    /// The cells `next.pictures` own are never written by the cell diff,
    /// and a row's blank tail is erased with `CSI K` only right of the last
    /// one. After the cells, each run of rows of a picture's part that does
    /// not show what it should yet is erased (`ESC[{n}X` per row, default
    /// pen) and drawn with its slicer's bytes from the run's top left
    /// corner; the cursor is not trusted after them. Cells that showed a
    /// picture and are not given one by `next` are drawn whatever they
    /// hold. A picture kept over the cells ([`Layer::Overlay`](crate::Layer))
    /// never owns the screen's last row, is drawn whole (each part one run)
    /// whenever any of it is to be drawn or was taken back, and has each
    /// run's rows written over with blanks after the erase; the cells it
    /// gives back are erased (`ESC[{n}X` per run of them) before the diff,
    /// and written by it, never erased to the row's end.
    ///
    /// A cell's link (`next.links`) is part of what it shows: a glyph whose
    /// link differs from the one its cell carries is drawn again, and a
    /// linked cell is never erased as a blank. Before a glyph whose link is
    /// not the one open, the OSC 8 that opens it is written (or
    /// [`LINK_CLOSE`](crate::LINK_CLOSE) for none), and a row ends with no
    /// link open, so none is open before `CSI K`, before pictures or
    /// between frames. A frame without links drawn over a screen without
    /// links costs nothing more.
    ///
    /// `shift` says rows `top..bottom` scrolled by `rows` since the previous
    /// frame. It is used when the previous frame is on screen at this size,
    /// `0 < |rows| < bottom − top` (`bottom` clamped to the frame), and no
    /// cell shows a picture kept over the cells: the terminal shifts that
    /// region itself (see `scroll`), pictures' cells too, and the diff only
    /// draws what the shift did not bring along. Otherwise it is ignored.
    /// Either way `next` is drawn exactly; a hint that doesn't match the
    /// content only costs bytes.
    ///
    /// The stage assumes the terminal received everything it appended
    /// before: if the caller fails to deliver all of `out` to the terminal,
    /// it must call `invalidate` before the next `render`.
    pub fn render(
        &mut self,
        next: &Frame,
        shift: Option<Shift>,
        out: &mut Vec<u8>,
    ) {
        let start = out.len();
        out.extend_from_slice(SYNC_BEGIN);
        if !self.screen_known || self.shown.buf.area != next.buf.area {
            self.clear(next.buf.area, out);
        } else if let Some(shift) =
            shift.and_then(|s| s.within(next.height()))
            // The terminal would leave such a picture where it was.
            && !self.painted.holds_overlay()
        {
            self.scroll(shift, out);
        }
        if !next.graphics.is_empty() {
            self.write_graphics(&next.graphics, out);
        }
        let links = next.drawn_links();
        if links.is_some() || self.links.any() {
            self.links.keep(next.width(), next.height());
        }
        let pictured = !next.pictures.is_empty();
        if pictured || self.painted.any() {
            self.own_cells(next);
            self.erase_given_back(out);
        }
        if links.is_none() && !self.links.any() {
            self.diff_rows(next, out);
        } else {
            self.diff_linked_rows(next, links, out);
        }
        if pictured {
            self.draw_pictures(next, out);
        }
        self.painted.frame_done();
        if out.len() == start + SYNC_BEGIN.len() {
            out.truncate(start);
        } else {
            out.extend_from_slice(SYNC_END);
        }
        self.stats = Stats {
            bytes_last_frame: out.len() - start,
            frames: self.stats.frames + 1,
        };
    }

    /// Makes the terminal clear its screen (`CLEAR_SCREEN`) and records a
    /// blank screen of `area` as what it shows, with the default pen, no
    /// link open and the cursor at the home position.
    ///
    /// When the screen may hold links, `LINK_CLOSE` comes first: a write
    /// cut short inside a link (the reason for an `invalidate`) leaves it
    /// open on the terminal, and the clear resets the pen but not the link.
    fn clear(&mut self, area: Rect, out: &mut Vec<u8>) {
        if self.links.any() {
            out.extend_from_slice(LINK_CLOSE);
        }
        out.extend_from_slice(CLEAR_SCREEN);
        self.term.reset(Some((0, 0)));
        self.shown.buf.resize(area);
        self.shown.buf.reset();
        self.painted.forget();
        self.links.forget();
        self.screen_known = true;
    }

    /// Makes the terminal shift rows `top..bottom` by `rows` and records the
    /// result as the screen:
    ///
    /// `ESC[0m`, `ESC[{top+1};{bottom}r`, `ESC[{top+1};1H`, then
    /// `ESC[{n}M` (delete lines: content moves up) when `rows > 0` or
    /// `ESC[{n}L` (insert lines: content moves down) when `rows < 0`, then
    /// `ESC[r`.
    ///
    /// Uses delete/insert line inside a scroll region, not
    /// `CSI S`/`CSI T`, because every VT102 descendant has them (the Linux
    /// console, GNU screen and some terminfo entries lack scroll up/down, and
    /// a terminal that ignored those would silently desynchronize the model).
    /// The explicit move puts the cursor on the region's top row: setting
    /// the region homes it to the screen's top left, and xterm ignores
    /// IL/DL outside the region.
    ///
    /// The pen is reset first so the lines the shift vacates are default
    /// blanks (xterm fills them with the current background). The cursor
    /// ends at the home position, but it is forgotten rather than trusted;
    /// that also leaves any pending-wrap state behind.
    fn scroll(
        &mut self,
        Shift { top, bottom, rows }: Shift,
        out: &mut Vec<u8>,
    ) {
        let first_row = u32::from(top) + 1;
        out.extend_from_slice(SGR_RESET);
        push_csi(out, [first_row, u32::from(bottom)], b'r');
        push_csi(out, [first_row, 1], b'H');
        let line_op = if rows > 0 { b'M' } else { b'L' };
        push_csi(out, [u32::from(rows.unsigned_abs())], line_op);
        out.extend_from_slice(RESET_SCROLL_REGION);
        self.term.reset(None);
        self.shown.shift_rows(top, bottom, rows);
        self.painted.shift(top, bottom, rows);
        self.links.shift(top, bottom, rows);
    }

    /// Writes each graphic after a move to its place, then resets the pen:
    /// the protocol's bytes may leave the cursor anywhere.
    fn write_graphics(&mut self, graphics: &[Graphic], out: &mut Vec<u8>) {
        for g in graphics {
            cursor::move_to(None, g.at, out);
            out.extend_from_slice(&g.bytes);
        }
        out.extend_from_slice(SGR_RESET);
        self.term.reset(None);
    }

    /// Draws every row of `next` that differs from the screen and records it
    /// as shown; neither holds links.
    fn diff_rows(&mut self, next: &Frame, out: &mut Vec<u8>) {
        let floors = self.floors(next);
        for y in 0..next.height() {
            self.diff_row(next, y, floors, NoLinks, out);
        }
    }

    /// [`diff_rows`](Self::diff_rows) when the screen or `next` holds links
    /// (`links`: `next`'s, if drawn). Each row ends with no link open.
    fn diff_linked_rows(
        &mut self,
        next: &Frame,
        links: Option<&Links>,
        out: &mut Vec<u8>,
    ) {
        let floors = self.floors(next);
        let table = links.unwrap_or(&next.links);
        let mut shown = std::mem::take(&mut self.links);
        for y in 0..next.height() {
            let cells = links.map_or(&[][..], |l| l.row(y));
            let row = LinkedRow {
                shown: shown.row(y),
                next: cells,
                links: table,
            };
            if self.diff_row(next, y, floors, row, out) {
                shown.record(y, cells, table);
            }
            close_link(&mut self.term.link, out);
        }
        if links.is_none() {
            // Every linked cell was drawn without one.
            shown.forget();
        }
        self.links = shown;
    }

    /// Whether a row's blank tail may have to stop short of its end: right
    /// of a picture's cells, or of cells a picture gives back. A text
    /// frame's rows may be erased to their ends anywhere.
    fn floors(&self, next: &Frame) -> bool {
        !next.pictures.is_empty() || self.painted.gives_back()
    }

    /// Draws row `y` of `next` where it differs from the screen, its links
    /// as `links` says, and records its cells as shown. Whether it differed.
    fn diff_row<L: RowLinks>(
        &mut self,
        next: &Frame,
        y: u16,
        floors: bool,
        links: L,
        out: &mut Vec<u8>,
    ) -> bool {
        let (old, new) = (self.shown.row(y), next.row(y));
        if old == new && links.same() {
            return false;
        }
        layout_row(old, &mut self.old_widths);
        layout_row(new, &mut self.new_widths);
        let floor = if floors {
            owned_end(&next.pictures, next.buf.area, y)
                .max(self.painted.given_back_end(y))
        } else {
            0
        };
        RowDiff {
            old,
            new,
            old_widths: &self.old_widths,
            new_widths: &self.new_widths,
            y,
            floor,
            links,
        }
        .run(&mut self.term, out);
        self.shown.row_mut(y).clone_from_slice(new);
        true
    }

    /// Forgets what the terminal shows (after another program wrote to it, a
    /// suspend, …): the next `render` redraws everything.
    pub fn invalidate(&mut self) {
        self.screen_known = false;
    }

    /// Forgets where the cursor is (the caller moved it, e.g. into a
    /// prompt), so the next `render` starts with an absolute move. The
    /// screen is still known: only what changed is drawn.
    pub fn forget_cursor(&mut self) {
        self.term.cursor = None;
    }

    /// What has been written so far.
    #[must_use]
    pub fn stats(&self) -> Stats {
        self.stats
    }
}

/// What we know of the terminal beyond its screen.
#[derive(Debug, Default)]
struct Term {
    pen: Pen,
    /// `None` when unknown. Also forgotten after writing the last column
    /// (the terminal is then in the pending-wrap state, where only an
    /// absolute move is safe: another character would wrap, and scroll at
    /// the bottom right) and after a glyph whose width terminals may
    /// disagree on (`Glyph::may_vary_in_width`).
    cursor: Option<(u16, u16)>,
    /// The id of the link open, which the next glyph written takes; 0 for
    /// none. Only the cell diff opens one, and it closes it at each row's
    /// end.
    link: u64,
}

impl Term {
    /// Back to the default pen, with the cursor at `cursor` (`None`:
    /// unknown). No link is open then: the diff left none.
    fn reset(&mut self, cursor: Option<(u16, u16)>) {
        debug_assert_eq!(
            self.link, 0,
            "a link left open outside the cell diff"
        );
        *self = Self {
            pen: Pen::default(),
            cursor,
            link: 0,
        };
    }

    /// Draws the glyph of `cell` at column `x` of row `y`.
    fn put(
        &mut self,
        x: usize,
        y: u16,
        cell: &Cell,
        row_width: usize,
        out: &mut Vec<u8>,
    ) {
        let glyph = Glyph::at(cell, x, row_width);
        cursor::move_to(self.cursor, (x as u16, y), out);
        self.set_pen(Pen::of(cell), out);
        out.extend_from_slice(glyph.symbol.as_bytes());
        let end = x + glyph.width;
        self.cursor = (end < row_width && !glyph.may_vary_in_width())
            .then_some((end as u16, y));
    }

    /// Erases from column `x` of row `y` to the row's end, with the default
    /// pen and no link: an erased cell never carries one.
    fn erase_to_eol(&mut self, x: usize, y: u16, out: &mut Vec<u8>) {
        cursor::move_to(self.cursor, (x as u16, y), out);
        self.set_pen(Pen::default(), out);
        close_link(&mut self.link, out);
        out.extend_from_slice(ERASE_TO_EOL);
        self.cursor = Some((x as u16, y));
    }

    fn set_pen(&mut self, pen: Pen, out: &mut Vec<u8>) {
        self.pen.write_sgr_to(&pen, out);
        self.pen = pen;
    }
}

/// Diffs one row of the screen (`old`) against the next frame (`new`).
///
/// Wide glyphs need no extra bookkeeping. Writing over part of a wide glyph
/// makes the terminal blank all of it, but every cell that glyph covered
/// (width 0) and that starts a glyph in the new row (width ≥ 1) differs by
/// width, so it is redrawn anyway; and glyphs are written left to right, so a
/// cell erased that way is always redrawn after the write that erased it.
/// The same goes for links: a glyph takes the link open when it is written,
/// all of its cells.
struct RowDiff<'a, L> {
    old: &'a [Cell],
    new: &'a [Cell],
    old_widths: &'a [u16],
    new_widths: &'a [u16],
    y: u16,
    /// The blank tail erased with `CSI K` starts here at the earliest:
    /// right of the cells a picture owns.
    floor: usize,
    links: L,
}

impl<L: RowLinks> RowDiff<'_, L> {
    fn run(&self, term: &mut Term, out: &mut Vec<u8>) {
        let w = self.new.len();
        let mut tail = w;
        while tail > self.floor && self.is_default_blank(tail - 1) {
            tail -= 1;
        }
        self.write_dirty(0..tail, term, out);
        // Every glyph from `tail` on is a one-column default blank.
        let Some(first) = (tail..w).find(|&x| self.dirty(x)) else {
            return;
        };
        if self.blank_cost(first) > ERASE_TO_EOL.len() {
            term.erase_to_eol(first, self.y, out);
            return;
        }
        self.write_dirty(first..w, term, out);
    }

    /// Draws each dirty glyph that starts in `cols`; `cols.start` must start
    /// a glyph.
    // Inlined at both call sites in `run`: as a call, the per-glyph loop runs
    // about 2 % slower on a full redraw.
    #[inline(always)]
    fn write_dirty(
        &self,
        cols: Range<usize>,
        term: &mut Term,
        out: &mut Vec<u8>,
    ) {
        let mut x = cols.start;
        while x < cols.end {
            if self.dirty(x) {
                self.links.open(x, term, out);
                term.put(x, self.y, &self.new[x], self.new.len(), out);
            }
            x += usize::from(self.new_widths[x]);
        }
    }

    /// Whether the glyph starting at `x` differs from what the screen shows.
    fn dirty(&self, x: usize) -> bool {
        if self.old_widths[x] != self.new_widths[x] || self.links.differ(x) {
            return true;
        }
        let w = self.new.len();
        let (old, new) = (&self.old[x], &self.new[x]);
        Pen::of(old) != Pen::of(new)
            || Glyph::at(old, x, w).symbol != Glyph::at(new, x, w).symbol
    }

    /// Whether the glyph at `x` is one column of nothing: a blank with the
    /// default pen and no link.
    fn is_default_blank(&self, x: usize) -> bool {
        let cell = &self.new[x];
        self.new_widths[x] == 1
            && !self.links.linked(x)
            && Glyph::at(cell, x, self.new.len()).symbol == " "
            && Pen::of(cell) == Pen::default()
    }

    /// A lower bound on the bytes that writing the dirty blanks from `first`
    /// one by one takes (the move to `first` aside): one per blank, plus at
    /// least four (`ESC[nC`) to skip each gap between them.
    fn blank_cost(&self, first: usize) -> usize {
        let mut cost = 0;
        let mut previous_dirty = true;
        for x in first..self.new.len() {
            let dirty = self.dirty(x);
            if dirty {
                cost += if previous_dirty { 1 } else { 5 };
            }
            previous_dirty = dirty;
        }
        cost
    }
}

/// The column right of the last cell of row `y` that `pictures` own on
/// `screen`; 0 when they own none.
fn owned_end(pictures: &[Picture], screen: Rect, y: u16) -> usize {
    pictures
        .iter()
        .flat_map(|pic| pic.owned(screen))
        .filter(|r| (r.top()..r.bottom()).contains(&y))
        .map(|r| usize::from(r.right()))
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
