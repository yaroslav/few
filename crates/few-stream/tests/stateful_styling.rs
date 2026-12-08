//! Styling that carries a styler's state from block to block: a background
//! highlighter keeps checkpoints, a block far into the file is styled from
//! the nearest one, and a block the highlighter has not reached yet is styled
//! from a guess and styled again once it has.

use encoding_rs::SHIFT_JIS;
use few_doc::{
    Background, Block, BlockId, Cuts, Document, Notify, Progress, Refresh,
    StyledLine, Styler,
};
use few_stream::{
    ByteStore, EncodedLines, EncodedSegmenter, EncodedStreamDocument,
    HIGHLIGHTER_BUDGET, MemStore, Segmenter, StreamDocument,
};
use proptest::prelude::*;
use proptest::sample::Index;
use ratatui_core::style::{Color, Style};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

/// Colours each line by how many `{` are open before it (less the `}` that
/// closed them), so a line's colour depends on every line above it. Keeps a
/// checkpoint every `STRIDE` bytes, counts the states it has alive and the
/// lines readers styled, panics on a line that is exactly [`BOOM`], and can
/// be held up on lines by [`Gate`]s.
struct Depth<const STRIDE: u64> {
    live: Arc<AtomicUsize>,
    /// Lines styled on threads other than the highlighter's.
    read: Arc<AtomicUsize>,
    gates: Vec<Gate>,
}

/// Where a gated styler waits: when a reader (any thread but the
/// highlighter's) styles the line, or when the highlighter walks it, styling
/// or advancing.
#[derive(Clone, Copy, PartialEq)]
enum Waits {
    Reading,
    Walking,
}

/// Holds a styler up on one line, once, until the test lets it go.
struct Gate {
    line: &'static [u8],
    waits: Waits,
    armed: AtomicBool,
    arrived: mpsc::Sender<()>,
    go: Mutex<mpsc::Receiver<()>>,
}

/// How long a test waits for the other side of a gate before it gives up.
const PATIENCE: Duration = Duration::from_secs(30);

impl Gate {
    fn pass(&self, line: &[u8], at: Waits) {
        if at == self.waits
            && line == self.line
            && self.armed.swap(false, Ordering::SeqCst)
        {
            self.arrived.send(()).unwrap();
            let go = self.go.lock().unwrap().recv_timeout(PATIENCE);
            go.expect("the test lets the styler go");
        }
    }
}

/// The test's side of a [`Gate`].
struct Keeper {
    arrived: mpsc::Receiver<()>,
    go: mpsc::Sender<()>,
}

impl Keeper {
    /// Waits until the styler is held up on the line.
    fn wait_arrival(&self) {
        let arrived = self.arrived.recv_timeout(PATIENCE);
        arrived.expect("the styler reaches the line");
    }

    fn release(&self) {
        self.go.send(()).unwrap();
    }
}

/// The braces open before a line, and the count of live states it belongs to.
struct Level {
    open: u32,
    live: Arc<AtomicUsize>,
}

impl Clone for Level {
    fn clone(&self) -> Level {
        self.live.fetch_add(1, Ordering::Relaxed);
        Level {
            open: self.open,
            live: Arc::clone(&self.live),
        }
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::Relaxed);
    }
}

/// The line that makes [`Depth`] panic.
const BOOM: &[u8] = b"boom";

impl<const STRIDE: u64> Depth<STRIDE> {
    fn new() -> Self {
        Depth {
            live: Arc::default(),
            read: Arc::default(),
            gates: Vec::new(),
        }
    }

    /// This styler, held up the first time it reaches `line` where `waits`
    /// says, and the test's side of the gate.
    fn gate(mut self, line: &'static [u8], waits: Waits) -> (Self, Keeper) {
        let (arrived, arrival) = mpsc::channel();
        let (go, going) = mpsc::channel();
        self.gates.push(Gate {
            line,
            waits,
            armed: AtomicBool::new(true),
            arrived,
            go: Mutex::new(going),
        });
        let keeper = Keeper {
            arrived: arrival,
            go,
        };
        (self, keeper)
    }

    fn wait(&self, line: &[u8], at: Waits) {
        for gate in &self.gates {
            gate.pass(line, at);
        }
    }

    fn step(&self, line: &[u8], st: &mut Level) {
        assert_ne!(line, BOOM, "the styler exploded");
        st.open = depth_after(line, st.open);
    }
}

/// Whether this is the thread a document's highlighter runs on.
fn on_highlighter() -> bool {
    thread::current().name() == STYLE_THREAD
}

/// The braces open after `bytes`, given `open` before them.
fn depth_after(bytes: &[u8], open: u32) -> u32 {
    bytes.iter().fold(open, |open, &b| match b {
        b'{' => open + 1,
        b'}' => open.saturating_sub(1),
        _ => open,
    })
}

/// The foreground of a line with `open` braces open before it.
fn colour(open: u32) -> Option<Color> {
    Some(Color::Indexed(open as u8))
}

