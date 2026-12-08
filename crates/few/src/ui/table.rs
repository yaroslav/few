//! A table's rows on screen: their cells in their columns and the
//! separators between them, the dotted rules between ruled rows, the dots
//! of empty cells, every other row on a stripe when asked, the header
//! pinned above them in bold with a rule under it, the links in the cells,
//! and the matches of a search lit. A page's framed tables likewise, each
//! behind its lead, from the column it is panned to, its sides faded where
//! it goes on.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use few_doc::table::{
    CellPart, ColumnView, Grid, Solved, TableGlyph, TableRow, cell_matches,
};
use few_doc::{
    Block, BlockId, Flow, Layout, Pane, Query, UnderlineKind, Viewport,
};
use few_term::Frame;
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Modifier, Style};

use super::fade::fade_sides;
use super::palette::Rgb;
use super::palette::Role;
use super::viewport_widget::{
    ContentStyle, LinkSource, NoLinks, linked_style,
};

/// Where a page's framed table shows from: the first column shown, and how
/// many cells of it are scrolled past when it is wider than the text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TablePan {
    /// The first column shown.
    pub first: u16,
    /// The cells of it scrolled past.
    pub into: u16,
}

/// Where each of a document's framed tables shows from, by the table's number
/// (a book's tables are numbered apart by their parts, so the numbers are far
/// apart); one it doesn't hold shows from its start.
pub type TablePans = BTreeMap<u32, TablePan>;

/// No table panned: what a drawing that never pans tables passes.
pub static NO_PANS: TablePans = BTreeMap::new();

/// One screen row of a table row, and where it is drawn.
pub(super) struct TableLine<'a> {
    /// The table row.
    pub row: &'a TableRow,
    /// How it is laid out.
    pub layout: &'a Layout,
    /// Which of its screen rows.
    pub line: usize,
    /// The columns as the frame shows them.
    pub view: &'a ColumnView<'a>,
    /// The text area, whose left edge the columns start at.
    pub text: Rect,
    /// The screen row it is drawn on.
    pub y: u16,
}

impl TableLine<'_> {
    /// The screen cell `x` cells right of the text area's left edge, while
    /// `cells` cells from it lie within the area.
    fn cell(&self, x: u32, cells: u8) -> Option<(u16, u16)> {
        let end = x + u32::from(cells.max(1));
        (end <= u32::from(self.text.width))
            .then(|| (self.text.x + x as u16, self.y))
    }

    /// The bytes of the row's text its glyphs come from: from the first
    /// column shown on.
    pub(super) fn shows(&self) -> Range<u32> {
        self.row.cell(self.view.first).start..self.row.text().len() as u32
    }
}

