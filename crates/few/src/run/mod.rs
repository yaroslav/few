//! The runtime: threads feed one channel; the loop applies their events to
//! the [`App`], executes its commands and writes frames to the terminal.
//!
//! [`run`] wires the real terminal and threads to a `Runtime`, which holds
//! the loop's logic against the `Terminal` trait, so it runs without a tty
//! in tests.

mod workers;

#[cfg(test)]
pub(crate) use workers::stream_event;

#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::io::{self, Read};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context;
use crossbeam_channel::{Receiver, RecvTimeoutError, SendError, Sender};
use few_term::platform::{self, PlatformSignal};
use few_term::{
    COLOR_QUERY, ERASE_TO_EOL, Frame, HIDE_CURSOR, Input, ModeConfig,
    OutputStage, ProgramState, SGR_RESET, SHOW_CURSOR, TITLE_RESTORE,
    TerminalGuard, cursor, program_status_sequence, progress_busy_sequence,
    progress_clear_sequence, progress_sequence, title_sequence,
};

use few_stream::{Spool, SpoolId, SpoolStore, Spooled, io_reason};

use crate::app::{
    App, AppEvent, Command, DecodeJob, FrameStats, LinkCheck, ProgramStatus,
    Progress, Remade, Remake, SearchJob, ShownRow, Title,
};
use crate::editor::{self, EditorCall};
use crate::lessopen::{MadeRun, Stopper};

/// The size to assume when the terminal does not report one.
pub const FALLBACK_SIZE: (u16, u16) = (80, 24);

/// The most room the buffer a frame is written through keeps between
/// frames: a frame of text takes far less, one carrying a picture far more.
const KEPT_OUTPUT: usize = 1 << 20;

/// How long quitting waits for the `LESSOPEN` preprocessor's runs it
/// stopped to end: a stopped run ends at once, and what it made is then
/// known to be closed (`LESSCLOSE`). A preprocessor that named its file and
/// keeps running is not waited for longer.
const RUNS_END_WITHIN: Duration = Duration::from_secs(1);

/// Starts keeping text as it arrives with the spool given, as standard
/// input is kept: its spooler's store.
pub type Spooling<'a> =
    dyn Fn(Spool, Box<dyn Read + Send>) -> io::Result<Arc<SpoolStore>> + 'a;

/// Gives a file to the `LESSOPEN` preprocessor while few pages.
pub trait Preprocess: Send + Sync {
    /// The file at `given` (its path as given), shown as few would show
    /// it now: what the preprocessor makes of it when few shows it as
    /// plain text, or it is a directory (its text kept by `spool` as it
    /// comes), else the file as it is. The preprocessor's errors go nowhere:
    /// few has the terminal. `None` once `stopper` stopped the run.
    /// `runs_lessopen` is called right before a file that few would
    /// otherwise unpack itself goes to the preprocessor (a tarball), so
    /// the reader is told it runs.
    fn remake(
        &self,
        given: &Path,
        stopper: &Stopper,
        spool: &Spooling<'_>,
        runs_lessopen: &dyn Fn(),
    ) -> Option<Remake>;
}

/// How the terminal was set up, and the debug panic.
#[derive(Clone, Copy, Debug)]
pub struct RunOpts {
    /// The modes the guard entered (the progress bar, the title and the
    /// alternate screen matter to the loop).
    pub modes: ModeConfig,
    /// `--panic-test`: panic right after the first frame.
    pub panic_test: bool,
}

/// What the pager leaves behind.
pub struct RunEnd {
    /// The last page: on the alternate screen, drawn again for printing
    /// (see [`App::page_to_print`]); else the last frame written to the
    /// terminal, which stays on its screen.
    pub last_frame: Frame,
    /// Its rows that held document content; empty when the pager did not
    /// quit by a key (a signal, a closed terminal).
    pub content_rows: Range<u16>,
    /// The first of those rows a table's pinned header took, its rule
    /// included: they show no row of the document.
    pub header_rows: u16,
    /// What each of the rows below them showed of the text.
    pub shown: Vec<ShownRow>,
}

/// Everything that wakes the loop.
#[derive(Debug, PartialEq)]
pub(crate) enum Event {
    App(AppEvent),
    Signal(PlatformSignal),
    /// The terminal hung up.
    InputClosed,
    /// The input thread reads again after a program had the terminal: what
    /// it read before this, it read before few handed the terminal over.
    InputResumed,
}

/// Where the editor's settings (`VISUAL`, `EDITOR`) are read.
pub(crate) type EditorVar = dyn Fn(&str) -> Option<OsString>;

