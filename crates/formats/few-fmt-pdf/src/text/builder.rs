//! A block's text as its lines come: each character with where it lies, its
//! font's look and the link over it. Lines of a paragraph or a list item are
//! joined; a code line is laid out on its block's columns.

use std::cell::Cell;

use few_doc::StyledLine;
use few_doc::look::DocLooks;
use ratatui_core::style::{Modifier, Style};

use super::code::Grid;
use super::collect::GlyphText;
use super::fonts::FontLook;
use super::lines::Line;
use super::{CharSpot, LineSpot};
use crate::annots::PageLink;

/// The most columns of spaces a line of code is given to line up its glyphs,
/// unless it has more than a quarter as many glyphs.
const MOST_PADDING: usize = 80;

/// How a page's blocks are made: its size in points (which places are
/// fractions of), its body text's size, how fonts' looks show, its web links,
/// and how many more characters its text may hold.
pub(crate) struct Shown<'a> {
    pub(crate) size: (f32, f32),
    pub(crate) body: f32,
    pub(crate) looks: &'a DocLooks,
    pub(crate) links: &'a [PageLink],
    /// How many more characters its blocks may hold; none are added past it.
    pub(crate) left: Cell<usize>,
    /// How many lists its items have made so far: each list's number.
    pub(crate) lists: Cell<u32>,
}

impl Shown<'_> {
    /// Whether its blocks hold all the characters they may.
    pub(crate) fn full(&self) -> bool {
        self.left.get() == 0
    }

    /// Where `points` across the page lies, as a fraction of its width.
    fn x(&self, points: f32) -> f32 {
        (points / self.size.0).clamp(0.0, 1.0)
    }

    /// Where `points` down the page lies, as a fraction of its height.
    pub(crate) fn y(&self, points: f32) -> f32 {
        (points / self.size.1).clamp(0.0, 1.0)
    }
}

/// How a numbered code block writes its lines' numbers: right-aligned to
/// `widest` characters, then `gap` spaces before the code.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Numbering {
    pub(crate) widest: usize,
    pub(crate) gap: usize,
}

/// How many characters `pieces` hold.
pub(crate) fn text_width(pieces: &[super::collect::Piece]) -> usize {
    pieces
        .iter()
        .map(|piece| match &piece.text {
            GlyphText::Char(_) => 1,
            GlyphText::Text(text) => text.chars().count(),
            GlyphText::Space => 0,
        })
        .sum()
}

/// A block's text, made.
pub(crate) struct Built {
    /// Its text in runs of one look and link.
    pub(crate) line: StyledLine,
    pub(crate) lines: Vec<LineSpot>,
    pub(crate) chars: Vec<CharSpot>,
}

/// A block's text as its lines come.
pub(crate) struct TextBuilder<'a> {
    text: String,
    lines: Vec<LineSpot>,
    chars: Vec<CharSpot>,
    /// Each character's look and link (by its place among the page's links),
    /// as `chars` has them.
    looks: Vec<(FontLook, Option<u16>)>,
    /// Runs of spaces put between words or columns (the first's place, and
    /// how many): each takes the look the characters either side share, and
    /// their link when they share one.
    spaces: Vec<(usize, usize)>,
    shown: &'a Shown<'a>,
    /// Where the last line ended, as a fraction of the page's width.
    last_end: f32,
    /// The links that may lie over the line being added.
    near: Vec<u16>,
    /// A look laid over every character's (a running line's dim).
    over: Style,
}

