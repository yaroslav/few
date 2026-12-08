//! A page's text, read from what it draws, in two steps. First its lines
//! ([`read_lines`]): its glyphs, each in the look of its font (bold, italic,
//! fixed-width), the runs they make along their baselines, the regions those
//! fall in (columns are split where a gap runs down the page), and in each
//! region its lines. Then what those lines make ([`shape`]): running headers
//! and footers (dim), headings, code, list items and paragraphs, each block
//! shown in the document look.

mod bands;
mod builder;
mod code;
mod collect;
mod fonts;
mod headings;
mod lines;
mod lists;
mod paragraphs;
mod regions;
mod shape;

use std::sync::{Arc, Mutex};

use few_doc::book::{ReadUnit, titled};
use few_doc::{Block, PageRect, StyledLine};
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    Context, InterpreterCache, InterpreterSettings, interpret_page,
};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::Rect;

use crate::annots::{self, PageLink};
use crate::plan::{self, Halt, Unwalked};

pub(crate) use bands::Bands;
pub(crate) use collect::Halted;
#[cfg(feature = "test-support")]
pub(crate) use collect::take_calls_unwanted;
use collect::{Collect, GlyphText};
pub(crate) use fonts::{FontMemo, FontTable, MetFont};
use lines::Line;
pub(crate) use shape::{Near, shape};

/// How far above a place a line's top may lie and still count as at or below
/// it: rounding.
const NEAR: f32 = 0.002;

/// Why a page's text is missing when it would hold too much while it is read.
const TOO_LARGE: &str = "its text is too large to read";

/// Why a page's text is missing when reading it would take too much work.
pub(crate) const TOO_SLOW: &str = "its text would take too long to read";

/// Why a page's text is missing when reading it ran out of time.
pub(crate) const TOO_LATE: &str = "its text took too long to read";

/// What a page says in text, block by block in reading order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageText {
    blocks: Vec<TextBlock>,
    failed: Option<String>,
    glyphs: bool,
}

impl PageText {
    /// The page's blocks, in reading order.
    #[must_use]
    pub fn blocks(&self) -> &[TextBlock] {
        &self.blocks
    }

    /// Why its text couldn't be read, when it couldn't.
    #[must_use]
    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Whether the page draws any glyph: a space or one never painted (text a
    /// scanner read, laid over its picture) counts.
    #[must_use]
    pub fn has_glyphs(&self) -> bool {
        self.glyphs
    }

    /// Its lines that hold text, in reading order, each with its block.
    fn text_lines(&self) -> impl Iterator<Item = (usize, &LineSpot)> {
        self.blocks
            .iter()
            .enumerate()
            .filter(|(_, block)| block.kind().holds_text())
            .flat_map(|(n, block)| {
                block.lines().iter().map(move |line| (n, line))
            })
    }
}

impl ReadUnit for PageText {
    /// A page whose text couldn't be read, for `reason`.
    fn failed_for(reason: &str) -> PageText {
        PageText {
            failed: Some(reason.to_owned()),
            ..PageText::default()
        }
    }

    fn failed(&self) -> Option<&str> {
        PageText::failed(self)
    }

    fn len(&self) -> usize {
        self.blocks.len()
    }

    fn block(&self, n: usize) -> Arc<Block> {
        Arc::clone(self.blocks[n].block())
    }

    /// All but a blank line and a heading's rule.
    fn holds_text(&self, n: usize) -> bool {
        self.blocks[n].kind().holds_text()
    }

    fn text(&self, n: usize) -> &str {
        self.blocks[n].text()
    }

    /// Whether the page draws any glyph.
    fn has_text(&self) -> bool {
        self.glyphs
    }

    /// The top of the line of block `n` that holds `offset`; the page's top
    /// for a block it doesn't have, or one with no lines.
    fn place_of(&self, n: usize, offset: u32) -> f32 {
        let Some(block) = self.blocks.get(n) else {
            return 0.0;
        };
        let lines = block.lines();
        let line = lines
            .iter()
            .rev()
            .find(|line| line.start <= offset)
            .or(lines.first());
        line.map_or(0.0, |line| line.top)
    }

    /// The start of the first line, in reading order, whose top is at or
    /// below `y`, blank lines passed over.
    fn text_at(&self, y: f32) -> Option<(usize, u32)> {
        self.text_lines()
            .find(|(_, line)| line.top >= y - NEAR)
            .map(|(n, line)| (n, line.start))
    }

    /// The start of its last line, in reading order, blank lines passed over.
    fn last_line(&self) -> Option<(usize, u32)> {
        self.text_lines().last().map(|(n, line)| (n, line.start))
    }

