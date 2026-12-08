//! The loop without a terminal: a fake one records what is written, and
//! replaying those bytes through vt100 shows what a real one would display.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io;
use std::num::NonZeroU16;
use std::panic::catch_unwind;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crossbeam_channel::Receiver;
use few_doc::{Document, StyledLine, Styler};
use few_fmt_text::PlainStyler;
use few_opts::{Images, Options, Preset};
use few_stream::{ByteStore, MemStore, StreamDocument};
use few_term::platform::PlatformSignal;
use few_term::{
    COLOR_QUERY, Input, KeyCode, KeyEvent, ModeConfig, MouseMode, Reply,
    SYNC_END, mark_thread_recoverable, take_recovered_panics,
};
use few_unpack::Compression;
use proptest::prelude::*;
use ratatui_core::layout::Rect;

use super::*;
use crate::app::{AppEvent, Command, FileView, GivenTo, Graphics, Origin};
use crate::editor::EditorCall;
use crate::origin::FileOrigin;
use crate::picture_files::PictureFiles;
use crate::test_image::{Sixel, TestImage, image_view};
use crate::test_packed::packed;
use crate::test_styler::{
    BOOM, Depth, Explodes, Readers, ahead_doc, depth_doc, opened,
};

const CLEAR: &[u8] = b"\x1b[2J";
/// What the fake terminal records when the process is suspended.
const SUSPENDED: &[u8] = b"<suspended>";
/// What the fake terminal records when an editor runs.
const EDITED: &[u8] = b"<edited>";

/// A side of a vt100 screen, which is never 0 cells long.
fn side(cells: u16) -> NonZeroU16 {
    NonZeroU16::new(cells).expect("a screen has rows and columns")
}

#[derive(Default)]
struct TermState {
    size: (u16, u16),
    /// The size of a cell in pixels, when the terminal tells.
    cell_px: Option<(u16, u16)>,
    written: Vec<u8>,
    /// The next this-many writes fail.
    failing: u32,
    suspends: u32,
    /// Nothing would continue the process were it stopped.
    orphaned: bool,
    /// The size the window has once the shell hands it back.
    size_after_suspend: Option<(u16, u16)>,
    /// How long the shell has the terminal.
    suspended_for: Duration,
    /// Sent to the loop as the shell hands the terminal back.
    on_resume: Option<(crossbeam_channel::Sender<Event>, Vec<Event>)>,
    /// A panic hook put the terminal back.
    restored: bool,
    /// After the next write: say a panic hook put the terminal back, and
    /// send these events to the loop (a next turn to stop at).
    restore_after_write:
        Option<(crossbeam_channel::Sender<Event>, Vec<Event>)>,
    /// How much had been written when that happened.
    written_at_restore: Option<usize>,
    /// Each editor run, as few ran it.
    edits: Vec<EditorCall>,
    /// What the editor does (to the file, say), or why it can't start.
    editor: Option<Editor>,
    /// The terminal can't be taken back after the editor.
    lost_to_the_editor: bool,
    /// How the editor exits once it ran: its exit code, `None` when a
    /// signal ended it.
    exit_code: Option<i32>,
}

/// An editor the fake terminal runs.
type Editor = Box<dyn FnMut(&EditorCall) -> io::Result<()>>;

/// A terminal that records; tests keep a handle on its state.
#[derive(Clone, Default)]
struct FakeTerm(Rc<RefCell<TermState>>);

impl FakeTerm {
    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.0.borrow_mut().written)
    }
}

impl Terminal for FakeTerm {
    fn size(&self) -> (u16, u16) {
        self.0.borrow().size
    }

    fn cell_px(&self) -> Option<(u16, u16)> {
        self.0.borrow().cell_px
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut s = self.0.borrow_mut();
        if s.failing > 0 {
            s.failing -= 1;
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        s.written.extend_from_slice(bytes);
        if let Some((tx, wake)) = s.restore_after_write.take() {
            s.restored = true;
            s.written_at_restore = Some(s.written.len());
            for event in wake {
                tx.send(event).unwrap();
            }
        }
        Ok(())
    }

    fn restored(&self) -> bool {
        self.0.borrow().restored
    }

    fn can_suspend(&self) -> bool {
        !self.0.borrow().orphaned
    }

    fn suspend(&mut self) -> io::Result<()> {
        let mut s = self.0.borrow_mut();
        std::thread::sleep(s.suspended_for);
        s.suspends += 1;
        s.written.extend_from_slice(SUSPENDED);
        if let Some(size) = s.size_after_suspend.take() {
            s.size = size;
        }
        if let Some((tx, events)) = s.on_resume.take() {
            for event in events {
                tx.send(event).unwrap();
            }
        }
        Ok(())
    }

    fn edit(
        &mut self,
        call: &EditorCall,
    ) -> io::Result<io::Result<Option<i32>>> {
        let mut s = self.0.borrow_mut();
        s.edits.push(call.clone());
        s.written.extend_from_slice(EDITED);
        let ran = match s.editor.as_mut() {
            Some(editor) => editor(call),
            None => Ok(()),
        };
        if s.lost_to_the_editor {
            return Err(io::Error::other("the terminal is gone"));
        }
        Ok(ran.map(|()| s.exit_code))
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle).is_some()
}

fn numbered(n: usize) -> Vec<u8> {
    (1..=n)
        .map(|i| format!("line {i}\n"))
        .collect::<String>()
        .into_bytes()
}

fn file_over(store: Arc<dyn ByteStore>) -> FileView {
    let doc: Arc<dyn Document> =
        Arc::new(StreamDocument::new(store, PlainStyler));
    FileView::new("t.txt".to_owned(), doc)
}

fn modes(progress: bool, alt_screen: bool) -> ModeConfig {
    ModeConfig {
        alt_screen,
        mouse: MouseMode::AlternateScroll,
        kitty_keyboard: true,
        progress,
        program_status: false,
        title: false,
    }
}

fn run_opts() -> RunOpts {
    RunOpts {
        modes: modes(false, true),
        panic_test: false,
    }
}

/// Unanimated, so every move lands in the frame drawn right after it, and
/// one bottom row, the status row (`--no-keys-line`: the screens here were
/// written for it).
fn still() -> Options {
    Options {
        animation: false,
        keys_line: Some(false),
        ..Options::default()
    }
}

/// A runtime over `files` in a 40×10 fake terminal, not started.
fn runtime_over(
    files: Vec<FileView>,
    opts: Options,
    run: RunOpts,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    let term = FakeTerm::default();
    term.0.borrow_mut().size = (40, 10);
    let (tx, rx) = crossbeam_channel::unbounded();
    let app = App::new(files, opts, (40, 10));
    (Runtime::new(app, term.clone(), tx, run), term, rx)
}

/// `n` numbered lines, started (first frame written).
fn started_with(
    n: usize,
    run: RunOpts,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    let store = Arc::new(MemStore::new(numbered(n)));
    let (mut rt, term, rx) =
        runtime_over(vec![file_over(store)], still(), run);
    rt.start().unwrap();
    (rt, term, rx)
}

fn started(n: usize) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    started_with(n, run_opts())
}

fn key_event(k: KeyEvent) -> Event {
    Event::App(AppEvent::Input(Input::Key(k)))
}

fn key(c: char) -> Event {
    key_event(KeyEvent::char(c))
}

/// Handles `events` as one batch, then executes and draws, as the loop does.
fn batch(
    rt: &mut Runtime<FakeTerm>,
    events: impl IntoIterator<Item = Event>,
) {
    for e in events {
        rt.handle(e);
    }
    rt.execute().unwrap();
    rt.draw();
}

fn press(rt: &mut Runtime<FakeTerm>, keys: &str) {
    batch(rt, keys.chars().map(key));
}

fn frame_row(f: &Frame, y: u16) -> String {
    let row: String = (0..f.width())
        .map(|x| f.buf.cell((x, y)).unwrap().symbol())
        .collect();
    row.trim_end().to_owned()
}

fn screen_row(s: &vt100::Screen, y: u16) -> String {
    let row = s.rows(0, s.size().1.get()).nth(usize::from(y)).unwrap();
    row.trim_end().to_owned()
}

/// The search results that arrive for `generation`, up to its end.
fn search_results(rx: &Receiver<Event>, generation: u64) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = Vec::new();
    loop {
        match rx.recv_deadline(deadline).expect("the search to end") {
            Event::App(e @ AppEvent::SearchHit { generation: g, .. })
                if g == generation =>
            {
                got.push(e);
            }
            Event::App(e @ AppEvent::SearchDone { generation: g, .. })
                if g == generation =>
            {
                got.push(e);
                return got;
            }
            _ => {}
        }
    }
}

// ---- frames ----

