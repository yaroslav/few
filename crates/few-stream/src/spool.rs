//! Standard input kept as it arrives. A `few-spool` thread copies the
//! stream into a [`SpoolStore`], an append-only [`ByteStore`]: the first
//! bytes in memory, the rest in a temporary file that never has a name left
//! behind, so documents, the line counter and search read it while it grows.
//! It reads only so far ahead of what readers asked for, as a pager reads a
//! pipe, so a producer with more to write waits on its full pipe.

mod chunk;

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use few_doc::{Refresh, catch_panic};

use crate::document::io_reason;
use crate::store::{ByteStore, CachedFile};
use crate::sync::{lock, read, write};
use chunk::Chunk;

/// Bytes the spooler reads at a time. Whatever one read gives is stored and
/// told at once, so a slow producer's lines show as they come.
const READ_SIZE: usize = 1 << 20;

/// Size of the memory part's chunks. A chunk is made at its full size and
/// never grows, so appending never moves bytes already stored.
const CHUNK: u64 = 1 << 20;

/// How often growth is told at most, unless [`Spool::report_every`] says
/// otherwise: each report wakes the viewer.
const REPORT_EVERY: Duration = Duration::from_millis(30);

/// The pipe size asked for on Linux: one read's worth.
#[cfg(target_os = "linux")]
const PIPE_SIZE: usize = READ_SIZE;

/// Which spool a store comes from: given by [`Spool::new`], known before the
/// spool starts (so whoever hears its reports can tell them apart from
/// another's), and kept by the store it starts ([`SpoolStore::id`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SpoolId(u64);

/// The last spool's number.
static SPOOLS: AtomicU64 = AtomicU64::new(0);

/// What a spooler tells as the stream comes in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spooled {
    /// `len` bytes have arrived; the store takes them in at its next
    /// [`refresh`](ByteStore::refresh).
    Grew {
        /// The bytes that have arrived so far.
        len: u64,
    },
    /// The stream ended, with `len` bytes; told once, and nothing is told
    /// after it. The store is complete once a refresh has taken them all in.
    Ended {
        /// Every byte the store will ever hold.
        len: u64,
        /// Why it ended early, for people (without OS error numbers): a read
        /// failed, or the bytes past the memory limit could not be kept.
        /// `None` at the end of the stream.
        error: Option<String>,
    },
}

/// Standard input as it arrives: an append-only [`ByteStore`] that a
/// spooler thread fills ([`Spool::start`]). The first bytes, up to
/// [`MEMORY_LIMIT`](Self::MEMORY_LIMIT) unless the spool says otherwise,
/// stay in memory; the rest goes to a temporary file that is unlinked as it
/// is made, read through the block cache a [`FileStore`](crate::FileStore)
/// uses.
///
/// It behaves like a file that grows: `len` is the bytes the last `refresh`
/// took in, and moves only there, so whoever refreshes knows every byte that
/// was readable before. `refresh` takes in what arrived since and says
/// `Grew` if anything did, never `Shrank`. Reads never go past `len` and
/// never see a byte half-written. [`is_complete`](ByteStore::is_complete) is
/// true once the stream ended and a refresh took in its last bytes. Any
/// thread may read or refresh at any time, but a store read by a document is
/// refreshed only through that document
/// ([`Document::refresh`](few_doc::Document::refresh)): the document learns
/// of growth from its own refresh.
///
/// The spooler reads only [`READ_AHEAD`](Self::READ_AHEAD) bytes (unless the
/// spool says otherwise) past the furthest byte readers asked for
/// ([`want`](Self::want)), and then waits, holding the producer back, until
/// one asks for more, or for everything ([`want_all`](Self::want_all)).
pub struct SpoolStore {
    /// The spool it comes from.
    id: SpoolId,
    /// Bytes that arrived: each is stored before the length that covers it.
    published: AtomicU64,
    /// Bytes taken in by the last `refresh`; never more than `published`.
    len: AtomicU64,
    /// Set when the stream ended, after its last bytes were published.
    ended: AtomicBool,
    /// Set when the spooler is stopped ([`SpoolStore::stop`]), under `told`:
    /// nothing more is stored or told.
    stopped: AtomicBool,
    /// What was told so far. The spooler stores what it read and tells it
    /// under this lock, and a stop takes it too.
    told: Mutex<Told>,
    /// Wakes the timer: growth waits, or nothing more is told.
    told_more: Condvar,
    /// Bytes before this offset are kept in memory, the rest in the file.
    limit: u64,
    /// The memory part, in chunks of [`CHUNK`] bytes (the last one shorter
    /// when the limit ends inside it), each mapped from the system, so it is
    /// given back as the store is dropped.
    memory: RwLock<Vec<Chunk>>,
    /// The bytes from `limit` on, once there are any.
    file: OnceLock<CachedFile>,
    /// How far past the furthest byte asked for the spooler reads.
    read_ahead: u64,
    /// What readers asked for.
    demand: Demand,
}

