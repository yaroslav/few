//! The document viewport: the mark column, the line-number gutter, wrapped
//! or chopped rows, links, search highlights.
//!
//! Called every frame, so the per-glyph path allocates nothing: glyphs are
//! borrowed from the line and cells are written in place, and the links
//! come from a source given as a generic parameter.

use std::ops::Range;
use std::sync::Arc;

use few_doc::table::{CellPart, ColumnView};
use few_doc::{
    Anchor, Block, BlockId, Document, Flow, Form, Glyph, ImageBlock,
    ImageFit, Layout, LayoutOpts, LineNumber, LineText, MATCH_REACH, Pane,
    Query, Row, RowPlace, StyledLine, Viewport, VisibleRow, Wrap,
};
use few_term::{Frame, LinkRef};
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthChar;

use super::palette::Role;
use super::table::{self, TablePans};

/// How the content is drawn on top of what the document says.
///
/// Left of the text sit the mark column, then the line-number gutter. While
/// one of them slides in or out, its leftmost hidden columns are not drawn
/// (they fall past the area's left edge, or behind the mark column) and
/// everything right of it, the text included, is drawn as many columns to
/// the left. The text keeps its layout width, cut at the area's right edge.
#[derive(Clone, Copy, Debug)]
pub struct ContentStyle<'a> {
    /// The marks flagged in the mark column, in the order they were set;
    /// the column is drawn while there are any (see [`LeftColumns::fit`]).
    pub marks: &'a [(char, Anchor)],
    /// Columns of the line-number gutter (from [`gutter_columns`]); 0 for
    /// none. It is dropped where it would leave no text column (see
    /// [`LeftColumns::fit`]).
    pub gutter: u16,
    /// Columns of the mark column hidden while it slides in (at most its
    /// width); 0 when it does not slide.
    pub marks_hidden: u16,
    /// Columns of the gutter hidden while it slides in or out (at most
    /// `gutter`); 0 when it does not slide.
    pub gutter_hidden: u16,
    /// Columns skipped on the left; only used in chop mode.
    pub hscroll: u32,
    /// Matches of this query are drawn reversed.
    pub highlight: Option<&'a Query>,
    /// The columns of the table the document is, as the frame shows them;
    /// `None` for text. A table's rows are drawn only with them.
    pub table: Option<&'a ColumnView<'a>>,
    /// Where each framed table of a page's preview shows from, by its
    /// number; one past them shows from its start. Empty for anything else.
    pub pans: &'a TablePans,
    /// The background of a table's even rows, by their numbers (their
    /// rules with them); `None` for no stripes.
    pub stripe: Option<Color>,
}

/// The mark column: `⚑`, the mark's character, a space.
const MARK_COLUMN: u16 = 3;
/// U+2691 BLACK FLAG: a text symbol one cell wide, not an emoji.
const FLAG: char = '\u{2691}';
/// Stands in for a mark character that is not one printable cell.
const UNPRINTABLE_MARK: char = '•';

/// Digits assumed for the gutter while the line count is unknown.
const UNKNOWN_TOTAL_DIGITS: u32 = 7;
/// vim's `numberwidth=4` is three digits and a space.
const MIN_GUTTER_DIGITS: u32 = 3;

/// The digits of `n` in decimal.
const fn digits(n: u64) -> u32 {
    match n.checked_ilog10() {
        Some(d) => d + 1,
        None => 1,
    }
}

/// The digits of a line count, or of an estimate of it; `None` (no count and
/// no estimate yet) assumes seven. The gutter and the status row's `lines`
/// slot are both sized from it.
#[must_use]
pub fn count_digits(total: Option<u64>) -> u32 {
    total.map_or(UNKNOWN_TOTAL_DIGITS, digits)
}

/// Columns the line-number gutter wants for `total` lines (vim's
/// `:set number`): `max(digits, 3) + 1`, before fitting it into an area.
/// `total` is the line count, or an estimate of it; `None` assumes seven
/// digits.
#[must_use]
pub fn gutter_columns(total: Option<u64>) -> u16 {
    (count_digits(total).max(MIN_GUTTER_DIGITS) + 1) as u16
}

/// The columns left of the text: the mark column, then the line-number
/// gutter, and how many of each are hidden while it slides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftColumns {
    marks: u16,
    marks_hidden: u16,
    gutter: u16,
    gutter_hidden: u16,
}

impl LeftColumns {
    /// The mark column (when `marks`) and a `gutter`-column gutter in an
    /// area `area_width` wide; a column that would leave no text column is
    /// dropped, the gutter before the mark column.
    #[must_use]
    pub fn fit(area_width: u16, marks: bool, gutter: u16) -> LeftColumns {
        let marks = if marks && MARK_COLUMN < area_width {
            MARK_COLUMN
        } else {
            0
        };
        let gutter = if marks.saturating_add(gutter) < area_width {
            gutter
        } else {
            0
        };
        LeftColumns {
            marks,
            marks_hidden: 0,
            gutter,
            gutter_hidden: 0,
        }
    }

    /// The same columns with the leftmost `marks_hidden` of the mark column
    /// and `gutter_hidden` of the gutter hidden, each at most its width.
    #[must_use]
    pub fn sliding(
        self,
        marks_hidden: u16,
        gutter_hidden: u16,
    ) -> LeftColumns {
        LeftColumns {
            marks_hidden: marks_hidden.min(self.marks),
            gutter_hidden: gutter_hidden.min(self.gutter),
            ..self
        }
    }

    /// Columns of the mark column: 0 when it is not drawn.
    #[must_use]
    pub fn marks(self) -> u16 {
        self.marks
    }

    /// Columns of the gutter: 0 when it is not drawn.
    #[must_use]
    pub fn gutter(self) -> u16 {
        self.gutter
    }

    /// Columns of both together, hidden ones included.
    #[must_use]
    pub fn width(self) -> u16 {
        self.marks + self.gutter
    }

    /// Where the gutter's columns start, from the area's left edge.
    fn gutter_x(self) -> u16 {
        self.marks - self.marks_hidden
    }

    /// Where the text starts, from the area's left edge.
    fn text_x(self) -> u16 {
        self.gutter_x() + self.gutter - self.gutter_hidden
    }

    /// Where the text is drawn in `area`: after the mark column and the
    /// gutter, moved left by what of them is hidden, `layout_width` wide but
    /// never past the area's right edge.
    #[must_use]
    pub fn text_area(self, area: Rect, layout_width: u16) -> Rect {
        let x = area.x + self.text_x();
        Rect::new(
            x,
            area.y,
            (area.right() - x).min(layout_width),
            area.height,
        )
    }
}

impl ContentStyle<'_> {
    /// The columns left of the text in `area`: the mark column while there
    /// are marks and the gutter, as they fit, with their hidden columns.
    #[must_use]
    pub fn left_columns(&self, area: Rect) -> LeftColumns {
        LeftColumns::fit(area.width, !self.marks.is_empty(), self.gutter)
            .sliding(self.marks_hidden, self.gutter_hidden)
    }

    /// Where the text is drawn in `area`, `layout_width` wide (see
    /// [`LeftColumns::text_area`]).
    #[must_use]
    pub fn text_area(&self, area: Rect, layout_width: u16) -> Rect {
        self.left_columns(area).text_area(area, layout_width)
    }
}

