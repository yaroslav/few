//! Code: lines set wholly in a fixed-width font, or numbered at their left in
//! another (LaTeX's `listings`, minted's `linenos`). Two or more in a row, at
//! one size, make a code block, each line kept as it is: its indentation and
//! inner spacing rebuilt from where its glyphs lie, in the font's character
//! width, and its empty lines from the gaps between its lines; a numbered
//! line's number before it, right-aligned to the block's widest, the gap
//! between them kept.

use super::collect::GlyphText;
use super::lines::Line;
use super::median;

/// The most empty lines a gap in a code block stands for.
const MOST_EMPTY_LINES: f32 = 2.0;

/// How much of the larger size two lines' sizes may differ by within a code
/// block.
const SIZE_CHANGE: f32 = 0.15;

/// How far, in the line's size, a line's number must stand left of its code
/// to be its number.
const NUMBER_GAP: f32 = 0.3;

/// The most figures a line's number has.
const MOST_FIGURES: usize = 6;

/// Whether `line` is set wholly in a fixed-width font.
pub(crate) fn is_fixed(line: &Line) -> bool {
    !line.pieces.is_empty()
        && line.pieces.iter().all(|piece| piece.look.fixed())
}

/// Whether `line` is set in a fixed-width font but for a few glyphs (a
/// quarter at most), none of them a letter or a digit: a line of code a font
/// lacked a sign for, drawn from another.
pub(crate) fn is_mostly_fixed(line: &Line) -> bool {
    let others: Vec<&super::collect::Piece> = line
        .pieces
        .iter()
        .filter(|piece| !piece.look.fixed())
        .collect();
    let signs = others.iter().all(|piece| match &piece.text {
        GlyphText::Char(c) => !c.is_alphanumeric(),
        GlyphText::Text(text) => !text.chars().any(char::is_alphanumeric),
        GlyphText::Space => true,
    });
    others.len() < line.pieces.len()
        && 4 * others.len() <= line.pieces.len()
        && signs
}

/// How many of `line`'s first glyphs are its number: figures not in a
/// fixed-width font, with either nothing after them or text wholly in a
/// fixed-width font set apart after them. `None` for a line not so numbered.
pub(crate) fn number_of(line: &Line) -> Option<usize> {
    let figures = line
        .pieces
        .iter()
        .take_while(|piece| {
            !piece.look.fixed()
                && match &piece.text {
                    GlyphText::Char(c) => c.is_ascii_digit(),
                    GlyphText::Text(text) => {
                        text.chars().all(|c| c.is_ascii_digit())
                    }
                    GlyphText::Space => false,
                }
        })
        .count();
    if figures == 0 || figures > MOST_FIGURES {
        return None;
    }
    let number = &line.pieces[..figures];
    let code = &line.pieces[figures..];
    let apart = code.first().is_none_or(|first| {
        let end = number
            .iter()
            .map(|piece| piece.x1)
            .fold(f32::NEG_INFINITY, f32::max);
        first.x0 - end >= NUMBER_GAP * line.size
    });
    let fixed = code.iter().all(|piece| {
        piece.look.fixed() || matches!(piece.text, GlyphText::Space)
    });
    (apart && fixed).then_some(figures)
}

/// Whether `line` is a line of code numbered at its left: its number, then
/// code.
pub(crate) fn is_numbered(line: &Line) -> bool {
    number_of(line).is_some_and(|figures| figures < line.pieces.len())
}

/// Whether `line` is nothing but a number, as a numbered code block's empty
/// line is.
pub(crate) fn is_number_alone(line: &Line) -> bool {
    number_of(line).is_some_and(|figures| figures == line.pieces.len())
}

/// Whether `line`, a line of code right after `before`, goes on its code
/// block: its code at the size of `before`'s (a line that is nothing but its
/// number goes on any).
pub(crate) fn goes_on(before: &Line, line: &Line) -> bool {
    match (code_size(before), code_size(line)) {
        (Some(before), Some(size)) => {
            (size - before).abs() <= SIZE_CHANGE * size.max(before)
        }
        _ => true,
    }
}

/// The size of most of `line`'s code, past its number when it has one; `None`
/// for a line that is nothing but its number.
fn code_size(line: &Line) -> Option<f32> {
    let Some(figures) = number_of(line) else {
        return Some(line.size);
    };
    let mut sizes: Vec<f32> = line.pieces[figures..]
        .iter()
        .map(|piece| piece.size)
        .collect();
    median(&mut sizes)
}

/// How many columns from the first a glyph starting a line or a word may lie
/// and give the columns' width a first fit: one guessed a twentieth off is
/// still within half a column.
const NEAR_COLUMNS: f32 = 8.0;

/// A code block's columns: its character's width, from its leftmost glyph on.
pub(crate) struct Grid {
    left: f32,
    width: f32,
}

