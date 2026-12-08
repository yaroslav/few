//! Standard input kept as it arrives: a spooler thread copies a source into a
//! store that readers, documents and the line counter use while it is still
//! growing.

use std::io::{self, Read};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use few_doc::{BlockId, Document, Refresh, StyledLine, Styler};
use few_stream::{ByteStore, Spool, Spooled, StreamDocument};
use proptest::prelude::*;

/// How long a test waits for the spooler before it gives up.
const PATIENCE: Duration = Duration::from_secs(30);

/// What a scripted source does next.
enum Step {
    /// The bytes one write of the producer gave.
    Bytes(Vec<u8>),
    /// The producer is silent for a while.
    Pause(Duration),
    /// The read fails.
    Fail(io::Error),
}

/// A source that yields the steps sent to it, one write's bytes per read (cut
/// to the reader's buffer), and waits for the next step when it has none; it
/// ends once its sender is gone.
struct Script {
    steps: mpsc::Receiver<Step>,
    write: Vec<u8>,
    at: usize,
}

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.at < self.write.len() {
                let n = (self.write.len() - self.at).min(buf.len());
                buf[..n].copy_from_slice(&self.write[self.at..self.at + n]);
                self.at += n;
                return Ok(n);
            }
            match self.steps.recv() {
                Ok(Step::Bytes(bytes)) => (self.write, self.at) = (bytes, 0),
                Ok(Step::Pause(pause)) => thread::sleep(pause),
                Ok(Step::Fail(e)) => return Err(e),
                Err(_) => return Ok(0),
            }
        }
    }
}

/// A source the test feeds as it goes, and the sender that feeds it.
fn script() -> (mpsc::Sender<Step>, Script) {
    let (feed, steps) = mpsc::channel();
    let source = Script {
        steps,
        write: Vec::new(),
        at: 0,
    };
    (feed, source)
}

/// A source that yields `steps`, then ends.
fn scripted(steps: Vec<Step>) -> Script {
    let (feed, source) = script();
    for step in steps {
        feed.send(step).unwrap();
    }
    source
}

/// A report callback, and where its reports arrive.
fn reports() -> (
    impl Fn(Spooled) + Send + Sync + 'static,
    mpsc::Receiver<Spooled>,
) {
    let (tx, rx) = mpsc::channel();
    (move |r| tx.send(r).unwrap(), rx)
}

fn next_report(rx: &mpsc::Receiver<Spooled>) -> Spooled {
    rx.recv_timeout(PATIENCE).expect("the spooler reports")
}

/// The reports up to the end of the stream, which is the last: the spooler
/// lets go of the callback (its threads are done).
fn to_the_end(rx: &mpsc::Receiver<Spooled>) -> Vec<Spooled> {
    let told = told_in_all(rx);
    assert!(
        matches!(told.last(), Some(Spooled::Ended { .. })),
        "{told:?}"
    );
    told
}

/// The reports that came, once the spooler let go of its callbacks.
fn told_in_all(rx: &mpsc::Receiver<Spooled>) -> Vec<Spooled> {
    let mut told = Vec::new();
    loop {
        match rx.recv_timeout(PATIENCE) {
            Ok(report) => told.push(report),
            Err(RecvTimeoutError::Disconnected) => return told,
            Err(RecvTimeoutError::Timeout) => {
                panic!("the spooler still holds its callbacks")
            }
        }
    }
}

/// `len` bytes from `seed`, none of them zero, so a byte never written stands
/// out.
fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % 255) as u8 + 1
        })
        .collect()
}

/// Reads `range` of `store` in pieces of up to `piece` bytes, through its
/// cache or around it, stopping at the first read that gives nothing.
fn read(
    store: &dyn ByteStore,
    range: Range<u64>,
    piece: usize,
    direct: bool,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0; piece];
    let mut at = range.start;
    while at < range.end {
        let want = piece.min((range.end - at) as usize);
        let n = if direct {
            store.read_direct(at, &mut buf[..want])
        } else {
            store.read_at(at, &mut buf[..want])
        }
        .expect("the store reads");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        at += n as u64;
    }
    out
}

