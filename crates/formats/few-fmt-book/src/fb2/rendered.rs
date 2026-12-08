//! A part's pictures and framed tables, as its viewer sets them: each picture
//! shown as itself, as its line where the terminal draws none, or as its line
//! saying why it can't be drawn; each table at its widest or fitted.

use std::sync::Arc;

use few_doc::StyledLine;
use few_doc::look::{DocLooks, Nesting, Part, render};
use few_doc::table::TableColumns;
use few_doc::{
    Block, BlockId, Direction, ImageKind, ImageSource, Lead, LinePicture,
    LinePictures, Rendered,
};

use super::build::{marked, shown_alt};

/// A picture's source, read as what it is, or why it can't be shown.
pub(crate) type Opened = Result<Arc<dyn ImageSource>, String>;

/// A picture of a part: its source, and what its line is made of.
pub(crate) struct PictureSlot {
    /// Its alternative text.
    pub alt: Box<str>,
    /// What holds it.
    pub nesting: Nesting,
    /// The columns its nesting takes before it.
    pub indent: u16,
    /// What goes before each of its rows: its line's lead.
    pub lead: Arc<Lead>,
    /// The book's cover, whole on the first screen, rather than a picture
    /// among the lines.
    pub cover: bool,
    /// Its source, told what it is when the part was built (fetching its
    /// bytes from the book when it is drawn), or why it can't be shown.
    pub opened: Opened,
}

impl LinePicture for PictureSlot {
    fn source(&self) -> Result<&Arc<dyn ImageSource>, &str> {
        self.opened.as_ref().map_err(String::as_str)
    }

    fn kind(&self) -> ImageKind {
        if self.cover {
            ImageKind::Cover
        } else {
            ImageKind::Inline {
                indent: self.indent,
            }
        }
    }

    fn lead(&self) -> &Arc<Lead> {
        &self.lead
    }

    fn line_saying(&self, reason: &str, looks: &DocLooks) -> Block {
        line_of(&self.alt, Some(reason), &self.nesting, looks)
    }
}

/// The [`Rendered`] of a part of an FB2: its pictures and tables, its blocks
/// numbered from 0.
pub struct Fb2Rendered {
    pub(crate) pictures: LinePictures<PictureSlot>,
    pub(crate) tables: Box<[Arc<TableColumns>]>,
}

impl Fb2Rendered {
    /// What its pictures hold (their words: their bytes stay in the book
    /// until drawn), and its tables' grids.
    pub(crate) fn heap_bytes(&self) -> usize {
        let pictures: usize = (self.pictures.pictures().iter())
            .map(|picture| picture.alt.len())
            .sum();
        let tables: usize = (self.tables.iter())
            .map(|table| {
                size_of::<TableColumns>()
                    + table.grid().map_or(0, |g| g.heap_bytes())
            })
            .sum();
        self.pictures.heap_bytes() + pictures + tables
    }
}

/// A picture's line, `[image: alt]` or `[image: alt — reason]`, dim, as held
/// by `nesting`.
pub(crate) fn line_of(
    alt: &str,
    reason: Option<&str>,
    nesting: &Nesting,
    looks: &DocLooks,
) -> Block {
    let line = marked(&shown_alt(alt, reason), looks.dim);
    render(&Part::Paragraph, line, nesting, looks)
        .into_iter()
        .next()
        .unwrap_or_else(|| Block::Line(StyledLine::default()))
}

impl Rendered for Fb2Rendered {
    /// The block itself: a part's blocks go forward.
    fn source_byte(&self, id: BlockId) -> u64 {
        id.0
    }

    fn source_line(&self, _: BlockId) -> u64 {
        1
    }

    fn block_at_byte(&self, byte: u64) -> Option<BlockId> {
        Some(BlockId(byte))
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        Vec::new()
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

    fn picture_lead(&self, id: BlockId) -> Option<Arc<Lead>> {
        self.pictures.lead(id)
    }
}
