//! A book of units read through a [`BookReader`]: its views over one reading,
//! what a place in its text is in its units and back, and what it says of
//! itself.

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;

use super::text::UnitText;
use super::{
    Book, BookReader, BookView, Freshness, OVER_NEXT_RULE, PageRect, RULE,
    ReadUnit, Unit, UnitPlace, block_id, first_place, said_block, said_index,
    split,
};
use crate::document::Document;
use crate::headings::{Heading, Headings};
use crate::ids::Anchor;
use crate::search::Match;

/// The [`Book`] of a reader's views: the views of one reading, and the file
/// it was read from.
pub struct UnitBook<R: BookReader> {
    reader: Arc<R>,
    from: Option<Arc<dyn Freshness>>,
    shows: BookView,
}

impl<R: BookReader> UnitBook<R> {
    /// The book `reader` reads, read from the file `from` stamps (none for a
    /// stream's bytes), as the view `shows`.
    #[must_use]
    pub fn new(
        reader: Arc<R>,
        from: Option<Arc<dyn Freshness>>,
        shows: BookView,
    ) -> UnitBook<R> {
        UnitBook {
            reader,
            from,
            shows,
        }
    }

    /// The unit `u` names, or the last one; `None` without units.
    fn clamped(&self, u: u32) -> Option<u32> {
        Some(u.min(self.reader.count().checked_sub(1)?))
    }

    /// Unit `u`'s first block, as an anchor.
    fn start_of(&self, u: u32) -> Anchor {
        Anchor::start(block_id(u, first_place(&*self.reader, u)))
    }
}

impl<R: BookReader> Book for UnitBook<R> {
    fn units(&self) -> u32 {
        self.reader.count()
    }

    fn unit(&self) -> Unit {
        self.reader.unit()
    }

    fn called(&self) -> &'static str {
        self.reader.called()
    }

    /// Its text always; its pages when its reader draws them, told without
    /// making their view, so it costs nothing to ask.
    fn has(&self, view: BookView) -> bool {
        match view {
            BookView::Text => true,
            BookView::Pages => R::DRAWS_PAGES,
        }
    }

    fn shows(&self) -> BookView {
        self.shows
    }

    /// A new document of the view over the same reading, sharing what was
    /// read of it.
    fn view(&self, view: BookView) -> Option<Arc<dyn Document>> {
        let reader = Arc::clone(&self.reader);
        match view {
            BookView::Pages => R::pages_view(&reader, self.from.clone()),
            BookView::Text => {
                Some(Arc::new(UnitText::over(reader, self.from.clone())))
            }
        }
    }

    /// The text view, its search leaving out each unit's rule and why a
    /// unit's text couldn't be read: what the pages say, and no more.
    fn searched(&self) -> Arc<dyn Document> {
        let text =
            UnitText::over(Arc::clone(&self.reader), self.from.clone());
        Arc::new(text.for_the_pages())
    }

    /// Where in its unit `at`'s block holds its offset
    /// ([`ReadUnit::place_of`]); the unit's top for a rule, the empty line
    /// under it, a placeholder or a unit whose text isn't kept; the next
    /// unit's top for the empty line over its rule.
    fn place_of(&self, at: Anchor) -> UnitPlace {
        let (u, k) = split(at.block);
        if k == OVER_NEXT_RULE && u.saturating_add(1) < self.reader.count() {
            return UnitPlace {
                unit: u + 1,
                y: 0.0,
            };
        }
        let Some(u) = self.clamped(u) else {
            return UnitPlace { unit: 0, y: 0.0 };
        };
        let top = UnitPlace { unit: u, y: 0.0 };
        let Some(index) = said_index(k) else {
            return top;
        };
        let Some(read) = self.reader.layer().cached(u) else {
            return top;
        };
        if index >= read.len() {
            return top;
        }
        UnitPlace {
            unit: u,
            y: read.place_of(index, at.offset),
        }
    }

    /// The first text at or below `place` in its unit
    /// ([`ReadUnit::text_at`]); none there: the next unit's first block (in
    /// the last unit, where its last line starts). A unit not read within
    /// `wait`: its first block.
    fn text_at(&self, place: UnitPlace, wait: Duration) -> Anchor {
        let Some(u) = self.clamped(place.unit) else {
            return Anchor::start(block_id(0, RULE));
        };
        let start = self.start_of(u);
        let Some(read) = self.reader.layer().soon(&self.reader, u, wait)
        else {
            return start;
        };
        let at = |(n, offset)| Anchor {
            block: said_block(u, n),
            offset,
        };
        if let Some(found) = read.text_at(place.y) {
            return at(found);
        }
        if u + 1 < self.reader.count() {
            return self.start_of(u + 1);
        }
        read.last_line().map_or(start, at)
    }

    /// The boxes [`ReadUnit::boxes`] gives for `m`; none for a rule, or a
    /// unit whose text isn't kept.
    fn boxes(&self, m: Match) -> Vec<PageRect> {
        let (u, k) = split(m.anchor.block);
        let Some(index) = said_index(k) else {
            return Vec::new();
        };
        let Some(read) = self.reader.layer().cached(u) else {
            return Vec::new();
        };
        if index >= read.len() {
            return Vec::new();
        }
        let start = m.anchor.offset;
        read.boxes(index, start, start.saturating_add(m.len))
    }

    fn has_text(&self, wait: Duration) -> Option<bool> {
        self.reader.layer().has_text(&self.reader, wait)
    }

    fn unit_shown(&self, unit: u32) -> bool {
        self.reader.layer().is_shown(unit)
    }

    fn showing(&self, units: RangeInclusive<u32>) {
        self.reader.layer().showing(units);
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        self.reader.facts()
    }

    fn title(&self) -> Option<String> {
        self.reader.title()
    }

    /// Its own contents, else the headings its units read so far show.
    fn contents(&self) -> Option<Arc<dyn Headings>> {
        Some(Arc::new(Contents::new(Arc::clone(&self.reader))))
    }

    fn widest_px(&self) -> (u32, u32) {
        self.reader.widest_px()
    }

    fn page_px(&self, unit: u32) -> (u32, u32) {
        self.reader.page_px(unit)
    }
}

/// A book's [`Headings`], the same for all its views: its own contents, else
/// the headings its units read so far show.
pub(super) struct Contents<R: BookReader> {
    reader: Arc<R>,
}

impl<R: BookReader> Contents<R> {
    /// The headings of `reader`'s book.
    pub(super) fn new(reader: Arc<R>) -> Contents<R> {
        Contents { reader }
    }
}

impl<R: BookReader> Headings for Contents<R> {
    fn list(&self) -> Arc<[Heading]> {
        match self.reader.contents() {
            Some(contents) if !contents.is_empty() => contents,
            _ => self.reader.layer().found_headings(),
        }
    }
}
