//! Index-free block navigation.
//!
//! A block is a line, or a bounded segment of a very long line; its id is its
//! starting byte offset. A position `p` with `0 < p < len` starts a block if
//! (a) `byte[p-1] == b'\n'`, or (b) `p % seg == 0` and `[p-seg, p)` has no
//! `\n`. Position 0 starts a block when `len > 0`. Rule (b) only looks back
//! `seg` bytes, so `next` and `prev` read at most `3 * seg` bytes.

use std::io;
use std::ops::Range;

use memchr::{memchr, memrchr};

use crate::store::ByteStore;

pub(crate) mod encoded;

/// Bytes scanned at a time, forward or backward, into a buffer on the
/// stack: finding a block allocates nothing, and a short line costs one
/// small read.
const PIECE: usize = 4096;

/// Cuts a byte store into blocks without an index: a block is a line, or a
/// segment of a line too long to handle in one piece. A block's id is its
/// starting byte offset.
///
/// A line longer than the segment size is cut at every offset that is a
/// multiple of the segment size and has no newline in the segment-size bytes
/// before it, so finding the block before or after any offset reads a
/// bounded number of bytes.
///
/// A line that starts mid-segment has its first block run to the second
/// multiple of the segment size, so a block of a long line is up to
/// `2 * seg - 1` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segmenter {
    /// Segment size: long lines are cut only at its multiples; never 0.
    seg: u64,
}

/// Byte extent of one block. `content_end` excludes the terminator (`\n` and
/// a `\r` directly before it); `end` includes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockRange {
    /// The block's first byte, which is also its id.
    pub start: u64,
    /// Where the block's text ends, before its terminator.
    pub content_end: u64,
    /// Where the block ends, after its terminator; the next block, if any,
    /// starts here.
    pub end: u64,
}

impl Segmenter {
    /// The segment size used unless a document is given another: 64 KiB.
    pub const DEFAULT_SEG: u64 = 65536;

    /// A segmenter that cuts long lines at multiples of `seg` bytes (see the
    /// type doc); a `seg` of 0 is taken as 1.
    #[must_use]
    pub const fn new(seg: u64) -> Segmenter {
        Segmenter {
            seg: if seg == 0 { 1 } else { seg },
        }
    }

    /// The first block: offset 0, or `None` when `s` is empty.
    #[must_use]
    pub fn first(&self, s: &dyn ByteStore) -> Option<u64> {
        (!s.is_empty()).then_some(0)
    }

