//! Formed lines: lines set in a structured document (a list item, a quote,
//! a code line, a rule), each with what is drawn before the text of its
//! rows.

use ratatui_core::style::Style;
use unicode_segmentation::{GraphemeIndices, UnicodeSegmentation};

use crate::cell_width;
use crate::layout::{Layout, LayoutOpts, Wrap};
use crate::styled::StyledLine;

/// What a formed line draws before the text of each of its rows: one lead
/// on its first row (`• `, `12. `, `│ • `), another on every other row
/// (`  `, `    `, `│   `), both as wide, or the other rows' wider by a
/// hang (a verse's: nothing on its first row, `  ` on the others). Never
/// part of the text: search, links, `byte_at`/`anchor_at` and matches never
/// see it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lead {
    /// The first row's lead, then every other row's, one string.
    text: Box<str>,
    /// Where the first row's lead ends in `text`.
    first_end: u32,
    /// Runs of one style: (end in `text`, style).
    runs: Box<[(u32, Style)]>,
    /// The columns the first row's takes, the other rows' as many but for
    /// the hang (the narrower padded with spaces to match).
    cols: u16,
    /// The columns more every row after the first takes: blanks at the end
    /// of its lead, so its text starts further in.
    hang: u16,
}

/// One grapheme of a lead to draw, or a blank for the part of one cut at
/// the left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeadGlyph<'a> {
    /// The grapheme, or `" "` for each column of one cut.
    pub symbol: &'a str,
    /// The columns it takes (at least 1).
    pub width: u8,
    /// Its style.
    pub style: Style,
}

/// The glyphs of one row's lead, from a column on: see [`Lead::row`].
#[derive(Clone, Debug)]
pub struct LeadGlyphs<'a> {
    graphemes: GraphemeIndices<'a>,
    /// Where the row's lead starts in the lead's text.
    base: u32,
    runs: &'a [(u32, Style)],
    /// The columns walked before the next grapheme.
    col: u16,
    /// The columns left out at the left.
    skip: u16,
}

impl<'a> Iterator for LeadGlyphs<'a> {
    type Item = LeadGlyph<'a>;

    fn next(&mut self) -> Option<LeadGlyph<'a>> {
        loop {
            let (at, g) = self.graphemes.next()?;
            let width = grapheme_cols(g);
            if width == 0 {
                continue;
            }
            let start = self.col;
            self.col = self.col.saturating_add(u16::from(width));
            if self.col <= self.skip {
                continue;
            }
            let offset = self.base + at as u32;
            let style = self
                .runs
                .get(self.runs.partition_point(|&(end, _)| end <= offset))
                .map_or_else(Style::new, |&(_, style)| style);
            return Some(if start < self.skip {
                LeadGlyph {
                    symbol: " ",
                    width: (self.col - self.skip) as u8,
                    style,
                }
            } else {
                LeadGlyph {
                    symbol: g,
                    width,
                    style,
                }
            });
        }
    }
}

/// The columns a grapheme of a lead takes, as a glyph's width counts them.
fn grapheme_cols(g: &str) -> u8 {
    cell_width(g).min(usize::from(u8::MAX)) as u8
}

/// The columns `text` takes, grapheme by grapheme as a lead draws it.
fn text_cols(text: &str) -> usize {
    text.graphemes(true)
        .map(|g| usize::from(grapheme_cols(g)))
        .sum()
}

/// A lead's text as it is built, with its runs of one style.
#[derive(Default)]
struct Built {
    text: String,
    runs: Vec<(u32, Style)>,
}

impl Built {
    /// Appends `piece` in `style`, each control character as `�`.
    fn push(&mut self, piece: &str, style: Style) {
        let start = self.text.len();
        self.text.extend(
            piece
                .chars()
                .map(|ch| if ch.is_control() { '\u{FFFD}' } else { ch }),
        );
        let end = self.text.len() as u32;
        if end as usize == start {
            return;
        }
        match self.runs.last_mut() {
            Some((last_end, last)) if *last == style => *last_end = end,
            _ => self.runs.push((end, style)),
        }
    }

