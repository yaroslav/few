//! Shared helpers for the ui tests.

use std::sync::Arc;

use few_doc::{
    Anchor, Block, BlockId, Cancel, Cuts, Direction, Document, Flow,
    ImageZoom, LayoutCache, LayoutOpts, LineNumber, Match, PageMargins, Pane,
    Query, Refresh, StyledLine, TableOpts, Viewport, Wrap,
};
use few_term::Frame;
use ratatui_core::buffer::CellWidth;
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Modifier, Style};

use super::{ContentStyle, draw_content, draw_highlights};

/// Plain lines with ordinal block ids; numbering and total are configurable.
pub struct VecDoc {
    pub lines: Vec<String>,
    pub numbers: fn(u64) -> LineNumber,
    pub total: Option<Option<u64>>,
    /// Replaces the content of block 0 (for styled-text tests).
    pub styled: Option<StyledLine>,
    /// Where each block stands in its line; none given, every block is a
    /// whole line.
    pub cuts: Vec<Cuts>,
    /// Blocks given as they are, in place of the lines' (see
    /// [`VecDoc::of_blocks`]).
    pub blocks: Vec<Arc<Block>>,
}

impl VecDoc {
    pub fn new(lines: &[&str]) -> VecDoc {
        VecDoc {
            lines: lines.iter().map(|s| s.to_string()).collect(),
            numbers: |n| LineNumber::Known(n + 1),
            total: None,
            styled: None,
            cuts: Vec::new(),
            blocks: Vec::new(),
        }
    }

    /// A document of `blocks` as they are: formed lines, say. Its lines are
    /// their text.
    pub fn of_blocks(blocks: Vec<Block>) -> VecDoc {
        let texts: Vec<&str> = blocks
            .iter()
            .map(|b| b.as_line().map_or("", StyledLine::text))
            .collect();
        let mut doc = VecDoc::new(&texts);
        doc.blocks = blocks.into_iter().map(Arc::new).collect();
        doc
    }

    /// One line cut into `pieces`, a block each, as a document cuts a line
    /// too long to handle in one piece.
    pub fn cut_line(pieces: &[&str]) -> VecDoc {
        let last = pieces.len().saturating_sub(1);
        VecDoc {
            cuts: (0..pieces.len())
                .map(|i| Cuts {
                    before: i > 0,
                    after: i < last,
                })
                .collect(),
            ..VecDoc::new(pieces)
        }
    }
}

impl Document for VecDoc {
    fn first(&self) -> Option<BlockId> {
        (!self.lines.is_empty()).then_some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        self.lines.len().checked_sub(1).map(|n| BlockId(n as u64))
    }
    fn next(&self, id: BlockId) -> Option<BlockId> {
        let n = id.0 + 1;
        (n < self.lines.len() as u64).then_some(BlockId(n))
    }
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        id.0.checked_sub(1).map(BlockId)
    }
    fn block(&self, id: BlockId) -> Arc<Block> {
        if let Some(block) = self.blocks.get(id.0 as usize) {
            return Arc::clone(block);
        }
        if let (0, Some(l)) = (id.0, &self.styled) {
            return Arc::new(Block::Line(l.clone()));
        }
        let mut l = StyledLine::default();
        l.push(&self.lines[id.0 as usize], Style::new());
        l.set_cuts(self.cuts.get(id.0 as usize).copied().unwrap_or_default());
        Arc::new(Block::Line(l))
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        self.first()
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.lines.len() as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        (self.numbers)(id.0)
    }
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let i = line.checked_sub(1)?;
        (i < self.lines.len() as u64).then_some(BlockId(i))
    }
    fn total_lines(&self) -> Option<u64> {
        self.total.unwrap_or(Some(self.lines.len() as u64))
    }
    fn len_bytes(&self) -> u64 {
        self.lines.iter().map(|l| l.len() as u64 + 1).sum()
    }
    fn is_complete(&self) -> bool {
        true
    }
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
}

/// Draws `doc` from its first block into `area` of `f`, the text laid out
/// `width` columns wide.
pub fn draw_doc(
    f: &mut Frame,
    area: Rect,
    doc: &VecDoc,
    s: &ContentStyle,
    width: u16,
    wrap: Wrap,
) {
    let mut layouts = LayoutCache::new(64);
    let mut pane = Pane {
        doc,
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
    let v = Viewport::at(
        doc.first()
            .map(Anchor::start)
            .unwrap_or(Anchor::start(BlockId(0))),
        area.height,
    );
    draw_content(f, area, &v, &mut pane, s);
    draw_highlights(f, area, &v, &mut pane, s);
}

/// The text of row `y`, skipping cells covered by a wide glyph.
pub fn row_text(f: &Frame, y: u16) -> String {
    let mut out = String::new();
    let mut skip = 0;
    for x in 0..f.width() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let sym = f.buf.cell((x, y)).unwrap().symbol();
        skip = usize::from(sym.cell_width()).saturating_sub(1);
        out.push_str(sym);
    }
    out
}

/// The column where `needle` first starts in row `y` (one char per column).
pub fn col_of(f: &Frame, y: u16, needle: &str) -> u16 {
    let row = row_text(f, y);
    let at = row
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not in {row:?}"));
    row[..at].chars().count() as u16
}

/// Asserts that `len` cells from `(x, y)` have foreground `fg` and the given
/// boldness.
pub fn assert_cells_at(
    f: &Frame,
    x: u16,
    y: u16,
    len: u16,
    fg: Color,
    bold: bool,
) {
    for cx in x..x + len {
        let c = f.buf.cell((cx, y)).unwrap();
        assert_eq!(c.fg, fg, "fg at ({cx}, {y}) {:?}", c.symbol());
        assert_eq!(
            c.modifier.contains(Modifier::BOLD),
            bold,
            "bold at ({cx}, {y}) {:?}",
            c.symbol()
        );
    }
}

/// [`assert_cells_at`] for the first `needle` in row `y`.
pub fn assert_cells(f: &Frame, y: u16, needle: &str, fg: Color, bold: bool) {
    let x = col_of(f, y, needle);
    assert_cells_at(f, x, y, needle.chars().count() as u16, fg, bold);
}

/// A `w` × `h` frame whose cells all hold `ch`.
pub fn frame_filled(w: u16, h: u16, ch: char) -> Frame {
    let mut f = Frame::new(w, h);
    for c in f.buf.content.iter_mut() {
        c.set_char(ch);
    }
    f
}
