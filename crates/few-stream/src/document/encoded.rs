//! A [`Document`] of text in another encoding than UTF-8 over a byte store:
//! [`EncodedStreamDocument`], [`StreamDocument`]'s twin for text whose lines
//! end, and are cut, as its [`EncodedLines`] say. It shares its cache, its
//! states and its highlighter's bookkeeping with [`StreamDocument`]; what
//! finds its blocks and counts its lines is its own, so text in UTF-8 never
//! runs this code.
//!
//! [`StreamDocument`]: crate::StreamDocument

use std::any::Any;
use std::io;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use few_doc::{
    Anchor, Background, Block, BlockId, Cancel, Cuts, Direction, Document,
    Flow, Headings, LineNumber, Match, Notify, Progress, Query, Refresh,
    StyledLine, Styler, catch_panic, spend_styling,
};
use ratatui_core::style::{Modifier, Style};

use super::{
    Basis, BlockCache, Cursor, Found, HIGHLIGHT_CAP, HIGHLIGHTER_BUDGET,
    INLINE_INDEX_MAX, KEPT_MEMORY, REPLAY_KEEP, REPORT_EVERY, Running,
    STYLE_PIECE, Shared, Start, Walking, io_reason, known, panic_message,
    plain, publish,
};
use crate::index::LineIndex;
use crate::index::encoded::EncodedLineIndex;
use crate::lines::EncodedLines;
use crate::segment::encoded::{EncodedSegmenter, Upto};
use crate::segment::{BlockRange, Segmenter};
use crate::states::StateIndex;
use crate::store::{ByteStore, ReadRange};
use crate::sync::lock;

/// A [`Document`] of text in another encoding than UTF-8, read straight from
/// a [`ByteStore`], so a file of any size opens at once: an
/// [`EncodedSegmenter`] finds the blocks, `S` styles each on demand, styled
/// blocks are cached, and line numbers come from an [`EncodedLineIndex`]
/// counted in the background.
///
/// When `S` carries state from line to line (it has a
/// [`CHECKPOINT_STRIDE`](Styler::CHECKPOINT_STRIDE)), each block is styled
/// with the state the blocks before it leave: reading on from a styled block
/// continues from the state after it, and any other block replays from the
/// nearest checkpoint [`start_styling`](Document::start_styling) kept
/// before it (or from the start), caching the blocks just before it on the
/// way. A block further than a stride past what is known, with no styled run
/// of blocks leading to it, is styled from the initial state: a guess, styled
/// again once a highlighter gets there. While a highlighter runs, the blocks
/// read on from a guess carry it on; otherwise each guess stands alone. The
/// highlighter keeps the first blocks it styles (up to a budget), so a small
/// file is read from the cache once it is done. It walks only the first
/// [`HIGHLIGHT_CAP`] bytes; past them each block is styled on its own, from
/// the initial state, and that is final. Once the calling thread's
/// styling budget is spent ([`style_within`](few_doc::style_within)), a
/// block not styled yet comes out plain and is kept nowhere.
///
/// Lines end as its [`EncodedLines`] say. This is the slow path: text in
/// UTF-8, or read as its bytes, is a
/// [`StreamDocument`](crate::StreamDocument), which finds LF bytes and cuts
/// long lines at multiples of the segment size without reading.
pub struct EncodedStreamDocument<S: Styler> {
    store: Arc<dyn ByteStore>,
    segmenter: EncodedSegmenter,
    index: Arc<EncodedLineIndex>,
    shared: Arc<Shared<S>>,
    /// Why styling failed on the caller's thread, until it is taken.
    failure: Mutex<Option<String>>,
    error: Mutex<Option<String>>,
    /// Store length as of construction or the last `refresh`; some stores
    /// (e.g. `MemStore`) report a new length before `refresh` is called.
    seen_len: AtomicU64,
    /// How much a highlighter keeps as it walks, and how often it reports.
    walking: Walking,
    /// Its headings, when the format that opened it finds some in its text.
    headings: Option<Arc<dyn Headings>>,
}

impl<S: Styler> EncodedStreamDocument<S> {
    /// The styler carries nothing from line to line: no states are kept,
    /// and styling a block never looks at the blocks before it.
    const STATELESS: bool = S::CHECKPOINT_STRIDE.is_none();

    /// A document over `store` whose lines end as `ends` says (text in
    /// another encoding than UTF-8, which `styler` reads), with the default
    /// segment size and nothing counted yet.
    #[must_use]
    pub fn new(
        store: Arc<dyn ByteStore>,
        styler: S,
        ends: EncodedLines,
    ) -> Self {
        EncodedStreamDocument {
            seen_len: AtomicU64::new(store.len()),
            store,
            segmenter: EncodedSegmenter::new(Segmenter::DEFAULT_SEG, ends),
            index: Arc::new(EncodedLineIndex::new(LineIndex::STRIDE, ends)),
            shared: Arc::new(Shared {
                states: Mutex::new(StateIndex::new(
                    S::CHECKPOINT_STRIDE.unwrap_or(u64::MAX),
                )),
                styler,
                cache: Mutex::new(BlockCache::new()),
                failed: AtomicBool::new(false),
                running: AtomicUsize::new(0),
                cursor: Mutex::new(None),
            }),
            failure: Mutex::new(None),
            error: Mutex::new(None),
            walking: Walking {
                budget: HIGHLIGHTER_BUDGET,
                report_every: REPORT_EVERY,
                cap: HIGHLIGHT_CAP,
            },
            headings: None,
        }
    }

