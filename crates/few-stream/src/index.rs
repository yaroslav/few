//! Background line counting. Navigation is by byte offset; this index only
//! backs line numbers, `<n>g` and the total line count.

use std::io;
use std::ops::Range;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::store::{ByteStore, ReadRange};
use crate::sync::{read, write};

pub(crate) mod encoded;

/// Bytes counted by one worker per round.
const CHUNK: u64 = 64 * 1024 * 1024;
/// Upper bound for one read buffer inside a worker.
const PIECE: u64 = 2 * 1024 * 1024;

/// Sparse newline-count checkpoints, built incrementally and in parallel.
pub struct LineIndex {
    stride: u64,
    /// Bytes counted by one worker per round; whole strides.
    chunk: u64,
    /// Bytes one worker reads at a time; whole strides.
    piece: u64,
    checkpoints: RwLock<Checkpoints>,
}

/// What has been counted so far.
struct Checkpoints {
    /// `cps[k]` = number of newlines in `[0, k * stride)`; always holds
    /// `upto / stride + 1` entries.
    cps: Vec<u64>,
    /// Bytes counted so far.
    upto: u64,
    /// Bumped by `reset`; a build that started under an older one stops
    /// publishing.
    generation: u64,
}

/// `bytes` rounded down to whole strides, but at least one stride.
fn whole_strides(bytes: u64, stride: u64) -> u64 {
    (bytes / stride).max(1) * stride
}

impl LineIndex {
    /// The checkpoint spacing a document uses: 64 KiB.
    pub const STRIDE: u64 = 65536;

    /// An empty index with a checkpoint every `stride` bytes (at least 1).
    #[must_use]
    pub fn new(stride: u64) -> LineIndex {
        let stride = stride.max(1);
        LineIndex {
            stride,
            chunk: whole_strides(CHUNK, stride),
            piece: whole_strides(PIECE, stride),
            checkpoints: RwLock::new(Checkpoints::empty(0)),
        }
    }

    /// The same index with workers counting `bytes` per round (rounded to
    /// whole strides).
    #[cfg(test)]
    pub(crate) fn with_chunk(self, bytes: u64) -> LineIndex {
        LineIndex {
            chunk: whole_strides(bytes, self.stride),
            ..self
        }
    }

    /// The same index with workers reading `bytes` at a time (rounded to
    /// whole strides).
    #[cfg(test)]
    pub(crate) fn with_piece(self, bytes: u64) -> LineIndex {
        LineIndex {
            piece: whole_strides(bytes, self.stride),
            ..self
        }
    }

    /// Forgets everything counted so far.
    pub fn reset(&self) {
        let mut checkpoints = write(&self.checkpoints);
        *checkpoints = Checkpoints::empty(checkpoints.generation + 1);
    }

    /// Number of leading bytes that have been counted.
    #[must_use]
    pub fn indexed_upto(&self) -> u64 {
        read(&self.checkpoints).upto
    }

