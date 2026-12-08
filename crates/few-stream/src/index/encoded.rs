//! Background line counting in text of another encoding than UTF-8, whose
//! lines end as its [`EncodedLines`] say: [`LineIndex`]'s checkpoints,
//! counted by line ends instead of LF bytes.

use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

use super::LineIndex;
use crate::lines::EncodedLines;
use crate::store::{ByteStore, ReadRange};
use crate::sync::{read, write};

/// Sparse line-end count checkpoints of text in another encoding, built
/// incrementally and in parallel.
pub struct EncodedLineIndex {
    ends: EncodedLines,
    /// The checkpoints, every stride a whole number of units.
    index: LineIndex,
}

impl EncodedLineIndex {
    /// An empty index of lines that end as `ends` says, with a checkpoint
    /// every `stride` bytes (at least 1), rounded up to a whole number of
    /// units.
    #[must_use]
    pub fn new(stride: u64, ends: EncodedLines) -> EncodedLineIndex {
        EncodedLineIndex {
            ends,
            index: LineIndex::new(
                stride.max(1).next_multiple_of(ends.unit()),
            ),
        }
    }

    /// Forgets everything counted so far.
    pub fn reset(&self) {
        self.index.reset();
    }

    /// Number of leading bytes that have been counted.
    #[must_use]
    pub fn indexed_upto(&self) -> u64 {
        self.index.indexed_upto()
    }

    /// Counts from `indexed_upto()` to `s.len()` in rounds of `threads`
    /// chunks, publishing and reporting progress after each round, as
    /// [`LineIndex::build`] does.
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
        let (stride, chunk) = (self.index.stride, self.index.chunk);
        let len = s.len();
        // Restart at the stride straddling `upto` (its checkpoint is exact).
        let (mut pos, mut total, generation) =
            write(&self.index.checkpoints).resume(len, stride);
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
            let published = write(&self.index.checkpoints).publish(
                generation,
                start_k,
                &checkpoints,
                round_end,
            );
            if !published {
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

    /// Counts line ends per stride of `range`; the last entry may cover a
    /// partial stride. `range.start` is stride-aligned. Checks `cancel`
    /// before each piece and returns `Ok(None)` if it is set.
    fn count_range(
        &self,
        s: &dyn ByteStore,
        range: Range<u64>,
        cancel: &AtomicBool,
    ) -> io::Result<Option<Vec<u64>>> {
        let (stride, piece) = (self.index.stride, self.index.piece);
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
                buf.chunks(stride as usize).map(|c| self.ends.count_ends(c)),
            );
            at = to;
        }
        Ok(Some(counts))
    }

    /// Line ends in `[0, offset)`, or `None` if `offset` is beyond the
    /// indexed range.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn newlines_before(
        &self,
        s: &dyn ByteStore,
        offset: u64,
    ) -> io::Result<Option<u64>> {
        let stride = self.index.stride;
        let Some((base, checkpoint)) =
            read(&self.index.checkpoints).before(offset, stride)
        else {
            return Ok(None);
        };
        let mut buf = Vec::new();
        s.read_range_direct(base..offset, &mut buf)?;
        Ok(Some(checkpoint + self.ends.count_ends(&buf)))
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
        let target = line - 1; // line ends that precede the line
        let stride = self.index.stride;
        let (mut pos, mut seen, upto) =
            read(&self.index.checkpoints).last_below(target, stride);
        let start = if target == 0 {
            0
        } else {
            let mut buf = Vec::new();
            loop {
                if pos >= upto {
                    return Ok(None);
                }
                let to = (pos + stride).min(upto);
                s.read_range_direct(pos..to, &mut buf)?;
                if buf.is_empty() {
                    return Ok(None);
                }
                let here = self.ends.count_ends(&buf);
                if seen + here >= target {
                    break pos + self.nth_end(&buf, target - seen - 1) as u64;
                }
                seen += here;
                pos += buf.len() as u64;
            }
        };
        Ok((start < s.len()).then_some(start))
    }

    /// Where line end `nth` (from 0) of `bytes` ends; `bytes` holds more than
    /// `nth`.
    fn nth_end(&self, bytes: &[u8], nth: u64) -> usize {
        let mut at = 0;
        for _ in 0..=nth {
            at += self
                .ends
                .first_end(&bytes[at..])
                .expect("line end counted above");
        }
        at
    }

    /// Total lines (line ends, plus one for an unterminated last line), or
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
        let Some(ends) = self.newlines_before(s, len)? else {
            return Ok(None);
        };
        if len == 0 {
            return Ok(Some(0));
        }
        // The last unit; a store that ends in half a unit ends no line.
        let unit = self.ends.unit();
        let mut last = Vec::new();
        if len.is_multiple_of(unit) {
            s.read_range_direct(len - unit..len, &mut last)?;
        }
        Ok(Some(ends + u64::from(!self.ends.ends_line(&last))))
    }
}