    /// This document with `headings`, what [`Document::headings`] gives:
    /// headings a format finds in its text (a manual page's sections). They
    /// are told when the text is read anew ([`Headings::read_anew`]).
    #[must_use]
    pub fn with_headings(mut self, headings: Arc<dyn Headings>) -> Self {
        self.headings = Some(headings);
        self
    }

    /// Lets a highlighter style and keep only `blocks` blocks as it walks
    /// ([`HIGHLIGHTER_BUDGET`] unless changed); with 0 it only carries the
    /// state on, and every block is styled when it is read (benches and tests
    /// of reading use that).
    #[must_use]
    pub fn with_highlighter_budget(mut self, blocks: usize) -> Self {
        self.walking.budget = blocks;
        self
    }

    /// Lets a highlighter report how far it got at most once per `every`
    /// (30 ms unless changed), besides its first and last report; with zero
    /// it reports every checkpoint (tests that follow each report use that).
    #[must_use]
    pub fn with_report_interval(mut self, every: Duration) -> Self {
        self.walking.report_every = every;
        self
    }

    /// Lets a highlighter walk only up to `bytes` into the document
    /// ([`HIGHLIGHT_CAP`] unless changed); tests use a small cap.
    #[must_use]
    pub fn with_highlight_cap(mut self, bytes: u64) -> Self {
        self.walking.cap = bytes;
        self
    }

    /// Replaces the segmenter with one of a different segment size; tests use
    /// tiny ones.
    #[must_use]
    pub fn with_segmenter(mut self, g: EncodedSegmenter) -> Self {
        self.segmenter = g;
        self
    }

    fn record(&self, e: &io::Error) {
        *lock(&self.error) = Some(io_reason(e));
    }

    /// Unwraps an I/O result, recording the error and yielding `None` on
    /// failure.
    fn ok<T>(&self, r: io::Result<T>) -> Option<T> {
        r.map_err(|e| self.record(&e)).ok()
    }

    /// The next (`Forward`) or previous block; `None` at an edge or on a
    /// recorded error.
    #[inline]
    pub(crate) fn step(
        &self,
        id: BlockId,
        dir: Direction,
    ) -> Option<BlockId> {
        let store = &*self.store;
        let found = match dir {
            Direction::Forward => self.segmenter.next(store, id.0),
            Direction::Backward => self.segmenter.prev(store, id.0),
        };
        self.ok(found)?.map(BlockId)
    }

    /// Clears `out` and fills it with block `id`'s content bytes (its line
    /// terminator excluded); where the block stands in its line.
    fn read_content(&self, id: u64, out: &mut Vec<u8>) -> io::Result<Cuts> {
        let range = self.segmenter.range(&*self.store, id)?;
        self.store.read_range(range.start..range.content_end, out)?;
        self.cuts(&range)
    }

    /// Where the block `range` stands in its line.
    fn cuts(&self, range: &BlockRange) -> io::Result<Cuts> {
        Ok(Cuts {
            before: self.goes_on_before(range.start)?,
            after: range.content_end == range.end
                && range.end < self.store.len(),
        })
    }

    /// Whether a block starting at `at` goes on a line from before it.
    fn goes_on_before(&self, at: u64) -> io::Result<bool> {
        Ok(at > 0 && !self.segmenter.is_line_start(&*self.store, at)?)
    }

    /// Where block `id` starts and its content bytes; `None` when there is no
    /// such block or it can't be read (the error is recorded).
    fn text_of(&self, id: u64) -> Option<(u64, Vec<u8>)> {
        if id >= self.store.len() {
            return None;
        }
        let mut bytes = Vec::new();
        self.ok(self.read_content(id, &mut bytes))?;
        Some((id, bytes))
    }

    /// Block `id`'s display text into `text` (`bytes` is scratch), and
    /// whether its line goes on before and after it; `None` when there is no
    /// such block or it can't be read (the error is recorded).
    #[inline]
    pub(crate) fn display_text(
        &self,
        id: BlockId,
        bytes: &mut Vec<u8>,
        text: &mut String,
    ) -> Option<Cuts> {
        if id.0 >= self.store.len() {
            return None;
        }
        let range = self.ok(self.segmenter.range(&*self.store, id.0))?;
        // The unit before tells whether a line starts here: one read for
        // both.
        let ends = self.segmenter.ends();
        let from = range.start.saturating_sub(ends.unit());
        self.ok(self.store.read_range(from..range.content_end, bytes))?;
        let unit_before = bytes
            .get(..(range.start - from) as usize)
            .unwrap_or_default();
        let before = range.start > 0 && !ends.ends_line(unit_before);
        text.clear();
        let content = bytes
            .get((range.start - from) as usize..)
            .unwrap_or_default();
        self.shared.styler.plain_text(content, text);
        Some(Cuts {
            before,
            after: range.content_end == range.end
                && range.end < self.store.len(),
        })
    }

    /// Block `id` styled from the styler's initial state.
    fn style_alone(&self, id: u64) -> io::Result<Block> {
        let mut bytes = Vec::new();
        let cuts = self.read_content(id, &mut bytes)?;
        let styler = &self.shared.styler;
        let mut line = StyledLine::default();
        styler.style(&bytes, &mut styler.initial(), &mut line);
        line.set_cuts(cuts);
        Ok(Block::Line(line))
    }

