//! `Document` over a byte store: blocks come from the [`Segmenter`], are
//! styled on demand by a [`Styler`], cached, and numbered by a background
//! [`LineIndex`]. A styler that carries state from line to line gets it
//! across blocks too: a background highlighter keeps checkpoints of it in a
//! [`StateIndex`].

use std::any::Any;
use std::collections::BTreeSet;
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
use lru::LruCache;
use ratatui_core::style::{Modifier, Style};

use crate::index::LineIndex;
use crate::segment::{BlockRange, Segmenter};
use crate::states::StateIndex;
use crate::store::{ByteStore, ReadRange};
use crate::sync::lock;

pub(crate) mod encoded;

/// Styled blocks kept in memory.
const BLOCK_CACHE: NonZeroUsize = NonZeroUsize::new(4096).unwrap();

/// How many blocks a highlighter styles and keeps in the block cache as it
/// walks, unless [`StreamDocument::with_highlighter_budget`] says otherwise:
/// half the cache, so however big the file, what the highlighter keeps never
/// pushes the screen, the blocks around it and what replays keep out of it. A
/// styled block takes 0.3 to 0.6 KB on average (its text, its spans and the
/// block, measured on Markdown and Rust), so this is about 1 MB; a file of up
/// to this many lines is highlighted whole.
pub const HIGHLIGHTER_BUDGET: usize = BLOCK_CACHE.get() / 2;

/// The most text, spans and link targets the blocks one highlighter keeps may
/// hold, however few they are: a file of long lines (minified code, data on a
/// single line), or of lines linked to long targets, keeps fewer blocks.
const KEPT_MEMORY: usize = 4 << 20;

/// How often a highlighter says how far it got, at most, unless
/// [`StreamDocument::with_report_interval`] says otherwise: each report wakes
/// the viewer, and on a fast syntax checkpoints come thousands of times a
/// second.
const REPORT_EVERY: Duration = Duration::from_millis(30);

/// How far into a file the highlighting pass goes, unless
/// [`StreamDocument::with_highlight_cap`] says otherwise: it stops at the
/// first block start at or past it. Past it, every line is styled on its own,
/// from the styler's initial state.
pub const HIGHLIGHT_CAP: u64 = 64 << 20;

/// Up to this many bytes not counted yet (all of a small store, or what a
/// store took in since its count) are counted on the calling thread.
const INLINE_INDEX_MAX: u64 = LineIndex::STRIDE;

/// Bytes the highlighter reads at a time (more if a block can be longer).
const STYLE_PIECE: u64 = 1 << 20;

/// How many of the blocks a replay passes just before its target it styles
/// and caches: about two screens, so scrolling back up from the target finds
/// them ready (a walk upwards replays once per stride, not once per line),
/// while a replay over a stride of short lines cannot push the rest of the
/// cache out. Blocks before those are only advanced over.
const REPLAY_KEEP: usize = 128;