/// The look of a glyph's text: its own, underlined as its text is, bold in
/// the header.
fn look(style: Style, underlined: bool, header: bool) -> Style {
    let mut style = style;
    if underlined {
        style = style.add_modifier(Modifier::UNDERLINED);
    }
    if header {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

/// Paints `shown`: each cell's text in its look (bold in the header row), a
/// `…` where a cell is cut in the look of what it stands for, the `·` of an
/// empty cell quiet, and the separators between the columns and the rule
/// under a ruled row dim; all of it, across the text area, on `stripe` when
/// given. A glyph of a link `links` gives, and a `…` standing for the rest
/// of one, takes the link's look over its own, and each of its cells the
/// link.
pub(super) fn paint_row(
    f: &mut Frame,
    shown: &TableLine,
    stripe: Option<Color>,
    links: &mut impl LinkSource,
) {
    let glyphs = shown.row.glyphs(shown.layout, shown.line, shown.view);
    paint_glyphs(f, shown, stripe, links, glyphs);
}

/// Paints `shown`, a screen row of a framed table's row, as [`paint_row`]
/// paints a table's: its borders, the lines between its cells and where they
/// meet dim, a header row's cells bold, no stripe.
pub(super) fn paint_framed_row(
    f: &mut Frame,
    shown: &TableLine,
    links: &mut impl LinkSource,
) {
    let glyphs =
        shown
            .row
            .framed_glyphs(shown.layout, shown.line, shown.view);
    paint_glyphs(f, shown, None, links, glyphs);
}

/// Paints `glyphs`, those of `shown`, as [`paint_row`] says.
fn paint_glyphs<'a>(
    f: &mut Frame,
    shown: &TableLine,
    stripe: Option<Color>,
    links: &mut impl LinkSource,
    glyphs: impl Iterator<Item = TableGlyph<'a>>,
) {
    if let Some(stripe) = stripe {
        let text = shown.text.intersection(f.buf.area);
        for x in text.x..text.right() {
            f.buf[(x, shown.y)].set_bg(stripe);
        }
    }
    let header = shown.row.is_header();
    let line = shown.row.styled();
    for g in glyphs {
        let Some(at) = shown.cell(g.x, g.width) else {
            break;
        };
        let (style, link) = match &g.part {
            CellPart::Separator
            | CellPart::Rule
            | CellPart::Border
            | CellPart::Junction => (Role::TableLines.style(), None),
            CellPart::Empty => (Role::Missing.style(), None),
            CellPart::Text { offset } => {
                let underlined = g.extras.underline != UnderlineKind::None;
                let link = links.at(f, line, *offset);
                (look(g.style, underlined, header), link)
            }
            CellPart::Ellipsis { hidden } => {
                let underlined = g.extras.underline != UnderlineKind::None;
                // The first byte it stands for tells whether a link runs on
                // under it.
                let link = (!hidden.is_empty())
                    .then(|| links.at(f, line, hidden.start))
                    .flatten();
                (look(g.style, underlined, header), link)
            }
        };
        let Some(link) = link else {
            f.buf[at].set_symbol(g.symbol).set_style(style);
            continue;
        };
        f.buf[at]
            .set_symbol(g.symbol)
            .set_style(linked_style(style, link));
        for dx in 0..u32::from(g.width) {
            if let Some((x, y)) = shown.cell(g.x + dx, 1) {
                f.links.put(x, y, link.link);
            }
        }
    }
}

/// Reverses the cells of `shown` that show a byte of `matches` (sorted and
/// disjoint), and each `…` standing for one, keeping their look otherwise.
pub(super) fn reverse_matches(
    f: &mut Frame,
    shown: &TableLine,
    matches: &[(u32, u32)],
) {
    if matches.is_empty() {
        return;
    }
    let glyphs = shown.row.glyphs(shown.layout, shown.line, shown.view);
    reverse_glyphs(f, shown, matches, glyphs);
}

/// [`reverse_matches`] on a screen row of a framed table's row.
pub(super) fn reverse_framed_matches(
    f: &mut Frame,
    shown: &TableLine,
    matches: &[(u32, u32)],
) {
    if matches.is_empty() {
        return;
    }
    let glyphs =
        shown
            .row
            .framed_glyphs(shown.layout, shown.line, shown.view);
    reverse_glyphs(f, shown, matches, glyphs);
}

/// Reverses the cells of `glyphs`, those of `shown`, as [`reverse_matches`]
/// says.
fn reverse_glyphs<'a>(
    f: &mut Frame,
    shown: &TableLine,
    matches: &[(u32, u32)],
    glyphs: impl Iterator<Item = TableGlyph<'a>>,
) {
    let header = shown.row.is_header();
    // A screen row of a table row shows its bytes in order, left to right.
    let mut mi = 0;
    for g in glyphs {
        let (from, to) = match &g.part {
            CellPart::Text { offset } => (*offset, *offset + 1),
            CellPart::Ellipsis { hidden } if !hidden.is_empty() => {
                (hidden.start, hidden.end)
            }
            CellPart::Ellipsis { .. }
            | CellPart::Separator
            | CellPart::Empty
            | CellPart::Rule
            | CellPart::Border
            | CellPart::Junction => {
                continue;
            }
        };
        while mi < matches.len() && matches[mi].1 <= from {
            mi += 1;
        }
        if !matches.get(mi).is_some_and(|m| m.0 < to) {
            continue;
        }
        let underlined = g.extras.underline != UnderlineKind::None;
        let style = Style::reset().patch(look(g.style, underlined, header));
        for dx in 0..u32::from(g.width) {
            let Some(at) = shown.cell(g.x + dx, 1) else {
                break;
            };
            let cell = &mut f.buf[at];
            cell.set_style(style);
            cell.modifier.insert(Modifier::REVERSED);
        }
    }
}

