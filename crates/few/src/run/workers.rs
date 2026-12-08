//! The threads that feed the loop: input, signals, line counting,
//! highlighting, searches, image decoding, looking for the files
//! references name and running the `LESSOPEN` preprocessor, and how
//! standard input's spooler reaches it.
//!
//! Each sends [`Event`]s on the loop's channel and stops quietly once nobody
//! listens. Search threads are recoverable: a panic in one becomes a
//! [`AppEvent::WorkerFailed`] message, never a broken terminal.

use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use few_doc::{
    Anchor, Background, Cancel, Direction, Document, Flow, Match, Notify,
    Progress, Query,
};
use few_stream::{Spool, SpoolId, Spooled};
use few_term::platform::{self, Tty};
use few_term::{
    Decoder, Input, mark_thread_recoverable, take_recovered_panics,
};

use super::{Event, Preprocess};
use crate::app::{AppEvent, DecodeJob, LinkCheck, Remade, Remake, SearchJob};
use crate::lessopen::{MadeRun, Stopper};

// ---- input ----

/// Where the input thread reads from: the terminal, or a script in tests.
pub(super) trait Source {
    /// [`Tty::read_timeout`]: `Ok(0)` when `timeout` passed without input,
    /// an error once the terminal is gone.
    fn read_timeout(
        &self,
        buf: &mut [u8],
        timeout: Option<Duration>,
    ) -> io::Result<usize>;

    /// [`Tty::pauses_ended`]: how many times reading resumed after a
    /// program had the terminal. The default is never.
    fn pauses_ended(&self) -> u64 {
        0
    }
}

impl Source for Tty {
    fn read_timeout(
        &self,
        buf: &mut [u8],
        timeout: Option<Duration>,
    ) -> io::Result<usize> {
        Tty::read_timeout(self, buf, timeout)
    }

    fn pauses_ended(&self) -> u64 {
        Tty::pauses_ended(self)
    }
}

pub(super) fn spawn_input(tty: Tty, tx: Sender<Event>) -> io::Result<()> {
    thread::Builder::new()
        .name("few-input".into())
        .spawn(move || input_loop(&tty, &tx))?;
    Ok(())
}

/// Reads and decodes keys, wheel events and replies: while the
/// decoder holds an incomplete sequence, a read waits only its timeout and
/// then resolves it, unless a program had the terminal meanwhile (the
/// editor): what was held was typed for it, and goes. The first read after
/// a program had the terminal (in that read or before it) sends
/// [`Event::InputResumed`] before what it read. Ends with
/// [`Event::InputClosed`] when the terminal goes away (or the loop panics),
/// and as soon as nobody listens.
pub(super) fn input_loop(src: &impl Source, tx: &Sender<Event>) {
    /// Says the input closed however the loop ends, a panic included, so
    /// the pager never waits for keys that cannot come.
    struct Closing<'a>(&'a Sender<Event>);
    impl Drop for Closing<'_> {
        fn drop(&mut self) {
            let _ = self.0.send(Event::InputClosed);
        }
    }
    let _closing = Closing(tx);
    let mut decoder = Decoder::new();
    let mut buf = [0u8; 4096];
    let mut inputs: Vec<Input> = Vec::new();
    let mut pauses = src.pauses_ended();
    loop {
        let read = src.read_timeout(&mut buf, decoder.pending_timeout());
        let now = src.pauses_ended();
        if now != pauses {
            pauses = now;
            decoder = Decoder::new();
            if tx.send(Event::InputResumed).is_err() {
                return;
            }
        }
        match read {
            Ok(0) => decoder.flush_pending(&mut inputs),
            Ok(n) => decoder.feed(&buf[..n], &mut inputs),
            Err(_) => return,
        }
        for input in inputs.drain(..) {
            if tx.send(Event::App(AppEvent::Input(input))).is_err() {
                return;
            }
        }
    }
}

// ---- signals ----

/// Window size changes, suspend and terminate requests from outside.
pub(super) fn spawn_signals(tx: Sender<Event>) -> io::Result<()> {
    platform::spawn_signal_thread(move |signal| {
        let _ = tx.send(Event::Signal(signal));
    })
}

// ---- standard input ----

