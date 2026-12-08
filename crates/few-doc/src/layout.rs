//! Wrapping layout of a styled line into screen rows.
//!
//! [`StyledLine::layout`] and [`StyledLine::glyphs`] both advance through
//! [`Columns`], the single column model, so they cannot disagree about where
//! text lands.

use std::ops::ControlFlow;

use ratatui_core::style::Style;
use unicode_segmentation::UnicodeSegmentation;

use crate::cell_width;
use crate::image::{ImageZoom, PageMargins};
use crate::links::FoundLink;
use crate::styled::{Extras, StyledLine};
use crate::table::RowLayout;

/// How a line longer than the screen is split into rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Wrap {
    /// Break between any two graphemes when the row is full.
    Anywhere,
    /// Break after a space or tab when possible, otherwise anywhere.
    ///
    /// Trade-off: whitespace never hangs past the edge, so a space that lands
    /// on a full row leads the next row. Rows never exceed the width (except
    /// a lone grapheme wider than it) and always partition the text.
    Words,
    /// One row for the whole line, whatever the width.
    Chop,
}

/// The options a line is laid out under.
#[derive(Clone, Copy, Debug)]
pub struct LayoutOpts {
    /// Columns per row; 0 counts as 1, and `Chop` ignores it.
    pub width: u16,
    /// How long lines are split.
    pub wrap: Wrap,
    /// Columns between tab stops; 0 counts as 1.
    pub tab_width: u8,
    /// Pixels per terminal cell, width and height; `(0, 0)` when unknown.
    /// Only images use it; text layout ignores it.
    pub cell_px: (u16, u16),
    /// The display's pixels per point: an image shows this many times its
    /// size (see [`image_fit`](crate::image_fit)); 0 counts as 1. Only images
    /// use it.
    pub image_scale: u8,
    /// How large images are shown (see [`zoomed_fit`](crate::zoomed_fit)).
    /// Only images use it.
    pub image_zoom: ImageZoom,
    /// How large a table's cells may grow; [`TableOpts::NONE`] for text.
    /// Only table rows use it.
    pub table: TableOpts,
    /// The blank rows and columns round each page of a document of pages, and
    /// the text rows a book's cover fits whole in. Only pages and a cover use
    /// it.
    pub page_margins: PageMargins,
}

/// How large a table's cells may grow, in the options rows are laid out
/// under. Text carries [`TableOpts::NONE`], so its layouts are keyed as
/// they always were.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableOpts {
    /// The widest a column may be, in cells; 0 sets no limit.
    pub column_cap: u16,
    /// The tallest a row may be, in lines; 0 sets no limit.
    pub row_cap: u16,
    /// Every row but the header ends with a rule under its cells, on a screen
    /// row of its own (see
    /// [`TableRow::layout`](crate::table::TableRow::layout)).
    pub rules: bool,
}

impl TableOpts {
    /// No limits and no rules: what text carries.
    pub const NONE: TableOpts = TableOpts {
        column_cap: 0,
        row_cap: 0,
        rules: false,
    };
}

impl LayoutOpts {
    /// Every field but `image_scale`, `image_zoom`, `table` and
    /// `page_margins` in one word, for comparing and hashing in one step: the
    /// layout cache does both on every lookup.
    const fn packed(&self) -> u64 {
        let wrap = match self.wrap {
            Wrap::Anywhere => 0u64,
            Wrap::Words => 1,
            Wrap::Chop => 2,
        };
        self.width as u64
            | (self.tab_width as u64) << 16
            | wrap << 24
            | (self.cell_px.0 as u64) << 32
            | (self.cell_px.1 as u64) << 48
    }

    /// `image_scale` and `image_zoom` in one word, each value its own:
    /// compared, not hashed.
    const fn packed_images(&self) -> u32 {
        let zoom = match self.image_zoom {
            ImageZoom::Fit => 0,
            ImageZoom::Percent(percent) => percent as u32 + 1,
        };
        self.image_scale as u32 | zoom << 8
    }

    /// `page_margins`, one word read in one load: compared, not hashed.
    const fn packed_pages(&self) -> u32 {
        self.page_margins.packed
    }

    /// `table`'s caps in one word: compared, not hashed. Whether its rows
    /// are ruled is folded into the same word as they are compared.
    const fn packed_table(&self) -> u32 {
        self.table.column_cap as u32 | (self.table.row_cap as u32) << 16
    }
}