impl<const STRIDE: u64> Styler for Depth<STRIDE> {
    type State = Level;

    const CHECKPOINT_STRIDE: Option<u64> = Some(STRIDE);

    fn initial(&self) -> Level {
        self.live.fetch_add(1, Ordering::Relaxed);
        Level {
            open: 0,
            live: Arc::clone(&self.live),
        }
    }

    fn advance(&self, line: &[u8], st: &mut Level) {
        if on_highlighter() {
            self.wait(line, Waits::Walking);
        }
        self.step(line, st);
    }

    fn style(&self, line: &[u8], st: &mut Level, out: &mut StyledLine) {
        if on_highlighter() {
            self.wait(line, Waits::Walking);
        } else {
            self.read.fetch_add(1, Ordering::SeqCst);
            self.wait(line, Waits::Reading);
        }
        let style = Style {
            fg: colour(st.open),
            ..Style::new()
        };
        let text = String::from_utf8_lossy(line);
        out.push(&text, style);
        self.step(line, st);
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        out.push_str(&String::from_utf8_lossy(line));
    }
}

/// Shows each line's bytes as text, unstyled; carries no state.
struct Plain;

impl Styler for Plain {
    type State = ();
    fn initial(&self) {}
    fn advance(&self, _: &[u8], _: &mut ()) {}
    fn style(&self, line: &[u8], _: &mut (), out: &mut StyledLine) {
        out.push(&String::from_utf8_lossy(line), Style::new());
    }
    fn plain_text(&self, line: &[u8], out: &mut String) {
        out.push_str(&String::from_utf8_lossy(line));
    }
}

/// A `MemStore` that counts the bytes read from it.
struct Probe {
    inner: MemStore,
    read: AtomicU64,
}

impl Probe {
    fn new(bytes: Vec<u8>) -> Arc<Probe> {
        Arc::new(Probe {
            inner: MemStore::new(bytes),
            read: AtomicU64::new(0),
        })
    }

    /// Bytes read since the last call.
    fn take_read(&self) -> u64 {
        self.read.swap(0, Ordering::SeqCst)
    }
}

impl ByteStore for Probe {
    fn len(&self) -> u64 {
        self.inner.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read_at(offset, buf)?;
        self.read.fetch_add(n as u64, Ordering::SeqCst);
        Ok(n)
    }
    fn refresh(&self) -> io::Result<Refresh> {
        self.inner.refresh()
    }
}

fn document<const STRIDE: u64>(
    bytes: Vec<u8>,
) -> StreamDocument<Depth<STRIDE>> {
    StreamDocument::new(Arc::new(MemStore::new(bytes)), Depth::new())
}

/// Every block of `doc`, first to last.
fn ids(doc: &dyn Document) -> Vec<BlockId> {
    std::iter::successors(doc.first(), |&id| doc.next(id)).collect()
}

/// The blocks starting at `ids` in `bytes`, styled in order from the first,
/// each from the state the ones before it left, and where each stands in its
/// line.
fn sequential(bytes: &[u8], ids: &[BlockId]) -> Vec<StyledLine> {
    sequential_in(bytes, ids, (b"\n", b"\r"))
}

/// [`sequential`] for lines that end with `lf`, perhaps after `cr`: in UTF-16
/// each is a unit of two bytes.
fn sequential_in(
    bytes: &[u8],
    ids: &[BlockId],
    (lf, cr): (&[u8], &[u8]),
) -> Vec<StyledLine> {
    let styler = Depth::<1>::new();
    let mut st = styler.initial();
    let cuts = cuts_in(bytes, ids, lf);
    ids.iter()
        .enumerate()
        .map(|(i, id)| {
            let end =
                ids.get(i + 1).map_or(bytes.len(), |next| next.0 as usize);
            let block = &bytes[id.0 as usize..end];
            let content = block
                .strip_suffix(lf)
                .filter(|_| block.len().is_multiple_of(lf.len()))
                .map_or(block, |b| b.strip_suffix(cr).unwrap_or(b));
            let mut out = StyledLine::default();
            styler.style(content, &mut st, &mut out);
            out.set_cuts(cuts[i]);
            out
        })
        .collect()
}

/// Where the blocks starting at `ids` in `bytes` stand in their lines: a
/// block whose byte before is no newline goes on a line from before it.
fn cuts_of(bytes: &[u8], ids: &[BlockId]) -> Vec<Cuts> {
    cuts_in(bytes, ids, b"\n")
}

/// [`cuts_of`] for lines that end with `lf`.
fn cuts_in(bytes: &[u8], ids: &[BlockId], lf: &[u8]) -> Vec<Cuts> {
    let goes_on =
        |id: &BlockId| id.0 > 0 && !bytes[..id.0 as usize].ends_with(lf);
    ids.iter()
        .enumerate()
        .map(|(i, id)| Cuts {
            before: goes_on(id),
            after: ids.get(i + 1).is_some_and(goes_on),
        })
        .collect()
}

fn line(doc: &dyn Document, id: BlockId) -> StyledLine {
    doc.block(id).as_line().unwrap().clone()
}

