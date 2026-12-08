//! Index-free block navigation in text of another encoding than UTF-8.
//!
//! Lines end as the text's [`EncodedLines`] say (an LF byte, or UTF-16's LF
//! unit), and blocks start on multiples of its unit. For a store of `len`
//! bytes and a segment size `seg`, a position `p` with `0 < p < len` starts a
//! block when
//!
//! - (a) the unit before `p` is a line end, or
//! - (b) `p` is the cut due at a multiple `A >= seg` of `seg`, and no line
//!   end lies in `[A - seg, p)`. The cut falls at `A` plus what
//!   [`cut_in`](EncodedLines::cut_in) says of the bytes from `A` on (a
//!   segment of them, or to the end): at `A` itself when that would be a
//!   whole segment on, none when a line end comes first.
//!
//! Position 0 starts a block when `len > 0`. A cut lies within a segment of
//! its multiple, so rule (b) looks a segment back and a segment ahead: a
//! block is at most three segments, and `next` and `prev` read about four at
//! most.
//!
//! This is the slow path: text in UTF-8, or read as its bytes, goes through
//! [`Segmenter`], which cuts at the multiples without reading.
//!
//! [`Segmenter`]: super::Segmenter

use std::io;
use std::ops::Range;

use super::{BlockRange, PIECE, read_full};
use crate::lines::EncodedLines;
use crate::store::ByteStore;

/// Cuts a byte store of text in another encoding into blocks without an
/// index: a block is a line, or a segment of a line too long to handle in one
/// piece. A block's id is its starting byte offset.
///
/// A line longer than the segment size is cut near every multiple of the
/// segment size that has no line end in the segment-size bytes before it (at
/// the multiple, or a little past it so as not to split a character, as its
/// [`EncodedLines`] say), so finding the block before or after any offset
/// reads a bounded number of bytes.
///
/// A line that starts mid-segment has its first block run to the second
/// multiple of the segment size, so a block of a long line is up to three
/// segments long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodedSegmenter {
    /// Segment size: long lines are cut only near its multiples; a whole
    /// number of units, never 0.
    seg: u64,
    ends: EncodedLines,
}

/// How the bytes handed to [`EncodedSegmenter::blocks_in`] end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Upto {
    /// Somewhere in the store: a block whose end they don't show is left out.
    More,
    /// At a block start.
    Block,
    /// At the end of the store.
    End,
}

impl EncodedSegmenter {
    /// A segmenter of lines that end, and are cut, as `ends` says, near
    /// multiples of `seg` bytes, rounded up to a whole number of units.
    #[must_use]
    pub fn new(seg: u64, ends: EncodedLines) -> EncodedSegmenter {
        EncodedSegmenter {
            seg: seg.max(1).next_multiple_of(ends.unit()),
            ends,
        }
    }

    /// The first block: offset 0, or `None` when `s` is empty.
    #[must_use]
    pub fn first(&self, s: &dyn ByteStore) -> Option<u64> {
        (!s.is_empty()).then_some(0)
    }