/// The rows of an image on screen, which the text pass leaves blank: those
/// of a picture, or of a page between its margin rows.
#[derive(Clone, Debug)]
pub struct ImageRows {
    /// The image's block.
    pub block: BlockId,
    /// The image.
    pub image: ImageBlock,
    /// The screen row of its first row on screen.
    pub y: u16,
    /// Which of the picture's rows that is.
    pub first: u32,
    /// How many of its rows are on screen, from `y` down.
    pub count: u16,
}

impl ImageRows {
    /// Counts in row `vr` at screen row `y` of `image`, fitted as `fit`:
    /// each image met is an entry of `seen`, its rows following one
    /// another; a page's margin rows count in none.
    fn take_in(
        seen: &mut Vec<ImageRows>,
        image: &ImageBlock,
        fit: &ImageFit,
        vr: &VisibleRow,
        y: u16,
    ) {
        let Some(row) = image.image_row(vr.row, fit) else {
            return;
        };
        match seen.last_mut() {
            Some(rows) if rows.block == vr.block => rows.count += 1,
            _ => seen.push(ImageRows {
                block: vr.block,
                image: image.clone(),
                y,
                first: row,
                count: 1,
            }),
        }
    }
}

/// Where the content pass finds the links of what it draws. Asked once per
/// block, once per row of a block that holds links, and for each glyph of
/// a row that does, so a source allocates nothing once warmed up; the
/// glyphs of a row without links are drawn without asking.
pub trait LinkSource {
    /// Block `id`, a line laid out as `layout`, is about to be drawn;
    /// whether it holds any link.
    fn enter_block(
        &mut self,
        id: BlockId,
        line: &StyledLine,
        layout: &Layout,
    ) -> bool;

    /// Whether a link of that block lies among bytes `shows` of a row of it
    /// about to be drawn (every glyph drawn on the row lies among them).
    fn row(&mut self, shows: Range<u32>) -> bool;

    /// The link the glyph at byte `offset` of the block's `line` is part of,
    /// if any, put in `f`'s table the first time a glyph of it is drawn;
    /// offsets rise within a row.
    fn at(
        &mut self,
        f: &mut Frame,
        line: &StyledLine,
        offset: u32,
    ) -> Option<LinkLook>;
}

/// How a glyph that is part of a link is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkLook {
    /// The link, in the frame's table.
    pub link: LinkRef,
    /// The glyph keeps its own colours and takes an underline (a link the
    /// input carried); else it takes the [`Role::Link`] look over its own.
    pub own_colours: bool,
}

/// No links at all: what [`draw_highlights`] walks with, as no link is
/// drawn there, and what the glyphs of a row without links are drawn with,
/// so that loop is the one text without links always had.
pub(super) struct NoLinks;

impl LinkSource for NoLinks {
    fn enter_block(
        &mut self,
        _: BlockId,
        _: &StyledLine,
        _: &Layout,
    ) -> bool {
        false
    }

    fn row(&mut self, _: Range<u32>) -> bool {
        false
    }

    fn at(
        &mut self,
        _: &mut Frame,
        _: &StyledLine,
        _: u32,
    ) -> Option<LinkLook> {
        None
    }
}

/// The block being drawn, with its layout (reused across its rows).
struct Current {
    id: BlockId,
    block: Arc<Block>,
    layout: Arc<Layout>,
    /// The content pass draws links of it.
    links: bool,
    /// Whether it is a formed line: a lead, or a rule, goes before its
    /// text on every row.
    formed: bool,
}

/// Where a row's glyphs go: the text area, the columns scrolled off, how
/// the text is laid out.
struct TextArea {
    content: Rect,
    hscroll: u32,
    opts: LayoutOpts,
}

/// A row of a line to draw: from which place of it, on which screen row.
#[derive(Clone, Copy)]
struct RowToDraw<'a> {
    line: &'a StyledLine,
    row: Row,
    from: RowPlace,
    y: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Content,
    Highlights,
}

/// [`draw_content_with`] without links, the rows of images left out.
#[cfg(test)]
pub fn draw_content(
    f: &mut Frame,
    area: Rect,
    v: &Viewport,
    p: &mut Pane,
    s: &ContentStyle,
) {
    draw_content_with(f, area, v, p, s, &mut NoLinks, &mut Vec::new());
}

/// Draws the visible rows of `v` into `area` (clipped to the frame), without
/// search highlights: callers may fade the edges before
/// [`draw_highlights`]. The rows of images are left blank, and each image's
/// rows are put in `images` (cleared first), for drawing it; a page's
/// margin rows stay blank, the mark column and the gutter drawn on them.
///
/// The glyphs of the links `links` gives are drawn in the [`Role::Link`]
/// look patched over their own (a link few found), or in their own
/// colours, underlined (a link the input carried), and every cell they
/// paint is linked in `f.links`. The cells of `area` lose any link they had
/// before.
pub fn draw_content_with(
    f: &mut Frame,
    area: Rect,
    v: &Viewport,
    p: &mut Pane,
    s: &ContentStyle,
    links: &mut impl LinkSource,
    images: &mut Vec<ImageRows>,
) {
    images.clear();
    let area = area.intersection(f.buf.area);
    if area.is_empty() {
        return;
    }
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            f.buf[(x, y)].reset();
        }
    }
    f.links.unlink(area);
    walk(f, area, v, p, s, Pass::Content, links, images);
}

/// Second pass: draws the matches of `s.highlight` reversed over what
/// [`draw_content_with`] drew (same arguments), leaving every other attribute
/// alone.
pub fn draw_highlights(
    f: &mut Frame,
    area: Rect,
    v: &Viewport,
    p: &mut Pane,
    s: &ContentStyle,
) {
    let area = area.intersection(f.buf.area);
    if area.is_empty() || s.highlight.is_none() {
        return;
    }
    walk(
        f,
        area,
        v,
        p,
        s,
        Pass::Highlights,
        &mut NoLinks,
        &mut Vec::new(),
    );
}