/// Waits until `done` holds and says when it did.
fn wait_for(done: impl Fn() -> bool) -> Instant {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "gave up waiting");
        thread::sleep(Duration::from_millis(1));
    }
    Instant::now()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    /// Whatever the writes and however little stays in memory (none, part of
    /// a chunk, more than one chunk), the store gives the stream back byte
    /// for byte, through the cache and around it, and holds exactly the bytes
    /// up to the limit in memory. Growth is reported in order, then the end
    /// once, with every byte.
    #[test]
    fn bytes_come_back_as_they_were_written(
        writes in prop::collection::vec(
            prop_oneof![0usize..=64, 0usize..=70_000, 0usize..=3 << 20],
            0..6,
        ),
        limit in
            prop_oneof![0u64..=64 << 10, (1u64 << 20) - 5..=(2 << 20) + 5],
        piece in 1_000usize..=300_000,
        seed in any::<u64>(),
    ) {
        let input = bytes(seed, writes.iter().sum());
        let total = input.len() as u64;
        let mut steps = Vec::new();
        let mut at = 0;
        for write in &writes {
            steps.push(Step::Bytes(input[at..at + write].to_vec()));
            at += write;
        }
        let (report, rx) = reports();
        let store = Spool::new()
            .memory_limit(limit)
            .start(scripted(steps), report)
            .unwrap();

        let told = to_the_end(&rx);
        let (end, grew) = told.split_last().unwrap();
        prop_assert_eq!(
            end,
            &Spooled::Ended {
                len: total,
                error: None
            }
        );
        let lens: Vec<u64> = grew
            .iter()
            .map(|r| match r {
                Spooled::Grew { len } => *len,
                other => panic!("{other:?} before the end"),
            })
            .collect();
        prop_assert!(
            lens.windows(2).all(|w| w[0] < w[1]),
            "growth goes forward: {:?}",
            lens
        );
        prop_assert!(lens.iter().all(|&len| len <= total));
        prop_assert_eq!(
            lens.is_empty(),
            input.is_empty(),
            "growth is told when there is some"
        );

        // Nothing was refreshed: the store holds nothing yet, and is complete
        // only when the stream was empty.
        prop_assert_eq!(store.len(), 0);
        prop_assert_eq!(store.is_complete(), input.is_empty());
        let grew = if input.is_empty() {
            Refresh::Unchanged
        } else {
            Refresh::Grew
        };
        prop_assert_eq!(store.refresh().unwrap(), grew);
        prop_assert!(store.is_complete());
        prop_assert!(
            read(&*store, 0..total + 5, piece, false) == input,
            "read through the cache"
        );
        prop_assert!(
            read(&*store, 0..total + 5, piece, true) == input,
            "read around the cache"
        );
        prop_assert_eq!(store.in_memory(), total.min(limit));
    }
}

/// Readers racing the spooler and refreshing as they go, through the cache
/// and around it, only ever see bytes that were written, every one of them up
/// to the length the store took in, and none past it, whatever arrived since.
#[test]
fn readers_never_see_past_what_was_published() {
    let input = bytes(11, 3 << 20);
    let (feed, source) = script();
    let (report, rx) = reports();
    // The memory part ends inside the line counter's and the cache's blocks.
    let store = Spool::new()
        .memory_limit(100_000)
        .start(source, report)
        .unwrap();
    let input = Arc::new(input);
    let reading = Arc::new(Barrier::new(3));
    let readers = [false, true].map(|direct| {
        let (store, input, reading) =
            (Arc::clone(&store), Arc::clone(&input), Arc::clone(&reading));
        thread::spawn(move || {
            let mut rounds = 0;
            loop {
                let complete = store.is_complete();
                store.refresh().unwrap();
                let len = store.len();
                let from = len.saturating_sub(150_000);
                let got = read(&*store, from..len + 100_000, 70_000, direct);
                let end = from + got.len() as u64;
                assert!(
                    end >= len,
                    "a read stops short of the length taken in"
                );
                // The other reader may have refreshed meanwhile.
                assert!(
                    end <= store.len(),
                    "a read goes past the length taken in"
                );
                let wrong = got
                    .iter()
                    .zip(&input[from as usize..])
                    .position(|(a, b)| a != b);
                assert_eq!(wrong, None, "bytes differ from byte {from} on");
                rounds += 1;
                if rounds == 1 {
                    reading.wait();
                }
                if complete {
                    return rounds;
                }
            }
        })
    });

    // Both readers are at it before the first byte comes.
    reading.wait();
    let mut at = 0;
    for i in 0usize.. {
        if at == input.len() {
            break;
        }
        let write = (i * 7919 % 40_000 + 1).min(input.len() - at);
        feed.send(Step::Bytes(input[at..at + write].to_vec()))
            .unwrap();
        if i % 8 == 0 {
            feed.send(Step::Pause(Duration::from_micros(200))).unwrap();
        }
        at += write;
    }
    drop(feed);
    for reader in readers {
        assert!(reader.join().unwrap() > 2);
    }
    to_the_end(&rx);
    assert!(read(&*store, 0..store.len(), 1 << 20, false) == *input);
}