/// A [`Document`] read straight from a [`ByteStore`], so a file of any size
/// opens at once: a [`Segmenter`] finds the blocks, `S` styles each on
/// demand, styled blocks are cached, and line numbers come from a
/// [`LineIndex`] counted in the background.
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
pub struct StreamDocument<S: Styler> {
    store: Arc<dyn ByteStore>,
    segmenter: Segmenter,
    index: Arc<LineIndex>,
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

/// How a highlighter walks.
#[derive(Clone, Copy)]
struct Walking {
    /// How many blocks it styles and keeps.
    budget: usize,
    /// How long it waits, at least, between one report and the next but the
    /// last.
    report_every: Duration,
    /// How far into the document it goes.
    cap: u64,
}

/// What a document shares with its highlighter.
struct Shared<S: Styler> {
    styler: S,
    cache: Mutex<BlockCache>,
    /// Checkpoints of the styler's state; a styler that carries none keeps
    /// none.
    states: Mutex<StateIndex<S::State>>,
    /// Set once the styler panicked: from then on, blocks are plain text.
    failed: AtomicBool,
    /// Highlighters running now; while there is one, it may still reach and
    /// correct a guess.
    running: AtomicUsize,
    /// The state after the block styled last on the caller's thread. Set and
    /// moved to a new generation only under the states lock.
    cursor: Mutex<Option<Cursor<S::State>>>,
}

/// A running highlighter, counted in [`Shared::running`] while it lives.
struct Running<S: Styler>(Arc<Shared<S>>);

impl<S: Styler> Running<S> {
    fn new(shared: Arc<Shared<S>>) -> Running<S> {
        shared.running.fetch_add(1, Ordering::AcqRel);
        Running(shared)
    }
}

impl<S: Styler> Drop for Running<S> {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What a block styled on the caller's thread was styled from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Basis {
    /// The real state of everything before it.
    Exact,
    /// A guess: the state before it was not known.
    Guess,
    /// On its own, from the initial state: past the highlighting cap, where
    /// no highlighter carries the state, so that is all it will ever be.
    Alone,
    /// Nothing: styling failed, so it is plain text.
    Plain,
}

/// The styler's state after a block styled on the caller's thread, so the
/// block after it is styled without replaying.
struct Cursor<T> {
    /// Where the next block starts.
    end: u64,
    state: T,
    /// Whether `state` is the real one: the run of blocks it comes from began
    /// at byte 0 or at a checkpoint. A run that began from a guess stays one.
    exact: bool,
    /// The states' generation it was found in; after a `refresh` that forgot
    /// states it is not used.
    generation: u64,
}

/// Where styling a block starts from.
struct Start<T> {
    /// The byte the replay starts at; the block itself when there is none.
    from: u64,
    /// The state there.
    state: T,
    /// Whether the state is the real one.
    exact: bool,
    /// The states' generation it was found in.
    generation: u64,
}

/// Styled blocks by id, the most recently used kept.
struct BlockCache {
    blocks: LruCache<u64, Arc<Block>>,
    /// The cached blocks that were styled from a guessed state.
    speculative: BTreeSet<u64>,
}

impl BlockCache {
    fn new() -> BlockCache {
        BlockCache {
            blocks: LruCache::new(BLOCK_CACHE),
            speculative: BTreeSet::new(),
        }
    }

    /// Keeps `block` as block `id`, styled from a guessed state if
    /// `speculative`.
    fn keep(&mut self, id: u64, block: Arc<Block>, speculative: bool) {
        if let Some((old, _)) = self.blocks.push(id, block)
            && old != id
        {
            self.speculative.remove(&old);
        }
        if speculative {
            self.speculative.insert(id);
        } else {
            self.speculative.remove(&id);
        }
    }

    /// Whether block `id` is cached, styled from the real state.
    fn holds_exact(&self, id: u64) -> bool {
        self.blocks.contains(&id) && !self.speculative.contains(&id)
    }

    /// Drops the guessed blocks starting before `upto`.
    fn drop_speculative_below(&mut self, upto: u64) {
        let rest = self.speculative.split_off(&upto);
        for id in std::mem::replace(&mut self.speculative, rest) {
            self.blocks.pop(&id);
        }
    }

    /// Drops the blocks starting at or after `from`.
    fn evict_from(&mut self, from: u64) {
        let stale: Vec<u64> = self
            .blocks
            .iter()
            .map(|(&k, _)| k)
            .filter(|&k| k >= from)
            .collect();
        for k in stale {
            self.blocks.pop(&k);
        }
        self.speculative.split_off(&from);
    }

    fn clear(&mut self) {
        self.blocks.clear();
        self.speculative.clear();
    }
}

impl<S: Styler> Shared<S> {
    fn has_failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    /// Marks styling as failed; true the first time, whose failure is the one
    /// reported. The cache is emptied: from now on every block is plain text.
    fn fail(&self) -> bool {
        let first = !self.failed.swap(true, Ordering::AcqRel);
        lock(&self.cache).clear();
        first
    }