/// What the spooler of `spool`, for the open file `file`, tells, as the
/// event the app takes it in by.
pub(crate) fn stream_event(
    file: usize,
    spool: SpoolId,
    report: Spooled,
) -> AppEvent {
    match report {
        Spooled::Grew { .. } => AppEvent::StreamGrew { file },
        Spooled::Ended { error, .. } => {
            AppEvent::StreamEnded { file, spool, error }
        }
    }
}

/// The spooler of `spool`, for the open file `file`, tells the loop, which
/// wakes for each report; once nobody listens, nobody is told.
pub(super) fn spool_reports(
    tx: Sender<Event>,
    file: usize,
    spool: SpoolId,
) -> impl Fn(Spooled) + Send + Sync + 'static {
    move |report| {
        let _ = tx.send(Event::App(stream_event(file, spool, report)));
    }
}

// ---- the LESSOPEN preprocessor ----

/// Gives the file at `given` to the `LESSOPEN` preprocessor through
/// `preprocess`, for the open file and run `(file, run)`, on a thread of its
/// own, until `stopper` stops it; holds `alive` until it ends. What it made
/// comes as [`AppEvent::Preprocessed`] before anything the spooler of its
/// text tells (the app must have the text's view first), and nothing comes
/// once it is stopped. A panic is its failure, with the panic's message.
pub(super) fn spawn_preprocess(
    preprocess: Arc<dyn Preprocess>,
    (file, run): (usize, u64),
    given: PathBuf,
    stopper: Stopper,
    tx: Sender<Event>,
    alive: Option<Sender<()>>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("few-lessopen-rerun".into())
        .spawn(move || {
            let _alive = alive;
            mark_thread_recoverable();
            let told = Arc::new(AfterTheAnswer::new(tx.clone()));
            let spool = |spool: Spool, text| {
                let (told, id) = (Arc::clone(&told), spool.id());
                spool.start(text, move |spooled| {
                    told.tell(Event::App(stream_event(file, id, spooled)));
                })
            };
            let runs_lessopen = || {
                let _ =
                    tx.send(Event::App(AppEvent::LessopenRuns { file, run }));
            };
            let remake = catch_unwind(AssertUnwindSafe(|| {
                preprocess.remake(&given, &stopper, &spool, &runs_lessopen)
            }))
            .unwrap_or_else(|_| {
                let panics = take_recovered_panics();
                let reason =
                    panics.last().map_or("it panicked", String::as_str);
                Some(Remake::failed(reason.to_owned()))
            });
            let answer = remake.map(|remake| {
                let outcome = Remade::new(remake);
                Event::App(AppEvent::Preprocessed { file, run, outcome })
            });
            told.answered(answer);
        })?;
    Ok(())
}

/// What the spoolers of a run's text tell, held until the run's answer is
/// sent, then told in order after it. A report never waits for the run: a
/// spooler tells under its store's lock, which stopping that spooler takes,
/// so a report waiting on the run while the run stopped its spooler would
/// wait for ever. Each side holds the lock here only to send or keep.
struct AfterTheAnswer {
    tx: Sender<Event>,
    /// What waits for the answer; `None` once it was sent.
    held: Mutex<Option<Vec<Event>>>,
}

impl AfterTheAnswer {
    fn new(tx: Sender<Event>) -> AfterTheAnswer {
        AfterTheAnswer {
            tx,
            held: Mutex::new(Some(Vec::new())),
        }
    }

    /// Tells `event` once the answer was sent, at once after that.
    fn tell(&self, event: Event) {
        let mut held =
            self.held.lock().unwrap_or_else(PoisonError::into_inner);
        match held.as_mut() {
            Some(waiting) => waiting.push(event),
            None => _ = self.tx.send(event),
        }
    }

    /// Sends `answer` (none for a run that was stopped), then what waited
    /// for it.
    fn answered(&self, answer: Option<Event>) {
        let mut held =
            self.held.lock().unwrap_or_else(PoisonError::into_inner);
        for event in answer.into_iter().chain(held.take().unwrap_or_default())
        {
            let _ = self.tx.send(event);
        }
    }
}

/// Closes `made` on a thread of its own (see [`MadeRun::close`]), holding
/// `alive` until it is done.
pub(super) fn spawn_close(
    made: MadeRun,
    alive: Option<Sender<()>>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("few-lessopen-close".into())
        .spawn(move || {
            let _alive = alive;
            made.close();
        })?;
    Ok(())
}

