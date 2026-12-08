//! Searching a page's preview block by block: each line's text as it shows
//! and each table row's cells one by one, and a picture's line where a
//! picture shows as its line; never a lead, an empty line between blocks, a
//! heading's rule, a table's border or a picture drawn.

use std::sync::Arc;

use few_doc::table::cell_matches;
use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Flow, Match, Query,
};
use regex::Regex;

use crate::lower::Kind;

/// How many blocks are searched between looks at the search's cancel.
const BLOCKS_BETWEEN_LOOKS: usize = 256;

/// Calls `on_hit` for each match of `q` in `blocks` from `from` going `dir`:
/// going forward, those at or after `from` in order; going backward, those
/// before it, the last first. Picture slot `n`, its line `line`, shows as
/// `picture(n, line)`. Stops when `on_hit` says so or `cancel` trips.
pub(crate) fn search(
    blocks: &[Arc<Block>],
    kinds: &[Kind],
    picture: impl Fn(u32, &Arc<Block>) -> Arc<Block>,
    q: &Query,
    (from, dir): (Anchor, Direction),
    cancel: &Cancel,
    on_hit: &mut dyn FnMut(Match) -> Flow,
) {
    let re = q.regex();
    let n = blocks.len();
    let start = usize::try_from(from.block.0).unwrap_or(usize::MAX);
    // A picture shows as itself (no text) or as its line.
    let searched = |i: usize| match kinds[i] {
        Kind::Numbered | Kind::Continued => Some(Arc::clone(&blocks[i])),
        Kind::Picture(slot) => Some(picture(slot, &blocks[i])),
        Kind::Spacer | Kind::Border => None,
    };
    let at = |i: usize, start: usize, end: usize| Match {
        anchor: Anchor {
            block: BlockId(i as u64),
            offset: start as u32,
        },
        len: (end - start) as u32,
    };
    match dir {
        Direction::Forward => {
            for (looked, i) in (start.min(n)..n).enumerate() {
                if looked % BLOCKS_BETWEEN_LOOKS == 0 && cancel.is_cancelled()
                {
                    return;
                }
                let Some(block) = searched(i) else { continue };
                let from_offset =
                    if i == start { from.offset as usize } else { 0 };
                let mut stop = false;
                if let Block::TableRow(row) = &*block {
                    stop = cell_matches(q, row.text(), row.ends(), |s, e| {
                        if (s as usize) < from_offset {
                            return Flow::Continue;
                        }
                        on_hit(at(i, s as usize, e as usize))
                    }) == Flow::Stop;
                } else if let Some(line) = block.as_line() {
                    let text = line.text();
                    each_from(re, text, from_offset.min(text.len()), |m| {
                        stop =
                            on_hit(at(i, m.start(), m.end())) == Flow::Stop;
                        stop
                    });
                }
                if stop {
                    return;
                }
            }
        }
        Direction::Backward => {
            // One list of a block's matches, reused from block to block.
            let mut in_block: Vec<Match> = Vec::new();
            let last = start.min(n.saturating_sub(1));
            if n == 0 {
                return;
            }
            for (looked, i) in (0..=last).rev().enumerate() {
                if looked % BLOCKS_BETWEEN_LOOKS == 0 && cancel.is_cancelled()
                {
                    return;
                }
                let Some(block) = searched(i) else { continue };
                in_block.clear();
                if let Block::TableRow(row) = &*block {
                    cell_matches(q, row.text(), row.ends(), |s, e| {
                        let hit = at(i, s as usize, e as usize);
                        if hit.anchor < from {
                            in_block.push(hit);
                        }
                        Flow::Continue
                    });
                } else if let Some(line) = block.as_line() {
                    in_block.extend(
                        re.find_iter(line.text())
                            .map(|m| at(i, m.start(), m.end()))
                            .filter(|m| m.anchor < from),
                    );
                }
                while let Some(hit) = in_block.pop() {
                    if on_hit(hit) == Flow::Stop {
                        return;
                    }
                }
            }
        }
    }
}

/// Calls `each` for every match of `re` in `hay` from `at` on, as `find_iter`
/// would go on from there (an empty match right where the one before ended
/// passed over), until it says to stop.
pub(crate) fn each_from<'h>(
    re: &Regex,
    hay: &'h str,
    mut at: usize,
    mut each: impl FnMut(regex::Match<'h>) -> bool,
) {
    let mut last_end: Option<usize> = None;
    while at <= hay.len() {
        let Some(mut m) = re.find_at(hay, at) else {
            return;
        };
        if m.is_empty() && Some(m.end()) == last_end {
            if at + 1 > hay.len() {
                return;
            }
            match re.find_at(hay, at + 1) {
                Some(next) => m = next,
                None => return,
            }
        }
        if each(m) {
            return;
        }
        last_end = Some(m.end());
        at = m.end();
    }
}