    /// Appends `pieces`, then spaces up to `cols` columns from `from`.
    fn push_row(
        &mut self,
        pieces: &[(&str, Style)],
        from: usize,
        cols: usize,
    ) {
        for &(piece, style) in pieces {
            self.push(piece, style);
        }
        let taken = text_cols(&self.text[from..]);
        self.push(&" ".repeat(cols.saturating_sub(taken)), Style::new());
    }
}

impl Lead {
    /// A lead of `first` on the first row and `rest` on the others, each in
    /// pieces of one style; the narrower is padded with spaces so both take
    /// as many columns. A control character shows as `�`.
    #[must_use]
    pub fn new(first: &[(&str, Style)], rest: &[(&str, Style)]) -> Lead {
        let cols_of = |pieces: &[(&str, Style)]| {
            let mut row = Built::default();
            for &(piece, style) in pieces {
                row.push(piece, style);
            }
            text_cols(&row.text)
        };
        let cols =
            cols_of(first).max(cols_of(rest)).min(usize::from(u16::MAX));
        let mut built = Built::default();
        built.push_row(first, 0, cols);
        let first_end = built.text.len();
        built.push_row(rest, first_end, cols);
        Lead {
            text: built.text.into_boxed_str(),
            first_end: first_end as u32,
            runs: built.runs.into_boxed_slice(),
            cols: cols as u16,
            hang: 0,
        }
    }

    /// The same lead with every row after the first `hang` columns further
    /// in: that many blanks more at the end of their lead, so a line's
    /// wrapped rows hang under its first (a verse's).
    #[must_use]
    pub fn hanging(self, hang: u16) -> Lead {
        let hang = hang.min(u16::MAX - self.cols - self.hang);
        let mut built = Built {
            text: self.text.into_string(),
            runs: self.runs.into_vec(),
        };
        built.push(&" ".repeat(usize::from(hang)), Style::new());
        Lead {
            text: built.text.into_boxed_str(),
            first_end: self.first_end,
            runs: built.runs.into_boxed_slice(),
            cols: self.cols,
            hang: self.hang + hang,
        }
    }

    /// The columns the first row's lead takes; every other row's takes
    /// [`hang`](Lead::hang) more.
    #[must_use]
    pub fn cols(&self) -> u16 {
        self.cols
    }

    /// The columns more every row after the first takes; 0 unless it
    /// [hangs](Lead::hanging).
    #[must_use]
    pub fn hang(&self) -> u16 {
        self.hang
    }

    /// The bytes it takes from the heap.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.text.len() + self.runs.len() * size_of::<(u32, Style)>()
    }

    /// Whether it takes no column on any row.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cols == 0 && self.hang == 0
    }

    /// The graphemes to draw before row `row` (0: the first row's lead),
    /// each with its width and style, from column `skip` on: a grapheme
    /// that column cuts shows as a blank for each column of it left. They
    /// take `cols() - skip` columns in all on the first row, and
    /// `cols() + hang() - skip` on the others.
    #[must_use]
    pub fn row(&self, row: usize, skip: u16) -> LeadGlyphs<'_> {
        let first_end = self.first_end as usize;
        let (base, text) = if row == 0 {
            (0, &self.text[..first_end])
        } else {
            (self.first_end, &self.text[first_end..])
        };
        LeadGlyphs {
            graphemes: text.grapheme_indices(true),
            base,
            runs: &self.runs,
            col: 0,
            skip,
        }
    }
}

/// How a formed line's text sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Form {
    /// Wrapped as the document wraps (between words in one that wraps at
    /// words).
    #[default]
    Flowing,
    /// Preformatted: its spacing kept, wrapped anywhere even where the
    /// document wraps at words (cut as any line under `Chop`).
    Preformatted,
    /// No text: a rule of `ch` in `style` after the lead, across the
    /// columns the lead leaves, or `width` of them at most.
    Rule {
        /// The rule's character, one column wide (any other shows as `─`).
        ch: char,
        /// Its style.
        style: Style,
        /// The most columns it takes; `None` for all the lead leaves.
        width: Option<u16>,
    },
}

