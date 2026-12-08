//! The document look: how the blocks of a structured document (an HTML
//! page, markdown, a PDF's text) show, the same in every view. A format
//! says what a block is ([`Part`]) and what holds it ([`Nesting`]);
//! [`render`] makes the blocks it shows as, and [`blank_between`] says
//! where an empty line goes between them.
//!
//! - Headings: dim `#` marks, one per level, before the text (its later
//!   rows hang under it); levels 1 to 4 bold, 5 bold italic, 6 italic,
//!   1 to 3 in the heading look; a dim `═` rule under level 1 and `─`
//!   under level 2, as wide as the heading with its marks.
//! - List items: `•`, `◦`, `▪` by depth, or a number right-aligned to its
//!   list's widest, or the marker as written; the later rows under the
//!   text. What an item holds after its first paragraph, a list in it
//!   included, sits under its text.
//! - Quotes: a dim `│ ` before every row; a callout's (GitHub's
//!   `> [!NOTE]`) bar in its kind's look.
//! - Verse lines: each on its own row, its wrapped rows two columns further
//!   in; no empty line between two.
//! - Code lines: kept as they are, wrapped anywhere, in the code look.
//! - Rules: a dim `─` across the text.

use std::sync::Arc;

use ratatui_core::style::Style;

use crate::block::Block;
use crate::cell_width;
use crate::formed::{FormedLine, Lead};
use crate::styled::StyledLine;

/// The looks a document view takes from the theme: resolved by the viewer,
/// plain by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocLooks {
    /// The text of headings of levels 1 to 3 (their colour).
    pub heading: Style,
    /// Code lines and inline code.
    pub code: Style,
    /// The text of links.
    pub link: Style,
    /// What only frames the text: heading marks, quote bars, rules.
    pub dim: Style,
    /// Each kind of callout's bar and name, in [`Callout`]'s order.
    pub callouts: [Style; 5],
}

impl DocLooks {
    /// No colours: headings and code as the text is, links underlined, the
    /// marks, bars and rules dim, a callout's bar as a quote's.
    #[must_use]
    pub fn plain() -> DocLooks {
        let dim = Style::new().dim();
        DocLooks {
            heading: Style::new(),
            code: Style::new(),
            link: Style::new().underlined(),
            dim,
            callouts: [dim; 5],
        }
    }

    /// The look of a callout of `kind`: its bar and its name.
    #[must_use]
    pub fn callout(&self, kind: Callout) -> Style {
        self.callouts[kind as usize]
    }
}

/// What a callout (GitHub's `> [!NOTE]`) is: a quote whose bar and name
/// take its kind's look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Callout {
    /// Something worth knowing, even when skimming.
    Note,
    /// Advice for doing better.
    Tip,
    /// What is needed to succeed.
    Important,
    /// What needs attention at once.
    Warning,
    /// Risks of an action.
    Caution,
}

impl Default for DocLooks {
    fn default() -> DocLooks {
        DocLooks::plain()
    }
}

/// Where a format gets its looks: called on a reading thread when it first
/// builds blocks (it may load the theme), never on the viewer's.
pub type DocLooksSource = Arc<dyn Fn() -> DocLooks + Send + Sync>;

/// What a block is, as a format says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// A heading of level 1 (the highest) to 6; 0 counts as 1, deeper as 6.
    Heading {
        /// Its level.
        level: u8,
    },
    /// A paragraph: text wrapped as the document wraps.
    Paragraph,
    /// A list item's first paragraph: `marker` on its first row, the later
    /// rows under its text.
    Item {
        /// How many lists hold its list (0 for a list in none): the bullet
        /// goes `•`, `◦`, `▪` by it. Where it sits comes from the
        /// [`Nesting`].
        depth: u8,
        /// What marks it.
        marker: Marker,
    },
    /// A line of verse: wrapped as the document wraps, its later rows two
    /// columns further in than its first.
    Verse,
    /// A line of code: kept as it is, wrapped anywhere.
    Code,
    /// A rule across the text.
    Rule,
    /// An empty line between blocks.
    Blank,
}

/// What marks a list item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Marker {
    /// A bullet, by the item's depth.
    Bullet,
    /// Number `n` of a list whose widest number is `widest`, right-aligned
    /// to it: ` 9.` and `10.`.
    Number {
        /// The item's number.
        n: u32,
        /// The list's widest number.
        widest: u32,
    },
    /// A marker as the document writes it: `(a)`, `iv.`.
    Text(Box<str>),
}

