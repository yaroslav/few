//! What is read of a book's text, shared by every view of it: the units kept,
//! those asked for, whether the book has any text, and the worker that reads
//! them beside the viewer.

use std::collections::{BTreeMap, HashSet};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lru::LruCache;

use super::{ReadUnit, UnitPlace, UnitReader, block_id};
use crate::background::{Notify, Progress};
use crate::headings::{Heading, HeadingAt};
use crate::ids::BlockId;
use crate::rendered::Rendered;

/// The most headings found in the units read kept, of all of them: units read
/// past it add none.
const MOST_FOUND: usize = 1 << 16;

/// The text read of a book's units: kept for the last units read (a search's
/// reads excepted), read when asked for, newest first, by a worker beside the
/// viewer.
pub struct Units<R: UnitReader> {
    inner: Mutex<Inner<R>>,
    /// Wakes a reader waiting for something to read.
    more: Condvar,
    /// Wakes those waiting for a unit or for the census.
    came: Condvar,
}

struct Inner<R: UnitReader> {
    /// The units kept, the least recently used first to go:
    /// [`UnitReader::KEPT_UNITS`] of them and [`UnitReader::KEPT_BYTES`] at
    /// most, but for those on screen.
    cache: LruCache<u32, Arc<R::Read>>,
    /// The bytes the units kept hold.
    cache_bytes: usize,
    /// The units the view shows now, as it last said: no unit read pushes
    /// them out of what is kept, whatever their bytes.
    on_screen: Option<RangeInclusive<u32>>,
    /// Units asked for, the newest last.
    wanted: Vec<u32>,
    /// Units a view showed in place of their text: it is told when each
    /// comes.
    handed_out: HashSet<u32>,
    /// Units the view was told came, which it shows as before until it takes
    /// the news in: what it laid out of them holds until it hears.
    told: HashSet<u32>,
    /// Units being read now.
    reading: Vec<u32>,
    census: Census,
    /// The unit asked for last.
    last_asked: Option<u32>,
    /// The units either side of the last asked that a worker read: each once,
    /// so units read beside it never push each other out over and over.
    beside: Vec<u32>,
    /// How many workers run.
    workers: usize,
    /// Whether a helper runs: a reader of what is asked while no worker does.
    helper: bool,
    /// Whom to tell when a unit handed out comes: the worker's, while one
    /// runs.
    notify: Option<Notify>,
    /// Each unit's blocks in the text view, its rule's place and what it says
    /// (the empty lines around its rule aside), once its text was kept; 0
    /// before. Kept for good, so the view's blocks never go back to a
    /// placeholder.
    blocks: Vec<u32>,
    /// Whether a thread looks for whether the book has text.
    census_running: bool,
    /// The headings of each unit read that shows any, for good: a book's
    /// headings when it has no contents of its own. [`MOST_FOUND`] of them in
    /// all at most.
    found: BTreeMap<u32, Box<[Heading]>>,
    /// How many headings `found` holds.
    found_count: usize,
    /// Those headings in order, made when asked for after they changed.
    found_list: Option<Arc<[Heading]>>,
    /// How the viewer shows the units' pictures and tables.
    looks: Looks,
}

/// How the viewer shows a book's pictures and tables, kept so units read
/// later show alike.
#[derive(Default)]
struct Looks {
    /// Every picture as its one line, or as a picture; unset until the viewer
    /// says.
    pictures_as_lines: Option<bool>,
    /// Tables at their widest, or fitted to the width; unset until the viewer
    /// says.
    tables_widest: Option<bool>,
    /// Pictures that can't be drawn: by unit, each one's block in its unit
    /// and why.
    failed: BTreeMap<u32, Vec<(BlockId, Box<str>)>>,
}

impl Looks {
    /// Shows unit `u`'s pictures and tables (`rendered`) as the viewer asked:
    /// whether that changed any block.
    fn apply(&self, u: u32, rendered: &dyn Rendered) -> bool {
        let mut changed = false;
        if let Some(lines) = self.pictures_as_lines {
            changed |= rendered.pictures_as_lines(lines);
        }
        if let Some(widest) = self.tables_widest {
            changed |= rendered.set_tables_widest(widest);
        }
        for (id, reason) in self.failed.get(&u).into_iter().flatten() {
            changed |= rendered.picture_failed(*id, reason);
        }
        changed
    }
}

