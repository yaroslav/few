//! A frame printed as plain terminal text, for leaving the last page behind
//! in the normal screen.

use std::ops::Range;

use ratatui_core::buffer::Cell;
use ratatui_core::style::{Color, Modifier};

use super::glyph::glyphs;
use super::pen::Pen;
use crate::frame::Frame;
use crate::links::close_link;
use crate::seq::SGR_RESET;

impl Frame {
    /// Appends rows `rows` as plain terminal output, for printing the frame
    /// into the normal screen (emulating `less -X`, which leaves the last
    /// page on the terminal): each row is its glyphs with SGR changes, then
    /// `ESC[0m` and `\r\n`.
    ///
    /// A row's trailing blanks that would show nothing (no background,
    /// reverse, underline or strike-through) are left out, the cells wide
    /// glyphs cover are not printed, and nothing moves the cursor. A symbol
    /// that is a control, takes no columns, or would cross the right edge
    /// prints as one blank column, as [`OutputStage::render`] draws it.
    ///
    /// Every row starts from the default pen, so the terminal's pen should be
    /// the default before the first row (as after leaving the alternate
    /// screen). Rows past the bottom of the frame are ignored.
    ///
    /// Links are written as [`OutputStage::render`] writes them: the OSC 8
    /// that opens a glyph's link before it when another one is open, and
    /// [`LINK_CLOSE`](crate::LINK_CLOSE) before a glyph without one and
    /// before the row's `ESC[0m`, so nothing printed after a row is linked.
    /// Trailing blanks left out take their links with them.
    ///
    /// [`OutputStage::render`]: crate::OutputStage::render
    pub fn write_ansi(&self, rows: Range<u16>, out: &mut Vec<u8>) {
        let links = self.drawn_links();
        for y in rows.start..rows.end.min(self.height()) {
            let row = self.row(y);
            let linked = links.map_or(&[][..], |l| l.row(y));
            let end = printed_width(row);
            let mut pen = Pen::default();
            let mut open = 0;
            for (x, cell, glyph) in glyphs(row).take_while(|&(x, ..)| x < end)
            {
                if let Some(links) = links {
                    links.switch_to(
                        linked.get(x).copied().unwrap_or(0),
                        &mut open,
                        out,
                    );
                }
                let next = Pen::of(cell);
                pen.write_sgr_to(&next, out);
                pen = next;
                out.extend_from_slice(glyph.symbol.as_bytes());
            }
            close_link(&mut open, out);
            out.extend_from_slice(SGR_RESET);
            out.extend_from_slice(b"\r\n");
        }
    }
}

/// Modifiers that show on a blank cell.
const VISIBLE_ON_BLANKS: Modifier = Modifier::REVERSED
    .union(Modifier::UNDERLINED)
    .union(Modifier::CROSSED_OUT);

/// The columns of `row` up to the end of its last glyph that shows
/// something: text, or a blank with a background, reverse, underline or
/// strike-through. A blank with only a foreground, bold, italic, dim, blink
/// or hidden looks like a default blank.
fn printed_width(row: &[Cell]) -> usize {
    glyphs(row)
        .filter(|(_, cell, glyph)| {
            glyph.symbol != " "
                || cell.bg != Color::Reset
                || cell.modifier.intersects(VISIBLE_ON_BLANKS)
        })
        .last()
        .map_or(0, |(x, _, glyph)| x + glyph.width)
}
