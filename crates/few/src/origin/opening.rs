//! A document opened beside the viewer: a book (taking its bytes, a snapshot
//! or a read into memory, and reading what it says of itself: a PDF's pages
//! listed) or an HTML page (reading, parsing and lowering it) takes longer
//! the larger it is, and nothing on the way to the first frame may. The first
//! frame waits a moment for it, so a small one shows as it is at once; a
//! larger one shows a blank text area, saying it is opening, and comes in
//! when it did.

use std::cell::Cell;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Document, Flow, LineNumber,
    Match, Query, Refresh, StyledLine,
};
use few_format::{Input, OpenError};

use super::arriving::PageSource;
use super::{BookKind, open_reason};
use crate::app::{Opening, PictureOrigin};

/// How long opening a document holds what waits for it (the first frame, a
/// reload): a small one opens within it and shows at once, with nothing in
/// between. The app's own tests wait for any they don't hold back on purpose
/// (see [`tests::hold_openings`]), however busy the machine running them.
pub(super) const OPEN_WAIT: Duration = if cfg!(test) {
    Duration::from_secs(20)
} else {
    Duration::from_millis(10)
};

thread_local! {
    /// While inputs open together on this thread: when what waits for their
    /// openings gives up.
    static TOGETHER: Cell<Option<Instant>> = const { Cell::new(None) };
}

/// While it lives, the documents this thread opens beside the viewer are
/// waited for one [`OPEN_WAIT`] in all, from now, not one each: the inputs
/// named on the command line, before the first frame.
pub(crate) struct OpeningTogether(Option<Instant>);

/// Inputs open together from now on, until what this gives is dropped.
pub(crate) fn opening_together() -> OpeningTogether {
    OpeningTogether(
        TOGETHER.with(|together| {
            together.replace(Some(Instant::now() + OPEN_WAIT))
        }),
    )
}

impl Drop for OpeningTogether {
    fn drop(&mut self) {
        TOGETHER.with(|together| together.set(self.0));
    }
}

/// What opens beside the viewer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opens {
    /// A book (a PDF, as its pages).
    Book(BookKind),
    /// An HTML page, as its preview.
    Html,
    /// A markdown file, as its preview.
    Markdown,
    /// An HTML page's article alone, found in it as a reader view finds it.
    Article,
}

impl Opens {
    /// The name of the thread it opens on.
    fn thread(self) -> &'static str {
        match self {
            Opens::Book(kind) => kind.thread(),
            Opens::Html => "few-html-open",
            Opens::Markdown => "few-md-open",
            Opens::Article => "few-article",
        }
    }

    /// The stack of the thread it opens on: what a book reads may nest, and
    /// be read by recursion (see [`BookKind::stack`]); a page is read and
    /// lowered without, but its article is found by walking the page's
    /// elements by recursion (as deep as a page found too deep for it is
    /// not).
    fn stack(self) -> usize {
        match self {
            Opens::Book(kind) => kind.stack(),
            Opens::Html | Opens::Markdown => 2 << 20,
            Opens::Article => 8 << 20,
        }
    }

    /// What the status row and the info box call it while it opens.
    pub(crate) fn called(self) -> &'static str {
        match self {
            Opens::Book(kind) => kind.called(),
            Opens::Html => "HTML",
            Opens::Markdown => "Markdown",
            Opens::Article => "article",
        }
    }
}

/// A document opening on a thread of its own.
pub(crate) struct DocumentOpening {
    kind: Opens,
    state: Mutex<State>,
    came: Condvar,
    /// Held back by a test: what waits for it gives up at once.
    #[cfg(test)]
    held: bool,
}

#[derive(Default)]
struct State {
    /// What it opened as, until taken.
    result: Option<Result<Arc<dyn Document>, OpenError>>,
    /// Whether it is done, opened or not.
    done: bool,
    /// What waits to hear it is done.
    then: Vec<Box<dyn FnOnce() + Send>>,
}

