//! What the tests share: a document of blocks.

use std::sync::Arc;

use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Document, Flow, LineNumber,
    Match, Query, Refresh,
};

/// A document of blocks, block ids their indices, each block a line of its
/// own.
pub struct Blocks(pub Vec<Arc<Block>>);

impl Document for Blocks {
    fn first(&self) -> Option<BlockId> {
        (!self.0.is_empty()).then_some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        self.0.len().checked_sub(1).map(|n| BlockId(n as u64))
    }
    fn next(&self, id: BlockId) -> Option<BlockId> {
        (id.0 + 1 < self.0.len() as u64).then_some(BlockId(id.0 + 1))
    }
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        id.0.checked_sub(1).map(BlockId)
    }
    fn block(&self, id: BlockId) -> Arc<Block> {
        Arc::clone(&self.0[id.0 as usize])
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        self.first()
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.0.len() as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        LineNumber::Known(id.0 + 1)
    }
    fn block_for_line(&self, _: u64) -> Option<BlockId> {
        None
    }
    fn total_lines(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn len_bytes(&self) -> u64 {
        0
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
