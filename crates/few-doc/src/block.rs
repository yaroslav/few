use crate::formed::FormedLine;
use crate::image::ImageBlock;
use crate::styled::StyledLine;
use crate::table::TableRow;

/// The content of one block of a document.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Block {
    /// Styled text: a line, or one segment of a very long line.
    Line(StyledLine),
    /// An image, shown as a box of cells.
    Image(ImageBlock),
    /// One row of a table. Boxed, so text blocks are no larger for it.
    TableRow(Box<TableRow>),
    /// A line set in a structured document: a lead before each of its rows,
    /// preformatted, or a rule. Boxed, so text blocks are no larger for it.
    Formed(Box<FormedLine>),
}

impl Block {
    /// The styled text, when this block is text: a formed line's text
    /// without its lead.
    #[must_use]
    pub fn as_line(&self) -> Option<&StyledLine> {
        match self {
            Block::Line(l) => Some(l),
            Block::Formed(f) => Some(f.line()),
            Block::Image(_) | Block::TableRow(_) => None,
        }
    }

    /// The formed line, when this block is one: for what places its rows'
    /// columns (the lead comes first).
    #[must_use]
    pub fn formed(&self) -> Option<&FormedLine> {
        match self {
            Block::Formed(f) => Some(f),
            Block::Line(_) | Block::Image(_) | Block::TableRow(_) => None,
        }
    }

    /// The image, when this block is one.
    #[must_use]
    pub fn as_image(&self) -> Option<&ImageBlock> {
        match self {
            Block::Image(i) => Some(i),
            Block::Line(_) | Block::TableRow(_) | Block::Formed(_) => None,
        }
    }

    /// The table row, when this block is one.
    #[must_use]
    pub fn as_table_row(&self) -> Option<&TableRow> {
        match self {
            Block::TableRow(row) => Some(row),
            Block::Line(_) | Block::Image(_) | Block::Formed(_) => None,
        }
    }
}
