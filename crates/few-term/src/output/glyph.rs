//! What a cell shows on the terminal, and how a row's cells group into
//! glyphs.

// No `#[inline]` hints: release builds use one codegen unit and fat LTO, so
// everything here can inline anyway, and the hints made full redraws slower.

use ratatui_core::buffer::{Cell, CellWidth};

/// The text the terminal shows for a cell and the columns it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Glyph<'a> {
    pub(super) symbol: &'a str,
    pub(super) width: usize,
}

impl<'a> Glyph<'a> {
    /// What the terminal shows for `cell` at column `x` of a row `row_width`
    /// cells wide. A symbol that contains a control character, takes no
    /// columns, or would cross the right edge shows as one blank column.
    pub(super) fn at(cell: &'a Cell, x: usize, row_width: usize) -> Self {
        let symbol = cell.symbol();
        let width = match symbol.as_bytes() {
            [b] if !b.is_ascii_control() => 1,
            _ if symbol.chars().any(char::is_control) => 0,
            _ => usize::from(symbol.cell_width()),
        };
        if width == 0 || x + width > row_width {
            Self {
                symbol: " ",
                width: 1,
            }
        } else {
            Self { symbol, width }
        }
    }

    /// Whether terminals may disagree on the columns this glyph takes, so the
    /// cursor position after writing it is uncertain: a grapheme of several
    /// code points (emoji ZWJ and VS16 sequences, flags, keycaps, combining
    /// sequences), which terminals cluster and measure in different ways.
    ///
    /// A single code point is trusted to unicode-width, ambiguous East Asian
    /// width ones such as box drawing `─│` included. Autowrap is off while
    /// the pager runs, so a terminal that disagrees cannot scroll; terminals
    /// configured "ambiguous = wide" are out of scope for now.
    ///
    /// So is an image placeholder: U+10EEEE followed only by combining marks
    /// (the row and column of the image it shows), one column in every
    /// terminal. Not when a joiner or a variation selector follows it.
    pub(super) fn may_vary_in_width(self) -> bool {
        self.symbol.chars().nth(1).is_some() && !self.is_placeholder()
    }

    /// Whether this is U+10EEEE followed only by combining marks.
    // Cold: graphemes of several code points are rare in text, and inlined
    // here the check slows every glyph drawn by about 9 %.
    #[cold]
    fn is_placeholder(self) -> bool {
        let mut chars = self.symbol.chars();
        self.width == 1
            && chars.next() == Some(PLACEHOLDER)
            && !chars.any(joins_or_selects)
    }
}

/// The character of a kitty image placeholder cell.
const PLACEHOLDER: char = '\u{10EEEE}';

/// Characters of no width that are not combining marks: joiners and
/// variation selectors (and tags), which can merge a glyph with the next or
/// change how it is presented.
fn joins_or_selects(c: char) -> bool {
    matches!(
        c,
        '\u{200C}'
            | '\u{200D}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{E0000}'..='\u{E01EF}'
    )
}

/// The glyphs of `row`, left to right, with the column each starts at and the
/// cell it is drawn from. The cells a wide glyph covers are skipped.
pub(super) fn glyphs(
    row: &[Cell],
) -> impl Iterator<Item = (usize, &Cell, Glyph<'_>)> {
    let mut x = 0;
    std::iter::from_fn(move || {
        let cell = row.get(x)?;
        let glyph = Glyph::at(cell, x, row.len());
        let start = x;
        x += glyph.width;
        Some((start, cell, glyph))
    })
}

/// Sets `widths[x]` to the columns of the glyph starting at `x`, or 0 when
/// `x` is covered by a wide glyph to its left.
pub(super) fn layout_row(row: &[Cell], widths: &mut Vec<u16>) {
    widths.clear();
    for (_, _, glyph) in glyphs(row) {
        widths.push(glyph.width as u16);
        widths.extend(std::iter::repeat_n(0, glyph.width - 1));
    }
}