/// The foreground of a block's first character.
fn fg(block: &Block) -> Option<Color> {
    block.as_line().unwrap().style_at(0).0.fg
}

/// What a highlighter reported.
type Reports = Vec<Progress>;

/// A notify that records every report, and the record.
fn recorder() -> (Notify, Arc<Mutex<Reports>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let notify: Notify = Arc::new(move |p| sink.lock().unwrap().push(p));
    (notify, seen)
}

/// Waits until the work behind `handle` has ended.
fn finish(handle: Background) {
    while !handle.is_finished() {
        thread::sleep(Duration::from_millis(1));
    }
}

/// Starts `doc`'s highlighter and waits until it has ended.
fn style_to_end(doc: &dyn Document) -> Reports {
    let (notify, seen) = recorder();
    let highlighter = doc
        .start_styling(notify)
        .expect("a styler with state gets a highlighter");
    finish(highlighter);
    seen.lock().unwrap().clone()
}

/// How far each `Styled` report says the states are known.
fn styled_upto(reports: &Reports) -> Vec<u64> {
    reports
        .iter()
        .filter_map(|p| match p {
            Progress::Styled { upto, .. } => Some(*upto),
            _ => None,
        })
        .collect()
}

/// `lines` lines in runs of forty: twenty that open a brace, nineteen that
/// close one and one with a balanced pair, so the depth rises and falls and
/// grows by one with each run. Every third line ends with CRLF.
fn nested(lines: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..lines {
        out.extend_from_slice(match i % 40 {
            0..20 => b"open {",
            20..39 => b"} close",
            _ => b"a {pair}",
        });
        out.extend_from_slice(if i % 3 == 0 { b"\r\n" } else { b"\n" });
    }
    out
}

/// `bytes` with every `{` turned into `}` and the other way round.
fn swapped(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .map(|&b| match b {
            b'{' => b'}',
            b'}' => b'{',
            b => b,
        })
        .collect()
}

/// `bytes` with a line holding `line` after its first `before` lines.
fn with_line(before: usize, line: &[u8], after: usize) -> Vec<u8> {
    let mut bytes = nested(before);
    bytes.extend_from_slice(line);
    bytes.push(b'\n');
    bytes.extend(nested(after));
    bytes
}

const STYLE_THREAD: Option<&str> = Some("few-style");

#[test]
fn reads_racing_the_highlighter_leave_every_block_exact() {
    // A small stride, so the checkpoints are thinned out while blocks are
    // read.
    let bytes = nested(120_000);
    let doc = document::<32>(bytes.clone());
    let ids = ids(&doc);
    let want = sequential(&bytes, &ids);
    let frontier = Arc::new(AtomicU64::new(0));
    let reported = Arc::clone(&frontier);
    let highlighter = doc
        .start_styling(Arc::new(move |p| {
            if let Progress::Styled { upto, .. } = p {
                reported.store(upto, Ordering::SeqCst);
            }
        }))
        .unwrap();
    // Runs of thirty lines: every other one starts a little ahead of where
    // the highlighter last said it was, past the stride it replays from, so
    // it races past their guesses; the others start anywhere.
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    let mut runs = 0;
    while runs < 50 || !highlighter.is_finished() {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let from = if runs % 2 == 0 {
            let ahead = frontier.load(Ordering::SeqCst) + 512 + rng % 2048;
            ids.partition_point(|id| id.0 < ahead).min(ids.len() - 1)
        } else {
            (rng % ids.len() as u64) as usize
        };
        for &id in ids[from..].iter().take(30) {
            let _ = doc.block(id);
        }
        runs += 1;
    }
    drop(highlighter);
    assert!(!doc.has_speculative_before(u64::MAX));
    for (i, &id) in ids.iter().enumerate() {
        assert_eq!(line(&doc, id), want[i], "line {}", i + 1);
    }
}