    /// Block `id` styled from the state the blocks before it leave, what that
    /// state was, and the states' generation it was found in. After a panic
    /// in the styler, plain text.
    fn style_in_context(&self, id: u64) -> io::Result<(Block, Basis, u64)> {
        let styler = &self.shared.styler;
        if self.shared.has_failed() {
            let generation = lock(&self.shared.states).generation();
            let mut bytes = Vec::new();
            let cuts = self.read_content(id, &mut bytes)?;
            return Ok((
                plain(styler, &bytes, cuts),
                Basis::Plain,
                generation,
            ));
        }
        // The generation is found before any byte is read, so a `refresh`
        // that forgets states after it makes what is styled here stale.
        let start = self.state_before(id);
        let generation = start.generation;
        let range = self.segmenter.range(&*self.store, id)?;
        let mut bytes = Vec::new();
        self.store
            .read_range(range.start..range.content_end, &mut bytes)?;
        let cuts = self.cuts(&range)?;
        // A replay: the blocks from `from` up to `id`. The last of them that
        // are not cached exactly yet are styled on the way, and kept; they
        // are counted first, so no list of every block passed is made.
        let from = start.from;
        let mut before = Vec::new();
        self.store.read_range(from..id, &mut before)?;
        let from_goes_on =
            from < id && self.segmenter.goes_on_at(&*self.store, from)?;
        let blocks = || {
            self.segmenter
                .blocks_in(from, from_goes_on, &before, Upto::Block)
        };
        let passed = blocks().count();
        let keep_from = passed.saturating_sub(REPLAY_KEEP);
        // Whether the line of the block replayed goes on before it.
        let mut open = keep_from < passed && self.goes_on_before(from)?;
        let mut kept = Vec::new();
        let mut line = StyledLine::default();
        // A panic is caught here and reported as the document's failure;
        // whoever handles panics for the whole thread can tell
        // (`panic_is_caught`) and leave it alone.
        let styled = catch_panic(|| {
            let mut state = start.state;
            for (i, block) in blocks().enumerate() {
                let content = &before[(block.start - from) as usize
                    ..(block.content_end - from) as usize];
                let goes_on = block.content_end == block.end;
                if i >= keep_from
                    && !lock(&self.shared.cache).holds_exact(block.start)
                {
                    let mut out = StyledLine::default();
                    styler.style(content, &mut state, &mut out);
                    out.set_cuts(Cuts {
                        before: open,
                        after: goes_on,
                    });
                    kept.push((block.start, Arc::new(Block::Line(out))));
                } else {
                    styler.advance(content, &mut state);
                }
                open = goes_on;
            }
            styler.style(&bytes, &mut state, &mut line);
            line.set_cuts(cuts);
            state
        });
        match styled {
            Ok(state) => {
                let cursor = Cursor {
                    end: range.end,
                    state,
                    exact: start.exact,
                    generation,
                };
                self.shared.keep_replay(kept, cursor);
                let basis = if start.exact {
                    Basis::Exact
                } else {
                    Basis::Guess
                };
                Ok((Block::Line(line), basis, generation))
            }
            Err(panic) => Ok((
                self.failed(&*panic, &bytes, cuts),
                Basis::Plain,
                generation,
            )),
        }
    }

    /// Block `id` past the highlighting cap: styled from the styler's initial
    /// state on its own, since no highlighter carries the state that far,
    /// with the states' generation read before its bytes. After a panic in
    /// the styler, plain text.
    fn style_alone_past_cap(
        &self,
        id: u64,
    ) -> io::Result<(Block, Basis, u64)> {
        let generation = lock(&self.shared.states).generation();
        let mut bytes = Vec::new();
        let cuts = self.read_content(id, &mut bytes)?;
        let styler = &self.shared.styler;
        if self.shared.has_failed() {
            return Ok((
                plain(styler, &bytes, cuts),
                Basis::Plain,
                generation,
            ));
        }
        let styled = catch_panic(|| {
            let mut line = StyledLine::default();
            styler.style(&bytes, &mut styler.initial(), &mut line);
            line.set_cuts(cuts);
            line
        });
        match styled {
            Ok(line) => Ok((Block::Line(line), Basis::Alone, generation)),
            Err(panic) => Ok((
                self.failed(&*panic, &bytes, cuts),
                Basis::Plain,
                generation,
            )),
        }
    }

    /// Block `id` styled as a styler that carries state styles it: alone past
    /// the highlighting cap, else in context.
    fn style_stateful(&self, id: u64) -> io::Result<(Block, Basis, u64)> {
        if id >= self.walking.cap {
            self.style_alone_past_cap(id)
        } else {
            self.style_in_context(id)
        }
    }

    /// The styler panicked on the caller's thread while styling a block of
    /// `bytes` (standing in its line as `cuts` says): styling fails for good
    /// (the first failure is kept for `take_styling_failure`), and the block
    /// shows as plain text.
    fn failed(
        &self,
        panic: &(dyn Any + Send),
        bytes: &[u8],
        cuts: Cuts,
    ) -> Block {
        *lock(&self.shared.cursor) = None;
        if self.shared.fail() {
            *lock(&self.failure) = Some(format!(
                "Highlighting failed: {}",
                panic_message(panic)
            ));
        }
        plain(&self.shared.styler, bytes, cuts)
    }