/// The terminal as the loop uses it.
pub(crate) trait Terminal {
    /// The window size; [`FALLBACK_SIZE`] when the terminal does not tell.
    fn size(&self) -> (u16, u16);
    /// The size of a cell in pixels, when the terminal tells.
    fn cell_px(&self) -> Option<(u16, u16)>;
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Whether a panic hook already put the terminal back (another thread
    /// panicked): the pager must not draw on the shell's screen.
    fn restored(&self) -> bool;
    /// Whether something (a shell with job control) would continue the
    /// process once [`Terminal::suspend`] stopped it.
    fn can_suspend(&self) -> bool;
    /// Gives the terminal back to the shell, stops the process until it is
    /// continued, then takes the terminal again.
    fn suspend(&mut self) -> io::Result<()>;
    /// Gives the terminal to the editor `call` runs, reading no key until
    /// it exits, then takes the terminal again. Errs when the terminal
    /// can't be handed over or taken back; inside, why the editor could not
    /// be started, or how it exited (its code; `None` when a signal ended
    /// it).
    fn edit(
        &mut self,
        call: &EditorCall,
    ) -> io::Result<io::Result<Option<i32>>>;
}

/// The real terminal: dropping it restores the terminal.
struct GuardTerminal(TerminalGuard);

impl Terminal for GuardTerminal {
    fn size(&self) -> (u16, u16) {
        self.0.tty().size().unwrap_or(FALLBACK_SIZE)
    }

    fn cell_px(&self) -> Option<(u16, u16)> {
        self.0.tty().cell_px()
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.tty().write_all(bytes)
    }

    fn restored(&self) -> bool {
        self.0.was_restored_by_hook()
    }

    fn can_suspend(&self) -> bool {
        platform::can_suspend()
    }

    fn suspend(&mut self) -> io::Result<()> {
        self.0.suspend()?;
        platform::suspend_self();
        self.0.resume()
    }

    /// No key is read from before the terminal is left until it is few's
    /// again, and leaving it drops nothing typed: every key few did not
    /// read reaches the editor. Taking the terminal back keeps the mode
    /// few found, whatever the editor left.
    fn edit(
        &mut self,
        call: &EditorCall,
    ) -> io::Result<io::Result<Option<i32>>> {
        let _paused = self.0.tty().pause_input()?;
        self.0.hand_over()?;
        let ran =
            platform::run_editor(self.0.tty(), &call.program, &call.args);
        self.0.resume()?;
        Ok(ran.map(|status| status.code()))
    }
}

/// The loop's one channel, created before standard input is read and
/// watching for signals before the terminal is taken, so neither growth nor
/// a resize or `kill` in between is ever lost.
pub struct Events {
    tx: Sender<Event>,
    rx: Receiver<Event>,
    /// Whether signals are told on it already.
    watching: AtomicBool,
}

/// What `-F` hears while it waits for standard input, before the loop runs.
#[derive(Debug)]
pub(crate) enum Heard {
    /// The spooler's report: growth, or the end.
    Report(AppEvent),
    /// `Ctrl+C`, or a request to terminate: few stops.
    Stop,
}

impl Default for Events {
    fn default() -> Events {
        Events::new()
    }
}

impl Events {
    /// The channel, with nothing feeding it yet.
    #[must_use]
    pub fn new() -> Events {
        let (tx, rx) = crossbeam_channel::unbounded();
        Events {
            tx,
            rx,
            watching: AtomicBool::new(false),
        }
    }

    /// Starts receiving window size changes, suspend and terminate requests,
    /// unless it does already.
    pub fn watch_signals(&self) -> io::Result<()> {
        if self.watching.load(Ordering::Relaxed) {
            return Ok(());
        }
        workers::spawn_signals(self.tx.clone())?;
        self.watching.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// Where the spooler of `spool`, standard input open as file `file`,
    /// tells how it grows: each report wakes the loop.
    pub fn stream_reports(
        &self,
        file: usize,
        spool: SpoolId,
    ) -> impl Fn(Spooled) + Send + Sync + 'static {
        workers::spool_reports(self.tx.clone(), file, spool)
    }

    /// Waits for standard input's spooler to tell something, before the
    /// loop runs (`-F` looks at what arrived): growth or the end, as the app
    /// takes it in; or for a request to stop. Meanwhile a resize is passed
    /// over (the window's size is asked for at each report, and the pager
    /// asks it when it starts), and a request to suspend stops few as the
    /// terminal's own `Ctrl+Z` would, when something would continue it.
    /// Nothing else is told before the loop runs; anything else stays for
    /// the loop, and then `None` (and so it is when nothing can be told).
    pub(crate) fn next_stream_report(&self) -> Option<Heard> {
        loop {
            match self.rx.recv().ok()? {
                Event::App(
                    report @ (AppEvent::StreamGrew { .. }
                    | AppEvent::StreamEnded { .. }),
                ) => return Some(Heard::Report(report)),
                Event::Signal(PlatformSignal::Terminate) => {
                    return Some(Heard::Stop);
                }
                Event::Signal(PlatformSignal::Resize) => {}
                Event::Signal(PlatformSignal::Suspend) => {
                    if platform::can_suspend() {
                        platform::suspend_self();
                    }
                }
                other => {
                    let _ = self.tx.send(other);
                    return None;
                }
            }
        }
    }