    /// Counts from `indexed_upto()` to `s.len()` in rounds of `threads`
    /// chunks, publishing and reporting progress after each round. Returns
    /// early (Ok) when `cancel` is set. May be called again to extend after
    /// growth. `on_thread_start` runs first on every thread spawned to count
    /// a chunk (never on the caller's thread), so the caller can prepare it.
    ///
    /// # Errors
    ///
    /// When a read fails, the store shrinks while it is counted, or a
    /// counting thread panics. Rounds published before the error are kept.
    pub fn build(
        &self,
        s: &dyn ByteStore,
        threads: usize,
        cancel: &AtomicBool,
        on_thread_start: &(dyn Fn() + Sync),
        progress: &mut dyn FnMut(u64),
    ) -> io::Result<()> {
        let threads = threads.max(1);
        let (stride, chunk) = (self.stride, self.chunk);
        let len = s.len();
        // Restart at the stride straddling `upto` (its checkpoint is exact).
        let (mut pos, mut total, generation) =
            write(&self.checkpoints).resume(len, stride);
        let mut start_k = pos / stride;
        while pos < len {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let round_end =
                pos.saturating_add(chunk * threads as u64).min(len);
            let ranges: Vec<Range<u64>> = (0..threads as u64)
                .map(|i| {
                    pos + i * chunk..(pos + (i + 1) * chunk).min(round_end)
                })
                .filter(|r| !r.is_empty())
                .collect();
            let results: Vec<io::Result<Option<Vec<u64>>>> =
                std::thread::scope(|scope| {
                    let handles: Vec<_> = ranges
                        .into_iter()
                        .map(|range| {
                            scope.spawn(move || {
                                on_thread_start();
                                self.count_range(s, range, cancel)
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join().unwrap_or_else(|_| {
                                Err(io::Error::other("count worker panicked"))
                            })
                        })
                        .collect()
                });

            // Prefix sums for the strides that complete inside this round. A
            // trailing partial stride (only at EOF) is recounted by the next
            // build.
            let full = ((round_end - pos) / stride) as usize;
            let mut checkpoints = Vec::with_capacity(full);
            for r in results {
                // A cancelled worker leaves its range uncounted: publish
                // nothing.
                let Some(counts) = r? else {
                    return Ok(());
                };
                for count in counts {
                    if checkpoints.len() == full {
                        break;
                    }
                    total += count;
                    checkpoints.push(total);
                }
            }
            if !write(&self.checkpoints).publish(
                generation,
                start_k,
                &checkpoints,
                round_end,
            ) {
                return Ok(()); // reset while counting; drop the stale round
            }
            start_k += full as u64;
            pos = start_k * stride;
            progress(round_end);
            if round_end == len {
                break;
            }
        }
        Ok(())
    }

    /// Counts newlines per stride of `range`; the last entry may cover a
    /// partial stride. `range.start` is stride-aligned. Checks `cancel`
    /// before each piece and returns `Ok(None)` if it is set.
    fn count_range(
        &self,
        s: &dyn ByteStore,
        range: Range<u64>,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Vec<u64>>> {
        let (stride, piece) = (self.stride, self.piece);
        let mut counts = Vec::with_capacity(
            ((range.end - range.start).div_ceil(stride)) as usize,
        );
        let mut buf = Vec::new();
        let mut at = range.start;
        while at < range.end {
            if cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let to = (at + piece).min(range.end);
            s.read_range_direct(at..to, &mut buf)?;
            if (buf.len() as u64) < to - at {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "store shrank while indexing",
                ));
            }
            counts.extend(
                buf.chunks(stride as usize)
                    .map(|c| memchr::memchr_iter(b'\n', c).count() as u64),
            );
            at = to;
        }
        Ok(Some(counts))
    }

    /// Newlines in `[0, offset)`, or `None` if `offset` is beyond the indexed
    /// range.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn newlines_before(
        &self,
        s: &dyn ByteStore,
        offset: u64,
    ) -> io::Result<Option<u64>> {
        let Some((base, checkpoint)) =
            read(&self.checkpoints).before(offset, self.stride)
        else {
            return Ok(None);
        };
        Ok(Some(checkpoint + count_newlines(s, base..offset)?))
    }

    /// Byte offset where 1-based `line` starts, or `None` if it is not (yet)
    /// known or does not exist.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn line_start(
        &self,
        s: &dyn ByteStore,
        line: u64,
    ) -> io::Result<Option<u64>> {
        if line == 0 {
            return Ok(None);
        }
        let target = line - 1; // newlines that precede the line
        let (mut pos, mut seen, upto) =
            read(&self.checkpoints).last_below(target, self.stride);
        let start = if target == 0 {
            0
        } else {
            let mut buf = Vec::new();
            loop {
                if pos >= upto {
                    return Ok(None);
                }
                let to = (pos + self.stride).min(upto);
                s.read_range_direct(pos..to, &mut buf)?;
                if buf.is_empty() {
                    return Ok(None);
                }
                let here = memchr::memchr_iter(b'\n', &buf).count() as u64;
                if seen + here >= target {
                    let nth = (target - seen - 1) as usize;
                    let at = memchr::memchr_iter(b'\n', &buf)
                        .nth(nth)
                        .expect("newline counted above");
                    break pos + at as u64 + 1;
                }
                seen += here;
                pos += buf.len() as u64;
            }
        };
        Ok((start < s.len()).then_some(start))
    }

    /// Total lines (newlines, plus one for an unterminated last line), or
    /// `None` until the whole store is indexed.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn total_lines(&self, s: &dyn ByteStore) -> io::Result<Option<u64>> {
        let len = s.len();
        if self.indexed_upto() != len {
            return Ok(None);
        }
        let Some(newlines) = self.newlines_before(s, len)? else {
            return Ok(None);
        };
        if len == 0 {
            return Ok(Some(0));
        }
        let mut last = Vec::new();
        s.read_range_direct(len - 1..len, &mut last)?;
        Ok(Some(newlines + u64::from(last.first() != Some(&b'\n'))))
    }
}

impl Checkpoints {
    /// Nothing counted yet.
    fn empty(generation: u64) -> Checkpoints {
        Checkpoints {
            cps: vec![0],
            upto: 0,
            generation,
        }
    }