impl PartialEq for LayoutOpts {
    /// Two words compared at once, with no branch: the one the options are
    /// hashed by, and one where the images', the table's, the margins' and
    /// the cover's differences are folded together (any difference sets a bit
    /// there). The layout cache compares on every lookup.
    fn eq(&self, other: &LayoutOpts) -> bool {
        let images = self.packed_images() ^ other.packed_images();
        let table = self.packed_table() ^ other.packed_table();
        let rules = u32::from(self.table.rules != other.table.rules);
        let margins = self.packed_pages() ^ other.packed_pages();
        (self.packed() ^ other.packed())
            | u64::from(images | table | rules | margins)
            == 0
    }
}

impl Eq for LayoutOpts {}

/// Options that differ in `image_scale`, `image_zoom`, `table` or
/// `page_margins` alone hash alike, which equality allows: the word has no
/// room for them.
impl std::hash::Hash for LayoutOpts {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.packed());
    }
}

impl LayoutOpts {
    /// The options as far as they change a layout: under `Chop` the width is
    /// 0, otherwise at least 1.
    #[must_use]
    #[inline]
    pub const fn normalized(self) -> LayoutOpts {
        let width = match self.wrap {
            Wrap::Chop => 0,
            Wrap::Anywhere | Wrap::Words => {
                if self.width == 0 {
                    1
                } else {
                    self.width
                }
            }
        };
        LayoutOpts { width, ..self }
    }
}

/// A byte range of `StyledLine::text` drawn on one screen row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// The first byte of the row.
    pub start: u32,
    /// The byte after the row.
    pub end: u32,
}

/// A place on a row where a walk of its glyphs can start: the first byte of
/// a grapheme and the column it starts at, counted from the row's start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowPlace {
    /// The grapheme's first byte in `StyledLine::text`.
    pub offset: u32,
    /// The column it starts at.
    pub col: u32,
}

/// A block split into screen rows: a line's, an image's cell rows, or a
/// table row's lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The rows in order; they partition the text, and there is always at
    /// least one. A table row's rule, when it has one, is a last row of no
    /// text, starting past the text's end.
    pub rows: Vec<Row>,
    /// Under `Chop`, places along the one row: the first grapheme at or past
    /// every [`Layout::PLACE_EVERY`] bytes, so drawing a row scrolled far
    /// sideways starts near what shows. Empty for a row shorter than that,
    /// and for wrapped rows, which are never wider than the screen.
    places: Vec<RowPlace>,
    /// The links in the line's text, in order: empty unless the
    /// [`LayoutCache`](crate::LayoutCache) laying it out
    /// [finds them](crate::LayoutCache::detect_links). A table row's are
    /// found in each cell alone, their bytes counted in the row's text.
    pub links: Vec<FoundLink>,
    /// A table row's cells, line by line; `None` for text and images.
    table: Option<Box<RowLayout>>,
}

impl Layout {
    /// Bytes between the places kept along a row under `Chop`: a walk to any
    /// column passes at most this many bytes of glyphs before it.
    pub const PLACE_EVERY: u32 = 256;

    /// A layout of `rows` with no places kept.
    pub(crate) fn of_rows(rows: Vec<Row>) -> Layout {
        Layout {
            rows,
            places: Vec::new(),
            links: Vec::new(),
            table: None,
        }
    }

    /// The layout of a table row: its screen `rows` and its cells' lines.
    pub(crate) fn of_table_row(rows: Vec<Row>, table: RowLayout) -> Layout {
        Layout {
            table: Some(Box::new(table)),
            ..Layout::of_rows(rows)
        }
    }

    /// How a table row's cells lie on its rows; `None` for text and images.
    #[must_use]
    pub fn table(&self) -> Option<&RowLayout> {
        self.table.as_deref()
    }

    /// The bytes a table row's layout takes from the heap, kept behind an
    /// [`Arc`](std::sync::Arc): itself with the `Arc`'s counts, its rows,
    /// places and links as allocated, and its cells' lines; `None` for text
    /// and images.
    pub(crate) fn table_bytes(&self) -> Option<usize> {
        let table = self.table.as_deref()?;
        Some(
            2 * size_of::<usize>()
                + size_of::<Layout>()
                + self.rows.capacity() * size_of::<Row>()
                + self.places.capacity() * size_of::<RowPlace>()
                + self.links.capacity() * size_of::<FoundLink>()
                + table.heap_bytes(),
        )
    }