/// Whether any unit has text: the units are looked at from the first until
/// one has some.
struct Census {
    /// The first unit not known to have none.
    next: u32,
    answer: Option<bool>,
    /// Whether someone asked, so a helper takes it up.
    asked: bool,
}

/// Who reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// The worker of a view: it reads what is asked, then the census, then
    /// the units either side of the last asked, then waits.
    Worker,
    /// A thread started for what is asked while no worker runs: it ends once
    /// that is read.
    Helper,
    /// A thread that only looks for whether the book has text, and ends once
    /// that is known.
    Census,
}

impl<R: UnitReader> Inner<R> {
    /// Keeps `read` as unit `u`'s text, the units read longest ago going past
    /// the bound of units or bytes: never `u` itself, nor one on screen (the
    /// units the view shows, and those it was told came, which it shows until
    /// it takes that in).
    fn put(&mut self, u: u32, read: Arc<R::Read>) {
        let bytes = read.bytes();
        if let Some((_, gone)) = self.cache.push(u, read) {
            self.cache_bytes -= gone.bytes();
        }
        self.cache_bytes += bytes;
        while self.cache_bytes > R::KEPT_BYTES
            || self.cache.len() > R::KEPT_UNITS
        {
            let on_screen = |k: &u32| {
                self.on_screen
                    .as_ref()
                    .is_some_and(|units| units.contains(k))
                    || self.told.contains(k)
            };
            let Some(&gone) = self
                .cache
                .iter()
                .rev()
                .map(|(k, _)| k)
                .find(|&k| *k != u && !on_screen(k))
            else {
                break;
            };
            if let Some(gone) = self.cache.pop(&gone) {
                self.cache_bytes -= gone.bytes();
            }
        }
    }

    /// Whether the units on screen already hold more than may be kept.
    fn screen_full(&self) -> bool {
        let Some(units) = &self.on_screen else {
            return false;
        };
        let mut bytes = 0usize;
        for u in units.clone() {
            if let Some(read) = self.cache.peek(&u) {
                bytes = bytes.saturating_add(read.bytes());
                if bytes > R::KEPT_BYTES {
                    return true;
                }
            }
        }
        false
    }

    fn ask(&mut self, u: u32) {
        self.wanted.retain(|&wanted| wanted != u);
        self.wanted.push(u);
        if self.last_asked != Some(u) {
            self.beside.clear();
        }
        self.last_asked = Some(u);
    }

    /// Keeps `found`, unit `u`'s headings, unless that unit's are kept
    /// already or they would pass [`MOST_FOUND`].
    fn keep_found(&mut self, u: u32, found: Vec<Heading>) {
        if found.is_empty()
            || self.found.contains_key(&u)
            || self.found_count + found.len() > MOST_FOUND
        {
            return;
        }
        self.found_count += found.len();
        self.found.insert(u, found.into_boxed_slice());
        self.found_list = None;
    }

    /// The next unit `role` reads in a book of `count` units, if any.
    fn job(&mut self, role: Role, count: u32) -> Option<u32> {
        let cache = &self.cache;
        self.wanted.retain(|&u| u < count && !cache.contains(&u));
        if role != Role::Census
            && let Some(&u) =
                self.wanted.iter().rev().find(|u| !self.reading.contains(u))
        {
            self.wanted.retain(|&wanted| wanted != u);
            return Some(u);
        }
        if self.census.answer.is_none()
            && (role == Role::Worker || self.census.asked)
        {
            while self.census.next < count {
                let next = self.census.next;
                match self.cache.peek(&next) {
                    // A unit with text, or one whose text was refused (too
                    // large, too slow, damaged): text that could not be read
                    // is text, so the viewer shows the unit's reason rather
                    // than calling the book textless.
                    Some(read)
                        if read.has_text() || read.failed().is_some() =>
                    {
                        self.census.answer = Some(true);
                        break;
                    }
                    Some(_) => self.census.next += 1,
                    None if self.reading.contains(&next) => break,
                    None => return Some(next),
                }
            }
            if self.census.next >= count && self.census.answer.is_none() {
                self.census.answer = Some(false);
            }
        }
        // Nothing beside the screen while what it shows fills what may be
        // kept.
        if role == Role::Worker
            && !self.screen_full()
            && let Some(asked) = self.last_asked
        {
            let around = [asked.checked_add(1), asked.checked_sub(1)];
            let beside = around.into_iter().flatten().find(|&u| {
                u < count
                    && !self.cache.contains(&u)
                    && !self.reading.contains(&u)
                    && !self.beside.contains(&u)
            });
            self.beside.extend(beside);
            return beside;
        }
        None
    }
}

