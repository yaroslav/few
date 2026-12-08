//! A book's text as a document: unit by unit, a rule naming the unit with an
//! empty line either side, then what it says, each block one that few's
//! layout wraps.

use std::ops::Range;
use std::sync::Arc;

use ratatui_core::style::{Modifier, Style};

use super::facet::{Contents, UnitBook};
use super::rendered::UnitRendered;
use super::search::{self, Finds};
use super::{
    Book, BookReader, BookView, Freshness, OVER_NEXT_RULE, RULE, ReadUnit,
    SAID, UNDER_RULE, block_id, first_place, opens_with_rule, split,
};
use crate::background::{Background, Notify, Progress};
use crate::block::Block;
use crate::document::{Document, Refresh};
use crate::headings::Headings;
use crate::ids::{Anchor, BlockId, LineNumber};
use crate::rendered::Rendered;
use crate::search::{Cancel, Direction, Flow, Match, Query};
use crate::styled::StyledLine;

/// What a unit not read yet shows in place of what it says.
const PLACEHOLDER: &str = "…";

/// A book's text, unit by unit: block `(unit << 32) | k` is unit `unit`'s
/// `k`-th, `k = 0` its rule (as [`BookReader::rule`] says it, dim), `k = 1`
/// an empty line, then what it says from `k = 2`, then, unless it is the last
/// unit or says nothing, an empty line over the next unit's rule (`k =
/// u32::MAX`, whatever the unit says, so it keeps its place as the unit's
/// text comes). A unit with no rule (a book's front) starts with what it
/// says, and no empty line comes over it. A unit not read yet shows a
/// placeholder in place of what it says (a dim `…`) and is read beside the
/// viewer; when it comes, the view is told ([`Progress::Remade`]). Units are
/// numbered as lines are, at their rules, from [`BookReader::numbered_from`]
/// on; those before it go with its line.
///
/// The empty lines show nothing, are never found, and lead to their rule's
/// unit: its top on the pages.
pub struct UnitText<R: BookReader> {
    reader: Arc<R>,
    from: Option<Arc<dyn Freshness>>,
    /// What its search finds: all it shows, or (searched for the pages) what
    /// the pages say.
    finds: Finds,
}

impl<R: BookReader> UnitText<R> {
    /// The text of `reader`, read from no file it could look at again (a
    /// stream's bytes): it never changes.
    #[must_use]
    pub fn new(reader: Arc<R>) -> UnitText<R> {
        UnitText::over(reader, None)
    }

    /// The text of `reader`, read from the file `from` stamps (none for a
    /// stream's bytes).
    #[must_use]
    pub fn over(
        reader: Arc<R>,
        from: Option<Arc<dyn Freshness>>,
    ) -> UnitText<R> {
        UnitText {
            reader,
            from,
            finds: Finds::Text,
        }
    }

    /// This text as a search of the pages goes through it: a unit's rule, and
    /// why a unit's text couldn't be read, are on no page, so its search
    /// never finds them.
    #[must_use]
    pub fn for_the_pages(self) -> UnitText<R> {
        UnitText {
            finds: Finds::Pages,
            ..self
        }
    }

    fn count(&self) -> u32 {
        self.reader.count()
    }

    /// Unit `u`'s blocks as the view has them now: its rule and the empty
    /// line under it (when it opens with a rule), what it says once its text
    /// came (else the placeholder), and the empty line over the next unit's
    /// rule where there is one.
    fn shape(&self, u: u32) -> Shape {
        let said =
            self.reader.layer().blocks(u).map_or(1, |blocks| blocks - 1);
        let ruled = opens_with_rule(&*self.reader, u);
        Shape {
            start: if ruled { RULE } else { SAID },
            // A unit with no rule shows an empty line at least.
            end: SAID.saturating_add(if ruled { said } else { said.max(1) }),
            over: said > 0
                && u + 1 < self.count()
                && opens_with_rule(&*self.reader, u + 1),
        }
    }

    /// Unit `u`'s first block.
    fn first_of(&self, u: u32) -> BlockId {
        block_id(u, first_place(&*self.reader, u))
    }

    /// Unit `u`'s last block.
    fn last_of(&self, u: u32) -> BlockId {
        block_id(u, self.shape(u).last())
    }
}

/// A unit's blocks in the text view.
struct Shape {
    /// The place of its first block: its rule, or what it says when it opens
    /// with none.
    start: u32,
    /// The place past the last block of what it says.
    end: u32,
    /// Whether the empty line over the next unit's rule ends it: between a
    /// unit that says something and the unit after it, when that opens with a
    /// rule.
    over: bool,
}

