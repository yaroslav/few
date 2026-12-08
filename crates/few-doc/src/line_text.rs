//! The matches of a search in one block of a line, as the search and its
//! highlight both find them.
//!
//! A line too long to handle in one piece is cut into blocks, and a match
//! may run across a cut. Which one does is decided at the cut, from
//! [`MATCH_REACH`] of the line on either side of it, so the blocks on both
//! sides agree without reading the whole line: the block before reports the
//! match (it starts there), and the block after draws its part and looks for
//! its own matches from where it ends.

use std::ops::Range;

use regex::{Match as Found, Regex};

use crate::search::{Flow, Query};

/// How far around what they look at a search and its highlight read a
/// line's display text: 4 KiB each way. A match running across a cut
/// between two blocks of a long line is found when it starts at most this
/// far before the cut and ends at most this far after it. What shows of a
/// block is looked for from this far before it, and up to this far past.
pub const MATCH_REACH: usize = 4096;

/// Where a block stands in its line: whether the line goes on before it and
/// after it. A line too long to handle in one piece is cut into several
/// blocks; any other block is a whole line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cuts {
    /// The line goes on before the block.
    pub before: bool,
    /// The line goes on after the block.
    pub after: bool,
}

impl Cuts {
    /// Whether the block is a part of a longer line.
    #[must_use]
    pub const fn any(self) -> bool {
        self.before || self.after
    }
}

/// A stretch of a line's display text around one of its blocks, for
/// finding the block's matches ([`LineText::matches`]).
#[derive(Clone, Copy, Debug)]
pub struct LineText<'a> {
    /// The block's text, or the part of it that is looked at, with the
    /// line's text around a cut that [`cut_before`](LineText::cut_before)
    /// and [`cut_after`](LineText::cut_after) ask for. Text looked at
    /// needs [`MATCH_REACH`] more of the line after it (or all there is).
    pub text: &'a str,
    /// Where a scan may begin: `text[..lead]` is at most the one character
    /// before, telling what the first one follows. 0 when `text` starts
    /// where its line does.
    pub lead: usize,
    /// Where the block starts in `text` when its line goes on before it;
    /// `text` then holds the line from [`MATCH_REACH`] before that (or from
    /// its start), and the character before.
    pub cut_before: Option<usize>,
    /// Where the block ends in `text` when its line goes on after it; `text`
    /// then holds the line up to [`MATCH_REACH`] past that (or to its end),
    /// and the block's text from [`MATCH_REACH`] before it.
    pub cut_after: Option<usize>,
}

impl LineText<'_> {
    /// Calls `each(start, end)` (positions in `text`), in order, for the
    /// matches of `q` that reach into `shown`, until it says
    /// [`Flow::Stop`]: the one running into the block across the cut
    /// before it (it starts before the block), then the block's own, a
    /// match running across the cut after it included. An empty match is in
    /// `shown` when it lies at or past its start and before its end, or at
    /// the end of a line ending there.
    ///
    /// They are the matches a search of the whole line finds, the way the
    /// regex crate's `find_iter` goes, with two limits: a match running
    /// across a cut further than [`MATCH_REACH`] on either side is not
    /// found, and what shows more than [`MATCH_REACH`] into a block is
    /// looked for from that far before it, so where matches could overlap
    /// one another (`aa` in a run of `a` longer than that) another of them
    /// may be found there.
    pub fn matches(
        &self,
        q: &Query,
        shown: Range<usize>,
        mut each: impl FnMut(usize, usize) -> Flow,
    ) {
        let re = q.regex();
        let text = self.text;
        // The block's own matches are looked for from where the match
        // running into it ends, as a scan of the whole line goes on from it.
        let (mut entry, mut last_end) = (self.lead, None);
        if let Some(cut) = self.cut_before {
            entry = cut;
            if let Some((start, end)) =
                self.across(re, cut).filter(|m| m.1 >= cut)
            {
                (entry, last_end) = (end, Some(end));
                let shows =
                    end > cut && end > shown.start && start < shown.end;
                if shows && each(start, end) == Flow::Stop {
                    return;
                }
            }
        }
        let leaving = self
            .cut_after
            .and_then(|cut| self.across(re, cut).filter(|m| m.1 > cut));
        // Far into the block, what shows is looked for from a reach before
        // it.
        let near =
            text.floor_char_boundary(shown.start.saturating_sub(MATCH_REACH));
        let (from, last_end) = if near > entry {
            (near, None)
        } else {
            (entry, last_end)
        };
        let ends_line = self.cut_after.is_none() && shown.end >= text.len();
        let before_end = |start: usize| {
            start < shown.end || (ends_line && start == text.len())
        };
        let mut flow = Flow::Continue;
        each_from(re, text, from, last_end, |m| {
            if self.cut_after.is_some_and(|cut| m.start() >= cut)
                || !before_end(m.start())
            {
                return Flow::Stop;
            }
            match leaving {
                // From here on, the match running across the cut.
                Some((start, _)) if m.end() > start => return Flow::Stop,
                // It runs across the cut, where the block after it sees no
                // match.
                None if self.cut_after.is_some_and(|cut| m.end() > cut) => {
                    return Flow::Stop;
                }
                _ => {}
            }
            if m.start() >= shown.start || m.end() > shown.start {
                flow = each(m.start(), m.end());
            }
            flow
        });
        // The match running across the cut after the block is the block's
        // when it starts in it, after the one running in.
        if let Some((start, end)) = leaving
            && flow == Flow::Continue
            && start >= entry
            && start < shown.end
            && end > shown.start
        {
            each(start, end);
        }
    }

    /// The match running across `cut`, if one does, as both blocks there
    /// see it: of the matches found from [`MATCH_REACH`] before the cut to
    /// as far after it, the last to start before it (it may end there).
    fn across(&self, re: &Regex, cut: usize) -> Option<(usize, usize)> {
        let text = self.text;
        let from = text
            .floor_char_boundary(cut.saturating_sub(MATCH_REACH))
            .max(self.lead);
        let to = text.ceil_char_boundary(
            cut.saturating_add(MATCH_REACH).min(text.len()),
        );
        let mut last = None;
        each_from(re, &text[..to], from, None, |m| {
            if m.start() < cut {
                last = Some((m.start(), m.end()));
                Flow::Continue
            } else {
                Flow::Stop
            }
        });
        last
    }
}

