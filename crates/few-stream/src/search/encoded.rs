//! The search over an [`EncodedStreamDocument`]'s display text, as
//! [`StreamDocument`]'s goes: its blocks read through its own segmenter.
//!
//! [`StreamDocument`]: crate::StreamDocument

use few_doc::{
    Anchor, BlockId, Cancel, Direction, Flow, Match, Query, Styler,
};

use super::{AROUND, BlockText};
use crate::document::encoded::EncodedStreamDocument;

impl<S: Styler> EncodedStreamDocument<S> {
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
            if !load(&mut block, self, id) {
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

/// Loads block `id`'s display text into `t`, and for a segment of a longer
/// line the line's text around it; false when there is no such block or it
/// can't be read (the error is recorded on `doc`).
fn load<S: Styler>(
    t: &mut BlockText,
    doc: &EncodedStreamDocument<S>,
    id: BlockId,
) -> bool {
    // A segment loaded before may be what the next one needs around it.
    if let Some(before) = t.id.take()
        && t.cuts.any()
    {
        let text = std::mem::take(&mut t.own);
        t.near.push((before, t.cuts, text));
    }
    t.cuts = match t.near.iter().position(|n| n.0 == id) {
        Some(i) => {
            let (_, cuts, text) = t.near.swap_remove(i);
            t.own = text;
            cuts
        }
        None => match doc.display_text(id, &mut t.bytes, &mut t.own) {
            Some(cuts) => cuts,
            None => return false,
        },
    };
    t.id = Some(id);
    t.needed.clear();
    if t.cuts.any() {
        t.around.clear();
        t.lead = 0;
        if t.cuts.before && !gather_before(t, doc, id) {
            return false;
        }
        t.start = t.around.len();
        t.around.push_str(&t.own);
        if t.cuts.after && !gather_after(t, doc, id) {
            return false;
        }
    }
    let needed = &t.needed;
    t.near.retain(|n| needed.contains(&n.0));
    true
}

/// The display text of block `id`, from `t.near` or read into it; its index
/// there.
fn neighbour<S: Styler>(
    t: &mut BlockText,
    doc: &EncodedStreamDocument<S>,
    id: BlockId,
) -> Option<usize> {
    t.needed.push(id);
    if let Some(i) = t.near.iter().position(|n| n.0 == id) {
        return Some(i);
    }
    let mut text = String::new();
    let cuts = doc.display_text(id, &mut t.bytes, &mut text)?;
    t.near.push((id, cuts, text));
    Some(t.near.len() - 1)
}

/// Appends to `t.around` the last [`AROUND`] bytes of the line before block
/// `id` (all of it when it is shorter), and sets `t.lead`.
fn gather_before<S: Styler>(
    t: &mut BlockText,
    doc: &EncodedStreamDocument<S>,
    id: BlockId,
) -> bool {
    let mut at = id;
    let mut total = 0;
    let first = t.needed.len();
    loop {
        let Some(prev) = doc.step(at, Direction::Backward) else {
            return false;
        };
        let Some(i) = neighbour(t, doc, prev) else {
            return false;
        };
        let (cuts, len) = (t.near[i].1, t.near[i].2.len());
        total += len;
        if total >= AROUND || !cuts.before {
            break;
        }
        at = prev;
    }
    // Oldest first, from `AROUND` before the end.
    let skip = total.saturating_sub(AROUND);
    let mut offset = 0;
    for k in (first..t.needed.len()).rev() {
        let id = t.needed[k];
        let near = t.near.iter().find(|n| n.0 == id);
        let text = near.map_or("", |n| n.2.as_str());
        let from = skip.saturating_sub(offset).min(text.len());
        offset += text.len();
        t.around.push_str(&text[text.ceil_char_boundary(from)..]);
    }
    if skip > 0 {
        t.lead = t.around.chars().next().map_or(0, char::len_utf8);
    }
    true
}

/// Appends to `t.around` the first [`AROUND`] bytes of the line after block
/// `id` (all of it when it is shorter).
fn gather_after<S: Styler>(
    t: &mut BlockText,
    doc: &EncodedStreamDocument<S>,
    id: BlockId,
) -> bool {
    let mut at = id;
    let mut want = AROUND;
    loop {
        let Some(next) = doc.step(at, Direction::Forward) else {
            return false;
        };
        let Some(i) = neighbour(t, doc, next) else {
            return false;
        };
        let (_, cuts, text) = &t.near[i];
        let head = &text[..text.ceil_char_boundary(want.min(text.len()))];
        t.around.push_str(head);
        want = want.saturating_sub(head.len());
        if want == 0 || !cuts.after {
            return true;
        }
        at = next;
    }
}
