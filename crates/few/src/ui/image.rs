//! An image's place on screen: kitty placeholder cells, blank cells for a
//! picture drawn over them, or a few centred lines when the image can't be
//! shown.

use few_doc::{ImageFit, Lead};
use few_graphics::{KittyCells, KittyImage};
use few_term::Frame;
use ratatui_core::layout::Rect;
use ratatui_core::style::Style;

use super::palette::Role;
use super::text::{Cols, Cut, shorten};
use super::viewport_widget::ImageRows;

/// Why the terminal shows no image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cannot {
    /// It shows none (or few was told to show none).
    Here,
    /// Asked through tmux, nothing came back: tmux may be keeping its
    /// images, and its answers, out.
    ThroughTmux,
    /// It draws pictures over the cells, which tmux draws over again.
    InsideTmux,
    /// It paints pictures' pixels as they are (sixel), and did not tell
    /// the size of its cells in pixels, so a picture can't be fitted to its
    /// place.
    CellSize,
}

impl Cannot {
    /// What the image's place says.
    fn says(self) -> &'static str {
        match self {
            Cannot::Here => "This terminal can't show images.",
            Cannot::ThroughTmux => {
                "This terminal can't show images (in tmux: set \
                 allow-passthrough on)."
            }
            Cannot::InsideTmux => {
                "This terminal can't show images inside tmux."
            }
            Cannot::CellSize => {
                "This terminal didn't tell its cell size, so few can't \
                 draw images."
            }
        }
    }
}