    /// Index of the row holding byte `offset`; clamps to the last row. In a
    /// table row, the row of the line of its cell that holds it; past the
    /// text's end, its rule's when it has one.
    #[must_use]
    pub fn row_containing(&self, offset: u32) -> usize {
        if let Some(table) = &self.table {
            return table.row_of(offset);
        }
        let idx = self.rows.partition_point(|r| r.end <= offset);
        idx.min(self.rows.len().saturating_sub(1))
    }

    /// The places kept along row `row`, after its start.
    fn places_of(&self, row: usize) -> &[RowPlace] {
        if row == 0 { &self.places } else { &[] }
    }

    /// The start of row `row` as a place.
    fn start_of(&self, row: usize) -> RowPlace {
        RowPlace {
            offset: self.rows.get(row).map_or(0, |r| r.start),
            col: 0,
        }
    }

    /// Where to start walking row `row`'s glyphs (with
    /// [`StyledLine::glyphs_from`]) to reach column `col`: the last place
    /// kept at or before it, else the row's start. At most
    /// [`PLACE_EVERY`](Layout::PLACE_EVERY) bytes of glyphs lie between it
    /// and the column.
    #[must_use]
    pub fn place_before_column(&self, row: usize, col: u32) -> RowPlace {
        let places = self.places_of(row);
        match places.partition_point(|p| p.col <= col) {
            0 => self.start_of(row),
            n => places[n - 1],
        }
    }

    /// Where to start walking row `row`'s glyphs to reach byte `offset`:
    /// the last place kept at or before it, else the row's start.
    #[must_use]
    pub fn place_before_offset(&self, row: usize, offset: u32) -> RowPlace {
        let places = self.places_of(row);
        match places.partition_point(|p| p.offset <= offset) {
            0 => self.start_of(row),
            n => places[n - 1],
        }
    }

    /// A byte of row `row` that every glyph starting before column `col` lies
    /// before: the first place kept at or past that column, else the row's
    /// end. Within [`PLACE_EVERY`](Layout::PLACE_EVERY) bytes of the first
    /// glyph at that column.
    #[must_use]
    pub fn offset_past_column(&self, row: usize, col: u32) -> u32 {
        let end = self.rows.get(row).map_or(0, |r| r.end);
        let places = self.places_of(row);
        places
            .get(places.partition_point(|p| p.col < col))
            .map_or(end, |p| p.offset)
    }
}

/// One grapheme to draw, or one cell of an expanded tab.
#[derive(Clone, Debug, PartialEq)]
pub struct Glyph<'a> {
    /// The grapheme, or `" "` for a cell of a tab.
    pub symbol: &'a str,
    /// Columns it takes (0 for a zero-width grapheme).
    pub width: u8,
    /// The style of the span it is in.
    pub style: Style,
    /// The span's attributes a `Style` cannot carry.
    pub extras: Extras,
    /// Byte offset of the grapheme in `StyledLine::text`; every cell of a
    /// tab shares the tab's offset.
    pub offset: u32,
}

/// How graphemes advance along a row: the column limit rows are filled to
/// (`Chop` is unbounded, 0 counts as 1) and the distance between tab stops.
#[derive(Clone, Copy)]
pub(crate) struct Columns {
    pub(crate) width: usize,
    pub(crate) tab_width: usize,
}

impl Columns {
    fn new(opts: LayoutOpts) -> Columns {
        Columns {
            width: match opts.wrap {
                Wrap::Chop => usize::MAX,
                Wrap::Anywhere | Wrap::Words => {
                    usize::from(opts.normalized().width)
                }
            },
            tab_width: usize::from(opts.tab_width),
        }
    }

    /// Where a grapheme lands when the row is at column `col`: whether the
    /// row must wrap first, and how many columns the grapheme occupies
    /// afterwards.
    ///
    /// A tab advances to the next multiple of `tab_width` (counted from the
    /// row start), clamped to `width`; it never wraps unless the row is
    /// already full. Zero-width graphemes never wrap. A grapheme wider than
    /// `width` is only accepted at column 0 (it overflows alone), so layout
    /// always terminates.
    pub(crate) fn place(self, col: usize, g: &str) -> (bool, usize) {
        if g == "\t" {
            let wrap = col >= self.width;
            let from = if wrap { 0 } else { col };
            let tw = self.tab_width.max(1);
            let stop = (from / tw + 1).saturating_mul(tw);
            (wrap, stop.min(self.width) - from)
        } else {
            let w = cell_width(g);
            (w > 0 && col > 0 && col.saturating_add(w) > self.width, w)
        }
    }
}