    /// Where a build over a store now `len` long restarts: first drops the
    /// checkpoints past its end, then returns the start of the stride
    /// straddling `upto` (its checkpoint is exact), the newlines before it,
    /// and the generation the build counts under.
    fn resume(&mut self, len: u64, stride: u64) -> (u64, u64, u64) {
        if self.upto > len {
            // The store shrank: drop checkpoints beyond its end.
            self.cps.truncate((len / stride) as usize + 1);
            self.upto = len;
        }
        let k = self.upto / stride;
        (k * stride, self.cps[k as usize], self.generation)
    }

    /// Publishes one round: `counts` are the checkpoints after stride
    /// `start_k`, and bytes are counted up to `upto`. False, and nothing
    /// changes, when a reset since `generation` made the round stale.
    fn publish(
        &mut self,
        generation: u64,
        start_k: u64,
        counts: &[u64],
        upto: u64,
    ) -> bool {
        if self.generation != generation {
            return false;
        }
        self.cps.truncate(start_k as usize + 1);
        self.cps.extend_from_slice(counts);
        self.upto = upto;
        true
    }

    /// The checkpoint at or before `offset`: its offset and the newlines
    /// before it. `None` past `upto`.
    fn before(&self, offset: u64, stride: u64) -> Option<(u64, u64)> {
        if offset > self.upto {
            return None;
        }
        let k = offset / stride;
        Some((k * stride, self.cps[k as usize]))
    }

    /// The last checkpoint with fewer than `target` newlines before it (the
    /// first one when there is none): its offset, the newlines before it,
    /// and the bytes counted so far.
    fn last_below(&self, target: u64, stride: u64) -> (u64, u64, u64) {
        let k = self.cps.partition_point(|&c| c < target).saturating_sub(1);
        (k as u64 * stride, self.cps[k], self.upto)
    }
}

/// Newlines in `range` of `s`, read past any cache.
fn count_newlines(s: &dyn ByteStore, range: Range<u64>) -> io::Result<u64> {
    let mut buf = Vec::new();
    s.read_range_direct(range, &mut buf)?;
    Ok(memchr::memchr_iter(b'\n', &buf).count() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemStore;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn parallel_equals_naive_for_any_stride_and_threads(
            bytes in proptest::collection::vec(
                prop_oneof![Just(b'\n'), Just(b'x')],
                0..2000,
            ),
            stride in 1u64..64,
            threads in 1usize..5,
            chunk_strides in 1u64..4,
            piece_strides in 1u64..3,
        ) {
            let s = MemStore::new(bytes.clone());
            let ix = LineIndex::new(stride);
            ix.build(
                &s,
                threads,
                &AtomicBool::new(false),
                &|| {},
                &mut |_| {},
            )
            .unwrap();
            let chunked = LineIndex::new(stride)
                .with_chunk(stride * chunk_strides)
                .with_piece(stride * piece_strides);
            let mut progress = Vec::new();
            chunked
                .build(
                    &s,
                    threads,
                    &AtomicBool::new(false),
                    &|| {},
                    &mut |upto| progress.push(upto),
                )
                .unwrap();
            // Progress only ever grows and ends at the length.
            prop_assert!(
                progress.windows(2).all(|w| w[0] < w[1]),
                "{:?}",
                progress
            );
            prop_assert_eq!(
                progress.last().copied(),
                (!bytes.is_empty()).then_some(bytes.len() as u64)
            );
            for off in 0..=bytes.len() as u64 {
                prop_assert_eq!(
                    chunked.newlines_before(&s, off).unwrap(),
                    ix.newlines_before(&s, off).unwrap()
                );
            }
            for off in 0..=bytes.len() as u64 {
                let naive = bytes[..off as usize]
                    .iter()
                    .filter(|&&b| b == b'\n')
                    .count() as u64;
                prop_assert_eq!(
                    ix.newlines_before(&s, off).unwrap(),
                    Some(naive)
                );
            }
            let starts: Vec<u64> = std::iter::once(0)
                .chain(
                    bytes
                        .iter()
                        .enumerate()
                        .filter(|(_, b)| **b == b'\n')
                        .map(|(i, _)| i as u64 + 1),
                )
                .filter(|&o| o < bytes.len() as u64)
                .collect();
            for (i, &o) in starts.iter().enumerate() {
                prop_assert_eq!(
                    ix.line_start(&s, i as u64 + 1).unwrap(),
                    Some(o)
                );
            }
            prop_assert_eq!(
                ix.line_start(&s, starts.len() as u64 + 1).unwrap(),
                None
            );
            prop_assert_eq!(
                ix.total_lines(&s).unwrap(),
                Some(starts.len() as u64)
            );
        }
    }
}