    /// Tells the loop `event` again, after what is already told.
    pub(crate) fn tell_again(&self, event: AppEvent) {
        let _ = self.tx.send(Event::App(event));
    }

    /// What is told and not taken yet, taken now, without waiting.
    #[cfg(test)]
    pub(crate) fn told(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

/// Runs the pager until it quits; the terminal is restored when this
/// returns, on every path (the guard is dropped). `reruns` gives files to
/// what makes their text anew when the app asks: the `LESSOPEN`
/// preprocessor, few's own unpacking.
pub fn run(
    app: App,
    guard: TerminalGuard,
    events: Events,
    opts: RunOpts,
    reruns: Arc<dyn Preprocess>,
) -> anyhow::Result<RunEnd> {
    let Events { tx, rx, .. } = events;
    let input = guard
        .tty()
        .try_clone()
        .context("can't read from the terminal")?;
    workers::spawn_input(input, tx.clone())
        .context("can't start reading keys")?;
    let mut rt =
        Runtime::new(app, GuardTerminal(guard), tx, opts).with_reruns(reruns);
    rt.start()?;
    rt.run_loop(&rx)?;
    Ok(rt.finish())
}

/// The runs that make a file's text anew (the `LESSOPEN` preprocessor's,
/// few's own unpacking) on workers.
struct Reruns {
    preprocess: Arc<dyn Preprocess>,
    /// The runs started, with the file each is for and what stops it.
    running: Vec<(usize, Stopper)>,
    /// Each run's worker holds a clone until it ends; `None` once few
    /// quits.
    alive: Option<crossbeam_channel::Sender<()>>,
    /// Disconnected once every worker ended (and `alive` is dropped).
    ended: Receiver<()>,
}

impl Reruns {
    /// Stops the runs for `file` still waiting for the preprocessor.
    fn stop(&mut self, file: usize) {
        self.running.retain(|(f, stopper)| {
            if *f == file {
                stopper.stop();
            }
            *f != file
        });
    }

    /// Stops every run still waiting for the preprocessor.
    fn stop_all(&mut self) {
        for (_, stopper) in self.running.drain(..) {
            stopper.stop();
        }
    }

    /// Stops every run still waiting for the preprocessor, and waits a
    /// while for their workers to end, so what they made is known to
    /// `LESSCLOSE`. No run starts after this.
    fn stop_all_and_wait(&mut self) {
        self.stop_all();
        self.alive = None;
        let until = Instant::now() + RUNS_END_WITHIN;
        while self.ended.recv_deadline(until).is_ok() {}
    }
}

impl Drop for Reruns {
    /// few ends some other way than by quitting (an error): no run is
    /// left waiting for the preprocessor.
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// The thread that looks for the files references name, started when the
/// first reference is met.
enum Checker {
    NotStarted,
    Running(Sender<LinkCheck>),
    /// It could not start, or stopped: every reference is answered as
    /// found nowhere.
    Failed,
}

/// The loop's state: the app, the output stage and the terminal.
pub(crate) struct Runtime<T: Terminal> {
    /// First, so it is dropped (restoring the terminal) before the app
    /// stops its line counters.
    term: T,
    app: App,
    /// For the workers the loop starts.
    tx: Sender<Event>,
    opts: RunOpts,
    stage: OutputStage,
    /// The last composed frame.
    frame: Frame,
    size: (u16, u16),
    /// What the app asked for and the loop has not done yet.
    commands: Vec<Command>,
    /// The bytes of one write (scratch).
    out: Vec<u8>,
    /// Where the terminal cursor is shown between frames (an open prompt).
    cursor_at: Option<(u16, u16)>,
    color_queried: bool,
    quit: bool,
    /// Where the editor's settings (`VISUAL`, `EDITOR`) are read: the
    /// environment.
    editor_var: Box<EditorVar>,
    /// The editor had the terminal, and the input thread has not said it
    /// reads again ([`Event::InputResumed`]): the keys and wheel turns that
    /// come until it does were read before the editor started, typed for
    /// it, and go.
    typed_for_the_editor: bool,
    /// Where references to files are sent to be looked for.
    checker: Checker,
    /// Gives files to the `LESSOPEN` preprocessor; `None` without one.
    /// What makes files' text anew; `None` in tests without it, where every
    /// run is answered that nothing runs it.
    reruns: Option<Reruns>,
}

impl<T: Terminal> Runtime<T> {
    pub(crate) fn new(
        mut app: App,
        term: T,
        tx: Sender<Event>,
        opts: RunOpts,
    ) -> Runtime<T> {
        let size = term.size();
        let mut commands = Vec::new();
        app.set_cell_px(term.cell_px());
        app.handle(AppEvent::Resize(size.0, size.1), &mut commands);
        Runtime {
            term,
            app,
            tx,
            opts,
            stage: OutputStage::new(),
            frame: Frame::new(0, 0),
            size,
            commands,
            out: Vec::new(),
            cursor_at: None,
            color_queried: false,
            quit: false,
            editor_var: Box::new(|name| std::env::var_os(name)),
            typed_for_the_editor: false,
            checker: Checker::NotStarted,
            reruns: None,
        }
    }

    /// This runtime, giving files to `preprocess` when the app asks for
    /// their text anew.
    #[must_use]
    pub(crate) fn with_reruns(
        mut self,
        preprocess: Arc<dyn Preprocess>,
    ) -> Runtime<T> {
        let (alive, ended) = crossbeam_channel::unbounded();
        self.reruns = Some(Reruns {
            preprocess,
            running: Vec::new(),
            alive: Some(alive),
            ended,
        });
        self
    }

    /// Counts and highlights the first file's lines (the app asks for the
    /// others' when it first shows them), runs the start commands and draws
    /// the first frame. Small files are counted at once, so `+N` lands in it.
    pub(crate) fn start(&mut self) -> anyhow::Result<()> {
        self.scroll_screen_into_history();
        self.start_indexing(0);
        self.app.start_frame();
        self.app.start_commands(&mut self.commands);
        self.execute()?;
        self.draw();
        if self.opts.panic_test {
            panic!(
                "--panic-test: a deliberate panic, to see the terminal \
                 restored"
            );
        }
        Ok(())
    }

    /// On the main screen, what is there (the shell's lines, and what `-F -X`
    /// printed) goes up into the terminal's history before the first frame
    /// clears the screen, as less leaves it: a line feed per row from the
    /// bottom row. Not every terminal keeps what a clear erases.
    fn scroll_screen_into_history(&mut self) {
        if self.opts.modes.alt_screen {
            return;
        }
        let rows = self.size.1;
        let mut out = Vec::new();
        cursor::move_to(None, (0, rows.saturating_sub(1)), &mut out);
        out.resize(out.len() + usize::from(rows), b'\n');
        let _ = self.term.write_all(&out);
    }

    /// Waits for events, applies each batch, executes the commands and
    /// draws, until something quits. Ends with an error, drawing nothing
    /// more, once a panic on another thread put the terminal back.
    pub(crate) fn run_loop(
        &mut self,
        rx: &Receiver<Event>,
    ) -> anyhow::Result<()> {
        loop {
            if self.term.restored() {
                anyhow::bail!(
                    "stopped after a panic (the terminal was put back)"
                );
            }
            if self.quitting() {
                return Ok(());
            }
            self.draw();
            self.style_ahead(rx);
            let first = match self.app.next_deadline() {
                None => match rx.recv() {
                    Ok(event) => Some(event),
                    Err(_) => break,
                },
                Some(deadline) => match rx.recv_deadline(deadline) {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
            };
            // The frame this turn ends with has its own time for styling.
            self.app.start_frame();
            if let Some(event) = first {
                self.handle(event);
            }
            // Once the editor is asked for, what comes after waits for it.
            while !self.quitting() && !self.editor_asked() {
                match rx.try_recv() {
                    Ok(event) => self.handle(event),
                    Err(_) => break,
                }
            }
            let held = if !self.quitting() && self.editor_asked() {
                self.take_owed_answers(rx)
            } else {
                Vec::new()
            };
            // Ticks also come while events keep arriving.
            self.tick_if_due(Instant::now);
            self.execute()?;
            if !held.is_empty() {
                // They came before the editor started: keys among them
                // were typed for it.
                for event in held {
                    self.handle(event);
                }
                self.execute()?;
            }
        }
        Ok(())
    }

    /// Whether the app asked for the editor, which has not run yet.
    fn editor_asked(&self) -> bool {
        self.commands
            .iter()
            .any(|command| matches!(command, Command::Edit { .. }))
    }

    /// Before the editor gets the terminal: while the terminal still owes
    /// few answers ([`App::answers_owed`]), what comes is read, so they
    /// don't reach the editor as typing. They are taken in as ever; what
    /// else comes is given back, to be handled once the editor is done, as
    /// it would have been. An answer that comes later still reaches the
    /// editor.
    fn take_owed_answers(&mut self, rx: &Receiver<Event>) -> Vec<Event> {
        let mut held = Vec::new();
        while let Some(owed) = self.app.answers_owed() {
            match rx.recv_timeout(owed) {
                Ok(answer @ Event::App(AppEvent::Input(Input::Reply(_)))) => {
                    self.handle(answer)
                }
                Ok(event) => held.push(event),
                Err(_) => break,
            }
        }
        held
    }

    /// While no event waits and no deadline has come, styles the screens
    /// around the view a block at a time ([`App::prefetch`]), until they are
    /// done: a key waits at most for the block being styled. Draws after each
    /// block, so a read error or a styling failure met shows at once.
    fn style_ahead(&mut self, rx: &Receiver<Event>) {
        while rx.is_empty()
            && !self.quitting()
            && self
                .app
                .next_deadline()
                .is_none_or(|due| due > Instant::now())
        {
            let more = self.app.prefetch();
            self.draw();
            if !more {
                break;
            }
        }
    }

    /// Whether the pager is done: a quit key, a signal or a closed terminal.
    pub(crate) fn quitting(&self) -> bool {
        self.quit || self.app.has_quit()
    }

    pub(crate) fn handle(&mut self, event: Event) {
        match event {
            Event::App(AppEvent::Input(Input::Key(_) | Input::Mouse(_)))
                if self.typed_for_the_editor => {}
            Event::App(event) => self.app.handle(event, &mut self.commands),
            Event::Signal(PlatformSignal::Resize) => self.resize(),
            Event::Signal(PlatformSignal::Suspend) => {
                self.commands.push(Command::Suspend)
            }
            Event::Signal(PlatformSignal::Terminate) | Event::InputClosed => {
                self.quit = true
            }
            Event::InputResumed => self.typed_for_the_editor = false,
        }
    }

    /// Tells the app about the terminal's size, and its cells' (a new font
    /// size resizes the window too).
    fn resize(&mut self) {
        self.size = self.term.size();
        self.app.set_cell_px(self.term.cell_px());
        let (w, h) = self.size;
        self.app.handle(AppEvent::Resize(w, h), &mut self.commands);
    }

    /// A tick for the app when its deadline (animation, follow poll) has come
    /// by `clock`'s reading, taken after the deadline.
    fn tick_if_due(&mut self, clock: impl FnOnce() -> Instant) {
        let Some(deadline) = self.app.next_deadline() else {
            return;
        };
        let now = clock();
        if deadline <= now {
            self.app.handle(AppEvent::Tick(now), &mut self.commands);
        }
    }

    /// Does what the app asked for, in order, including what it asks for
    /// meanwhile.
    pub(crate) fn execute(&mut self) -> anyhow::Result<()> {
        while !self.commands.is_empty() && !self.quitting() {
            self.execute_batch()?;
        }
        Ok(())
    }

    fn execute_batch(&mut self) -> anyhow::Result<()> {
        for command in std::mem::take(&mut self.commands) {
            if self.quitting() {
                break;
            }
            match command {
                Command::Search {
                    generation,
                    file,
                    job,
                } => self.search(generation, file, job),
                Command::RestartIndexing { file } => {
                    self.start_indexing(file)
                }
                Command::RestartStyling { file } => self.start_styling(file),
                Command::Preprocess { file, run } => {
                    self.preprocess(file, run)
                }
                Command::CloseMade { made } => self.close_made(made),
                Command::AwaitOpening { file, opening } => {
                    let tx = self.tx.clone();
                    opening.when_done(move || {
                        let _ =
                            tx.send(Event::App(AppEvent::Opened { file }));
                    });
                }
                Command::StopPreprocessing { file } => {
                    if let Some(reruns) = &mut self.reruns {
                        reruns.stop(file);
                    }
                }
                Command::Suspend => self.suspend()?,
                Command::Edit { path, line } => self.edit(&path, line)?,
                Command::FullRedraw => self.stage.invalidate(),
                Command::Quit => self.quit = true,
            }
        }
        Ok(())
    }

    /// Starts a search thread, unless a newer request superseded this one.
    fn search(&mut self, generation: u64, file: usize, job: SearchJob) {
        let counter = self.app.search_generation();
        let Some(cancel) = workers::cancel_for(generation, &counter) else {
            return;
        };
        let Some(doc) =
            self.app.files().get(file).map(|f| f.search_doc().clone())
        else {
            return;
        };
        if let Err(e) = workers::spawn_search(
            doc,
            generation,
            job,
            cancel,
            self.tx.clone(),
        ) {
            let failed =
                AppEvent::WorkerFailed(format!("Can't start a search: {e}"));
            self.app.handle(failed, &mut self.commands);
        }
    }

    /// Gives the file `file` comes from to the `LESSOPEN` preprocessor on a
    /// worker, as run `run` (a run for it still waiting is stopped first);
    /// what it made comes back as an event, before anything its text's
    /// spooler tells. Where no run can start, the answer says why at once,
    /// so the app never waits for one that can't come.
    fn preprocess(&mut self, file: usize, run: u64) {
        let given = self
            .app
            .files()
            .get(file)
            .and_then(|f| f.lessopen_input())
            .map(Path::to_path_buf);
        let started = match (&mut self.reruns, given) {
            (Some(reruns), Some(given)) if reruns.alive.is_some() => {
                reruns.stop(file);
                let stopper = Stopper::default();
                let started = workers::spawn_preprocess(
                    Arc::clone(&reruns.preprocess),
                    (file, run),
                    given,
                    stopper.clone(),
                    self.tx.clone(),
                    reruns.alive.clone(),
                );
                started
                    .map(|()| reruns.running.push((file, stopper)))
                    .map_err(|e| format!("can't start it: {}", io_reason(&e)))
            }
            _ => Err("nothing runs it".to_owned()),
        };
        if let Err(reason) = started {
            let outcome = Remade::new(Remake::failed(reason));
            let answer = AppEvent::Preprocessed { file, run, outcome };
            self.app.handle(answer, &mut self.commands);
        }
    }

    /// Closes `made`, a run of the `LESSOPEN` preprocessor whose text few
    /// no longer shows, on a worker: its spooler stopped, its processes
    /// ended, `LESSCLOSE` told. Quitting waits a while for it. Where no
    /// worker starts, it is closed with the rest when few quits.
    fn close_made(&mut self, made: MadeRun) {
        let alive = self.reruns.as_ref().and_then(|r| r.alive.clone());
        let _ = workers::spawn_close(made, alive);
    }

    /// Decodes an image (or reads its frames) on a worker; its result comes
    /// back as an event.
    fn decode(&mut self, job: DecodeJob) {
        if let Err(failed) = workers::spawn_decode(job, self.tx.clone()) {
            self.app.handle(failed, &mut self.commands);
        }
    }

    /// Has the files `checks` name looked for on the checker's thread,
    /// started with the first; each answer comes back as an event. They
    /// are sent last first: the checker takes the newest first, so a
    /// frame's references are looked for from the top. Where the thread
    /// can't start, or is gone, few says so once, and each reference is
    /// answered as found nowhere (through the loop's channel, which wakes
    /// it).
    fn check_links(&mut self, checks: Vec<LinkCheck>) {
        if let Checker::NotStarted = self.checker {
            self.checker = match workers::spawn_link_checker(self.tx.clone())
            {
                Ok(checker) => Checker::Running(checker),
                Err(e) => {
                    self.cant_check_links(&io_reason(&e));
                    Checker::Failed
                }
            };
        }
        for check in checks.into_iter().rev() {
            let unchecked = match &self.checker {
                Checker::Running(checker) => match checker.send(check) {
                    Ok(()) => continue,
                    Err(SendError(check)) => {
                        self.cant_check_links("it stopped");
                        self.checker = Checker::Failed;
                        check
                    }
                },
                Checker::NotStarted | Checker::Failed => check,
            };
            let answer = AppEvent::LinkChecked {
                file: unchecked.file,
                generation: unchecked.generation,
                text: unchecked.text,
                found: None,
            };
            let _ = self.tx.send(Event::App(answer));
        }
    }

    /// Says that references to files can't be looked for, and why.
    fn cant_check_links(&mut self, reason: &str) {
        self.app
            .show_error(format!("Can't check links to files: {reason}"));
    }

    /// (Re)starts counting the lines of `file` and highlighting it, stopping
    /// its old counter and highlighter first.
    fn start_indexing(&mut self, file: usize) {
        let tx = self.tx.clone();
        self.app.restart_counter(file, |doc| {
            workers::start_indexing(doc, file, tx)
        });
        self.start_styling(file);
    }

    /// (Re)starts highlighting `file`, stopping its old highlighter first.
    fn start_styling(&mut self, file: usize) {
        let tx = self.tx.clone();
        self.app.restart_highlighter(file, |doc| {
            workers::start_styling(doc, file, tx)
        });
    }

    /// Hands the terminal to the shell until the process is continued (see
    /// [`Runtime::hand_over_to`]). Where nothing would continue few, it
    /// stays and the app says why.
    fn suspend(&mut self) -> anyhow::Result<()> {
        if !self.term.can_suspend() {
            self.app.handle(AppEvent::CantSuspend, &mut self.commands);
            return Ok(());
        }
        self.hand_over_to(T::suspend).context("can't suspend")?;
        self.app.handle(AppEvent::Resumed, &mut self.commands);
        Ok(())
    }

    /// Runs the editor on `path`, told `line`, as the environment names it,
    /// with the terminal handed over as for the shell. Back, the app is
    /// told, and says why when the editor could not be started (the shell
    /// running it found nothing to run, too); how an editor that ran
    /// exited is its own affair (vim's `:cq`). An editor that isn't there
    /// is said at once, with the terminal left as it is.
    /// A terminal that can't be handed over or taken back ends few, as
    /// for the shell.
    fn edit(&mut self, path: &Path, line: Option<u64>) -> anyhow::Result<()> {
        let call = editor::editor_call(
            &*self.editor_var,
            editor::on_path,
            path,
            line,
        );
        if !call.found {
            self.app
                .show_error(format!("Can't start {}: not found", call.shown));
            return Ok(());
        }
        let ran = self
            .hand_over_to(|term| term.edit(&call))
            .context("can't give the terminal to the editor")?;
        // Until the input thread reads again, what it read was read before
        // the editor started.
        self.typed_for_the_editor = true;
        let why = match ran {
            Ok(code) => editor::not_started(code).map(str::to_owned),
            Err(e) => Some(io_reason(&e)),
        };
        let failed =
            why.map(|why| format!("Can't start {}: {why}", call.shown));
        self.app
            .handle(AppEvent::Edited { failed }, &mut self.commands);
        Ok(())
    }

    /// Hands the terminal over to `run` (the shell, an editor) and takes it
    /// back, drawing everything again at whatever size the window has now
    /// (another program had the screen, and a resize meanwhile signalled
    /// it). Images go first, as on quitting (real `-X` leaves the last
    /// page's); back, the app sends the current one again.
    fn hand_over_to<R>(&mut self, run: impl FnOnce(&mut T) -> R) -> R {
        let cleanup =
            self.app.take_image_cleanup(!self.opts.modes.alt_screen);
        if !cleanup.is_empty() {
            let _ = self.term.write_all(&cleanup);
        }
        self.free_bottom_row_for_the_shell();
        let ran = run(&mut self.term);
        self.stage.invalidate();
        self.cursor_at = None;
        self.resize();
        ran
    }

    /// Composes and writes a frame if anything visible changed, in one write:
    /// the frame (cursor parked in an open prompt), the question about
    /// images it asked, the progress bar, the title, and after the very
    /// first frame the colour query (when the colours are used).
    pub(crate) fn draw(&mut self) {
        if !self.app.dirty() {
            return;
        }
        let probe = self
            .app
            .debug_stats()
            .then(|| (Instant::now(), self.app.rows_laid_out()));
        let (w, h) = self.size;
        if (self.frame.width(), self.frame.height()) == (w, h) {
            self.frame.buf.reset();
            self.frame.links.clear();
            self.frame.graphics.clear();
            self.frame.pictures.clear();
        } else {
            self.frame = Frame::new(w, h);
        }
        let shift = self.app.compose(&mut self.frame);
        if let Some(job) = self.app.take_decode() {
            self.decode(job);
        }
        let checks = self.app.take_link_checks();
        if !checks.is_empty() {
            self.check_links(checks);
        }
        self.out.clear();
        let cursor = self.app.cursor();
        if self.cursor_at.is_some() {
            self.out.extend_from_slice(HIDE_CURSOR);
        }
        let before = self.out.len();
        self.stage.render(&self.frame, shift, &mut self.out);
        if let Some((started, rows_before)) = probe {
            self.app.set_frame_stats(FrameStats {
                bytes: self.stage.stats().bytes_last_frame,
                micros: started.elapsed().as_micros() as u64,
                rows: self.app.rows_laid_out() - rows_before,
            });
        }
        if self.out.len() == before && cursor == self.cursor_at {
            // Nothing changed on screen, and the cursor stays where it is.
            self.out.clear();
        } else if let Some(at) = cursor {
            // The cursor waits in the prompt between frames: the stage must
            // not trust where it left it.
            cursor::move_to(None, at, &mut self.out);
            self.out.extend_from_slice(SHOW_CURSOR);
            self.stage.forget_cursor();
        }
        self.cursor_at = cursor;
        if let Some(question) = self.app.take_probe() {
            self.out.extend_from_slice(&question);
        }
        if self.opts.modes.progress
            && let Some(progress) = self.app.take_progress()
        {
            match progress {
                Progress::At(percent) => {
                    progress_sequence(percent, &mut self.out)
                }
                Progress::Clear => progress_clear_sequence(&mut self.out),
                Progress::Busy => progress_busy_sequence(&mut self.out),
            }
        }
        if self.opts.modes.program_status
            && let Some(status) = self.app.take_program_status()
        {
            program_status(&status, &mut self.out);
        }
        if self.opts.modes.title
            && let Some(title) = self.app.take_title()
        {
            match title {
                Title::Set(text) => title_sequence(&text, &mut self.out),
                Title::Restore => self.out.extend_from_slice(TITLE_RESTORE),
            }
        }
        if !self.color_queried {
            // Asked only when an answer is used: one that comes after a
            // quick quit lands in the shell.
            if self.app.uses_terminal_colours() {
                self.out.extend_from_slice(COLOR_QUERY);
                self.app.asked_colours();
            }
            self.color_queried = true;
        }
        if !self.out.is_empty() && self.term.write_all(&self.out).is_err() {
            // The terminal may show anything now: draw everything next time,
            // and send the pictures it never got again.
            self.stage.invalidate();
            self.app.frame_lost();
        }
        // A frame that carried a picture (megabytes of it, written once)
        // leaves the buffer it went through that large: let it go.
        if self.out.capacity() > KEPT_OUTPUT {
            self.out.clear();
            self.out.shrink_to(KEPT_OUTPUT);
        }
    }

    /// Without the alternate screen (real `-X`), gives the bottom row to the
    /// shell and leaves the cursor there, so the shell's prompt takes its
    /// place, as with less: the status row (or a message, or a prompt) is
    /// cleared, and the keys line under the status line with it, the cursor
    /// left where the status line was: the rows the last frame drew under
    /// its text, whatever size the window has grown to since. Text there
    /// instead moves up a row with everything above it, so none of it is
    /// lost.
    fn free_bottom_row_for_the_shell(&mut self) {
        if self.opts.modes.alt_screen {
            return;
        }
        let mut out = Vec::new();
        let height = self.frame.height();
        let bottom = height.saturating_sub(1);
        if self.app.text_in_bottom_row() {
            cursor::move_to(None, (0, bottom), &mut out);
            out.extend_from_slice(SGR_RESET);
            // A line feed in the bottom row scrolls the whole screen up.
            out.push(b'\n');
        } else {
            // Without a frame, or with nothing under the text (a short
            // file without the status line), the bottom row.
            let drawn = self.app.bottom_rows_drawn();
            let rows = drawn
                .filter(|rows| !rows.is_empty() && rows.end == height)
                .unwrap_or(bottom..height);
            for y in rows.rev() {
                cursor::move_to(None, (0, y), &mut out);
                out.extend_from_slice(SGR_RESET);
                out.extend_from_slice(ERASE_TO_EOL);
            }
        }
        let _ = self.term.write_all(&out);
        // The screen is the shell's now: the next frame draws everything.
        self.stage.invalidate();
    }

    /// Ends the run: deletes the images sent to the terminal (real `-X`
    /// keeps the one on its last page), then see
    /// [`Runtime::free_bottom_row_for_the_shell`]. The terminal is restored
    /// when `self` is dropped here.
    pub(crate) fn finish(mut self) -> RunEnd {
        // A run of the preprocessor still waiting leaves no process.
        if let Some(reruns) = &mut self.reruns {
            reruns.stop_all_and_wait();
        }
        // Real -X leaves the last page on the normal screen, its picture
        // too; any other picture goes. Emulated -X prints the last page
        // drawn again for printing: its text alone, the pictures (all
        // deleted) left out.
        let alt_screen = self.opts.modes.alt_screen;
        let mut cleanup = self.app.take_image_cleanup(!alt_screen);
        // Piped input left at rest, never cleared: a clear with no id would
        // clear every program's record in the terminal.
        if self.opts.modes.program_status
            && let Some(status) = self.app.program_status_at_quit()
        {
            program_status(&status, &mut cleanup);
        }
        if !cleanup.is_empty() {
            let _ = self.term.write_all(&cleanup);
        }
        self.free_bottom_row_for_the_shell();
        let (content_rows, header_rows, shown) =
            self.app.quit_outcome().map_or((0..0, 0, Vec::new()), |q| {
                (q.last_frame_rows, q.header_rows, q.shown)
            });
        let last_frame = if alt_screen {
            self.app.page_to_print()
        } else {
            std::mem::replace(&mut self.frame, Frame::new(0, 0))
        };
        RunEnd {
            last_frame,
            content_rows,
            header_rows,
            shown,
        }
    }
}

/// Appends what few says of piped input, `status`, to the terminal (OSC
/// 7501).
fn program_status(status: &ProgramStatus, out: &mut Vec<u8>) {
    let (state, msg) = match status {
        ProgramStatus::Working => (ProgramState::Working, None),
        ProgramStatus::Done => (ProgramState::Done, None),
        ProgramStatus::Error(said) => (ProgramState::Error, Some(&**said)),
        ProgramStatus::Idle => (ProgramState::Idle, None),
    };
    program_status_sequence(state, "few", msg, out);
}
