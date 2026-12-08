//! How a comic's pages pair into spreads, as the book is printed: the cover
//! alone, then the pages two by two, but for those standing alone (a
//! double-page scan, a strip, a page its `ComicInfo.xml` marks as a cover or
//! a double page), after which pairing starts afresh.

use std::ops::Range;

use few_doc::STRIP_RATIO;

use super::Size;

/// The spreads of a comic: the first page of each (from 0, ascending, the
/// first 0), and the size each page was taken to be when they were paired.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Arrangement {
    firsts: Box<[u32]>,
    sizes: Box<[Size]>,
}

/// One spread: its first page, the second beside it when it has one, and its
/// size: the pages scaled to one height, their widths added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Paired {
    pub first: u32,
    pub second: Option<u32>,
    pub size: Size,
}

impl Arrangement {
    /// The pages, `sizes` each, paired as the book says (`said`: whether each
    /// page pairs with the next), else by their shapes: a page stands alone
    /// when it is the first, `alone` says so (its `ComicInfo.xml`), it is
    /// wider than tall, or taller than [`STRIP_RATIO`] times its width; any
    /// other pairs with the next, unless no page follows or the next stands
    /// alone.
    pub(crate) fn of(
        alone: &[bool],
        sizes: &[Size],
        said: Option<&[bool]>,
    ) -> Arrangement {
        let stands_alone = |p: usize| {
            let (w, h) = sizes[p];
            p == 0
                || alone[p]
                || w > h
                || u64::from(h) > u64::from(STRIP_RATIO) * u64::from(w)
        };
        let mut firsts = Vec::new();
        let mut p = 0;
        while p < sizes.len() {
            firsts.push(p as u32);
            let pairs = p + 1 < sizes.len()
                && match said {
                    Some(said) => said.get(p).copied().unwrap_or(false),
                    None => !stands_alone(p) && !stands_alone(p + 1),
                };
            p += if pairs { 2 } else { 1 };
        }
        Arrangement {
            firsts: firsts.into(),
            sizes: sizes.into(),
        }
    }

    /// How many spreads there are.
    pub(crate) fn len(&self) -> usize {
        self.firsts.len()
    }

    /// The first pages of its spreads.
    pub(crate) fn firsts(&self) -> &[u32] {
        &self.firsts
    }

    /// How many pages there are.
    pub(crate) fn pages(&self) -> u32 {
        self.sizes.len() as u32
    }

    /// The size page `page` was taken to be.
    pub(crate) fn size(&self, page: u32) -> Size {
        self.sizes[page as usize]
    }

    /// Which spread holds page `page`: the last whose first page is at or
    /// before it.
    pub(crate) fn holding(&self, page: u64) -> usize {
        self.firsts
            .partition_point(|&first| u64::from(first) <= page)
            .saturating_sub(1)
    }

    /// Spread `n` (from 0).
    pub(crate) fn spread(&self, n: usize) -> Paired {
        let first = self.firsts[n];
        let end = self.firsts.get(n + 1).copied().unwrap_or(self.pages());
        let second = (end > first + 1).then_some(first + 1);
        let size = match second {
            None => self.size(first),
            Some(second) => side_by_side(self.size(first), self.size(second)),
        };
        Paired {
            first,
            second,
            size,
        }
    }

    /// The pages whose spread `other` makes otherwise (another pairing, or
    /// another size), as the ids of the spreads they lie in here and there:
    /// `None` when none does.
    pub(crate) fn changed_from(
        &self,
        other: &Arrangement,
    ) -> Option<Range<u64>> {
        if self.pages() != other.pages() {
            return Some(0..u64::from(self.pages().max(other.pages())));
        }
        let mut changed: Option<Range<u64>> = None;
        // Both pairings walked along together, a spread at a time: linear in
        // the pages.
        let (mut here_at, mut there_at) = (0, 0);
        for page in 0..self.pages() {
            while self
                .firsts
                .get(here_at + 1)
                .is_some_and(|&first| first <= page)
            {
                here_at += 1;
            }
            while other
                .firsts
                .get(there_at + 1)
                .is_some_and(|&first| first <= page)
            {
                there_at += 1;
            }
            let (here, there) =
                (self.spread(here_at), other.spread(there_at));
            if here != there {
                let spans = [span(&here), span(&there)];
                let start = spans[0].start.min(spans[1].start);
                let end = spans[0].end.max(spans[1].end);
                changed = Some(match changed {
                    Some(seen) => seen.start.min(start)..seen.end.max(end),
                    None => start..end,
                });
            }
        }
        changed
    }
}

/// The pages a spread holds, as ids.
pub(crate) fn span(spread: &Paired) -> Range<u64> {
    let first = u64::from(spread.first);
    first..first + 1 + u64::from(spread.second.is_some())
}

/// Two pages side by side: scaled to the taller one's height, their widths
/// added.
pub(crate) fn side_by_side(a: Size, b: Size) -> Size {
    let height = a.1.max(b.1).max(1);
    let scaled = |(w, h): Size| {
        u32::try_from(u64::from(w) * u64::from(height) / u64::from(h.max(1)))
            .unwrap_or(u32::MAX)
    };
    (scaled(a).saturating_add(scaled(b)).max(1), height)
}