/// Draws the rows' text for `pass`; the content pass also draws the links
/// `links` gives and puts the rows of each image met in `images`.
///
/// Kept a function of its own: inlined into the compose that calls it, a
/// screen of text without links took about 8% more instructions to draw
/// (the `frame/compose_200x60` bench).
#[inline(never)]
// Where it draws, what, and what the content pass hands back.
#[allow(clippy::too_many_arguments)]
fn walk(
    f: &mut Frame,
    area: Rect,
    v: &Viewport,
    p: &mut Pane,
    s: &ContentStyle,
    pass: Pass,
    links: &mut impl LinkSource,
    images: &mut Vec<ImageRows>,
) {
    let left = s.left_columns(area);
    let content = left.text_area(area, p.opts.width);
    let hscroll = if p.opts.wrap == Wrap::Chop {
        s.hscroll
    } else {
        0
    };
    let text = TextArea {
        content,
        hscroll,
        opts: p.opts,
    };
    let highlight = match pass {
        Pass::Content => None,
        Pass::Highlights => s.highlight,
    };

    let mut matches: Vec<(u32, u32)> = Vec::new();
    // The line's text around a block of a longer line, when a match may run
    // across a cut into what shows.
    let mut around = String::new();
    let mut cur: Option<Current> = None;
    // How the image block being drawn, if it is one, sits.
    let mut fit: Option<ImageFit> = None;
    let rows = v.visible_rows(p);
    let rows = &rows[..rows.len().min(area.height as usize)];
    for (i, vr) in rows.iter().enumerate() {
        let y = area.y + i as u16;
        if cur.as_ref().is_none_or(|c| c.id != vr.block) {
            // What of the block shows, for its highlights.
            let shown = highlight.map(|q| {
                let last = rows[i..]
                    .iter()
                    .take_while(|r| r.block == vr.block)
                    .last();
                let shown = Shown {
                    rows: (vr.row, last.map_or(vr.row, |r| r.row)),
                    cols: hscroll
                        ..hscroll.saturating_add(u32::from(content.width)),
                };
                (q, shown)
            });
            let mut c = load(p, vr.block, shown, &mut matches, &mut around);
            // A table row's cells are one line of text, as far as links go;
            // so is a formed line's text, its lead aside.
            let line = match &*c.block {
                Block::Line(line) => Some(line),
                Block::TableRow(row) => Some(row.styled()),
                Block::Formed(formed) => Some(formed.line()),
                _ => None,
            };
            c.links = pass == Pass::Content
                && line.is_some_and(|line| {
                    links.enter_block(c.id, line, &c.layout)
                });
            fit = c.block.as_image().map(|image| image.fit(&p.opts));
            cur = Some(c);
        }
        let Some(c) = &cur else { continue };
        let Some(line) = c.block.as_line() else {
            if let (Pass::Content, Some(img), Some(fit)) =
                (pass, c.block.as_image(), &fit)
            {
                // A picture's marks sit beside it, and a page's number on
                // the margin row above it (a picture has no line number).
                let at = Position::new(area.x, y);
                draw_left_columns(f, at, left, s, vr, &c.layout, p.doc);
                ImageRows::take_in(images, img, fit, vr, y);
            } else {
                let spot = RowSpot {
                    at: Position::new(area.x, y),
                    left,
                    text: content,
                };
                let drawn = match pass {
                    Pass::Content => TablePass::Content(&mut *links),
                    Pass::Highlights => TablePass::Highlights(&matches),
                };
                draw_table_row(f, &spot, s, p.doc, c, vr, drawn);
            }
            continue;
        };
        let Some(&row) = c.layout.rows.get(vr.row) else {
            continue;
        };
        if pass == Pass::Content {
            let at = Position::new(area.x, y);
            draw_left_columns(f, at, left, s, vr, &c.layout, p.doc);
        }
        // A formed line's row is drawn on its own: its lead, then its text
        // after it. Text never takes that way.
        if c.formed {
            let drawn = RowToDraw {
                line,
                row,
                from: RowPlace::default(),
                y,
            };
            draw_formed_row(
                f, c, vr.row, drawn, &text, pass, &matches, links,
            );
            continue;
        }

        // Far along a chopped row, start near the first column shown.
        let from = c.layout.place_before_column(vr.row, hscroll);
        let drawn = RowToDraw { line, row, from, y };
        let past = hscroll.saturating_add(u32::from(content.width));
        // A row without links is drawn as text was before links: its
        // glyphs ask for none.
        if c.links
            && links
                .row(from.offset..c.layout.offset_past_column(vr.row, past))
        {
            draw_glyphs(f, drawn, &text, pass, &matches, links);
        } else {
            draw_glyphs(f, drawn, &text, pass, &matches, &mut NoLinks);
        }
    }
}

/// Where a screen row is drawn: the area's left edge on it, the columns left
/// of the text, and the text area.
struct RowSpot {
    at: Position,
    left: LeftColumns,
    text: Rect,
}

/// What a pass draws of a table's row.
enum TablePass<'a, L> {
    /// Its cells, with the links the source gives.
    Content(&'a mut L),
    /// The matches in its cells, reversed.
    Highlights(&'a [(u32, u32)]),
}

/// Draws row `vr` of `c`, when it is a table's row, at `spot` in the columns
/// `s.table` shows: its mark column, its number in the gutter on its first
/// screen row, and its cells, on `s.stripe` when its number is even, with
/// the rule under them when it has one, their links as the source gives
/// them when `c` has any; or, given the highlights of its cells, reverses
/// their cells. The rule under the table's last row is left blank: the
/// table's end is no boundary between rows. Kept out of [`walk`]'s loop,
/// which every row of text goes through: inlined there, a screen of text
/// took longer to draw (the `frame/compose_200x60` bench).
#[inline(never)]
fn draw_table_row(
    f: &mut Frame,
    spot: &RowSpot,
    s: &ContentStyle,
    doc: &dyn Document,
    c: &Current,
    vr: &VisibleRow,
    pass: TablePass<'_, impl LinkSource>,
) {
    if let Some(framed) = table::framed(&c.block, &c.layout) {
        draw_framed_row(f, spot, s, doc, c, vr, pass, &framed);
        return;
    }
    let (Some(row), Some(view)) = (c.block.as_table_row(), s.table) else {
        return;
    };
    let shown = table::TableLine {
        row,
        layout: &c.layout,
        line: vr.row,
        view,
        text: spot.text,
        y: spot.at.y,
    };
    match pass {
        TablePass::Content(links) => {
            draw_left_columns(f, spot.at, spot.left, s, vr, &c.layout, doc);
            let rule = c
                .layout
                .table()
                .is_some_and(|t| t.ruled() && vr.row == t.height());
            if rule && doc.next(vr.block).is_none() {
                return;
            }
            // By the row's number, so the stripes move with the rows.
            let even = |id| {
                matches!(
                    doc.line_number(id),
                    LineNumber::Known(n) if n % 2 == 0
                )
            };
            let stripe = s.stripe.filter(|_| even(vr.block));
            if c.links && links.row(shown.shows()) {
                table::paint_row(f, &shown, stripe, links);
            } else {
                table::paint_row(f, &shown, stripe, &mut NoLinks);
            }
        }
        TablePass::Highlights(matches) => {
            table::reverse_matches(f, &shown, matches)
        }
    }
}

/// Draws row `vr` of `c`, a framed table's row (`framed`), at `spot`, as
/// [`draw_table_row`] draws a table's: its mark column and its number, its
/// lead, then its borders and cells in the columns its table is panned to;
/// or reverses the matches in its cells.
#[expect(
    clippy::too_many_arguments,
    reason = "the row and where it goes, as draw_table_row has them"
)]
fn draw_framed_row(
    f: &mut Frame,
    spot: &RowSpot,
    s: &ContentStyle,
    doc: &dyn Document,
    c: &Current,
    vr: &VisibleRow,
    pass: TablePass<'_, impl LinkSource>,
    framed: &table::Framed,
) {
    let (view, lead) = framed.view(s.pans, spot.text.width);
    let text = Rect {
        x: spot.text.x + lead,
        width: spot.text.width - lead,
        ..spot.text
    };
    let shown = table::TableLine {
        row: framed.row,
        layout: &c.layout,
        line: vr.row,
        view: &view,
        text,
        y: spot.at.y,
    };
    match pass {
        TablePass::Content(links) => {
            draw_left_columns(f, spot.at, spot.left, s, vr, &c.layout, doc);
            table::paint_lead(f, framed.grid, spot.text, spot.at.y);
            let all = 0..framed.row.text().len() as u32;
            if c.links && links.row(all) {
                table::paint_framed_row(f, &shown, links);
            } else {
                table::paint_framed_row(f, &shown, &mut NoLinks);
            }
        }
        TablePass::Highlights(matches) => {
            table::reverse_framed_matches(f, &shown, matches)
        }
    }
}