impl<'a> TextBuilder<'a> {
    pub(crate) fn new(shown: &'a Shown<'a>) -> TextBuilder<'a> {
        TextBuilder {
            text: String::new(),
            lines: Vec::new(),
            chars: Vec::new(),
            looks: Vec::new(),
            spaces: Vec::new(),
            shown,
            last_end: 0.0,
            near: Vec::new(),
            over: Style::new(),
        }
    }

    /// The same, every character's look with `over` laid over it.
    pub(crate) fn over(self, over: Style) -> TextBuilder<'a> {
        TextBuilder { over, ..self }
    }

    /// The link over the glyph whose middle is `centre`, among those near the
    /// line.
    fn link_at(&self, centre: (f32, f32)) -> Option<u16> {
        self.near
            .iter()
            .copied()
            .find(|&at| self.shown.links[usize::from(at)].holds(centre))
    }

    /// Takes in `line`: the links lying across its glyphs' heights (few, so
    /// each glyph looks through them), and where it starts in the text and
    /// lies on the page.
    fn start_line(&mut self, line: &Line) {
        self.near.clear();
        if !self.shown.links.is_empty() {
            let (top, bottom) = line.pieces.iter().fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(top, bottom), piece| {
                    (top.min(piece.centre.1), bottom.max(piece.centre.1))
                },
            );
            self.near.extend(
                (0..self.shown.links.len())
                    .filter(|&at| self.shown.links[at].meets(top, bottom))
                    .filter_map(|at| u16::try_from(at).ok()),
            );
        }
        let y = |points: f32| self.shown.y(points);
        let top = y(line.baseline - 0.8 * line.size)
            .max(self.lines.last().map_or(0.0, |l| l.top));
        self.lines.push(LineSpot {
            start: self.text.len() as u32,
            top,
            bottom: y(line.baseline + 0.2 * line.size).max(top),
        });
    }

    /// Adds `line` from its piece `from` on (a list item's first line leaves
    /// its marker out): after a space; or, after a hyphen that follows a
    /// letter or a digit, straight on: a word broken to fit the line is
    /// joined without its hyphen when the line goes on in lower case, and a
    /// hyphen before a capital or a digit (a name, a span of years) is kept.
    pub(crate) fn line(&mut self, line: &Line, from: usize) {
        let pieces = line.pieces.get(from..).unwrap_or_default();
        if !self.text.is_empty() {
            match self.hyphen_at_end() {
                Some(after_letter)
                    if after_letter && starts_in_lower_case(pieces) =>
                {
                    self.text.pop();
                    self.chars.pop();
                    self.looks.pop();
                }
                Some(_) => {}
                None => self.spaced(self.last_end, self.last_end, 1),
            }
        }
        self.add(line, pieces);
    }

    /// Adds `line` after a space, whatever ends the text before it: the next
    /// line along a row.
    pub(crate) fn beside(&mut self, line: &Line) {
        if !self.text.is_empty() {
            let to = self.shown.x(line.x0);
            self.spaced(self.last_end, to.max(self.last_end), 1);
        }
        self.add(line, &line.pieces);
    }

    /// Adds `pieces`, `line`'s, where the text is now.
    fn add(&mut self, line: &Line, pieces: &[super::collect::Piece]) {
        self.start_line(line);
        let mut last_x1: Option<f32> = None;
        for piece in pieces {
            if piece.space_before
                && let Some(end) = last_x1
            {
                let (from, to) = (self.shown.x(end), self.shown.x(piece.x0));
                self.spaced(from, to.max(from), 1);
            }
            self.piece(piece);
            last_x1 = Some(last_x1.map_or(piece.x1, |end| end.max(piece.x1)));
        }
        self.last_end =
            last_x1.map_or(self.last_end, |end| self.shown.x(end));
    }

    /// Adds `line`, a line of code, as a line of its own: each glyph in its
    /// column of `grid`, spaces before it up to there (none where it would go
    /// back), each at the start of the gap it fills, taking no width. The
    /// spaces of a line come to [`MOST_PADDING`] columns, or four for each of
    /// its glyphs, at most: a few glyphs far apart never make long lines of
    /// nothing. In a numbered block (`number`: the line's first glyphs that
    /// are its number, none for a line without, and how the block writes
    /// numbers) the number goes first, in the code look, then the gap, then
    /// the code.
    pub(crate) fn code_line(
        &mut self,
        line: &Line,
        grid: &Grid,
        number: Option<(usize, Numbering)>,
    ) {
        self.start_line(line);
        let mut pieces = line.pieces.as_slice();
        if let Some((figures, numbering)) = number {
            let (digits, code) = pieces.split_at(figures.min(pieces.len()));
            let x = digits.first().map_or(grid.left(), |piece| piece.x0);
            let x = self.shown.x(x);
            let before = numbering.widest.saturating_sub(text_width(digits));
            if before > 0 {
                self.spaced(x, x, before);
            }
            let mut end = x;
            for digit in digits {
                self.piece_in(digit, digit.look.with(FontLook::CODE));
                end = self.shown.x(digit.x1);
            }
            if !code.is_empty() {
                self.spaced(end, end, numbering.gap);
            }
            pieces = code;
        }
        let mut column = 0;
        let mut padding = MOST_PADDING.max(4 * pieces.len());
        let mut gap_start = self.shown.x(grid.left());
        for piece in pieces {
            let wanted = grid.column(piece.x0);
            if wanted > column && padding > 0 {
                let spaces = (wanted - column).min(padding);
                self.spaced(gap_start, gap_start, spaces);
                padding -= spaces;
                column += spaces;
            }
            column += self.piece(piece);
            gap_start = self.shown.x(piece.x1);
        }
    }

    /// Adds `piece`'s characters; how many.
    fn piece(&mut self, piece: &super::collect::Piece) -> usize {
        self.piece_in(piece, piece.look)
    }

    /// Adds `piece`'s characters in `look`; how many.
    fn piece_in(
        &mut self,
        piece: &super::collect::Piece,
        look: FontLook,
    ) -> usize {
        let (x0, x1) = (self.shown.x(piece.x0), self.shown.x(piece.x1));
        let look = (look, self.link_at(piece.centre));
        match &piece.text {
            GlyphText::Char(c) => {
                self.push(*c, x0, x1, look);
                1
            }
            GlyphText::Text(text) => {
                // A ligature's letters share its width.
                let count = text.chars().count();
                let step = (x1 - x0) / count as f32;
                for (n, c) in text.chars().enumerate() {
                    let from = x0 + step * n as f32;
                    self.push(c, from, (from + step).min(x1), look);
                }
                count
            }
            GlyphText::Space => 0,
        }
    }

    /// `count` spaces between words or columns, each from `x0` to `x1`.
    fn spaced(&mut self, x0: f32, x1: f32, count: usize) {
        let first = self.chars.len();
        for _ in 0..count {
            if !self.push(' ', x0, x1, (FontLook::PLAIN, None)) {
                break;
            }
        }
        if self.chars.len() > first {
            self.spaces.push((first, self.chars.len() - first));
        }
    }

    /// Adds `c`, unless the page's text holds all it may; whether it did.
    fn push(
        &mut self,
        c: char,
        x0: f32,
        x1: f32,
        look: (FontLook, Option<u16>),
    ) -> bool {
        let left = self.shown.left.get();
        if left == 0 {
            return false;
        }
        self.shown.left.set(left - 1);
        self.chars.push(CharSpot {
            at: self.text.len() as u32,
            x0,
            x1: x1.max(x0),
        });
        self.looks.push(look);
        self.text.push(c);
        true
    }

    /// When the text ends in a hyphen right after a letter or a digit:
    /// whether a letter.
    fn hyphen_at_end(&self) -> Option<bool> {
        let mut back = self.text.chars().rev();
        if !matches!(back.next(), Some('-' | '\u{2010}')) {
            return None;
        }
        let before = back.next().filter(|c| c.is_alphanumeric())?;
        Some(before.is_alphabetic())
    }

    /// The text made: in runs of one look and link, each shown as the page's
    /// looks say, a linked one linked to its link's address.
    pub(crate) fn done(mut self) -> Built {
        for &(first, count) in &self.spaces {
            let before = first
                .checked_sub(1)
                .and_then(|before| self.looks.get(before));
            let after = self.looks.get(first + count);
            if let (Some(&before), Some(&after)) = (before, after) {
                let link = if before.1 == after.1 { before.1 } else { None };
                let shared = (before.0.shared(after.0), link);
                self.looks[first..first + count].fill(shared);
            }
        }
        let mut line = StyledLine::default();
        let mut run: Option<(usize, (FontLook, Option<u16>))> = None;
        let shown = self.shown;
        let over = self.over;
        let push =
            |line: &mut StyledLine,
             text: &str,
             (look, link): (FontLook, Option<u16>)| {
                let style = style(look, shown.looks).patch(over);
                match link.and_then(|at| shown.links.get(usize::from(at))) {
                    Some(link) => line.push_linked(text, style, &link.uri),
                    None => line.push(text, style),
                }
            };
        for (spot, &look) in self.chars.iter().zip(&self.looks) {
            let at = spot.at as usize;
            match run {
                Some((_, same)) if same == look => {}
                Some((start, before)) => {
                    push(&mut line, &self.text[start..at], before);
                    run = Some((at, look));
                }
                None => run = Some((at, look)),
            }
        }
        if let Some((start, look)) = run {
            push(&mut line, &self.text[start..], look);
        }
        Built {
            line,
            lines: self.lines,
            chars: self.chars,
        }
    }
}

/// How text in a font of `look` shows: bold, italic, and in a fixed-width
/// font in the code look.
fn style(look: FontLook, looks: &DocLooks) -> Style {
    let mut style = if look.fixed() {
        looks.code
    } else {
        Style::new()
    };
    if look.bold() {
        style = style.add_modifier(Modifier::BOLD);
    }
    if look.italic() {
        style = style.add_modifier(Modifier::ITALIC);
    }
    style
}

/// Whether the text of `pieces` starts with a lower-case letter.
fn starts_in_lower_case(pieces: &[super::collect::Piece]) -> bool {
    let first = pieces.iter().find_map(|piece| match &piece.text {
        GlyphText::Char(c) => Some(*c),
        GlyphText::Text(text) => text.chars().next(),
        GlyphText::Space => None,
    });
    first.is_some_and(char::is_lowercase)
}
