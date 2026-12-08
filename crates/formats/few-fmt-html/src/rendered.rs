//! What a page's preview knows of its source, and the state of its tables and
//! pictures the viewer sets: where each block came from, what the page says
//! of itself, where its main content starts, whether its tables show at their
//! widest, and how its pictures show.

use std::sync::Arc;

use few_doc::table::TableColumns;
use few_doc::{Block, BlockId, Direction, Lead, LinePictures, Rendered};

use crate::picture::{PictureSlot, Src};

/// The facet of an [`HtmlDocument`](crate::HtmlDocument).
pub(crate) struct HtmlRendered {
    /// Each block's 1-based source line, never going back.
    pub lines: Box<[u32]>,
    /// The source byte where each block's line starts, never going back.
    pub bytes: Box<[u32]>,
    /// The bytes of a code unit of the source's encoding: 2 in UTF-16,
    /// else 1.
    pub unit: u8,
    pub facts: Vec<(&'static str, String)>,
    pub start: Option<BlockId>,
    /// The page's pictures, the block each is, and what each shows as.
    pub pictures: LinePictures<PictureSlot>,
    /// Its framed tables' columns.
    pub tables: Box<[Arc<TableColumns>]>,
}

impl HtmlRendered {
    /// What picture `slot` shows as: its line saying why the viewer couldn't
    /// draw it, its line saying why it can't be read, its line where pictures
    /// show as lines (`line`), else the picture.
    pub(crate) fn picture(&self, slot: u32, line: &Arc<Block>) -> Arc<Block> {
        Arc::clone(self.pictures.shown(slot, line))
    }

    /// About how many bytes it holds on the heap: its source map, facts,
    /// pictures (an inline SVG's bytes, a `data:` URI's; a book's pictures
    /// their names alone) and tables' grids.
    pub(crate) fn heap_bytes(&self) -> usize {
        let facts: usize = (self.facts.iter())
            .map(|(_, value)| size_of::<(&str, String)>() + value.capacity())
            .sum();
        let pictures: usize = (self.pictures.pictures().iter())
            .map(|picture| {
                let src = match &picture.src {
                    Src::File(path) => path.as_os_str().len(),
                    Src::Data(uri) => uri.len(),
                    Src::Svg(bytes) => bytes.len(),
                    Src::Book(_, name) => name.len(),
                };
                src + picture.alt.len()
                    + picture.link.as_ref().map_or(0, |link| link.len())
                    + 4 * usize::from(picture.lead.cols())
            })
            .sum();
        let tables: usize = (self.tables.iter())
            .map(|table| {
                size_of::<TableColumns>()
                    + table.grid().map_or(0, |g| g.heap_bytes())
            })
            .sum();
        size_of_val(&*self.lines)
            + size_of_val(&*self.bytes)
            + self.pictures.heap_bytes()
            + facts
            + pictures
            + tables
    }
}

impl Rendered for HtmlRendered {
    fn source_byte(&self, id: BlockId) -> u64 {
        self.bytes
            .get(id.0 as usize)
            .or(self.bytes.last())
            .map_or(0, |&b| u64::from(b))
    }

    fn source_line(&self, id: BlockId) -> u64 {
        self.lines
            .get(id.0 as usize)
            .or(self.lines.last())
            .map_or(1, |&l| u64::from(l))
    }

    fn block_at_byte(&self, byte: u64) -> Option<BlockId> {
        if self.bytes.is_empty() {
            return None;
        }
        // A byte inside a code unit (a line of UTF-16 read as bytes starts
        // within one) is taken at the next.
        let byte = byte.next_multiple_of(u64::from(self.unit));
        let byte = u32::try_from(byte).unwrap_or(u32::MAX);
        // The last block starting at or before the byte, then the first from
        // its line.
        let after = self.bytes.partition_point(|&b| b <= byte);
        let Some(last) = after.checked_sub(1) else {
            return Some(BlockId(0));
        };
        let line = self.bytes[last];
        Some(BlockId(self.bytes.partition_point(|&b| b < line) as u64))
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        self.facts.clone()
    }

    fn set_tables_widest(&self, widest: bool) -> bool {
        let mut changed = false;
        for table in &self.tables {
            if let Some(grid) = table.grid() {
                changed |= grid.set_widest(widest);
            }
        }
        changed
    }

    fn has_pictures(&self) -> bool {
        !self.pictures.is_empty()
    }

    fn pictures_as_lines(&self, lines: bool) -> bool {
        self.pictures.set_as_lines(lines)
    }

    fn picture_failed(&self, id: BlockId, reason: &str) -> bool {
        self.pictures.failed(id, reason)
    }

    fn picture_near(&self, id: BlockId, dir: Direction) -> Option<BlockId> {
        self.pictures.near(id, dir)
    }

    fn start_block(&self) -> Option<BlockId> {
        self.start
    }

    fn picture_lead(&self, id: BlockId) -> Option<Arc<Lead>> {
        self.pictures.lead(id)
    }
}