// ---- line counting ----

/// Starts counting the lines of file `file`: progress arrives
/// as [`AppEvent::Indexed`] (a PDF's text view, which reads its pages' text
/// instead, tells [`AppEvent::Remade`]), a failure as
/// [`AppEvent::WorkerFailed`]. The
/// counting thread's `Started` makes its panics recoverable:
/// few-stream reports them as failures, so the terminal stays as it is.
pub(super) fn start_indexing(
    doc: &dyn Document,
    file: usize,
    tx: Sender<Event>,
) -> Option<Background> {
    let notify: Notify = Arc::new(move |progress| {
        let event = match progress {
            Progress::Started => {
                // This runs on the counting thread itself.
                mark_thread_recoverable();
                return;
            }
            Progress::Indexed { upto, total } => {
                AppEvent::Indexed { file, upto, total }
            }
            // A PDF's text view reads its pages' text on this worker.
            Progress::Remade { blocks } => AppEvent::Remade { file, blocks },
            // Counting lines never reports styling.
            Progress::Styled { .. } => return,
            Progress::Failed(reason) => {
                // The reason already carries any panic's text; drop the
                // recorded copy so a later worker does not report it.
                let _ = take_recovered_panics();
                AppEvent::WorkerFailed(reason)
            }
        };
        let _ = tx.send(Event::App(event));
    });
    doc.start_background(notify)
}

// ---- highlighting ----

/// Starts carrying the styler's state through file `file`: progress arrives
/// as [`AppEvent::Styled`], a failure as [`AppEvent::StylingFailed`]. Like
/// the line counter, the highlighter's thread makes its panics recoverable
/// when it starts; a panic in its styler is caught and reported as a failure.
pub(super) fn start_styling(
    doc: &dyn Document,
    file: usize,
    tx: Sender<Event>,
) -> Option<Background> {
    let notify: Notify = Arc::new(move |progress| {
        let event = match progress {
            Progress::Started => {
                // This runs on the highlighter's thread itself.
                mark_thread_recoverable();
                return;
            }
            Progress::Styled { upto, .. } => AppEvent::Styled { file, upto },
            Progress::Failed(reason) => {
                AppEvent::StylingFailed { file, reason }
            }
            // Highlighting never reports counted lines or blocks made anew.
            Progress::Indexed { .. } | Progress::Remade { .. } => return,
        };
        let _ = tx.send(Event::App(event));
    });
    doc.start_styling(notify)
}

// ---- searching ----

/// A cancel for a search of `generation`, unless a newer request already
/// superseded it (then it is never started). Only the loop's thread moves the
/// counter, so it cannot change between the check and the snapshot.
pub(super) fn cancel_for(
    generation: u64,
    counter: &Arc<AtomicU64>,
) -> Option<Cancel> {
    (counter.load(Ordering::SeqCst) == generation)
        .then(|| Cancel::new(counter.clone()))
}

pub(super) fn spawn_search(
    doc: Arc<dyn Document>,
    generation: u64,
    job: SearchJob,
    cancel: Cancel,
    tx: Sender<Event>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("few-search".into())
        .spawn(move || {
            search_thread(&*doc, generation, &job, &cancel, &tx)
        })?;
    Ok(())
}

/// Runs `job` and reports its results; a panic is reported as a failure.
/// A search that was superseded meanwhile reports nothing.
pub(super) fn search_thread(
    doc: &dyn Document,
    generation: u64,
    job: &SearchJob,
    cancel: &Cancel,
    tx: &Sender<Event>,
) {
    mark_thread_recoverable();
    let events = catch_unwind(AssertUnwindSafe(|| {
        results(doc, generation, job, cancel)
    }))
    .unwrap_or_else(|_| {
        let panics = take_recovered_panics();
        // The newest is this thread's own panic.
        let reason = panics.last().map_or("it panicked", String::as_str);
        vec![AppEvent::WorkerFailed(format!("Search failed: {reason}"))]
    });
    if cancel.is_cancelled() {
        return;
    }
    for event in events {
        if tx.send(Event::App(event)).is_err() {
            return;
        }
    }
}