    /// Smallest block start greater than `id`, or `None` at end of data.
    /// Scans forward a small piece at a time, so short lines cost one small
    /// read, and a line that runs across a multiple of `seg` a few more (the
    /// newline before it rules the multiple out); at most about `2 * seg`
    /// bytes are read in the worst case.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn next(
        &self,
        s: &dyn ByteStore,
        id: u64,
    ) -> io::Result<Option<u64>> {
        let seg = self.seg;
        let len = s.len();
        if id >= len {
            return Ok(None);
        }
        let mut buf = [0; PIECE];
        // First aligned offset strictly after `id`; its look-back window
        // `[a - seg, a)` starts at or before `id`.
        let mut a = (id / seg + 1) * seg;
        let mut scanned = id;
        // The part of `a`'s look-back window the forward scan doesn't read:
        // before `id` in the first window, nothing in later ones.
        let mut unscanned = a - seg..id;
        loop {
            if let Some(newline) =
                first_newline(s, scanned..a.min(len), &mut buf)?
            {
                let p = newline + 1;
                return Ok((p < len).then_some(p));
            }
            if a >= len {
                return Ok(None);
            }
            // `[id, a)` is newline-free; `a` is a boundary only if the rest
            // of its look-back window is too.
            if last_newline(s, unscanned, &mut buf)?.is_none() {
                return Ok(Some(a));
            }
            unscanned = a..a;
            scanned = a;
            a += seg;
        }
    }

    /// Largest block start smaller than `id`. Searches backward a small
    /// piece at a time for the last newline `q <= id - 2`; reads at most
    /// `2 * seg` bytes.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn prev(
        &self,
        s: &dyn ByteStore,
        id: u64,
    ) -> io::Result<Option<u64>> {
        let seg = self.seg;
        let id = id.min(s.len());
        if id == 0 {
            return Ok(None);
        }
        // Largest aligned offset below `id` (0 counts: it always starts a
        // block).
        let aligned = (id - 1) / seg * seg;
        let floor = id.saturating_sub(2 * seg);
        let mut buf = [0; PIECE];
        Ok(Some(match last_newline(s, floor..id - 1, &mut buf)? {
            // An aligned `A` after the line start qualifies iff its whole
            // look-back window lies after the newline: A >= line_start + seg.
            Some(newline) if aligned < newline + 1 + seg => newline + 1,
            // No newline in `[id - 2*seg, id - 1)`, or one a whole segment
            // before the aligned offset: that offset.
            _ => aligned,
        }))
    }

    /// The extent of the block starting at `id`.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn range(
        &self,
        s: &dyn ByteStore,
        id: u64,
    ) -> io::Result<BlockRange> {
        let len = s.len();
        let end = self.next(s, id)?.unwrap_or(len);
        let mut last_two = [0; 2];
        let from = end.saturating_sub(2).max(id).min(end);
        let n = read_full(s, from, &mut last_two[..(end - from) as usize])?;
        let tail = &last_two[..n];
        let mut content_end = end;
        if tail.last() == Some(&b'\n') {
            content_end -= 1;
            if tail.len() >= 2 && tail[tail.len() - 2] == b'\r' {
                content_end -= 1;
            }
        }
        Ok(BlockRange {
            start: id,
            content_end,
            end,
        })
    }

    /// The segment size: no block is longer than twice it.
    pub(crate) const fn seg(&self) -> u64 {
        self.seg
    }

    /// The blocks of `bytes`, which were read from block start `start`, in
    /// order, cut in memory as [`next`](Segmenter::next) and
    /// [`range`](Segmenter::range) cut a store. A block whose end `bytes`
    /// doesn't show is left out with the ones after it, unless `bytes` ends
    /// where a block does (`ends_on_boundary`: at the end of the store or at
    /// a block start).
    pub(crate) fn blocks_in(
        &self,
        start: u64,
        bytes: &[u8],
        ends_on_boundary: bool,
    ) -> impl Iterator<Item = BlockRange> {
        let seg = self.seg;
        let end = start + bytes.len() as u64;
        let mut at = start;
        std::iter::from_fn(move || {
            if at >= end {
                return None;
            }
            // The first multiple of `seg` whose look-back window starts at or
            // after `at`: a block starting at `at` is cut there unless a line
            // ends before.
            let cut = at
                .saturating_add(seg)
                .checked_next_multiple_of(seg)
                .unwrap_or(u64::MAX);
            let window = &bytes
                [(at - start) as usize..(cut.min(end) - start) as usize];
            let next = match memchr(b'\n', window) {
                Some(i) => at + i as u64 + 1,
                None if cut <= end => cut,
                None if ends_on_boundary => end,
                None => return None,
            };
            let block =
                &bytes[(at - start) as usize..(next - start) as usize];
            let terminator = match block {
                [.., b'\r', b'\n'] => 2,
                [.., b'\n'] => 1,
                _ => 0,
            };
            let range = BlockRange {
                start: at,
                content_end: next - terminator,
                end: next,
            };
            at = next;
            Some(range)
        })
    }

    /// The last block, or `None` when `s` is empty.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn last(&self, s: &dyn ByteStore) -> io::Result<Option<u64>> {
        self.prev(s, s.len())
    }

    /// Start of the block containing `offset` (clamped to the last block).
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn start_of(
        &self,
        s: &dyn ByteStore,
        offset: u64,
    ) -> io::Result<u64> {
        let len = s.len();
        if len == 0 {
            return Ok(0);
        }
        let offset = offset.min(len - 1);
        if self.is_block_start(s, offset)? {
            return Ok(offset);
        }
        Ok(self.prev(s, offset)?.unwrap_or(0))
    }

    fn is_block_start(&self, s: &dyn ByteStore, id: u64) -> io::Result<bool> {
        if self.is_line_start(s, id)? {
            return Ok(true);
        }
        if id == 0 || id >= s.len() || !id.is_multiple_of(self.seg) {
            return Ok(false);
        }
        let mut buf = [0; PIECE];
        Ok(last_newline(s, id - self.seg..id, &mut buf)?.is_none())
    }

    /// Whether `id` begins a real line (offset 0 or right after `\n`), as
    /// opposed to a continuation segment of a long line. Reads one byte.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn is_line_start(
        &self,
        s: &dyn ByteStore,
        id: u64,
    ) -> io::Result<bool> {
        if id >= s.len() {
            return Ok(false);
        }
        if id == 0 {
            return Ok(true);
        }
        let mut before = [0];
        Ok(read_full(s, id - 1, &mut before)? == 1 && before[0] == b'\n')
    }
}

/// Where the first newline in `range` of `s` is, scanning forward through
/// `buf` a piece at a time; `None` when there is none (or the store ends
/// before the range does).
fn first_newline(
    s: &dyn ByteStore,
    range: Range<u64>,
    buf: &mut [u8],
) -> io::Result<Option<u64>> {
    let mut at = range.start;
    while at < range.end {
        let want = usize::try_from(range.end - at)
            .map_or(buf.len(), |left| left.min(buf.len()));
        let n = read_full(s, at, &mut buf[..want])?;
        if let Some(i) = memchr(b'\n', &buf[..n]) {
            return Ok(Some(at + i as u64));
        }
        if n < want {
            break;
        }
        at += n as u64;
    }
    Ok(None)
}

