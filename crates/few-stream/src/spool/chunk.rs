//! The spool's memory part, a chunk at a time, each mapped from the system
//! on its own: dropped, a chunk goes back to the system at once. Taken from
//! the heap, freed chunks would stay with the process (the allocator keeps
//! freed blocks of this size for reuse), so a spool given up, standard
//! input that turned out a picture holding its own copy, would hold on to
//! its memory.

use std::ops::Deref;

use memmap2::MmapMut;

/// A chunk of the spool's memory part: made at its full size, filled from
/// its start, never moved or grown. It derefs to the bytes filled.
pub(super) struct Chunk {
    memory: Memory,
    /// How many of its bytes are filled.
    len: usize,
}

/// Where a chunk's bytes are.
enum Memory {
    /// A mapping of its own.
    Mapped(MmapMut),
    /// The heap, when the system maps no more (its limit on mappings).
    Heap(Box<[u8]>),
}

impl Chunk {
    /// An empty chunk that holds `capacity` bytes.
    pub(super) fn with_capacity(capacity: usize) -> Chunk {
        let memory = MmapMut::map_anon(capacity).map_or_else(
            |_| Memory::Heap(vec![0; capacity].into_boxed_slice()),
            Memory::Mapped,
        );
        Chunk { memory, len: 0 }
    }

    /// Fills the next bytes with `bytes`, which fit in what is left.
    pub(super) fn extend_from_slice(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        let all: &mut [u8] = match &mut self.memory {
            Memory::Mapped(map) => map,
            Memory::Heap(heap) => heap,
        };
        all[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }
}

impl Deref for Chunk {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        let all: &[u8] = match &self.memory {
            Memory::Mapped(map) => map,
            Memory::Heap(heap) => heap,
        };
        &all[..self.len]
    }
}