    /// Its headings told by their size, each with its title.
    fn headings(&self) -> Vec<(u8, usize, Box<str>)> {
        let headings =
            self.blocks.iter().enumerate().filter_map(|(n, block)| {
                let &BlockKind::Heading {
                    rank,
                    from: HeadingFrom::Size,
                } = block.kind()
                else {
                    return None;
                };
                block.lines().first()?;
                let title = titled(block.text());
                (!title.is_empty()).then_some((rank, n, title))
            });
        headings.collect()
    }

    /// A box for each line the bytes run on, from its first character's left
    /// edge to its last one's right edge, the line's top to its bottom.
    fn boxes(&self, n: usize, start: u32, end: u32) -> Vec<PageRect> {
        let block = &self.blocks[n];
        let lines = block.lines();
        let chars = block.chars();
        let text_end = block.text().len() as u32;
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let line_end =
                lines.get(i + 1).map_or(text_end, |next| next.start);
            let (from, to) = (start.max(line.start), end.min(line_end));
            if from >= to {
                continue;
            }
            let first = chars.partition_point(|c| c.at < from);
            let past = chars.partition_point(|c| c.at < to);
            if first >= past {
                continue;
            }
            out.push(PageRect {
                x0: chars[first].x0,
                y0: line.top,
                x1: chars[past - 1].x1,
                y1: line.bottom,
            });
        }
        out
    }

    /// About how many bytes it holds.
    fn bytes(&self) -> usize {
        let blocks = self.blocks.iter().map(|block| {
            // The block behind its `Arc`, with the `Arc`'s counts.
            let shown = match &*block.shown {
                Block::Formed(formed) => formed.heap_bytes(),
                shown => shown.as_line().map_or(0, StyledLine::heap_bytes),
            };
            size_of::<TextBlock>()
                + 2 * size_of::<usize>()
                + size_of::<Block>()
                + shown
                + block.kind_bytes()
                + block.lines.capacity() * size_of::<LineSpot>()
                + block.chars.capacity() * size_of::<CharSpot>()
        });
        size_of::<PageText>()
            + blocks.sum::<usize>()
            + self.failed.as_ref().map_or(0, String::capacity)
    }
}

/// A block of a page's text as the text view shows it: made once, when the
/// page is read, with what it is, where each of its lines starts and lies,
/// and where each character lies along its line.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBlock {
    kind: BlockKind,
    shown: Arc<Block>,
    lines: Vec<LineSpot>,
    chars: Vec<CharSpot>,
}

impl TextBlock {
    /// What it is.
    #[must_use]
    pub fn kind(&self) -> &BlockKind {
        &self.kind
    }

    /// Its text: its lines joined by a space, or straight on after a hyphen
    /// that follows a letter; a code line's as it is. What goes before it in
    /// the view (a list item's marker) is no part of it.
    #[must_use]
    pub fn text(&self) -> &str {
        self.shown.as_line().map_or("", StyledLine::text)
    }

    /// As the view shows it: its text in the looks of its fonts, a list
    /// item's or a code line's formed in the document look.
    #[must_use]
    pub fn block(&self) -> &Arc<Block> {
        &self.shown
    }

    /// Its lines, top to bottom: a blank line's one, at the top of the block
    /// after it.
    #[must_use]
    pub fn lines(&self) -> &[LineSpot] {
        &self.lines
    }

    /// Each character of its text, in order.
    #[must_use]
    pub fn chars(&self) -> &[CharSpot] {
        &self.chars
    }

    /// The bytes its kind holds besides itself.
    fn kind_bytes(&self) -> usize {
        match &self.kind {
            BlockKind::Item { marker, .. } => marker.len(),
            BlockKind::Paragraph
            | BlockKind::Heading { .. }
            | BlockKind::Code { .. }
            | BlockKind::Running
            | BlockKind::Blank
            | BlockKind::Rule => 0,
        }
    }
}