/// A line set in a structured document: its text, the lead before each of
/// its rows, and how its text sits.
#[derive(Clone, Debug, PartialEq)]
pub struct FormedLine {
    line: StyledLine,
    lead: Lead,
    form: Form,
    /// Byte offsets of its text, in order, where a row wrapping at words
    /// may also break (soft breaks).
    soft: Box<[u32]>,
}

/// The fewest columns a lead leaves the text: a deeper lead is cut from its
/// left (the marker next to the text stays).
pub const MIN_TEXT_COLS: u16 = 16;

impl FormedLine {
    /// `line` wrapped as the document wraps, `lead` before its rows.
    #[must_use]
    pub fn new(line: StyledLine, lead: Lead) -> FormedLine {
        FormedLine {
            line,
            lead,
            form: Form::Flowing,
            soft: Box::default(),
        }
    }

    /// `line` preformatted, `lead` before its rows.
    #[must_use]
    pub fn preformatted(line: StyledLine, lead: Lead) -> FormedLine {
        FormedLine {
            line,
            lead,
            form: Form::Preformatted,
            soft: Box::default(),
        }
    }

    /// A rule of `ch` in `style` after `lead`: across the columns the lead
    /// leaves, or `width` of them at most.
    #[must_use]
    pub fn rule(
        lead: Lead,
        ch: char,
        style: Style,
        width: Option<u16>,
    ) -> FormedLine {
        let one_column =
            !ch.is_control() && cell_width(ch.encode_utf8(&mut [0; 4])) == 1;
        let ch = if one_column { ch } else { '─' };
        FormedLine {
            line: StyledLine::default(),
            lead,
            form: Form::Rule { ch, style, width },
            soft: Box::default(),
        }
    }

    /// The same line, its rows also breaking between words before each of
    /// `breaks`, byte offsets of its text (where a page's `<wbr>` stood): a
    /// long word may wrap there where the document wraps at words. Offsets
    /// out of order, past the text or inside a character are left out.
    #[must_use]
    pub fn with_soft_breaks(mut self, breaks: Vec<u32>) -> FormedLine {
        let text = self.line.text();
        let mut kept: Vec<u32> = Vec::with_capacity(breaks.len());
        for at in breaks {
            let fits = (at as usize) < text.len()
                && text.is_char_boundary(at as usize);
            if fits && kept.last().is_none_or(|&last| last < at) {
                kept.push(at);
            }
        }
        self.soft = kept.into_boxed_slice();
        self
    }

    /// Where its rows may also break between words: byte offsets of its
    /// text, in order.
    #[must_use]
    pub fn soft_breaks(&self) -> &[u32] {
        &self.soft
    }