/// The events that report `job`: a find's hit (if any) and its end, or a
/// count's total.
fn results(
    doc: &dyn Document,
    generation: u64,
    job: &SearchJob,
    cancel: &Cancel,
) -> Vec<AppEvent> {
    match job {
        SearchJob::Find {
            query,
            from,
            dir,
            wrap,
        } => match find(doc, query, *from, *dir, *wrap, cancel) {
            Some((m, wrapped)) => vec![
                AppEvent::SearchHit { generation, m },
                AppEvent::SearchDone {
                    generation,
                    total: 1,
                    wrapped: wrapped.then_some(*dir),
                },
            ],
            None => vec![AppEvent::SearchDone {
                generation,
                total: 0,
                wrapped: None,
            }],
        },
        SearchJob::FromTheTop { query, until } => {
            let mut hit = None;
            if let Some(first) = doc.first() {
                let top = Anchor::start(first);
                let forward = Direction::Forward;
                doc.search_until(
                    query,
                    top,
                    *until,
                    forward,
                    cancel,
                    &mut keep_first(&mut hit),
                );
            }
            let done = AppEvent::SearchDone {
                generation,
                total: u64::from(hit.is_some()),
                wrapped: hit.is_some().then_some(Direction::Forward),
            };
            let hit = hit.map(|m| AppEvent::SearchHit { generation, m });
            hit.into_iter().chain([done]).collect()
        }
        SearchJob::Count { query } => vec![AppEvent::SearchDone {
            generation,
            total: count(doc, query, cancel),
            wrapped: None,
        }],
    }
}

/// The first match from `from` in `dir`, and whether it was found after
/// wrapping. With `wrap`, a search that finds nothing up to the end goes on
/// from the other end and stops where it began, so it covers exactly what
/// the first pass did not: before `from` going forward, from `from` on
/// going backward.
pub(super) fn find(
    doc: &dyn Document,
    query: &Query,
    from: Anchor,
    dir: Direction,
    wrap: bool,
    cancel: &Cancel,
) -> Option<(Match, bool)> {
    let mut hit = None;
    doc.search(query, from, dir, cancel, &mut keep_first(&mut hit));
    if let Some(m) = hit {
        return Some((m, false));
    }
    let from_the_top = dir == Direction::Forward
        && doc.first().map(Anchor::start) == Some(from);
    if !wrap || from_the_top || cancel.is_cancelled() {
        return None;
    }
    let restart = match dir {
        Direction::Forward => Anchor::start(doc.first()?),
        Direction::Backward => Anchor::end(doc.last()?),
    };
    doc.search_until(
        query,
        restart,
        from,
        dir,
        cancel,
        &mut keep_first(&mut hit),
    );
    hit.map(|m| (m, true))
}

/// A search callback that keeps the first match in `hit` and stops.
fn keep_first(hit: &mut Option<Match>) -> impl FnMut(Match) -> Flow + '_ {
    move |m| {
        *hit = Some(m);
        Flow::Stop
    }
}

/// Matches in the whole document.
pub(super) fn count(
    doc: &dyn Document,
    query: &Query,
    cancel: &Cancel,
) -> u64 {
    let Some(first) = doc.first() else {
        return 0;
    };
    let mut total = 0;
    doc.search(
        query,
        Anchor::start(first),
        Direction::Forward,
        cancel,
        &mut |_| {
            total += 1;
            Flow::Continue
        },
    );
    total
}

// ---- images ----

/// Decodes and encodes `job`'s image (or reads its frames) on a thread of
/// its own: what comes of it arrives as an event. When no thread can be
/// started, the job's failure, for the caller to handle.
pub(super) fn spawn_decode(
    job: DecodeJob,
    tx: Sender<Event>,
) -> Result<(), AppEvent> {
    let job = Arc::new(job);
    let running = Arc::clone(&job);
    thread::Builder::new()
        .name("few-image".into())
        .spawn(move || decode_thread(&running, &tx))
        .map(drop)
        .map_err(|e| job.failed(format!("can't start decoding: {e}")))
}

/// Runs `job` and sends what came of it; a panic is its failure, with the
/// panic's message.
pub(super) fn decode_thread(job: &DecodeJob, tx: &Sender<Event>) {
    mark_thread_recoverable();
    let event =
        catch_unwind(AssertUnwindSafe(|| job.run())).unwrap_or_else(|_| {
            let panics = take_recovered_panics();
            // The newest is this thread's own panic.
            let reason = panics.last().map_or("it panicked", String::as_str);
            job.failed(reason.to_owned())
        });
    let _ = tx.send(Event::App(event));
}