#[test]
fn a_refresh_while_the_highlighter_or_a_replay_reads_leaves_nothing_stale() {
    const HOLD: &[u8] = b"hold the highlighter here";
    let store = Arc::new(MemStore::new(with_line(400, HOLD, 3000)));
    let (styler, gate) = Depth::<64>::new().gate(HOLD, Waits::Walking);
    let doc = StreamDocument::new(store.clone(), styler);
    let (notify, reports) = recorder();
    let highlighter = doc.start_styling(notify).unwrap();
    gate.wait_arrival();

    // The highlighter holds bytes and a state from the file as it was; the
    // file is rewritten, shorter and with the braces the other way round.
    let rewritten = swapped(&nested(3000));
    store.set(rewritten.clone());
    assert_eq!(doc.refresh(), Refresh::Shrank);
    gate.release();
    finish(highlighter);
    // It stops at its next checkpoint, saying how far the states are known
    // now.
    let total = rewritten.len() as u64;
    assert_eq!(
        *reports.lock().unwrap().last().unwrap(),
        Progress::Styled { upto: 0, total }
    );

    style_to_end(&doc);
    let ids = ids(&doc);
    let want = sequential(&rewritten, &ids);
    for (i, &id) in ids.iter().enumerate().rev() {
        assert_eq!(line(&doc, id), want[i], "line {}", i + 1);
    }

    // As long as the line that takes its place below, so the line after it
    // starts in the same place in both files.
    const HELD: &[u8] = b"held up!";
    let store = Arc::new(MemStore::new(with_line(3900, HELD, 100)));
    let (styler, gate) = Depth::<4096>::new().gate(HELD, Waits::Reading);
    let doc = StreamDocument::new(store.clone(), styler);
    style_to_end(&doc);
    let held = self::ids(&doc)[3900];
    // Shorter, with the braces the other way round: lines in the same places,
    // styled apart.
    let rewritten = swapped(&nested(3950));

    thread::scope(|scope| {
        // Styling the held line replays the lines before it from a
        // checkpoint, styling the last of them on the way, and is held up on
        // the line itself.
        let reader = scope.spawn(|| doc.block(held));
        gate.wait_arrival();
        store.set(rewritten.clone());
        assert_eq!(doc.refresh(), Refresh::Shrank);
        gate.release();
        let _ = reader.join().unwrap();
    });
    style_to_end(&doc);
    let ids = self::ids(&doc);
    let want = sequential(&rewritten, &ids);
    for (i, &id) in ids.iter().enumerate().rev() {
        assert_eq!(line(&doc, id), want[i], "line {}", i + 1);
    }
}

/// A store whose bulk reads (the highlighter's) fail past byte `from`.
struct FailsPast {
    inner: MemStore,
    from: u64,
}

impl ByteStore for FailsPast {
    fn len(&self) -> u64 {
        self.inner.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read_at(offset, buf)
    }
    fn read_direct(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if offset + buf.len() as u64 > self.from {
            return Err(io::Error::other("the disk is on fire"));
        }
        self.inner.read_at(offset, buf)
    }
    fn refresh(&self) -> io::Result<Refresh> {
        self.inner.refresh()
    }
}

#[test]
fn a_read_error_stops_the_highlighter_and_blocks_still_style() {
    let bytes = nested(200_000);
    let from = 1 << 20;
    let store = FailsPast {
        inner: MemStore::new(bytes.clone()),
        from,
    };
    let doc = StreamDocument::new(Arc::new(store), Depth::<4096>::new());
    let reports = style_to_end(&doc);
    match reports.last().unwrap() {
        Progress::Failed(message) => {
            assert_eq!(message, "Highlighting stopped: the disk is on fire")
        }
        other => panic!("{other:?}"),
    }
    let upto = styled_upto(&reports);
    assert!(upto.last().is_some_and(|&upto| upto < from), "{upto:?}");

    // The states found before the failure are used; the lines past it are
    // still styled.
    let ids = ids(&doc);
    let want = sequential(&bytes, &ids);
    let early = ids.iter().position(|id| id.0 >= from / 2).unwrap();
    assert_eq!(line(&doc, ids[early]), want[early]);
    assert!(coloured(&doc.block(*ids.last().unwrap())));
    assert_eq!(doc.take_styling_failure(), None);
}

#[test]
fn a_big_file_keeps_only_its_budget() {
    // Every line lies within a stride of the start, so each is styled exactly
    // without a checkpoint.
    const STRIDE: u64 = 1 << 20;
    let bytes = nested(12_000);
    assert!(bytes.len() as u64 <= STRIDE);
    let styler = Depth::<STRIDE>::new();
    let read = Arc::clone(&styler.read);
    let doc =
        StreamDocument::new(Arc::new(MemStore::new(bytes.clone())), styler);
    let ids = ids(&doc);
    let want = sequential(&bytes, &ids);
    // The reader went through thousands of lines, filling the cache, and
    // stopped at a screen past them.
    for &id in &ids[6000..9950] {
        let _ = doc.block(id);
    }
    let screen = &ids[10_000..10_050];
    let shown: Vec<_> = screen.iter().map(|&id| doc.block(id)).collect();

    style_to_end(&doc);
    for (block, &id) in shown.iter().zip(screen) {
        assert!(Arc::ptr_eq(block, &doc.block(id)), "block {} stays", id.0);
    }
    // The highlighter kept the first blocks it walked, up to its budget, and
    // no more.
    read.store(0, Ordering::SeqCst);
    for &id in &ids[..HIGHLIGHTER_BUDGET] {
        let _ = doc.block(id);
    }
    assert_eq!(read.load(Ordering::SeqCst), 0);
    for &id in &ids[HIGHLIGHTER_BUDGET..HIGHLIGHTER_BUDGET + 100] {
        let _ = doc.block(id);
    }
    assert_eq!(
        read.load(Ordering::SeqCst),
        100,
        "past its budget it kept none"
    );
    assert_eq!(line(&doc, ids[11_000]), want[11_000]);
}