/// Break opportunities: ASCII space and tab only (not NBSP or other Unicode
/// spaces).
fn is_blank(g: &str) -> bool {
    g == " " || g == "\t"
}

/// Splits `text` into rows `cols.width` columns wide and hands each row's
/// bytes (offset by `base`) to `row`, in order, until it breaks. With
/// `words` a row breaks after its last space or tab, else anywhere (as it
/// does when a word fills the row). The rows partition the text, and there
/// is always at least one.
pub(crate) fn wrap_rows(
    text: &str,
    base: usize,
    cols: Columns,
    words: bool,
    row: impl FnMut(usize, usize) -> ControlFlow<()>,
) {
    wrap_rows_breaking::<false>(text, base, cols, words, &[], row);
}

/// [`wrap_rows`], with `SOFT` a row wrapping at words may also break before
/// each of `soft`, byte offsets into `text` in order (a soft break: where a
/// page's `<wbr>` stood). Without `SOFT` they are never looked at, so text
/// pays nothing for them.
pub(crate) fn wrap_rows_breaking<const SOFT: bool>(
    text: &str,
    base: usize,
    cols: Columns,
    words: bool,
    soft: &[u32],
    mut row: impl FnMut(usize, usize) -> ControlFlow<()>,
) {
    let mut row_start = 0usize;
    let mut col = 0usize;
    // (byte offset just after the last whitespace on this row, or of the
    // last soft break)
    let mut last_break: Option<usize> = None;
    // Where the walk over the graphemes last started.
    let mut walked_from = 0usize;
    // The first soft break not passed yet.
    let mut next_soft = 0usize;
    let mut it = text.grapheme_indices(true);
    while let Some((rel, g)) = it.next() {
        let pos = walked_from + rel;
        if SOFT && words {
            while soft.get(next_soft).is_some_and(|&at| (at as usize) < pos) {
                next_soft += 1;
            }
            // Never at the row's start: a row is never empty.
            if soft.get(next_soft).is_some_and(|&at| at as usize == pos)
                && pos > row_start
            {
                last_break = Some(pos);
            }
        }
        let (wrap, cells) = cols.place(col, g);
        if wrap {
            if let (true, Some(brk)) = (words, last_break) {
                // Break after the last whitespace and re-lay the tail of the
                // row.
                if row(base + row_start, base + brk).is_break() {
                    return;
                }
                row_start = brk;
                col = 0;
                last_break = None;
                walked_from = brk;
                if SOFT {
                    next_soft =
                        soft.partition_point(|&at| (at as usize) < brk);
                }
                it = text[brk..].grapheme_indices(true);
                continue;
            }
            if row(base + row_start, base + pos).is_break() {
                return;
            }
            row_start = pos;
            let (_, cells) = cols.place(0, g);
            col = cells;
            last_break = None;
        } else {
            col += cells;
        }
        if words && is_blank(g) {
            last_break = Some(pos + g.len());
        }
    }
    let _ = row(base + row_start, base + text.len());
}

impl StyledLine {
    /// The screen rows this line takes under `opts`; they partition the text.
    #[must_use]
    pub fn layout(&self, opts: LayoutOpts) -> Layout {
        let cols = Columns::new(opts);
        if opts.wrap == Wrap::Chop {
            return self.chopped(cols);
        }
        let mut rows = Vec::new();
        wrap_rows(
            self.text(),
            0,
            cols,
            opts.wrap == Wrap::Words,
            |start, end| {
                rows.push(Row {
                    start: start as u32,
                    end: end as u32,
                });
                ControlFlow::Continue(())
            },
        );
        Layout::of_rows(rows)
    }