impl<R: UnitReader> Units<R> {
    /// The text of a book of `count` units, none read yet.
    #[must_use]
    pub fn new(count: u32) -> Units<R> {
        Units {
            inner: Mutex::new(Inner {
                cache: LruCache::unbounded(),
                cache_bytes: 0,
                on_screen: None,
                wanted: Vec::new(),
                handed_out: HashSet::new(),
                told: HashSet::new(),
                reading: Vec::new(),
                census: Census {
                    next: 0,
                    answer: None,
                    asked: false,
                },
                last_asked: None,
                beside: Vec::new(),
                workers: 0,
                helper: false,
                notify: None,
                blocks: vec![0; count as usize],
                census_running: false,
                found: BTreeMap::new(),
                found_count: 0,
                found_list: None,
                looks: Looks::default(),
            }),
            more: Condvar::new(),
            came: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner<R>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Unit `u`'s text, when it is kept.
    #[must_use]
    pub fn cached(&self, u: u32) -> Option<Arc<R::Read>> {
        self.lock().cache.get(&u).cloned()
    }

    /// Unit `u`'s text, when it is kept, kept no longer for being looked at.
    pub(super) fn peeked(&self, u: u32) -> Option<Arc<R::Read>> {
        self.lock().cache.peek(&u).cloned()
    }

    /// How many blocks unit `u` has in the text view, its rule's place and
    /// what it says (a unit whose text failed says one thing: why), the empty
    /// lines around its rule aside, once its text was kept and the view took
    /// in that it came; `None` before.
    #[must_use]
    pub fn blocks(&self, u: u32) -> Option<u32> {
        let inner = self.lock();
        if inner.told.contains(&u) {
            return None;
        }
        let blocks = *inner.blocks.get(u as usize)?;
        (blocks > 0).then_some(blocks)
    }

    /// Unit `u`'s text as the text view shows it: kept, and the view took in
    /// that it came (see [`take_remade`](Units::take_remade)).
    #[must_use]
    pub fn shown(&self, u: u32) -> Option<Arc<R::Read>> {
        let mut inner = self.lock();
        if inner.told.contains(&u) {
            return None;
        }
        inner.cache.get(&u).cloned()
    }

    /// Whether the text view shows unit `u`'s text now: kept, and the view
    /// took in that it came (see [`take_remade`](Units::take_remade)).
    #[must_use]
    pub fn is_shown(&self, u: u32) -> bool {
        let inner = self.lock();
        !inner.told.contains(&u) && inner.cache.contains(&u)
    }

    /// Whether the view was told unit `u` came, and shows it as before until
    /// it takes that in.
    pub(super) fn was_told(&self, u: u32) -> bool {
        self.lock().told.contains(&u)
    }

    /// The view took in [`Progress::Remade`] for unit `u`: from now on it
    /// shows the unit's text.
    pub fn take_remade(&self, u: u32) {
        self.lock().told.remove(&u);
    }

    /// The text view shows `units` now: what is kept of them stays kept while
    /// they show, whatever their bytes, and only units off screen go to make
    /// room. Those not kept are asked for, and told of when they come.
    pub fn showing(&self, units: RangeInclusive<u32>) {
        let mut inner = self.lock();
        let mut asked = false;
        for u in units.clone() {
            if !inner.cache.contains(&u) && !inner.told.contains(&u) {
                inner.handed_out.insert(u);
                inner.ask(u);
                asked = true;
            }
        }
        inner.on_screen = Some(units);
        drop(inner);
        if asked {
            self.more.notify_all();
        }
    }

    /// The headings found in the units read so far (whether kept or not), in
    /// order: unit by unit, each unit's in reading order, each where its
    /// block starts.
    #[must_use]
    pub fn found_headings(&self) -> Arc<[Heading]> {
        let mut inner = self.lock();
        if let Some(list) = &inner.found_list {
            return Arc::clone(list);
        }
        let list: Arc<[Heading]> =
            inner.found.values().flatten().cloned().collect();
        inner.found_list = Some(Arc::clone(&list));
        list
    }

    /// Keeps `read`, unit `u`'s text read without keeping it (by a search
    /// that found something there), as a read that kept it would.
    pub fn keep(&self, u: u32, read: Arc<R::Read>) {
        self.came_in(u, read, true, false);
    }

    /// Asks for `u`: a worker reads it next (the unit asked for last first).
    pub fn want(&self, u: u32) {
        self.lock().ask(u);
        self.more.notify_all();
    }

    /// A view showed something in place of `u`'s text: asks for it, and the
    /// worker tells [`Progress::Remade`] with the view's blocks of that unit
    /// when it comes. A unit off screen (laid out ahead) is not asked for
    /// while those on screen fill what may be kept: read then, it could only
    /// push out another read the same way; it is asked for once it shows
    /// ([`showing`](Units::showing)).
    pub fn hand_out(&self, u: u32) {
        let mut inner = self.lock();
        inner.handed_out.insert(u);
        if inner.screen_full()
            && !inner.on_screen.as_ref().is_some_and(|on| on.contains(&u))
        {
            return;
        }
        inner.ask(u);
        drop(inner);
        self.more.notify_all();
    }

    /// Unit `u`'s text: kept, else read now on the calling thread, which
    /// needs the stack [`UnitReader::reading_thread`] says. What is read is
    /// kept only when `keep`, so a search that reads its way through the
    /// units pushes none of those shown out; one kept is kept as recently
    /// used. Past the last unit, nothing.
    pub fn read(&self, reader: &R, u: u32, keep: bool) -> Arc<R::Read> {
        self.read_while(reader, u, keep, &|| false)
            .expect("a reading always wanted ends")
    }

    /// Unit `u`'s text as [`read`](Units::read) gives it, read only while
    /// `unwanted` says no: once it says yes, reading gives up, keeps nothing
    /// and gives `None`.
    pub fn read_while(
        &self,
        reader: &R,
        u: u32,
        keep: bool,
        unwanted: &dyn Fn() -> bool,
    ) -> Option<Arc<R::Read>> {
        let known = {
            let mut inner = self.lock();
            if keep {
                inner.cache.get(&u).cloned()
            } else {
                inner.cache.peek(&u).cloned()
            }
        };
        if let Some(known) = known {
            return Some(known);
        }
        if u >= reader.count() {
            return Some(Arc::new(R::Read::default()));
        }
        let mut asked = Some(u);
        let mut read = None;
        reader.read_units(
            &mut || asked.take(),
            &mut |_, came| read = came,
            unwanted,
        );
        let read = Arc::new(read?);
        self.came_in(u, Arc::clone(&read), keep, false);
        Some(read)
    }

    /// Unit `u`'s text: kept, else asked for first and waited for up to
    /// `wait`. With no worker running, a thread of its own reads it.
    pub fn soon(
        &self,
        reader: &Arc<R>,
        u: u32,
        wait: Duration,
    ) -> Option<Arc<R::Read>> {
        let deadline = Instant::now() + wait;
        let mut inner = self.lock();
        if let Some(known) = inner.cache.get(&u) {
            return Some(Arc::clone(known));
        }
        if u >= reader.count() {
            return None;
        }
        inner.ask(u);
        self.help(&mut inner, reader);
        self.more.notify_all();
        loop {
            if let Some(known) = inner.cache.get(&u) {
                return Some(Arc::clone(known));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            inner = self
                .came
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Whether any unit has text ([`ReadUnit::has_text`]), waiting up to
    /// `wait` for the units to be looked at from the first: `None` while that
    /// isn't known. With no worker running, a thread of its own looks.
    pub fn has_text(&self, reader: &Arc<R>, wait: Duration) -> Option<bool> {
        let deadline = Instant::now() + wait;
        let mut inner = self.lock();
        if let Some(answer) = inner.census.answer {
            return Some(answer);
        }
        inner.census.asked = true;
        if !inner.census_running {
            self.help(&mut inner, reader);
        }
        self.more.notify_all();
        loop {
            if let Some(answer) = inner.census.answer {
                return Some(answer);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            inner = self
                .came
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The worker: reads the units asked for, the newest first, then looks
    /// for whether the book has text, then reads one unit either side of the
    /// last asked, then waits for more; it tells `notify`
    /// [`Progress::Remade`] for each unit handed out as it comes. Ends once
    /// `stop` is set and it is woken ([`wake`](Units::wake)). Run it on a
    /// thread [`UnitReader::reading_thread`] describes.
    pub fn work(&self, reader: &R, stop: &AtomicBool, notify: &Notify) {
        let came = {
            let mut inner = self.lock();
            inner.workers += 1;
            inner.notify = Some(Arc::clone(notify));
            let cache = &inner.cache;
            // Units handed out that came while no worker ran, and units told
            // of that the view never took in (a view since made anew): told
            // again.
            let came: Vec<u32> = inner
                .handed_out
                .iter()
                .copied()
                .filter(|u| cache.contains(u))
                .collect();
            for u in came {
                inner.handed_out.remove(&u);
                inner.told.insert(u);
            }
            let mut told: Vec<u32> = inner.told.iter().copied().collect();
            told.sort_unstable();
            told
        };
        for u in came {
            notify(remade(u));
        }
        let _working = Working(self);
        self.serve(reader, Role::Worker, Some(stop));
    }

    /// Looks for whether the book has text, from its first unit until one has
    /// some, and ends once that is known or `stop` is set (woken by
    /// [`wake`](Units::wake)). Run it on a thread
    /// [`UnitReader::reading_thread`] describes.
    pub fn look_for_text(&self, reader: &R, stop: &AtomicBool) {
        {
            let mut inner = self.lock();
            inner.census.asked = true;
            inner.census_running = true;
        }
        let _looking = Looking(self);
        self.serve(reader, Role::Census, Some(stop));
    }

    /// Wakes the worker, so it sees its stop flag.
    pub fn wake(&self) {
        let _inner = self.lock();
        self.more.notify_all();
    }

    /// Starts a helper when neither a worker nor a helper runs.
    fn help(&self, inner: &mut Inner<R>, reader: &Arc<R>) {
        if inner.workers > 0 || inner.helper {
            return;
        }
        inner.helper = true;
        let reading = Arc::clone(reader);
        let (name, stack) = reader.reading_thread();
        let started = std::thread::Builder::new()
            .name(name.to_owned())
            .stack_size(stack)
            .spawn(move || {
                reading.layer().serve(&reading, Role::Helper, None)
            });
        if started.is_err() {
            inner.helper = false;
        }
    }

    /// Reads what `role` reads until there is nothing left (a helper) or
    /// `stop` is set (a worker), the reader reading one unit after another as
    /// it reads best.
    fn serve(&self, reader: &R, role: Role, stop: Option<&AtomicBool>) {
        let unwanted =
            || stop.is_some_and(|stop| stop.load(Ordering::SeqCst));
        reader.read_units(
            &mut || self.next(reader, role, stop),
            &mut |u, read| match read {
                Some(read) => self.came_in(u, Arc::new(read), true, true),
                // Given up on, unread: no longer wanted.
                None => self.lock().reading.retain(|&p| p != u),
            },
            &unwanted,
        );
    }

    /// The next unit `role` reads, marked as being read; waits for one when a
    /// worker.
    fn next(
        &self,
        reader: &R,
        role: Role,
        stop: Option<&AtomicBool>,
    ) -> Option<u32> {
        let mut inner = self.lock();
        loop {
            if stop.is_some_and(|stop| stop.load(Ordering::SeqCst)) {
                return None;
            }
            let decided = inner.census.answer.is_some();
            let job = inner.job(role, reader.count());
            if !decided && inner.census.answer.is_some() {
                self.came.notify_all();
            }
            if let Some(u) = job {
                inner.reading.push(u);
                return Some(u);
            }
            match role {
                Role::Helper => {
                    inner.helper = false;
                    return None;
                }
                Role::Census => return None,
                Role::Worker => {
                    inner = self
                        .more
                        .wait(inner)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }

    /// Unit `u`'s text came (`marked` as being read when a reader took it
    /// up): its pictures and tables shown as the viewer asked, kept or not;
    /// kept when `keep`, taken into the census, and told to the worker's view
    /// when it was handed out.
    fn came_in(&self, u: u32, read: Arc<R::Read>, keep: bool, marked: bool) {
        let found = found_headings(u, &*read);
        let tell = {
            let mut inner = self.lock();
            inner.keep_found(u, found);
            if marked
                && let Some(at) = inner.reading.iter().position(|&p| p == u)
            {
                inner.reading.swap_remove(at);
            }
            // A unit with text, or one whose text was refused, is text (see
            // `job`): the census answers "has text" rather than passing it by
            // as textless.
            if read.has_text() || read.failed().is_some() {
                inner.census.answer.get_or_insert(true);
            } else if u == inner.census.next {
                inner.census.next += 1;
            }
            let told =
                keep && inner.notify.is_some() && inner.handed_out.remove(&u);
            if told {
                inner.told.insert(u);
            }
            // Kept or not: a search reading it finds what the view would
            // show.
            if let Some(rendered) = read.rendered() {
                inner.looks.apply(u, &*rendered);
            }
            if keep {
                if let Some(blocks) = inner.blocks.get_mut(u as usize) {
                    *blocks = blocks_shown(&*read);
                }
                inner.put(u, read);
            }
            told.then(|| inner.notify.clone()).flatten()
        };
        self.came.notify_all();
        self.more.notify_all();
        if let Some(notify) = tell {
            notify(remade(u));
        }
    }

    /// Shows every picture as its one line, or as a picture, in the units
    /// kept and those read later: whether that changed any block shown now.
    pub(super) fn set_pictures_as_lines(&self, lines: bool) -> bool {
        let mut inner = self.lock();
        inner.looks.pictures_as_lines = Some(lines);
        each_rendered(&inner, |_, rendered| rendered.pictures_as_lines(lines))
    }

    /// Shows the tables at their widest, or fitted to the width, in the units
    /// kept and those read later: whether that changed any block shown now.
    pub(super) fn set_tables_widest(&self, widest: bool) -> bool {
        let mut inner = self.lock();
        inner.looks.tables_widest = Some(widest);
        each_rendered(&inner, |_, rendered| {
            rendered.set_tables_widest(widest)
        })
    }

    /// Picture `id` of unit `u` (its block in its unit) can't be drawn, for
    /// `reason`: from now on, and whenever the unit is read again, it is its
    /// one line saying so. Whether that changed it.
    pub(super) fn picture_failed(
        &self,
        u: u32,
        id: BlockId,
        reason: &str,
    ) -> bool {
        let mut inner = self.lock();
        let failed = inner.looks.failed.entry(u).or_default();
        if !failed.iter().any(|(known, _)| *known == id) {
            failed.push((id, reason.into()));
        }
        let kept = inner.cache.peek(&u).and_then(|read| read.rendered());
        kept.is_some_and(|rendered| rendered.picture_failed(id, reason))
    }
}

/// Calls `each` with every unit kept that has pictures or tables: whether any
/// call said it changed something.
fn each_rendered<R: UnitReader>(
    inner: &Inner<R>,
    mut each: impl FnMut(u32, &dyn Rendered) -> bool,
) -> bool {
    let mut changed = false;
    for (&u, read) in inner.cache.iter() {
        if let Some(rendered) = read.rendered() {
            changed |= each(u, &*rendered);
        }
    }
    changed
}

/// How many blocks `read` makes in the text view, the empty lines around its
/// rule aside: its rule's place and its blocks, or its rule's place and why
/// its text couldn't be read.
fn blocks_shown(read: &impl ReadUnit) -> u32 {
    if read.failed().is_some() {
        2
    } else {
        1 + u32::try_from(read.len()).unwrap_or(u32::MAX - 1)
    }
}

/// Unit `u`'s headings as `read` shows them, each where its block starts.
fn found_headings(u: u32, read: &impl ReadUnit) -> Vec<Heading> {
    let headings =
        read.headings()
            .into_iter()
            .map(|(level, n, title)| Heading {
                level,
                at: HeadingAt::Unit(UnitPlace {
                    unit: u,
                    y: read.place_of(n, 0),
                }),
                title,
            });
    headings.collect()
}

/// The text view's blocks of unit `u`, made anew.
fn remade(u: u32) -> Progress {
    Progress::Remade {
        blocks: block_id(u, 0).0..(u64::from(u) + 1) << 32,
    }
}

/// A census running, until it is dropped.
struct Looking<'a, R: UnitReader>(&'a Units<R>);

impl<R: UnitReader> Drop for Looking<'_, R> {
    fn drop(&mut self) {
        self.0.lock().census_running = false;
    }
}

/// A worker running, until it is dropped.
struct Working<'a, R: UnitReader>(&'a Units<R>);

impl<R: UnitReader> Drop for Working<'_, R> {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.workers -= 1;
        if inner.workers == 0 {
            inner.notify = None;
        }
    }
}