#[test]
fn a_guess_never_replaces_a_kept_block() {
    const STRIDE: u64 = 4096;
    const GUESSED: &[u8] = b"a reader guesses here";
    const NEXT: &[u8] = b"the highlighter waits here";
    let mut bytes = with_line(600, GUESSED, 0);
    bytes.extend_from_slice(NEXT);
    bytes.push(b'\n');
    bytes.extend(nested(500));
    let (styler, reader) =
        Depth::<STRIDE>::new().gate(GUESSED, Waits::Reading);
    let (styler, walker) = styler.gate(NEXT, Waits::Walking);
    let doc =
        StreamDocument::new(Arc::new(MemStore::new(bytes.clone())), styler);
    let ids = ids(&doc);
    let want = sequential(&bytes, &ids);
    // Past the first checkpoint and before the second, so the highlighter has
    // said how far it got before it reaches the line.
    let at = 600;
    assert!(ids[at].0 > STRIDE && ids[at + 1].0 < 2 * STRIDE);

    thread::scope(|scope| {
        // Nothing is known that far yet: a guess, held up while it is styled.
        let guess = scope.spawn(|| doc.block(ids[at]));
        reader.wait_arrival();
        // Meanwhile the highlighter styles the line exactly, keeps it and
        // waits on the next.
        let highlighter = doc.start_styling(Arc::new(|_| {})).unwrap();
        walker.wait_arrival();
        reader.release();
        let guess = guess.join().unwrap();
        assert_ne!(*guess.as_line().unwrap(), want[at], "a guess");
        assert!(
            !doc.has_speculative_before(u64::MAX),
            "the kept block stays"
        );
        walker.release();
        finish(highlighter);
    });
    assert_eq!(line(&doc, ids[at]), want[at]);
}

#[test]
fn a_restarted_highlighter_goes_on_from_where_the_last_one_ended() {
    // Checkpoints far apart, so going back to the last one costs tens of KiB.
    const STRIDE: u64 = 64 * 1024;
    let mut bytes = nested(12_000);
    let store = Probe::new(bytes.clone());
    let doc = StreamDocument::new(store.clone(), Depth::<STRIDE>::new());
    style_to_end(&doc);
    // The file grows, as a followed log does: by whole lines, and now and
    // then by part of one, finished by the next growth.
    for (round, added) in [
        b"open {\n".repeat(3),
        b"open { but not yet the end".to_vec(),
        b" of the line\n} close\r\n".to_vec(),
    ]
    .into_iter()
    .enumerate()
    {
        let ended_a_line = bytes.ends_with(b"\n");
        let old_len = bytes.len() as u64;
        bytes.extend_from_slice(&added);
        store.inner.set(bytes.clone());
        assert_eq!(doc.refresh(), Refresh::Grew);
        // The lines that are new, or changed when the last one was only part
        // of a line.
        let first_new = if ended_a_line {
            BlockId(old_len)
        } else {
            doc.block_holding(BlockId(old_len - 1)).unwrap()
        };
        let all = ids(&doc);
        let want = sequential(&bytes, &all);
        let first = all.iter().position(|&id| id == first_new).unwrap();

        // They are shown first, as following the file does, then the
        // highlighter starts again.
        store.take_read();
        for (i, &id) in all.iter().enumerate().skip(first) {
            assert_eq!(
                line(&doc, id),
                want[i],
                "round {round}, line {}",
                i + 1
            );
        }
        let shown = store.take_read();
        style_to_end(&doc);
        let walked = store.take_read();

        let added = added.len() as u64;
        if ended_a_line {
            assert!(
                shown <= 8 * 1024,
                "round {round}: {shown} bytes read to show"
            );
            assert!(walked <= added, "round {round}: {walked} bytes walked");
        } else {
            // The old last line changed: back to the checkpoint before it, at
            // most a stride.
            let line = 64;
            assert!(
                walked <= STRIDE + line + added,
                "round {round}: {walked} bytes walked"
            );
        }
    }
}

/// The cap on the highlighting pass the cap tests use, well short of their
/// files.
const CAP: u64 = 16 * 1024;

/// A line past [`CAP`] that the tests gate a highlighter on, should it walk
/// that far.
const PAST_CAP: &[u8] = b"past the cap";

/// `{ { {`, then numbered lines to a little past [`CAP`], so every one has
/// three braces open before it; then a line that opens one more, the line
/// after it, [`PAST_CAP`], and more numbered lines.
fn opened_past_cap() -> Vec<u8> {
    let mut out = b"{ { {\n".to_vec();
    let mut n = 0;
    let mut numbered = |out: &mut Vec<u8>| {
        n += 1;
        out.extend(format!("line {n}\n").bytes());
    };
    while out.len() as u64 <= CAP + 100 {
        numbered(&mut out);
    }
    out.extend_from_slice(b"open {\nafter the open\n");
    out.extend_from_slice(PAST_CAP);
    out.push(b'\n');
    for _ in 0..2000 {
        numbered(&mut out);
    }
    out
}