/// What a block of a page's text is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockKind {
    /// A paragraph, or a line of its own set wholly in a fixed-width font.
    Paragraph,
    /// A heading of level `rank` (1, the highest, to 6), told by `from`.
    Heading {
        /// Its level.
        rank: u8,
        /// What tells it is a heading.
        from: HeadingFrom,
    },
    /// A list item: its marker as the page draws it (shown by its depth where
    /// it is a bullet), and how many lists hold its list.
    Item {
        /// Its marker: a bullet, or a number or letter with its punctuation.
        marker: Box<str>,
        /// 0 for an item of a list in none.
        depth: u8,
    },
    /// A line of code; under a list item's text when `under` > 0 (the columns
    /// before it).
    Code {
        /// The columns of what it sits under.
        under: u16,
    },
    /// A running header or footer, or a page's number: a row of them, one
    /// line, shown dim where it is on its page (the top band's before the
    /// page's other blocks, the bottom band's after them, a band's rows with
    /// no blank line between them).
    Running,
    /// An empty line between blocks: shows nothing, is never found.
    Blank,
    /// The rule under a heading of level 1 or 2: holds no text, is never
    /// found.
    Rule,
}

impl BlockKind {
    /// Whether it holds text: all but a blank line and a heading's rule.
    pub(crate) fn holds_text(&self) -> bool {
        !matches!(self, BlockKind::Blank | BlockKind::Rule)
    }
}

/// What tells a heading is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeadingFrom {
    /// A bookmark of the outline whose title its line says.
    Outline,
    /// Its size, larger than the page's body text.
    Size,
    /// A bookmark of the outline whose title no line says: its title, put in
    /// where it leads.
    PutIn,
}

/// Where a line of a block starts in its text, and its top and bottom on the
/// page, as fractions of the page's height from its top as shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineSpot {
    /// The byte its text starts at.
    pub start: u32,
    /// Its top: its baseline less 0.8 of its size.
    pub top: f32,
    /// Its bottom: its baseline and 0.2 of its size.
    pub bottom: f32,
}

/// Where a character of a block's text lies along its line, as fractions of
/// the page's width from its left as shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharSpot {
    /// The byte it starts at in the block's text.
    pub at: u32,
    /// Its left edge.
    pub x0: f32,
    /// Its right edge.
    pub x1: f32,
}

/// What a page draws of text, as lines: step one of reading its text.
pub(crate) struct PageLines {
    /// Each region's lines, top to bottom, the regions in reading order.
    pub(crate) regions: Vec<Vec<Line>>,
    /// Lines read along a turned baseline, each a region of its own.
    pub(crate) turned: Vec<Line>,
    /// How far apart the page's lines usually are.
    pub(crate) pitch: Option<f32>,
    /// Its body text's size: the size most of the characters of its running
    /// text have (lines of several words in neither bold nor a fixed-width
    /// face, a large title aside), else of all its characters (the most
    /// common size, to a quarter of a point).
    pub(crate) body: f32,
    /// The page's size in points as shown.
    pub(crate) size: (f32, f32),
    /// Its web links.
    pub(crate) links: Vec<PageLink>,
    /// Whether it draws any glyph.
    pub(crate) glyphs: bool,
}

impl PageLines {
    /// About how many bytes it holds.
    pub(crate) fn bytes(&self) -> usize {
        let line = |line: &Line| {
            size_of::<Line>()
                + line.pieces.capacity() * size_of::<collect::Piece>()
                + line
                    .pieces
                    .iter()
                    .map(|piece| match &piece.text {
                        GlyphText::Text(text) => text.len(),
                        GlyphText::Char(_) | GlyphText::Space => 0,
                    })
                    .sum::<usize>()
        };
        let regions: usize = self
            .regions
            .iter()
            .map(|lines| {
                size_of::<Vec<Line>>() + lines.iter().map(line).sum::<usize>()
            })
            .sum();
        let links: usize = self
            .links
            .iter()
            .map(|link| {
                size_of::<PageLink>()
                    + link.rects.capacity() * size_of::<[f32; 4]>()
                    + link.uri.len()
            })
            .sum();
        size_of::<PageLines>()
            + regions
            + self.turned.iter().map(line).sum::<usize>()
            + links
    }
}

/// Why a page's text is missing when what reading it decodes, measured before
/// hayro reads it, would hold too much or take too long (`None` when whoever
/// asked stopped wanting it). Otherwise, what reading it leaves held in the
/// interpreter's cache (its content, fonts, colour spaces), as counted, and
/// the fonts its text is set in, their looks from `memo`.
pub(crate) fn measured(
    page: &Page<'_>,
    halt: Halt<'_>,
    memo: &Mutex<FontMemo>,
) -> Result<plan::Reading, Option<&'static str>> {
    plan::reading(page, halt, memo).map_err(|why| match why {
        Unwalked::Large => Some(TOO_LARGE),
        Unwalked::Slow => Some(TOO_SLOW),
        Unwalked::Late => Some(TOO_LATE),
        Unwalked::Unwanted => None,
    })
}