impl DocumentOpening {
    /// Starts opening `input` with `open`, as `kind`; where no thread can be
    /// made, it opens here. A panic while it opens is a reason it can't be
    /// read.
    pub(super) fn start(
        kind: Opens,
        input: Input,
        open: impl FnOnce(Input) -> Result<Arc<dyn Document>, OpenError>
        + Send
        + 'static,
    ) -> Arc<DocumentOpening> {
        #[cfg(test)]
        let gate = tests::held();
        let opening = Arc::new(DocumentOpening {
            kind,
            state: Mutex::new(State::default()),
            came: Condvar::new(),
            #[cfg(test)]
            held: gate.is_some(),
        });
        let run = {
            let opening = Arc::clone(&opening);
            move || {
                #[cfg(test)]
                if let Some(gate) = gate {
                    gate.wait();
                }
                let opened = few_doc::catch_panic(|| open(input))
                    .unwrap_or_else(|panic| {
                        let why = few_stream::panic_message(&*panic);
                        Err(OpenError::Unreadable(format!(
                            "opening it failed: {why}"
                        )))
                    });
                opening.finish(opened);
            }
        };
        let run = Arc::new(Mutex::new(Some(run)));
        let on_thread = Arc::clone(&run);
        let spawned = std::thread::Builder::new()
            .name(kind.thread().to_owned())
            .stack_size(kind.stack())
            .spawn(move || {
                let run = on_thread
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(run) = run {
                    run();
                }
            });
        if spawned.is_err() {
            let run =
                run.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(run) = run {
                run();
            }
        }
        opening
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// It opened as `opened`: kept, and whatever waits is told.
    fn finish(&self, opened: Result<Arc<dyn Document>, OpenError>) {
        let then = {
            let mut state = self.lock();
            state.result = Some(opened);
            state.done = true;
            std::mem::take(&mut state.then)
        };
        self.came.notify_all();
        for then in then {
            then();
        }
    }

    /// Whether it is done within the moment what opens it waits
    /// ([`OPEN_WAIT`]): what opens inputs together waits that moment for all
    /// of them (see [`opening_together`]).
    pub(super) fn opens_soon(&self) -> bool {
        #[cfg(test)]
        if self.held {
            return false;
        }
        let deadline = TOGETHER
            .with(Cell::get)
            .unwrap_or_else(|| Instant::now() + OPEN_WAIT);
        self.wait(deadline.saturating_duration_since(Instant::now()))
    }

    /// Whether it is done within `wait`.
    fn wait(&self, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        let mut state = self.lock();
        while !state.done {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = (self.came.wait_timeout(state, left))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    /// Waits until it is done.
    pub(super) fn wait_done(&self) {
        let mut state = self.lock();
        while !state.done {
            state = self
                .came
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Whether it is done.
    pub(super) fn is_done(&self) -> bool {
        self.lock().done
    }

    /// What opens.
    pub(super) fn kind(&self) -> Opens {
        self.kind
    }

    /// What it opened as, once it is done; taken once.
    pub(super) fn take(
        &self,
    ) -> Option<Result<Arc<dyn Document>, OpenError>> {
        self.lock().result.take()
    }

    /// Whether what it opened as shows: a document, or a page too large for
    /// its preview (its source shows), not one that can't be read.
    pub(super) fn shows(&self) -> bool {
        matches!(
            self.lock().result,
            Some(Ok(_) | Err(OpenError::TooLarge(_)))
        )
    }
}

impl Opening for DocumentOpening {
    fn called(&self) -> &'static str {
        self.kind.called()
    }

    fn is_page(&self) -> bool {
        self.kind == Opens::Html
    }

    fn is_done(&self) -> bool {
        self.lock().done
    }

    fn when_done(&self, done: Box<dyn FnOnce() + Send>) {
        let mut state = self.lock();
        if state.done {
            drop(state);
            done();
        } else {
            state.then.push(done);
        }
    }
}

/// What shows of a document while it opens: nothing (it has no blocks).
pub(super) struct OpeningDocument {
    /// The file's length when it was opened.
    len: u64,
}

impl OpeningDocument {
    pub(super) fn new(len: u64) -> OpeningDocument {
        OpeningDocument { len }
    }
}

impl Document for OpeningDocument {
    fn first(&self) -> Option<BlockId> {
        None
    }
    fn last(&self) -> Option<BlockId> {
        None
    }
    fn next(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    fn prev(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    /// There are no blocks: never asked for one.
    fn block(&self, _: BlockId) -> Arc<Block> {
        Arc::new(Block::Line(StyledLine::default()))
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        None
    }
    fn fraction(&self, _: BlockId) -> f64 {
        1.0
    }
    fn line_number(&self, _: BlockId) -> LineNumber {
        LineNumber::NotApplicable
    }
    fn block_for_line(&self, _: u64) -> Option<BlockId> {
        None
    }
    fn total_lines(&self) -> Option<u64> {
        None
    }
    fn len_bytes(&self) -> u64 {
        self.len
    }
    fn is_complete(&self) -> bool {
        true
    }
    /// What the file is now is looked at by its name, not through this.
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
}

/// A PDF or a page standard input brought, opening beside the viewer: it
/// comes in as a picture that arrived does, once it is open.
pub(super) struct OpeningPicture {
    opening: Arc<DocumentOpening>,
    /// A page's bytes, to show as its source should it be too large to show
    /// as a page.
    page: Option<PageSource>,
    /// What its view says the first time it shows, once it opened: why it
    /// shows as it does.
    said: Mutex<Option<&'static str>>,
}

impl OpeningPicture {
    /// What `opening` opens, a page when `page` holds its bytes.
    pub(super) fn new(
        opening: Arc<DocumentOpening>,
        page: Option<PageSource>,
    ) -> OpeningPicture {
        OpeningPicture {
            opening,
            page,
            said: Mutex::new(None),
        }
    }
}

impl PictureOrigin for OpeningPicture {
    /// What it opened as; asked once it is done (waited for, should it not
    /// be).
    fn open(&self) -> Result<Arc<dyn Document>, String> {
        self.opening.wait_done();
        let found = (self.opening.take()).unwrap_or_else(|| {
            Err(OpenError::Unreadable("it was opened already".to_owned()))
        });
        let Some(page) = &self.page else {
            return found.map_err(|e| open_reason(&e));
        };
        let opened = page.opened(found).map_err(|e| open_reason(&e))?;
        *self.said.lock().unwrap_or_else(PoisonError::into_inner) =
            opened.said;
        Ok(opened.doc)
    }

    fn said(&self) -> Option<&'static str> {
        self.said
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn called(&self) -> &'static str {
        self.opening.kind.called()
    }

    fn awaited_said(&self) -> &'static str {
        "opening…"
    }

    fn opening(&self) -> Option<Arc<dyn Opening>> {
        Some(Arc::clone(&self.opening) as Arc<dyn Opening>)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Holding documents while they open, so what shows meanwhile can be
    //! looked at, and pages refused as too large at a size a test can make.

    use std::cell::{Cell, RefCell};
    use std::sync::{Arc, Condvar, Mutex, PoisonError};

    /// Holds the documents this thread opens until it is let go.
    #[derive(Default)]
    pub(crate) struct OpenGate {
        open: Mutex<bool>,
        let_go: Condvar,
    }

    impl OpenGate {
        /// Lets every document it holds open.
        pub(crate) fn release(&self) {
            *self.open.lock().unwrap_or_else(PoisonError::into_inner) = true;
            self.let_go.notify_all();
        }

        pub(super) fn wait(&self) {
            let mut open =
                self.open.lock().unwrap_or_else(PoisonError::into_inner);
            while !*open {
                open = self
                    .let_go
                    .wait(open)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    thread_local! {
        static HELD: RefCell<Option<Arc<OpenGate>>> =
            const { RefCell::new(None) };
    }

    thread_local! {
        static PAGES_WITHIN: Cell<Option<u64>> = const { Cell::new(None) };
    }

    /// The HTML pages this thread opens from now on are shown as pages only
    /// while their preview holds at most `bytes`, in place of a gigabyte.
    pub(crate) fn lower_pages_within(bytes: u64) {
        PAGES_WITHIN.with(|within| within.set(Some(bytes)));
    }

    /// What [`lower_pages_within`] asked on this thread.
    pub(crate) fn pages_within() -> Option<u64> {
        PAGES_WITHIN.with(Cell::get)
    }

    /// The documents this thread opens from now on wait for `gate`.
    pub(crate) fn hold_openings(gate: &Arc<OpenGate>) {
        HELD.with(|held| *held.borrow_mut() = Some(Arc::clone(gate)));
    }

    /// The documents this thread opens from now on are held no more.
    pub(crate) fn stop_holding_openings() {
        HELD.with(|held| *held.borrow_mut() = None);
    }

    pub(super) fn held() -> Option<Arc<OpenGate>> {
        HELD.with(|held| held.borrow().clone())
    }
}