    /// [`layout`](StyledLine::layout), a row wrapping at words also breaking
    /// before each of `soft`, byte offsets into the text in order.
    pub(crate) fn layout_breaking(
        &self,
        opts: LayoutOpts,
        soft: &[u32],
    ) -> Layout {
        let cols = Columns::new(opts);
        if opts.wrap == Wrap::Chop {
            return self.chopped(cols);
        }
        let mut rows = Vec::new();
        wrap_rows_breaking::<true>(
            self.text(),
            0,
            cols,
            opts.wrap == Wrap::Words,
            soft,
            |start, end| {
                rows.push(Row {
                    start: start as u32,
                    end: end as u32,
                });
                ControlFlow::Continue(())
            },
        );
        Layout::of_rows(rows)
    }

    /// The one row of this line under `Chop`, with a place kept at the
    /// first grapheme at or past every [`Layout::PLACE_EVERY`] bytes; a line
    /// shorter than that is not walked at all.
    fn chopped(&self, cols: Columns) -> Layout {
        let text = self.text();
        let every = Layout::PLACE_EVERY as usize;
        let mut places = Vec::new();
        if text.len() > every {
            places.reserve_exact(text.len() / every);
            let (mut col, mut next) = (0usize, every);
            for (pos, g) in text.grapheme_indices(true) {
                if pos >= next {
                    places.push(RowPlace {
                        offset: pos as u32,
                        col: u32::try_from(col).unwrap_or(u32::MAX),
                    });
                    next = (pos / every + 1) * every;
                }
                col += cols.place(col, g).1;
            }
        }
        Layout {
            rows: vec![Row {
                start: 0,
                end: text.len() as u32,
            }],
            places,
            links: Vec::new(),
            table: None,
        }
    }

    /// The cells to draw for `row` under `opts`; tabs expand to one `" "`
    /// glyph per column.
    ///
    /// A row that does not fit this line (a layout cached for other text,
    /// e.g. a block that failed to read and then recovered) never panics: its
    /// bounds are clamped to the text and rounded down to char boundaries,
    /// and only what fits is drawn.
    #[inline]
    pub fn glyphs(
        &self,
        row: Row,
        opts: LayoutOpts,
    ) -> impl Iterator<Item = Glyph<'_>> {
        self.glyphs_from(row, RowPlace::default(), opts)
    }

    /// The cells to draw for `row` under `opts`, from `from` on: the glyphs
    /// [`glyphs`](StyledLine::glyphs) gives from that grapheme on, its tabs
    /// reaching the same stops. `from` is a place of this row from its
    /// layout ([`Layout::place_before_column`],
    /// [`Layout::place_before_offset`]); from a place before the row, the
    /// walk starts at the row's start.
    #[inline]
    pub fn glyphs_from(
        &self,
        row: Row,
        from: RowPlace,
        opts: LayoutOpts,
    ) -> impl Iterator<Item = Glyph<'_>> {
        let text = self.text();
        let end = text.floor_char_boundary(row.end as usize);
        let (at, col) = if from.offset > row.start {
            (from.offset as usize, from.col as usize)
        } else {
            (row.start as usize, 0)
        };
        let start = text.floor_char_boundary(at.min(end));
        RowGlyphs {
            line: self,
            base: start,
            graphemes: text[start..end].grapheme_indices(true),
            col,
            cols: Columns::new(opts),
            tab_left: 0,
            tab_offset: 0,
        }
    }
}

struct RowGlyphs<'a> {
    line: &'a StyledLine,
    base: usize,
    graphemes: unicode_segmentation::GraphemeIndices<'a>,
    col: usize,
    cols: Columns,
    /// Remaining blank cells of the tab being emitted, with its offset.
    tab_left: usize,
    tab_offset: u32,
}

impl<'a> Iterator for RowGlyphs<'a> {
    type Item = Glyph<'a>;