/// The block that starts with `line` past [`CAP`] in `bytes`.
fn past_cap(bytes: &[u8], line: &[u8]) -> BlockId {
    let from = CAP as usize;
    let at = from
        + bytes[from..]
            .windows(line.len() + 1)
            .position(|w| w[1..] == *line && w[0] == b'\n')
            .unwrap()
        + 1;
    BlockId(at as u64)
}

#[test]
fn lines_past_the_cap_stand_alone_and_growth_there_starts_no_walk() {
    let bytes = opened_past_cap();
    // Held on its second line, so it is still at work while the lines past
    // the cap are read.
    let (styler, held) = Depth::<1024>::new().gate(b"line 1", Waits::Walking);
    let store = Probe::new(bytes.clone());
    let doc =
        StreamDocument::new(store.clone(), styler).with_highlight_cap(CAP);
    let ids = ids(&doc);
    let highlighter = doc.start_styling(Arc::new(|_| {})).unwrap();
    held.wait_arrival();

    // Far past the cap, a line reads its own bytes: there is nothing to
    // replay.
    store.take_read();
    assert_eq!(fg(&doc.block(ids[ids.len() - 5])), colour(0));
    let read = store.take_read();
    assert!(read <= 8 * 1024, "{read} bytes read");
    // The braces opened before the cap don't reach past it, nor does one
    // opened past it reach the line after it, while the highlighter runs or
    // after.
    let first = *ids.iter().find(|id| id.0 >= CAP).unwrap();
    let (open, after) = (
        past_cap(&bytes, b"open {"),
        past_cap(&bytes, b"after the open"),
    );
    let shown = [first, open, after].map(|id| doc.block(id));
    for block in &shown {
        assert_eq!(fg(block), colour(0));
    }
    assert!(
        !doc.has_speculative_before(u64::MAX),
        "kept, not as guesses"
    );
    held.release();
    finish(highlighter);
    for (id, block) in [first, open, after].into_iter().zip(&shown) {
        assert!(Arc::ptr_eq(block, &doc.block(id)), "{id:?} stays as it was");
    }
    // Before the cap, every line is styled exactly.
    let before = ids[ids.iter().position(|&id| id == first).unwrap() - 1];
    assert_eq!(fg(&doc.block(before)), colour(3));

    let mut bytes = opened_past_cap();
    let store = Probe::new(bytes.clone());
    let doc = StreamDocument::new(store.clone(), Depth::<1024>::new())
        .with_highlight_cap(CAP);
    let cap = self::ids(&doc).into_iter().find(|id| id.0 >= CAP).unwrap();
    style_to_end(&doc);

    // The file grows, as a followed log does, by a line opening a brace and
    // one more.
    let old_len = bytes.len() as u64;
    bytes.extend_from_slice(b"open {\nline after\n");
    store.inner.set(bytes.clone());
    assert_eq!(doc.refresh(), Refresh::Grew);
    store.take_read();
    let (notify, seen) = recorder();
    let highlighter = doc.start_styling(notify).unwrap();
    assert!(highlighter.is_finished(), "no walk");
    assert_eq!(store.take_read(), 0, "nothing read");
    let total = bytes.len() as u64;
    assert_eq!(
        *seen.lock().unwrap(),
        [Progress::Styled { upto: cap.0, total }]
    );
    // The new lines stand alone.
    assert_eq!(fg(&doc.block(BlockId(old_len))), colour(0));
}

#[test]
fn checkpoint_memory_is_bounded() {
    // 300 MiB of short lines, as 300 copies of one chunk whose braces all
    // close by its end.
    let mut chunk = Vec::new();
    let mut n = 0u32;
    let words =
        b"a few words to make each line a little longer than a brace alone";
    while chunk.len() < 1 << 20 {
        let open = n % 100 < 50;
        n += 1;
        let words = &words[..(n as usize * 7) % 60];
        chunk.extend_from_slice(if open { b"{ " } else { b"} " });
        chunk.extend_from_slice(words);
        chunk.push(b'\n');
    }
    while !n.is_multiple_of(100) {
        n += 1;
        chunk.extend_from_slice(b"}\n");
    }
    assert_eq!(depth_after(&chunk, 0), 0);
    let mut bytes = Vec::with_capacity(300 * chunk.len());
    for _ in 0..300 {
        bytes.extend_from_slice(&chunk);
    }
    let len = bytes.len() as u64;
    let store = Probe::new(bytes);
    let styler = Depth::<{ 16 * 1024 }>::new();
    let live = Arc::clone(&styler.live);
    // Walked whole, past the cap few walks to, so the checkpoints thin out.
    let doc = StreamDocument::new(store.clone(), styler)
        .with_highlight_cap(u64::MAX);

    let reports = style_to_end(&doc);
    assert_eq!(
        *reports.last().unwrap(),
        Progress::Styled {
            upto: len,
            total: len
        }
    );
    let kept = live.load(Ordering::SeqCst) as u64;
    assert!(kept <= 4096, "{kept} states kept");

    // The lines are short, so the checkpoints are a stride apart: the stride
    // is len / kept. Styling a block replays at most a stride and a line, and
    // reads a few KiB to find it.
    let stride = len / kept;
    for fraction in [0.1, 0.377, 0.5, 0.731, 0.999] {
        let id = doc.seek_fraction(fraction).unwrap();
        store.take_read();
        let block = doc.block(id);
        let read = store.take_read();
        assert!(read <= 2 * stride, "block {}: {read} bytes read", id.0);
        let in_chunk = (id.0 % chunk.len() as u64) as usize;
        assert_eq!(fg(&block), colour(depth_after(&chunk[..in_chunk], 0)));
    }
}