/// What readers of a spool asked for, and the spooler waiting for more of
/// it.
#[derive(Default)]
struct Demand {
    /// The furthest byte asked for; it only ever moves forward.
    asked: AtomicU64,
    /// Every byte is asked for.
    all: AtomicBool,
    /// Held to look at what is asked for and to wait, and to wake the
    /// waiter.
    lock: Mutex<()>,
    /// Wakes the spooler when more is asked for.
    more: Condvar,
}

impl Demand {
    /// Wakes the spooler if it waits for an ask. It looks at the asks under
    /// the same lock, so an ask made as it is about to wait is never missed.
    fn wake(&self) {
        let _held = lock(&self.lock);
        self.more.notify_one();
    }
}

impl SpoolStore {
    /// How many of the first bytes stay in memory, unless
    /// [`Spool::memory_limit`] says otherwise; the rest goes to a temporary
    /// file.
    pub const MEMORY_LIMIT: u64 = 64 << 20;

    /// How many bytes past the furthest byte asked for the spooler reads,
    /// unless [`Spool::read_ahead`] says otherwise.
    pub const READ_AHEAD: u64 = 64 << 20;

    fn new(id: SpoolId, limit: u64, read_ahead: u64) -> SpoolStore {
        SpoolStore {
            id,
            published: AtomicU64::new(0),
            len: AtomicU64::new(0),
            ended: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            told: Mutex::new(Told::default()),
            told_more: Condvar::new(),
            limit,
            memory: RwLock::new(Vec::new()),
            file: OnceLock::new(),
            read_ahead,
            demand: Demand::default(),
        }
    }

    /// The spool it comes from, as [`Spool::id`] said before it started.
    #[must_use]
    pub fn id(&self) -> SpoolId {
        self.id
    }

    /// Asks for the bytes up to `upto` (what a reader shows, or measures):
    /// the spooler reads on until it holds the read-ahead past the furthest
    /// byte asked for so far. An ask behind that one asks for nothing more.
    pub fn want(&self, upto: u64) {
        if self.demand.asked.fetch_max(upto, Ordering::AcqRel) < upto {
            self.demand.wake();
        }
    }

    /// While `all`, asks for every byte: the spooler reads on as fast as the
    /// stream comes, to its end. Taken back, it holds again the read-ahead
    /// past the furthest byte asked for (which it may have passed already).
    pub fn want_all(&self, all: bool) {
        if !all {
            self.demand.all.store(false, Ordering::Release);
        } else if !self.demand.all.swap(true, Ordering::AcqRel) {
            self.demand.wake();
        }
    }

    /// Whether the spooler holds back: the stream goes on, but it has read
    /// as far ahead as it reads, and waits for a reader to ask for more.
    #[must_use]
    pub fn holds_back(&self) -> bool {
        !self.ended.load(Ordering::Acquire)
            && !self.is_stopped()
            && self.room_to_read().is_none()
    }

    /// Stops the spooler: few is done with the stream. It lets go of its
    /// source at once when it waits for a reader to ask for more, else as
    /// soon as the read under way returns, whose bytes it drops; letting go
    /// of a pipe closes it, so a producer still writing is told so. Once
    /// this returns, nothing more is stored or told, the end neither (bytes
    /// being stored and told as it comes are first): what was stored stays,
    /// and the store is never complete. Its timer ends too, the stream
    /// ended or not.
    pub fn stop(&self) {
        let mut told = lock(&self.told);
        self.stopped.store(true, Ordering::Release);
        told.over = true;
        self.told_more.notify_all();
        drop(told);
        let _held = lock(&self.demand.lock);
        self.demand.more.notify_all();
    }