// ---- references to files ----

/// Starts the thread that looks for the files references name (see
/// [`checker_loop`]); checks are sent to the returned end. The app keeps
/// what waits for its answers bounded.
pub(super) fn spawn_link_checker(
    tx: Sender<Event>,
) -> io::Result<Sender<LinkCheck>> {
    let (checks, wanted) = crossbeam_channel::unbounded::<LinkCheck>();
    thread::Builder::new()
        .name("few-links".into())
        .spawn(move || checker_loop(&wanted, &tx, check_link))?;
    Ok(checks)
}

/// Answers each check `wanted` brings with what `look` finds, as
/// [`AppEvent::LinkChecked`], the newest first: the references of the
/// screen shown now come before those scrolled past. Ends once nobody
/// sends or listens. Its panics are recoverable: one in a check answers
/// that check with nothing found.
pub(super) fn checker_loop(
    wanted: &Receiver<LinkCheck>,
    tx: &Sender<Event>,
    look: impl Fn(&LinkCheck) -> Option<PathBuf>,
) {
    mark_thread_recoverable();
    let mut pending = Vec::new();
    loop {
        if pending.is_empty() {
            match wanted.recv() {
                Ok(check) => pending.push(check),
                Err(_) => return,
            }
        }
        pending.extend(wanted.try_iter());
        let Some(check) = pending.pop() else {
            continue;
        };
        let found = catch_unwind(AssertUnwindSafe(|| look(&check)))
            .unwrap_or_else(|_| {
                // Nothing to say but that nothing was found.
                let _ = take_recovered_panics();
                None
            });
        let answer = AppEvent::LinkChecked {
            file: check.file,
            generation: check.generation,
            text: check.text,
            found,
        };
        if tx.send(Event::App(answer)).is_err() {
            return;
        }
    }
}