/// Draws the glyphs of `drawn` for `pass`, the content pass with the links
/// `links` gives.
fn draw_glyphs(
    f: &mut Frame,
    drawn: RowToDraw,
    text: &TextArea,
    pass: Pass,
    matches: &[(u32, u32)],
    links: &mut impl LinkSource,
) {
    let RowToDraw { line, row, from, y } = drawn;
    let TextArea {
        content, hscroll, ..
    } = *text;
    // Matches are sorted and disjoint; start at the first one reaching what
    // is drawn.
    let mut mi = matches.partition_point(|m| m.1 <= from.offset);
    let mut col = from.col;
    for g in line.glyphs_from(row, from, text.opts) {
        let w = u32::from(g.width);
        if w == 0 {
            continue;
        }
        let start = col;
        col += w;
        let (x, cols, blank, cut_right) =
            match spot(start, w, hscroll, content.width) {
                Spot::Hidden => continue,
                Spot::Past => break,
                Spot::At {
                    x,
                    cols,
                    blank,
                    cut_right,
                } => (x, cols, blank, cut_right),
            };
        let symbol = if blank { " " } else { g.symbol };
        let cells = |dx: u32| (content.x + (x + dx) as u16, y);
        let mut style = g.style;
        if g.extras.underline != few_doc::UnderlineKind::None {
            style = style.add_modifier(Modifier::UNDERLINED);
        }
        match pass {
            Pass::Content => match links.at(f, line, g.offset) {
                None => paint(f, cells, symbol, cols, style),
                Some(look) => {
                    paint_linked(f, cells, symbol, cols, style, look)
                }
            },
            Pass::Highlights => {
                if in_match(matches, &mut mi, g.offset) {
                    reverse(f, cells, cols, style);
                }
            }
        }
        if cut_right {
            break;
        }
    }
}

/// Draws row `row` of `c`, a formed line, for `pass` as `drawn` (its line,
/// its row, its screen row) in `text`: the content pass its lead, the
/// columns scrolled off left out, linking nothing, then its rule or its
/// text after the lead, with the links `links` gives; the highlights pass
/// the matches in its text alone. Kept out of [`walk`]'s loop, which every
/// row of text goes through: text pays one branch for it.
#[inline(never)]
#[expect(
    clippy::too_many_arguments,
    reason = "the row and where it goes, as walk has them"
)]
fn draw_formed_row(
    f: &mut Frame,
    c: &Current,
    row: usize,
    drawn: RowToDraw,
    text: &TextArea,
    pass: Pass,
    matches: &[(u32, u32)],
    links: &mut impl LinkSource,
) {
    let Some(formed) = c.block.formed() else {
        return;
    };
    let TextArea {
        content,
        hscroll,
        opts,
    } = *text;
    let width = u32::from(content.width);
    let lead = u32::from(formed.lead_cols_on(row, &opts));
    if pass == Pass::Content {
        let mut x = 0u32;
        for g in formed.lead_glyphs(row, &opts, hscroll) {
            if x >= width {
                break;
            }
            let w = u32::from(g.width);
            let cols = w.min(width - x);
            // A glyph cut at the right edge shows as blanks.
            let symbol = if cols < w { " " } else { g.symbol };
            let cells = |dx: u32| (content.x + (x + dx) as u16, drawn.y);
            paint(f, cells, symbol, cols, g.style);
            x += w;
        }
        if let Form::Rule { ch, style, .. } = formed.form() {
            let start = lead.max(hscroll);
            let end = lead
                .saturating_add(formed.rule_cols(&opts))
                .min(hscroll.saturating_add(width));
            for col in start..end {
                f.buf[(content.x + (col - hscroll) as u16, drawn.y)]
                    .set_char(ch)
                    .set_style(style);
            }
        }
    }
    // The text is drawn as a line's in the area right of what shows of the
    // lead, scrolled by what of its own columns are scrolled off.
    let shown_lead = lead - lead.min(hscroll);
    let shown_lead =
        u16::try_from(shown_lead.min(width)).unwrap_or(content.width);
    let after = TextArea {
        content: Rect {
            x: content.x + shown_lead,
            width: content.width - shown_lead,
            ..content
        },
        hscroll: hscroll - lead.min(hscroll),
        opts: formed.text_opts(opts),
    };
    let from = c.layout.place_before_column(row, after.hscroll);
    let drawn = RowToDraw { from, ..drawn };
    let past = after.hscroll.saturating_add(u32::from(after.content.width));
    if c.links
        && links.row(from.offset..c.layout.offset_past_column(row, past))
    {
        draw_glyphs(f, drawn, &after, pass, matches, links);
    } else {
        draw_glyphs(f, drawn, &after, pass, matches, &mut NoLinks);
    }
}

/// Where a glyph lands on its row.
enum Spot {
    /// Skipped by the horizontal scroll.
    Hidden,
    /// Past the text area's right edge, and so is everything after it.
    Past,
    /// At column `x` of the text area, `cols` cells wide (as far as it is
    /// visible). `blank` when only part of a wide glyph shows and its cells
    /// are blanks; `cut_right` when it is the last one that fits.
    At {
        x: u32,
        cols: u32,
        blank: bool,
        cut_right: bool,
    },
}

/// Where the glyph covering columns `start..start + w` of its row lands in a
/// text area `width` columns wide, with `hscroll` columns scrolled off.
fn spot(start: u32, w: u32, hscroll: u32, width: u16) -> Spot {
    let end = start + w;
    if end <= hscroll {
        return Spot::Hidden;
    }
    // A wide glyph cut by the left edge shows as blank columns.
    let (x, cols, cut_left) = if start < hscroll {
        (0, end - hscroll, true)
    } else {
        (start - hscroll, w, false)
    };
    let width = u32::from(width);
    if x >= width {
        return Spot::Past;
    }
    let cut_right = x + cols > width;
    Spot::At {
        x,
        cols: if cut_right { width - x } else { cols },
        blank: cut_left || cut_right,
        cut_right,
    }
}

