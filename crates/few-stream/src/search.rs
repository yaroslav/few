//! Cancellable regex search over a [`StreamDocument`]'s display text.
//!
//! Each block (a line, or one bounded segment of a very long line) is
//! searched in turn. A segment is searched with the line's text around it
//! ([`LineText`]), so a match running across a cut between two segments is
//! found, reported where it starts, as far as [`MATCH_REACH`] reaches on
//! either side of the cut. Within a line the matches are those of
//! `find_iter` over the whole line. Offsets are byte offsets into the
//! block's display text.

use few_doc::{
    Anchor, BlockId, Cancel, Cuts, Direction, Flow, LineText, MATCH_REACH,
    Match, Query, Styler,
};

use crate::document::StreamDocument;

mod encoded;

impl<S: Styler> StreamDocument<S> {
    /// Emits matches from `from` in `dir`, until the edge of the document (or
    /// `until`: forward only matches before it, backward only matches at or
    /// after it, and the scan ends there), `Stop`, cancellation or an I/O
    /// error (recorded on the document).
    pub(crate) fn scan(
        &self,
        q: &Query,
        from: Anchor,
        until: Option<Anchor>,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        let past_block = |id: BlockId| {
            until.is_some_and(|u| match dir {
                Direction::Forward => id > u.block,
                Direction::Backward => id < u.block,
            })
        };
        let mut bounded = |m: Match| {
            let inside = until.is_none_or(|u| dir.within(m.anchor, u));
            if inside { on_hit(m) } else { Flow::Stop }
        };
        let mut block = BlockText::default();
        let mut id = from.block;
        let mut first = true;
        loop {
            if cancel.is_cancelled() || past_block(id) {
                return;
            }
            if !block.load(self, id) {
                return;
            }
            let flow = match dir {
                Direction::Forward => {
                    let start = if first { from.offset as usize } else { 0 };
                    block.forward(q, id, start, &mut bounded)
                }
                Direction::Backward => {
                    let limit = if first {
                        from.offset as usize
                    } else {
                        usize::MAX
                    };
                    block.backward(q, id, limit, &mut bounded)
                }
            };
            if flow == Flow::Stop {
                return;
            }
            first = false;
            let Some(next) = self.step(id, dir) else {
                return;
            };
            id = next;
        }
    }
}

/// Bytes of a line gathered on each side of a cut: the reach, and a
/// character or so before it to tell what it follows.
const AROUND: usize = MATCH_REACH + 8;

/// One block's display text, with the line's text around it when the block
/// is a segment of a longer line, in buffers reused from block to block so a
/// scan allocates nothing per block of a short line.
#[derive(Default)]
struct BlockText {
    /// Content bytes, read.
    bytes: Vec<u8>,
    /// The block loaded, and where it stands in its line.
    id: Option<BlockId>,
    cuts: Cuts,
    /// The block's bytes as displayed, which is what is searched.
    own: String,
    /// For a segment of a longer line: the line's text around it, its own
    /// text from `start` on.
    around: String,
    start: usize,
    /// Where scans of `around` may begin (see [`LineText::lead`]).
    lead: usize,
    /// Display texts of the blocks next to a segment, so a scan along a cut
    /// line reads each block once; and the blocks the one loaded needed.
    near: Vec<(BlockId, Cuts, String)>,
    needed: Vec<BlockId>,
    /// `(start, end)` of the matches in the block, for backward scans.
    spans: Vec<(usize, usize)>,
}

impl BlockText {
    /// Loads block `id`'s display text, and for a segment of a longer line
    /// the line's text around it; false when there is no such block or it
    /// can't be read (the error is recorded on `doc`).
    fn load<S: Styler>(
        &mut self,
        doc: &StreamDocument<S>,
        id: BlockId,
    ) -> bool {
        // A segment loaded before may be what the next one needs around it.
        if let Some(before) = self.id.take()
            && self.cuts.any()
        {
            let text = std::mem::take(&mut self.own);
            self.near.push((before, self.cuts, text));
        }
        self.cuts = match self.near.iter().position(|n| n.0 == id) {
            Some(i) => {
                let (_, cuts, text) = self.near.swap_remove(i);
                self.own = text;
                cuts
            }
            None => {
                match doc.display_text(id, &mut self.bytes, &mut self.own) {
                    Some(cuts) => cuts,
                    None => return false,
                }
            }
        };
        self.id = Some(id);
        self.needed.clear();
        if self.cuts.any() {
            self.around.clear();
            self.lead = 0;
            if self.cuts.before && !self.gather_before(doc, id) {
                return false;
            }
            self.start = self.around.len();
            self.around.push_str(&self.own);
            if self.cuts.after && !self.gather_after(doc, id) {
                return false;
            }
        }
        let needed = &self.needed;
        self.near.retain(|n| needed.contains(&n.0));
        true
    }