    #[inline]
    fn next(&mut self) -> Option<Glyph<'a>> {
        if self.tab_left == 0 {
            let (rel, g) = self.graphemes.next()?;
            let offset = (self.base + rel) as u32;
            let (_, cells) = self.cols.place(self.col, g);
            self.col += cells;
            if g != "\t" {
                let (style, extras) = self.line.style_at(offset);
                return Some(Glyph {
                    symbol: g,
                    width: cells.min(255) as u8,
                    style,
                    extras,
                    offset,
                });
            }
            self.tab_left = cells;
            self.tab_offset = offset;
            debug_assert!(
                cells > 0,
                "a tab always advances at least one column"
            );
        }
        self.tab_left -= 1;
        let (style, extras) = self.line.style_at(self.tab_offset);
        Some(Glyph {
            symbol: " ",
            width: 1,
            style,
            extras,
            offset: self.tab_offset,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use proptest::prelude::*;
    use ratatui_core::style::Style;

    fn line(text: &str) -> StyledLine {
        let mut l = StyledLine::default();
        l.push(text, Style::new());
        l
    }
    fn opts(width: u16, wrap: Wrap, tab_width: u8) -> LayoutOpts {
        LayoutOpts {
            width,
            wrap,
            tab_width,
            cell_px: (0, 0),
            image_scale: 1,
            image_zoom: ImageZoom::Fit,
            table: TableOpts::NONE,
            page_margins: PageMargins::default(),
        }
    }
    fn rows(
        text: &str,
        width: u16,
        wrap: Wrap,
        tab_width: u8,
    ) -> Vec<(u32, u32)> {
        line(text)
            .layout(opts(width, wrap, tab_width))
            .rows
            .iter()
            .map(|r| (r.start, r.end))
            .collect()
    }
    /// The screen rows of `text` as drawn: each row's glyph symbols joined,
    /// so a tab shows as the spaces it expands to.
    fn rendered(
        text: &str,
        width: u16,
        wrap: Wrap,
        tab_width: u8,
    ) -> Vec<String> {
        let l = line(text);
        let o = opts(width, wrap, tab_width);
        l.layout(o)
            .rows
            .iter()
            .map(|r| l.glyphs(*r, o).map(|g| g.symbol).collect::<String>())
            .collect()
    }
    fn assert_rendered(table: &[(&str, u16, Wrap, u8, &[&str])]) {
        for &(text, width, wrap, tab_width, want) in table {
            assert_eq!(
                rendered(text, width, wrap, tab_width),
                want,
                "{text:?} at width {width}, {wrap:?}, tab width {tab_width}"
            );
        }
    }

    /// The columns each grapheme of a row takes when the row starts at
    /// column 0, worked out without the layout code: the grapheme's unicode
    /// width, or for a tab the distance to the next multiple of `tab_width`,
    /// cut at `width`.
    fn naive_columns(
        row: &str,
        width: usize,
        tab_width: usize,
    ) -> Vec<usize> {
        let mut col = 0;
        row.graphemes(true)
            .map(|g| {
                let w = if g == "\t" {
                    ((col / tab_width + 1) * tab_width).min(width) - col
                } else {
                    cell_width(g)
                };
                col += w;
                w
            })
            .collect()
    }

    #[test]
    fn a_line_wraps_anywhere_at_words_or_not_and_tabs_reach_their_stops() {
        use Wrap::{Anywhere, Chop, Words};
        let family = "👨\u{200d}👩\u{200d}👧";
        let eight = " ".repeat(8);
        let at_a_stop = format!("abcdefgh{eight}x");
        assert_rendered(&[
            // An empty line is one empty row in every mode.
            ("", 5, Anywhere, 8, &[""]),
            // Text exactly as wide as the row leaves no trailing empty row.
            ("abc", 3, Anywhere, 8, &["abc"]),
            // Width 0 lays out as width 1.
            ("abc", 0, Anywhere, 8, &["a", "b", "c"]),
            // A wide character never straddles two rows; one wider than the
            // row is placed alone, and layout still ends.
            ("a界b", 2, Anywhere, 8, &["a", "界", "b"]),
            ("界界", 1, Anywhere, 8, &["界", "界"]),
            // Zero-width graphemes take no column but still belong to a row,
            // and never force a wrap; a ZWJ family emoji is one unit.
            ("a\u{301}b", 1, Anywhere, 8, &["a\u{301}", "b"]),
            (family, 1, Anywhere, 8, &[family]),
            // A word longer than the row breaks anywhere.
            ("ab cdefghij", 4, Words, 8, &["ab ", "cdef", "ghij"]),
            // Trailing spaces; the break is after the last space that fits.
            ("ab   ", 3, Words, 8, &["ab ", "  "]),
            ("a b c d", 4, Words, 8, &["a b ", "c d"]),
            // A space landing on a full row leads the next one instead of
            // hanging past the edge.
            ("abcd ef", 4, Words, 8, &["abcd", " ef"]),
            // A tab is a break point too, and the tail is laid out again from
            // the new row start, where its tabs count from column 0.
            ("a bcd e\tfg", 4, Words, 4, &["a ", "bcd ", "e   ", "fg"]),
            // Rewinding past wide glyphs.
            ("a b界界", 4, Words, 8, &["a ", "b界", "界"]),
            // NBSP and other Unicode spaces are not break points.
            ("ab\u{a0}cd", 4, Words, 8, &["ab\u{a0}c", "d"]),
            // A tab runs to the next stop counted from the row start, and its
            // columns count toward wrapping; Chop expands it in full.
            ("a\tb", 5, Anywhere, 8, &["a    ", "b"]),
            ("a\tb", 1, Chop, 8, &["a       b"]),
            // A tab exactly at a stop advances a whole stop.
            ("abcdefgh\tx", 40, Anywhere, 8, &[at_a_stop.as_str()]),
            // Tab width 0 behaves as 1.
            ("a\tb", 10, Anywhere, 0, &["a b"]),
            // A tab is cut at the row width and never breaks by itself.
            ("\tb", 5, Anywhere, 8, &["     ", "b"]),
            // A tab at the start of a wrapped row counts from that row.
            ("abcd\tx", 4, Anywhere, 4, &["abcd", "    ", "x"]),
        ]);
    }

    #[test]
    fn stale_rows_draw_only_what_fits_the_text() {
        /// The glyphs drawn, as (symbol, byte offset).
        type Drawn<'a> = &'a [(&'a str, u32)];
        // a: 0, é: 1..3, €: 3..6, b: 6..7
        let table: &[(&str, u32, u32, Drawn)] = &[
            // A row ending past the text draws what fits.
            ("abc", 1, 15, &[("b", 1), ("c", 2)]),
            // A row starting at or past the end of the text draws nothing.
            ("abc", 3, 3, &[]),
            ("", 0, 5, &[]),
            // Bounds inside a multibyte character round down to its start.
            ("aé€b", 2, 5, &[("é", 1)]),
            ("aé€b", 4, 7, &[("€", 3), ("b", 6)]),
            ("aé€b", 4, 5, &[]),
        ];
        for &(text, start, end, want) in table {
            let l = line(text);
            let drawn: Vec<(&str, u32)> = l
                .glyphs(Row { start, end }, opts(80, Wrap::Anywhere, 8))
                .map(|g| (g.symbol, g.offset))
                .collect();
            assert_eq!(drawn, want, "{text:?} drawn as row {start}..{end}");
        }
    }

    #[test]
    fn long_line_is_linear_and_complete() {
        let text = "ab cd ".repeat(50_000);
        let r = rows(&text, 80, Wrap::Words, 8);
        assert_eq!(r.last().unwrap().1 as usize, text.len());
        let r = rows(&"x".repeat(1_000_000), 7, Wrap::Anywhere, 8);
        assert_eq!(r.len(), 1_000_000usize.div_ceil(7));
    }

    fn wrap_strategy() -> impl Strategy<Value = Wrap> {
        prop_oneof![Just(Wrap::Anywhere), Just(Wrap::Words), Just(Wrap::Chop)]
    }

    proptest! {
        #[test]
        fn rows_partition_any_text_and_fit_the_width(
            text in "[\\PC\u{1}-\u{1f}\u{7f}]{0,80}",
            width in 0u16..20,
            wrap in wrap_strategy(),
            tw in 0u8..10,
        ) {
            let r = rows(&text, width, wrap, tw);
            prop_assert_eq!(r.first().unwrap().0, 0);
            prop_assert_eq!(r.last().unwrap().1 as usize, text.len());
            for w in r.windows(2) {
                prop_assert_eq!(w[0].1, w[1].0);
            }
            if !text.is_empty() {
                for (s, e) in &r {
                    prop_assert!(s < e || (*s == 0 && *e == 0));
                }
            }
            for (s, e) in &r {
                prop_assert!(
                    text.is_char_boundary(*s as usize)
                        && text.is_char_boundary(*e as usize)
                );
            }
            if wrap == Wrap::Chop {
                prop_assert_eq!(&r, &vec![(0, text.len() as u32)]);
            }
            // Wrapped, every row fits the width, unless one grapheme wider
            // than it stands alone.
            if wrap != Wrap::Chop {
                let width = usize::from(width.max(1));
                for (s, e) in &r {
                    let cols = naive_columns(
                        &text[*s as usize..*e as usize],
                        width,
                        usize::from(tw.max(1)),
                    );
                    let total: usize = cols.iter().sum();
                    let nonzero = cols.iter().filter(|w| **w > 0).count();
                    prop_assert!(
                        total <= width || nonzero == 1,
                        "row {s}..{e} is {total} cols"
                    );
                }
            }
        }

        #[test]
        fn glyph_widths_fit_and_match_column_count(
            text in "[a-z界é\t \u{301}]{0,60}",
            width in 2u16..20,
            wrap in prop_oneof![Just(Wrap::Anywhere), Just(Wrap::Words)],
            tw in 1u8..10,
        ) {
            let l = line(&text);
            let o = opts(width, wrap, tw);
            let lay = l.layout(o);
            for row in &lay.rows {
                let gl: Vec<_> = l.glyphs(*row, o).collect();
                let sum: usize = gl.iter().map(|g| g.width as usize).sum();
                prop_assert!(sum <= width as usize);
                let row_text =
                    &l.text()[row.start as usize..row.end as usize];
                let naive: usize =
                    naive_columns(row_text, width as usize, tw as usize)
                        .iter()
                        .sum();
                prop_assert_eq!(naive, sum);
                for g in &gl {
                    if g.symbol != " "
                        || l.text().as_bytes()[g.offset as usize] != b'\t'
                    {
                        prop_assert!(
                            g.offset >= row.start && g.offset < row.end
                        );
                        prop_assert!(
                            l.text().is_char_boundary(g.offset as usize)
                        );
                        let rel = (g.offset - row.start) as usize;
                        prop_assert!(
                            row_text
                                .grapheme_indices(true)
                                .any(|(i, _)| i == rel)
                        );
                    }
                }
            }
        }

        #[test]
        fn a_walk_from_a_place_goes_on_as_the_walk_from_the_row_start(
            text in "[a-c界é\t \u{301}]{0,1200}",
            wrap in wrap_strategy(),
            width in 1u16..90,
            tw in 1u8..10,
            col in 0u32..2500,
            at in 0u32..3000,
        ) {
            let l = line(&text);
            let o = opts(width, wrap, tw);
            let lay = l.layout(o);
            for (r, row) in lay.rows.iter().enumerate() {
                // Every glyph with the column it starts at, from the row's
                // start.
                let walked = |from: RowPlace| {
                    let mut c = from.col;
                    l.glyphs_from(*row, from, o)
                        .map(|g| {
                            let start = c;
                            c += u32::from(g.width);
                            (g, start)
                        })
                        .collect::<Vec<_>>()
                };
                let all = walked(RowPlace {
                    offset: row.start,
                    col: 0,
                });
                let first_at = |col: u32| {
                    all.iter()
                        .find(|(g, start)| *start >= col && g.width > 0)
                        .map_or(row.end, |(g, _)| g.offset)
                };
                for place in [
                    lay.place_before_column(r, col),
                    lay.place_before_offset(r, at),
                ] {
                    let tail: Vec<_> = all
                        .iter()
                        .filter(|(g, _)| g.offset >= place.offset)
                        .cloned()
                        .collect();
                    prop_assert_eq!(walked(place), tail, "from {:?}", place);
                }
                // Near what it is asked for: the walk reaches it within a
                // stretch of bytes (and a grapheme), not from the row's
                // start.
                let place = lay.place_before_column(r, col);
                prop_assert!(place.col <= col);
                prop_assert!(
                    first_at(col) - place.offset < Layout::PLACE_EVERY + 16,
                    "{:?} for column {}",
                    place,
                    col
                );
                let place = lay.place_before_offset(r, at);
                prop_assert!(place.offset <= at.max(row.start));
                prop_assert!(
                    at.clamp(row.start, row.end) - place.offset
                        < Layout::PLACE_EVERY + 16
                );
                // Past it: no glyph starting before the column lies there.
                let past = lay.offset_past_column(r, col);
                prop_assert!(past <= row.end);
                prop_assert!(
                    all.iter()
                        .all(|(g, start)| *start >= col || g.offset < past)
                );
                prop_assert!(
                    past - first_at(col).min(past) < Layout::PLACE_EVERY + 16
                );
            }
        }
    }
}