    /// Caches a block styled from what was there in states' `generation`,
    /// unless it is out of date already: a `refresh` forgot states meanwhile,
    /// it was highlighted after styling failed, or it is a guess the
    /// highlighter passed meanwhile, which nothing would correct, or that the
    /// highlighter styled exactly meanwhile. Returns whether it was kept.
    fn keep(
        &self,
        id: u64,
        block: &Arc<Block>,
        basis: Basis,
        generation: u64,
    ) -> bool {
        // A `refresh` moves the generation before it empties the cache, the
        // highlighter moves `upto` before it drops guesses, and a failure is
        // marked before the cache is emptied, all under the cache lock:
        // either they see this block or this sees them.
        let mut cache = lock(&self.cache);
        let states = lock(&self.states);
        let stale = states.generation() != generation
            || match basis {
                Basis::Plain => false,
                Basis::Exact | Basis::Alone => self.has_failed(),
                Basis::Guess => {
                    self.has_failed()
                        || id < states.upto()
                        || cache.holds_exact(id)
                }
            };
        drop(states);
        if !stale {
            cache.keep(id, Arc::clone(block), basis == Basis::Guess);
        }
        !stale
    }

    /// Keeps what styling a block on the caller's thread leaves, the blocks
    /// its replay styled (exactly) and the warm cursor after it, unless a
    /// `refresh` forgot states since the cursor's generation or styling
    /// failed. Under the cache and states locks, so a `refresh`'s forgetting
    /// comes wholly before (its cache clear then drops what was kept, and the
    /// cursor is re-stamped or dropped) or after (nothing is kept).
    fn keep_replay(
        &self,
        blocks: Vec<(u64, Arc<Block>)>,
        cursor: Cursor<S::State>,
    ) {
        let mut cache = lock(&self.cache);
        let states = lock(&self.states);
        if states.generation() != cursor.generation || self.has_failed() {
            return;
        }
        for (id, block) in blocks {
            cache.keep(id, block, false);
        }
        *lock(&self.cursor) = Some(cursor);
    }
}

impl<S: Styler> StreamDocument<S> {
    /// The styler carries nothing from line to line: no states are kept,
    /// and styling a block never looks at the blocks before it.
    const STATELESS: bool = S::CHECKPOINT_STRIDE.is_none();