impl Shape {
    /// The place of its last block.
    fn last(&self) -> u32 {
        if self.over {
            OVER_NEXT_RULE
        } else {
            self.end - 1
        }
    }

    /// The place of the block holding place `k`: `k` itself, or, past what
    /// the unit says, the last block of what it says (before its first, its
    /// first).
    fn holding(&self, k: u32) -> u32 {
        if k == OVER_NEXT_RULE && self.over {
            k
        } else {
            k.clamp(self.start, self.end - 1)
        }
    }

    /// How many blocks come before the one holding place `k`.
    fn before(&self, k: u32) -> u32 {
        match self.holding(k) {
            OVER_NEXT_RULE => self.end - self.start,
            at => at - self.start,
        }
    }

    /// How many blocks it has.
    fn len(&self) -> u32 {
        self.end - self.start + u32::from(self.over)
    }

    /// The place of its block `n` (from 0), past its last its last.
    fn nth(&self, n: u32) -> u32 {
        match self.start.checked_add(n) {
            Some(at) if at < self.end => at,
            _ => self.last(),
        }
    }
}

/// `text` as one line in `style`.
fn line(text: &str, style: Style) -> Arc<Block> {
    let mut line = StyledLine::default();
    line.push(text, style);
    Arc::new(Block::Line(line))
}

/// An empty line.
fn empty() -> Arc<Block> {
    Arc::new(Block::Line(StyledLine::default()))
}

fn dim() -> Style {
    Style::new().add_modifier(Modifier::DIM)
}

impl<R: BookReader> Document for UnitText<R> {
    fn first(&self) -> Option<BlockId> {
        (self.count() > 0).then(|| self.first_of(0))
    }

    fn last(&self) -> Option<BlockId> {
        let last = self.count().checked_sub(1)?;
        Some(self.last_of(last))
    }

    fn next(&self, id: BlockId) -> Option<BlockId> {
        let (u, k) = split(id);
        if u >= self.count() {
            return None;
        }
        let shape = self.shape(u);
        if k < shape.end - 1 {
            return Some(block_id(u, (k + 1).max(shape.start)));
        }
        if shape.over && k != OVER_NEXT_RULE {
            return Some(block_id(u, OVER_NEXT_RULE));
        }
        (u + 1 < self.count()).then(|| self.first_of(u + 1))
    }

    fn prev(&self, id: BlockId) -> Option<BlockId> {
        let (u, k) = split(id);
        if u >= self.count() {
            return self.last();
        }
        if k > first_place(&*self.reader, u) {
            return Some(block_id(u, (k - 1).min(self.shape(u).end - 1)));
        }
        Some(self.last_of(u.checked_sub(1)?))
    }

    /// A rule, an empty line by it, what a unit says, or the placeholder of a
    /// unit not read yet (asked for then, and told when it comes); a unit
    /// whose text couldn't be read says why.
    fn block(&self, id: BlockId) -> Arc<Block> {
        let (u, k) = split(id);
        if u >= self.count() {
            return empty();
        }
        match k {
            RULE => {
                return match self.reader.rule(u) {
                    Some(rule) => line(&rule, dim()),
                    None => empty(),
                };
            }
            UNDER_RULE | OVER_NEXT_RULE => return empty(),
            _ => {}
        }
        let n = (k - SAID) as usize;
        let layer = self.reader.layer();
        let Some(read) = layer.shown(u) else {
            // Asked for, unless it came and the viewer has yet to take that
            // in.
            if !layer.was_told(u) {
                layer.hand_out(u);
            }
            return line(PLACEHOLDER, dim());
        };
        match read.failed() {
            Some(reason) if n == 0 => line(reason, dim()),
            Some(_) => empty(),
            None if n < read.len() => read.block(n),
            None => empty(),
        }
    }