impl Grid {
    /// The columns of `lines`, a code block's, past the first `numbers[i]`
    /// glyphs of each (its number): the median advance from one glyph's start
    /// to the next one's within a word (fixed columns may be wider than the
    /// font's characters, as `listings` sets them), else the median width of
    /// its one-character glyphs, else (none, or one too narrow for any font's
    /// character) 0.6 of its size. Then fitted to where the lines and their
    /// words start, which lie on the columns even where a word's letters are
    /// spread over its columns unevenly (`listings` again).
    pub(crate) fn of(lines: &[Line], numbers: &[usize]) -> Grid {
        let code = || {
            lines.iter().zip(numbers).flat_map(|(line, &number)| {
                line.pieces.get(number..).unwrap_or_default()
            })
        };
        let left = code().map(|piece| piece.x0).fold(f32::INFINITY, f32::min);
        let mut sizes: Vec<f32> =
            lines.iter().map(|line| line.size).collect();
        let size = median(&mut sizes).unwrap_or(10.0);
        let fit = |width: &f32| width.is_finite() && *width >= 0.25 * size;
        let mut advances: Vec<f32> = lines
            .iter()
            .zip(numbers)
            .flat_map(|(line, &number)| {
                line.pieces
                    .get(number..)
                    .unwrap_or_default()
                    .windows(2)
                    .filter(|pair| {
                        !pair[1].space_before
                            && pair.iter().all(|piece| {
                                matches!(piece.text, GlyphText::Char(_))
                            })
                    })
                    .map(|pair| pair[1].x0 - pair[0].x0)
            })
            .collect();
        let mut widths: Vec<f32> = code()
            .filter(|piece| matches!(piece.text, GlyphText::Char(_)))
            .map(|piece| piece.x1 - piece.x0)
            .collect();
        let width = median(&mut advances)
            .filter(fit)
            .or_else(|| median(&mut widths).filter(fit))
            .unwrap_or(0.6 * size);
        let starts: Vec<f32> = lines
            .iter()
            .zip(numbers)
            .flat_map(|(line, &number)| {
                let code = line.pieces.get(number..).unwrap_or_default();
                code.iter()
                    .enumerate()
                    .filter(|&(at, piece)| at == 0 || piece.space_before)
                    .map(|(_, piece)| piece.x0 - left)
            })
            .collect();
        Grid {
            left,
            width: fitted(width, &starts),
        }
    }

    /// Where its first column starts, in points across the page.
    pub(crate) fn left(&self) -> f32 {
        self.left
    }

    /// How many columns the gap from `x` to its first column takes: one to
    /// sixteen.
    pub(crate) fn columns_to_left(&self, x: f32) -> usize {
        // A float cast saturates, and takes NaN to 0.
        ((self.left - x) / self.width).round().clamp(1.0, 16.0) as usize
    }

    /// The column a glyph starting `x` points across the page goes in.
    pub(crate) fn column(&self, x: f32) -> usize {
        // A float cast saturates: a glyph far off on a page past any width.
        ((x - self.left) / self.width).round().max(0.0) as usize
    }
}

/// `width`, a code block's columns' first guess, fitted to `starts`, how far
/// right of its first column glyphs starting a line or a word lie: from those
/// within a few columns of it (where a wrong guess is still within half a
/// column), then from them all, by few squares. A fit more than a tenth off
/// the guess is no fit.
fn fitted(width: f32, starts: &[f32]) -> f32 {
    let columns = |start: f32, width: f32| (start / width).round();
    let mut near: Vec<f32> = starts
        .iter()
        .filter_map(|&start| {
            let columns = columns(start, width);
            (1.0..=NEAR_COLUMNS)
                .contains(&columns)
                .then_some(start / columns)
        })
        .collect();
    let Some(near) = median(&mut near) else {
        return width;
    };
    let (moments, squares) = starts
        .iter()
        .map(|&start| (start, columns(start, near)))
        .filter(|&(_, columns)| columns >= 1.0)
        .fold((0.0, 0.0), |(moments, squares), (start, columns)| {
            (moments + start * columns, squares + columns * columns)
        });
    let fit = if squares > 0.0 {
        moments / squares
    } else {
        near
    };
    if fit.is_finite() && (fit / width - 1.0).abs() <= 0.1 {
        fit
    } else {
        width
    }
}

/// How far apart a code block's lines (`lines`, at least two) are: the least
/// gap between two of them, which empty lines only ever widen.
pub(crate) fn pitch(lines: &[Line]) -> f32 {
    lines
        .windows(2)
        .map(|pair| pair[1].baseline - pair[0].baseline)
        .fold(f32::INFINITY, f32::min)
}

/// How many empty lines the gap `gap` between two lines of a code block whose
/// lines are `pitch` apart stands for: one for each further pitch, two at
/// most.
pub(crate) fn empty_lines(gap: f32, pitch: f32) -> usize {
    let lines = (gap / pitch).round() - 1.0;
    if lines.is_finite() {
        lines.clamp(0.0, MOST_EMPTY_LINES) as usize
    } else {
        0
    }
}
