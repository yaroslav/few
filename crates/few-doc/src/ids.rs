/// Stable identifier of a block within a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(pub u64);

/// A reading position: a block plus a byte offset into its display text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Anchor {
    /// The block.
    pub block: BlockId,
    /// Byte offset into the block's display text.
    pub offset: u32,
}

impl Anchor {
    /// The start of `block`.
    #[must_use]
    pub const fn start(block: BlockId) -> Anchor {
        Anchor { block, offset: 0 }
    }

    /// Past every byte of `block` (offset `u32::MAX`).
    #[must_use]
    pub const fn end(block: BlockId) -> Anchor {
        Anchor {
            block,
            offset: u32::MAX,
        }
    }
}

/// The line number of a block, which may not be known yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineNumber {
    /// The block starts this 1-based line.
    Known(u64),
    /// The block starts a line whose number is still being counted.
    Pending,
    /// The block continues a line (a later segment of a very long one).
    NotApplicable,
}