#[test]
fn after_a_failed_write_the_next_frame_is_drawn_in_full() {
    let (mut rt, term, _rx) = started(100);
    term.take();
    term.0.borrow_mut().failing = 1;
    press(&mut rt, "j");
    assert!(term.take().is_empty());
    press(&mut rt, "j");
    let next = term.take();
    assert!(contains(&next, CLEAR), "the terminal may show anything now");
    let mut vt = vt100::Parser::new(side(10), side(40), 0);
    vt.process(&next);
    assert_eq!(screen_row(vt.screen(), 0), frame_row(&rt.frame, 0));
    assert!(frame_row(&rt.frame, 0).starts_with("line 3"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever the keys, with the status line or without it, the terminal
    /// shows exactly the composed frame, and its cursor is visible exactly
    /// in an open prompt, where the app wants it: parking the cursor there
    /// between frames never misleads the output stage's diff.
    #[test]
    fn the_terminal_shows_the_frame_and_the_cursor_only_in_a_prompt(
        keys in proptest::collection::vec(0usize..13, 1..30),
        status_line: bool,
    ) {
        const KEYS: [KeyCode; 13] = [
            KeyCode::Char('/'),
            KeyCode::Char('l'),
            KeyCode::Char('i'),
            KeyCode::Char('e'),
            KeyCode::Char('9'),
            KeyCode::Char('j'),
            KeyCode::Char('G'),
            KeyCode::Char('?'),
            KeyCode::Esc,
            KeyCode::Enter,
            KeyCode::Backspace,
            KeyCode::PageUp,
            KeyCode::Char('n'),
        ];
        let store = Arc::new(MemStore::new(numbered(200)));
        let opts = Options {
            status_line,
            ..still()
        };
        let (mut rt, term, _rx) =
            runtime_over(vec![file_over(store)], opts, run_opts());
        rt.start().unwrap();
        let mut vt = vt100::Parser::new(side(10), side(40), 0);
        // The guard hid the cursor on entering.
        vt.process(b"\x1b[?25l");
        vt.process(&term.take());
        for k in keys {
            batch(&mut rt, [key_event(KeyEvent::plain(KEYS[k]))]);
            vt.process(&term.take());
            let s = vt.screen();
            for y in 0..10 {
                prop_assert_eq!(
                    screen_row(s, y),
                    frame_row(&rt.frame, y),
                    "row {}",
                    y
                );
            }
            match rt.app.cursor() {
                Some((x, y)) => {
                    prop_assert!(!s.hide_cursor());
                    prop_assert_eq!(s.cursor_position(), (y, x));
                }
                None => prop_assert!(s.hide_cursor()),
            }
        }
    }
}

// ---- signals and the input thread ----

#[test]
fn suspending_hands_over_the_terminal_and_comes_back_in_full_at_the_new_size()
{
    let run = RunOpts {
        modes: ModeConfig {
            title: true,
            ..modes(true, true)
        },
        panic_test: false,
    };
    let (mut rt, term, _rx) = started_with(100, run);
    term.take();
    term.0.borrow_mut().size_after_suspend = Some((50, 12));
    batch(&mut rt, [key_event(KeyEvent::ctrl('z'))]);
    assert_eq!(term.0.borrow().suspends, 1);
    assert_eq!((rt.frame.width(), rt.frame.height()), (50, 12));
    let back = term.take();
    assert!(contains(&back, CLEAR), "the shell had the screen");
    assert!(
        contains(&back, b"\x1b]9;4;1;"),
        "suspending cleared the bar"
    );
    assert!(
        contains(&back, b"\x1b]2;t.txt - "),
        "the terminal's title was restored for the shell"
    );

    batch(&mut rt, [Event::Signal(PlatformSignal::Suspend)]);
    assert_eq!(term.0.borrow().suspends, 2);
    assert!(contains(&term.take(), CLEAR));
}

// ---- commands ----

/// A clock that stands still until the test moves it.
#[derive(Clone)]
struct HandClock(Arc<Mutex<Instant>>);

impl HandClock {
    fn new() -> HandClock {
        HandClock(Arc::new(Mutex::new(Instant::now())))
    }

    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }

    /// Moves the clock to `t`, never back.
    fn set(&self, t: Instant) {
        let mut now = self.0.lock().unwrap();
        *now = (*now).max(t);
    }

    fn advance(&self, by: Duration) {
        let t = self.now() + by;
        self.set(t);
    }

    /// The clock as the app reads it.
    fn reading(&self) -> Arc<dyn Fn() -> Instant + Send + Sync> {
        let clock = self.0.clone();
        Arc::new(move || *clock.lock().unwrap())
    }
}

/// One turn of the loop at `clock`'s time: handles `events`, ticks the app
/// when a deadline has come, executes and draws.
fn turn(
    rt: &mut Runtime<FakeTerm>,
    events: impl IntoIterator<Item = Event>,
    clock: &HandClock,
) {
    for e in events {
        rt.handle(e);
    }
    rt.tick_if_due(|| clock.now());
    rt.execute().unwrap();
    rt.draw();
}

/// Whether the cells `cols` of row `y` show highlighted (all inverse) or
/// normal (none); a mix fails.
fn highlighted(
    s: &vt100::Screen,
    y: u16,
    cols: std::ops::Range<u16>,
) -> bool {
    let inverse: Vec<bool> = cols
        .clone()
        .map(|x| s.cell(y, x).unwrap().inverse())
        .collect();
    assert!(
        inverse.iter().all(|&i| i == inverse[0]),
        "row {y}, columns {cols:?}: half highlighted"
    );
    inverse[0]
}

/// Bytes whose reads past any cache take a while on every thread but the
/// one that made it: a line count on a thread of its own is never done
/// before the frame drawn next.
struct SlowToCount {
    bytes: MemStore,
    drawing: std::thread::ThreadId,
}

impl ByteStore for SlowToCount {
    fn len(&self) -> u64 {
        self.bytes.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.bytes.read_at(offset, buf)
    }
    fn read_direct(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if std::thread::current().id() != self.drawing {
            std::thread::sleep(Duration::from_millis(30));
        }
        self.bytes.read_direct(offset, buf)
    }
    fn refresh(&self) -> io::Result<few_doc::Refresh> {
        self.bytes.refresh()
    }
}

#[test]
fn a_hit_on_the_same_line_flashes_on_the_terminal() {
    // Line 50 shows three matches at columns 0, 12 and 24: the search lands
    // on the first, `n` on the second and the third, `N` on the second
    // again, the view staying where it is. Each key comes a second after the
    // last flash ended, and the loop's turns run on the app's clock. Each
    // hit blinks out of its highlight while the other two stay highlighted.
    // The same with chopped lines scrolled sideways, the matches further
    // along the line.
    let three = "target one, target two, target three";
    let right = key_event(KeyEvent::plain(KeyCode::Right));
    for (chop, line, sideways) in [
        (false, three.to_owned(), vec![]),
        (true, format!("{:<20}{three}", "line 50"), vec![right]),
    ] {
        let text: String = (1..=100)
            .map(|i| match i {
                50 => format!("{line}\n"),
                _ => format!("line {i}\n"),
            })
            .collect();
        let store = Arc::new(MemStore::new(text.into_bytes()));
        let opts = Options {
            animation: true,
            chop,
            ..Options::default()
        };
        let (mut rt, term, rx) =
            runtime_over(vec![file_over(store)], opts, run_opts());
        let clock = HandClock::new();
        rt.app.set_clock(clock.reading());
        rt.start().unwrap();
        let mut vt = vt100::Parser::new(side(10), side(40), 0);
        vt.process(&term.take());
        turn(&mut rt, sideways, &clock);
        let mut search: Vec<Event> = "/target".chars().map(key).collect();
        search.push(key_event(KeyEvent::plain(KeyCode::Enter)));
        let spans = [0..6, 12..18, 24..30];
        for (keys, hit) in [
            (search, 0),
            (vec![key('n')], 1),
            (vec![key('n')], 2),
            (vec![key('N')], 1),
        ] {
            clock.advance(Duration::from_secs(1));
            turn(&mut rt, keys, &clock);
            let generation = rt.app.search_generation().load(SeqCst);
            let results = search_results(&rx, generation);
            turn(&mut rt, results.into_iter().map(Event::App), &clock);
            let mut blinked = false;
            for frame in 0.. {
                vt.process(&term.take());
                let s = vt.screen();
                if screen_row(s, 0) == three {
                    for (i, span) in spans.iter().enumerate() {
                        let lit = highlighted(s, 0, span.clone());
                        if i == hit {
                            blinked |= !lit;
                        } else {
                            assert!(
                                lit,
                                "chop {chop}, hit {hit}: match {i} blinked"
                            );
                        }
                    }
                }
                let Some(due) = rt.app.next_deadline() else {
                    break;
                };
                clock.set(due);
                turn(&mut rt, [], &clock);
                assert!(frame < 100, "chop {chop}, hit {hit}: never ends");
            }
            let s = vt.screen();
            assert_eq!(screen_row(s, 0), three, "chop {chop}, hit {hit}");
            assert!(blinked, "chop {chop}, hit {hit} never blinked");
            for span in &spans {
                let lit = highlighted(s, 0, span.clone());
                assert!(lit, "chop {chop}, hit {hit}: at rest");
            }
        }
    }
}

#[test]
fn line_numbers_never_blink_out_as_a_long_followed_file_grows() {
    // Over 64 KiB: its lines are first counted on a thread.
    let mut text = numbered(20_000);
    let store = Arc::new(SlowToCount {
        bytes: MemStore::new(text.clone()),
        drawing: std::thread::current().id(),
    });
    let opts = Options {
        line_numbers: true,
        ..still()
    };
    let (mut rt, _term, rx) =
        runtime_over(vec![file_over(store.clone())], opts, run_opts());
    rt.start().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while rt.app.files()[0].doc().total_lines().is_none() {
        let event = rx.recv_deadline(deadline).expect("the lines counted");
        batch(&mut rt, [event]);
    }
    press(&mut rt, "F");
    for poll in 1..=3 {
        let last = 20_000 + 3 * poll;
        for n in last - 2..=last {
            text.extend(format!("line {n}\n").into_bytes());
        }
        store.bytes.set(text.clone());
        let at = Instant::now() + Duration::from_secs(poll);
        batch(&mut rt, [Event::App(AppEvent::Tick(at))]);
        // The frame drawn right after the growth.
        let rows: Vec<String> =
            (0..10).map(|y| frame_row(&rt.frame, y)).collect();
        assert!(rows.iter().all(|r| !r.contains('…')), "{last}: {rows:?}");
        assert!(
            rows[8].starts_with(&format!("{last} line {last}")),
            "{rows:?}"
        );
        assert!(rows[9].contains(&format!("–{last}/{last}")), "{rows:?}");
    }
}

// ---- the loop and the end ----

#[test]
fn file_references_are_checked_on_a_worker_and_reach_the_terminal_as_links() {
    let dir = std::env::temp_dir()
        .join(format!("few-run-refs-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "fn main() {\n    panic!();\n}\n",
    )
    .unwrap();
    std::fs::write(dir.join("log.txt"), "panicked at src/main.rs:2\n")
        .unwrap();
    let origin =
        Arc::new(crate::origin::FileOrigin::new(dir.join("log.txt")));
    let doc = origin.open().unwrap();
    let view = FileView::new("log.txt".to_owned(), doc)
        .with_origin(origin.clone(), origin.stamp());
    let (mut rt, term, rx) = runtime_over(vec![view], still(), run_opts());
    rt.app.set_hostname(Some("box".to_owned()));
    rt.start().unwrap();
    let answer = loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(event @ Event::App(AppEvent::LinkChecked { .. })) => {
                break event;
            }
            Ok(_) => {}
            Err(e) => panic!("no answer from the checker: {e}"),
        }
    };
    batch(&mut rt, [answer]);
    let out = term.take();
    let main = std::fs::canonicalize(dir.join("src/main.rs")).unwrap();
    let target = format!(";file://box{}\x1b\\", main.display());
    assert!(
        contains(&out, target.as_bytes()),
        "{target:?} in {:?}",
        String::from_utf8_lossy(&out)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_checker_that_is_gone_is_said_once_and_its_references_stay_text() {
    let text: String = (0..30).map(|n| format!("src/{n}.rs:1\n")).collect();
    let store = Arc::new(MemStore::new(text.into_bytes()));
    let (mut rt, _term, rx) =
        runtime_over(vec![file_over(store)], still(), run_opts());
    let (gone, _) = crossbeam_channel::unbounded();
    rt.checker = Checker::Running(gone);
    rt.start().unwrap();
    // Each reference on the screen is answered through the loop: found
    // nowhere.
    let answers = |told: &[Event]| {
        told.iter()
            .filter_map(|e| match e {
                Event::App(AppEvent::LinkChecked { found, .. }) => {
                    Some(found.is_some())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let told: Vec<Event> = rx.try_iter().collect();
    assert_eq!(answers(&told), [false; 9], "{told:?}");
    batch(&mut rt, told);
    let said = rt.app.message().unwrap_or_default().to_owned();
    assert_eq!(said, "Can't check links to files: it stopped");
    // The next screen's references are answered alike, without a word.
    press(&mut rt, " ");
    let told: Vec<Event> = rx.try_iter().collect();
    assert_eq!(answers(&told), [false; 9], "{told:?}");
    batch(&mut rt, told);
    assert_eq!(rt.app.message(), None);
    assert_eq!(rt.frame.links.added(), 0, "nothing is a link");
}

#[test]
fn real_x_gives_the_shell_the_bottom_rows_of_the_frame_drawn_last() {
    let run = RunOpts {
        modes: modes(false, false),
        panic_test: false,
    };
    let opts = Options {
        preset: Preset::Less,
        keys_line: Some(true),
        ..still()
    };
    let term = FakeTerm::default();
    term.0.borrow_mut().size = (40, 11);
    let (tx, rx) = crossbeam_channel::unbounded();
    let store = Arc::new(MemStore::new(numbered(100)));
    let app = App::new(vec![file_over(store)], opts, (40, 11));
    let mut rt = Runtime::new(app, term.clone(), tx, run);
    rt.start().unwrap();
    // 11 rows: one bottom row under ten rows of text.
    let mut vt = vt100::Parser::new(side(11), side(40), 0);
    vt.process(&term.take());
    assert_eq!(screen_row(vt.screen(), 9), "line 10");
    assert!(screen_row(vt.screen(), 10).starts_with(" t.txt "));
    // The window grows to 30 rows, room for the keys line, and `q` comes
    // before a frame of that size: the screen still holds the 11-row frame.
    term.0.borrow_mut().size = (40, 30);
    rt.handle(Event::Signal(PlatformSignal::Resize));
    rt.handle(key('q'));
    drop(rx);
    rt.finish();
    vt.process(&term.take());
    let rows: Vec<String> =
        (0..11).map(|y| screen_row(vt.screen(), y)).collect();
    let mut want: Vec<String> =
        (1..=10).map(|i| format!("line {i}")).collect();
    want.push(String::new());
    assert_eq!(rows, want, "the text stays, its bottom row goes");
    assert_eq!(vt.screen().cursor_position(), (10, 0));
}

// ---- the editor ----

/// A temporary directory, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, SeqCst);
        let path = std::env::temp_dir()
            .join(format!("few-run-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `bytes` as `t.txt` in `dir`, opened as few opens files, started with
/// `run` in a 40×10 fake terminal. `EDITOR` names `dir/vi`, a program there
/// (the fake terminal runs none).
fn on_disk(
    dir: &Dir,
    bytes: &[u8],
    run: RunOpts,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>, PathBuf) {
    let (mut rt, term, rx, path) =
        on_disk_as(dir, "t.txt", bytes, still(), run);
    rt.start().unwrap();
    (rt, term, rx, path)
}

/// [`on_disk`] with the file called `name` and `opts`, not started.
fn on_disk_as(
    dir: &Dir,
    name: &str,
    bytes: &[u8],
    opts: Options,
    run: RunOpts,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>, PathBuf) {
    let path = dir.0.join(name);
    std::fs::write(&path, bytes).unwrap();
    let vi = dir.0.join("vi");
    std::fs::write(&vi, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&vi, std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let origin = Arc::new(FileOrigin::new(path.clone()));
    let stamp = origin.stamp();
    let doc = origin.open().unwrap();
    let view = FileView::new(name.to_owned(), doc).with_origin(origin, stamp);
    let (mut rt, term, rx) = runtime_over(vec![view], opts, run);
    rt.editor_var = editor_is("EDITOR", vi.into_os_string());
    (rt, term, rx, path)
}

/// An environment where `name` is `value`, and nothing else is set.
fn editor_is(
    name: &'static str,
    value: impl Into<OsString>,
) -> Box<EditorVar> {
    let value = value.into();
    Box::new(move |var| (var == name).then(|| value.clone()))
}

#[test]
fn a_missing_editor_is_said_and_the_terminal_stays_few_s() {
    let dir = Dir::new();
    for (name, value) in
        [("EDITOR", "nosuch"), ("VISUAL", "/no/such/editor --wait")]
    {
        let (mut rt, term, _rx, _path) =
            on_disk(&dir, &numbered(100), run_opts());
        rt.editor_var = editor_is(name, value);
        term.take();
        press(&mut rt, "e");
        assert!(term.0.borrow().edits.is_empty(), "{value}: handed over");
        let out = term.take();
        assert!(!contains(&out, CLEAR), "{value}: drawn anew");
        let said = format!("Can't start {value}: not found");
        assert_eq!(rt.app.message(), Some(said.as_str()));
        // Every key acts as ever.
        press(&mut rt, "j");
        assert_eq!(frame_row(&rt.frame, 0), "line 2", "{value}");
    }
}

/// A view of [`ahead_doc`] over `bytes`, and the count of lines styled to
/// show them.
fn ahead_view(bytes: impl ByteStore + 'static) -> (FileView, Arc<Readers>) {
    let (doc, readers) = ahead_doc(bytes);
    (FileView::new("t.txt".to_owned(), doc), readers)
}

/// Plain text, counting the lines it styles.
struct CountedPlain(Arc<AtomicUsize>);

impl Styler for CountedPlain {
    type State = ();
    fn initial(&self) {}
    fn advance(&self, _: &[u8], _: &mut ()) {}
    fn style(&self, line: &[u8], st: &mut (), out: &mut StyledLine) {
        self.0.fetch_add(1, SeqCst);
        PlainStyler.style(line, st, out);
    }
    fn plain_text(&self, line: &[u8], out: &mut String) {
        PlainStyler.plain_text(line, out);
    }
}

#[test]
fn idle_few_does_no_work() {
    let (highlighted, readers) = ahead_view(MemStore::new(opened(500)));
    let lines = Arc::new(AtomicUsize::new(0));
    let doc = StreamDocument::new(
        Arc::new(MemStore::new(opened(500))),
        CountedPlain(Arc::clone(&lines)),
    );
    let plain = FileView::new("t.txt".to_owned(), Arc::new(doc));
    // Lines styled to show them so far.
    type Styled = Box<dyn Fn() -> usize>;
    let styled: [(&str, FileView, Styled); 2] = [
        (
            "highlighted",
            highlighted,
            Box::new(move || readers.styled()),
        ),
        ("plain", plain, Box::new(move || lines.load(SeqCst))),
    ];
    for (kind, view, styled) in styled {
        let (mut rt, term, _rx) =
            runtime_over(vec![view], still(), run_opts());
        rt.start().unwrap();
        // Nothing will ever arrive: idle turns style the screen below the
        // first (nothing is above it), then the loop ends.
        let (tx, idle) = crossbeam_channel::unbounded();
        drop(tx);
        rt.run_loop(&idle).unwrap();
        assert_eq!(styled(), 9 + 9, "{kind}");

        term.take();
        for _ in 0..3 {
            rt.run_loop(&idle).unwrap();
        }
        assert_eq!(styled(), 9 + 9, "{kind}: nothing more is styled");
        assert_eq!(
            rt.app.next_deadline(),
            None,
            "{kind}: nothing wakes few up"
        );
        assert!(term.take().is_empty(), "{kind}: nothing is drawn");
    }
}

#[test]
fn a_panic_elsewhere_stops_the_loop_at_the_next_turn_drawing_nothing() {
    let (mut rt, term, rx) = started(100);
    term.take();
    // The terminal is put back right after the frame for `j` is written; the
    // next turn has a key waiting, which must not be drawn, and then an end
    // so that a loop that ignores the restore returns Ok instead of hanging.
    term.0.borrow_mut().restore_after_write =
        Some((rt.tx.clone(), vec![key('k'), Event::InputClosed]));
    rt.tx.send(key('j')).unwrap();
    assert!(rt.run_loop(&rx).is_err());
    let state = term.0.borrow();
    let at_restore = state
        .written_at_restore
        .expect("the frame for `j` was drawn");
    assert_eq!(state.written.len(), at_restore, "nothing drawn after it");
}

// ---- standard input ----

/// What few says of piped input (OSC 7501), in each state.
const WORKING: &[u8] = b"\x1b]7501;state=working:app=few\x1b\\";
const DONE: &[u8] = b"\x1b]7501;state=done:app=few\x1b\\";
const IDLE: &[u8] = b"\x1b]7501;state=idle:app=few\x1b\\";

/// A reader that gives `bytes`, then fails as a broken pipe does.
struct Breaking(Option<Vec<u8>>);

impl io::Read for Breaking {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.take() {
            Some(bytes) => {
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
            None => Err(io::Error::other("the pipe broke")),
        }
    }
}

/// Standard input arriving from `source`, shown first, then `files`, in a
/// 40×10 fake terminal whose modes say whether it hears what few says of
/// itself, started.
fn piped_runtime(
    source: impl io::Read + Send + 'static,
    files: Vec<FileView>,
    program_status: bool,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let spool = few_stream::Spool::new().report_every(Duration::ZERO);
    let id = spool.id();
    let spool = spool
        .start(source, workers::spool_reports(tx.clone(), 0, id))
        .unwrap();
    let highlighting = crate::origin::Highlighting::of(&still());
    let (doc, stream) = crate::origin::open_stdin(
        crate::origin::StdinBytes::Arriving(spool),
        &highlighting,
    )
    .unwrap();
    let mut views =
        vec![FileView::new("stdin".to_owned(), doc).with_stream(stream)];
    views.extend(files);
    let term = FakeTerm::default();
    term.0.borrow_mut().size = (40, 10);
    let app = App::new(views, still(), (40, 10));
    let run = RunOpts {
        modes: ModeConfig {
            program_status,
            ..modes(false, true)
        },
        panic_test: false,
    };
    let mut rt = Runtime::new(app, term.clone(), tx, run);
    rt.start().unwrap();
    (rt, term, rx)
}

/// Takes the events the loop hears until standard input ends.
fn until_the_end(rt: &mut Runtime<FakeTerm>, rx: &Receiver<Event>) {
    take_until(rt, rx, |e| matches!(e, AppEvent::StreamEnded { .. }));
}

#[test]
fn piped_input_says_when_it_has_finished_and_files_say_nothing() {
    // A pipe: working while it arrives, done once it ended, idle after the
    // next key.
    let (reader, writer) = io::pipe().unwrap();
    let (mut rt, term, rx) = piped_runtime(reader, Vec::new(), true);
    assert!(contains(&term.take(), WORKING));
    drop(writer);
    until_the_end(&mut rt, &rx);
    let ended = term.take();
    assert!(contains(&ended, DONE) && !contains(&ended, IDLE));
    press(&mut rt, "j");
    assert!(contains(&term.take(), IDLE));
    press(&mut rt, "k");
    assert!(!contains(&term.take(), b"\x1b]7501;"), "told once");

    // One that broke: an error, saying so as few does.
    let (mut rt, term, rx) =
        piped_runtime(Breaking(Some(b"words\n".to_vec())), Vec::new(), true);
    until_the_end(&mut rt, &rx);
    let msg =
        b"UmVhZGluZyBzdGFuZGFyZCBpbnB1dCBzdG9wcGVkOiB0aGUgcGlwZSBicm9rZQ==";
    let error = [
        b"\x1b]7501;state=error:app=few:msg=".as_slice(),
        msg,
        b"\x1b\\",
    ]
    .concat();
    assert!(contains(&term.take(), &error));

    // Quitting once it is done leaves it idle.
    let (reader, writer) = io::pipe().unwrap();
    let (mut rt, term, rx) = piped_runtime(reader, Vec::new(), true);
    drop(writer);
    until_the_end(&mut rt, &rx);
    term.take();
    rt.handle(key('q'));
    rt.finish();
    assert!(contains(&term.take(), IDLE));

    // Then a file: idle, once the stream said anything.
    let (reader, _writer) = io::pipe().unwrap();
    let file = file_over(Arc::new(MemStore::new(numbered(3))));
    let (mut rt, term, _rx) = piped_runtime(reader, vec![file], true);
    assert!(contains(&term.take(), WORKING));
    press(&mut rt, ":n");
    assert!(contains(&term.take(), IDLE));

    // A terminal that doesn't hear it is told nothing.
    let (reader, writer) = io::pipe().unwrap();
    let (mut rt, term, rx) = piped_runtime(reader, Vec::new(), false);
    drop(writer);
    until_the_end(&mut rt, &rx);
    press(&mut rt, "j");
    rt.finish();
    assert!(!contains(&term.take(), b"\x1b]7501;"));

    // A file shown first says nothing, ever.
    let run = RunOpts {
        modes: ModeConfig {
            program_status: true,
            ..modes(false, true)
        },
        panic_test: false,
    };
    let (mut rt, term, _rx) = started_with(5, run);
    press(&mut rt, "jq");
    rt.finish();
    assert!(!contains(&term.take(), b"\x1b]7501;"));
}

// ---- frame statistics (--debug-stats) ----

/// `(bytes, rows)` from the statistics drawn at the right of `row`.
fn drawn_stats(row: &str) -> (usize, u64) {
    let (head, tail) =
        row.split_once(" bytes · ").expect("statistics on the row");
    let bytes = head.rsplit(' ').next().unwrap().parse().unwrap();
    let (micros, rows) = tail.split_once(" µs · ").expect("the time");
    micros.parse::<u64>().expect("whole microseconds");
    let rows = rows.strip_suffix(" rows").expect("the row count");
    (bytes, rows.parse().unwrap())
}

// ---- highlighting ----

/// A file of `bytes` styled by `styler`.
fn depth_view<const STRIDE: u64>(
    bytes: Vec<u8>,
    styler: Depth<STRIDE>,
) -> FileView {
    FileView::new("code.rs".to_owned(), depth_doc(bytes, styler))
}

/// What `rx` brings until an event `last` picks, handed to the loop as one
/// batch, as the loop would.
fn take_until(
    rt: &mut Runtime<FakeTerm>,
    rx: &Receiver<Event>,
    last: impl Fn(&AppEvent) -> bool,
) -> Vec<AppEvent> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut got = Vec::new();
    loop {
        let event = rx.recv_deadline(deadline).expect("the awaited event");
        let Event::App(event) = event else { continue };
        let done = last(&event);
        got.push(event);
        if done {
            break;
        }
    }
    batch(rt, got.iter().cloned().map(Event::App));
    got
}

/// The foreground of the first cell of each text row on `s`.
fn text_colours(s: &vt100::Screen) -> Vec<vt100::Color> {
    (0..s.size().0.get() - 1)
        .map(|y| s.cell(y, 0).unwrap().fgcolor())
        .collect()
}

/// What `term` shows after everything written to it so far.
fn shown(vt: &mut vt100::Parser, term: &FakeTerm) -> Vec<vt100::Color> {
    vt.process(&term.take());
    text_colours(vt.screen())
}

/// A quit key while the terminal still owes its colours (asked after the
/// first frame, never answered here) ends the loop in its own turn: what
/// comes after it is left unread, so nothing waits for the answers. The
/// app's clock stands still, so the answers stay owed throughout.
#[test]
fn a_quit_key_with_the_colours_still_owed_ends_the_loop_in_its_turn() {
    let esc = key_event(KeyEvent::plain(KeyCode::Esc));
    let ctrl_c = key_event(KeyEvent::ctrl('c'));
    for (name, quit) in [("q", key('q')), ("Esc", esc), ("Ctrl+C", ctrl_c)] {
        let store = Arc::new(MemStore::new(numbered(3)));
        let (mut rt, term, _rx) =
            runtime_over(vec![file_over(store)], still(), run_opts());
        let clock = HandClock::new();
        rt.app.set_clock(clock.reading());
        rt.start().unwrap();
        assert!(term.take().ends_with(COLOR_QUERY), "{name}");
        assert!(rt.app.answers_owed().is_some(), "{name}");
        let (tx, events) = crossbeam_channel::unbounded();
        tx.send(quit).unwrap();
        tx.send(key('j')).unwrap();
        rt.run_loop(&events).unwrap();
        assert!(rt.quitting(), "{name}");
        assert!(
            matches!(
                events.try_recv(),
                Ok(Event::App(AppEvent::Input(Input::Key(k))))
                    if k == KeyEvent::char('j')
            ),
            "{name}: what came after the quit key was read"
        );
    }
}

#[test]
fn debug_stats_report_the_previous_frame_on_the_next_one() {
    let store = Arc::new(MemStore::new(numbered(100)));
    let opts = Options {
        debug_stats: true,
        ..still()
    };
    let (mut rt, term, _rx) =
        runtime_over(vec![file_over(store)], opts, run_opts());
    rt.start().unwrap();
    let first = term.take();
    assert!(first.ends_with(COLOR_QUERY));
    assert_eq!(
        drawn_stats(&frame_row(&rt.frame, 0)),
        (0, 0),
        "nothing before"
    );

    press(&mut rt, "j");
    let second = term.take();
    let (bytes, rows) = drawn_stats(&frame_row(&rt.frame, 0));
    assert_eq!(bytes, first.len() - COLOR_QUERY.len());
    assert_eq!(rows, 9, "the nine lines of the first screen were laid out");

    press(&mut rt, "j");
    let (bytes, rows) = drawn_stats(&frame_row(&rt.frame, 0));
    assert_eq!(bytes, second.len());
    assert_eq!(rows, 1, "one new line scrolled into view");

    let mut vt = vt100::Parser::new(side(10), side(40), 0);
    vt.process(&first);
    vt.process(&second);
    vt.process(&term.take());
    assert_eq!(screen_row(vt.screen(), 0), frame_row(&rt.frame, 0));
}

#[test]
fn restarting_never_runs_two_highlighters_on_a_file_at_once() {
    let (styler, walkers) = Depth::<4096>::paced(Duration::from_millis(20));
    let view = depth_view(opened(500), styler);
    let (mut rt, _term, _rx) = runtime_over(vec![view], still(), run_opts());
    rt.start().unwrap();
    let walk_on = |lines: usize| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while walkers.lines() < lines {
            assert!(Instant::now() < deadline, "the highlighter walks");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    walk_on(1);
    for _ in 0..3 {
        // Each restart comes while the highlighter is half way through a
        // line; the new one walks a couple of lines before the next.
        let before = walkers.lines();
        rt.commands.push(Command::RestartIndexing { file: 0 });
        rt.execute().unwrap();
        walk_on(before + 2);
    }
    assert_eq!(walkers.most(), 1);
}

#[test]
fn a_styler_panic_while_drawing_leaves_the_terminal_alone_and_few_running() {
    static PASSED_ON: AtomicUsize = AtomicUsize::new(0);
    // few-term's hook chains to the hook before it, installed once per
    // process: this one, with one process per test. It passes on only the
    // panics it put the terminal back for.
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        PASSED_ON.fetch_add(1, SeqCst);
        default(info);
    }));
    let mut bytes = opened(3);
    bytes.extend(format!("{BOOM}\n").bytes());
    bytes.extend((5..=30).flat_map(|i| format!("line {i}\n").into_bytes()));
    // Its highlighter keeps nothing, so the first frame styles the exploding
    // line itself.
    let doc = StreamDocument::new(
        Arc::new(MemStore::new(bytes)),
        Depth::<4096>::new(Explodes::Showing),
    )
    .with_highlighter_budget(0);
    let view = FileView::new("code.rs".to_owned(), Arc::new(doc));
    let (mut rt, term, _rx) = runtime_over(vec![view], still(), run_opts());
    // As few does first thing.
    crate::startup::recover_styler_panics();
    // A recovered panic is not passed on: when it is, the hook above is not
    // the one that few-term's chains to (the process is shared), and what is
    // passed on says nothing. With one process per test it always is.
    std::thread::spawn(|| {
        mark_thread_recoverable();
        let _ = catch_unwind(|| panic!("probe"));
    })
    .join()
    .unwrap();
    let _ = take_recovered_panics();
    let chained = PASSED_ON.load(SeqCst) == 0;
    if std::env::var("NEXTEST_EXECUTION_MODE").as_deref()
        == Ok("process-per-test")
    {
        assert!(chained, "few-term's hook chains to the one above");
    }

    // The first frame shows the exploding line. One idle turn after it.
    rt.start().unwrap();
    let (tx, idle) = crossbeam_channel::unbounded();
    drop(tx);
    rt.run_loop(&idle).unwrap();
    let mut vt = vt100::Parser::new(side(10), side(40), 0);
    assert_eq!(shown(&mut vt, &term), [vt100::Color::Default; 9]);
    assert_eq!(screen_row(vt.screen(), 4), BOOM);
    let failed = "Highlighting failed: the styler exploded";
    assert_eq!(rt.app.message(), Some(failed));
    assert!(screen_row(vt.screen(), 9).contains("Highlighting failed"));
    if chained {
        assert_eq!(PASSED_ON.load(SeqCst), 0, "the terminal was put back");
    }

    // The message goes with the next key and does not come back.
    press(&mut rt, "j");
    rt.run_loop(&idle).unwrap();
    assert_eq!(shown(&mut vt, &term), [vt100::Color::Default; 9]);
    assert_eq!(screen_row(vt.screen(), 0), "line 1");
    assert!(!screen_row(vt.screen(), 9).contains("Highlighting failed"));

    // Any other panic on this thread still puts the terminal back.
    let _ = catch_unwind(|| panic!("elsewhere"));
    if chained {
        assert_eq!(PASSED_ON.load(SeqCst), 1);
    }
}

// ---- images ----

/// A terminal told to draw kitty's pictures (`--images kitty`), 40×10,
/// whose cells are `cell_px` pixels (`None`: it does not tell), showing a
/// 100×50 px picture.
fn kitty_terminal(
    cell_px: Option<(u16, u16)>,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    let view = image_view("pic.png", TestImage::new((100, 50)));
    kitty_terminal_showing(vec![view], cell_px, run_opts())
}

/// [`kitty_terminal`] showing `files`, set up as `run` says.
fn kitty_terminal_showing(
    files: Vec<FileView>,
    cell_px: Option<(u16, u16)>,
    run: RunOpts,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    let graphics = crate::startup::graphics_for(Images::Kitty, &|_| None);
    showing(
        files,
        Setup {
            cell_px,
            graphics,
            run,
            ..Setup::default()
        },
    )
}

/// The terminal images are shown in.
struct Setup {
    size: (u16, u16),
    /// The size of a cell in pixels (`None`: the terminal does not tell).
    cell_px: Option<(u16, u16)>,
    graphics: Graphics,
    /// Inside tmux.
    tmux: bool,
    opts: Options,
    run: RunOpts,
    /// Where kitty's pictures may be written for the terminal to read, as
    /// process 4242 writes them (`None`: never, as over SSH).
    files: Option<PathBuf>,
}

impl Default for Setup {
    fn default() -> Setup {
        Setup {
            size: (40, 10),
            cell_px: Some((10, 20)),
            graphics: Graphics::Ask,
            tmux: false,
            opts: still(),
            run: run_opts(),
            files: None,
        }
    }
}

/// A runtime showing `files` in the fake terminal `setup` describes, not
/// started.
fn showing(
    files: Vec<FileView>,
    setup: Setup,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    let term = FakeTerm::default();
    {
        let mut s = term.0.borrow_mut();
        s.size = setup.size;
        s.cell_px = setup.cell_px;
    }
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut app = App::new(files, setup.opts, setup.size);
    app.set_graphics(setup.graphics);
    app.set_tmux(setup.tmux);
    app.set_picture_files(
        setup.files.map(|dir| PictureFiles::in_dir(dir, 4242)),
    );
    (Runtime::new(app, term.clone(), tx, setup.run), term, rx)
}

/// Handles what the workers send until an image is decoded, then draws.
fn until_the_image(rt: &mut Runtime<FakeTerm>, rx: &Receiver<Event>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = rx.recv_deadline(deadline).expect("the image never came");
        let decoded = matches!(
            event,
            Event::App(
                AppEvent::ImageReady { .. } | AppEvent::ImageFailed { .. }
            )
        );
        rt.handle(event);
        if decoded {
            break;
        }
    }
    rt.execute().unwrap();
    rt.draw();
}

/// 100×50 px in 10×20 px cells: 10 columns by 3 rows, id 1, padded to
/// the 100×60 px of its cells.
const TRANSMIT: &[u8] = b"\x1b_Ga=T,U=1,f=32,s=100,v=60,o=z,i=1,c=10,r=3,";
/// The top left cell of the image.
const CORNER: &str = "\u{10EEEE}\u{0305}\u{0305}";
const DELETE: &[u8] = b"\x1b_Ga=d,d=I,i=1,q=2\x1b\\";

#[test]
fn a_kitty_terminal_gets_the_image() {
    let (mut rt, term, rx) = kitty_terminal(Some((10, 20)));
    rt.start().unwrap();
    let first = term.take();
    assert!(contains(&first, SYNC_END), "a first frame");
    assert!(
        !contains(&first, b"\x1b_G"),
        "it does not wait for the image"
    );

    until_the_image(&mut rt, &rx);
    let out = term.take();
    let sent = find(&out, TRANSMIT).expect("the image is sent");
    let corner = find(&out, CORNER.as_bytes()).expect("its cells are drawn");
    assert!(sent < corner, "the image before its cells");
    assert!(
        contains(&out[sent..corner], b"38;2;0;0;1m"),
        "named by colour"
    );

    // Drawn again after the help covered it, never sent again.
    press(&mut rt, "?");
    batch(&mut rt, [key_event(KeyEvent::plain(KeyCode::Esc))]);
    let out = term.take();
    assert!(contains(&out, CORNER.as_bytes()));
    assert!(!contains(&out, b"\x1b_G"));
}

#[test]
fn a_text_first_never_waits_for_the_display() {
    // The display is slow to ask: the text's frame comes without it, and
    // the image, shown second, at the scale it says (2: 20 columns by 5).
    // Never asked while the text shows, so never waited for: told by what
    // the display was asked, not by a clock a busy machine stretches.
    let asked = Arc::new(Mutex::new(false));
    let record = asked.clone();
    let slow = move || {
        *record.lock().unwrap() = true;
        std::thread::sleep(Duration::from_millis(300));
        Some(2)
    };
    let text = file_over(Arc::new(MemStore::new(numbered(3))));
    let view = image_view("pic.png", TestImage::new((100, 50)));
    let (mut rt, term, rx) =
        kitty_terminal_showing(vec![text, view], Some((10, 20)), run_opts());
    rt.app
        .set_display_scale(crate::app::DisplayScale::OnFirstImage(Box::new(
            slow,
        )));
    rt.start().unwrap();
    assert!(contains(&term.take(), SYNC_END), "the text's frame");
    assert!(!*asked.lock().unwrap(), "not asked for text");

    press(&mut rt, ":n");
    assert!(*asked.lock().unwrap(), "asked when the image shows");
    rt.draw();
    until_the_image(&mut rt, &rx);
    assert!(contains(&term.take(), b",i=1,c=20,r=5,"));
}

/// How many times `needle` is in `hay`.
fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

#[test]
fn real_no_init_deletes_only_what_the_last_page_does_not_show() {
    // A picture viewed earlier went when its file was left. The one shown
    // stays with the last page.
    let first = image_view("one.png", TestImage::new((100, 50)));
    let second = image_view("two.png", TestImage::new((100, 50)));
    let run = RunOpts {
        modes: modes(false, false),
        panic_test: false,
    };
    let (mut rt, term, rx) =
        kitty_terminal_showing(vec![first, second], Some((10, 20)), run);
    rt.start().unwrap();
    until_the_image(&mut rt, &rx);
    term.take();
    press(&mut rt, ":n");
    assert!(
        contains(&term.take(), DELETE),
        "the first goes as it is left"
    );
    until_the_image(&mut rt, &rx);
    term.take();
    press(&mut rt, "q");
    rt.finish();
    assert!(!contains(&term.take(), b"\x1b_G"), "the second stays");
}

// ---- asking the terminal ----

/// Asks for the terminal's name and version.
const NAME: &[u8] = b"\x1b[>q";
/// kitty's graphics query, as few sends it.
const QUERY: &[u8] = b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\";
/// Asks for the device attributes, which every terminal answers.
const ATTRIBUTES: &[u8] = b"\x1b[c";

fn reply(r: Reply) -> Event {
    Event::App(AppEvent::Input(Input::Reply(r)))
}

/// kitty's yes to the query.
fn kitty_ok() -> Event {
    reply(Reply::KittyGraphics(b"i=31;OK".to_vec()))
}

#[test]
fn files_handed_over_in_a_frame_the_terminal_never_got_are_deleted() {
    let dir = Dir::new();
    let view = image_view("pic.png", TestImage::new((100, 50)));
    let setup = Setup {
        files: Some(dir.0.clone()),
        ..Setup::default()
    };
    let (mut rt, term, rx) = showing(vec![view], setup);
    rt.start().unwrap();
    term.take();
    std::fs::remove_file(dir.0.join("tty-graphics-protocol-few-4242-1.rgba"))
        .unwrap();
    let file_ok = reply(Reply::KittyGraphics(b"i=30;OK".to_vec()));
    let ghostty = reply(Reply::XtVersion("ghostty 1.3.2".to_owned()));
    let attributes = reply(Reply::DeviceAttributes(vec![62, 22]));
    batch(&mut rt, [ghostty, kitty_ok(), file_ok, attributes]);
    // The frame that sends the picture never reaches the terminal.
    term.0.borrow_mut().failing = 1;
    until_the_image(&mut rt, &rx);
    let files = || std::fs::read_dir(&dir.0).unwrap().count();
    assert_eq!(files(), 0, "the file sent with it is deleted");
    // The next frame, which goes through, asks for it again, from a new
    // file.
    rt.draw();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = rx.recv_deadline(deadline).expect("written again");
        let written =
            matches!(event, Event::App(AppEvent::ImageWritten { .. }));
        rt.handle(event);
        if written {
            break;
        }
    }
    rt.execute().unwrap();
    rt.draw();
    let out = term.take();
    let sent = b"\x1b_Ga=T,U=1,f=32,t=t,s=100,v=60,i=1,c=10,r=3,q=1;";
    assert!(contains(&out, sent), "sent again");
    assert_eq!(files(), 1, "handed to the terminal");
}

// ---- iTerm2's inline images ----

/// How an inline image starts, as few draws one.
const INLINE: &[u8] = b"\x1b]1337;File=inline=1;size=";

/// The letter an image row shows on the replayed screen: `a` for row 0.
fn letter(row: u32) -> char {
    char::from(b'a' + (row % 26) as u8)
}

/// The rows of an inline image (`ESC ] 1337 ; … BEL` without the BEL):
/// its width in cells, and the image row each of its rows shows, read
/// from the first pixel of the row as a mapped test image renders it, 20
/// px a row.
fn inline_rows(picture: &[u8]) -> (usize, Vec<u32>) {
    use base64::Engine;
    let text = std::str::from_utf8(picture).unwrap();
    let (keys, data) = text.split_once(':').unwrap();
    let key = |name: &str| -> usize {
        let value = keys.split(';').find_map(|k| k.strip_prefix(name));
        value.unwrap().parse().unwrap()
    };
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(png_bytes))
        .read_info()
        .unwrap();
    let mut px = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut px).unwrap();
    let rows = key("height=");
    let shown = (0..rows)
        .map(|i| {
            let y = i * info.height as usize / rows;
            let at = y * info.width as usize * 4;
            (u32::from(px[at]) | (u32::from(px[at + 1]) << 8)) / 20
        })
        .collect();
    (key("width="), shown)
}

/// How a sixel picture starts, as few draws one.
const SIXEL: &[u8] = b"\x1bP0;1;0q";

/// Feeds `bytes` to `vt` as a terminal that draws pictures over the cells
/// shows them: each picture's cells show its rows' letters, from the
/// cursor on. Inline images are of mapped test images, sixel pictures of
/// striped ones, in cells 10 px wide.
fn replay(vt: &mut vt100::Parser, bytes: &[u8]) {
    replay_inline_as(vt, bytes, |picture| {
        let (width, rows) = inline_rows(picture);
        rows.into_iter()
            .map(|row| std::iter::repeat_n(letter(row), width).collect())
            .collect()
    });
}

/// [`replay`], an inline image's cells showing what `inline` reads of it
/// (`ESC ] 1337 ; … BEL` without the BEL): one line for each of its rows.
fn replay_inline_as(
    vt: &mut vt100::Parser,
    bytes: &[u8],
    inline: fn(&[u8]) -> Vec<String>,
) {
    let mut rest = bytes;
    loop {
        let next = [find(rest, INLINE), find(rest, SIXEL)];
        let Some(at) = next.iter().flatten().min().copied() else {
            break;
        };
        let (before, picture) = rest.split_at(at);
        vt.process(before);
        let (y, x) = vt.screen().cursor_position();
        let (lines, len): (Vec<String>, usize) = if next[0] == Some(at) {
            let end = picture.iter().position(|&b| b == 0x07).unwrap();
            (inline(&picture[..end]), end + 1)
        } else {
            let end = find(picture, b"\x1b\\").unwrap() + 2;
            let sixel = Sixel::read(&picture[..end]);
            let width = sixel.size.0 as usize / 10;
            let rows = sixel.striped_rows().into_iter();
            let lines = rows
                .map(|row| std::iter::repeat_n(letter(row), width).collect());
            (lines.collect(), end)
        };
        let mut paint = Vec::new();
        for (i, line) in (0..).zip(lines) {
            paint.extend_from_slice(
                format!("\x1b[{};{}H{line}", y + 1 + i, x + 1).as_bytes(),
            );
        }
        vt.process(&paint);
        rest = &picture[len..];
    }
    vt.process(rest);
}

/// The text of each row of `area` on `s`.
fn rows_of(s: &vt100::Screen, area: Rect) -> Vec<String> {
    (area.top()..area.bottom())
        .map(|y| {
            (area.left()..area.right())
                .map(|x| s.cell(y, x).unwrap().contents())
                .collect()
        })
        .collect()
}

/// `n` rows of `width` letters, from image row `first` on.
fn letters(first: u32, n: u32, width: usize) -> Vec<String> {
    (first..first + n)
        .map(|row| std::iter::repeat_n(letter(row), width).collect())
        .collect()
}

// ---- moving pictures ----

/// Options that let pictures move.
fn moving_opts() -> Options {
    Options {
        animation: true,
        ..still()
    }
}

/// Handles what the workers send until a moving picture's frames are
/// read, then draws.
fn until_the_frames(rt: &mut Runtime<FakeTerm>, rx: &Receiver<Event>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event =
            rx.recv_deadline(deadline).expect("the frames never came");
        let read = matches!(event, Event::App(AppEvent::Animated { .. }));
        rt.handle(event);
        if read {
            break;
        }
    }
    rt.execute().unwrap();
    rt.draw();
}

/// A terminal told to draw iTerm2's pictures (`--images iterm2`), `size`
/// cells of 10×20 px, showing `files`, pictures moving.
fn inline_terminal_showing(
    files: Vec<FileView>,
    size: (u16, u16),
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    showing(
        files,
        Setup {
            size,
            graphics: crate::startup::graphics_for(Images::Iterm2, &|_| None),
            opts: moving_opts(),
            ..Setup::default()
        },
    )
}

/// The cells the file drawn in `out` takes as `terminal` reads its keys,
/// for a picture of `px` pixels in cells of 10×20 px: WezTerm keeps the
/// width and makes the height follow the picture's shape when told to
/// keep it; iTerm2 fits the picture inside the cells it is given.
fn file_box(out: &[u8], terminal: &str, px: (u32, u32)) -> (u32, u32) {
    let file = STANDARD.encode(crate::test_image::MOVING_FILE);
    let at = find(out, file.as_bytes()).expect("the file is drawn");
    let start = rfind(&out[..at], INLINE).expect("as an inline image");
    let keys =
        std::str::from_utf8(&out[start + INLINE.len()..at - 1]).unwrap();
    let key = |name: &str| {
        keys.split(';')
            .find_map(|k| k.strip_prefix(name)?.strip_prefix('='))
            .unwrap_or_else(|| panic!("no {name} in {keys}"))
    };
    let pixels = |value: &str, cell: u32| match value.strip_suffix("px") {
        Some(n) => n.parse::<u32>().unwrap(),
        None => value.parse::<u32>().unwrap() * cell,
    };
    let (w, mut h) = (pixels(key("width"), 10), pixels(key("height"), 20));
    if terminal == "WezTerm" && key("preserveAspectRatio") == "1" {
        h = w * px.1 / px.0;
    }
    (w.div_ceil(10), h.div_ceil(20))
}

// ---- sixel pictures ----

/// A terminal told to draw sixel (`--images sixel`), `size` cells of
/// 10×20 px, showing `files` with `opts`.
fn sixel_terminal_showing(
    files: Vec<FileView>,
    size: (u16, u16),
    opts: Options,
) -> (Runtime<FakeTerm>, FakeTerm, Receiver<Event>) {
    let graphics = crate::startup::graphics_for(Images::Sixel, &|_| None);
    showing(
        files,
        Setup {
            size,
            graphics,
            opts,
            ..Setup::default()
        },
    )
}

/// What few writes before a sixel picture of `width` cells over
/// `rows` (1-based) from column `x` (1-based): each row erased with the
/// default pen and written over with blanks, then a move to its corner.
fn erased_for_sixel(
    x: u16,
    rows: std::ops::RangeInclusive<u16>,
    width: usize,
) -> Vec<u8> {
    let blanks = " ".repeat(width);
    let mut out = String::new();
    for y in rows.clone() {
        out.push_str(&format!("\x1b[{y};{x}H\x1b[{width}X{blanks}"));
    }
    out.push_str(&format!("\x1b[{};{x}H", rows.start()));
    out.into_bytes()
}

#[test]
fn the_file_drawn_whole_stays_inside_the_pictures_box_in_each_terminal() {
    // 95×200 px is 10 columns by 10 rows of 10×20 px, the last column
    // only part used: read as each terminal reads it, the file never takes
    // more. Every terminal is sent the same file, whatever it is called.
    let view = image_view("pic.gif", TestImage::moving((95, 200), 3));
    let (mut rt, term, rx) = inline_terminal_showing(vec![view], (40, 12));
    rt.start().unwrap();
    until_the_image(&mut rt, &rx);
    until_the_frames(&mut rt, &rx);
    let out = term.take();
    for terminal in ["WezTerm", "iTerm2"] {
        let (cols, rows) = file_box(&out, terminal, (95, 200));
        assert!(cols <= 10 && rows <= 10, "{terminal}: {cols}×{rows}");
    }
}

#[test]
fn sixel_terminals_get_a_picture_drawn_over_its_cells() {
    // 100×50 px: 10 columns by 3 rows from column 15, its box.
    let image = Rect::new(15, 0, 10, 3);
    let text = file_over(Arc::new(MemStore::new(numbered(3))));
    let view = image_view("pic.png", TestImage::striped((100, 50)));
    let (mut rt, term, rx) =
        sixel_terminal_showing(vec![view, text], (40, 10), still());
    let mut vt = vt100::Parser::new(side(10), side(40), 0);
    rt.start().unwrap();
    let first = term.take();
    replay(&mut vt, &first);
    assert!(!contains(&first, SIXEL), "it does not wait for the picture");
    for question in [NAME, QUERY, ATTRIBUTES] {
        assert!(!contains(&first, question), "nothing is asked");
    }

    until_the_image(&mut rt, &rx);
    let out = term.take();
    let at = find(&out, SIXEL).expect("the picture");
    assert!(out[..at].ends_with(&erased_for_sixel(16, 1..=3, 10)));
    assert!(out[at..].starts_with(b"\x1bP0;1;0q\"1;1;100;60#"));
    assert_eq!(count(&out, SIXEL), 1);
    replay(&mut vt, &out);
    assert_eq!(rows_of(vt.screen(), image), letters(0, 3, 10));

    // The help is drawn over all of it; closed, it is drawn again.
    press(&mut rt, "?");
    let out = term.take();
    assert!(!contains(&out, SIXEL));
    replay(&mut vt, &out);
    assert_ne!(rows_of(vt.screen(), image), letters(0, 3, 10));
    batch(&mut rt, [key_event(KeyEvent::plain(KeyCode::Esc))]);
    let out = term.take();
    assert_eq!(count(&out, SIXEL), 1);
    replay(&mut vt, &out);
    assert_eq!(rows_of(vt.screen(), image), letters(0, 3, 10));

    // Another file's text is drawn over all of it; back, it is drawn again.
    press(&mut rt, ":n");
    replay(&mut vt, &term.take());
    assert!(
        rows_of(vt.screen(), image)
            .iter()
            .all(|r| r.trim().is_empty())
    );
    assert_eq!(screen_row(vt.screen(), 0), "line 1");
    press(&mut rt, ":p");
    replay(&mut vt, &term.take());
    assert_eq!(rows_of(vt.screen(), image), letters(0, 3, 10));

    // Quitting writes nothing for it: leaving the alternate screen takes
    // it.
    press(&mut rt, "q");
    rt.finish();
    assert!(term.take().is_empty());
}

// ---- the LESSOPEN preprocessor ----

/// The file at `path` shown as it is, given to the `LESSOPEN`
/// preprocessor before, as few shows a file that went through it and
/// came back as it is: given again when it changes, and on `r`; `ran`
/// false for one given to it only when first shown.
#[cfg(unix)]
fn given_to_lessopen(path: &std::path::Path, ran: bool) -> FileView {
    let origin = FileOrigin::new(path.to_owned());
    let stamp = origin.stamp();
    let doc = origin.open().unwrap();
    let given = Arc::new(FileOrigin::new(path.to_owned()));
    FileView::new("t.txt".to_owned(), doc)
        .with_origin(Arc::new(origin), stamp.clone())
        .given_to(given, stamp, ran, crate::app::GivenTo::Lessopen)
}

/// A shell script running `body` in `dir`, and `LESSOPEN` running it in
/// the form `bars` (`|`, `||`, or none for a file's name).
#[cfg(unix)]
fn lessopen_script(dir: &Dir, bars: &str, body: &str) -> String {
    let script = dir.0.join("lesspipe");
    std::fs::write(&script, body).unwrap();
    format!("{bars}sh '{}' %s", script.display())
}

/// Makes a named pipe at `path`: a script reading it waits until the test
/// opens it to write ([`let_go`]).
#[cfg(unix)]
fn gate(path: &std::path::Path) {
    let made = std::process::Command::new("mkfifo").arg(path).status();
    assert!(made.unwrap().success());
}

/// Lets a script waiting on the named pipe `path` ([`gate`]) go on.
#[cfg(unix)]
fn let_go(path: &std::path::Path) {
    use std::io::Write;
    let mut pipe =
        std::fs::OpenOptions::new().write(true).open(path).unwrap();
    pipe.write_all(b"\n").unwrap();
}

/// Whether process `pid` still exists (a zombie too: not waited for).
#[cfg(unix)]
fn alive(pid: &str) -> bool {
    let mut kill = std::process::Command::new("kill");
    kill.args(["-0", pid]).stderr(std::process::Stdio::null());
    kill.status().unwrap().success()
}

/// The process ids `path` lists once it lists `n`, a line each.
#[cfg(unix)]
fn pids_once(path: &std::path::Path, n: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let pids: Vec<String> = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        if pids.len() >= n {
            return pids;
        }
        assert!(Instant::now() < deadline, "only {pids:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn a_run_nothing_can_start_is_answered_at_once() {
    let dir = Dir::new();
    let path = dir.0.join("data.txt");
    std::fs::write(&path, "words\n").unwrap();
    // No preprocessor in the runtime to give the file to.
    let view = given_to_lessopen(&path, true);
    let (mut rt, _term, _rx) = runtime_over(vec![view], still(), run_opts());
    rt.start().unwrap();
    press(&mut rt, "r");
    assert_eq!(
        rt.app.message(),
        Some("Can't reload t.txt: nothing runs it")
    );
    assert_eq!(frame_row(&rt.frame, 0), "words");
}

#[cfg(unix)]
#[test]
fn leaving_or_quitting_stops_a_run_still_waiting_and_leaves_no_process() {
    let dir = Dir::new();
    let (first, second) = (dir.0.join("first.txt"), dir.0.join("second.txt"));
    std::fs::write(&first, "first\n").unwrap();
    std::fs::write(&second, "second\n").unwrap();
    let pids = dir.0.join("pids");
    let never = dir.0.join("never");
    gate(&never);
    let lessopen = lessopen_script(
        &dir,
        "|",
        &format!(
            "echo $$ >> '{}'; read _ < '{}'",
            pids.display(),
            never.display()
        ),
    );
    let views = vec![
        given_to_lessopen(&first, true),
        given_to_lessopen(&second, false),
    ];
    let (rt, _term, _rx) = runtime_over(views, still(), run_opts());
    let mut rt = rt.with_reruns(crate::startup::rerunner_for(&lessopen));
    rt.start().unwrap();
    press(&mut rt, "r");
    let waiting = pids_once(&pids, 1);
    // Leaving the file stops its run; the next one is given to the
    // preprocessor as it is first shown.
    press(&mut rt, ":n");
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(&waiting[0]) {
        assert!(Instant::now() < deadline, "the first run still goes on");
        std::thread::sleep(Duration::from_millis(10));
    }
    let waiting = pids_once(&pids, 2);
    assert_eq!(frame_row(&rt.frame, 0), "second");
    press(&mut rt, "q");
    rt.finish();
    assert!(!alive(&waiting[1]), "quitting stopped it and waited for it");
}

/// Gives files to the preprocessor as the one it holds does, then takes a
/// while to answer: the text that made can arrive in full before the
/// answer goes.
#[cfg(unix)]
struct SlowToAnswer(Arc<dyn Preprocess>);

#[cfg(unix)]
impl Preprocess for SlowToAnswer {
    fn remake(
        &self,
        given: &std::path::Path,
        stopper: &crate::lessopen::Stopper,
        spool: &Spooling<'_>,
        runs_lessopen: &dyn Fn(),
    ) -> Option<crate::app::Remake> {
        let made = self.0.remake(given, stopper, spool, runs_lessopen);
        std::thread::sleep(Duration::from_millis(200));
        made
    }
}

// ---- compressed files ----

#[cfg(unix)]
#[test]
fn a_tarball_shown_after_the_first_goes_to_lessopen_said_while_it_runs() {
    let dir = Dir::new();
    let path = dir.0.join("x.tar.gz");
    // What a tarball holds shows as binary.
    let tar = [b"notes.txt".as_slice(), &[0; 503], b"words\n"].concat();
    std::fs::write(&path, packed(Compression::Gzip, &tar)).unwrap();
    let held = dir.0.join("held");
    gate(&held);
    let body =
        format!("read _ < '{}'; echo 'files in the archive'", held.display());
    let lessopen = lessopen_script(&dir, "|", &body);
    let first = file_over(Arc::new(MemStore::new(b"first\n".to_vec())));
    let (_, doc, stream) = crate::app::not_unpacked_yet(&path);
    let origin = Arc::new(FileOrigin::new(path.clone()));
    let stamp = origin.stamp();
    let tarball = FileView::new("x.tar.gz".to_owned(), doc)
        .with_stream(stream)
        .given_to(origin, stamp, false, GivenTo::Unpacking);
    let (rt, _term, rx) =
        runtime_over(vec![first, tarball], still(), run_opts());
    let mut rt = rt.with_reruns(crate::startup::rerunner_for(&lessopen));
    rt.start().unwrap();
    press(&mut rt, ":n");
    // Through the runtime's own worker: said while the preprocessor runs.
    let deadline = Instant::now() + Duration::from_secs(10);
    while rt.app.message() != Some("Running LESSOPEN…") {
        let event = rx.recv_deadline(deadline).expect("said while it runs");
        batch(&mut rt, [event]);
    }
    let_go(&held);
    while frame_row(&rt.frame, 0) != "files in the archive" {
        let event = rx.recv_deadline(deadline).expect("its listing shows");
        batch(&mut rt, [event]);
    }
    press(&mut rt, "q");
    let quitting = Instant::now();
    rt.finish();
    assert!(
        quitting.elapsed() < Duration::from_secs(2),
        "few quits at once"
    );
}

// ---- pages ----

#[cfg(unix)]
#[test]
fn text_a_run_prints_is_heard_of_only_after_its_answer() {
    let dir = Dir::new();
    let path = dir.0.join("data.txt");
    std::fs::write(&path, "words\n").unwrap();
    // Short text, which ends long before the answer goes: its end must not
    // come first, which would leave the text arriving for good.
    let lessopen = lessopen_script(&dir, "|", r#"sed 's/^/made: /' "$1""#);
    let view = given_to_lessopen(&path, true);
    let (rt, _term, rx) = runtime_over(vec![view], still(), run_opts());
    let slow = SlowToAnswer(crate::startup::rerunner_for(&lessopen));
    let mut rt = rt.with_reruns(Arc::new(slow));
    rt.start().unwrap();
    // Once over the file as it is, once over the text made before.
    for round in 0..2 {
        press(&mut rt, "r");
        take_until(&mut rt, &rx, |e| {
            matches!(e, AppEvent::Preprocessed { .. })
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while rt.app.files()[0].arriving() {
            let event = rx.recv_deadline(deadline);
            let event = event.unwrap_or_else(|_| {
                panic!("round {round}: its end never came")
            });
            batch(&mut rt, [event]);
        }
        assert_eq!(frame_row(&rt.frame, 0), "made: words", "round {round}");
    }
}