    /// The display text of block `id`, from `near` or read into it; its
    /// index there.
    fn neighbour<S: Styler>(
        &mut self,
        doc: &StreamDocument<S>,
        id: BlockId,
    ) -> Option<usize> {
        self.needed.push(id);
        if let Some(i) = self.near.iter().position(|n| n.0 == id) {
            return Some(i);
        }
        let mut text = String::new();
        let cuts = doc.display_text(id, &mut self.bytes, &mut text)?;
        self.near.push((id, cuts, text));
        Some(self.near.len() - 1)
    }

    /// Appends to `around` the last [`AROUND`] bytes of the line before
    /// block `id` (all of it when it is shorter), and sets `lead`.
    fn gather_before<S: Styler>(
        &mut self,
        doc: &StreamDocument<S>,
        id: BlockId,
    ) -> bool {
        let mut at = id;
        let mut total = 0;
        let first = self.needed.len();
        loop {
            let Some(prev) = doc.step(at, Direction::Backward) else {
                return false;
            };
            let Some(i) = self.neighbour(doc, prev) else {
                return false;
            };
            let (cuts, len) = (self.near[i].1, self.near[i].2.len());
            total += len;
            if total >= AROUND || !cuts.before {
                break;
            }
            at = prev;
        }
        // Oldest first, from `AROUND` before the end.
        let skip = total.saturating_sub(AROUND);
        let mut offset = 0;
        for k in (first..self.needed.len()).rev() {
            let id = self.needed[k];
            let near = self.near.iter().find(|n| n.0 == id);
            let text = near.map_or("", |n| n.2.as_str());
            let from = skip.saturating_sub(offset).min(text.len());
            offset += text.len();
            self.around.push_str(&text[text.ceil_char_boundary(from)..]);
        }
        if skip > 0 {
            self.lead = self.around.chars().next().map_or(0, char::len_utf8);
        }
        true
    }

    /// Appends to `around` the first [`AROUND`] bytes of the line after
    /// block `id` (all of it when it is shorter).
    fn gather_after<S: Styler>(
        &mut self,
        doc: &StreamDocument<S>,
        id: BlockId,
    ) -> bool {
        let mut at = id;
        let mut want = AROUND;
        loop {
            let Some(next) = doc.step(at, Direction::Forward) else {
                return false;
            };
            let Some(i) = self.neighbour(doc, next) else {
                return false;
            };
            let (_, cuts, text) = &self.near[i];
            let head = &text[..text.ceil_char_boundary(want.min(text.len()))];
            self.around.push_str(head);
            want = want.saturating_sub(head.len());
            if want == 0 || !cuts.after {
                return true;
            }
            at = next;
        }
    }

    /// The line's text the block is searched in, and where its own text
    /// lies in it.
    fn line(&self) -> (LineText<'_>, usize) {
        if !self.cuts.any() {
            let text = LineText {
                text: &self.own,
                lead: 0,
                cut_before: None,
                cut_after: None,
            };
            return (text, 0);
        }
        let end = self.start + self.own.len();
        let text = LineText {
            text: &self.around,
            lead: self.lead,
            cut_before: self.cuts.before.then_some(self.start),
            cut_after: self.cuts.after.then_some(end),
        };
        (text, self.start)
    }

    /// Calls `f(offset, len)` for the matches starting in the block, in
    /// order, until it says `Stop`.
    fn each_match(
        &self,
        q: &Query,
        mut f: impl FnMut(usize, usize) -> Flow,
    ) -> Flow {
        let (text, start) = self.line();
        let mut flow = Flow::Continue;
        text.matches(q, start..start + self.own.len(), |s, e| {
            // The match running into the block is the one before's.
            if s < start {
                return Flow::Continue;
            }
            flow = f(s - start, e - s);
            flow
        });
        flow
    }

    /// Emits the matches starting at or after `from`, in order.
    fn forward(
        &self,
        q: &Query,
        id: BlockId,
        from: usize,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) -> Flow {
        self.each_match(q, |s, len| {
            if s < from {
                Flow::Continue
            } else {
                on_hit(hit(id, s, len))
            }
        })
    }