    /// The block start after block start `id`, or `None` at end of data.
    /// Scans forward a small piece at a time, so short lines cost one small
    /// read, and a line that runs across a multiple of `seg` a few more (the
    /// line end before it rules the multiple out); at most about `3 * seg`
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
        let (seg, ends) = (self.seg, self.ends);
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
            if let Some(start) =
                first_end(ends, s, scanned..a.min(len), &mut buf)?
            {
                return Ok((start < len).then_some(start));
            }
            if a >= len {
                return Ok(None);
            }
            // `[id, a)` holds no line end; the cut due at `a` ends the block
            // only if the rest of its look-back window holds none either.
            // When a line end comes before it, the next round finds that.
            if last_end(ends, s, unscanned, &mut buf)?.is_none()
                && let Some(cut) = self.cut_ahead(s, a, &mut buf)?
            {
                return Ok(Some(cut));
            }
            unscanned = a..a;
            scanned = a;
            a += seg;
        }
    }

    /// The cut due at multiple `a`, for [`next`](EncodedSegmenter::next): out
    /// of its way, as few lines are long enough to be cut.
    #[cold]
    fn cut_ahead(
        &self,
        s: &dyn ByteStore,
        a: u64,
        buf: &mut [u8],
    ) -> io::Result<Option<u64>> {
        self.cut(s, a, buf)
    }

    /// Largest block start smaller than `id`. Searches backward a small piece
    /// at a time for the last line end before the unit before `id`; reads at
    /// most `3 * seg` bytes.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn prev(
        &self,
        s: &dyn ByteStore,
        id: u64,
    ) -> io::Result<Option<u64>> {
        let (seg, ends) = (self.seg, self.ends);
        let unit = ends.unit();
        // A store that ends in half a unit: that half starts no block.
        let id = id.min(s.len()).next_multiple_of(unit);
        if id == 0 {
            return Ok(None);
        }
        // Largest aligned offset below `id` (0 counts: it always starts a
        // block).
        let aligned = (id - 1) / seg * seg;
        let floor = id.saturating_sub(2 * seg);
        let mut buf = [0; PIECE];
        let line = last_end(ends, s, floor..id - unit, &mut buf)?;
        Ok(Some(match line {
            // An aligned `A` after the line start qualifies iff its whole
            // look-back window lies after the line end: A >= line start +
            // seg.
            Some(start) if aligned < start + seg => start,
            // No line end in `[id - 2*seg, id - unit)`, or one a whole
            // segment before the aligned offset.
            _ => self.cut_before(s, id, aligned, floor, line, &mut buf)?,
        }))
    }

    /// The largest block start before `id` when it is no line start, for
    /// [`prev`]: the cut due at `a`, the largest multiple below `id` (0 is a
    /// block start), when it falls before `id`, else the block start before
    /// `a`. No line end lies in `[a - seg, id - unit)`; `floor` is `id - 2 *
    /// seg` and `line` the last line start found from it on.
    ///
    /// [`prev`]: EncodedSegmenter::prev
    #[cold]
    fn cut_before(
        &self,
        s: &dyn ByteStore,
        id: u64,
        a: u64,
        floor: u64,
        line: Option<u64>,
        buf: &mut [u8],
    ) -> io::Result<u64> {
        if a == 0 {
            return Ok(0);
        }
        if let Some(cut) = self.cut(s, a, buf)?
            && cut < id
        {
            return Ok(cut);
        }
        // The cut due at `a` falls at or past `id`, or a line end at or past
        // `id - unit` comes before it. A line end in `[floor, a - seg)` lies
        // in the look-back window of the multiple before `a`, which is no cut
        // then.
        if let Some(start) = line {
            return Ok(start);
        }
        let before = a - self.seg;
        if before == 0 {
            return Ok(0);
        }
        // The rest of that window.
        if let Some(start) =
            last_end(self.ends, s, before - self.seg..floor, buf)?
        {
            return Ok(start);
        }
        // Nothing in `[before, a)` comes before its cut, which lies there.
        Ok(self.cut(s, before, buf)?.unwrap_or(before))
    }

    /// The cut due at multiple `a` (at least `seg`, inside the store), whose
    /// look-back window holds no line end: where it falls, or `None` when a
    /// line end comes first or it falls at the end of the store.
    fn cut(
        &self,
        s: &dyn ByteStore,
        a: u64,
        buf: &mut [u8],
    ) -> io::Result<Option<u64>> {
        let (seg, ends) = (self.seg, self.ends);
        let len = s.len();
        let end = a.saturating_add(seg).min(len);
        let looks = ends.looks_at(seg).min(end - a);
        let found = if looks <= PIECE as u64 {
            let n = read_full(s, a, &mut buf[..looks as usize])?;
            ends.cut_in(&buf[..n])
        } else {
            self.cut_far(s, a, end, buf)?
        };
        Ok(found.map(|k| cut_at(a, k, seg)).filter(|&cut| cut < len))
    }

    /// Where in `[a, end)` the cut due at `a` falls, for encodings that look
    /// further than a piece for where to cut (the first byte of a kind): read
    /// a piece at a time.
    fn cut_far(
        &self,
        s: &dyn ByteStore,
        a: u64,
        end: u64,
        buf: &mut [u8],
    ) -> io::Result<Option<usize>> {
        let mut at = a;
        while at < end {
            let want = usize::try_from(end - at)
                .map_or(buf.len(), |left| left.min(buf.len()));
            let n = read_full(s, at, &mut buf[..want])?;
            if let Some(found) = self.ends.cut_seen(&buf[..n]) {
                return Ok(found.map(|k| k + (at - a) as usize));
            }
            at += n as u64;
            if n < want {
                break;
            }
        }
        Ok(Some(self.ends.cut_unseen((at - a) as usize)))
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
        let unit = self.ends.unit();
        // The block's last two units, from a unit of it on.
        let mut from = end.saturating_sub(2 * unit).max(id).min(end);
        from += (from - id) % unit;
        let mut tail = [0; 4];
        let n = read_full(s, from, &mut tail[..(end - from) as usize])?;
        Ok(BlockRange {
            start: id,
            content_end: end - self.ends.terminator(&tail[..n]) as u64,
            end,
        })
    }

    /// The segment size: no block is longer than three times it.
    pub(crate) const fn seg(&self) -> u64 {
        self.seg
    }

    /// How lines end and are cut.
    pub(crate) const fn ends(&self) -> EncodedLines {
        self.ends
    }

    /// Whether the block starting at `at` goes on a line from before it, as
    /// far as [`blocks_in`](EncodedSegmenter::blocks_in) needs to know: where
    /// a cut may have moved to. False elsewhere, without reading.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub(crate) fn goes_on_at(
        &self,
        s: &dyn ByteStore,
        at: u64,
    ) -> io::Result<bool> {
        let past = at % self.seg;
        if at < self.seg || past == 0 || past > self.ends.looks_at(self.seg) {
            return Ok(false);
        }
        Ok(!self.is_line_start(s, at)?)
    }

    /// The blocks of `bytes`, which were read from block start `start`, in
    /// order, cut in memory as [`next`](EncodedSegmenter::next) and
    /// [`range`](EncodedSegmenter::range) cut a store. `goes_on` says whether
    /// `start` goes on a line from before it, where
    /// [`goes_on_at`](EncodedSegmenter::goes_on_at) says it matters. `upto`
    /// says where the bytes end: a block whose end they don't show is left
    /// out with the ones after it, unless they end where a block does.
    pub(crate) fn blocks_in(
        &self,
        start: u64,
        goes_on: bool,
        bytes: &[u8],
        upto: Upto,
    ) -> impl Iterator<Item = BlockRange> {
        let (seg, ends) = (self.seg, self.ends);
        let end = start + bytes.len() as u64;
        let at_of = move |p: u64| (p - start) as usize;
        let mut at = start;
        // The multiple whose cut may end the block at `at`: the first one
        // after the multiple a cut came from, or the first whose look-back
        // window starts at or after a line start.
        let first_due =
            move |p: u64| p.saturating_add(seg).checked_next_multiple_of(seg);
        let mut due = if goes_on {
            Some((start / seg + 1) * seg)
        } else {
            first_due(start)
        }
        .unwrap_or(u64::MAX);
        std::iter::from_fn(move || {
            if at >= end {
                return None;
            }
            let window = &bytes[at_of(at)..at_of(due.min(end))];
            let (next, cut) = if let Some(i) = ends.first_end(window) {
                (at + i as u64, false)
            } else if due > end {
                if upto == Upto::More {
                    return None;
                }
                (end, false)
            } else {
                let ahead = &bytes
                    [at_of(due)..at_of(due.saturating_add(seg).min(end))];
                let shown =
                    if due.saturating_add(seg) <= end || upto == Upto::End {
                        Some(ends.cut_in(ahead))
                    } else {
                        ends.cut_seen(ahead)
                    };
                match shown {
                    Some(Some(k)) => (cut_at(due, k, seg), true),
                    // A line end comes before the cut.
                    Some(None) => {
                        let line =
                            ends.first_end(ahead).unwrap_or(ahead.len());
                        (due + line as u64, false)
                    }
                    // Bytes past these would tell where the cut falls: at the
                    // block start they end at, or unknown.
                    None if upto == Upto::Block => (end, false),
                    None => return None,
                }
            };
            let block = &bytes[at_of(at)..at_of(next)];
            let range = BlockRange {
                start: at,
                content_end: next - ends.terminator(block) as u64,
                end: next,
            };
            due = if cut {
                due + seg
            } else {
                first_due(next).unwrap_or(u64::MAX)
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
        let unit = self.ends.unit();
        let offset = offset.min(len - 1) / unit * unit;
        if self.is_block_start(s, offset)? {
            return Ok(offset);
        }
        Ok(self.prev(s, offset)?.unwrap_or(0))
    }

    fn is_block_start(&self, s: &dyn ByteStore, id: u64) -> io::Result<bool> {
        if self.is_line_start(s, id)? {
            return Ok(true);
        }
        let (seg, ends) = (self.seg, self.ends);
        let aligned = id / seg * seg;
        if aligned == 0 || id >= s.len() || id - aligned > ends.looks_at(seg)
        {
            return Ok(false);
        }
        let mut buf = [0; PIECE];
        Ok(
            last_end(ends, s, aligned - seg..aligned, &mut buf)?.is_none()
                && self.cut(s, aligned, &mut buf)? == Some(id),
        )
    }

    /// Whether `id` begins a real line (offset 0 or right after a line end),
    /// as opposed to a continuation segment of a long line. Reads one unit.
    ///
    /// # Errors
    ///
    /// When reading `s` fails.
    pub fn is_line_start(
        &self,
        s: &dyn ByteStore,
        id: u64,
    ) -> io::Result<bool> {
        let unit = self.ends.unit();
        if id >= s.len() || !id.is_multiple_of(unit) {
            return Ok(false);
        }
        if id == 0 {
            return Ok(true);
        }
        let mut before = [0; 2];
        let before = &mut before[..unit as usize];
        Ok(read_full(s, id - unit, before)? == before.len()
            && self.ends.ends_line(before))
    }
}

/// The cut due at multiple `a` falling `k` bytes on: there, unless that is a
/// whole segment on (a segment too short to pass a character's bytes), then
/// at `a`.
const fn cut_at(a: u64, k: usize, seg: u64) -> u64 {
    let k = k as u64;
    a + if k < seg { k } else { 0 }
}

/// Where the first line end in `range` of `s` ends, scanning forward through
/// `buf` a piece at a time; `None` when there is none (or the store ends
/// before the range does).
fn first_end(
    ends: EncodedLines,
    s: &dyn ByteStore,
    range: Range<u64>,
    buf: &mut [u8],
) -> io::Result<Option<u64>> {
    let mut at = range.start;
    while at < range.end {
        let want = usize::try_from(range.end - at)
            .map_or(buf.len(), |left| left.min(buf.len()));
        let n = read_full(s, at, &mut buf[..want])?;
        if let Some(i) = ends.first_end(&buf[..n]) {
            return Ok(Some(at + i as u64));
        }
        if n < want {
            break;
        }
        at += n as u64;
    }
    Ok(None)
}

/// Where the last line end in `range` of `s` ends, scanning back from its end
/// through `buf` a piece at a time, so a line end near the end costs one
/// small read; `None` when there is none.
fn last_end(
    ends: EncodedLines,
    s: &dyn ByteStore,
    range: Range<u64>,
    buf: &mut [u8],
) -> io::Result<Option<u64>> {
    // Half a unit at the end holds no line end.
    let mut hi =
        range.end - range.end.saturating_sub(range.start) % ends.unit();
    while hi > range.start {
        let lo = range.start.max(hi.saturating_sub(buf.len() as u64));
        let n = read_full(s, lo, &mut buf[..(hi - lo) as usize])?;
        if let Some(i) = ends.last_end(&buf[..n]) {
            return Ok(Some(lo + i as u64));
        }
        hi = lo;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::encoded::EncodedLineIndex;
    use crate::store::MemStore;
    use encoding_rs::{Encoding, SHIFT_JIS, UTF_16BE, UTF_16LE};
    use proptest::prelude::*;
    use proptest::strategy::BoxedStrategy;
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicBool;

    /// The line ends a test's bytes are built for, which also says what they
    /// are built of.
    #[derive(Clone, Copy, Debug)]
    enum Kind {
        SingleByte,
        MultiByte,
        Iso2022Jp,
        Utf16Le,
        Utf16Be,
    }

    impl Kind {
        fn ends(self) -> EncodedLines {
            match self {
                Kind::SingleByte => EncodedLines::SINGLE_BYTE,
                Kind::MultiByte => EncodedLines::MULTI_BYTE,
                Kind::Iso2022Jp => EncodedLines::ISO_2022_JP,
                Kind::Utf16Le => EncodedLines::UTF_16LE,
                Kind::Utf16Be => EncodedLines::UTF_16BE,
            }
        }
    }

    /// The bytes of one unit of text of `kind`: line ends, letters, bytes
    /// past ASCII, bytes below `0x30`, escapes; for UTF-16, surrogate pairs,
    /// lone halves and units holding `0A` in either byte.
    fn unit(kind: Kind) -> BoxedStrategy<Vec<u8>> {
        let bytes = |b: &'static [u8]| Just(b.to_vec());
        let high = || (0x80u8..=0xFE).prop_map(|b| vec![b]);
        let low = || {
            prop::sample::select(vec![b' ', b'\t', b'!', 0x1B, 0x01])
                .prop_map(|b| vec![b])
        };
        match kind {
            Kind::SingleByte | Kind::MultiByte => prop_oneof![
                2 => bytes(b"\n"),
                1 => bytes(b"\r"),
                4 => bytes(b"a"),
                6 => high(),
                3 => low(),
            ]
            .boxed(),
            Kind::Iso2022Jp => prop_oneof![
                2 => bytes(b"\n"),
                1 => bytes(b"\r"),
                6 => bytes(b"ab"),
                2 => bytes(b"\x1b$B"),
                2 => bytes(b"\x1b(B"),
                2 => high(),
                2 => low(),
            ]
            .boxed(),
            Kind::Utf16Le | Kind::Utf16Be => {
                let big_endian = matches!(kind, Kind::Utf16Be);
                prop::sample::select(vec![
                    vec![0x000A],
                    vec![0x000A],
                    vec![0x000D],
                    vec![0x0061],
                    vec![0x0061],
                    vec![0x0A0A],
                    vec![0x010A],
                    vec![0x0A00],
                    vec![0x0A01],
                    vec![0xD834, 0xDD1E],
                    vec![0xD800],
                    vec![0xDC00],
                ])
                .prop_map(move |units: Vec<u16>| {
                    units
                        .iter()
                        .flat_map(|u| {
                            if big_endian {
                                u.to_be_bytes()
                            } else {
                                u.to_le_bytes()
                            }
                        })
                        .collect()
                })
                .boxed()
            }
        }
    }

    /// Text of `kind`: its units, and for UTF-16 now and then a last byte
    /// that is half a unit.
    fn text(kind: Kind) -> impl Strategy<Value = Vec<u8>> {
        let halves = matches!(kind, Kind::Utf16Le | Kind::Utf16Be);
        any::<bool>().prop_flat_map(move |half| {
            proptest::collection::vec(unit(kind), 0..160).prop_map(
                move |units| {
                    let mut bytes = units.concat();
                    if halves && half {
                        bytes.push(b'x');
                    }
                    bytes
                },
            )
        })
    }

    /// Where a cut due at the start of `ahead` falls by each encoding's rule;
    /// `None` when a line end comes first.
    fn naive_cut(kind: Kind, ahead: &[u8]) -> Option<usize> {
        let first = |special: &dyn Fn(u8) -> bool| match ahead
            .iter()
            .position(|&b| special(b))
        {
            Some(i) if ahead[i] == b'\n' => None,
            Some(i) => Some(i),
            None => Some(0),
        };
        let low_surrogate = |byte: u8| (0xDC..=0xDF).contains(&byte);
        let after_low = |surrogate: bool| Some(if surrogate { 2 } else { 0 });
        match (kind, ahead) {
            (Kind::SingleByte, _) => Some(0),
            (Kind::MultiByte, _) => first(&|b| b < 0x30 && b != b'\r'),
            (Kind::Iso2022Jp, _) => first(&|b| b == 0x1B || b == b'\n'),
            // Half a unit ends the text: it goes with the block before.
            (Kind::Utf16Le | Kind::Utf16Be, [_]) => Some(1),
            (Kind::Utf16Le, _) => after_low(low_surrogate(ahead[1])),
            (Kind::Utf16Be, _) => after_low(low_surrogate(ahead[0])),
        }
    }

    /// The block starts of `bytes` by the rule: 0; just past a line end; and
    /// the cut due at each multiple `A` of the segment size (`A`, plus where
    /// in the segment from `A` it falls, unless that is a whole segment on)
    /// when no line end lies from a segment before `A` up to it.
    fn naive_starts(
        kind: Kind,
        bytes: &[u8],
        unit: usize,
        lf: &[u8],
        seg: usize,
    ) -> Vec<u64> {
        let len = bytes.len();
        let is_end = |e: usize| bytes.get(e..e + unit) == Some(lf);
        let mut starts = BTreeSet::new();
        if len > 0 {
            starts.insert(0);
        }
        for p in (unit..len).step_by(unit) {
            if is_end(p - unit) {
                starts.insert(p);
            }
        }
        for a in (seg..len).step_by(seg) {
            let Some(k) = naive_cut(kind, &bytes[a..(a + seg).min(len)])
            else {
                continue;
            };
            let cut = a + if k < seg { k } else { 0 };
            if cut < len && !(a - seg..cut).step_by(unit).any(is_end) {
                starts.insert(cut);
            }
        }
        starts.into_iter().map(|p| p as u64).collect()
    }

    fn starts(s: &MemStore, g: &EncodedSegmenter) -> Vec<u64> {
        let mut v = vec![];
        let mut id = g.first(s);
        while let Some(i) = id {
            v.push(i);
            id = g.next(s, i).unwrap();
        }
        v
    }

    fn check(
        kind: Kind,
        bytes: &[u8],
        seg_units: u64,
    ) -> Result<(), TestCaseError> {
        let ends = kind.ends();
        let unit = ends.unit() as usize;
        let (lf, cr): (&[u8], &[u8]) = match kind {
            Kind::Utf16Le => (b"\n\0", b"\r\0"),
            Kind::Utf16Be => (b"\0\n", b"\0\r"),
            _ => (b"\n", b"\r"),
        };
        let seg = seg_units as usize * unit;
        let len = bytes.len();
        let s = MemStore::new(bytes.to_vec());
        let g = EncodedSegmenter::new(seg as u64, ends);
        let naive = naive_starts(kind, bytes, unit, lf, seg);

        let forward = starts(&s, &g);
        prop_assert_eq!(&forward, &naive);
        prop_assert!(forward.iter().all(|p| p % unit as u64 == 0));
        let mut back = vec![];
        let mut id = g.last(&s).unwrap();
        while let Some(i) = id {
            back.push(i);
            id = g.prev(&s, i).unwrap();
        }
        back.reverse();
        prop_assert_eq!(&back, &naive);
        for past_end in [0, 1, 100] {
            prop_assert_eq!(g.next(&s, len as u64 + past_end).unwrap(), None);
        }
        let is_end = |e: usize| bytes.get(e..e + unit) == Some(lf);
        for p in (0..len).step_by(unit) {
            let expect =
                naive.iter().rev().find(|&&b| b <= p as u64).copied();
            prop_assert_eq!(
                Some(g.start_of(&s, p as u64).unwrap()),
                expect,
                "start of {}",
                p
            );
            let line_start = p == 0 || is_end(p - unit);
            prop_assert_eq!(
                g.is_line_start(&s, p as u64).unwrap(),
                line_start,
                "{}",
                p
            );
        }

        // Each block's extent, its line end and a CR before it left out of
        // its text; and the blocks cut in memory from any block start, up to
        // the end, up to a later block start, or up to anywhere (the blocks
        // whose end shows).
        let mut ranges = vec![];
        for (i, &start) in naive.iter().enumerate() {
            let end = naive.get(i + 1).map_or(len, |&e| e as usize);
            let mut content_end = end;
            if content_end >= start as usize + unit
                && is_end(content_end - unit)
            {
                content_end -= unit;
                if content_end >= start as usize + unit
                    && &bytes[content_end - unit..content_end] == cr
                {
                    content_end -= unit;
                }
            }
            let range = BlockRange {
                start,
                content_end: content_end as u64,
                end: end as u64,
            };
            prop_assert_eq!(g.range(&s, start).unwrap(), range);
            ranges.push(range);
        }
        for (i, &start) in naive.iter().enumerate() {
            let goes_on = g.goes_on_at(&s, start).unwrap();
            let from = start as usize;
            let cut = |to: usize, upto| {
                g.blocks_in(start, goes_on, &bytes[from..to], upto)
                    .collect::<Vec<_>>()
            };
            prop_assert_eq!(cut(len, Upto::End), &ranges[i..]);
            if let Some(later) = naive.get(i + 2) {
                prop_assert_eq!(
                    cut(*later as usize, Upto::Block),
                    &ranges[i..i + 2]
                );
            }
            // Four segments show at least the first block's end.
            let to = (from + 4 * seg).min(len);
            let shown = cut(to, Upto::More);
            prop_assert!(!shown.is_empty() || to == len);
            prop_assert_eq!(&shown[..], &ranges[i..i + shown.len()]);
        }

        // Lines, counted by their ends.
        let index = EncodedLineIndex::new(seg as u64, ends);
        let never = AtomicBool::new(false);
        index.build(&s, 2, &never, &|| {}, &mut |_| {}).unwrap();
        let line_ends: Vec<usize> =
            (0..len).step_by(unit).filter(|&e| is_end(e)).collect();
        for p in (0..len).step_by(unit).chain([len]) {
            let before =
                line_ends.iter().filter(|&&e| e + unit <= p).count() as u64;
            prop_assert_eq!(
                index.newlines_before(&s, p as u64).unwrap(),
                Some(before)
            );
        }
        let line_starts: Vec<u64> = std::iter::once(0)
            .chain(line_ends.iter().map(|e| e + unit))
            .filter(|&p| p < len)
            .map(|p| p as u64)
            .collect();
        for (i, &start) in line_starts.iter().enumerate() {
            prop_assert_eq!(
                index.line_start(&s, i as u64 + 1).unwrap(),
                Some(start)
            );
        }
        prop_assert_eq!(
            index.line_start(&s, line_starts.len() as u64 + 1).unwrap(),
            None
        );
        prop_assert_eq!(
            index.total_lines(&s).unwrap(),
            Some(line_starts.len() as u64)
        );

        // Each line's blocks, decoded alone and joined, read as the line
        // decoded whole, where cuts can keep characters whole: UTF-16, and
        // multi-byte text with a byte below 0x30 in every segment from a
        // multiple on.
        let resyncs = || {
            (seg..len).step_by(seg).all(|a| {
                bytes[a..(a + seg).min(len)]
                    .iter()
                    .any(|&b| b < 0x30 && b != b'\r')
            })
        };
        let decoder: Option<&'static Encoding> = match kind {
            Kind::Utf16Le => Some(UTF_16LE),
            Kind::Utf16Be => Some(UTF_16BE),
            Kind::MultiByte if resyncs() => Some(SHIFT_JIS),
            _ => None,
        };
        if let Some(encoding) = decoder {
            let decoded = |from: usize, to: usize| {
                encoding
                    .decode_without_bom_handling(&bytes[from..to])
                    .0
                    .into_owned()
            };
            let mut bounds: Vec<usize> =
                forward.iter().map(|&p| p as usize).collect();
            bounds.push(len);
            let (mut line_start, mut joined) = (0, String::new());
            for pair in bounds.windows(2) {
                joined.push_str(&decoded(pair[0], pair[1]));
                if pair[1] == len || is_end(pair[1] - unit) {
                    prop_assert_eq!(&joined, &decoded(line_start, pair[1]));
                    joined.clear();
                    line_start = pair[1];
                }
            }
        }
        Ok(())
    }

    proptest! {
        #[test]
        fn lines_and_cuts_follow_their_encoding(
            (kind, bytes) in prop::sample::select(vec![
                Kind::SingleByte,
                Kind::MultiByte,
                Kind::Iso2022Jp,
                Kind::Utf16Le,
                Kind::Utf16Be,
            ])
            .prop_flat_map(|kind| (Just(kind), text(kind))),
            seg_units in 2u64..40,
        ) {
            check(kind, &bytes, seg_units)?;
        }
    }
}