/// Where the last newline in `range` of `s` is, scanning back from its end
/// through `buf` a piece at a time, so a newline near the end costs one
/// small read; `None` when there is none.
fn last_newline(
    s: &dyn ByteStore,
    range: Range<u64>,
    buf: &mut [u8],
) -> io::Result<Option<u64>> {
    let mut hi = range.end;
    while hi > range.start {
        let lo = range.start.max(hi.saturating_sub(buf.len() as u64));
        let n = read_full(s, lo, &mut buf[..(hi - lo) as usize])?;
        if let Some(i) = memrchr(b'\n', &buf[..n]) {
            return Ok(Some(lo + i as u64));
        }
        hi = lo;
    }
    Ok(None)
}

/// Fills `buf` from `offset` of `s`, until it is full or the store ends;
/// the bytes read.
fn read_full(
    s: &dyn ByteStore,
    offset: u64,
    buf: &mut [u8],
) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match s.read_at(offset + filled as u64, &mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    Ok(filled)
}

impl Default for Segmenter {
    fn default() -> Self {
        Self::new(Self::DEFAULT_SEG)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemStore;
    use proptest::prelude::*;

    fn starts(s: &MemStore, g: &Segmenter) -> Vec<u64> {
        let mut v = vec![];
        let mut id = g.first(s);
        while let Some(i) = id {
            v.push(i);
            id = g.next(s, i).unwrap();
        }
        v
    }

    fn naive_boundaries(bytes: &[u8], seg: u64) -> Vec<u64> {
        let seg = seg as usize;
        (0..bytes.len())
            .filter(|&p| {
                p == 0
                    || bytes[p - 1] == b'\n'
                    || (p % seg == 0 && !bytes[p - seg..p].contains(&b'\n'))
            })
            .map(|p| p as u64)
            .collect()
    }

    struct CountingStore {
        inner: MemStore,
        bytes: std::sync::atomic::AtomicU64,
    }

    impl ByteStore for CountingStore {
        fn len(&self) -> u64 {
            self.inner.len()
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read_at(offset, buf)?;
            self.bytes
                .fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
            Ok(n)
        }
        fn refresh(&self) -> io::Result<few_doc::Refresh> {
            self.inner.refresh()
        }
    }

    #[test]
    fn finding_the_block_before_or_after_a_short_line_reads_a_piece_or_two() {
        // Lines of 40 bytes. Some run across a multiple of the segment size:
        // whether that multiple starts a block is told by the newline just
        // before the line, not by reading the whole segment before it.
        let line = format!("{}\n", "x".repeat(39));
        let s = CountingStore {
            inner: MemStore::new(line.repeat(100_000).into_bytes()),
            bytes: Default::default(),
        };
        let g = Segmenter::default();
        let read = || s.bytes.swap(0, std::sync::atomic::Ordering::Relaxed);
        let seg = Segmenter::DEFAULT_SEG;
        let across = [seg, 51 * seg].map(|multiple| multiple / 40 * 40);
        for id in [0, 40 * 99_998].into_iter().chain(across) {
            assert_eq!(g.next(&s, id).unwrap(), Some(id + 40));
            let most =
                if across.contains(&id) { 3 } else { 2 } * PIECE as u64;
            let bytes = read();
            assert!(bytes <= most, "{bytes} bytes read after {id}");
        }
        for id in [80, 40 * 99_999] {
            assert_eq!(g.prev(&s, id).unwrap(), Some(id - 40));
            let bytes = read();
            assert!(
                bytes <= 2 * PIECE as u64,
                "{bytes} bytes read before {id}"
            );
        }
    }

    proptest! {
        #[test]
        fn next_and_prev_visit_exactly_the_naive_boundaries(
            bytes in proptest::collection::vec(
                prop_oneof![
                    1 => Just(b'\n'),
                    1 => Just(b'\r'),
                    12 => Just(b'a'),
                ],
                0..600,
            ),
            seg in 2u64..40,
        ) {
            let s = MemStore::new(bytes.clone());
            let g = Segmenter::new(seg);
            let naive = naive_boundaries(&bytes, seg);
            prop_assert_eq!(starts(&s, &g), naive.clone());
            let mut back = vec![];
            let mut id = g.last(&s).unwrap();
            while let Some(i) = id {
                back.push(i);
                id = g.prev(&s, i).unwrap();
            }
            back.reverse();
            prop_assert_eq!(back, naive.clone());
            for past_end in [0, 1, 100] {
                prop_assert_eq!(
                    g.next(&s, bytes.len() as u64 + past_end).unwrap(),
                    None
                );
            }
            for p in 0..bytes.len() as u64 {
                let expect =
                    naive.iter().rev().find(|&&b| b <= p).copied().unwrap();
                prop_assert_eq!(g.start_of(&s, p).unwrap(), expect);
                prop_assert_eq!(
                    g.is_block_start(&s, p).unwrap(),
                    naive.contains(&p)
                );
                prop_assert_eq!(
                    g.is_line_start(&s, p).unwrap(),
                    p == 0 || bytes[p as usize - 1] == b'\n'
                );
            }
        }
    }
}
