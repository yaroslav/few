//! Cancellable search through a table's rows, cell by cell: a match never
//! runs across a separator, quotes around a cell are no part of its text, and
//! `^` and `$` are a cell's start and end. The header is not searched: it is
//! drawn apart from the rows.

use few_doc::table::cell_matches;
use few_doc::{
    Anchor, BlockId, Cancel, Direction, Document, Flow, Match, Query,
};

use crate::cells::CellText;
use crate::document::CsvDocument;

impl CsvDocument {
    /// Emits matches from `from` in `dir`, until the edge of the table (or
    /// `until`: forward only matches before it, backward only matches at or
    /// after it, and the scan ends there), `Stop`, cancellation or a read
    /// error (recorded on the document). Each record is read into buffers
    /// kept from record to record, its first MiB at most; no row is made or
    /// kept.
    pub(crate) fn scan(
        &self,
        q: &Query,
        from: Anchor,
        until: Option<Anchor>,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        let past = |id: BlockId| {
            until.is_some_and(|u| match dir {
                Direction::Forward => id > u.block,
                Direction::Backward => id < u.block,
            })
        };
        let mut bounded = |m: Match| {
            if until.is_none_or(|u| dir.within(m.anchor, u)) {
                on_hit(m)
            } else {
                Flow::Stop
            }
        };
        let (mut id, mut offset) = (from.block, Some(from.offset));
        if id.0 == 0 && self.has_header() {
            match (dir, self.first()) {
                (Direction::Forward, Some(first)) => {
                    (id, offset) = (first, None)
                }
                _ => return,
            }
        }
        let mut cells = CellText::default();
        let mut spans = Vec::new();
        loop {
            if cancel.is_cancelled() || past(id) {
                return;
            }
            let Some(read) =
                self.ok(self.read_record(id.0, &mut cells.bytes))
            else {
                return;
            };
            cells.take_in(read.bom, self.separator());
            let flow = match dir {
                Direction::Forward => {
                    let from = offset.unwrap_or(0);
                    cell_matches(q, &cells.text, &cells.ends, |start, end| {
                        if start < from {
                            Flow::Continue
                        } else {
                            bounded(hit(id, start, end))
                        }
                    })
                }
                Direction::Backward => {
                    let limit = offset.unwrap_or(u32::MAX);
                    spans.clear();
                    cell_matches(
                        q,
                        &cells.text,
                        &cells.ends,
                        |start, end| {
                            if start >= limit {
                                return Flow::Stop;
                            }
                            spans.push((start, end));
                            Flow::Continue
                        },
                    );
                    spans
                        .iter()
                        .rev()
                        .map(|&(start, end)| bounded(hit(id, start, end)))
                        .find(|&flow| flow == Flow::Stop)
                        .unwrap_or(Flow::Continue)
                }
            };
            if flow == Flow::Stop {
                return;
            }
            offset = None;
            let step = match dir {
                Direction::Forward => self.next(id),
                Direction::Backward => self.prev(id),
            };
            let Some(next) = step else {
                return;
            };
            id = next;
        }
    }
}

fn hit(id: BlockId, start: u32, end: u32) -> Match {
    Match {
        anchor: Anchor {
            block: id,
            offset: start,
        },
        len: end - start,
    }
}