/// Pushes onto `out` the non-empty matches of `q` in `row`'s cells, in
/// order.
pub(super) fn row_matches(
    q: &Query,
    row: &TableRow,
    out: &mut Vec<(u32, u32)>,
) {
    cell_matches(q, row.text(), row.ends(), |start, end| {
        if start < end {
            out.push((start, end));
        }
        Flow::Continue
    });
}

/// The header `id`, a table row, with its layout, and the row of `area` its
/// rule takes: the last; its own rows take those above.
fn header_lines(
    area: Rect,
    p: &mut Pane,
    id: BlockId,
) -> Option<(Arc<Block>, Arc<Layout>, u16)> {
    let rule = area.bottom().checked_sub(1)?;
    let block = p.doc.block(id);
    block.as_table_row()?;
    let layout = p.layout(id);
    Some((block, layout, rule))
}

/// Draws the header row `id` of the table `s.table` shows, pinned in `area`:
/// its screen rows, bold, then a dim rule under them, `┼` where it crosses a
/// separator. The mark column and the gutter beside it stay blank. The cells
/// of `area` lose any link they had, and its cells' links are drawn as
/// `links` gives them.
pub fn draw_table_header(
    f: &mut Frame,
    area: Rect,
    p: &mut Pane,
    id: BlockId,
    s: &ContentStyle,
    links: &mut impl LinkSource,
) {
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
    let (Some(view), Some((block, layout, rule))) =
        (s.table, header_lines(area, p, id))
    else {
        return;
    };
    let Some(row) = block.as_table_row() else {
        return;
    };
    let linked = links.enter_block(id, row.styled(), &layout);
    let text = s.text_area(area, p.opts.width);
    for (line, y) in (area.y..rule).enumerate() {
        let shown = TableLine {
            row,
            layout: &layout,
            line,
            view,
            text,
            y,
        };
        if linked && links.row(shown.shows()) {
            paint_row(f, &shown, None, links);
        } else {
            paint_row(f, &shown, None, &mut NoLinks);
        }
    }
    for (x, symbol) in view.rule() {
        if x >= u32::from(text.width) {
            break;
        }
        f.buf[(text.x + x as u16, rule)]
            .set_symbol(symbol)
            .set_style(Role::TableLines.style());
    }
}

/// Reverses the matches of `s.highlight` in the header
/// [`draw_table_header`] drew with the same arguments.
pub fn draw_table_header_highlights(
    f: &mut Frame,
    area: Rect,
    p: &mut Pane,
    id: BlockId,
    s: &ContentStyle,
) {
    let area = area.intersection(f.buf.area);
    let (Some(view), Some(q)) = (s.table, s.highlight) else {
        return;
    };
    let Some((block, layout, rule)) = header_lines(area, p, id) else {
        return;
    };
    let Some(row) = block.as_table_row() else {
        return;
    };
    let mut matches = Vec::new();
    row_matches(q, row, &mut matches);
    let text = s.text_area(area, p.opts.width);
    for (line, y) in (area.y..rule).enumerate() {
        let shown = TableLine {
            row,
            layout: &layout,
            line,
            view,
            text,
            y,
        };
        reverse_matches(f, &shown, &matches);
    }
}

/// A framed table's row as a frame draws it: the row, its grid, and the
/// widths it was laid out in. `None` for a row of no framed table.
pub(super) fn framed<'a>(
    block: &'a Block,
    layout: &'a Layout,
) -> Option<Framed<'a>> {
    let row = block.as_table_row()?;
    let grid = row.columns().grid()?;
    let solved = layout.table()?.solved()?;
    Some(Framed { row, grid, solved })
}

/// See [`framed`].
pub(super) struct Framed<'a> {
    pub row: &'a TableRow,
    pub grid: &'a Grid,
    pub solved: &'a Solved,
}