    /// In the unit whose share of the book holds fraction `f`, the block
    /// whose part of that share holds it (see
    /// [`fraction`](Document::fraction)); the unit's first block while its
    /// text isn't shown.
    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let count = self.count();
        count.checked_sub(1)?;
        let u = self.reader.weights().unit_at(f, count);
        if self.reader.layer().blocks(u).is_none() {
            return Some(self.first_of(u));
        }
        let shape = self.shape(u);
        let (before, weight, total) = self.reader.weights().span(u, count);
        let within = if weight > 0.0 {
            (f * total - before) / weight
        } else {
            0.0
        };
        let last = shape.len() - 1;
        let n = (within * f64::from(shape.len())).floor();
        Some(block_id(u, shape.nth(n.clamp(0.0, f64::from(last)) as u32)))
    }

    /// The shares of the units before the block's, and its part of its own
    /// unit's share: each of a unit's blocks an even part, whatever it holds.
    fn fraction(&self, id: BlockId) -> f64 {
        let count = self.count();
        let (u, k) = split(id);
        if u >= count {
            return 1.0;
        }
        let shape = self.shape(u);
        let (before, weight, total) = self.reader.weights().span(u, count);
        let share =
            weight * f64::from(shape.before(k) + 1) / f64::from(shape.len());
        (before + share) / total
    }

    /// A numbered unit's number, at its rule; the empty lines by it and what
    /// it says go on its line.
    fn line_number(&self, id: BlockId) -> LineNumber {
        let first = self.reader.numbered_from();
        match split(id) {
            (u, RULE) if u < self.count() && u >= first => {
                LineNumber::Known(u64::from(u - first) + 1)
            }
            _ => LineNumber::NotApplicable,
        }
    }

    /// Its unit's number, the first numbered unit's for a unit before it.
    fn line_holding(&self, id: BlockId) -> LineNumber {
        let (u, _) = split(id);
        let first = self.reader.numbered_from();
        let numbered = u.max(first);
        if u < self.count() && numbered < self.count() {
            LineNumber::Known(u64::from(numbered - first) + 1)
        } else {
            LineNumber::NotApplicable
        }
    }

    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let u = u32::try_from(line.checked_sub(1)?).ok()?;
        let u = u.checked_add(self.reader.numbered_from())?;
        (u < self.count()).then(|| block_id(u, RULE))
    }

    fn total_lines(&self) -> Option<u64> {
        Some(u64::from(
            self.count().saturating_sub(self.reader.numbered_from()),
        ))
    }

    fn len_bytes(&self) -> u64 {
        self.reader.len_bytes()
    }

    fn is_complete(&self) -> bool {
        true
    }

    /// As the file it was read from says: never [`Grew`](Refresh::Grew) for a
    /// book held whole.
    fn refresh(&self) -> Refresh {
        self.from
            .as_ref()
            .map_or(Refresh::Unchanged, |from| from.refresh())
    }

    /// Nothing: a unit whose text couldn't be read says why in its place.
    fn take_error(&self) -> Option<String> {
        None
    }

    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        let (u, k) = split(id);
        (u < self.count()).then(|| block_id(u, self.shape(u).holding(k)))
    }

    /// Unit by unit from `from`'s unit, each unit's text read on a reading
    /// thread (kept only where something is found, for the view to land on),
    /// its rule and what it says searched as they show; the empty lines by a
    /// rule never are.
    fn search(
        &self,
        q: &Query,
        from: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        search::search(
            &self.reader,
            q,
            (from, dir),
            self.finds,
            cancel,
            on_hit,
        );
    }

    /// The worker that reads the units the view shows, newest first, then
    /// looks for whether the book has text; it tells [`Progress::Remade`] for
    /// each unit shown before its text came.
    fn start_background(&self, notify: Notify) -> Option<Background> {
        let reader = Arc::clone(&self.reader);
        let waking = Arc::clone(&self.reader);
        let (name, stack) = self.reader.reading_thread();
        let worker = Background::spawn_with_stack(name, stack, move |stop| {
            notify(Progress::Started);
            reader.layer().work(&reader, stop, &notify);
        })
        .ok()?;
        Some(worker.waking(move || waking.layer().wake()))
    }

    fn book(&self) -> Option<Arc<dyn Book>> {
        Some(Arc::new(UnitBook::new(
            Arc::clone(&self.reader),
            self.from.clone(),
            BookView::Text,
        )))
    }

    /// Its own contents, else the headings its units read so far show: in
    /// their units, as its pages view has them.
    fn headings(&self) -> Option<Arc<dyn Headings>> {
        Some(Arc::new(Contents::new(Arc::clone(&self.reader))))
    }

    fn title(&self) -> Option<String> {
        self.reader.title()
    }

    /// What it says is reflowed text.
    fn wraps_at_words(&self) -> bool {
        true
    }

    /// The units of `blocks` show their text from now on: until the viewer
    /// takes in that they came, they show as they did, so what it laid out of
    /// them holds.
    fn take_remade(&self, blocks: Range<u64>) {
        let (first, _) = split(BlockId(blocks.start));
        let (last, k) = split(BlockId(blocks.end));
        // Up to the unit `end` starts, unless it starts there.
        let end = if k == 0 { last } else { last.saturating_add(1) };
        for u in first..end {
            self.reader.layer().take_remade(u);
        }
    }

    /// The state of its units' pictures and tables, when they hold any.
    fn rendered(&self) -> Option<Arc<dyn Rendered>> {
        self.reader.rendered_units().then(|| {
            let rendered: Arc<dyn Rendered> =
                Arc::new(UnitRendered::new(Arc::clone(&self.reader)));
            rendered
        })
    }
}