/// Whether some span of the block has a colour.
fn coloured(block: &Block) -> bool {
    block
        .as_line()
        .unwrap()
        .spans()
        .iter()
        .any(|span| span.style.fg.is_some())
}

#[test]
fn a_panicking_styler_on_a_reader_or_highlighter_turns_the_document_plain() {
    let bytes = with_line(50, BOOM, 50);
    let len = bytes.len() as u64;
    let doc = document::<64>(bytes);
    let ids = ids(&doc);
    // A guess far ahead, then the lines from the start, in order.
    assert!(coloured(&doc.block(ids[90])));
    assert!(doc.has_speculative_before(len));
    for &id in &ids[..50] {
        assert!(coloured(&doc.block(id)));
    }

    // Styling the next line panics: it is shown as plain text.
    let boom = doc.block(ids[50]);
    assert!(!coloured(&boom));
    assert_eq!(boom.as_line().unwrap().text(), "boom");
    let message =
        doc.take_styling_failure().expect("the failure is reported");
    assert!(message.starts_with("Highlighting failed: "), "{message}");
    assert_eq!(doc.take_styling_failure(), None, "reported once");

    // The whole document is plain, the lines styled before and the guess
    // included; nothing is left to highlight.
    assert!(!doc.has_speculative_before(len));
    for i in (0..50).chain([51, 90, 99]) {
        assert!(!coloured(&doc.block(ids[i])), "line {}", i + 1);
    }
    assert!(doc.start_styling(Arc::new(|_| {})).is_none());

    let doc = document::<64>(with_line(500, BOOM, 500));
    let reports = style_to_end(&doc);
    match reports.last().unwrap() {
        Progress::Failed(message) => {
            assert!(message.contains("the styler exploded"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // From now on the document shows plain text, with nothing more to report.
    let ids = self::ids(&doc);
    assert!(!coloured(&doc.block(ids[701])));
    assert_eq!(
        doc.take_styling_failure(),
        None,
        "reported once, by the highlighter"
    );
}

/// The text encodings the change test is written in.
#[derive(Clone, Copy, Debug)]
enum Encoded {
    Utf8,
    /// Long lines are cut at a byte below `0x30`, which kana hold none of.
    ShiftJis,
    /// Units of two bytes.
    Utf16Le,
}

impl Encoded {
    /// `text` in this encoding.
    fn bytes(self, text: &str) -> Vec<u8> {
        match self {
            Encoded::Utf8 => text.as_bytes().to_vec(),
            Encoded::ShiftJis => SHIFT_JIS.encode(text).0.into_owned(),
            Encoded::Utf16Le => {
                text.encode_utf16().flat_map(u16::to_le_bytes).collect()
            }
        }
    }
}

/// Text that opens and closes braces over lines of any length, with CRs here
/// and there, and spaces and kana, in `encoded`.
fn text(encoded: Encoded) -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        3 => Just("a"),
        2 => Just("\n"),
        2 => Just("{"),
        2 => Just("}"),
        1 => Just("\r"),
        1 => Just(" "),
        2 => Just("あ"),
    ];
    prop::collection::vec(piece, 0..300)
        .prop_map(move |pieces| encoded.bytes(&pieces.concat()))
}

/// A document whose blocks a highlighter may have styled from a guess.
trait Guesses: Document {
    fn has_speculative_before(&self, upto: u64) -> bool;
}

impl<S: Styler> Guesses for StreamDocument<S> {
    fn has_speculative_before(&self, upto: u64) -> bool {
        StreamDocument::has_speculative_before(self, upto)
    }
}

impl<S: Styler> Guesses for EncodedStreamDocument<S> {
    fn has_speculative_before(&self, upto: u64) -> bool {
        EncodedStreamDocument::has_speculative_before(self, upto)
    }
}

/// The change test over the document `made` over a store (each line ending
/// with `lf`, perhaps after `cr`): blocks of `old` read and highlighted, then
/// the store changed to `new`, refreshed, read and highlighted again, each
/// block every time as styling the bytes in order gives it.
fn styled_through_a_change<D: Guesses>(
    made: impl Fn(Arc<dyn ByteStore>) -> D,
    lf_cr: (&[u8], &[u8]),
    (old, new): (&[u8], &[u8]),
    reads: &[Index],
    order: &[Index],
) -> Result<(), TestCaseError> {
    let store = Arc::new(MemStore::new(old.to_vec()));
    let doc = made(store.clone());
    let read_some = |doc: &D| {
        let ids = ids(doc);
        if !ids.is_empty() {
            for i in reads {
                let _ = doc.block(ids[i.index(ids.len())]);
            }
        }
    };
    let exact = |doc: &D, bytes: &[u8]| {
        prop_assert!(!doc.has_speculative_before(u64::MAX));
        let ids = ids(doc);
        let want = sequential_in(bytes, &ids, lf_cr);
        let picks = order
            .iter()
            .filter(|_| !ids.is_empty())
            .map(|i| i.index(ids.len()));
        for i in picks.chain(0..ids.len()) {
            prop_assert_eq!(
                line(doc, ids[i]),
                want[i].clone(),
                "block {}",
                ids[i].0
            );
        }
        Ok(())
    };
    read_some(&doc);
    style_to_end(&doc);
    exact(&doc, old)?;
    store.set(new.to_vec());
    doc.refresh();
    read_some(&doc);
    style_to_end(&doc);
    exact(&doc, new)
}

proptest! {
    /// Whatever was read before (guesses, runs from the start, replays), once
    /// the highlighter is done every block is what styling the file in order
    /// gives, in any order of reading; and so it is again once a file that
    /// grew or was cut short is highlighted again, in UTF-8 or another
    /// encoding, whose long lines may be cut elsewhere once more of them
    /// came.
    #[test]
    fn highlighting_matches_styling_in_order_and_again_after_a_change(
        (encoded, old, more) in prop::sample::select(
            vec![Encoded::Utf8, Encoded::ShiftJis, Encoded::Utf16Le],
        )
        .prop_flat_map(|encoded| {
            (Just(encoded), text(encoded), text(encoded))
        }),
        grows in any::<bool>(),
        inside in any::<bool>(),
        seg in 2u64..12,
        reads in prop::collection::vec(any::<Index>(), 0..12),
        order in prop::collection::vec(any::<Index>(), 0..30),
    ) {
        let (old, new) = if grows {
            // A file being written may be caught inside a character, or a
            // unit.
            let new = [&old[..], &more[..]].concat();
            let caught = (old.len() + usize::from(inside)).min(new.len());
            (new[..caught].to_vec(), new)
        } else {
            let new =
                more[..more.len().min(old.len().saturating_sub(1))].to_vec();
            (old, new)
        };
        let change = (&old[..], &new[..]);
        let encoded_in = |ends| {
            move |store| {
                EncodedStreamDocument::new(store, Depth::<8>::new(), ends)
                    .with_segmenter(EncodedSegmenter::new(seg, ends))
            }
        };
        match encoded {
            Encoded::Utf8 => styled_through_a_change(
                |store| {
                    StreamDocument::new(store, Depth::<8>::new())
                        .with_segmenter(Segmenter::new(seg))
                },
                (b"\n", b"\r"),
                change,
                &reads,
                &order,
            )?,
            Encoded::ShiftJis => styled_through_a_change(
                encoded_in(EncodedLines::MULTI_BYTE),
                (b"\n", b"\r"),
                change,
                &reads,
                &order,
            )?,
            Encoded::Utf16Le => styled_through_a_change(
                encoded_in(EncodedLines::UTF_16LE),
                (b"\n\0", b"\r\0"),
                change,
                &reads,
                &order,
            )?,
        }
    }
}

#[test]
fn every_block_says_whether_its_line_goes_on_before_and_after_it() {
    // Segments of 16 bytes: lines shorter and longer than one, the last cut
    // and unterminated.
    let bytes = [
        "{ a\n".to_owned(),
        "x".repeat(60),
        "\n} b\n".to_owned(),
        "y".repeat(37),
    ]
    .concat()
    .into_bytes();
    let seg = Segmenter::new(16);
    let store = || Arc::new(MemStore::new(bytes.clone()));
    let stateful = || {
        StreamDocument::new(store(), Depth::<4096>::new()).with_segmenter(seg)
    };
    let ids = ids(&stateful());
    let want = cuts_of(&bytes, &ids);
    assert!(
        want.iter().any(|c| c.before && c.after),
        "a block cut on both sides"
    );
    let cuts = |doc: &dyn Document| -> Vec<Cuts> {
        ids.iter()
            .map(|&id| doc.block(id).as_line().unwrap().cuts())
            .collect()
    };
    // Styled in order or kept by a replay, the cuts are checked with the
    // styles. Styled carrying no state:
    let doc = StreamDocument::new(store(), Plain).with_segmenter(seg);
    assert_eq!(cuts(&doc), want, "styled alone");
    // Plain, the thread's styling budget spent.
    few_doc::style_within(Some(Duration::ZERO));
    let plain = cuts(&stateful());
    few_doc::style_within(None);
    assert_eq!(plain, want, "plain");
    // Past the cap of the highlighting pass, each styled alone.
    let doc = stateful().with_highlight_cap(0);
    assert_eq!(cuts(&doc), want, "past the cap");
}