/// The columns of `block`'s lead drawn before the text of its row `row`
/// under `opts`, and the options its text is walked under: none and `opts`
/// for text.
#[must_use]
pub fn text_after_lead(
    block: &Block,
    row: usize,
    opts: LayoutOpts,
) -> (u32, LayoutOpts) {
    block.formed().map_or((0, opts), |formed| {
        (
            u32::from(formed.lead_cols_on(row, &opts)),
            formed.text_opts(opts),
        )
    })
}

/// The display columns, counted from the start of the row (a formed line's
/// lead included), that bytes `start..end` of block `block`'s text cover
/// when drawn: where its first glyph begins and where its last one ends.
/// `None` when the block is not a line or no glyph of the row falls in the
/// range.
#[must_use]
pub fn span_columns(
    p: &mut Pane,
    block: BlockId,
    (start, end): (u32, u32),
) -> Option<(u32, u32)> {
    let block_data = p.doc.block(block);
    let line = block_data.as_line()?;
    let layout = p.layout(block);
    let index = layout.row_containing(start);
    let row = *layout.rows.get(index)?;
    let (lead, opts) = text_after_lead(&block_data, index, p.opts);
    let from = layout.place_before_offset(index, start);
    let mut covered: Option<(u32, u32)> = None;
    for (g, at) in
        columned(line.glyphs_from(row, from, opts), from.col + lead)
    {
        if g.offset >= end {
            break;
        }
        if g.offset >= start {
            covered =
                Some((covered.map_or(at, |c| c.0), at + u32::from(g.width)));
        }
    }
    covered
}

/// The glyphs of a row that take columns, from one at column `col` on,
/// each with the column it starts at (counted from the row's start): the
/// walk [`span_cells`] and [`span_columns`] share.
fn columned<'a>(
    glyphs: impl Iterator<Item = Glyph<'a>>,
    mut col: u32,
) -> impl Iterator<Item = (Glyph<'a>, u32)> {
    glyphs.filter(|g| g.width > 0).map(move |g| {
        let at = col;
        col += u32::from(g.width);
        (g, at)
    })
}

/// The cells showing bytes `start..end` of block `block`'s text, as drawn by
/// [`draw_content_with`] with the same arguments: one rect per row segment,
/// none for what is scrolled off. Bytes past the end of the block's text are
/// those of the blocks after it that go on its line (a match running across
/// a cut). In a table's row, the cells of the columns shown, a `…` standing
/// for any of the bytes among them.
#[must_use]
pub fn span_cells(
    area: Rect,
    v: &Viewport,
    p: &mut Pane,
    s: &ContentStyle,
    block: BlockId,
    (start, end): (u32, u32),
) -> Vec<Rect> {
    let content = s.left_columns(area).text_area(area, p.opts.width);
    let hscroll = if p.opts.wrap == Wrap::Chop {
        s.hscroll
    } else {
        0
    };
    let mut out = Vec::new();
    // The block the span is drawn in now, and the span in its text.
    let (mut id, mut data, mut span) =
        (block, p.doc.block(block), (start, end));
    let layout = p.layout(block);
    if let Some(framed) = table::framed(&data, &layout) {
        let span = (start, end);
        return framed_span_cells(
            &framed, &layout, block, content, area, v, p, s, span,
        );
    }
    if let (Some(row), Some(view)) = (data.as_table_row(), s.table) {
        let layout = p.layout(block);
        let rows = v.visible_rows(p);
        let rows = &rows[..rows.len().min(usize::from(area.height))];
        // The frame's row showing screen row `line` of the table row.
        let y_of = |line: usize| {
            let i = rows
                .iter()
                .position(|r| r.block == block && r.row == line)?;
            Some(area.y + u16::try_from(i).ok()?)
        };
        return row
            .span_cells(&layout, view, start..end)
            .filter_map(|(line, x, cells)| {
                let x =
                    u16::try_from(x).ok().filter(|&x| x < content.width)?;
                let cells = u16::try_from(cells).unwrap_or(u16::MAX);
                Some(Rect::new(
                    content.x + x,
                    y_of(line)?,
                    cells.min(content.width - x),
                    1,
                ))
            })
            .collect();
    }
    let mut seen = false;
    let rows = v.visible_rows(p);
    for (i, vr) in rows.iter().take(area.height as usize).enumerate() {
        if vr.block != id {
            if !seen {
                continue;
            }
            // Past the block's rows: what is left of the span lies in the
            // next block, when that one goes on the line.
            let len = data.as_line().map_or(0, |l| l.text().len() as u32);
            let next = p.doc.block(vr.block);
            if span.1 <= len
                || !next.as_line().is_some_and(|l| l.cuts().before)
            {
                break;
            }
            (id, data, span) =
                (vr.block, next, (span.0.saturating_sub(len), span.1 - len));
        }
        seen = true;
        let (Some(line), layout) = (data.as_line(), p.layout(id)) else {
            break;
        };
        let Some(row) = layout.rows.get(vr.row) else {
            continue;
        };
        let (start, end) = span;
        if row.end <= start || row.start >= end {
            continue;
        }
        let y = area.y + i as u16;
        let mut seg: Option<Rect> = None;
        let (lead, opts) = text_after_lead(&data, vr.row, p.opts);
        let from =
            layout.place_before_column(vr.row, hscroll.saturating_sub(lead));
        for (g, at) in
            columned(line.glyphs_from(*row, from, opts), from.col + lead)
        {
            let w = u32::from(g.width);
            let (x, cols, cut_right) =
                match spot(at, w, hscroll, content.width) {
                    Spot::Hidden => continue,
                    Spot::Past => break,
                    Spot::At {
                        x, cols, cut_right, ..
                    } => (x, cols, cut_right),
                };
            if (start..end).contains(&g.offset) {
                let (x, cols) = (content.x + x as u16, cols as u16);
                match &mut seg {
                    Some(r) => r.width += cols,
                    None => seg = Some(Rect::new(x, y, cols, 1)),
                }
            } else if let Some(r) = seg.take() {
                out.push(r);
            }
            if cut_right {
                break;
            }
        }
        out.extend(seg);
    }
    out
}

/// What of a block shows: its rows from the first to the last, and the
/// columns of them.
struct Shown {
    rows: (usize, usize),
    cols: Range<u32>,
}

/// Block `id` and its layout; `matches` becomes the byte ranges of the
/// block's text the non-empty matches of the query in `highlight` cover
/// where it shows (none without one), in a table's row those in its cells.
/// `around` is room for the line's text around a block of a longer line.
fn load(
    p: &mut Pane,
    id: BlockId,
    highlight: Option<(&Query, Shown)>,
    matches: &mut Vec<(u32, u32)>,
    around: &mut String,
) -> Current {
    let block = p.doc.block(id);
    let layout = p.layout(id);
    matches.clear();
    match (highlight, block.as_line()) {
        (Some((q, shown)), Some(line)) => {
            // The text's columns: those of its rows less each row's lead.
            let (first, last) = shown.rows;
            let lead = |row| text_after_lead(&block, row, p.opts).0;
            let cols = shown.cols.start.saturating_sub(lead(first))
                ..shown.cols.end.saturating_sub(lead(last));
            let bytes = layout.place_before_column(first, cols.start).offset
                ..layout.offset_past_column(last, cols.end);
            find_shown(p, id, line, q, bytes, matches, around);
        }
        // A table row's screen rows are no runs of its text: all its cells
        // are looked through.
        (Some((q, _)), None) => {
            if let Some(row) = block.as_table_row() {
                table::row_matches(q, row, matches);
            }
        }
        (None, _) => {}
    }
    Current {
        formed: block.formed().is_some(),
        id,
        block,
        layout,
        links: false,
    }
}

