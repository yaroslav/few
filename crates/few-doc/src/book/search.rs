//! Searching a book's text unit by unit, each unit read on a reading thread
//! of its own.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use regex::Regex;

use super::{
    BookReader, RULE, ReadUnit, block_id, opens_with_rule, said_block, split,
};
use crate::ids::{Anchor, BlockId};
use crate::search::{Cancel, Direction, Flow, Match, Query};

/// What a search of a book's text finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finds {
    /// All the text view shows: each unit's rule (where the book's rules are
    /// searched), and why a unit's text couldn't be read.
    Text,
    /// Only what the pages say: never a unit's rule, nor why its text
    /// couldn't be read.
    Pages,
}

/// Calls `on_hit` for each match of `q` in `reader`'s text from `from` going
/// `dir`, as the text view shows it and each unit's blocks find their matches
/// ([`ReadUnit::matches_from`]), its empty lines left out (with
/// `Finds::Pages`, its rules and failures too; its rules too where
/// [`BookReader::rules_searched`] says no): going forward, those at or after
/// `from` in order; going backward, those before it, the last first. Stops
/// when `on_hit` says so or `cancel` trips (looked at between units). The
/// unit of the match it stops at is kept, others not, so a count, which goes
/// through every match, keeps none and pushes no unit the views show out of
/// what is kept.
pub fn search<R: BookReader>(
    reader: &Arc<R>,
    q: &Query,
    (from, dir): (Anchor, Direction),
    finds: Finds,
    cancel: &Cancel,
    on_hit: &mut dyn FnMut(Match) -> Flow,
) {
    let count = reader.count();
    let Some(last) = count.checked_sub(1) else {
        return;
    };
    let (from_unit, _) = split(from.block);
    let units: Box<dyn Iterator<Item = u32> + Send> = match dir {
        Direction::Forward => Box::new(from_unit..count),
        Direction::Backward => Box::new((0..=from_unit.min(last)).rev()),
    };
    let Some(read) = read_beside(reader, units, cancel.clone()) else {
        return;
    };
    let rules = finds == Finds::Text && reader.rules_searched();
    for (u, text) in read {
        if cancel.is_cancelled() {
            return;
        }
        let rule = if rules && opens_with_rule(&**reader, u) {
            Some(reader.rule(u).unwrap_or_default())
        } else {
            None
        };
        for hit in in_unit(
            q.regex(),
            (u, rule.as_deref()),
            &*text,
            (from, dir),
            finds,
        ) {
            if on_hit(hit) == Flow::Stop {
                // Kept before the view hears of the hit (it is told once the
                // search returns), so it lands on the unit's real blocks.
                reader.layer().keep(u, text);
                return;
            }
        }
    }
}

/// What a search looks through in a unit: a line of the view's own (its rule,
/// why its text couldn't be read), or one of the unit's blocks.
enum Searched<'a> {
    Line(&'a str),
    Said(usize),
}

/// The matches of `re` in unit `u` (`text`, its rule `rule` when that is
/// searched) from `from` going `dir`, in the order found.
fn in_unit(
    re: &Regex,
    (u, rule): (u32, Option<&str>),
    text: &impl ReadUnit,
    (from, dir): (Anchor, Direction),
    finds: Finds,
) -> Vec<Match> {
    let mut blocks: Vec<(BlockId, Searched<'_>)> = Vec::new();
    if let Some(rule) = rule {
        blocks.push((block_id(u, RULE), Searched::Line(rule)));
    }
    match text.failed() {
        Some(reason) if finds == Finds::Text => {
            blocks.push((said_block(u, 0), Searched::Line(reason)));
        }
        Some(_) => {}
        // Every block, each found as its unit's matches say (a blank line or
        // a rule never).
        None => blocks.extend(
            (0..text.len()).map(|n| (said_block(u, n), Searched::Said(n))),
        ),
    }
    let mut hits = Vec::new();
    let found = |id: BlockId, start: u32, len: u32| Match {
        anchor: Anchor {
            block: id,
            offset: start,
        },
        len,
    };
    // The matches in what `searched` is from byte `at` on, as `find_iter`
    // goes.
    let matches =
        |searched: &Searched<'_>,
         at: usize,
         each: &mut dyn FnMut(u32, u32)| match searched {
            Searched::Line(line) => each_from(re, line, at, |m| {
                each(m.start() as u32, m.len() as u32);
            }),
            Searched::Said(n) => text.matches_from(*n, re, at, each),
        };
    let len = |searched: &Searched<'_>| match searched {
        Searched::Line(line) => line.len(),
        Searched::Said(n) => text.text(*n).len(),
    };
    match dir {
        Direction::Forward => {
            for (id, searched) in
                blocks.into_iter().filter(|(id, _)| *id >= from.block)
            {
                let at = if id == from.block {
                    (from.offset as usize).min(len(&searched))
                } else {
                    0
                };
                matches(&searched, at, &mut |start, n| {
                    hits.push(found(id, start, n))
                });
            }
        }
        Direction::Backward => {
            for (id, searched) in
                blocks.into_iter().rev().filter(|(id, _)| *id <= from.block)
            {
                let mut in_block: Vec<Match> = Vec::new();
                matches(&searched, 0, &mut |start, n| {
                    let m = found(id, start, n);
                    if m.anchor < from {
                        in_block.push(m);
                    }
                });
                in_block.reverse();
                hits.extend(in_block);
            }
        }
    }
    hits
}

/// Calls `each` for every match of `re` in `hay` from `at` on, as `find_iter`
/// would go on from there: an empty match right where the one before ended is
/// passed over.
pub(super) fn each_from<'h>(
    re: &Regex,
    hay: &'h str,
    mut at: usize,
    mut each: impl FnMut(regex::Match<'h>),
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
        each(m);
        last_end = Some(m.end());
        at = m.end();
    }
}

/// Reads `units` in order on a reading thread of its own (a search's thread
/// has the usual stack, and a unit may need a deep one), one unit ahead of
/// the search, keeping none; it stops once `cancel` trips or the search stops
/// listening.
fn read_beside<R: BookReader>(
    reader: &Arc<R>,
    units: Box<dyn Iterator<Item = u32> + Send>,
    cancel: Cancel,
) -> Option<Receiver<(u32, Arc<R::Read>)>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let reading = Arc::clone(reader);
    let (name, stack) = reader.reading_thread();
    std::thread::Builder::new()
        .name(name.to_owned())
        .stack_size(stack)
        .spawn(move || {
            for u in units {
                // Given up on in the middle of a unit once the search is
                // cancelled.
                let Some(text) =
                    reading.layer().read_while(&reading, u, false, &|| {
                        cancel.is_cancelled()
                    })
                else {
                    return;
                };
                if tx.send((u, text)).is_err() {
                    return;
                }
            }
        })
        .ok()?;
    Some(rx)
}
