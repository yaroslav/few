//! The one-column scrollbar (`--scrollbar`) drawn when a document does not
//! fit the screen.
//!
//! The thumb's length depends only on the screen height and the document's
//! line count, so it never changes while scrolling (and is always shorter
//! than the track); its position follows the share of the bytes above the
//! screen.

use few_term::Frame;
use ratatui_core::layout::Rect;

use super::palette::Role;

/// The thumb's length on a track of `height` rows over a document of
/// `lines` lines: `round(height² / lines)`, at least one cell and, so that
/// it always has a row to move through, at most one cell less
/// than the track (also when the line count is not known yet, `lines == 0`).
#[must_use]
pub fn thumb_len(height: u16, lines: u64) -> u16 {
    if height == 0 {
        return 0;
    }
    let longest = f64::from(height.saturating_sub(1).max(1));
    if lines == 0 {
        return longest as u16;
    }
    let h = f64::from(height);
    (h * h / lines as f64).round().clamp(1.0, longest) as u16
}

/// The thumb's first row for reading position `p` (0 at the start, 1 at
/// the end): the free rows times `p`, rounded.
#[must_use]
pub fn thumb_top(height: u16, len: u16, p: f64) -> u16 {
    let p = if p.is_nan() { 0.0 } else { p.clamp(0.0, 1.0) };
    let free = height.saturating_sub(len);
    (f64::from(free) * p).round() as u16
}

/// Draws a track of `│` in the first column of `area`, with a `█` thumb on
/// rows `top..top + len` of it.
pub fn draw_scrollbar(f: &mut Frame, area: Rect, top: u16, len: u16) {
    let area = area.intersection(f.buf.area);
    let thumb =
        usize::from(top)..usize::from(top).saturating_add(usize::from(len));
    for (i, y) in (area.y..area.bottom()).enumerate() {
        if area.width == 0 {
            break;
        }
        let cell = &mut f.buf[(area.x, y)];
        cell.reset();
        if thumb.contains(&i) {
            cell.set_char('█');
        } else {
            cell.set_char('│').set_style(Role::Secondary.style());
        }
    }
}