/// The cells on screen showing bytes `start..end` of `framed`'s row (laid out
/// as `layout`), in runs along each of its screen rows `v` shows in `area`,
/// its text drawn in `content`: those of its text and the `…` standing for
/// some of them.
#[expect(
    clippy::too_many_arguments,
    reason = "the row, where it is drawn and what of it is asked"
)]
fn framed_span_cells(
    framed: &table::Framed,
    layout: &Layout,
    block: BlockId,
    content: Rect,
    area: Rect,
    v: &Viewport,
    p: &mut Pane,
    s: &ContentStyle,
    (start, end): (u32, u32),
) -> Vec<Rect> {
    let (view, lead) = framed.view(s.pans, content.width);
    let x0 = content.x + lead;
    let width = content.width - lead;
    let mut out: Vec<Rect> = Vec::new();
    let rows = v.visible_rows(p);
    for (i, vr) in rows.iter().take(usize::from(area.height)).enumerate() {
        if vr.block != block {
            continue;
        }
        let y = area.y + i as u16;
        for g in framed.row.framed_glyphs(layout, vr.row, &view) {
            let (from, to) = match &g.part {
                CellPart::Text { offset } => (*offset, *offset + 1),
                CellPart::Ellipsis { hidden } if !hidden.is_empty() => {
                    (hidden.start, hidden.end)
                }
                _ => continue,
            };
            if to <= start || from >= end || g.x >= u32::from(width) {
                continue;
            }
            let x = x0 + g.x as u16;
            let cells = u16::from(g.width).min(width - g.x as u16);
            match out.last_mut() {
                Some(run) if run.y == y && run.right() == x => {
                    run.width += cells
                }
                _ => out.push(Rect::new(x, y, cells, 1)),
            }
        }
    }
    out
}

/// Bytes of a line gathered on each side of a cut: the reach, and a
/// character or so before it to tell what it follows.
const AROUND: usize = MATCH_REACH + 8;

/// Pushes onto `out` the byte ranges of `line` (block `id`) that the
/// non-empty matches of `q` showing in its bytes `shown` cover, in order:
/// found in what shows and [`MATCH_REACH`] around it, and for a block of a
/// longer line near a cut, in the line's text across it (gathered from the
/// blocks next to it into `around`), so a match running across the cut
/// shows on both sides.
fn find_shown(
    p: &Pane,
    id: BlockId,
    line: &StyledLine,
    q: &Query,
    shown: Range<u32>,
    out: &mut Vec<(u32, u32)>,
    around: &mut String,
) {
    let text = line.text();
    let len = text.len();
    let (lo, hi) = (
        (shown.start as usize).min(len),
        (shown.end as usize).clamp(shown.start as usize, len),
    );
    let cuts = line.cuts();
    // A match running across a cut may reach what shows.
    let near_start = cuts.before && lo < 2 * AROUND;
    let near_end = cuts.after && hi + 2 * AROUND > len;
    let mut push = |s: usize, e: usize| {
        if s < e {
            out.push((s as u32, e as u32));
        }
        Flow::Continue
    };
    if !near_start && !near_end {
        // What shows, and the reach past it.
        let end = text.ceil_char_boundary((hi + MATCH_REACH).min(len));
        let shows = LineText {
            text: &text[..end],
            lead: 0,
            cut_before: None,
            cut_after: None,
        };
        shows.matches(q, lo..hi, push);
        return;
    }
    around.clear();
    let lead_before = if near_start {
        gather_before(p, id, around)
    } else {
        0
    };
    let before = around.len();
    // The block's text from a reach before what shows (or before its end),
    // with a character more, to a reach past it (or its end).
    let from = if near_start {
        0
    } else {
        let at = text.floor_char_boundary(lo.min(len).saturating_sub(AROUND));
        text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
    };
    let to = if near_end {
        len
    } else {
        text.ceil_char_boundary((hi + MATCH_REACH).min(len))
    };
    around.push_str(&text[from..to]);
    let cut_after = near_end.then_some(around.len());
    if near_end {
        gather_after(p, id, around);
    }
    let lead = if near_start {
        lead_before
    } else {
        text[from..]
            .chars()
            .next()
            .filter(|_| from > 0)
            .map_or(0, char::len_utf8)
    };
    let shows = LineText {
        text: around,
        lead,
        cut_before: near_start.then_some(before),
        cut_after,
    };
    // Positions in `around` back to the block's text.
    let back = |at: usize| (at + from).saturating_sub(before).min(len);
    shows.matches(q, lo - from + before..hi - from + before, |s, e| {
        push(back(s), back(e))
    });
}

/// Appends to `around` the last [`AROUND`] bytes of the line before block
/// `id` (all of it when shorter), from the blocks before it; how many bytes
/// of what it appended only tell what comes before (0 when it starts with
/// the line).
fn gather_before(p: &Pane, id: BlockId, around: &mut String) -> usize {
    let mut pieces: Vec<Arc<Block>> = Vec::new();
    let mut total = 0;
    let mut at = id;
    while let Some(prev) = p.doc.prev(at) {
        let block = p.doc.block(prev);
        let Some(line) = block.as_line() else { break };
        total += line.text().len();
        let goes_on = line.cuts().before;
        pieces.push(Arc::clone(&block));
        if total >= AROUND || !goes_on {
            break;
        }
        at = prev;
    }
    let skip = total.saturating_sub(AROUND);
    let mut offset = 0;
    for block in pieces.iter().rev() {
        let text = block.as_line().map_or("", StyledLine::text);
        let from = skip.saturating_sub(offset).min(text.len());
        offset += text.len();
        around.push_str(&text[text.ceil_char_boundary(from)..]);
    }
    if skip > 0 {
        around.chars().next().map_or(0, char::len_utf8)
    } else {
        0
    }
}

/// Appends to `around` the first [`AROUND`] bytes of the line after block
/// `id` (all of it when shorter), from the blocks after it.
fn gather_after(p: &Pane, id: BlockId, around: &mut String) {
    let mut want = AROUND;
    let mut at = id;
    while let Some(next) = p.doc.next(at) {
        let block = p.doc.block(next);
        let Some(line) = block.as_line() else { return };
        let text = line.text();
        let head = &text[..text.ceil_char_boundary(want.min(text.len()))];
        around.push_str(head);
        want = want.saturating_sub(head.len());
        if want == 0 || !line.cuts().after {
            return;
        }
        at = next;
    }
}