    /// Whether the spooler was stopped ([`SpoolStore::stop`]): nothing more
    /// is stored or told.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// How many bytes the spooler may read now, one read's worth at most;
    /// `None` when it must wait for an ask.
    fn room_to_read(&self) -> Option<usize> {
        if self.demand.all.load(Ordering::Acquire) {
            return Some(READ_SIZE);
        }
        let asked = self.demand.asked.load(Ordering::Acquire);
        let bound = asked.saturating_add(self.read_ahead);
        let room = bound.saturating_sub(self.published());
        (room > 0).then(|| {
            usize::try_from(room).map_or(READ_SIZE, |r| r.min(READ_SIZE))
        })
    }

    /// Waits until the spooler may read, and says how many bytes; `None`
    /// once it is stopped.
    fn wait_for_room(&self) -> Option<usize> {
        let mut held = lock(&self.demand.lock);
        loop {
            if self.is_stopped() {
                return None;
            }
            if let Some(room) = self.room_to_read() {
                return Some(room);
            }
            held = wait(self.demand.more.wait(held));
        }
    }

    /// The bytes held in memory, whether a refresh took them in yet or not:
    /// the first ones of the stream, up to the memory limit.
    #[must_use]
    pub fn in_memory(&self) -> u64 {
        read(&self.memory).iter().map(|c| c.len() as u64).sum()
    }

    /// The bytes that have arrived, taken in or not.
    fn published(&self) -> u64 {
        self.published.load(Ordering::Acquire)
    }