/// A failed read ends the stream: what came before stays, and the end says
/// why, the way people read it. An interrupted read is only tried again.
#[test]
fn a_stream_that_ends_early_keeps_what_came_its_overflow_file_has_no_name() {
    let failures = [
        (io::Error::other("disk gone"), "disk gone"),
        (io::Error::from_raw_os_error(5), "Input/output error"),
    ];
    for (error, why) in failures {
        let source = scripted(vec![
            Step::Bytes(b"one\n".to_vec()),
            Step::Fail(io::ErrorKind::Interrupted.into()),
            Step::Bytes(b"two\n".to_vec()),
            Step::Fail(error),
            Step::Bytes(b"never\n".to_vec()),
        ]);
        let (report, rx) = reports();
        // The second write goes past memory, into the file.
        let store =
            Spool::new().memory_limit(5).start(source, report).unwrap();

        let told = to_the_end(&rx);
        assert_eq!(
            told.last(),
            Some(&Spooled::Ended {
                len: 8,
                error: Some(why.to_owned())
            })
        );
        assert_eq!(store.refresh().unwrap(), Refresh::Grew);
        assert!(store.is_complete());
        assert_eq!(read(&*store, 0..100, 100, false), b"one\ntwo\n");
    }

    // What does not fit in memory goes to a temporary file that has no name
    // from the start, so nothing is ever left in the directory.
    let dir = tempfile::tempdir().unwrap();
    let input = bytes(7, 200_000);
    let (feed, source) = script();
    let (report, rx) = reports();
    let store = Spool::new()
        .memory_limit(1024)
        .temp_dir(dir.path().to_path_buf())
        .start(source, report)
        .unwrap();
    feed.send(Step::Bytes(input.clone())).unwrap();
    assert_eq!(next_report(&rx), Spooled::Grew { len: 200_000 });
    assert_eq!(store.refresh().unwrap(), Refresh::Grew);
    assert!(read(&*store, 0..200_000, 50_000, false) == input);
    let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert!(left.is_empty(), "{left:?} in the directory");
    drop(feed);
    to_the_end(&rx);

    // When the bytes past the memory limit can't be put in a temporary file,
    // the stream ends there, saying where it could not keep them and why,
    // keeping what memory holds.
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let input = bytes(3, 3000);
    let source = scripted(vec![
        Step::Bytes(input[..1000].to_vec()),
        Step::Bytes(input[1000..].to_vec()),
    ]);
    let (report, rx) = reports();
    let store = Spool::new()
        .memory_limit(1024)
        .temp_dir(missing.clone())
        .start(source, report)
        .unwrap();

    let why = format!(
        "can't write to {}: No such file or directory",
        missing.display()
    );
    assert_eq!(
        to_the_end(&rx).last(),
        Some(&Spooled::Ended {
            len: 1024,
            error: Some(why)
        })
    );
    assert_eq!(store.refresh().unwrap(), Refresh::Grew);
    assert!(read(&*store, 0..3000, 3000, false) == input[..1024]);
}

// ---- reading ahead only so far ----

/// A source, and how many bytes the spooler took from it so far.
struct Counted<R> {
    source: R,
    taken: Arc<AtomicU64>,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read(buf)?;
        self.taken.fetch_add(n as u64, Ordering::SeqCst);
        Ok(n)
    }
}

/// `source`, counting the bytes taken from it.
fn counted<R: Read>(source: R) -> (Counted<R>, Arc<AtomicU64>) {
    let taken = Arc::new(AtomicU64::new(0));
    let source = Counted {
        source,
        taken: Arc::clone(&taken),
    };
    (source, taken)
}

/// A report callback for a spooler whose reports nobody reads.
fn unheard(_: Spooled) {}

