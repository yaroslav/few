//! few's stores as the source csvwalker reads.

use std::io;
use std::sync::Arc;

use csvwalker::ByteSource;
use few_stream::ByteStore;

/// A store of few's (a file, standard input as it arrives, bytes in memory)
/// as a [`ByteSource`]: each read is the store's own, the walk's past its
/// cache.
#[derive(Clone)]
pub struct Store(pub Arc<dyn ByteStore>);

impl ByteSource for Store {
    fn len(&self) -> u64 {
        self.0.len()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_at(offset, buf)
    }

    fn read_bulk(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_direct(offset, buf)
    }

    fn is_complete(&self) -> bool {
        self.0.is_complete()
    }
}