    /// Stores `bytes` after those published, then publishes them: those
    /// before the memory limit in memory, the rest with `keep_in_file`
    /// (given the offset they start at). When that fails, publishes those
    /// that were stored and returns its error.
    fn append<E>(
        &self,
        bytes: &[u8],
        keep_in_file: impl FnOnce(u64, &[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        // Only the spooler stores the length.
        let len = self.published.load(Ordering::Relaxed);
        let room = usize::try_from(self.limit.saturating_sub(len))
            .unwrap_or(usize::MAX);
        let (memory, rest) = bytes.split_at(bytes.len().min(room));
        self.keep_in_memory(len, memory);
        let mut end = len + memory.len() as u64;
        let kept = if rest.is_empty() {
            Ok(())
        } else {
            keep_in_file(end, rest)
        };
        if kept.is_ok() {
            end += rest.len() as u64;
        }
        // Released after the bytes, so a refresh that takes in the length
        // makes them visible to whoever reads it.
        self.published.store(end, Ordering::Release);
        kept
    }

    /// Copies `bytes`, which start at `at` and end by the memory limit, into
    /// the memory chunks.
    fn keep_in_memory(&self, mut at: u64, mut bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut chunks = write(&self.memory);
        while !bytes.is_empty() {
            let index = (at / CHUNK) as usize;
            let end = self.limit.min((index as u64 + 1) * CHUNK);
            if index == chunks.len() {
                // `at` is the chunk's start: the one before it is full.
                chunks.push(Chunk::with_capacity((end - at) as usize));
            }
            let n = bytes.len().min((end - at) as usize);
            chunks[index].extend_from_slice(&bytes[..n]);
            at += n as u64;
            bytes = &bytes[n..];
        }
    }

    /// The temporary file for the bytes past the memory limit, made in
    /// `temp_dir` the first time.
    fn temp_file(&self, temp_dir: &Path) -> io::Result<&CachedFile> {
        Ok(match self.file.get() {
            Some(file) => file,
            None => {
                let made = CachedFile::new(tempfile::tempfile_in(temp_dir)?);
                self.file.get_or_init(|| made)
            }
        })
    }

    /// Copies the stored bytes at `at` into `out`; all of them are in memory.
    fn copy_from_memory(&self, mut at: u64, mut out: &mut [u8]) {
        let chunks = read(&self.memory);
        while !out.is_empty() {
            let chunk = &chunks[(at / CHUNK) as usize];
            let within = (at % CHUNK) as usize;
            let n = (chunk.len() - within).min(out.len());
            out[..n].copy_from_slice(&chunk[within..within + n]);
            at += n as u64;
            out = &mut out[n..];
        }
    }

    /// Reads up to `buf.len()` bytes at `offset`, none past `len`: those in
    /// memory from there, those past the memory limit with `read_file` (given
    /// the file's length up to `len`, the offset in it and the buffer).
    fn read_with(
        &self,
        offset: u64,
        buf: &mut [u8],
        read_file: impl FnOnce(
            &CachedFile,
            u64,
            u64,
            &mut [u8],
        ) -> io::Result<usize>,
    ) -> io::Result<usize> {
        let len = self.len();
        if offset >= len {
            return Ok(0);
        }
        let want = usize::try_from(len - offset)
            .map_or(buf.len(), |left| left.min(buf.len()));
        let buf = &mut buf[..want];
        let in_memory = usize::try_from(self.limit.saturating_sub(offset))
            .map_or(want, |m| m.min(want));
        if in_memory > 0 {
            self.copy_from_memory(offset, &mut buf[..in_memory]);
        }
        if in_memory == want {
            return Ok(want);
        }
        // Always there: the file is made before a byte past the limit is
        // published, let alone taken in.
        let Some(file) = self.file.get() else {
            return Ok(in_memory);
        };
        let from = offset + in_memory as u64 - self.limit;
        let read =
            read_file(file, len - self.limit, from, &mut buf[in_memory..])?;
        Ok(in_memory + read)
    }
}

impl ByteStore for SpoolStore {
    fn len(&self) -> u64 {
        self.len.load(Ordering::Acquire)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.read_with(offset, buf, CachedFile::read_at)
    }

    fn read_direct(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.read_with(offset, buf, CachedFile::read_direct)
    }

    /// Takes in the bytes that arrived since the last call: `Grew` if any
    /// did, else `Unchanged`; never `Shrank`.
    fn refresh(&self) -> io::Result<Refresh> {
        let published = self.published();
        // The maximum, so two refreshes at once never move the length back.
        let old = self.len.fetch_max(published, Ordering::AcqRel);
        Ok(if published > old {
            Refresh::Grew
        } else {
            Refresh::Unchanged
        })
    }

    /// True once the stream ended and a refresh took in its last bytes.
    fn is_complete(&self) -> bool {
        // Once ended, nothing more is published.
        self.ended.load(Ordering::Acquire) && self.len() == self.published()
    }
}

/// Starts a spooler ([`Spool::start`]): how much of the stream stays in
/// memory, how far it reads ahead, how often growth is told, and where the
/// rest goes. Each one has an identity of its own ([`Spool::id`]), so none
/// is cloned.
#[derive(Debug)]
pub struct Spool {
    id: SpoolId,
    memory_limit: u64,
    read_ahead: u64,
    report_every: Duration,
    temp_dir: PathBuf,
    /// Bytes the store holds before the spooler reads any.
    first: Vec<u8>,
}

impl Default for Spool {
    fn default() -> Spool {
        Spool::new()
    }
}

impl Spool {
    /// [`SpoolStore::MEMORY_LIMIT`] bytes in memory, read
    /// [`SpoolStore::READ_AHEAD`] bytes ahead, growth told at most every
    /// 30 ms, the rest in the system's temporary directory
    /// ([`std::env::temp_dir`]).
    #[must_use]
    pub fn new() -> Spool {
        Spool {
            id: SpoolId(SPOOLS.fetch_add(1, Ordering::Relaxed) + 1),
            memory_limit: SpoolStore::MEMORY_LIMIT,
            read_ahead: SpoolStore::READ_AHEAD,
            report_every: REPORT_EVERY,
            temp_dir: std::env::temp_dir(),
            first: Vec::new(),
        }
    }

    /// Its identity, which the store it starts keeps: known before it
    /// starts, for the reports to carry.
    #[must_use]
    pub fn id(&self) -> SpoolId {
        self.id
    }

    /// Keeps the first `bytes` of the stream in memory.
    #[must_use]
    pub fn memory_limit(mut self, bytes: u64) -> Spool {
        self.memory_limit = bytes;
        self
    }

    /// Reads `bytes` past the furthest byte asked for
    /// ([`SpoolStore::want`]), and no more until more is asked for.
    #[must_use]
    pub fn read_ahead(mut self, bytes: u64) -> Spool {
        self.read_ahead = bytes;
        self
    }

    /// Tells growth at most once per `every`, besides the first and the end.
    #[must_use]
    pub fn report_every(mut self, every: Duration) -> Spool {
        self.report_every = every;
        self
    }

    /// Makes the temporary file for what does not fit in memory in `dir`.
    #[must_use]
    pub fn temp_dir(mut self, dir: PathBuf) -> Spool {
        self.temp_dir = dir;
        self
    }

    /// The store holds `bytes` before the spooler reads anything (the
    /// stream's first bytes, read already): [`start`](Spool::start) keeps
    /// them, and the first refresh takes them in. They are told with the
    /// spooler's first read, as its own bytes are.
    #[must_use]
    pub fn first(mut self, bytes: Vec<u8>) -> Spool {
        self.first = bytes;
        self
    }

    /// Copies `source` into a new store on a `few-spool` thread, reading
    /// up to 1 MiB at a time, and returns the store at once, holding the
    /// [`first`](Spool::first) bytes already. It reads no
    /// further than the read-ahead past the furthest byte asked for, unless
    /// everything is (see [`SpoolStore::want`]), and waits for an ask there.
    ///
    /// `report` hears of growth: the first bytes at once, then at most once
    /// per interval; growth that has to wait is told when the interval is
    /// over, even when the source is silent by then (from a
    /// `few-spool-timer` thread, made the first time growth waits). Then
    /// [`Spooled::Ended`] once, at the end of the source, when a read fails
    /// (an interrupted one is tried again; one that panics fails, as
    /// `reading it failed`), or when the bytes past the
    /// memory limit can't be kept (no temporary file, a write that fails: the
    /// reason says in which directory); what was stored stays, and the store
    /// is complete once a refresh took it in. Nobody waits for the thread:
    /// one blocked in a read that never returns, or waiting for an ask that
    /// never comes, lasts until the process exits.
    ///
    /// # Errors
    ///
    /// When the thread can't be started.
    pub fn start(
        self,
        source: impl Read + Send + 'static,
        report: impl Fn(Spooled) + Send + Sync + 'static,
    ) -> io::Result<Arc<SpoolStore>> {
        let store = Arc::new(SpoolStore::new(
            self.id,
            self.memory_limit,
            self.read_ahead,
        ));
        // Kept and published before the thread reads; one that could not
        // be kept ends the stream at once.
        let failed = store
            .append(&self.first, |at, rest| {
                keep_in_file(&store, &self.temp_dir, at, rest)
            })
            .err();
        let spooler = Spooler {
            store: Arc::clone(&store),
            reporter: Arc::new(Reporter {
                report,
                every: self.report_every,
            }),
            temp_dir: self.temp_dir,
            timer: false,
        };
        thread::Builder::new()
            .name("few-spool".into())
            .spawn(move || spooler.run(source, failed))?;
        Ok(store)
    }
}

/// The spooler thread's side: the store it fills and whom it tells.
struct Spooler<F> {
    store: Arc<SpoolStore>,
    reporter: Arc<Reporter<F>>,
    temp_dir: PathBuf,
    /// Whether the timer thread was started.
    timer: bool,
}

impl<F: Fn(Spooled) + Send + Sync + 'static> Spooler<F> {
    /// Copies `source` into the store until it ends or fails, as far as
    /// readers ask for, telling growth as it goes; then lets go of the source
    /// and tells the end (at once, when keeping the first bytes `failed`).
    /// Once stopped, it lets go of the source and tells nothing more (the
    /// stop ended the timer). A read that panics is caught: the thread never
    /// dies leaving the stream arriving for ever.
    fn run(mut self, mut source: impl Read, failed: Option<String>) {
        let error = failed.or_else(|| self.copy(&mut source));
        // Letting go of a pipe closes it.
        drop(source);
        self.reporter.ended(&self.store, error);
    }

    /// Copies `source` into the store until it ends (`None`), fails (why),
    /// or the spooler is stopped (`None`).
    fn copy(&mut self, source: &mut impl Read) -> Option<String> {
        let mut buf = vec![0; READ_SIZE];
        loop {
            let Some(room) = self.store.wait_for_room() else {
                break None;
            };
            let Ok(read) = catch_panic(|| source.read(&mut buf[..room]))
            else {
                break Some("reading it failed".to_owned());
            };
            match read {
                Ok(0) => break None,
                Ok(n) => match self.reporter.keep(
                    &self.store,
                    &buf[..n],
                    &self.temp_dir,
                ) {
                    Kept::Told => {}
                    Kept::Waits => self.start_timer(),
                    Kept::Stopped => break None,
                    Kept::Failed(why) => break Some(why),
                },
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => break Some(io_reason(&e)),
            }
        }
    }

    /// Starts the timer that tells growth that waits, once. If it can't be
    /// started, such growth is told with the next read, or the end.
    fn start_timer(&mut self) {
        if self.timer {
            return;
        }
        self.timer = true;
        let (reporter, store) =
            (Arc::clone(&self.reporter), Arc::clone(&self.store));
        let _ = thread::Builder::new()
            .name("few-spool-timer".into())
            .spawn(move || reporter.time(&store));
    }
}

/// Writes `bytes`, which start at `at` (past the memory limit), into the
/// spool's temporary file, made in `dir` the first time; says why not
/// otherwise, for people.
fn keep_in_file(
    store: &SpoolStore,
    dir: &Path,
    at: u64,
    bytes: &[u8],
) -> Result<(), String> {
    let cant_write = |e: io::Error| {
        format!("can't write to {}: {}", dir.display(), io_reason(&e))
    };
    let file = store.temp_file(dir).map_err(cant_write)?;
    file.append(at - store.limit, bytes).map_err(cant_write)
}

/// Tells growth and the end, in order, from the spooler and its timer,
/// under the store's `told` lock.
struct Reporter<F> {
    report: F,
    every: Duration,
}

/// What was told so far.
#[derive(Default)]
struct Told {
    /// The length told last.
    len: u64,
    /// When growth was told last; `None` before it ever was.
    at: Option<Instant>,
    /// Growth waits for the timer.
    waiting: bool,
    /// Nothing more is told: the end was, or the spooler was stopped.
    over: bool,
}

/// What came of keeping bytes the spooler read.
enum Kept {
    /// They are stored, and told.
    Told,
    /// They are stored; telling them waits for the timer.
    Waits,
    /// The spooler was stopped: they are dropped.
    Stopped,
    /// Some could not be kept, and why (the rest are stored).
    Failed(String),
}

impl<F: Fn(Spooled)> Reporter<F> {
    /// Stores `bytes` in `store` (those past the memory limit in a file in
    /// `dir`) and tells the growth now, unless growth was told less than an
    /// interval ago: then it waits for the timer, which is woken only when
    /// growth starts waiting, not for each read while it waits. Under the
    /// lock a stop takes, so nothing is stored or told once it was stopped.
    fn keep(&self, store: &SpoolStore, bytes: &[u8], dir: &Path) -> Kept {
        let mut told = lock(&store.told);
        if store.is_stopped() {
            return Kept::Stopped;
        }
        // Only the bytes past the memory limit can fail to be kept.
        let kept = store
            .append(bytes, |at, rest| keep_in_file(store, dir, at, rest));
        if let Err(why) = kept {
            return Kept::Failed(why);
        }
        let len = store.published();
        let now = Instant::now();
        if told
            .at
            .is_some_and(|at| now.duration_since(at) < self.every)
        {
            if !told.waiting {
                told.waiting = true;
                store.told_more.notify_one();
            }
            return Kept::Waits;
        }
        self.tell(&mut told, len, now);
        Kept::Told
    }