/// The spooler reads ahead only so far past the furthest byte a reader asked
/// for, and then takes nothing more from a source that would write without
/// end, so its producer is held back; each ask past the furthest one lets it
/// read as far again past that, and an ask behind it changes nothing.
#[test]
fn reading_holds_a_read_ahead_past_the_furthest_byte_asked_for() {
    let (source, taken) = counted(io::repeat(b'y'));
    let store = Spool::new()
        .read_ahead(100_000)
        .start(source, unheard)
        .unwrap();
    let held_at = |bound: u64, why: &str| {
        wait_for(|| store.holds_back());
        assert_eq!(taken.load(Ordering::SeqCst), bound, "{why}");
    };
    held_at(100_000, "nothing asked: the read-ahead from the start");
    store.want(30_000);
    held_at(130_000, "a read-ahead past what was asked");
    store.want(10_000);
    thread::sleep(Duration::from_millis(50));
    assert!(store.holds_back());
    assert_eq!(
        taken.load(Ordering::SeqCst),
        130_000,
        "an ask behind the furthest one asks for nothing"
    );
    store.want(2_000_000);
    held_at(2_100_000, "past the next read's size too");
}

/// A source that says when the spooler let go of it.
struct LetGo<R> {
    source: R,
    gone: mpsc::Sender<()>,
}

impl<R: Read> Read for LetGo<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.source.read(buf)
    }
}

impl<R> Drop for LetGo<R> {
    fn drop(&mut self) {
        let _ = self.gone.send(());
    }
}

/// `source`, and where it says it was let go of.
fn let_go_of<R: Read>(source: R) -> (LetGo<R>, mpsc::Receiver<()>) {
    let (gone, told) = mpsc::channel();
    (LetGo { source, gone }, told)
}

/// A source that says each time the spooler starts a read from it.
struct Reads<R> {
    source: R,
    started: mpsc::Sender<()>,
}

impl<R: Read> Read for Reads<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let _ = self.started.send(());
        self.source.read(buf)
    }
}

/// `source`, and where it says each read from it started.
fn reads_told<R: Read>(source: R) -> (Reads<R>, mpsc::Receiver<()>) {
    let (started, told) = mpsc::channel();
    (Reads { source, started }, told)
}

/// A stopped spooler lets go of its source: at once while it waits for a
/// reader to ask for more, else as soon as the read under way returns, whose
/// bytes it drops. Nothing more is stored or told after the stop, the end
/// neither, and it holds nothing back.
#[test]
fn a_stopped_spooler_lets_go_of_its_source_and_tells_nothing_more() {
    // Waiting for an ask, a read-ahead held.
    let (source, taken) = counted(io::repeat(b'y'));
    let (source, gone) = let_go_of(source);
    let (report, rx) = reports();
    let store = Spool::new().read_ahead(1000).start(source, report).unwrap();
    wait_for(|| store.holds_back());
    store.stop();
    gone.recv_timeout(PATIENCE)
        .expect("the source is let go of");
    assert!(!store.holds_back());
    store.want(1 << 20);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(taken.load(Ordering::SeqCst), 1000);
    let told = told_in_all(&rx);
    assert_eq!(told, [Spooled::Grew { len: 1000 }]);
    assert_eq!(store.refresh().unwrap(), Refresh::Grew);
    assert!(!store.is_complete(), "it never ended");

    // Inside a read, which waits for the producer's next write.
    let (feed, source) = script();
    let (source, started) = reads_told(source);
    let (source, gone) = let_go_of(source);
    let (report, rx) = reports();
    let store = Spool::new()
        .report_every(Duration::ZERO)
        .start(source, report)
        .unwrap();
    feed.send(Step::Bytes(b"abc".to_vec())).unwrap();
    assert_eq!(next_report(&rx), Spooled::Grew { len: 3 });
    for read in ["the read of abc", "the read after it"] {
        started.recv_timeout(PATIENCE).expect(read);
    }
    store.stop();
    assert_eq!(
        gone.recv_timeout(Duration::from_millis(100)),
        Err(RecvTimeoutError::Timeout),
        "the read under way is not cut short"
    );
    feed.send(Step::Bytes(b"def".to_vec())).unwrap();
    gone.recv_timeout(PATIENCE)
        .expect("let go of as the read returns");
    assert_eq!(told_in_all(&rx), []);
    store.refresh().unwrap();
    assert_eq!(store.len(), 3, "the read after the stop is dropped");
    assert_eq!(read(&*store, 0..10, 10, false), b"abc");

    // A stop that comes as the input ends, its growth waiting for the timer,
    // leaves no thread waiting: whether the end was told before the stop or
    // not, every thread lets go of the callbacks, and the end, if told, is
    // the last report.
    for _ in 0..50 {
        let (feed, script) = script();
        let (report, rx) = reports();
        let store = Spool::new()
            .report_every(Duration::from_secs(60))
            .start(script, report)
            .unwrap();
        feed.send(Step::Bytes(b"a".to_vec())).unwrap();
        assert_eq!(next_report(&rx), Spooled::Grew { len: 1 });
        // More within the interval: growth waits for the timer.
        feed.send(Step::Bytes(b"b".to_vec())).unwrap();
        wait_for(|| {
            store.refresh().unwrap();
            store.len() == 2
        });
        drop(feed);
        store.stop();
        let told = told_in_all(&rx);
        let end = Spooled::Ended {
            len: 2,
            error: None,
        };
        assert!(told.is_empty() || told == [end.clone()], "{told:?}");
    }
}