    /// Block `id` while this thread's styling budget is spent: the guess
    /// cached for it, if any, else its plain text; nothing is kept.
    fn unstyled(&self, id: u64) -> Arc<Block> {
        if let Some(guess) = lock(&self.shared.cache).blocks.peek(&id) {
            return Arc::clone(guess);
        }
        let mut bytes = Vec::new();
        match self.read_content(id, &mut bytes) {
            Ok(cuts) => Arc::new(plain(&self.shared.styler, &bytes, cuts)),
            Err(e) => self.unreadable(&e),
        }
    }

    /// The line shown for a block that can't be read, reversed; the error is
    /// recorded.
    fn unreadable(&self, e: &io::Error) -> Arc<Block> {
        self.record(e);
        let mut line = StyledLine::default();
        line.push(
            &format!("Can't read: {}", io_reason(e)),
            Style::new().add_modifier(Modifier::REVERSED),
        );
        Arc::new(Block::Line(line))
    }

    /// Block `id` from the cache, unless it is a guess that the block styled
    /// last leads to exactly: then it is styled again, exactly.
    fn cached(&self, id: u64) -> Option<Arc<Block>> {
        let (block, guess) = {
            let mut cache = lock(&self.shared.cache);
            let block = Arc::clone(cache.blocks.get(&id)?);
            (block, cache.speculative.contains(&id))
        };
        let run_leads_here = || {
            lock(&self.shared.cursor)
                .as_ref()
                .is_some_and(|c| c.exact && c.end == id)
        };
        (!(guess && run_leads_here())).then_some(block)
    }

    /// Where styling block `id` starts from, with the state there and whether
    /// it is exact: right at `id` after the block styled last, if `id`
    /// follows it; else the nearest checkpoint before `id`, or byte 0, when
    /// that is near enough to replay from; else `id` itself, from the initial
    /// state, a guess. With the states' generation as it was first looked at.
    fn state_before(&self, id: u64) -> Start<S::State> {
        let (upto, generation) = {
            let states = lock(&self.shared.states);
            (states.upto(), states.generation())
        };
        // A guessed run is carried on only while a highlighter runs, which
        // may still reach and correct it, and not into blocks whose real
        // state is known; no run is carried on past a `refresh` that forgot
        // states.
        let highlighting = self.shared.running.load(Ordering::Acquire) > 0;
        let follows = |c: &mut Cursor<S::State>| {
            c.generation == generation
                && c.end == id
                && (c.exact || (highlighting && id >= upto))
        };
        if let Some(cursor) = lock(&self.shared.cursor).take_if(follows) {
            return Start {
                from: id,
                state: cursor.state,
                exact: cursor.exact,
                generation,
            };
        }
        // What a replay starts from, with how far the states are known and
        // their generation as they are now: a `refresh` may have come
        // between.
        let (checkpoint, stride, upto, generation) = {
            let states = lock(&self.shared.states);
            let checkpoint = states.checkpoint_at_or_before(id);
            (
                checkpoint,
                states.stride(),
                states.upto(),
                states.generation(),
            )
        };
        let initial = || self.shared.styler.initial();
        let (at, state) = checkpoint.unwrap_or_else(|| (0, initial()));
        // A replay from any checkpoint is exact; it is short enough when the
        // states are known past `id` (the nearest checkpoint is then at most
        // a stride and a block back), or when the checkpoint is at most a
        // stride back, as for lines just added to a file being followed.
        if id < upto || id - at <= stride {
            Start {
                from: at,
                state,
                exact: true,
                generation,
            }
        } else {
            Start {
                from: id,
                state: initial(),
                exact: false,
                generation,
            }
        }
    }

    /// Whether the first `len` bytes end with a line end (false when they
    /// can't be read).
    fn ended_a_line(&self, len: u64) -> bool {
        let ends = self.segmenter.ends();
        let unit = ends.unit();
        let mut last = Vec::new();
        len >= unit
            && len.is_multiple_of(unit)
            && self.store.read_range(len - unit..len, &mut last).is_ok()
            && ends.ends_line(&last)
    }

    /// Forgets the styler's states past `from`, whose bytes may have changed,
    /// moving on the states' generation, so what is being styled from before
    /// is not kept. The cursor stays usable only if it was current until now
    /// and ends by `from`; one from an older generation is never revived.
    fn forget_states_after(&self, from: u64) {
        if Self::STATELESS {
            return;
        }
        let mut states = lock(&self.shared.states);
        let was = states.generation();
        states.truncate(from);
        let now = states.generation();
        let mut cursor = lock(&self.shared.cursor);
        match cursor.as_mut() {
            Some(c) if c.generation == was && c.end <= from => {
                c.generation = now
            }
            _ => *cursor = None,
        }
    }

    /// Whether a cached block starting before byte `upto` was styled from a
    /// guessed state, because the highlighter had not got that far; it is
    /// styled again once it has.
    ///
    /// Only the guesses still cached count: one handed out while the
    /// highlighter passed it, or pushed out of the cache since, does not. So
    /// a viewer redraws what it shows on every [`Progress::Styled`] that
    /// covers it, whatever this says.
    #[must_use]
    pub fn has_speculative_before(&self, upto: u64) -> bool {
        lock(&self.shared.cache)
            .speculative
            .range(..upto)
            .next()
            .is_some()
    }
}