/// The quotes and list items a block sits in, outermost first: what goes
/// before every row of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Nesting {
    levels: Vec<Level>,
}

/// One level of what holds a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    /// A quote: its bar, dim, or in its own look (a callout's).
    Quote(Option<Style>),
    /// A list item: as many columns as its marker takes.
    Item(u16),
}

impl Nesting {
    /// What is inside a quote within this.
    #[must_use]
    pub fn quote(&self) -> Nesting {
        self.with(Level::Quote(None))
    }

    /// What is inside a quote within this whose bar is in `style` (a
    /// callout's).
    #[must_use]
    pub fn callout(&self, style: Style) -> Nesting {
        self.with(Level::Quote(Some(style)))
    }

    /// What is inside an item marked `marker` within this, after its first
    /// paragraph: its rows under the item's text. A list inside it is
    /// indented as far.
    #[must_use]
    pub fn item(&self, marker: &Marker) -> Nesting {
        let cols =
            cell_width(&marker_text(marker, 0)).min(usize::from(u16::MAX));
        self.with(Level::Item(cols as u16))
    }

    /// Whether nothing holds a block.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }

    fn with(&self, level: Level) -> Nesting {
        let mut levels = Vec::with_capacity(self.levels.len() + 1);
        levels.extend_from_slice(&self.levels);
        levels.push(level);
        Nesting { levels }
    }

    /// What it puts before every row of a block it holds, in `looks`.
    fn lead(&self, looks: &DocLooks) -> Pieces {
        let mut lead = Pieces::default();
        for level in &self.levels {
            match *level {
                Level::Quote(style) => {
                    lead.push(QUOTE_BAR, style.unwrap_or(looks.dim))
                }
                Level::Item(cols) => {
                    lead.push(&" ".repeat(usize::from(cols)), Style::new())
                }
            }
        }
        lead
    }
}

/// A quote's bar, on every row of what it holds.
const QUOTE_BAR: &str = "│ ";

/// How many columns further in a verse's wrapped rows sit than its first.
const VERSE_HANG: u16 = 2;

/// Bullets by depth; deeper repeats the last.
const BULLETS: [char; 3] = ['•', '◦', '▪'];

/// What marks an item at `depth`, with the space after it.
fn marker_text(marker: &Marker, depth: u8) -> String {
    match marker {
        Marker::Bullet => {
            let bullet = BULLETS[usize::from(depth).min(BULLETS.len() - 1)];
            format!("{bullet} ")
        }
        Marker::Number { n, widest } => {
            let digits =
                widest.checked_ilog10().map_or(1, |d| d + 1) as usize;
            format!("{n:>digits$}. ")
        }
        Marker::Text(text) => format!("{text} "),
    }
}

/// A lead's pieces as they are put together.
#[derive(Clone, Default)]
struct Pieces {
    text: String,
    /// Where each piece ends in `text`, and its style.
    ends: Vec<(usize, Style)>,
}

impl Pieces {
    fn push(&mut self, piece: &str, style: Style) {
        self.text.push_str(piece);
        self.ends.push((self.text.len(), style));
    }

    /// These, then `piece` in `style`.
    fn and(&self, piece: &str, style: Style) -> Pieces {
        let mut more = self.clone();
        more.push(piece, style);
        more
    }

    fn pieces(&self) -> Vec<(&str, Style)> {
        let mut start = 0;
        self.ends
            .iter()
            .map(|&(end, style)| {
                let piece = &self.text[start..end];
                start = end;
                (piece, style)
            })
            .collect()
    }
}

/// A lead of `first` on the first row and `rest` on the others.
fn lead_of(first: &Pieces, rest: &Pieces) -> Lead {
    Lead::new(&first.pieces(), &rest.pieces())
}

/// `formed` as a block.
fn block(formed: FormedLine) -> Block {
    Block::Formed(Box::new(formed))
}

/// The blocks a part shows as: one, or a heading and the rule under it.
/// Holds them without allocating.
#[derive(Clone, Debug, PartialEq)]
pub struct SmallBlocks {
    first: Block,
    second: Option<Block>,
}

impl SmallBlocks {
    fn one(first: Block) -> SmallBlocks {
        SmallBlocks {
            first,
            second: None,
        }
    }

    /// The first block: the part's text.
    #[must_use]
    pub fn first(&self) -> &Block {
        &self.first
    }