/// The bytes as text, unstyled.
struct Plain;

impl Styler for Plain {
    type State = ();
    fn initial(&self) {}
    fn advance(&self, _: &[u8], _: &mut ()) {}
    fn style(&self, line: &[u8], _: &mut (), out: &mut StyledLine) {
        out.push(&String::from_utf8_lossy(line), Default::default());
    }
    fn plain_text(&self, line: &[u8], out: &mut String) {
        out.push_str(&String::from_utf8_lossy(line));
    }
}

fn text(d: &dyn Document, id: BlockId) -> String {
    d.block(id).as_line().unwrap().text().to_owned()
}

/// A document over a spool reads only what its last refresh took in, so a
/// line begun after a refresh that ended at a line end, read meanwhile, then
/// finished and refreshed, reads whole as one line, with nothing past it; it
/// is complete once the stream is.
#[test]
fn a_document_over_a_spool_reads_what_its_refreshes_took_in_and_completes() {
    let (feed, source) = script();
    let (report, rx) = reports();
    let spool = Spool::new().start(source, report).unwrap();
    let doc = StreamDocument::new(spool as Arc<dyn ByteStore>, Plain);
    let arrive = |write: &[u8], len| {
        feed.send(Step::Bytes(write.to_vec())).unwrap();
        assert_eq!(next_report(&rx), Spooled::Grew { len });
    };
    let (one, xy) = (BlockId(0), BlockId(4));

    arrive(b"one\n", 4);
    assert_eq!(doc.refresh(), Refresh::Grew);
    arrive(b"xy", 6);
    assert_eq!(doc.next(one), None, "nothing past the last refresh");
    assert_eq!(doc.last(), Some(one));
    assert_eq!(text(&doc, one), "one");

    assert_eq!(doc.refresh(), Refresh::Grew);
    assert_eq!(doc.next(one), Some(xy));
    assert_eq!(text(&doc, xy), "xy");
    arrive(b"z\n", 8);
    assert_eq!(text(&doc, xy), "xy");
    assert_eq!(doc.next(xy), None);

    assert_eq!(doc.refresh(), Refresh::Grew);
    assert_eq!(text(&doc, xy), "xyz");
    assert_eq!(doc.next(xy), None);
    assert!(!doc.is_complete());
    drop(feed);
    to_the_end(&rx);
    assert!(doc.is_complete());
    assert_eq!(doc.refresh(), Refresh::Unchanged);

    // Growth a refresh of the store took in behind the document's back is
    // still growth to the document: its next refresh says so, and a line that
    // was cut short reads whole.
    let (feed, source) = script();
    let (report, rx) = reports();
    let spool = Spool::new().start(source, report).unwrap();
    let doc =
        StreamDocument::new(Arc::clone(&spool) as Arc<dyn ByteStore>, Plain);
    let cut = BlockId(4);

    feed.send(Step::Bytes(b"one\nab".to_vec())).unwrap();
    assert_eq!(next_report(&rx), Spooled::Grew { len: 6 });
    assert_eq!(doc.refresh(), Refresh::Grew);
    assert_eq!(text(&doc, cut), "ab");

    feed.send(Step::Bytes(b"c\ntwo\n".to_vec())).unwrap();
    assert_eq!(next_report(&rx), Spooled::Grew { len: 12 });
    assert_eq!(spool.refresh().unwrap(), Refresh::Grew);
    assert_eq!(doc.refresh(), Refresh::Grew);
    assert_eq!(text(&doc, cut), "abc");
    assert_eq!(text(&doc, doc.next(cut).unwrap()), "two");
}