    /// Emits the matches starting before `limit`, last first.
    fn backward(
        &mut self,
        q: &Query,
        id: BlockId,
        limit: usize,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) -> Flow {
        let mut spans = std::mem::take(&mut self.spans);
        spans.clear();
        self.each_match(q, |s, len| {
            if s >= limit {
                return Flow::Stop;
            }
            spans.push((s, len));
            Flow::Continue
        });
        let mut flow = Flow::Continue;
        for &(s, len) in spans.iter().rev() {
            if on_hit(hit(id, s, len)) == Flow::Stop {
                flow = Flow::Stop;
                break;
            }
        }
        self.spans = spans;
        flow
    }
}

fn hit(id: BlockId, start: usize, len: usize) -> Match {
    Match {
        anchor: Anchor {
            block: id,
            offset: u32::try_from(start).unwrap_or(u32::MAX),
        },
        len: u32::try_from(len).unwrap_or(u32::MAX),
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::ops::Range;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use few_doc::{
        Anchor, BlockId, Cancel, CaseMode, Direction, Document, Flow, Query,
        Refresh, StyledLine, Styler,
    };
    use proptest::prelude::*;
    use ratatui_core::style::Style;

    use crate::{ByteStore, MemStore, Segmenter, StreamDocument};

    struct Plain;
    impl Styler for Plain {
        type State = ();
        fn initial(&self) {}
        fn advance(&self, _: &[u8], _: &mut ()) {}
        fn style(&self, line: &[u8], _: &mut (), out: &mut StyledLine) {
            out.push(&String::from_utf8_lossy(line), Style::new());
        }
        fn plain_text(&self, line: &[u8], out: &mut String) {
            out.push_str(&String::from_utf8_lossy(line));
        }
    }

    fn plain_doc(bytes: &[u8]) -> StreamDocument<Plain> {
        StreamDocument::new(Arc::new(MemStore::new(bytes.to_vec())), Plain)
    }

    fn at(block: u64, offset: u32) -> Anchor {
        Anchor {
            block: BlockId(block),
            offset,
        }
    }

    fn fresh() -> Cancel {
        Cancel::new(Arc::new(AtomicU64::new(0)))
    }

    /// Every hit as `(block, offset, len)`, optionally bounded by `until`.
    fn found(
        doc: &dyn Document,
        pat: &str,
        from: Anchor,
        until: Option<Anchor>,
        dir: Direction,
    ) -> Vec<(u64, u32, u32)> {
        let q = Query::new(pat, CaseMode::Sensitive).unwrap();
        let mut v = vec![];
        let mut on_hit = |m: few_doc::Match| {
            v.push((m.anchor.block.0, m.anchor.offset, m.len));
            Flow::Continue
        };
        match until {
            Some(until) => {
                doc.search_until(&q, from, until, dir, &fresh(), &mut on_hit)
            }
            None => doc.search(&q, from, dir, &fresh(), &mut on_hit),
        }
        v
    }

    fn hits(
        doc: &dyn Document,
        pat: &str,
        from: Anchor,
        dir: Direction,
    ) -> Vec<(u64, u32)> {
        found(doc, pat, from, None, dir)
            .into_iter()
            .map(|(block, offset, _)| (block, offset))
            .collect()
    }

    use Direction::{Backward, Forward};

    #[test]
    fn search_hits_table() {
        // The naive whole-line scan checks the rest: these are what it can't
        // generate. Each row: text, pattern, from, direction, bound, and
        // every hit as `(block, offset, len)`.
        type Asked = (&'static [u8], &'static str, (u64, u32), Direction);
        type Row = (Asked, Option<(u64, u32)>, &'static [(u64, u32, u32)]);
        let three: &[u8] = b"x x\nx x\nx x\n";
        let table: [Row; 7] = [
            // A CRLF terminator is not part of the text.
            (
                (b"foo\r\nfoo\r\n", "foo$", (0, 0), Forward),
                None,
                &[(0, 0, 3), (5, 0, 3)],
            ),
            // An empty document has no hits, not even empty ones.
            ((b"", "x*", (0, 0), Forward), None, &[]),
            // Forward from inside a character starts at the next boundary.
            (
                ("é€\n".as_bytes(), "€", (0, 1), Forward),
                None,
                &[(0, 2, 3)],
            ),
            // A `from` offset past the end of the text is clamped.
            (
                (b"ab\nab\n", "ab", (3, 99), Backward),
                None,
                &[(3, 0, 2), (0, 0, 2)],
            ),
            // Invalid UTF-8 is searched as displayed (one U+FFFD of 3 bytes),
            // and lengths are bytes of the display text.
            ((b"a\xffb\n", "b", (0, 0), Forward), None, &[(0, 4, 1)]),
            // `search_until` keeps hits before the bound going forward, and
            // at or after it going backward.
            (
                (three, "x", (0, 0), Forward),
                Some((4, 2)),
                &[(0, 0, 1), (0, 2, 1), (4, 0, 1)],
            ),
            (
                (three, "x", (8, 3), Backward),
                Some((4, 2)),
                &[(8, 2, 1), (8, 0, 1), (4, 2, 1)],
            ),
        ];
        for ((text, pattern, from, dir), until, want) in table {
            let doc = plain_doc(text);
            let until = until.map(|(b, o)| at(b, o));
            let hits = found(&doc, pattern, at(from.0, from.1), until, dir);
            assert_eq!(hits, want, "{pattern:?} from {from:?} {dir:?}");
        }
    }

    #[test]
    fn a_stop_a_cancel_a_read_error_or_a_bound_ends_the_search() {
        // Two hits per line. Stopped at the third hit, it ends there;
        // cancelled during the third, the rest of that block's hits still
        // arrive and the next block is never read; cancelled before it
        // starts, it finds nothing.
        let doc = plain_doc(&b"x x\n".repeat(1000));
        let q = Query::new("x", CaseMode::Sensitive).unwrap();
        for (stop_at, cancel_at, before, want) in
            [(3, 0, false, 3), (0, 3, false, 4), (0, 0, true, 0)]
        {
            let generation = Arc::new(AtomicU64::new(0));
            let cancel = Cancel::new(generation.clone());
            if before {
                generation.fetch_add(1, Ordering::SeqCst);
            }
            let mut n = 0;
            doc.search(&q, at(0, 0), Forward, &cancel, &mut |_| {
                n += 1;
                if n == cancel_at {
                    generation.fetch_add(1, Ordering::SeqCst);
                }
                if n == stop_at {
                    Flow::Stop
                } else {
                    Flow::Continue
                }
            });
            assert_eq!(n, want);
        }

        /// Serves `bytes`, but fails every read that touches `bad`.
        struct FailsOn {
            bytes: MemStore,
            bad: Range<u64>,
        }
        impl ByteStore for FailsOn {
            fn len(&self) -> u64 {
                self.bytes.len()
            }
            fn read_at(
                &self,
                offset: u64,
                buf: &mut [u8],
            ) -> io::Result<usize> {
                let n = self.bytes.read_at(offset, buf)?;
                if offset < self.bad.end && offset + n as u64 > self.bad.start
                {
                    return Err(io::Error::other("disk on fire"));
                }
                Ok(n)
            }
            fn refresh(&self) -> io::Result<Refresh> {
                Ok(Refresh::Unchanged)
            }
        }
        // "xx" lines around 8000 bytes of filler with one unreadable byte in
        // the middle, just over 4 KiB from the start: each search reads its
        // first block, then fails stepping on.
        let mut text = b"xx\n".to_vec();
        text.extend(b"y\n".repeat(4000));
        text.extend(b"xx\n");
        let table = [
            (0..u64::MAX, at(0, 0), Forward, vec![]),
            (
                4097..4098,
                at(8003, 2),
                Backward,
                vec![(8003, 1), (8003, 0)],
            ),
        ];
        for (bad, from, dir, want) in table {
            let store = FailsOn {
                bytes: MemStore::new(text.clone()),
                bad: bad.clone(),
            };
            let doc = StreamDocument::new(Arc::new(store), Plain);
            assert_eq!(hits(&doc, "x", from, dir), want, "{bad:?} {dir:?}");
            let err = doc.take_error().expect("recorded");
            assert!(err.contains("disk on fire"), "{err}");
        }

        // Bounded short of a failure far on, a search reads nothing past its
        // bound; an unbounded one reads on into it.
        let store = FailsOn {
            bytes: MemStore::new(b"ab\n".repeat(70_000)),
            bad: 100_000..u64::MAX,
        };
        let doc = StreamDocument::new(Arc::new(store), Plain);
        let bounded = found(&doc, "zz", at(0, 0), Some(at(30, 0)), Forward);
        assert_eq!(bounded, vec![]);
        assert_eq!(doc.take_error(), None, "nothing past the bound was read");
        assert_eq!(hits(&doc, "zz", at(0, 0), Forward), vec![]);
        assert!(doc.take_error().is_some(), "an unbounded search reads on");
    }

    /// Every match of `pat` in `doc` (made of `bytes`) as `(block, offset,
    /// len)`: each line's blocks' display texts joined and searched at
    /// once, each match placed in the block its start lies in (an empty one
    /// at the line's end in its last block).
    fn naive(
        doc: &dyn Document,
        bytes: &[u8],
        pat: &str,
    ) -> Vec<(u64, u32, u32)> {
        let q = Query::new(pat, CaseMode::Sensitive).unwrap();
        let mut lines: Vec<Vec<(u64, String)>> = vec![];
        let mut id = doc.first();
        while let Some(b) = id {
            let text = doc.block(b).as_line().unwrap().text().to_owned();
            if b.0 == 0 || bytes[b.0 as usize - 1] == b'\n' {
                lines.push(vec![]);
            }
            lines.last_mut().unwrap().push((b.0, text));
            id = doc.next(b);
        }
        let mut out = vec![];
        for line in &lines {
            let joined: String =
                line.iter().map(|(_, t)| t.as_str()).collect();
            for m in q.regex().find_iter(&joined) {
                let mut at = 0;
                let (mut block, mut offset) = (line[0].0, m.start());
                for (id, text) in line {
                    (block, offset) = (*id, m.start() - at);
                    if m.start() < at + text.len() {
                        break;
                    }
                    at += text.len();
                }
                out.push((block, offset as u32, m.len() as u32));
            }
        }
        out
    }

    proptest! {
        #[test]
        fn matches_naive_whole_line_scan(
            lines in prop::collection::vec("[ab é]{0,30}", 1..6),
            seg in prop_oneof![Just(Segmenter::DEFAULT_SEG), 3u64..12],
            pat in prop::sample::select(vec![
                "a+", "ab", "b", "é", "a|b", "a b", "[ab]{2}", "^a", "b$",
                "a*", "\\b", "a|", "(ab)?", "^", "$", "x*", "b.{3,6}a",
            ]),
            pick in any::<prop::sample::Index>(),
            off_pick in any::<prop::sample::Index>(),
        ) {
            let mut bytes = vec![];
            for l in &lines {
                bytes.extend_from_slice(l.as_bytes());
                bytes.push(b'\n');
            }
            let doc = plain_doc(&bytes).with_segmenter(Segmenter::new(seg));
            let mut blocks = vec![];
            let mut id = doc.first();
            while let Some(b) = id {
                blocks.push((
                    b.0,
                    doc.block(b).as_line().unwrap().text().to_owned(),
                ));
                id = doc.next(b);
            }
            // From any character of any block.
            let (block, text) = &blocks[pick.index(blocks.len())];
            let offsets: Vec<u32> = (0..=text.len())
                .filter(|&o| text.is_char_boundary(o))
                .map(|o| o as u32)
                .collect();
            let from = (*block, offsets[off_pick.index(offsets.len())]);
            let all = naive(&doc, &bytes, pat);
            let fwd: Vec<_> =
                all.iter().copied().filter(|h| (h.0, h.1) >= from).collect();
            let mut bwd: Vec<_> =
                all.iter().copied().filter(|h| (h.0, h.1) < from).collect();
            bwd.reverse();
            let anchor = at(from.0, from.1);
            prop_assert_eq!(found(&doc, pat, anchor, None, Forward), fwd);
            prop_assert_eq!(found(&doc, pat, anchor, None, Backward), bwd);
        }
    }

    #[test]
    fn a_line_longer_than_a_segment_is_searched_across_its_cuts() {
        let seg = Segmenter::DEFAULT_SEG as usize;
        // One line cut at 64 and 128 KiB.
        let mut line = vec![b'.'; 200_000];
        let mut put =
            |at: usize, s: &[u8]| line[at..at + s.len()].copy_from_slice(s);
        // Running across the second cut, and inside the second segment.
        put(2 * seg - 3, b"NEEDLE");
        put(100_000, b"NEEDLE");
        // A tag starting further than 4 KiB before the first cut and
        // running across it is not found; a longer one inside the last
        // segment is.
        put(seg - 5_000, b"<");
        put(seg + 10, b">");
        put(150_000, b"<");
        put(160_000, b">");
        line.push(b'\n');
        let doc = plain_doc(&line);
        let pat = "NEEDLE|<[^>]*>";
        let want = [
            (65_536, 34_464, 6),
            (65_536, 65_533, 6),
            (131_072, 18_928, 10_001),
        ];
        assert_eq!(found(&doc, pat, at(0, 0), None, Forward), want);
        let mut back = want.to_vec();
        back.reverse();
        assert_eq!(
            found(&doc, pat, at(131_072, 68_928), None, Backward),
            back
        );
    }
}