impl<'a> Framed<'a> {
    /// Its table's columns as they show in a text area `width` cells wide:
    /// see [`framed_view`].
    pub(super) fn view(
        &self,
        pans: &TablePans,
        width: u16,
    ) -> (ColumnView<'a>, u16) {
        framed_view(self.grid, self.solved, pans, width)
    }
}

/// The columns of `grid` at `solved`'s widths as they show in a text area
/// `width` cells wide, from where `pans` puts it (by its number; its start
/// without one), never past where its right edge shows
/// ([`ColumnView::panned`]); its lead's columns before them.
pub fn framed_view<'a>(
    grid: &'a Grid,
    solved: &'a Solved,
    pans: &TablePans,
    width: u16,
) -> (ColumnView<'a>, u16) {
    let lead = grid.lead_cols(width);
    let view = grid.view(solved, 0, width - lead);
    let pan = pans.get(&grid.number()).copied().unwrap_or_default();
    (view.panned(usize::from(pan.first), pan.into), lead)
}

/// Paints the lead of `grid` (a quote's bar, a list's indent) at the left of
/// `text` on screen row `y`.
pub(super) fn paint_lead(f: &mut Frame, grid: &Grid, text: Rect, y: u16) {
    let width = u32::from(text.width);
    let mut x = 0u32;
    for g in grid.lead_glyphs(text.width, 0) {
        if x >= width {
            break;
        }
        let w = u32::from(g.width);
        let symbol = if w > width - x { " " } else { g.symbol };
        for dx in 0..w.min(width - x) {
            let cell = &mut f.buf[(text.x + (x + dx) as u16, y)];
            if dx == 0 {
                cell.set_symbol(symbol).set_style(g.style);
            } else {
                cell.set_symbol(" ").set_style(g.style);
            }
        }
        x += w;
    }
}

/// A framed table on a row: its number, how far its lead reaches, and whether
/// its left and its right fade.
type TableHere = (u32, u16, bool, bool);

/// Fades the sides of each framed table `v` shows of `p` in `area`, as the
/// edges of the text fade where it goes on: its left where it is panned past
/// its first column, its right where columns go on past the window. Over its
/// rows on screen, right of its lead.
pub fn fade_framed_tables(
    f: &mut Frame,
    area: Rect,
    v: &Viewport,
    p: &mut Pane,
    s: &ContentStyle,
    colors: Option<(Rgb, Rgb)>,
) {
    let text = s.text_area(area, p.opts.width);
    // The table being gone through: its number, its first screen row, how far
    // it reaches past its lead, and which sides fade.
    let mut table: Option<(u32, u16, u16, bool, bool)> = None;
    let fade = |f: &mut Frame,
                table: Option<(u32, u16, u16, bool, bool)>,
                end: u16| {
        if let Some((_, top, lead, left, right)) = table
            && (left || right)
        {
            let rect =
                Rect::new(text.x + lead, top, text.width - lead, end - top);
            fade_sides(f, rect, left, right, colors);
        }
    };
    // Each block looked at once, however many rows it shows on.
    let mut block_here: Option<(BlockId, Option<TableHere>)> = None;
    let mut y = area.y;
    v.each_visible_row(p, |p, vr| {
        if y >= area.bottom() {
            return;
        }
        let here = match block_here {
            Some((id, here)) if id == vr.block => here,
            _ => {
                let block = p.doc.block(vr.block);
                let layout = p.layout(vr.block);
                let here = framed(&block, &layout).map(|row| {
                    let (view, lead) = row.view(s.pans, text.width);
                    (
                        row.grid.number(),
                        lead,
                        view.first > 0 || view.into > 0,
                        view.goes_on_right(),
                    )
                });
                block_here = Some((vr.block, here));
                here
            }
        };
        let same = matches!(
            (table, here),
            (Some((number, ..)), Some((now, ..))) if number == now
        );
        if !same {
            fade(f, table, y);
            table = here.map(|(number, lead, left, right)| {
                (number, y, lead, left, right)
            });
        }
        y += 1;
    });
    fade(f, table, y);
}
