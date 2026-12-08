use std::sync::Arc;

use crate::background::{Background, Notify};
use crate::block::Block;
use crate::book::Book;
use crate::headings::Headings;
use crate::ids::{Anchor, BlockId, LineNumber};
use crate::rendered::Rendered;
use crate::search::{Cancel, Direction, Flow, Match, Query};
use crate::table::Sheet;

/// What [`Document::refresh`] found when it looked at the source again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// The source is as it was.
    Unchanged,
    /// Bytes were added at the end, and the bytes before the old end are
    /// still what they were (as far as a look at the last few KiB before it
    /// tells).
    Grew,
    /// The source is shorter than before; earlier blocks may have moved.
    Shrank,
    /// The source is longer, but the bytes before its old end are no longer
    /// what they were: it was written anew (a log written again from the
    /// start, a file saved in place), so earlier blocks may have moved.
    Rewritten,
}

/// A document the viewer pages through: a sequence of blocks, each named by a
/// [`BlockId`], read on demand.
pub trait Document: Send + Sync {
    /// The first block, or `None` for an empty document.
    fn first(&self) -> Option<BlockId>;
    /// The last block, or `None` for an empty document.
    fn last(&self) -> Option<BlockId>;
    /// The block after `id`, or `None` at the end.
    fn next(&self, id: BlockId) -> Option<BlockId>;
    /// The block before `id`, or `None` at the start.
    fn prev(&self, id: BlockId) -> Option<BlockId>;
    /// The content of block `id`, styled for display. Once the calling
    /// thread's styling budget is spent
    /// ([`style_within`](crate::style_within)), a document may hand out a
    /// block it has not styled yet as plain text (the same text, unstyled),
    /// keeping nothing of it; it is styled when asked for again with time.
    fn block(&self, id: BlockId) -> Arc<Block>;
    /// The block at fraction `f` (0 to 1) of the document's bytes, or `None`
    /// for an empty document.
    fn seek_fraction(&self, f: f64) -> Option<BlockId>;
    /// End of the block divided by total bytes.
    fn fraction(&self, id: BlockId) -> f64;
    /// The fractions block `id` covers: where it starts, the share of the
    /// document before it, and where it ends, its
    /// [`fraction`](Document::fraction). The default starts it where the
    /// block before it ends, the first block at 0.
    fn fraction_span(&self, id: BlockId) -> (f64, f64) {
        let start = self.prev(id).map_or(0.0, |prev| self.fraction(prev));
        (start, self.fraction(id))
    }
    /// The line number of block `id`, as far as it is known yet.
    fn line_number(&self, id: BlockId) -> LineNumber;
    /// The line block `id` belongs to, as far as it is known yet: its own
    /// number for a block that starts a line, and for a later segment of a
    /// long line the number of the line it goes on with (where
    /// [`line_number`](Document::line_number) is `NotApplicable`). The
    /// default is `line_number`.
    fn line_holding(&self, id: BlockId) -> LineNumber {
        self.line_number(id)
    }
    /// The last line block `id` holds, as far as it is known yet: a comic's
    /// spread of two pages holds the second's. The default is
    /// [`line_holding`](Document::line_holding).
    fn last_line_holding(&self, id: BlockId) -> LineNumber {
        self.line_holding(id)
    }
    /// The block where 1-based `line` starts, or `None` when that line is not
    /// known yet or does not exist.
    fn block_for_line(&self, line: u64) -> Option<BlockId>;
    /// How many lines the document has, or `None` until they are counted.
    fn total_lines(&self) -> Option<u64>;
    /// The size of the document's source in bytes.
    fn len_bytes(&self) -> u64;
    /// Whether all of the source has been read.
    fn is_complete(&self) -> bool;
    /// Looks at the source again and reports how it changed.
    fn refresh(&self) -> Refresh;
    /// The read error recorded since the last call, if any.
    fn take_error(&self) -> Option<String>;
    /// The block holding position `id` as the document is now: `id` while
    /// a block starts there, else the start of the block it falls in;
    /// `None` past the end. For positions kept while the document may change
    /// underneath (a file rewritten or cut short); the default suits
    /// documents whose blocks never move.
    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        Some(id)
    }
    /// The byte of the source where block `at.block`'s display text reaches
    /// `at.offset` bytes: past the last piece of it that ends there or
    /// before, and so past the escape sequences that end there too (they show
    /// nothing); the end of the block's text at most. `None` when the
    /// document can't tell (its blocks are no text of its source, or the
    /// block can't be read). The default can't.
    fn byte_at(&self, _at: Anchor) -> Option<u64> {
        None
    }
    /// Where the source's byte `byte` shows: its block, and the offset in the
    /// block's display text where the piece holding the byte starts (where
    /// the text goes on after a byte that shows nothing; its end for the
    /// bytes ending its line). The source's length itself, the end, is where
    /// the last block's text ends (a match running to the end ends there).
    /// `None` past the end, in an empty source, or when the document can't
    /// tell (see [`Document::byte_at`]). The default can't.
    fn anchor_at(&self, _byte: u64) -> Option<Anchor> {
        None
    }
    /// `Forward` emits matches at positions >= `from`, in order; `Backward`
    /// emits matches at positions < `from`, in reverse order. Offsets are
    /// byte offsets into the display text.
    fn search(
        &self,
        q: &Query,
        from: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    );
    /// Like [`Document::search`], but only over positions before `until`
    /// going forward, or at or after `until` going backward, and the scan
    /// ends there. This default filters `search`'s matches and stops at the
    /// first one past `until`; documents that can stop scanning at a
    /// position override it.
    fn search_until(
        &self,
        q: &Query,
        from: Anchor,
        until: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        self.search(q, from, dir, cancel, &mut |m| {
            if dir.within(m.anchor, until) {
                on_hit(m)
            } else {
                Flow::Stop
            }
        });
    }
    /// Starts the document's work beside the viewer (such as counting
    /// lines), reporting through `notify`; `None` when there is none. The
    /// default has none.
    fn start_background(&self, _notify: Notify) -> Option<Background> {
        None
    }
    /// Starts carrying the styler's state through the document beside the
    /// viewer, so blocks styled from a guess (the state before them not yet
    /// known) are styled again once it is known. It reports
    /// [`Progress::Styled`](crate::Progress::Styled) as it goes, once the
    /// guesses before `upto` are dropped (a viewer showing one draws again),
    /// and [`Progress::Failed`](crate::Progress::Failed) if it can't go on.
    /// `None` when there is nothing to carry. Drop the previous handle
    /// before starting another. The default carries nothing.
    ///
    /// A viewer knows from the reports alone what to draw again, so a
    /// document that styles with state promises two things: each block's id
    /// is its first byte, so ids compare with `upto`; and a highlighter's
    /// first report, each time one is started, lies at or before every
    /// block styled from a guess. Its reports then only go forward (but for
    /// a last one when it stops short), so every guess shown lies between
    /// two of them.
    fn start_styling(&self, _notify: Notify) -> Option<Background> {
        None
    }
    /// Why styling a block on the caller's thread failed, once; the
    /// document shows plain text from then on. The default never fails.
    fn take_styling_failure(&self) -> Option<String> {
        None
    }
    /// The table this document is, when it is one: its blocks are its
    /// rows. A viewer asks once per document it takes in. The default is
    /// no table.
    fn sheet(&self) -> Option<Arc<dyn Sheet>> {
        None
    }
    /// Whether its lines read best wrapped between words (text reflowed from
    /// pages): a viewer wraps them so unless it cuts long lines. The default
    /// is no.
    fn wraps_at_words(&self) -> bool {
        false
    }
    /// The book this document is one view of, when it is one (a PDF's pages,
    /// or the text read from them). A viewer asks once per document it takes
    /// in. The default is none.
    fn book(&self) -> Option<Arc<dyn Book>> {
        None
    }
    /// The viewer took in [`Progress::Remade`](crate::Progress::Remade) for
    /// `blocks` (block ids): the document shows them made anew from now on,
    /// and until then as they were, so what the viewer laid out of them holds
    /// until it hears. The default does nothing.
    fn take_remade(&self, blocks: std::ops::Range<u64>) {
        let _ = blocks;
    }
    /// What this document was made from, when few made it from a source it
    /// can also show as text (an HTML page): where its blocks came from
    /// there, its facts, and its tables' and pictures' state. A viewer asks
    /// once per document it takes in. The default is none.
    fn rendered(&self) -> Option<Arc<dyn Rendered>> {
        None
    }
    /// Its headings, in order, when it is a document that has them (a page, a
    /// PDF's pages or text, a manual page): what a viewer moves through it
    /// by, heading to heading, and lists as its contents. A viewer asks once
    /// per document it takes in. The default is none.
    fn headings(&self) -> Option<Arc<dyn Headings>> {
        None
    }
    /// Its own title, when it has one that says something (a page's
    /// `<title>`, a PDF's Title): what a viewer may show in place of the
    /// file's name. The default is none.
    fn title(&self) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use super::*;
    use crate::search::CaseMode;

    /// A document whose search emits fixed matches: those at or after
    /// `from` going forward, those before it (last first) going backward.
    /// Records how many it was asked for.
    struct Hits {
        at: Vec<Anchor>,
        asked: AtomicUsize,
    }

    impl Document for Hits {
        fn first(&self) -> Option<BlockId> {
            None
        }
        fn last(&self) -> Option<BlockId> {
            None
        }
        fn next(&self, _: BlockId) -> Option<BlockId> {
            None
        }
        fn prev(&self, _: BlockId) -> Option<BlockId> {
            None
        }
        fn block(&self, _: BlockId) -> Arc<Block> {
            Arc::new(Block::Line(Default::default()))
        }
        fn seek_fraction(&self, _: f64) -> Option<BlockId> {
            None
        }
        fn fraction(&self, _: BlockId) -> f64 {
            0.0
        }
        fn line_number(&self, _: BlockId) -> LineNumber {
            LineNumber::Pending
        }
        fn block_for_line(&self, _: u64) -> Option<BlockId> {
            None
        }
        fn total_lines(&self) -> Option<u64> {
            None
        }
        fn len_bytes(&self) -> u64 {
            0
        }
        fn is_complete(&self) -> bool {
            true
        }
        fn refresh(&self) -> Refresh {
            Refresh::Unchanged
        }
        fn take_error(&self) -> Option<String> {
            None
        }
        fn search(
            &self,
            _: &Query,
            from: Anchor,
            dir: Direction,
            _: &Cancel,
            on_hit: &mut dyn FnMut(Match) -> Flow,
        ) {
            let mut order: Vec<Anchor> = match dir {
                Direction::Forward => {
                    self.at.iter().copied().filter(|a| *a >= from).collect()
                }
                Direction::Backward => {
                    self.at.iter().copied().filter(|a| *a < from).collect()
                }
            };
            if dir == Direction::Backward {
                order.reverse();
            }
            for anchor in order {
                self.asked.fetch_add(1, Ordering::SeqCst);
                if on_hit(Match { anchor, len: 1 }) == Flow::Stop {
                    return;
                }
            }
        }
    }

    fn at(block: u64, offset: u32) -> Anchor {
        Anchor {
            block: BlockId(block),
            offset,
        }
    }

    fn found(
        doc: &Hits,
        from: Anchor,
        until: Anchor,
        dir: Direction,
    ) -> Vec<Anchor> {
        let q = Query::new("x", CaseMode::Sensitive).unwrap();
        let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
        let mut got = Vec::new();
        doc.search_until(&q, from, until, dir, &cancel, &mut |m| {
            got.push(m.anchor);
            Flow::Continue
        });
        got
    }

    #[test]
    fn the_default_search_until_keeps_to_the_bound_and_stops_past_it() {
        let doc = Hits {
            at: vec![at(1, 0), at(2, 3), at(2, 7), at(5, 0)],
            asked: Default::default(),
        };
        let forward = found(&doc, at(0, 0), at(2, 7), Direction::Forward);
        assert_eq!(forward, [at(1, 0), at(2, 3)], "before `until` only");
        assert_eq!(
            doc.asked.load(Ordering::SeqCst),
            3,
            "the first hit past the bound ends it"
        );
        let backward = found(&doc, at(9, 0), at(2, 3), Direction::Backward);
        assert_eq!(
            backward,
            [at(5, 0), at(2, 7), at(2, 3)],
            "at or after `until`"
        );
    }
}