/// The mark column and the gutter of row `vr`, from `at` (the area's left
/// edge): the mark flagged on the row, and the line number on a line's
/// first row.
fn draw_left_columns(
    f: &mut Frame,
    at: Position,
    left: LeftColumns,
    s: &ContentStyle,
    vr: &VisibleRow,
    layout: &Layout,
    doc: &dyn Document,
) {
    if left.marks > left.marks_hidden
        && let Some(mark) = mark_on(s.marks, vr.block, vr.row, layout)
    {
        draw_mark(f, at.x, at.y, left.marks_hidden, mark);
    }
    if left.gutter > left.gutter_hidden && vr.row == 0 {
        let x0 = at.x + left.gutter_x();
        let n = doc.line_number(vr.block);
        draw_gutter(f, x0, at.y, left.gutter, left.gutter_hidden, n);
    }
}

/// A glyph's `symbol` in `style` at `cells(0)`; a blank (a wide glyph cut
/// at an edge) fills all its `cols` cells.
fn paint(
    f: &mut Frame,
    cells: impl Fn(u32) -> (u16, u16),
    symbol: &str,
    cols: u32,
    style: Style,
) {
    f.buf[cells(0)].set_symbol(symbol).set_style(style);
    if symbol == " " {
        for dx in 1..cols {
            f.buf[cells(dx)].set_symbol(" ").set_style(style);
        }
    }
}

/// The look of a glyph in `style` that is part of a link: its own colours,
/// underlined (a link the input carried), or the [`Role::Link`] look over
/// its own.
pub(super) fn linked_style(style: Style, look: LinkLook) -> Style {
    if look.own_colours {
        style.add_modifier(Modifier::UNDERLINED)
    } else {
        style.patch(Role::Link.style())
    }
}

/// [`paint`] for a glyph that is part of a link, in its [`linked_style`],
/// every cell linked.
fn paint_linked(
    f: &mut Frame,
    cells: impl Fn(u32) -> (u16, u16),
    symbol: &str,
    cols: u32,
    style: Style,
    look: LinkLook,
) {
    paint(f, &cells, symbol, cols, linked_style(style, look));
    for dx in 0..cols {
        let (x, y) = cells(dx);
        f.links.put(x, y, look.link);
    }
}

/// Whether the glyph at byte `offset` lies in a match. `matches` are sorted
/// and disjoint, and `mi` moves past those that end before `offset`.
fn in_match(matches: &[(u32, u32)], mi: &mut usize, offset: u32) -> bool {
    while *mi < matches.len() && matches[*mi].1 <= offset {
        *mi += 1;
    }
    *mi < matches.len() && matches[*mi].0 <= offset
}

/// The glyph's `cols` cells reversed, back in its own `style`: a highlight
/// is never faded.
fn reverse(
    f: &mut Frame,
    cells: impl Fn(u32) -> (u16, u16),
    cols: u32,
    style: Style,
) {
    for dx in 0..cols {
        let c = &mut f.buf[cells(dx)];
        c.set_style(Style::reset().patch(style));
        c.modifier.insert(Modifier::REVERSED);
    }
}

/// The mark flagged on row `row` of `block`: of the marks whose position
/// that row holds, the one set last.
fn mark_on(
    marks: &[(char, Anchor)],
    block: BlockId,
    row: usize,
    layout: &Layout,
) -> Option<char> {
    marks
        .iter()
        .rev()
        .find(|(_, at)| {
            at.block == block && layout.row_containing(at.offset) == row
        })
        .map(|(mark, _)| *mark)
}

/// `⚑` and the mark's character (`•` unless it is one printable cell); the
/// column's third cell stays blank. The first `hidden` columns lie past the
/// left edge `x0` and are not drawn: column `i` lands at `x0 + i - hidden`.
fn draw_mark(f: &mut Frame, x0: u16, y: u16, hidden: u16, mark: char) {
    let printable = !mark.is_control() && mark.width() == Some(1);
    let shown = if printable { mark } else { UNPRINTABLE_MARK };
    for (i, ch) in [FLAG, shown].into_iter().enumerate() {
        if let Some(dx) = (i as u16).checked_sub(hidden) {
            f.buf[(x0 + dx, y)]
                .set_char(ch)
                .set_style(Role::Mark.style());
        }
    }
}

/// Right-aligned number plus one space; `…` for `Pending` or a number too
/// wide for the gutter; blank for `NotApplicable`. The first `hidden` of the
/// `gutter` columns lie past the left edge `x0` and are not drawn: column
/// `i` lands at `x0 + i - hidden`.
fn draw_gutter(
    f: &mut Frame,
    x0: u16,
    y: u16,
    gutter: u16,
    hidden: u16,
    n: LineNumber,
) {
    let digits_end = gutter - 1; // exclusive; the last column is the space
    let put = |f: &mut Frame, i: u16, ch: char| {
        if let Some(dx) = i.checked_sub(hidden) {
            f.buf[(x0 + dx, y)]
                .set_char(ch)
                .set_style(Role::Secondary.style());
        }
    };
    match n {
        LineNumber::Known(mut n) if digits(n) < u32::from(gutter) => {
            // From the last digit leftwards, stopping at the left edge.
            let mut i = digits_end;
            while i > hidden {
                i -= 1;
                put(f, i, char::from(b'0' + (n % 10) as u8));
                n /= 10;
                if n == 0 {
                    break;
                }
            }
        }
        LineNumber::Known(_) | LineNumber::Pending => {
            put(f, digits_end - 1, '…')
        }
        LineNumber::NotApplicable => {}
    }
}

#[cfg(test)]
mod tests {
    mod formed;

    use super::*;
    use crate::ui::test_support::*;
    use few_doc::{CaseMode, ImageZoom, PageMargins, Query, TableOpts, Wrap};
    use few_term::Frame;
    use proptest::prelude::*;
    use ratatui_core::layout::Rect;
    use ratatui_core::style::Modifier;