/// The lines of `page`, `size` points large as shown, through hayro's
/// interpreter with `cache`, each glyph in the look `fonts` tells, and the
/// page's web links; annotations' drawings are left out. Glyphs wholly off
/// the page are left out, and past the first million, or the first million
/// characters, so are the rest. Reading stops at `halt`, unwinding with why
/// ([`Halted`]); measure the page first ([`measured`]).
pub(crate) fn read_lines<'a>(
    page: &Page<'a>,
    cache: &InterpreterCache<'a>,
    size: (f32, f32),
    halt: Halt<'_>,
    fonts: &FontTable,
) -> PageLines {
    let settings = InterpreterSettings {
        render_annotations: false,
        ..InterpreterSettings::default()
    };
    let mut context = Context::new(
        page.initial_transform(true).to_kurbo(),
        Rect::new(0.0, 0.0, f64::from(size.0), f64::from(size.1)),
        cache,
        page.xref(),
        settings,
    );
    let mut collect = Collect::new(size, halt, fonts);
    interpret_page(page, &mut context, &mut collect);
    let mut lines = lay_out(&collect.glyphs);
    lines.size = size;
    lines.links = annots::links_of(page);
    lines
}

/// The lines `glyphs` make, in their regions.
fn lay_out(glyphs: &[collect::Glyph]) -> PageLines {
    let mut page = PageLines {
        regions: Vec::new(),
        turned: Vec::new(),
        pitch: None,
        body: 0.0,
        size: (0.0, 0.0),
        links: Vec::new(),
        glyphs: !glyphs.is_empty(),
    };
    let mut sizes: Vec<f32> = glyphs
        .iter()
        .filter(|glyph| glyph.text != GlyphText::Space)
        .map(|glyph| glyph.size)
        .collect();
    let Some(m) = median(&mut sizes) else {
        return page;
    };
    page.body = most_common(&sizes);
    let (level, turned) = collect::runs(glyphs);
    page.regions = regions::cut(level, m)
        .into_iter()
        .map(lines::lines)
        .collect();
    // How far apart the page's lines usually are, for a region of too few
    // lines to tell.
    let mut pitches: Vec<f32> = page
        .regions
        .iter()
        .flat_map(|lines| pitches(lines))
        .collect();
    page.pitch = usual_pitch(&mut pitches);
    // The body text's size is its running text's, where the page has some: a
    // large title may hold more of the page's glyphs.
    let mut running: Vec<f32> = page
        .regions
        .iter()
        .flatten()
        .filter(|line| line.running())
        .flat_map(|line| {
            line.pieces
                .iter()
                .filter(|piece| piece.text != GlyphText::Space)
                .map(|piece| piece.size)
        })
        .collect();
    if !running.is_empty() {
        running.sort_by(f32::total_cmp);
        page.body = most_common(&running);
    }
    page.turned = turned
        .into_iter()
        .flat_map(|run| lines::lines(vec![run]))
        .collect();
    page
}

/// The size most of `sizes` (sorted) have, to a quarter of a point; of two as
/// common, the smaller.
fn most_common(sizes: &[f32]) -> f32 {
    let quarter = |size: f32| (size * 4.0).round();
    let mut best = (0, 0.0);
    let mut run = (0, f32::NAN);
    for &size in sizes {
        let size = quarter(size);
        run = if size == run.1 {
            (run.0 + 1, size)
        } else {
            (1, size)
        };
        if run.0 > best.0 {
            best = run;
        }
    }
    best.1 / 4.0
}

/// How far each line of `lines` lies below the one before, of lines holding a
/// letter or a digit: rows of dots or rules (a slide's navigation) tell
/// nothing of how far apart the text's lines are.
fn pitches(lines: &[Line]) -> impl Iterator<Item = f32> + '_ {
    lines
        .windows(2)
        .filter(|pair| pair[0].worded() && pair[1].worded())
        .map(|pair| pair[1].baseline - pair[0].baseline)
}

/// The middle of `values` (the lower of the two middles of an even count),
/// sorting them; `None` for none.
fn median(values: &mut [f32]) -> Option<f32> {
    values.sort_by(f32::total_cmp);
    values.get(values.len().checked_sub(1)? / 2).copied()
}

/// How far apart lines usually are, from `pitches` between lines: a quarter
/// of the way up them, sorted, since paragraph breaks only ever widen a gap,
/// and short paragraphs make many of them. `None` for none.
fn usual_pitch(pitches: &mut [f32]) -> Option<f32> {
    pitches.sort_by(f32::total_cmp);
    pitches.get(pitches.len().checked_sub(1)? / 4).copied()
}