    /// Tells growth to `len`, at `now`.
    fn tell(&self, told: &mut Told, len: u64, now: Instant) {
        told.len = len;
        told.at = Some(now);
        told.waiting = false;
        (self.report)(Spooled::Grew { len });
    }

    /// Marks the stream ended and tells the end, unless the spooler was
    /// stopped. Under the same lock as every `Grew`, so none is told once
    /// the store can be complete.
    fn ended(&self, store: &SpoolStore, error: Option<String>) {
        let mut told = lock(&store.told);
        if told.over {
            return;
        }
        store.ended.store(true, Ordering::Release);
        told.over = true;
        (self.report)(Spooled::Ended {
            len: store.published(),
            error,
        });
        store.told_more.notify_one();
    }

    /// The timer: tells growth that waits once its interval is over, until
    /// nothing more is told (the end was, or the spooler stopped).
    fn time(&self, store: &SpoolStore) {
        let mut told = lock(&store.told);
        while !told.over {
            let now = Instant::now();
            // Growth waits only after growth was told.
            let due = told.at.map_or(now, |at| at + self.every);
            told = if !told.waiting {
                wait(store.told_more.wait(told))
            } else if now < due {
                wait(store.told_more.wait_timeout(told, due - now)).0
            } else {
                self.tell(&mut told, store.published(), now);
                told
            };
        }
    }
}

/// What a condition variable wait gives back, even if a panicking holder
/// poisoned the lock.
fn wait<T>(woken: Result<T, PoisonError<T>>) -> T {
    woken.unwrap_or_else(PoisonError::into_inner)
}

/// Asks for a 1 MiB pipe behind standard input on Linux, so a fast producer
/// is held up on a full pipe less often. Does nothing elsewhere, or when
/// stdin is no pipe (the request is only a request: errors are ignored).
pub fn enlarge_pipe(stdin: &io::Stdin) {
    #[cfg(target_os = "linux")]
    {
        let _ = rustix::pipe::fcntl_setpipe_size(stdin, PIPE_SIZE);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = stdin;
}