/// Walks the document from the last checkpoint (or where the last walk ended)
/// to its end, or to the first block start at or past the cap, keeping
/// checkpoints of the styler's state and reporting how far it got to
/// `notify`, and styling and caching blocks on the way, as `walking` says.
/// Returns the last report, for the caller to send: how far the states are
/// known when the walk ends or stops short, or [`Progress::Failed`] for a
/// read error or a panic in the styler; nothing when cancelled or when
/// styling failed on another thread.
fn highlight<S: Styler>(
    shared: &Shared<S>,
    store: &dyn ByteStore,
    segmenter: EncodedSegmenter,
    cancel: &AtomicBool,
    notify: &Notify,
    walking: Walking,
) -> Option<Progress> {
    let walked = catch_panic(|| {
        walk(shared, store, segmenter, cancel, notify, walking)
    });
    match walked {
        Ok(Ok(last)) => last,
        Ok(Err(e)) => Some(Progress::Failed(format!(
            "Highlighting stopped: {}",
            io_reason(&e)
        ))),
        Err(panic) => shared.fail().then(|| {
            Progress::Failed(format!(
                "Highlighting failed: {}",
                panic_message(&*panic)
            ))
        }),
    }
}

/// [`highlight`]'s walk, returning its last report. Ends early when
/// cancelled, when styling failed on another thread (with no report), or when
/// the states were forgotten since it began (the bytes changed; a new walk is
/// started after the `refresh`).
///
/// Styling a block costs about what advancing over it does, so the walk
/// styles the blocks it passes that are not cached exactly yet and keeps
/// them, as exactly as the reader's own, until it has kept the budget of them
/// or [`KEPT_MEMORY`]'s worth; then it only carries the state on.
///
/// A checkpoint is kept every stride, but reported at most once per
/// `report_every` after the first: a report only says how far the states are
/// known, and the next one says further. A report that has to wait goes as
/// soon as the interval has passed, between two blocks, so a slow stretch
/// after a checkpoint doesn't hold it up until the next one.
fn walk<S: Styler>(
    shared: &Shared<S>,
    store: &dyn ByteStore,
    segmenter: EncodedSegmenter,
    cancel: &AtomicBool,
    notify: &Notify,
    walking: Walking,
) -> io::Result<Option<Progress>> {
    let stopped = || {
        cancel.load(Ordering::Relaxed)
            || shared.failed.load(Ordering::Relaxed)
    };
    let (generation, start, mut due) = {
        let states = lock(&shared.states);
        let last = states.checkpoint_at_or_before(u64::MAX);
        (states.generation(), last, states.next_due())
    };
    let (mut at, mut state) =
        start.unwrap_or_else(|| (0, shared.styler.initial()));
    // Whether the line of the block walked goes on from before it; for the
    // first, read only if it is kept.
    let mut open = None;
    // A piece holds at least one whole block and what tells where it ends:
    // none is `3 * seg` long, and a cut is told by the segment after it.
    let piece = STYLE_PIECE.max(segmenter.seg().saturating_mul(4));
    let mut buf = Vec::new();
    let (mut blocks, mut memory) = (walking.budget, KEPT_MEMORY);
    // When the last report went, and the one waiting for the interval.
    let mut reported: Option<Instant> = None;
    let mut waiting: Option<Progress> = None;
    loop {
        if stopped() {
            return Ok(None);
        }
        let len = store.len();
        if at >= len || at >= walking.cap {
            break;
        }
        let to = at.saturating_add(piece).min(len);
        store.read_range_direct(at..to, &mut buf)?;
        if (buf.len() as u64) < to - at {
            // Cut short meanwhile: the `refresh` that notices starts over.
            return Ok(Some(known(shared, store)));
        }
        let from = at;
        let goes_on = match open {
            Some(goes_on) => goes_on,
            None => segmenter.goes_on_at(store, from)?,
        };
        let upto = if to == len { Upto::End } else { Upto::More };
        for block in segmenter.blocks_in(from, goes_on, &buf, upto) {
            if stopped() {
                return Ok(None);
            }
            if block.start >= walking.cap {
                // From here on every block stands alone.
                at = block.start;
                break;
            }
            if block.start >= due {
                let checkpoint = Found::Checkpoint(state.clone());
                let total = store.len();
                let (report, next) = publish(
                    shared,
                    generation,
                    block.start,
                    checkpoint,
                    total,
                );
                let Some(next) = next else {
                    return Ok(Some(report));
                };
                waiting = Some(report);
                due = next;
            }
            // The first report goes at once: it lies within a stride of where
            // the walk began, so at or before every guess. The clock is read
            // only while a report waits.
            let due_now = |_: &mut Progress| {
                reported.is_none_or(|at| at.elapsed() >= walking.report_every)
            };
            if let Some(report) = waiting.take_if(due_now) {
                // A `refresh` meanwhile made it stale: say nothing of it.
                if lock(&shared.states).generation() == generation {
                    notify(report);
                }
                reported = Some(Instant::now());
            }
            let content = &buf[(block.start - from) as usize
                ..(block.content_end - from) as usize];
            let goes_on = block.content_end == block.end;
            let before = open.replace(goes_on);
            if blocks > 0
                && memory > 0
                && !lock(&shared.cache).holds_exact(block.start)
            {
                let before = match before {
                    Some(before) => before,
                    None => {
                        block.start > 0
                            && !segmenter.is_line_start(store, block.start)?
                    }
                };
                let mut line = StyledLine::default();
                shared.styler.style(content, &mut state, &mut line);
                line.set_cuts(Cuts {
                    before,
                    after: goes_on && block.end < len,
                });
                let size = line.text().len()
                    + size_of_val(line.spans())
                    + line.link_bytes();
                let styled = Arc::new(Block::Line(line));
                if shared.keep(block.start, &styled, Basis::Exact, generation)
                {
                    blocks -= 1;
                    memory = memory.saturating_sub(size);
                }
            } else {
                shared.styler.advance(content, &mut state);
            }
            at = block.end;
        }
        if at == from {
            // No whole block: the bytes changed meanwhile.
            return Ok(Some(known(shared, store)));
        }
    }
    let (report, _) =
        publish(shared, generation, at, Found::End(state), store.len());
    Ok(Some(report))
}