/// The first of `check`'s candidates that is a regular file (a link to it
/// is followed), as its canonical path. A folder, a pipe or a device is no
/// file to link to; nothing is ever opened, so a named pipe can't make the
/// check wait.
pub(super) fn check_link(check: &LinkCheck) -> Option<PathBuf> {
    check.candidates.iter().find_map(|path| {
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file())
            .then(|| std::fs::canonicalize(path).ok())
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize};

    use crossbeam_channel::{Receiver, unbounded};
    use few_doc::{Block, BlockId, CaseMode, LineNumber, Refresh};
    use few_fmt_text::PlainStyler;
    use few_stream::{MemStore, StreamDocument};
    use few_term::{KeyCode, KeyEvent};

    use super::*;

    // ---- a document that can misbehave ----

    /// Numbered lines that count searches; it may panic while searching.
    struct Probe {
        inner: StreamDocument<PlainStyler>,
        searches: AtomicUsize,
        /// `(from, until)` of each bounded search.
        bounded: Mutex<Vec<(Anchor, Anchor)>>,
        panics: bool,
    }

    impl Probe {
        /// Lines counted (at once: the text is small), for `line`.
        fn new(text: &[u8]) -> Probe {
            let inner = StreamDocument::new(
                Arc::new(MemStore::new(text.to_vec())),
                PlainStyler,
            );
            drop(inner.start_background(Arc::new(|_| {})));
            Probe {
                inner,
                searches: AtomicUsize::new(0),
                bounded: Mutex::new(Vec::new()),
                panics: false,
            }
        }
    }

    impl Document for Probe {
        fn first(&self) -> Option<BlockId> {
            self.inner.first()
        }
        fn last(&self) -> Option<BlockId> {
            self.inner.last()
        }
        fn next(&self, id: BlockId) -> Option<BlockId> {
            self.inner.next(id)
        }
        fn prev(&self, id: BlockId) -> Option<BlockId> {
            self.inner.prev(id)
        }
        fn block(&self, id: BlockId) -> Arc<Block> {
            self.inner.block(id)
        }
        fn seek_fraction(&self, f: f64) -> Option<BlockId> {
            self.inner.seek_fraction(f)
        }
        fn fraction(&self, id: BlockId) -> f64 {
            self.inner.fraction(id)
        }
        fn line_number(&self, id: BlockId) -> LineNumber {
            self.inner.line_number(id)
        }
        fn block_for_line(&self, line: u64) -> Option<BlockId> {
            self.inner.block_for_line(line)
        }
        fn total_lines(&self) -> Option<u64> {
            self.inner.total_lines()
        }
        fn len_bytes(&self) -> u64 {
            self.inner.len_bytes()
        }
        fn is_complete(&self) -> bool {
            true
        }
        fn refresh(&self) -> Refresh {
            Refresh::Unchanged
        }
        fn take_error(&self) -> Option<String> {
            None
        }
        fn search(
            &self,
            q: &Query,
            from: Anchor,
            dir: Direction,
            cancel: &Cancel,
            on_hit: &mut dyn FnMut(Match) -> Flow,
        ) {
            self.searches.fetch_add(1, Ordering::SeqCst);
            assert!(!self.panics, "probe exploded");
            self.inner.search(q, from, dir, cancel, on_hit);
        }
        fn search_until(
            &self,
            q: &Query,
            from: Anchor,
            until: Anchor,
            dir: Direction,
            cancel: &Cancel,
            on_hit: &mut dyn FnMut(Match) -> Flow,
        ) {
            self.bounded.lock().unwrap().push((from, until));
            self.inner.search_until(q, from, until, dir, cancel, on_hit);
        }
        fn start_background(&self, notify: Notify) -> Option<Background> {
            self.inner.start_background(notify)
        }
    }

    /// `line 1` … `line 30`: "7" matches lines 7, 17 and 27.
    fn thirty() -> Probe {
        let text: String = (1..=30).map(|i| format!("line {i}\n")).collect();
        Probe::new(text.as_bytes())
    }

    fn query(pattern: &str) -> Query {
        Query::new(pattern, CaseMode::Sensitive).unwrap()
    }

    fn live() -> Cancel {
        Cancel::new(Arc::new(AtomicU64::new(0)))
    }

    fn app_events(rx: &Receiver<Event>) -> Vec<AppEvent> {
        rx.try_iter()
            .map(|e| match e {
                Event::App(e) => e,
                other => panic!("not an app event: {other:?}"),
            })
            .collect()
    }

    // ---- finding and counting ----

    // ---- the search thread ----

    /// Runs `job` as generation 5 on a thread of its own (it marks its
    /// thread recoverable, which must not be the test's).
    fn search_on(
        doc: Probe,
        job: SearchJob,
        cancel: &Cancel,
    ) -> Vec<AppEvent> {
        let (tx, rx) = unbounded();
        std::thread::scope(|s| {
            s.spawn(|| search_thread(&doc, 5, &job, cancel, &tx));
        });
        app_events(&rx)
    }

    /// A cancel whose generation has already moved on.
    fn superseded() -> Cancel {
        let generation = Arc::new(AtomicU64::new(0));
        let cancel = Cancel::new(generation.clone());
        generation.store(1, Ordering::SeqCst);
        cancel
    }

    #[test]
    fn a_panicking_search_is_reported_as_a_failure_unless_superseded() {
        let panicking = || Probe {
            panics: true,
            ..thirty()
        };
        let job = || SearchJob::Count { query: query("7") };
        let events = search_on(panicking(), job(), &live());
        let [AppEvent::WorkerFailed(msg)] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert!(msg.starts_with("Search failed: probe exploded"), "{msg}");
        assert_eq!(search_on(panicking(), job(), &superseded()), []);
    }

    // ---- decoding ----

    // ---- references to files ----

    #[cfg(unix)]
    #[test]
    fn the_link_checker_takes_regular_files_only() {
        let dir = std::env::temp_dir()
            .join(format!("few-link-checker-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("d")).unwrap();
        std::fs::write(dir.join("a.rs"), "fn main() {}\n").unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(dir.join("pipe"))
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo");
        let at = |candidates: &[&str]| LinkCheck {
            file: 0,
            generation: 0,
            text: "x".into(),
            candidates: candidates.iter().map(|c| dir.join(c)).collect(),
        };
        let canonical = std::fs::canonicalize(dir.join("a.rs")).unwrap();
        assert_eq!(check_link(&at(&["a.rs"])), Some(canonical.clone()));
        assert_eq!(check_link(&at(&["d/../a.rs"])), Some(canonical.clone()));
        // A folder, a named pipe (opening one waits for its writer), a
        // device, and nothing at all are no files to link to.
        for candidates in [&["d"][..], &["pipe"], &["missing"]] {
            assert_eq!(check_link(&at(candidates)), None, "{candidates:?}");
        }
        let device = LinkCheck {
            candidates: vec![PathBuf::from("/dev/null")],
            ..at(&[])
        };
        assert_eq!(check_link(&device), None);
        // The first candidate that is a file.
        assert_eq!(
            check_link(&at(&["missing", "d", "pipe", "a.rs"])),
            Some(canonical)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- line counting ----

    // ---- the input thread ----

    enum Step {
        Data(Vec<u8>),
        Timeout,
        /// Reading was paused and resumed during the read (a program had
        /// the terminal), which then brought these bytes (none: it timed
        /// out).
        Paused(Vec<u8>),
        /// These bytes, then a pause that begins and ends before the next
        /// read: right after the reader next looks at the count.
        ThenPaused(Vec<u8>),
    }

    /// Plays reads back, then reports the terminal gone; records the
    /// timeout each read asked for.
    struct Script {
        steps: RefCell<VecDeque<Step>>,
        timeouts: RefCell<Vec<Option<Duration>>>,
        pauses: Cell<u64>,
        /// A pause ends once the reader has looked at the count.
        pause_after_look: Cell<bool>,
    }

    impl Script {
        fn new(steps: impl IntoIterator<Item = Step>) -> Script {
            Script {
                steps: RefCell::new(steps.into_iter().collect()),
                timeouts: RefCell::new(Vec::new()),
                pauses: Cell::new(0),
                pause_after_look: Cell::new(false),
            }
        }
    }

    impl Source for Script {
        fn read_timeout(
            &self,
            buf: &mut [u8],
            timeout: Option<Duration>,
        ) -> io::Result<usize> {
            self.timeouts.borrow_mut().push(timeout);
            let bytes = match self.steps.borrow_mut().pop_front() {
                Some(Step::Data(bytes)) => bytes,
                Some(Step::Timeout) => Vec::new(),
                Some(Step::Paused(bytes)) => {
                    self.pauses.set(self.pauses.get() + 1);
                    bytes
                }
                Some(Step::ThenPaused(bytes)) => {
                    self.pause_after_look.set(true);
                    bytes
                }
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
            };
            buf[..bytes.len()].copy_from_slice(&bytes);
            Ok(bytes.len())
        }

        fn pauses_ended(&self) -> u64 {
            let seen = self.pauses.get();
            if self.pause_after_look.take() {
                self.pauses.set(seen + 1);
            }
            seen
        }
    }

    fn inputs(rx: &Receiver<Event>) -> Vec<Event> {
        rx.try_iter().collect()
    }

    fn key(k: KeyEvent) -> Event {
        Event::App(AppEvent::Input(Input::Key(k)))
    }

    #[test]
    fn input_read_after_a_program_had_the_terminal_comes_after_a_marker() {
        // What few read before handing the terminal to an editor comes
        // before the marker, what it reads once it has the terminal back
        // after it, whether the pause fell in a read or between two. What
        // the decoder held of a sequence (a lone ESC, an `ESC [`) was typed
        // for the editor: it is neither an Esc key for few nor the start
        // of what few reads next.
        let script = Script::new([
            Step::Data(b"e\x1b".to_vec()),
            Step::Paused(Vec::new()),
            Step::Data(b"j\x1b[".to_vec()),
            Step::Paused(b"k".to_vec()),
            Step::ThenPaused(b"q\x1b".to_vec()),
            Step::Timeout,
            Step::Data(b"G\x1b".to_vec()),
            Step::Timeout,
        ]);
        let (tx, rx) = unbounded();
        input_loop(&script, &tx);
        assert_eq!(
            inputs(&rx),
            [
                key(KeyEvent::char('e')),
                Event::InputResumed,
                key(KeyEvent::char('j')),
                Event::InputResumed,
                key(KeyEvent::char('k')),
                key(KeyEvent::char('q')),
                Event::InputResumed,
                key(KeyEvent::char('G')),
                key(KeyEvent::plain(KeyCode::Esc)),
                Event::InputClosed
            ]
        );
    }
}
