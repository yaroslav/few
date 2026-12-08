//! An in-memory document of plain lines for the crate's tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ratatui_core::style::Style;

use crate::document::{Document, Refresh};
use crate::ids::{Anchor, BlockId, LineNumber};
use crate::search::{Cancel, Direction, Flow, Match, Query};
use crate::{Block, StyledLine};

/// A document of plain lines with ordinal block ids `0..n`, which counts
/// how many blocks it was asked for.
pub(crate) struct VecDocument {
    lines: Vec<String>,
    fetches: AtomicUsize,
}

impl VecDocument {
    pub(crate) fn new(lines: &[&str]) -> VecDocument {
        VecDocument::from(
            lines.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    }

    /// Blocks fetched so far.
    pub(crate) fn fetches(&self) -> usize {
        self.fetches.load(Ordering::SeqCst)
    }
}

impl From<Vec<String>> for VecDocument {
    fn from(lines: Vec<String>) -> VecDocument {
        VecDocument {
            lines,
            fetches: AtomicUsize::new(0),
        }
    }
}

impl Document for VecDocument {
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
        self.fetches.fetch_add(1, Ordering::SeqCst);
        let mut l = StyledLine::default();
        l.push(&self.lines[id.0 as usize], Style::new());
        Arc::new(Block::Line(l))
    }
    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let n = self.lines.len();
        if n == 0 {
            return None;
        }
        Some(BlockId(
            ((f * n as f64).floor().max(0.0) as usize).min(n - 1) as u64,
        ))
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.lines.len() as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        LineNumber::Known(id.0 + 1)
    }
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let i = line.checked_sub(1)?;
        (i < self.lines.len() as u64).then_some(BlockId(i))
    }
    fn total_lines(&self) -> Option<u64> {
        Some(self.lines.len() as u64)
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

/// An image source of a fixed size that paints one colour.
pub(crate) struct FlatImage(pub(crate) u32, pub(crate) u32);

impl crate::image::ImageSource for FlatImage {
    fn size_px(&self) -> (u32, u32) {
        (self.0, self.1)
    }
    fn format(&self) -> &'static str {
        "flat"
    }
    fn render(
        &self,
        (w, h): (u32, u32),
    ) -> Result<crate::image::RgbaImage, crate::image::ImageError> {
        Ok(crate::image::RgbaImage {
            width: w,
            height: h,
            pixels: vec![0x80; w as usize * h as usize * 4],
        })
    }
}

/// A document of ready-made blocks with ordinal ids `0..n`.
pub(crate) struct BlockDocument(pub(crate) Vec<Arc<Block>>);

impl BlockDocument {
    /// Text lines and images in the given order: `Some((w, h))` is an image
    /// of that size in pixels, `None` a text line.
    pub(crate) fn mixed(blocks: &[Option<(u32, u32)>]) -> BlockDocument {
        BlockDocument(
            blocks
                .iter()
                .map(|b| {
                    Arc::new(match b {
                        Some((w, h)) => {
                            Block::Image(crate::image::ImageBlock {
                                source: Arc::new(FlatImage(*w, *h)),
                                kind: crate::image::ImageKind::Picture,
                            })
                        }
                        None => {
                            let mut l = StyledLine::default();
                            l.push("text", Style::new());
                            Block::Line(l)
                        }
                    })
                })
                .collect(),
        )
    }
}

impl Document for BlockDocument {
    fn first(&self) -> Option<BlockId> {
        (!self.0.is_empty()).then_some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        self.0.len().checked_sub(1).map(|n| BlockId(n as u64))
    }
    fn next(&self, id: BlockId) -> Option<BlockId> {
        let n = id.0 + 1;
        (n < self.0.len() as u64).then_some(BlockId(n))
    }
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        id.0.checked_sub(1).map(BlockId)
    }
    fn block(&self, id: BlockId) -> Arc<Block> {
        Arc::clone(&self.0[id.0 as usize])
    }
    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let n = self.0.len();
        if n == 0 {
            return None;
        }
        Some(BlockId(
            ((f * n as f64).floor().max(0.0) as usize).min(n - 1) as u64,
        ))
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.0.len() as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        LineNumber::Known(id.0 + 1)
    }
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let i = line.checked_sub(1)?;
        (i < self.0.len() as u64).then_some(BlockId(i))
    }
    fn total_lines(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn len_bytes(&self) -> u64 {
        self.0.len() as u64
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