/// Calls `f` for each match of `re` in `hay` from `at` on, in order, as
/// `find_iter` goes on after a match that ended at `last_end`: an empty
/// match right where the one before ended is passed over.
fn each_from<'h>(
    re: &Regex,
    hay: &'h str,
    mut at: usize,
    mut last_end: Option<usize>,
    mut f: impl FnMut(Found<'h>) -> Flow,
) {
    while at <= hay.len() {
        let Some(mut m) = re.find_at(hay, at) else {
            return;
        };
        if m.is_empty() && Some(m.end()) == last_end {
            // As `find_iter` does: look again a byte on.
            if at + 1 > hay.len() {
                return;
            }
            match re.find_at(hay, at + 1) {
                Some(next) => m = next,
                None => return,
            }
        }
        if f(m) == Flow::Stop {
            return;
        }
        last_end = Some(m.end());
        at = m.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{CaseMode, Flow, Query};
    use proptest::prelude::*;
    use proptest::sample::{Index, select};

    const PATTERNS: [&str; 18] = [
        "a+", "ab", "b", "é", "界", "a|b", "a b", "[ab]{2}", "^a", "b$",
        "a*", "\\b", "a|", "(ab)?", "^", "$", "x*", "b.?a",
    ];

    /// Every match of `pat` in `line`, as the regex crate finds them in the
    /// whole line at once.
    fn whole(line: &str, pat: &str) -> Vec<(usize, usize)> {
        let q = Query::new(pat, CaseMode::Sensitive).unwrap();
        q.regex()
            .find_iter(line)
            .map(|m| (m.start(), m.end()))
            .collect()
    }

    fn found(
        text: &LineText,
        pat: &str,
        shown: std::ops::Range<usize>,
    ) -> Vec<(usize, usize)> {
        let q = Query::new(pat, CaseMode::Sensitive).unwrap();
        let mut got = vec![];
        text.matches(&q, shown, |s, e| {
            got.push((s, e));
            Flow::Continue
        });
        got
    }

    /// Distinct char boundaries of `line` strictly inside it, picked by `at`.
    fn cuts_in(line: &str, at: &[Index]) -> Vec<usize> {
        let inner: Vec<usize> = (1..line.len())
            .filter(|&i| line.is_char_boundary(i))
            .collect();
        let mut cuts: Vec<usize> = if inner.is_empty() {
            vec![]
        } else {
            at.iter().map(|i| inner[i.index(inner.len())]).collect()
        };
        cuts.sort_unstable();
        cuts.dedup();
        cuts
    }

    /// The text a block of `line` from `start` to `end` is searched in,
    /// with `MATCH_REACH` of the line around each cut, a character more
    /// before, as a document gathers it; and where the block lies in it.
    fn around(line: &str, start: usize, end: usize) -> (LineText<'_>, usize) {
        let from = if start == 0 {
            0
        } else {
            let at =
                line.floor_char_boundary(start.saturating_sub(MATCH_REACH));
            line[..at].char_indices().next_back().map_or(0, |(i, _)| i)
        };
        let to = if end == line.len() {
            end
        } else {
            line.ceil_char_boundary(end + MATCH_REACH)
        };
        let text = LineText {
            text: &line[from..to],
            lead: line[from..]
                .chars()
                .next()
                .filter(|_| from > 0)
                .map_or(0, char::len_utf8),
            cut_before: (start > 0).then_some(start - from),
            cut_after: (end < line.len()).then_some(end - from),
        };
        (text, from)
    }

    proptest! {
        #[test]
        fn the_blocks_of_a_cut_line_find_each_of_its_matches_once(
            line in "[ab é界]{0,40}",
            at in proptest::collection::vec(any::<Index>(), 0..5),
            pat in select(PATTERNS.to_vec()),
        ) {
            let cuts = cuts_in(&line, &at);
            let bounds: Vec<usize> =
                std::iter::once(0).chain(cuts).chain([line.len()]).collect();
            let all = whole(&line, pat);
            let mut own = vec![];
            for b in bounds.windows(2) {
                let (start, end) = (b[0], b[1]);
                let (text, from) = around(&line, start, end);
                let got: Vec<(usize, usize)> =
                    found(&text, pat, start - from..end - from)
                        .into_iter()
                        .map(|(s, e)| (s + from, e + from))
                        .collect();
                // The match running into the block across its cut, then its
                // own.
                let (into, mine): (Vec<_>, Vec<_>) =
                    got.into_iter().partition(|m| m.0 < start);
                let across: Vec<_> = all
                    .iter()
                    .copied()
                    .filter(|m| m.0 < start && m.1 > start)
                    .collect();
                prop_assert_eq!(into, across, "into {}..{}", start, end);
                own.extend(mine);
            }
            prop_assert_eq!(own, all);
        }
    }

    proptest! {
        // Lines longer than twice the reach take time to make and search.
        #![proptest_config(ProptestConfig::with_cases(40))]

        #[test]
        fn what_shows_of_a_long_line_has_the_matches_the_whole_line_has_there(
            line in "[ab é界]{0,12000}",
            a in any::<Index>(), b in any::<Index>(),
            pat in select(PATTERNS.to_vec()),
        ) {
            let (a, b) = (a.index(line.len() + 1), b.index(line.len() + 1));
            let shown = a.min(b)..a.max(b);
            // A caller hands over the line only up to `MATCH_REACH` past
            // what shows.
            let to = line.ceil_char_boundary(shown.end + MATCH_REACH);
            let text = LineText {
                text: &line[..to],
                lead: 0,
                cut_before: None,
                cut_after: None,
            };
            let at_end = |m: &(usize, usize)| {
                m.0 == shown.end && shown.end == line.len()
            };
            let want: Vec<_> = whole(&line, pat)
                .into_iter()
                .filter(|m| {
                    (m.0 >= shown.start || m.1 > shown.start)
                        && (m.0 < shown.end || at_end(m))
                })
                .collect();
            prop_assert_eq!(found(&text, pat, shown.clone()), want);
        }
    }

    #[test]
    fn a_match_running_across_a_cut_is_found_within_the_reach_on_both_sides()
    {
        let reach = MATCH_REACH;
        // (bytes of the match before the cut, after it, whether it is found)
        for (before, after, found_it) in [
            (1, 1, true),
            (reach, reach, true),
            (reach + 1, 1, false),
            (1, reach + 1, false),
        ] {
            let a = "a".repeat(before + after - 2);
            let line = format!("----------x{a}y----------");
            let (cut, span) = (10 + before, (10, 10 + before + after));
            // Each block in line positions.
            let in_block = |start: usize, end: usize| {
                let (text, from) = around(&line, start, end);
                found(&text, "xa*y", start - from..end - from)
                    .into_iter()
                    .map(|(s, e)| (s + from, e + from))
                    .collect::<Vec<_>>()
            };
            let (first, second) =
                (in_block(0, cut), in_block(cut, line.len()));
            if found_it {
                assert_eq!(first, [span], "{before} {after}");
                // The second block draws its part of it.
                assert_eq!(second, [span], "{before} {after}");
            } else {
                assert_eq!(first, [], "{before} {after}");
                assert_eq!(second, [], "{before} {after}");
            }
        }
    }
}