    fn plain() -> ContentStyle<'static> {
        ContentStyle {
            marks: &[],
            gutter: 0,
            marks_hidden: 0,
            gutter_hidden: 0,
            hscroll: 0,
            highlight: None,
            table: None,
            pans: &table::NO_PANS,
            stripe: None,
        }
    }
    fn reversed_cols(f: &Frame, y: u16) -> Vec<u16> {
        (0..f.width())
            .filter(|x| {
                f.buf
                    .cell((*x, y))
                    .unwrap()
                    .modifier
                    .contains(Modifier::REVERSED)
            })
            .collect()
    }
    fn q(p: &str) -> Query {
        Query::new(p, CaseMode::Sensitive).unwrap()
    }
    /// `doc` drawn into a `w`×`h` frame of `#`, the text laid out `width`
    /// columns wide.
    fn drawn(
        doc: &VecDoc,
        s: &ContentStyle,
        wrap: Wrap,
        width: u16,
        (w, h): (u16, u16),
    ) -> Frame {
        let mut f = frame_filled(w, h, '#');
        draw_doc(&mut f, Rect::new(0, 0, w, h), doc, s, width, wrap);
        f
    }

    proptest! {
        #[test]
        fn a_cut_line_shows_its_matches_across_cuts_and_each_hit_flashes_them(
            line in "[ab ]{1,40}",
            at in proptest::collection::vec(
                any::<proptest::sample::Index>(),
                0..5,
            ),
            pat in proptest::sample::select(vec![
                "ab", "a b", "b+", "[ab]{2}", "ba?b", " ", "b a b",
            ]),
        ) {
            use few_doc::{LayoutCache, LayoutOpts};
            let mut cuts: Vec<usize> = at
                .iter()
                .map(|i| 1 + i.index(line.len()))
                .filter(|&c| c < line.len())
                .collect();
            cuts.sort_unstable();
            cuts.dedup();
            let bounds: Vec<usize> =
                std::iter::once(0).chain(cuts).chain([line.len()]).collect();
            let pieces: Vec<&str> =
                bounds.windows(2).map(|b| &line[b[0]..b[1]]).collect();
            let doc = VecDoc::cut_line(&pieces);
            let query = q(pat);
            let s = ContentStyle {
                highlight: Some(&query),
                ..plain()
            };
            let h = pieces.len() as u16;
            let area = Rect::new(0, 0, 41, h);
            let mut f = Frame::new(41, h);
            draw_doc(&mut f, area, &doc, &s, 41, Wrap::Chop);
            // The whole line's matches, each drawn in the rows of the blocks
            // it covers: one row per block, a column per byte.
            let found: Vec<(usize, usize)> = query
                .regex()
                .find_iter(&line)
                .filter(|m| m.start() < m.end())
                .map(|m| (m.start(), m.end()))
                .collect();
            let covered =
                |at: usize| found.iter().any(|m| (m.0..m.1).contains(&at));
            let reversed: std::collections::BTreeSet<(u16, u16)> = (0..h)
                .flat_map(|y| {
                    reversed_cols(&f, y).into_iter().map(move |x| (x, y))
                })
                .collect();
            let want: std::collections::BTreeSet<(u16, u16)> = bounds
                .windows(2)
                .enumerate()
                .flat_map(|(y, b)| {
                    (b[0]..b[1])
                        .filter(|&at| covered(at))
                        .map(move |at| ((at - b[0]) as u16, y as u16))
                })
                .collect();
            prop_assert_eq!(&reversed, &want);
            // A hit, given in the block it starts in, flashes all of it.
            let mut layouts = LayoutCache::new(16);
            let mut p = Pane {
                doc: &doc,
                layouts: &mut layouts,
                opts: LayoutOpts {
                    width: 41,
                    wrap: Wrap::Chop,
                    tab_width: 8,
                    cell_px: (0, 0),
                    image_scale: 1,
                    image_zoom: ImageZoom::Fit,
                    table: TableOpts::NONE,
                    page_margins: PageMargins::default(),
                },
            };
            let v = Viewport::at(few_doc::Anchor::start(BlockId(0)), h);
            let mut flashed = std::collections::BTreeSet::new();
            for &(start, end) in &found {
                let block = bounds.iter().rposition(|&b| b <= start).unwrap();
                let span = (
                    (start - bounds[block]) as u32,
                    (end - bounds[block]) as u32,
                );
                for r in span_cells(
                    area,
                    &v,
                    &mut p,
                    &s,
                    BlockId(block as u64),
                    span,
                ) {
                    for x in r.x..r.right() {
                        flashed.insert((x, r.y));
                    }
                }
            }
            prop_assert_eq!(flashed, want);
        }

        #[test]
        fn span_cells_cover_exactly_the_highlighted_cells(
            lines in proptest::collection::vec("[a-c \
                界é\u{301}\t]{0,24}", 1..5),
            hscroll in 0u32..30,
            width in 1u16..12,
            chop: bool,
            gutter in prop_oneof![Just(0u16), 4u16..7],
            pat in "[a-c]{1,2}",
            marked in proptest::collection::vec(
                (0u64..5, 0u32..24, proptest::char::range('a', 'z')),
                0..3,
            ),
        ) {
            use few_doc::{LayoutCache, LayoutOpts};
            let marks: Vec<(char, few_doc::Anchor)> = marked
                .iter()
                .map(|&(b, offset, c)| {
                    (
                        c,
                        few_doc::Anchor {
                            block: BlockId(b),
                            offset,
                        },
                    )
                })
                .collect();
            let column = if marks.is_empty() { 0 } else { 3 };
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            let doc = VecDoc::new(&refs);
            let query = Query::new(&pat, CaseMode::Sensitive).unwrap();
            let wrap = if chop { Wrap::Chop } else { Wrap::Anywhere };
            let s = ContentStyle {
                marks: &marks,
                gutter,
                hscroll,
                highlight: Some(&query),
                ..plain()
            };
            let area = Rect::new(0, 0, column + gutter + width, 6);
            let mut f = Frame::new(area.width, 6);
            draw_doc(&mut f, area, &doc, &s, width, wrap);
            let mut layouts = LayoutCache::new(8);
            let mut p = Pane {
                doc: &doc,
                layouts: &mut layouts,
                opts: LayoutOpts {
                    width,
                    wrap,
                    tab_width: 8,
                    cell_px: (0, 0),
                    image_scale: 1,
                    image_zoom: ImageZoom::Fit,
                    table: TableOpts::NONE,
                    page_margins: PageMargins::default(),
                },
            };
            let v = Viewport::at(few_doc::Anchor::start(BlockId(0)), 6);
            let mut covered = std::collections::BTreeSet::new();
            for (i, line) in lines.iter().enumerate() {
                for m in query
                    .regex()
                    .find_iter(line)
                    .filter(|m| m.start() < m.end())
                {
                    let span = (m.start() as u32, m.end() as u32);
                    for r in span_cells(
                        area,
                        &v,
                        &mut p,
                        &s,
                        BlockId(i as u64),
                        span,
                    ) {
                        for x in r.x..r.right() {
                            covered.insert((x, r.y));
                        }
                    }
                }
            }
            let drawn: std::collections::BTreeSet<(u16, u16)> = (0..6u16)
                .flat_map(|y| (0..area.width).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    f.buf
                        .cell((x, y))
                        .unwrap()
                        .modifier
                        .contains(Modifier::REVERSED)
                })
                .collect();
            prop_assert_eq!(covered, drawn);
        }

    }

    proptest! {
        // Lines longer than twice the reach a highlight looks around what
        // shows take time to make and draw.
        #![proptest_config(ProptestConfig::with_cases(12))]

        #[test]
        fn reversed_cells_are_exactly_the_matches_for_ascii(
            text in "[ab]{0,20}",
        ) {
            // A plain string search finds the same "ab"s (they cannot
            // overlap).
            let want: Vec<u16> = text
                .match_indices("ab")
                .flat_map(|(at, _)| [at as u16, at as u16 + 1])
                .collect();
            let query = q("ab");
            let s = ContentStyle {
                highlight: Some(&query),
                ..plain()
            };
            let f =
                drawn(&VecDoc::new(&[&text]), &s, Wrap::Chop, 24, (24, 1));
            prop_assert_eq!(reversed_cols(&f, 0), want);
        }
    }
}