/// What fills an image's place.
pub enum ImageLook<'a> {
    /// Blank: the image is on its way, or drawn over the cells.
    Blank,
    /// Placeholder cells, each showing its part of the image.
    Kitty(&'a KittyImage),
    /// The placeholder cells of a kitty image placed anew over the image's
    /// place, larger or smaller than it was drawn: the terminal fits the
    /// pixels it holds into them.
    Placed(&'a KittyCells),
    /// The terminal shows no images: the file's `name`, and `about` the
    /// image (`PNG · 1920×1080 px`), and why.
    Note {
        name: &'a str,
        about: &'a str,
        why: Cannot,
    },
    /// The image could not be shown, and why.
    Failed { name: &'a str, reason: &'a str },
    /// Pages `pages` (the first and the last, from 1: a comic's spread holds
    /// two; one alone is both) could not be shown, and why.
    PageFailed { pages: (u64, u64), reason: &'a str },
}

/// Draws the image's rows `rows` in the text area `text`, the image placed
/// as `fit` says and shown from its column `pan` on (a picture wider than
/// the text, scrolled sideways), and returns the cells the image takes.
/// Every cell of those rows is drawn anew, so nothing drawn there before
/// (the edge fade) stays on them.
pub fn draw_image(
    f: &mut Frame,
    text: Rect,
    rows: &ImageRows,
    fit: ImageFit,
    pan: u32,
    look: &ImageLook,
) -> Rect {
    let area = Rect::new(text.x, rows.y, text.width, rows.count)
        .intersection(f.buf.area);
    let first_col = u16::try_from(pan).unwrap_or(u16::MAX).min(fit.cols);
    let image = Rect::new(
        area.x.saturating_add(fit.left),
        area.y,
        fit.cols - first_col,
        area.height,
    )
    .intersection(area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            f.buf[(x, y)].reset();
        }
    }
    match *look {
        ImageLook::Blank => {}
        ImageLook::Kitty(_) | ImageLook::Placed(_) => {
            // One loop, so the cell's write stays inlined in it: a second
            // one of its own made each frame of a picture half as slow
            // again (`frame/pages_scroll_120x40`).
            let cell = |row: u32, col: u16| match *look {
                ImageLook::Placed(cells) => {
                    let row = u16::try_from(row).unwrap_or(u16::MAX);
                    (cells.symbol(row, col), cells.colour())
                }
                ImageLook::Kitty(kitty) => kitty.cell(row, col),
                _ => ("", ratatui_core::style::Color::Reset),
            };
            for (y, row) in (image.y..image.bottom()).zip(rows.first..) {
                for (x, col) in
                    (image.x..image.right()).zip(first_col..fit.cols)
                {
                    let (symbol, id) = cell(row, col);
                    if !symbol.is_empty() {
                        f.buf[(x, y)].set_symbol(symbol).set_fg(id);
                    }
                }
            }
        }
        ImageLook::Note { name, about, why } => {
            let secondary = Role::Secondary.style();
            let cant = why.says();
            // A box shorter than the note keeps what matters most: that the
            // image can't be shown, then what it is.
            let lines: &[(&str, Style)] = match area.height {
                0 => &[],
                1 => &[(cant, secondary)],
                2 => &[(about, secondary), (cant, secondary)],
                _ => &[
                    (name, Role::FileName.style()),
                    (about, secondary),
                    (cant, secondary),
                ],
            };
            centred(f, area, lines);
        }
        ImageLook::Failed { name, reason } => {
            draw_unshown(f, area, "image", name, reason)
        }
        ImageLook::PageFailed { pages, reason } => {
            let line = match pages {
                (first, last) if last > first => {
                    format!("[pages {first}–{last} — {reason}]")
                }
                (page, _) => format!("[page {page} — {reason}]"),
            };
            centred(f, area, &[(&line, Role::Error.style())]);
        }
    }
    image
}

/// Draws a page's rows `rows` as [`draw_image`] draws an image's, every
/// cell of those rows across the text area `text` drawn anew, the page
/// placed as `fit` says in `column` (the text less its margins), which it
/// never reaches past; returns the cells it takes.
pub fn draw_page(
    f: &mut Frame,
    text: Rect,
    column: Rect,
    rows: &ImageRows,
    fit: ImageFit,
    pan: u32,
    look: &ImageLook,
) -> Rect {
    let across = Rect::new(text.x, rows.y, text.width, rows.count)
        .intersection(f.buf.area);
    for y in across.y..across.bottom() {
        for x in across.x..across.right() {
            f.buf[(x, y)].reset();
        }
    }
    draw_image(f, column, rows, fit, pan, look)
}

/// Draws `lead` (a quote's bar, a list's indent) before each of an image's
/// rows `rows` in the text area `text`, in the `cols` columns left of the
/// image, as it goes before each later row of a line: its first columns left
/// out where it takes more.
pub fn draw_lead(
    f: &mut Frame,
    text: Rect,
    rows: &ImageRows,
    lead: &Lead,
    cols: u16,
) {
    let cols = cols.min(text.width);
    let skip = lead.cols().saturating_sub(cols);
    let bottom = (rows.y + rows.count).min(f.buf.area.bottom());
    for y in rows.y..bottom {
        let mut x = 0u16;
        for g in lead.row(1, skip) {
            let width = u16::from(g.width);
            if x + width > cols {
                break;
            }
            f.buf[(text.x + x, y)]
                .set_symbol(g.symbol)
                .set_style(g.style);
            x += width;
        }
    }
}

/// Says in the middle of `area` why the file `name`, `what` it is (an
/// image, a book), can't be shown: `[image: NAME — REASON]`.
pub fn draw_unshown(
    f: &mut Frame,
    area: Rect,
    what: &str,
    name: &str,
    reason: &str,
) {
    let line = format!("[{what}: {name} — {reason}]");
    centred(f, area, &[(&line, Role::Error.style())]);
}

/// Draws why a part of a picture drawn is blank (a comic's page that can't be
/// drawn, beside one that is), `[REASON]` in the middle of `area`, the cells
/// that part takes on screen; returns the cells the words take, which the
/// picture leaves to them.
pub fn draw_unshown_part(f: &mut Frame, area: Rect, reason: &str) -> Rect {
    let area = area.intersection(f.buf.area);
    if area.is_empty() {
        return Rect::default();
    }
    let line = format!("[{reason}]");
    let shown = shorten(&line, usize::from(area.width), Cut::End);
    let cols = shown.cols() as u16;
    let at = Rect::new(
        area.x + (area.width - cols) / 2,
        area.y + area.height.saturating_sub(1) / 2,
        cols,
        1,
    );
    f.buf.set_string(at.x, at.y, &shown, Role::Error.style());
    at
}

/// `lines` one under another in the middle of `area`, each centred, cut at
/// its end where wider than the area.
fn centred(f: &mut Frame, area: Rect, lines: &[(&str, Style)]) {
    let n = lines.len() as u16;
    let top = area.y + area.height.saturating_sub(n) / 2;
    let width = usize::from(area.width);
    for ((text, style), y) in lines.iter().zip(top..area.bottom()) {
        let shown = shorten(text, width, Cut::End);
        let x = area.x + ((width - shown.cols()) / 2) as u16;
        f.buf.set_string(x, y, &shown, *style);
    }
}