    /// A document over `store`, styled by `styler`, with the default segment
    /// size and nothing counted yet.
    #[must_use]
    pub fn new(store: Arc<dyn ByteStore>, styler: S) -> Self {
        StreamDocument {
            seen_len: AtomicU64::new(store.len()),
            store,
            segmenter: Segmenter::default(),
            index: Arc::new(LineIndex::new(LineIndex::STRIDE)),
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
    pub fn with_segmenter(mut self, g: Segmenter) -> Self {
        self.segmenter = g;
        self
    }

    /// The line index, for tests that inspect it.
    #[cfg(test)]
    pub(crate) fn index(&self) -> &LineIndex {
        &self.index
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
        // The byte before tells whether a line starts here: one read for
        // both.
        let from = range.start.saturating_sub(1);
        self.ok(self.store.read_range(from..range.content_end, bytes))?;
        let before = range.start > 0 && bytes.first() != Some(&b'\n');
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
        let passed = self.segmenter.blocks_in(from, &before, true).count();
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
            for (i, block) in
                self.segmenter.blocks_in(from, &before, true).enumerate()
            {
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

    /// Whether the first `len` bytes end with a newline (false when they
    /// can't be read).
    fn ended_a_line(&self, len: u64) -> bool {
        let mut last = Vec::new();
        len > 0
            && self.store.read_range(len - 1..len, &mut last).is_ok()
            && last == b"\n"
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

/// `bytes` as the styler's plain text, unstyled, standing in its line as
/// `cuts` says.
fn plain<S: Styler>(styler: &S, bytes: &[u8], cuts: Cuts) -> Block {
    let mut text = String::new();
    styler.plain_text(bytes, &mut text);
    let mut line = StyledLine::default();
    line.push(&text, Style::new());
    line.set_cuts(cuts);
    Block::Line(line)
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
    segmenter: Segmenter,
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
    segmenter: Segmenter,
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
    // A piece holds at least one whole block: none is `2 * seg` long.
    let piece = STYLE_PIECE.max(segmenter.seg().saturating_mul(2));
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
        for block in segmenter.blocks_in(from, &buf, to == len) {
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

/// What the highlighter found the state to be at a byte.
enum Found<T> {
    /// Before the block starting there: a checkpoint.
    Checkpoint(T),
    /// At the end of the document, where the walk ended.
    End(T),
}

/// How far the states are known, for a walk that stops short.
fn known<S: Styler>(shared: &Shared<S>, store: &dyn ByteStore) -> Progress {
    let upto = lock(&shared.states).upto();
    Progress::Styled {
        upto,
        total: store.len(),
    }
}

/// Records how far the highlighter got: what it `found` at `at` (a
/// checkpoint, or the end of the document), so the states are known up to
/// `at`, and drops the cached guesses before the new frontier. Returns the
/// report of it and the byte the next checkpoint is due at; when the states
/// were forgotten since the walk began, records nothing and returns how far
/// they are known now, with no next checkpoint.
fn publish<S: Styler>(
    shared: &Shared<S>,
    generation: u64,
    at: u64,
    found: Found<S::State>,
    total: u64,
) -> (Progress, Option<u64>) {
    let (upto, due) = {
        let mut states = lock(&shared.states);
        if states.generation() != generation {
            let upto = states.upto();
            return (Progress::Styled { upto, total }, None);
        }
        match found {
            Found::Checkpoint(state) => states.push(at, state),
            Found::End(state) => states.ended(at, state),
        }
        (states.upto(), states.next_due())
    };
    lock(&shared.cache).drop_speculative_below(upto);
    (Progress::Styled { upto, total }, Some(due))
}

impl<S: Styler> Document for StreamDocument<S> {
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
                // The old last block may now be longer; earlier ones are
                // intact.
                let from = match old_len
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
    /// what [`StreamDocument::with_highlighter_budget`] says), or a few MiB's
    /// worth when the lines are long; past that it only carries the state on.
    /// A guess read meanwhile never replaces a block it kept.
    ///
    /// The thread starts where the last one ended, or at the last checkpoint:
    /// after [`refresh`](Document::refresh) reports `Grew` it goes on from
    /// the old end when the old bytes ended a line, else from the checkpoint
    /// before the old last line, at most a stride back; after `Shrank` or
    /// `Rewritten` it starts over. Lines added after a line end are styled
    /// from the old end too, before the thread gets there. It sends
    /// [`Progress::Started`] first, then [`Progress::Styled`] as the state is
    /// known further: the first within a stride of where it starts, then at
    /// most once per 30 ms (see [`StreamDocument::with_report_interval`]),
    /// and once at the end; each time it keeps a checkpoint (every stride),
    /// it drops the cached blocks styled from a guess that it has now passed,
    /// so they are gone before any report that covers them. If it stops short
    /// (a `refresh` forgot states, or the file was cut short under it), it
    /// says how far the states are known with a last `Styled`.
    ///
    /// It goes no further than the first block start at or past
    /// [`HIGHLIGHT_CAP`] (or what [`StreamDocument::with_highlight_cap`]
    /// says), and sends its last `Styled` there: from there on, every block
    /// is styled from the initial state on its own, so a huge file isn't
    /// walked for minutes. Once a walk got there (and nothing before it
    /// changed since), there is nothing to walk: no thread is started, and
    /// the one report, that `Styled`, is sent before this returns. A read
    /// error is reported as [`Progress::Failed`]`("Highlighting
    /// stopped: <error>")`, and the document goes on styling; a panic in the
    /// styler as `Failed("Highlighting failed: <panic>")`, and the document
    /// shows plain text from then on. Dropping the handle stops it promptly.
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
    index: &LineIndex,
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

/// An I/O error for people: without Rust's ` (os error N)` suffix.
#[must_use]
pub fn io_reason(e: &io::Error) -> String {
    let text = e.to_string();
    match e.raw_os_error() {
        Some(code) => text
            .strip_suffix(&format!(" (os error {code})"))
            .map_or_else(|| text.clone(), str::to_owned),
        None => text,
    }
}

/// The message a panic was raised with, or `"a panic"` when it was raised
/// with something other than a string: the one copy, which counters of other
/// formats use for their failure text too.
#[must_use]
pub fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ByteStore, MemStore, Segmenter};
    use few_doc::{
        Background, BlockId, Document, LineNumber, Progress, Refresh,
        StyledLine, Styler,
    };
    use ratatui_core::style::{Modifier, Style};
    use std::io;
    use std::sync::{Arc, Mutex};

    struct UpperStyler;
    impl Styler for UpperStyler {
        type State = ();
        fn initial(&self) {}
        fn advance(&self, _: &[u8], _: &mut ()) {}
        fn style(&self, line: &[u8], _: &mut (), out: &mut StyledLine) {
            out.push(
                &String::from_utf8_lossy(line).to_ascii_uppercase(),
                Style::new(),
            );
        }
        fn plain_text(&self, line: &[u8], out: &mut String) {
            out.push_str(&String::from_utf8_lossy(line).to_ascii_uppercase());
        }
    }

    /// A store of `len` bytes whose every read and refresh fails.
    struct FailingStore {
        len: u64,
    }
    impl ByteStore for FailingStore {
        fn len(&self) -> u64 {
            self.len
        }
        fn read_at(&self, _: u64, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("disk on fire"))
        }
        fn refresh(&self) -> io::Result<Refresh> {
            Err(io::Error::other("refresh failed"))
        }
    }

    fn text(d: &StreamDocument<UpperStyler>, id: BlockId) -> String {
        d.block(id).as_line().unwrap().text().to_owned()
    }

    fn all_blocks(d: &StreamDocument<UpperStyler>) -> Vec<BlockId> {
        let mut v = Vec::new();
        let mut cur = d.first();
        while let Some(b) = cur {
            v.push(b);
            cur = d.next(b);
        }
        v
    }

    /// Takes the recorded error, checking that it is reported only once.
    fn reported(d: &StreamDocument<UpperStyler>) -> Option<String> {
        let error = d.take_error();
        assert_eq!(d.take_error(), None, "an error is reported once");
        error
    }

    #[test]
    fn a_failing_store_degrades_every_call_and_reports_each_failure_once() {
        let d = StreamDocument::new(
            Arc::new(FailingStore { len: 100 }),
            UpperStyler,
        );
        let disk_on_fire = Some("disk on fire".to_owned());

        // A block that cannot be read shows the error, reversed, and is not
        // cached: the next call reads (and fails) again.
        let b = d.block(BlockId(0));
        let line = b.as_line().unwrap();
        assert_eq!(line.text(), "Can't read: disk on fire");
        assert!(
            line.spans()[0]
                .style
                .add_modifier
                .contains(Modifier::REVERSED)
        );
        assert_eq!(reported(&d), disk_on_fire);
        assert!(!Arc::ptr_eq(&b, &d.block(BlockId(0))));
        assert_eq!(reported(&d), disk_on_fire);

        // Navigation gives up.
        assert_eq!(d.next(BlockId(0)), None);
        assert_eq!(reported(&d), disk_on_fire);
        // Line numbers stay pending.
        assert_eq!(d.line_number(BlockId(10)), LineNumber::Pending);
        assert_eq!(reported(&d), disk_on_fire);

        // A failed refresh reports no change.
        assert_eq!(d.refresh(), Refresh::Unchanged);
        assert_eq!(reported(&d).as_deref(), Some("refresh failed"));
    }

    /// Delegates to a shared `MemStore`, sleeping on every direct read.
    struct SlowStore {
        inner: Arc<MemStore>,
        delay: std::time::Duration,
    }
    impl ByteStore for SlowStore {
        fn len(&self) -> u64 {
            self.inner.len()
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            self.inner.read_at(offset, buf)
        }
        fn read_direct(
            &self,
            offset: u64,
            buf: &mut [u8],
        ) -> io::Result<usize> {
            std::thread::sleep(self.delay);
            self.inner.read_at(offset, buf)
        }
        fn refresh(&self) -> io::Result<Refresh> {
            self.inner.refresh()
        }
    }

    /// A huge all-zero store whose direct reads are slow, counted as they
    /// start, and allocate nothing.
    struct VirtualStore {
        len: u64,
        direct_reads: AtomicU64,
    }
    impl ByteStore for VirtualStore {
        fn len(&self) -> u64 {
            self.len
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            let n = (self.len.saturating_sub(offset)).min(buf.len() as u64)
                as usize;
            buf[..n].fill(0);
            Ok(n)
        }
        fn read_direct(
            &self,
            offset: u64,
            buf: &mut [u8],
        ) -> io::Result<usize> {
            self.direct_reads.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.read_at(offset, buf)
        }
        fn refresh(&self) -> io::Result<Refresh> {
            Ok(Refresh::Unchanged)
        }
    }

    // above INLINE_INDEX_MAX, so the thread path runs
    const BIG: usize = 200_000;

    fn big_bytes(len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| if i % 7 == 6 { b'\n' } else { b'x' })
            .collect()
    }

    fn wait_finished(bg: &Background) {
        while !bg.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    const INDEX_THREAD: Option<&str> = Some("few-index");

    /// Indexes `d` to the end, recording every progress report with the name
    /// of the thread that sent it.
    fn index_and_record(
        d: &StreamDocument<UpperStyler>,
    ) -> Vec<(Option<String>, Progress)> {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let bg = d
            .start_background(Arc::new(move |p| {
                let name = std::thread::current().name().map(str::to_owned);
                s2.lock().unwrap().push((name, p));
            }))
            .unwrap();
        wait_finished(&bg);
        drop(bg);
        seen.lock().unwrap().clone()
    }

    /// A store whose length panics when the line counter's thread asks.
    struct PanicsWhileCounting(MemStore);
    impl ByteStore for PanicsWhileCounting {
        fn len(&self) -> u64 {
            let name = std::thread::current().name().map(str::to_owned);
            assert_ne!(name.as_deref(), Some("few-index"), "store exploded");
            self.0.len()
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read_at(offset, buf)
        }
        fn refresh(&self) -> io::Result<Refresh> {
            self.0.refresh()
        }
    }

    #[test]
    fn counting_failures_are_reported_inline_from_the_worker_and_for_a_panic()
    {
        for (len, threaded) in [(100, false), (BIG as u64, true)] {
            let d = StreamDocument::new(
                Arc::new(FailingStore { len }),
                UpperStyler,
            );
            let seen = index_and_record(&d);
            let (name, last) = seen.last().unwrap();
            assert!(
                matches!(
                    last,
                    Progress::Failed(m) if m.contains("disk on fire")
                ),
                "{seen:?}"
            );
            assert_eq!(name.as_deref() == INDEX_THREAD, threaded);
        }
        // A panic on the counting thread is a failure too, told after it
        // started.
        let store = PanicsWhileCounting(MemStore::new(big_bytes(BIG)));
        let d = StreamDocument::new(Arc::new(store), UpperStyler);
        let seen = index_and_record(&d);
        assert_eq!(seen[0].1, Progress::Started);
        assert!(
            matches!(
                &seen.last().unwrap().1,
                Progress::Failed(m) if m.contains("store exploded")
            ),
            "{seen:?}"
        );
    }

    /// Asserts the index agrees with `bytes` wherever it claims to know.
    fn assert_index_consistent(
        d: &StreamDocument<UpperStyler>,
        bytes: &[u8],
    ) {
        let upto = d.index().indexed_upto().min(bytes.len() as u64) as usize;
        let mut newlines = 0;
        for off in 0..=upto {
            if off % 100_003 == 0 || off == upto {
                assert_eq!(
                    d.index().newlines_before(&*d.store, off as u64).unwrap(),
                    Some(newlines),
                    "offset {off}"
                );
            }
            if off < bytes.len() && bytes[off] == b'\n' {
                newlines += 1;
            }
        }
        if let Some(t) = d.total_lines() {
            assert_eq!(t, newlines + u64::from(!bytes.ends_with(b"\n")));
        }
    }

    /// Counts `d`'s lines to the end, on a thread for a long text.
    fn count_all(d: &StreamDocument<UpperStyler>) {
        let bg = d.start_background(Arc::new(|_| {})).unwrap();
        wait_finished(&bg);
    }

    #[test]
    fn a_count_dropped_or_overtaken_by_a_change_leaves_a_consistent_index() {
        // Dropped mid-count, it stops at once and publishes nothing: each
        // counting thread reads no further than the piece it may have been
        // about to read as the drop came. Counted, not timed: a busy machine
        // stretches a read, never how many are made.
        let store = Arc::new(VirtualStore {
            len: 256 << 20,
            direct_reads: AtomicU64::new(0),
        });
        let d = StreamDocument::new(store.clone(), UpperStyler);
        let bg = d.start_background(Arc::new(|_| {})).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let before = store.direct_reads.load(Ordering::SeqCst);
        drop(bg);
        let after_the_drop =
            store.direct_reads.load(Ordering::SeqCst) - before;
        let threads = std::thread::available_parallelism()
            .map_or(1, NonZeroUsize::get) as u64;
        assert!(
            after_the_drop <= threads,
            "{after_the_drop} reads once dropped, {threads} counting threads"
        );
        assert_eq!(
            d.index().indexed_upto(),
            0,
            "a dropped round publishes nothing"
        );

        // The file shrinks, then grows, while it is counted: what is counted
        // agrees with the bytes, and counting again (the app restarts it)
        // covers the rest.
        let (small, grown) = (big_bytes(BIG), big_bytes(9 << 20));
        for (now, refresh) in
            [(small, Refresh::Shrank), (grown, Refresh::Grew)]
        {
            let inner = Arc::new(MemStore::new(big_bytes(8 << 20)));
            let delay = std::time::Duration::from_millis(3);
            let store = SlowStore {
                inner: inner.clone(),
                delay,
            };
            let d = StreamDocument::new(Arc::new(store), UpperStyler);
            let bg = d.start_background(Arc::new(|_| {})).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(10));
            inner.set(now.clone());
            assert_eq!(d.refresh(), refresh);
            wait_finished(&bg);
            drop(bg);
            assert_index_consistent(&d, &now);
            count_all(&d);
            assert_eq!(d.index().indexed_upto(), now.len() as u64);
            assert_index_consistent(&d, &now);
        }
    }

    mod prop {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn walk_matches_naive_split_and_prev_inverts_next(
                bytes in proptest::collection::vec(
                    prop_oneof![Just(b'\n'), Just(b'\r'), 97u8..100],
                    0..200,
                ),
                // 0 included: a zero segment size must still cut a valid
                // walk.
                seg in 0u64..12,
            ) {
                let d = StreamDocument::new(
                    Arc::new(MemStore::new(bytes.clone())),
                    UpperStyler,
                )
                .with_segmenter(Segmenter::new(seg));
                let ids = all_blocks(&d);
                prop_assert_eq!(d.first(), ids.first().copied());
                prop_assert_eq!(d.last(), ids.last().copied());
                for w in ids.windows(2) {
                    prop_assert_eq!(d.prev(w[1]), Some(w[0]));
                }
                if let Some(&f) = ids.first() {
                    prop_assert_eq!(d.prev(f), None);
                }
                // Every byte is covered by exactly the blocks' text plus
                // terminators.
                let mut covered = 0u64;
                for (i, &id) in ids.iter().enumerate() {
                    let end =
                        ids.get(i + 1).map_or(bytes.len() as u64, |n| n.0);
                    covered += end - id.0;
                    prop_assert_eq!(
                        d.fraction(id),
                        end as f64 / bytes.len() as f64
                    );
                    let body = &bytes[id.0 as usize..end as usize];
                    let body = body
                        .strip_suffix(b"\n")
                        .map_or(body, |b| b.strip_suffix(b"\r").unwrap_or(b));
                    prop_assert_eq!(
                        text(&d, id),
                        String::from_utf8_lossy(body).to_ascii_uppercase()
                    );
                }
                prop_assert_eq!(covered, bytes.len() as u64);
                // A place in the bytes is held by the block it falls in; past
                // the end, by none (the start of an empty text by the start).
                for p in 0..bytes.len() as u64 + 2 {
                    let holding =
                        ids.iter().rev().find(|id| id.0 <= p).copied();
                    let want = if p < bytes.len() as u64 {
                        holding
                    } else {
                        None
                    };
                    let want = if bytes.is_empty() && p == 0 {
                        Some(BlockId(0))
                    } else {
                        want
                    };
                    prop_assert_eq!(
                        d.block_holding(BlockId(p)),
                        want,
                        "byte {}",
                        p
                    );
                }
            }

            #[test]
            fn line_numbers_match_naive_and_block_for_line_inverts(
                bytes in proptest::collection::vec(
                    prop_oneof![Just(b'\n'), 97u8..100],
                    0..150,
                ),
                seg in 1u64..10,
            ) {
                let d = StreamDocument::new(
                    Arc::new(MemStore::new(bytes.clone())),
                    UpperStyler,
                )
                .with_segmenter(Segmenter::new(seg));
                let at_line_start = |id: BlockId| {
                    id.0 == 0 || bytes[id.0 as usize - 1] == b'\n'
                };
                // Before the count, a line's number waits (the first is 1); a
                // later segment of a long line has none.
                for id in all_blocks(&d) {
                    let want = match (at_line_start(id), id.0) {
                        (false, _) => LineNumber::NotApplicable,
                        (true, 0) => LineNumber::Known(1),
                        (true, _) => LineNumber::Pending,
                    };
                    prop_assert_eq!(d.line_number(id), want);
                }
                drop(d.start_background(Arc::new(|_| {})).unwrap());
                let mut expect = 0u64;
                for id in all_blocks(&d) {
                    if at_line_start(id) {
                        expect += 1;
                        prop_assert_eq!(
                            d.line_number(id),
                            LineNumber::Known(expect)
                        );
                        prop_assert_eq!(d.block_for_line(expect), Some(id));
                    } else {
                        prop_assert_eq!(
                            d.line_number(id),
                            LineNumber::NotApplicable
                        );
                    }
                    // A later segment counts as the line it goes on with.
                    prop_assert_eq!(
                        d.line_holding(id),
                        LineNumber::Known(expect)
                    );
                }
                prop_assert_eq!(d.total_lines(), Some(expect));
                prop_assert_eq!(d.block_for_line(0), None);
                prop_assert_eq!(d.block_for_line(expect + 1), None);
            }

        }
    }
}