    /// The second, when there is one: a heading's rule.
    #[must_use]
    pub fn second(&self) -> Option<&Block> {
        self.second.as_ref()
    }

    /// How many there are: 1 or 2.
    #[must_use]
    pub fn len(&self) -> usize {
        1 + usize::from(self.second.is_some())
    }

    /// Never: there is always one.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }
}

impl IntoIterator for SmallBlocks {
    type Item = Block;
    type IntoIter = std::iter::Chain<
        std::iter::Once<Block>,
        std::option::IntoIter<Block>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        std::iter::once(self.first).chain(self.second)
    }
}

/// The blocks `part` shows as, its text `line` (none for a rule or an empty
/// line), held by `nesting`, in `looks`. The text keeps its words, spans and
/// links: a heading or a code line only lays its look under theirs, so a
/// word's own colour wins.
#[must_use]
pub fn render(
    part: &Part,
    line: StyledLine,
    nesting: &Nesting,
    looks: &DocLooks,
) -> SmallBlocks {
    let held_by = nesting.lead(looks);
    let lead = || lead_of(&held_by, &held_by);
    match part {
        Part::Heading { level } => heading(*level, line, &held_by, looks),
        Part::Paragraph | Part::Blank if nesting.is_empty() => {
            let line = if *part == Part::Blank {
                StyledLine::default()
            } else {
                line
            };
            SmallBlocks::one(Block::Line(line))
        }
        Part::Paragraph => {
            SmallBlocks::one(block(FormedLine::new(line, lead())))
        }
        Part::Blank => SmallBlocks::one(block(FormedLine::new(
            StyledLine::default(),
            lead(),
        ))),
        Part::Item { depth, marker } => {
            let marker = marker_text(marker, *depth);
            let first = held_by.and(&marker, Style::new());
            let rest =
                held_by.and(&" ".repeat(cell_width(&marker)), Style::new());
            SmallBlocks::one(block(FormedLine::new(
                line,
                lead_of(&first, &rest),
            )))
        }
        Part::Verse => SmallBlocks::one(block(FormedLine::new(
            line,
            lead().hanging(VERSE_HANG),
        ))),
        Part::Code => {
            let mut line = line;
            line.restyle(|own| looks.code.patch(own));
            SmallBlocks::one(block(FormedLine::preformatted(line, lead())))
        }
        Part::Rule => SmallBlocks::one(block(FormedLine::rule(
            lead(),
            '─',
            looks.dim,
            None,
        ))),
    }
}

/// A heading of `level` (1 to 6; 0 counts as 1, deeper as 6), held by
/// `held_by`: its marks, its text in the level's look, and under levels 1
/// and 2 a rule as wide as both.
fn heading(
    level: u8,
    mut line: StyledLine,
    held_by: &Pieces,
    looks: &DocLooks,
) -> SmallBlocks {
    let level = level.clamp(1, 6);
    let look = match level {
        1..=3 => Style::new().bold().patch(looks.heading),
        4 => Style::new().bold(),
        5 => Style::new().bold().italic(),
        _ => Style::new().italic(),
    };
    line.restyle(|own| look.patch(own));
    let marks = format!("{} ", "#".repeat(usize::from(level)));
    let first = held_by.and(&marks, looks.dim);
    let rest = held_by.and(&" ".repeat(marks.len()), Style::new());
    let wide = marks.len() + cell_width(line.text());
    let shown = block(FormedLine::new(line, lead_of(&first, &rest)));
    let rule = match level {
        1 => Some('═'),
        2 => Some('─'),
        _ => None,
    };
    SmallBlocks {
        first: shown,
        second: rule.map(|ch| {
            let width = u16::try_from(wide).unwrap_or(u16::MAX);
            block(FormedLine::rule(
                lead_of(held_by, held_by),
                ch,
                looks.dim,
                Some(width),
            ))
        }),
    }
}

/// Whether one blank line goes between a block of `before` and one of
/// `after`: around every heading, between blocks of different kinds and
/// between paragraphs, never between items of a list, lines of code or
/// lines of verse, and never beside an empty line already there.
#[must_use]
pub fn blank_between(before: &Part, after: &Part) -> bool {
    use Part::{Blank, Code, Heading, Item, Verse};
    match (before, after) {
        (Blank, _) | (_, Blank) => false,
        (Heading { .. }, _) | (_, Heading { .. }) => true,
        (Item { .. }, Item { .. }) | (Code, Code) | (Verse, Verse) => false,
        _ => true,
    }
}
