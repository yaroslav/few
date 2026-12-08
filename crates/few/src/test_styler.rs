//! A styler for tests whose colours depend on every line above, so what a
//! highlighter knows shows on screen: documents with it, and the text they
//! are tested with.

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use few_doc::{Document, StyledLine, Styler};
use few_stream::{ByteStore, MemStore, StreamDocument};
use ratatui_core::style::{Color, Style};

/// The line [`Depth`] panics on, where it was told to.
pub(crate) const BOOM: &str = "boom";

/// What [`Depth`] does with a line that is exactly [`BOOM`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Explodes {
    /// Styles it like any other.
    Never,
    /// Panics when a thread that shows the line styles it: any thread but
    /// the highlighter's.
    Showing,
}

/// Colours each line [`colour`]`(n)` for the `n` braces `{` open before it
/// (a `}` closes one), so a line's colour depends on every line above it.
/// Keeps a checkpoint every `STRIDE` bytes.
pub(crate) struct Depth<const STRIDE: u64> {
    explodes: Explodes,
    /// How long the highlighter takes over each line.
    pace: Duration,
    walkers: Arc<Walkers>,
    /// Holds the highlighter on a [`BOOM`] line until the test lets it go.
    hold: Option<Arc<Hold>>,
    readers: Arc<Readers>,
    /// How long styling a line to show it takes.
    cost: Duration,
}

/// What a test does each time a line is styled to show it, given the count
/// so far.
type OnLine = Box<dyn Fn(usize) + Send>;

/// The lines styled on threads other than the highlighter's (to show them),
/// and what a test does each time.
#[derive(Default)]
pub(crate) struct Readers {
    styled: AtomicUsize,
    on_line: Mutex<Option<OnLine>>,
}

impl Readers {
    /// Lines styled to show them so far.
    pub(crate) fn styled(&self) -> usize {
        self.styled.load(SeqCst)
    }

    fn count(&self) {
        let styled = self.styled.fetch_add(1, SeqCst) + 1;
        if let Some(f) = &*self.on_line.lock().unwrap() {
            f(styled);
        }
    }
}

/// The test's side of a held highlighter.
#[derive(Default)]
pub(crate) struct Hold {
    released: Mutex<bool>,
    changed: Condvar,
}

impl Hold {
    /// Waits until released, or for long enough that a test that never
    /// releases fails rather than hangs.
    fn wait(&self) {
        let released = self.released.lock().unwrap();
        let patience = Duration::from_secs(10);
        let _ = self.changed.wait_timeout_while(released, patience, |r| !*r);
    }
}

/// The highlighters walking a [`Depth`] document: how many are on a line
/// now, the most there ever were at once, and the lines they walked.
#[derive(Default)]
pub(crate) struct Walkers {
    now: AtomicUsize,
    most: AtomicUsize,
    lines: AtomicUsize,
}

impl Walkers {
    /// The most highlighters ever on a line at once.
    pub(crate) fn most(&self) -> usize {
        self.most.load(SeqCst)
    }

    /// Lines the highlighters walked so far.
    pub(crate) fn lines(&self) -> usize {
        self.lines.load(SeqCst)
    }
}

/// The name of the thread a document's highlighter runs on.
const HIGHLIGHTER: Option<&str> = Some("few-style");

impl<const STRIDE: u64> Depth<STRIDE> {
    pub(crate) fn new(explodes: Explodes) -> Self {
        Depth {
            explodes,
            pace: Duration::ZERO,
            walkers: Arc::default(),
            hold: None,
            readers: Arc::default(),
            cost: Duration::ZERO,
        }
    }

    /// The lines this styler styled to show them.
    pub(crate) fn readers(&self) -> Arc<Readers> {
        Arc::clone(&self.readers)
    }

    /// A styler whose highlighter takes `pace` over each line, and the
    /// record of its highlighters.
    pub(crate) fn paced(pace: Duration) -> (Self, Arc<Walkers>) {
        let walkers = Arc::new(Walkers::default());
        let styler = Depth {
            pace,
            walkers: Arc::clone(&walkers),
            ..Depth::new(Explodes::Never)
        };
        (styler, walkers)
    }

    /// What the highlighter does on each line it walks, styling it or not: it
    /// takes its pace, is counted, and waits on a [`BOOM`] line while held.
    fn walk(&self, line: &[u8]) {
        let w = &self.walkers;
        w.most.fetch_max(w.now.fetch_add(1, SeqCst) + 1, SeqCst);
        std::thread::sleep(self.pace);
        w.lines.fetch_add(1, SeqCst);
        w.now.fetch_sub(1, SeqCst);
        if let Some(hold) =
            self.hold.as_ref().filter(|_| line == BOOM.as_bytes())
        {
            hold.wait();
        }
    }

    /// Moves `open` over `line`, which is being styled (shown) or only
    /// advanced over.
    fn step(&self, line: &[u8], open: &mut u32, shown: bool) {
        let on_highlighter = std::thread::current().name() == HIGHLIGHTER;
        if on_highlighter {
            self.walk(line);
        }
        let explodes = match self.explodes {
            Explodes::Never => false,
            Explodes::Showing => shown && !on_highlighter,
        };
        if explodes && line == BOOM.as_bytes() {
            panic!("the styler exploded");
        }
        *open = line.iter().fold(*open, |open, &b| match b {
            b'{' => open + 1,
            b'}' => open.saturating_sub(1),
            _ => open,
        });
    }
}

/// The foreground of a line with `open` braces open before it.
pub(crate) fn colour(open: u8) -> Color {
    Color::Indexed(open)
}

impl<const STRIDE: u64> Styler for Depth<STRIDE> {
    type State = u32;

    const CHECKPOINT_STRIDE: Option<u64> = Some(STRIDE);

    fn initial(&self) -> u32 {
        0
    }

    fn advance(&self, line: &[u8], open: &mut u32) {
        self.step(line, open, false);
    }

    fn style(&self, line: &[u8], open: &mut u32, out: &mut StyledLine) {
        let style = Style::new().fg(colour(*open as u8));
        out.push(&String::from_utf8_lossy(line), style);
        self.step(line, open, true);
        if std::thread::current().name() != HIGHLIGHTER {
            std::thread::sleep(self.cost);
            self.readers.count();
        }
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        out.push_str(&String::from_utf8_lossy(line));
    }
}

/// `store` styled by [`Depth`], every line within a stride of the start (so
/// each is styled exactly with no checkpoint), with a highlighter that keeps
/// nothing, as for a file larger than what one keeps; and the count of the
/// lines styled to show them. For styling ahead of the view.
pub(crate) fn ahead_doc(
    store: impl ByteStore + 'static,
) -> (Arc<dyn Document>, Arc<Readers>) {
    let styler = Depth::<{ 1 << 20 }>::new(Explodes::Never);
    let readers = styler.readers();
    let doc = StreamDocument::new(Arc::new(store), styler)
        .with_highlighter_budget(0);
    (Arc::new(doc), readers)
}

/// A document of `bytes` styled by `styler`.
pub(crate) fn depth_doc<const STRIDE: u64>(
    bytes: Vec<u8>,
    styler: Depth<STRIDE>,
) -> Arc<dyn Document> {
    Arc::new(StreamDocument::new(Arc::new(MemStore::new(bytes)), styler))
}

/// A first line that opens three braces and never closes them, then
/// `line 1` … `line n`: every line after the first has three open.
pub(crate) fn opened(n: usize) -> Vec<u8> {
    let mut out = b"{ { {\n".to_vec();
    for i in 1..=n {
        out.extend(format!("line {i}\n").bytes());
    }
    out
}
