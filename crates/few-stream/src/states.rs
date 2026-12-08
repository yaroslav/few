//! Styler states kept at checkpoints through a document, so a block far into
//! it is styled from a nearby state instead of from the first line.

/// The most checkpoints kept. When a new one would not fit, the stride
/// doubles and only the checkpoints of the doubled stride stay, about every
/// other one.
pub(crate) const MAX_CHECKPOINTS: usize = 4096;

/// The styler's state before some block starts, for one document.
///
/// There is a checkpoint at the first block start at or after every multiple
/// of the stride that the states are known past, so a block at or after the
/// first checkpoint is at most a stride and one block past the nearest
/// checkpoint before it. Before the first checkpoint the state is the
/// styler's initial one, from byte 0. Besides, the state where the document
/// ended when it was last walked to its end is kept, so lines added after it
/// are styled from there.
pub(crate) struct StateIndex<S> {
    /// The stride a new index starts with.
    base: u64,
    /// Checkpoints sit after each multiple of this.
    stride: u64,
    /// `(byte, state before the block starting there)`, by byte.
    checkpoints: Vec<(u64, S)>,
    /// States are exact for blocks starting before this byte.
    upto: u64,
    /// Bumped whenever states are forgotten, so work begun before cannot add
    /// stale ones.
    generation: u64,
    /// `(byte, state before a block starting there)` where the last walk
    /// ended: at the end of the document, or at the highlighting cap.
    end: Option<(u64, S)>,
}

impl<S: Clone> StateIndex<S> {
    /// An empty index that keeps a checkpoint every `stride` bytes (at
    /// least 1) until it is full.
    pub(crate) fn new(stride: u64) -> StateIndex<S> {
        let stride = stride.max(1);
        StateIndex {
            base: stride,
            stride,
            checkpoints: Vec::new(),
            upto: 0,
            generation: 0,
            end: None,
        }
    }

    /// The last checkpoint at or before `byte`, with a copy of its state; the
    /// end of the last walk counts as one.
    pub(crate) fn checkpoint_at_or_before(
        &self,
        byte: u64,
    ) -> Option<(u64, S)> {
        let after = self.checkpoints.partition_point(|&(at, _)| at <= byte);
        let last = after.checked_sub(1).map(|i| &self.checkpoints[i]);
        let end = self.end.as_ref().filter(|&&(at, _)| at <= byte);
        let found = match (last, end) {
            (Some(last), Some(end)) if last.0 >= end.0 => last,
            (_, Some(end)) => end,
            (last, None) => last?,
        };
        Some((found.0, found.1.clone()))
    }

    /// The first byte at or after which the next checkpoint is due: the next
    /// multiple of the stride after the last checkpoint.
    pub(crate) fn next_due(&self) -> u64 {
        let last = self.checkpoints.last().map_or(0, |&(at, _)| at);
        (last / self.stride + 1).saturating_mul(self.stride)
    }

    /// Records `state` as the state before the block starting at `byte`, the
    /// first block start at or after [`next_due`](StateIndex::next_due);
    /// states are now exact for the blocks before it. If the index is full,
    /// the stride doubles first, and then `byte` is kept only if it is still
    /// due.
    pub(crate) fn push(&mut self, byte: u64, state: S) {
        self.reached(byte);
        if byte < self.next_due() {
            return;
        }
        if self.checkpoints.len() >= MAX_CHECKPOINTS {
            self.thin_out();
            if byte < self.next_due() {
                return;
            }
        }
        self.checkpoints.push((byte, state));
    }

    /// States are exact for the blocks starting before `byte`.
    pub(crate) fn reached(&mut self, byte: u64) {
        self.upto = self.upto.max(byte);
    }

    /// A walk ended at `byte` (the end of the document, or the highlighting
    /// cap), with `state`: states are exact before it, and a block starting
    /// there is styled from `state` (unless it lies past the cap).
    pub(crate) fn ended(&mut self, byte: u64, state: S) {
        self.reached(byte);
        self.end = Some((byte, state));
    }

    /// How far apart checkpoints are kept now.
    pub(crate) fn stride(&self) -> u64 {
        self.stride
    }

    /// States are exact for blocks starting before this byte.
    pub(crate) fn upto(&self) -> u64 {
        self.upto
    }

    /// Changes whenever states are forgotten.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Forgets the states past `from`, which may have changed: the
    /// checkpoints after it go, and so does the end of the last walk, and
    /// states are exact only before it. With no checkpoint left, the stride
    /// starts over.
    pub(crate) fn truncate(&mut self, from: u64) {
        let keep = self.checkpoints.partition_point(|&(at, _)| at <= from);
        self.checkpoints.truncate(keep);
        self.end = self.end.take().filter(|&(at, _)| at <= from);
        self.upto = self.upto.min(from);
        self.generation += 1;
        if self.checkpoints.is_empty() {
            self.stride = self.base;
        }
    }

    /// Doubles the stride, keeping only the checkpoints at the first block
    /// start after a multiple of it, until there is room for one more.
    fn thin_out(&mut self) {
        while self.checkpoints.len() >= MAX_CHECKPOINTS {
            self.stride = self.stride.saturating_mul(2);
            let stride = self.stride;
            // A checkpoint is the first block start after a multiple of the
            // stride when that multiple lies between it and the checkpoint
            // before it.
            let mut before = 0;
            self.checkpoints.retain(|&(at, _)| {
                let first = at / stride > before / stride;
                before = at;
                first
            });
        }
    }
}