impl<S: Styler> Document for EncodedStreamDocument<S> {
    fn first(&self) -> Option<BlockId> {
        self.segmenter.first(&*self.store).map(BlockId)
    }

    fn last(&self) -> Option<BlockId> {
        self.ok(self.segmenter.last(&*self.store))?.map(BlockId)
    }

    fn next(&self, id: BlockId) -> Option<BlockId> {
        self.step(id, Direction::Forward)
    }

    fn prev(&self, id: BlockId) -> Option<BlockId> {
        self.step(id, Direction::Backward)
    }

    /// Once the calling thread's styling budget is spent
    /// ([`style_within`](few_doc::style_within)), a block that carries
    /// state and is not styled yet comes out as its plain text (or as the
    /// guess cached for it), and nothing of it is kept: it is styled when
    /// there is time again.
    fn block(&self, id: BlockId) -> Arc<Block> {
        if Self::STATELESS {
            if let Some(b) = lock(&self.shared.cache).blocks.get(&id.0) {
                return b.clone();
            }
        } else if let Some(b) = self.cached(id.0) {
            return b;
        }
        let styled = if Self::STATELESS {
            self.style_alone(id.0).map(|block| (block, Basis::Exact, 0))
        } else if self.shared.has_failed() {
            // Plain text, as cheap as it gets.
            self.style_stateful(id.0)
        } else {
            match spend_styling(|| self.style_stateful(id.0)) {
                Some(styled) => styled,
                None => return self.unstyled(id.0),
            }
        };
        match styled {
            Ok((block, basis, generation)) => {
                let block = Arc::new(block);
                if Self::STATELESS {
                    lock(&self.shared.cache).blocks.put(id.0, block.clone());
                } else {
                    self.shared.keep(id.0, &block, basis, generation);
                }
                block
            }
            Err(e) => self.unreadable(&e),
        }
    }

    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let len = self.store.len();
        if len == 0 {
            return None;
        }
        // `as` saturates and maps NaN to 0.
        let offset = (f.clamp(0.0, 1.0) * len as f64) as u64;
        self.ok(self.segmenter.start_of(&*self.store, offset))
            .map(BlockId)
    }

    fn fraction(&self, id: BlockId) -> f64 {
        let len = self.store.len();
        if len == 0 {
            return 1.0;
        }
        self.ok(self.segmenter.range(&*self.store, id.0))
            .map_or(0.0, |r| r.end as f64 / len as f64)
    }

    /// A block starts at its id, where the block before it ends.
    fn fraction_span(&self, id: BlockId) -> (f64, f64) {
        let len = self.store.len();
        if len == 0 {
            return (0.0, 1.0);
        }
        (id.0 as f64 / len as f64, self.fraction(id))
    }

    fn line_number(&self, id: BlockId) -> LineNumber {
        match self.ok(self.segmenter.is_line_start(&*self.store, id.0)) {
            Some(true) => {}
            Some(false) => return LineNumber::NotApplicable,
            None => return LineNumber::Pending,
        }
        self.line_holding(id)
    }

    /// One more than the newlines before the block's first byte: a later
    /// segment of a long line counts as the line it goes on with.
    fn line_holding(&self, id: BlockId) -> LineNumber {
        match self.ok(self.index.newlines_before(&*self.store, id.0)) {
            Some(Some(n)) => LineNumber::Known(n + 1),
            _ => LineNumber::Pending,
        }
    }

    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        self.ok(self.index.line_start(&*self.store, line))?
            .map(BlockId)
    }

    fn total_lines(&self) -> Option<u64> {
        self.ok(self.index.total_lines(&*self.store))?
    }

    fn len_bytes(&self) -> u64 {
        self.store.len()
    }

    /// Whether the store holds every byte it ever will (a file always does).
    fn is_complete(&self) -> bool {
        self.store.is_complete()
    }

    /// `Grew` whenever the store is longer than at this document's last
    /// refresh, even if a refresh of the store made elsewhere took the bytes
    /// in, unless the store says it was written anew (`Rewritten`): then, as
    /// after `Shrank`, nothing read before is kept (line counts, styles,
    /// cached blocks), and its headings are told to look again. Does not
    /// restart indexing: after any change the caller restarts
    /// `start_background` (a running build is stopped by `reset` when the
    /// old count is dropped).
    /// Highlighting: when bytes were only added after a line end, nothing is
    /// forgotten and a running highlighter goes on into them. Otherwise the
    /// styler's states past the change are forgotten first (so nothing being
    /// styled from before is kept), a running highlighter stops with a last
    /// `Styled`, and the caller restarts
    /// [`start_styling`](Document::start_styling).
    fn refresh(&self) -> Refresh {
        let old_len = self.seen_len.load(Ordering::Acquire);
        let outcome = match self.store.refresh() {
            Ok(r) => r,
            Err(e) => {
                self.record(&e);
                return Refresh::Unchanged;
            }
        };
        let len = self.store.len();
        self.seen_len.store(len, Ordering::Release);
        // A refresh of the store made elsewhere may have taken the growth in
        // already: it is growth all the same for this document.
        let outcome = if outcome == Refresh::Unchanged && len > old_len {
            Refresh::Grew
        } else {
            outcome
        };
        match outcome {
            Refresh::Unchanged => {}
            // Earlier blocks may have moved: nothing read before is kept.
            Refresh::Shrank | Refresh::Rewritten => {
                self.index.reset();
                self.forget_states_after(0);
                lock(&self.shared.cache).clear();
                if let Some(headings) = &self.headings {
                    headings.read_anew();
                }
            }
            // Bytes were only added: when the old ones ended a line, every
            // old block is whole and stays as it was, and so do its styles.
            Refresh::Grew if self.ended_a_line(old_len) => {}
            Refresh::Grew => {
                // The old last block may now be longer, and so may the cut
                // due at the last multiple of the segment at or before the
                // old end (none is due at 0), which the old bytes may have
                // left undecided: then the block before it changes too.
                // Earlier blocks are intact.
                let seg = self.segmenter.seg();
                let changed = match old_len / seg * seg {
                    0 => old_len,
                    multiple => multiple,
                };
                let from = match changed
                    .checked_sub(1)
                    .map(|p| self.segmenter.start_of(&*self.store, p))
                {
                    Some(Ok(from)) => from,
                    _ => 0,
                };
                self.forget_states_after(from);
                lock(&self.shared.cache).evict_from(from);
            }
        }
        outcome
    }

    fn take_error(&self) -> Option<String> {
        lock(&self.error).take()
    }

    fn headings(&self) -> Option<Arc<dyn Headings>> {
        self.headings.clone()
    }

    /// Reads the block's text and walks it with the styler
    /// ([`Styler::walk_display`]). A read error is recorded.
    fn byte_at(&self, at: Anchor) -> Option<u64> {
        let (start, text) = self.text_of(at.block.0)?;
        let want = usize::try_from(at.offset).unwrap_or(usize::MAX);
        let mut reached = 0;
        self.shared.styler.walk_display(&text, &mut |bytes, shown| {
            let within = shown <= want;
            if within {
                reached = bytes;
            }
            within
        });
        Some(start + reached as u64)
    }

    /// Reads the text of the block holding `byte` (for the end itself, the
    /// last block) and walks it with the styler ([`Styler::walk_display`]).
    /// A read error is recorded.
    fn anchor_at(&self, byte: u64) -> Option<Anchor> {
        if byte > self.store.len() || self.store.is_empty() {
            return None;
        }
        let block = self.ok(self.segmenter.start_of(&*self.store, byte))?;
        let (start, text) = self.text_of(block)?;
        let want = usize::try_from(byte - start).unwrap_or(usize::MAX);
        let mut offset = 0;
        self.shared.styler.walk_display(&text, &mut |bytes, shown| {
            let within = bytes <= want;
            if within {
                offset = shown;
            }
            within
        });
        Some(Anchor {
            block: BlockId(start),
            offset: u32::try_from(offset).unwrap_or(u32::MAX),
        })
    }

    /// Carries the styler's state through the document on a `few-style`
    /// thread, keeping checkpoints of it so every block can be styled with
    /// the state of everything before it. `None` when the styler carries no
    /// state from line to line, or after it failed.
    ///
    /// On the way it styles the blocks not cached exactly yet and caches
    /// them, exactly, until it has kept [`HIGHLIGHTER_BUDGET`] of them (or
    /// what [`EncodedStreamDocument::with_highlighter_budget`] says), or a
    /// few MiB's worth when the lines are long; past that it only carries the
    /// state on. A guess read meanwhile never replaces a block it kept.
    ///
    /// The thread starts where the last one ended, or at the last checkpoint:
    /// after [`refresh`](Document::refresh) reports `Grew` it goes on from
    /// the old end when the old bytes ended a line, else from the checkpoint
    /// before the old last line, at most a stride back; after `Shrank` or
    /// `Rewritten` it starts over. Lines added after a line end are styled
    /// from the old end too, before the thread gets there. It sends
    /// [`Progress::Started`] first, then [`Progress::Styled`] as the state is
    /// known further: the first within a stride of where it starts, then at
    /// most once per 30 ms (see
    /// [`EncodedStreamDocument::with_report_interval`]), and once at the end;
    /// each time it keeps a checkpoint (every stride), it drops the cached
    /// blocks styled from a guess that it has now passed, so they are gone
    /// before any report that covers them. If it stops short (a `refresh`
    /// forgot states, or the file was cut short under it), it says how far
    /// the states are known with a last `Styled`.
    ///
    /// It goes no further than the first block start at or past
    /// [`HIGHLIGHT_CAP`] (or what
    /// [`EncodedStreamDocument::with_highlight_cap`] says), and sends its
    /// last `Styled` there: from there on, every block is styled from the
    /// initial state on its own, so a huge file isn't walked for minutes.
    /// Once a walk got there (and nothing before it changed since), there is
    /// nothing to walk: no thread is started, and the one report, that
    /// `Styled`, is sent before this returns. A read error is reported as
    /// [`Progress::Failed`]`("Highlighting stopped: <error>")`, and the
    /// document goes on styling; a panic in the styler as
    /// `Failed("Highlighting failed: <panic>")`, and the document shows plain
    /// text from then on. Dropping the handle stops it promptly.
    ///
    /// Drop the previous handle before starting another: two highlighters at
    /// once do the same work twice, and their reports can go backwards.
    fn start_styling(&self, notify: Notify) -> Option<Background> {
        if Self::STATELESS || self.shared.has_failed() {
            return None;
        }
        let upto = lock(&self.shared.states).upto();
        if upto >= self.walking.cap {
            notify(Progress::Styled {
                upto,
                total: self.store.len(),
            });
            return Some(Background::finished());
        }
        // Counted from now until the walk returns, however it ends; if the
        // thread can't be spawned, until the work is dropped unrun.
        let running = Running::new(Arc::clone(&self.shared));
        let store = Arc::clone(&self.store);
        let (segmenter, walking) = (self.segmenter, self.walking);
        Background::spawn("few-style", move |cancel| {
            notify(Progress::Started);
            let last = highlight(
                &running.0, &*store, segmenter, cancel, &notify, walking,
            );
            // The last report comes once the highlighter no longer counts as
            // running, so a viewer redrawing on it sees guesses stand alone.
            drop(running);
            if let Some(last) = last {
                notify(last);
            }
        })
        .ok()
    }

    /// Why the styler failed while styling a block on the caller's thread
    /// ("Highlighting failed: …"), once. Only a document's first failure is
    /// reported: one met by the highlighter comes as [`Progress::Failed`].
    fn take_styling_failure(&self) -> Option<String> {
        lock(&self.failure).take()
    }

    /// Block ids are byte offsets: past the end of a file cut short there is
    /// no block (the start of an empty file is still inside it); inside a
    /// rewritten line, the block starts where that line does. When the bytes
    /// can't be read, `id` is kept.
    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        if id.0 > 0 && id.0 >= self.store.len() {
            return None;
        }
        let start = self.ok(self.segmenter.start_of(&*self.store, id.0));
        Some(start.map_or(id, BlockId))
    }

    fn search(
        &self,
        q: &Query,
        from: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        self.scan(q, from, None, dir, cancel, on_hit);
    }

    /// Stops scanning at `until` (no block past it is read).
    fn search_until(
        &self,
        q: &Query,
        from: Anchor,
        until: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        self.scan(q, from, Some(until), dir, cancel, on_hit);
    }

    /// Builds the line index; call again after `refresh` reports a change
    /// (refresh itself never restarts it). Dropping the handle
    /// cancels the build promptly. Up to 64 KiB not counted yet (a small
    /// store, or lines added since its count) is counted inline, so lines
    /// added to a long file have their numbers at once; more on a
    /// `few-index` thread, which first sends [`Progress::Started`], as
    /// does every thread it fans the counting out to. A panic while
    /// counting is reported as [`Progress::Failed`].
    fn start_background(&self, notify: Notify) -> Option<Background> {
        // Counting a few KiB takes microseconds: do it inline, so dropping
        // the returned handle never races a worker that has not started yet.
        let uncounted =
            self.store.len().saturating_sub(self.index.indexed_upto());
        if uncounted <= INLINE_INDEX_MAX {
            count_lines(
                &self.index,
                &*self.store,
                &AtomicBool::new(false),
                &|| {},
                &notify,
            );
            return Some(Background::finished());
        }
        let (index, store) =
            (Arc::clone(&self.index), Arc::clone(&self.store));
        Background::spawn("few-index", move |cancel| {
            notify(Progress::Started);
            count_lines(
                &index,
                &*store,
                cancel,
                &|| notify(Progress::Started),
                &notify,
            );
        })
        .ok()
    }
}

/// Counts `store`'s lines into `index` on all available cores, reporting
/// progress to `notify`; an I/O error or a panic while counting is reported
/// as [`Progress::Failed`].
fn count_lines(
    index: &EncodedLineIndex,
    store: &dyn ByteStore,
    cancel: &AtomicBool,
    on_thread_start: &(dyn Fn() + Sync),
    notify: &Notify,
) {
    let counted = catch_unwind(AssertUnwindSafe(|| {
        let threads =
            std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        index.build(store, threads, cancel, on_thread_start, &mut |upto| {
            notify(Progress::Indexed {
                upto,
                total: store.len(),
            });
        })
    }));
    match counted {
        Ok(Ok(())) => {}
        Ok(Err(e)) => notify(Progress::Failed(io_reason(&e))),
        Err(panic) => notify(Progress::Failed(format!(
            "Counting lines failed: {}",
            panic_message(&*panic)
        ))),
    }
}
