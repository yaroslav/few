//! The pictures and tables of a book's units, as one document's: what its
//! viewer sets holds for every unit, those read later too.

use std::sync::Arc;

use super::text::UnitText;
use super::{
    BookReader, OVER_NEXT_RULE, ReadUnit, SAID, said_block, said_index, split,
};
use crate::block::Block;
use crate::document::Document;
use crate::formed::Lead;
use crate::ids::BlockId;
use crate::rendered::Rendered;
use crate::search::Direction;

/// The [`Rendered`] of a book's text across its units: each unit's own (its
/// blocks numbered from 0) answers for that unit's blocks, and what the
/// viewer sets is kept in the book's [`Units`](super::Units) for every unit
/// read later. The source a block came from is the book itself, its blocks
/// named by their ids, which only go forward.
pub(crate) struct UnitRendered<R: BookReader> {
    reader: Arc<R>,
}

impl<R: BookReader> UnitRendered<R> {
    /// The pictures and tables of `reader`'s book.
    pub(crate) fn new(reader: Arc<R>) -> UnitRendered<R> {
        UnitRendered { reader }
    }

    /// The nearest picture of unit `u` past its block `n` going `dir`, when
    /// the unit is kept.
    fn past(&self, u: u32, n: usize, dir: Direction) -> Option<BlockId> {
        let read = self.reader.layer().peeked(u)?;
        let local = read.rendered()?.picture_near(BlockId(n as u64), dir)?;
        Some(said_block(u, local.0 as usize))
    }

    /// Unit `u`'s first picture, when it is kept.
    fn first_in(&self, u: u32) -> Option<BlockId> {
        let read = self.reader.layer().peeked(u)?;
        if read.len() > 0 && matches!(*read.block(0), Block::Image(_)) {
            return Some(said_block(u, 0));
        }
        self.past(u, 0, Direction::Forward)
    }

    /// Unit `u`'s last picture, when it is kept.
    fn last_in(&self, u: u32) -> Option<BlockId> {
        let read = self.reader.layer().peeked(u)?;
        self.past(u, read.len(), Direction::Backward)
    }
}

impl<R: BookReader> Rendered for UnitRendered<R> {
    /// The block's id: blocks go forward through the book.
    fn source_byte(&self, id: BlockId) -> u64 {
        id.0
    }

    /// Its unit's number.
    fn source_line(&self, id: BlockId) -> u64 {
        let (u, _) = split(id);
        let first = self.reader.numbered_from();
        u64::from(u.max(first) - first) + 1
    }

    /// The block holding the id `byte` names.
    fn block_at_byte(&self, byte: u64) -> Option<BlockId> {
        let text = UnitText::new(Arc::clone(&self.reader));
        text.block_holding(BlockId(byte)).or_else(|| text.first())
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        self.reader.facts()
    }

    fn set_tables_widest(&self, widest: bool) -> bool {
        self.reader.layer().set_tables_widest(widest)
    }

    fn has_pictures(&self) -> bool {
        self.reader.rendered_units()
    }

    fn pictures_as_lines(&self, lines: bool) -> bool {
        self.reader.layer().set_pictures_as_lines(lines)
    }

    fn picture_failed(&self, id: BlockId, reason: &str) -> bool {
        let (u, k) = split(id);
        let Some(n) = said_index(k) else {
            return false;
        };
        let local = BlockId(n as u64);
        self.reader.layer().picture_failed(u, local, reason)
    }

    /// What the unit holding picture `id` puts before its rows, when the unit
    /// is kept.
    fn picture_lead(&self, id: BlockId) -> Option<Arc<Lead>> {
        let (u, k) = split(id);
        let n = said_index(k)?;
        let read = self.reader.layer().peeked(u)?;
        read.rendered()?.picture_lead(BlockId(n as u64))
    }

    /// In the unit holding `id`, then in the next unit going forward or the
    /// one before going back, as far as they are kept.
    fn picture_near(&self, id: BlockId, dir: Direction) -> Option<BlockId> {
        let (u, k) = split(id);
        let count = self.reader.count();
        if u >= count {
            return None;
        }
        let here = match (said_index(k), dir) {
            (Some(n), _) => self.past(u, n, dir),
            // From its rule, all it says lies ahead; from the empty line over
            // the next rule, all of it lies behind.
            (None, Direction::Forward) if k < SAID => self.first_in(u),
            (None, Direction::Backward) if k == OVER_NEXT_RULE => {
                self.last_in(u)
            }
            _ => None,
        };
        here.or_else(|| match dir {
            Direction::Forward if u + 1 < count => self.first_in(u + 1),
            Direction::Backward if u > 0 => self.last_in(u - 1),
            _ => None,
        })
    }
}