    /// The bytes it takes from the heap, boxed as a block holds it: its text,
    /// its lead and its soft breaks. For a document keeping its lines within
    /// a budget.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        size_of::<FormedLine>()
            + self.line.heap_bytes()
            + self.lead.heap_bytes()
            + self.soft.len() * size_of::<u32>()
    }

    /// Its text.
    #[must_use]
    pub fn line(&self) -> &StyledLine {
        &self.line
    }

    /// What is drawn before each of its rows.
    #[must_use]
    pub fn lead(&self) -> &Lead {
        &self.lead
    }

    /// How its text sits.
    #[must_use]
    pub fn form(&self) -> Form {
        self.form
    }

    /// The columns cut from the left of every row's lead under `opts`, and
    /// the columns a row after the first shows of its lead, its hang
    /// included: all of it under `Chop`, else at most `width -
    /// min(MIN_TEXT_COLS, ⌈width / 2⌉)`, so the text keeps a column at
    /// least. A cut takes what holds the line first, then the hang.
    fn lead_shown(&self, opts: &LayoutOpts) -> (u16, u16) {
        let widest = self.lead.cols + self.lead.hang;
        match opts.wrap {
            Wrap::Chop => (0, widest),
            Wrap::Anywhere | Wrap::Words => {
                let width = opts.normalized().width;
                let text = MIN_TEXT_COLS.min(width.div_ceil(2));
                let shown = widest.min(width - text);
                (widest - shown, shown)
            }
        }
    }

    /// The columns of the first row's lead drawn under `opts`: see
    /// [`lead_cols_on`](FormedLine::lead_cols_on).
    #[must_use]
    pub fn lead_cols(&self, opts: &LayoutOpts) -> u16 {
        self.lead.cols.saturating_sub(self.lead_shown(opts).0)
    }

    /// The columns of row `row`'s lead drawn under `opts`, where its text
    /// starts: all of it under `Chop`, else no more than leaves the text
    /// `min(MIN_TEXT_COLS, ⌈width / 2⌉)` columns on a row after the first
    /// (the lead cut from its left), so the text keeps a column at least.
    /// Layout and drawing both go by it.
    #[must_use]
    pub fn lead_cols_on(&self, row: usize, opts: &LayoutOpts) -> u16 {
        if row == 0 {
            self.lead_cols(opts)
        } else {
            self.lead_shown(opts).1
        }
    }

    /// The options its text is laid out and drawn under: the width less a
    /// later row's [lead](FormedLine::lead_cols_on) (every row is laid out
    /// that wide, so a hanging line's first row keeps the hang's columns
    /// spare), and `Anywhere` in place of `Words` for a preformatted line.
    #[must_use]
    pub fn text_opts(&self, opts: LayoutOpts) -> LayoutOpts {
        let (width, wrap) = match (opts.wrap, self.form) {
            (Wrap::Chop, _) => {
                (opts.width.saturating_sub(self.lead.cols), Wrap::Chop)
            }
            (Wrap::Words, Form::Preformatted) => (
                opts.normalized().width - self.lead_shown(&opts).1,
                Wrap::Anywhere,
            ),
            (wrap, _) => {
                (opts.normalized().width - self.lead_shown(&opts).1, wrap)
            }
        };
        LayoutOpts {
            width,
            wrap,
            ..opts
        }
    }

    /// Its rows: the text's under [`text_opts`](FormedLine::text_opts) (a
    /// rule: one row of no text), breaking at its soft breaks too.
    #[must_use]
    pub fn layout(&self, opts: LayoutOpts) -> Layout {
        if self.soft.is_empty() {
            self.line.layout(self.text_opts(opts))
        } else {
            self.line.layout_breaking(self.text_opts(opts), &self.soft)
        }
    }

    /// The lead's glyphs to draw before row `row` under `opts`, the columns
    /// `hscroll` scrolls off left out: what
    /// [`lead_cols_on`](FormedLine::lead_cols_on) cuts from its left, then
    /// those.
    #[must_use]
    pub fn lead_glyphs(
        &self,
        row: usize,
        opts: &LayoutOpts,
        hscroll: u32,
    ) -> LeadGlyphs<'_> {
        let cut = u32::from(self.lead_shown(opts).0);
        let skip =
            cut.saturating_add(hscroll).min(u32::from(u16::MAX)) as u16;
        self.lead.row(row, skip)
    }

    /// The columns a rule takes after its lead under `opts`; 0 for a line
    /// that is no rule. Under `Chop` a rule of no width given goes on to
    /// whatever shows.
    #[must_use]
    pub fn rule_cols(&self, opts: &LayoutOpts) -> u32 {
        let Form::Rule { width, .. } = self.form else {
            return 0;
        };
        match (opts.wrap, width) {
            (Wrap::Chop, None) => u32::MAX,
            (Wrap::Chop, Some(width)) => u32::from(width),
            (Wrap::Anywhere | Wrap::Words, width) => {
                let room = self.text_opts(*opts).width;
                u32::from(width.map_or(room, |width| width.min(room)))
            }
        }
    }
}
