//! Where an archive's bytes are: held whole, or read in place from a store. A
//! module of its own, so the trait's `len` never stands in for a slice's
//! where it is not named.

use std::io;
use std::ops::Range;
use std::sync::Arc;

use few_stream::{ByteStore, HeldBytes};

/// Where an archive's bytes are: held whole (a book's, lent as slices), or
/// read in place from a store (a comic's file, never held whole). Every type
/// holding its bytes as a slice is held whole.
pub trait ArchiveBytes: Send + Sync {
    /// How many bytes there are.
    fn len(&self) -> u64;
    /// Whether there are none.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Reads at `offset` into `buf`: fewer bytes only at the end.
    ///
    /// # Errors
    /// When the bytes can't be read.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
    /// The bytes `range` lent, when they are held; `None` for bytes read in
    /// place.
    fn lend(&self, range: Range<u64>) -> Option<&[u8]>;
}

impl<T: AsRef<[u8]> + Send + Sync> ArchiveBytes for T {
    fn len(&self) -> u64 {
        <[u8]>::len(self.as_ref()) as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let bytes = self.as_ref();
        let held = <[u8]>::len(bytes);
        let start = usize::try_from(offset).map_or(held, |at| at.min(held));
        let n = (held - start).min(<[u8]>::len(buf));
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        Ok(n)
    }

    fn lend(&self, range: Range<u64>) -> Option<&[u8]> {
        let start = usize::try_from(range.start).ok()?;
        let end = usize::try_from(range.end).ok()?;
        self.as_ref().get(start..end)
    }
}

/// A book's bytes held whole (an EPUB's, an FB2's), shared.
pub struct Held(pub Arc<HeldBytes>);

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        self.0.bytes()
    }
}

/// A store read in place (a comic's file, or a stream that has all come),
/// never held whole: read with the store's direct reads, around its block
/// cache.
pub struct InPlace(pub Arc<dyn ByteStore>);

impl ArchiveBytes for InPlace {
    fn len(&self) -> u64 {
        self.0.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_direct(offset, buf)
    }

    fn lend(&self, _: Range<u64>) -> Option<&[u8]> {
        None
    }
}

/// Fills `buf` from `bytes` at `offset`: `false` when they end first.
pub(crate) fn fill<B: ArchiveBytes + ?Sized>(
    bytes: &B,
    offset: u64,
    buf: &mut [u8],
) -> io::Result<bool> {
    let mut done = 0;
    while done < <[u8]>::len(buf) {
        let n = bytes.read_at(offset + done as u64, &mut buf[done..])?;
        if n == 0 {
            return Ok(false);
        }
        done += n;
    }
    Ok(true)
}
