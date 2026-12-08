//! The pager as a pure state machine: [`AppEvent`]s in, state changes and
//! [`Command`]s out, and [`App::compose`] draws a frame.
//!
//! Nothing here spawns threads, sleeps or touches the terminal. The runtime
//! executes the commands (searches, indexing, suspend, quit) and feeds worker
//! results back as events; results of a superseded search are recognised by
//! their generation and dropped.

mod ahead;
mod animator;
mod answers;
mod article;
mod compose;
mod drawings;
mod estimate;
mod event;
mod file;
mod follow;
mod headings;
mod images;
mod keys;
mod lessopen;
mod links;
mod marks;
mod motion;
mod opening;
mod page_tables;
mod pages;
mod pictures;
mod reload;
mod reported;
mod search;
mod spots;
mod stream;
mod table;
#[cfg(test)]
mod tests;
mod view;
mod views;
mod zoom;

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, Instant};

use few_doc::book::Unit;
use few_doc::{Anchor, Background, Direction, Document, Viewport};
use few_opts::{CaseOpt, Options, Preset, StartCmd};
use few_term::{Input, Reply, parse_osc_color};
use ratatui_core::layout::Rect;

use crate::keymap::{HelpFor, HelpText, Keymap, Resolver};
use crate::ui::{
    Bottom, MessageKind, TermColors, box_max_scroll, hint_items, text_rows,
};
use animator::Animator;
use follow::Follow;
use motion::Landing;
use reported::Reported;
pub use reported::{ProgramStatus, Progress, Title};

pub use crate::links::LinkCheck;

pub use event::{
    AppEvent, Command, FrameStats, QuitOutcome, SearchJob, ShownRow,
};
pub use file::{FileView, Original};
pub use images::{
    DecodeJob, DisplayScale, Graphics, ReadyAnimation, ReadyImage,
};
pub use lessopen::{GivenTo, Remade, Remake};
pub use opening::{Awaited, Opening};
pub use reload::{LookError, Origin, Stamp};
pub use stream::{
    Detected, Look, OpenPreview, OpenSource, PictureOrigin, Preview, Stream,
    StreamOrigin, not_unpacked_yet,
};
pub(crate) use table::cell_caps;
pub use views::{OpenView, OtherView, Unopened, View, ViewNames};

/// How long the UI thread may spend styling for one frame, from the event
/// that starts it to the frame drawn: a screen of costly lines (long lines of
/// some syntaxes take a tenth of a second each) is drawn at once, the lines
/// past it plain, and coloured while idle. A screen of ordinary code styles
/// in a few milliseconds, well within it.
pub const STYLING_BUDGET: Duration = Duration::from_millis(50);

/// What of a mark just set flashes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingFlash {
    /// In text: the rows of its line, from the one holding this place.
    Rows(Anchor),
    /// In pages and pictures: its flag and letter in the mark column, once
    /// the column is in.
    Letter(char),
}

/// A one-shot message in the bottom row, shown until the next key.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Message {
    text: String,
    kind: MessageKind,
}

impl Message {
    fn new(text: String, kind: MessageKind) -> Message {
        Message { text, kind }
    }
}

/// What the keyboard is talking to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Normal,
    Prompt(PromptState),
    Help {
        scroll: u16,
    },
    Info,
    /// The contents of a document with headings: heading `selected` picked,
    /// from heading `scroll` in view.
    Contents {
        selected: usize,
        scroll: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PromptState {
    pub kind: PromptKind,
    pub input: String,
}

impl PromptState {
    /// Whether typing `c` adds it to the input. The line prompt holds a
    /// line number, or `$` alone (the last line); the find prompts take any
    /// character.
    #[must_use]
    fn accepts(&self, c: char) -> bool {
        match self.kind {
            PromptKind::Line if c == '$' => self.input.is_empty(),
            PromptKind::Line => c.is_ascii_digit() && self.input != "$",
            PromptKind::Find
            | PromptKind::FindBackward
            | PromptKind::Option => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptKind {
    Find,
    FindBackward,
    /// `-` followed by an option letter (`S`, `N`, `i`).
    Option,
    /// vim's `:15` or `:$`, then Enter: go to that line.
    Line,
}

impl PromptKind {
    /// What the prompt row starts with.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            PromptKind::Find => "Find: ",
            PromptKind::FindBackward => "Find backward: ",
            PromptKind::Option => "Toggle option: -",
            PromptKind::Line => ":",
        }
    }

    /// The keys the prompt row offers after what was typed.
    #[must_use]
    pub(crate) const fn hint(self) -> &'static str {
        match self {
            PromptKind::Find | PromptKind::FindBackward => {
                hint_items!("Enter" => "search", "Esc" => "cancel")
            }
            PromptKind::Option => {
                hint_items!(
                    "S" => "wrap", "N" => "line numbers",
                    "i" => "ignore case", "Esc" => "cancel"
                )
            }
            PromptKind::Line => {
                hint_items!("Enter" => "go to line", "Esc" => "cancel")
            }
        }
    }

    /// Which way a find prompt searches; `None` for the other prompts.
    #[must_use]
    pub(crate) const fn direction(self) -> Option<Direction> {
        match self {
            PromptKind::Find => Some(Direction::Forward),
            PromptKind::FindBackward => Some(Direction::Backward),
            PromptKind::Option | PromptKind::Line => None,
        }
    }
}

impl Mode {
    /// Whether a box is drawn over the text: the help, the file info or the
    /// contents.
    #[must_use]
    pub(crate) const fn has_overlay(&self) -> bool {
        matches!(self, Mode::Help { .. } | Mode::Info | Mode::Contents { .. })
    }
}

/// The pager's state: the open files, what is shown of them, the mode the
/// keyboard is in, searches and animations.
pub struct App {
    files: Vec<FileView>,
    current: usize,
    opts: Options,
    keymap: Keymap,
    resolver: Resolver,
    /// The help of a file with one view, and of one with two, which lists the
    /// key that shows the other; for text, then for a table, whose sideways
    /// keys move by whole columns and whose `w` wraps cells, then for a
    /// page's preview, whose sideways keys and `w` act on its tables.
    help: [[[HelpText; 2]; 2]; 6],
    size: (u16, u16),
    mode: Mode,
    message: Option<Message>,
    follow: Follow,
    search: search::Search,
    /// `<n>g` waiting for the line counter to reach line `n`.
    pending_line: Option<u64>,
    /// The line the reader was on before the `LESSOPEN` preprocessor made
    /// the current file's text anew, put at the top once the new text is
    /// known that far.
    kept_line: Option<u64>,
    /// The runs of the `LESSOPEN` preprocessor asked for so far: the last
    /// one's number.
    lessopen_runs: u64,
    /// A start command waiting for text still arriving.
    awaited: Option<stream::Awaited>,
    /// This input stopped a start command's wait (`Esc` and `Ctrl+C` count
    /// that as what they cancel).
    wait_stopped_by_key: bool,
    /// The terminal's default foreground and background (OSC 10/11).
    colors: TermColors,
    /// Until when the answers to the colour query are waited for, while
    /// the last has not come.
    colours_owed: Option<Instant>,
    quit: Option<QuitOutcome>,
    dirty: bool,
    /// The next frame must not be reported as a shift.
    redraw: bool,
    /// What the previous compose drew.
    drawn: Option<compose::Drawn>,
    /// The terminal progress bar the last frame calls for.
    progress: Reported<Progress>,
    /// What few says of piped input to the terminal (OSC 7501).
    program_status: Reported<ProgramStatus>,
    /// The terminal title for the last frame.
    title: Reported<Option<String>>,
    /// Whether the terminal's title is one that few set (so it has to be put
    /// back before standard input shows).
    title_set: bool,
    /// The config file that was read, for the info box.
    config_file: Option<String>,
    cursor: Option<(u16, u16)>,
    /// Which way the last vertical move went (styling ahead looks that way
    /// first).
    travel: Direction,
    /// What is still to style ahead of the view, as an idle turn last found
    /// it; `None` until one looks again.
    ahead: Option<ahead::Ahead>,
    /// Glides, slides and effects, and the animation time they run on.
    anim: Animator,
    /// A search hit whose text flashes once the view stops moving.
    pending_pulse: Option<few_doc::Match>,
    /// A mark just set, which flashes once the view stops moving.
    pending_flash: Option<PendingFlash>,
    /// The file was reloaded by the check before this input was handled:
    /// the marks that reload dropped (so `r` doesn't reload again).
    reloaded_by_key: Option<Vec<char>>,
    /// Where a gliding jump must end up exactly (its anchor keeps the match
    /// offset).
    final_anchor: Option<Anchor>,
    /// The last jump to a target in the current file, and where it put the
    /// view.
    landing: Option<Landing>,
    /// Where the view of a book's text lands once the part it waits for is
    /// read.
    book_landing: Option<spots::BookLanding>,
    /// An overlay just opened: its fade starts once it is drawn (its box is
    /// only known then).
    pending_overlay: bool,
    /// The previous frame's cost, drawn when `--debug-stats` is on.
    frame_stats: FrameStats,
    /// How long this thread may spend styling for one frame.
    styling_budget: Duration,
    /// The last frame drew blocks plain, for want of time to style them:
    /// idle turns style the ones on screen first.
    left_plain: bool,
    /// The next frame only shows what an idle turn did: it styles nothing.
    idle_redraw: bool,
    /// How the terminal shows images, and what is to be sent to it.
    images: images::Images,
    /// The file the startup commands wait for, still opening beside the
    /// viewer: they run on it once it shows opened, or in what `LESSOPEN`
    /// made of it, and are said not run when it can't be read.
    start_waits: Option<usize>,
    /// The rows of each image the last frame's text pass left blank (kept
    /// from frame to frame, so a frame allocates nothing for them).
    image_rows: Vec<crate::ui::ImageRows>,
    /// Where the letters of the marks of the file drawn sit, laid out as
    /// the frame is (kept from frame to frame, so a frame allocates nothing
    /// for them).
    marks_shown: Vec<(char, Anchor)>,
    /// What drawing links keeps from frame to frame, and the references to
    /// files waiting to be looked for.
    links: links::AppLinks,
}

impl App {
    /// An app showing `files[0]` first. `files` must not be empty: the
    /// runtime exits before the TUI when no file could be opened. The
    /// runtime counts the first file's lines; every other file asks for
    /// its count ([`Command::RestartIndexing`]) when first shown. Only the
    /// file shown is highlighted: a file left stops its highlighter, and
    /// asks for it again ([`Command::RestartStyling`]) when shown again.
    pub fn new(
        mut files: Vec<FileView>,
        mut opts: Options,
        size: (u16, u16),
    ) -> App {
        debug_assert!(!files.is_empty(), "the app needs at least one file");
        if let Some(first) = files.first_mut() {
            first.shown = true;
        }
        // The default preset searches with smart case unless told otherwise,
        // so `-i` toggles it off (and its message tells the truth).
        if opts.preset == Preset::Default && opts.case.is_none() {
            opts.case = Some(CaseOpt::Smart);
        }
        let keymap = Keymap::for_preset(opts.preset, opts.quit_on_intr);
        let help = [
            (false, false, false, false, false),
            (true, false, false, false, false),
            (false, true, false, false, false),
            (false, true, true, false, false),
            // A book's parts are pages: their tables move and widen as a
            // page's do.
            (false, true, false, true, false),
            (false, false, false, false, true),
        ]
        .map(|(table, page, article, book, comic)| {
            [false, true].map(|headings| {
                [false, true].map(|two_views| {
                    HelpText::new(
                        &keymap,
                        HelpFor {
                            two_views,
                            table,
                            page,
                            article,
                            headings,
                            book,
                            comic,
                        },
                    )
                })
            })
        });
        let animation = opts.animation;
        for file in &mut files {
            file.layouts.detect_links(opts.links);
        }
        let mut app = App {
            files,
            current: 0,
            opts,
            keymap,
            resolver: Resolver::default(),
            help,
            size,
            mode: Mode::Normal,
            message: None,
            follow: Follow::default(),
            search: search::Search::default(),
            pending_line: None,
            kept_line: None,
            lessopen_runs: 0,
            awaited: None,
            wait_stopped_by_key: false,
            colors: TermColors::default(),
            colours_owed: None,
            quit: None,
            dirty: true,
            redraw: true,
            drawn: None,
            progress: Reported::default(),
            program_status: Reported::default(),
            title: Reported::default(),
            title_set: false,
            config_file: None,
            cursor: None,
            travel: Direction::Forward,
            ahead: None,
            anim: Animator::new(animation),
            pending_pulse: None,
            pending_flash: None,
            reloaded_by_key: None,
            final_anchor: None,
            landing: None,
            book_landing: None,
            pending_overlay: false,
            frame_stats: FrameStats::default(),
            styling_budget: STYLING_BUDGET,
            left_plain: false,
            idle_redraw: false,
            image_rows: Vec::new(),
            marks_shown: Vec::new(),
            start_waits: None,
            images: images::Images::default(),
            links: links::AppLinks::default(),
        };
        app.resize(size.0, size.1);
        app
    }

    /// Sets how long styling may take for one frame ([`STYLING_BUDGET`]
    /// unless changed).
    pub fn set_styling_budget(&mut self, budget: Duration) {
        self.styling_budget = budget;
    }

    /// The work toward the next frame starts (an event came, or few
    /// starts): until that frame is composed, blocks are styled on this
    /// thread only until the styling budget is spent (time styling blocks,
    /// reading them and any replay included, not waiting). Past it, they are
    /// laid out and drawn as plain
    /// text (the same text, so nothing moves when they are coloured), and
    /// idle turns style them, the ones on screen first. Without it, a frame
    /// styles all it shows.
    pub fn start_frame(&mut self) {
        self.idle_redraw = false;
        few_doc::style_within(Some(self.styling_budget));
    }

    /// Whether `--debug-stats` asked for the frame statistics.
    pub fn debug_stats(&self) -> bool {
        self.opts.debug_stats
    }

    /// Records what the last frame cost; the next [`App::compose`] shows it
    /// when `--debug-stats` is on. Does not ask for a redraw by itself.
    pub fn set_frame_stats(&mut self, stats: FrameStats) {
        self.frame_stats = stats;
    }

    /// Screen rows laid out so far, over all files.
    pub fn rows_laid_out(&self) -> u64 {
        self.files.iter().map(|f| f.layouts.rows_laid_out()).sum()
    }

    /// Applies one event, appending what the runtime must do to `out`.
    pub fn handle(&mut self, ev: AppEvent, out: &mut Vec<Command>) {
        // The next frame shows this event, not just an idle turn.
        self.idle_redraw = false;
        match ev {
            AppEvent::Input(Input::Key(k)) => {
                self.before_input(out);
                self.on_key(k, out);
            }
            AppEvent::Input(Input::Mouse(m)) => {
                self.before_input(out);
                self.on_wheel(m);
            }
            AppEvent::Input(Input::Reply(Reply::Osc(
                n @ (10 | 11),
                value,
            ))) => {
                self.colour_answered(n);
                if let Some(rgb) = parse_osc_color(&value) {
                    self.colors.set(n, rgb);
                    self.dirty = true;
                }
            }
            AppEvent::Input(Input::Reply(reply)) => {
                self.on_reply(&reply);
                self.prefer_text_without_graphics(out);
            }
            AppEvent::Resize(w, h) => self.resize(w, h),
            AppEvent::Indexed { file, upto, total } => {
                self.on_indexed(file, upto, total)
            }
            AppEvent::Styled { file, upto } => self.on_styled(file, upto),
            AppEvent::Remade { file, blocks } => {
                self.on_remade(file, &blocks)
            }
            AppEvent::Opened { file } => self.on_opened(file, out),
            AppEvent::StylingFailed { file, reason } => {
                self.say_styling_failure(file, reason)
            }
            AppEvent::StreamGrew { file } => self.on_stream_grew(file, out),
            AppEvent::StreamEnded { file, spool, error } => {
                self.on_stream_ended(file, spool, error, out);
            }
            AppEvent::LessopenRuns { file, run } => {
                self.on_lessopen_runs(file, run)
            }
            AppEvent::Preprocessed { file, run, outcome } => {
                self.on_preprocessed(file, run, &outcome, out);
            }
            AppEvent::SearchHit { generation, m } => {
                self.on_search_hit(generation, m)
            }
            AppEvent::SearchDone {
                generation,
                total,
                wrapped,
            } => self.on_search_done(generation, total, wrapped, out),
            AppEvent::Tick(now) => self.on_tick(now, out),
            AppEvent::ImageReady {
                file,
                generation,
                image,
                decoded,
            } => self.on_image_ready(file, generation, image, decoded),
            AppEvent::Animated {
                file,
                generation,
                animation,
            } => self.on_animated(file, generation, animation),
            AppEvent::ImageWritten {
                file,
                generation,
                image,
                written,
            } => self.on_image_written(file, generation, &image, written),
            AppEvent::ImageFailed {
                file,
                generation,
                reason,
            } => self.on_image_failed(file, generation, reason),
            AppEvent::LinkChecked {
                file,
                generation,
                text,
                found,
            } => self.on_link_checked(file, generation, &text, found),
            AppEvent::Suspended => {}
            AppEvent::Resumed => self.terminal_back(),
            AppEvent::Edited { failed } => {
                self.terminal_back();
                match failed {
                    Some(reason) => self.error(reason),
                    // The file as the editor left it, looked at as before
                    // a key: an edit is read anew, keeping the place.
                    None => self.check_file(out),
                }
            }
            AppEvent::CantSuspend => {
                self.error(
                    "Can't suspend here: nothing would bring few back",
                );
                self.dirty = true;
            }
            AppEvent::WorkerFailed(reason) => {
                self.search.abandon_request();
                self.pending_line = None;
                // What a start command waits for may never come now.
                self.awaited = None;
                self.error(reason);
                self.dirty = true;
            }
        }
        self.collect_read_errors();
        self.collect_styling_failures();
        self.pace_reading();
        self.say_what_it_says();
        self.look_at_headings(out);
    }

    /// The terminal is few's again after the shell or the editor had it:
    /// everything is drawn and sent anew. Leaving it cleared the progress
    /// bar, gave the terminal its own title back and deleted the pictures.
    /// Files may have come or gone meanwhile: the current file's references
    /// to files are looked for again, as on a reload.
    fn terminal_back(&mut self) {
        self.dirty = true;
        self.redraw = true;
        self.resend_image();
        self.progress.forget();
        self.title.forget();
        self.title_set = false;
        self.file_mut().refs.clear();
        self.saw_the_end();
    }

    /// Before a key or the wheel is handled: the one-shot message goes, the
    /// frame is drawn again, a start command still waiting stops, and a
    /// current file that changed on disk is reloaded.
    fn before_input(&mut self, out: &mut Vec<Command>) {
        self.message = None;
        self.saw_the_end();
        self.wait_stopped_by_key = self.stop_awaiting();
        // The reader moves on from where the view is.
        self.kept_line = None;
        self.dirty = true;
        self.reloaded_by_key = None;
        self.check_file(out);
    }

    /// Runs the startup commands (`+N`, `+/pat`, `+G`, `+F`) once. On text
    /// still arriving, `+N` and `+/pat` wait for it to bring their line or
    /// match.
    /// A PDF still opening beside the viewer holds them until it opened.
    pub fn start_commands(&mut self, out: &mut Vec<Command>) {
        self.await_openings(out);
        if self.file().opening.is_some() {
            self.start_waits = Some(self.current);
            return;
        }
        self.start_waits = None;
        // A PDF the terminal draws no pages of shows its text, before a
        // start command looks in it; a page shows from its main content.
        self.prefer_text_without_graphics(out);
        self.open_at_main_content();
        self.open_as_the_article(out);
        for cmd in std::mem::take(&mut self.opts.start) {
            match cmd {
                StartCmd::Line(n) if self.arriving() => self.await_line(n),
                StartCmd::Line(n) => self.goto_line(n),
                StartCmd::Search(pattern) if self.arriving() => {
                    self.await_match(&pattern, out)
                }
                StartCmd::Search(pattern) => {
                    self.search_pattern(&pattern, Direction::Forward, out);
                }
                StartCmd::End => {
                    self.jump(Viewport::to_bottom);
                    self.stay_at_the_end();
                }
                StartCmd::Follow => self.follow(),
            }
        }
        // Nothing was shown yet, so there is no journey to animate.
        self.finish_scroll();
        self.collect_read_errors();
        self.collect_styling_failures();
        self.pace_reading();
        self.say_what_it_says();
        self.look_at_headings(out);
    }

    /// When the runtime must wake up even without input: the next follow
    /// poll, the next animation frame, the end of the wait for the
    /// terminal's answer about images, whichever is first. `None` when
    /// idle, so an idle pager sleeps until input arrives (text still
    /// arriving wakes it as it grows).
    pub fn next_deadline(&self) -> Option<Instant> {
        let poll = (!self.arriving())
            .then(|| self.follow.next_poll(|| self.anim.now()))
            .flatten();
        [
            poll,
            self.anim.next_deadline(),
            self.answer_deadline(),
            self.ahead_deadline(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Tells the policy whether the terminal is on the other end of SSH.
    pub fn set_over_ssh(&mut self, over_ssh: bool) {
        self.anim.set_over_ssh(over_ssh);
    }

    /// Tells the info box which config file was read (`None`: there is none).
    pub fn set_config_file(&mut self, file: Option<&std::path::Path>) {
        self.config_file = file.map(|p| p.display().to_string());
    }

    /// Replaces the animation clock (tests install their own).
    #[cfg(test)]
    pub(crate) fn set_clock(
        &mut self,
        clock: Arc<dyn Fn() -> std::time::Instant + Send + Sync>,
    ) {
        self.anim.set_clock(clock);
    }

    /// Replaces the animation policy (tests install their own).
    #[cfg(test)]
    fn set_policy(&mut self, policy: crate::anim::Policy) {
        self.anim.set_policy(policy);
    }

    /// Whether something visible changed since the last [`App::compose`].
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// The counter workers compare against to notice they are superseded.
    pub fn search_generation(&self) -> Arc<AtomicU64> {
        self.search.generation()
    }

    /// Whether the app has quit (by a key).
    #[must_use]
    pub fn has_quit(&self) -> bool {
        self.quit.is_some()
    }

    /// How the app ended, once it has quit.
    #[must_use]
    pub fn quit_outcome(&self) -> Option<QuitOutcome> {
        self.quit.clone()
    }

    /// The text of the current one-shot message.
    pub fn message(&self) -> Option<&str> {
        self.message.as_ref().map(|m| m.text.as_str())
    }

    /// Shows an error `message` in the bottom row until the next key (e.g.
    /// files that could not be opened).
    pub fn show_error(&mut self, message: String) {
        self.error(message);
        self.dirty = true;
    }

    /// Sets an informational one-shot message.
    fn notice(&mut self, text: impl Into<String>) {
        self.message = Some(Message::new(text.into(), MessageKind::Notice));
    }

    /// Sets a one-shot message about something that failed or found nothing.
    fn error(&mut self, text: impl Into<String>) {
        self.message = Some(Message::new(text.into(), MessageKind::Error));
    }

    /// The terminal's progress bar, when it changed since the last call.
    pub fn take_progress(&mut self) -> Option<Progress> {
        self.progress.take_change()
    }

    /// The terminal title (`NAME - 40%`), when it changed since the last
    /// call; standard input has none: the terminal's own comes back once, if
    /// few had set another, and is left alone otherwise.
    pub fn take_title(&mut self) -> Option<Title> {
        match self.title.take_change()? {
            Some(text) => {
                self.title_set = true;
                Some(Title::Set(text))
            }
            None => {
                std::mem::take(&mut self.title_set).then_some(Title::Restore)
            }
        }
    }

    /// [`App::take_title`]'s text, for tests that look at a file's title.
    #[cfg(test)]
    pub(crate) fn take_title_text(&mut self) -> Option<String> {
        match self.take_title()? {
            Title::Set(text) => Some(text),
            Title::Restore => None,
        }
    }

    /// Where the terminal cursor belongs (column, row): in an open prompt.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        self.cursor
    }

    /// The open files, in the order they were given.
    #[must_use]
    pub fn files(&self) -> &[FileView] {
        &self.files
    }

    /// Stops the line counter of `file`, then keeps the one `start` returns
    /// for its text; a file that is not open is ignored.
    pub(crate) fn restart_counter(
        &mut self,
        file: usize,
        start: impl FnOnce(&dyn Document) -> Option<Background>,
    ) {
        if let Some(fv) = self.files.get_mut(file) {
            fv.restart_counter(start);
        }
    }

    /// Stops the highlighter of `file`, then keeps the one `start` returns
    /// for its text. Only the file shown is highlighted: any other is left
    /// alone (it asks again when shown), as is a file that is not open.
    pub(crate) fn restart_highlighter(
        &mut self,
        file: usize,
        start: impl FnOnce(&dyn Document) -> Option<Background>,
    ) {
        if file == self.current {
            self.files[file].restart_highlighter(start);
        }
    }

    // ---- shared helpers ----

    fn file(&self) -> &FileView {
        &self.files[self.current]
    }

    /// The help for the current file: the key that shows a file's other
    /// view is listed only where there is one, and in a table the sideways
    /// keys and `w` say what they do there.
    fn help(&self) -> &HelpText {
        let fv = self.file();
        let kind = if fv.table.is_some() {
            1
        } else if fv.book.is_some() && fv.unit == Unit::Part {
            4
        } else if fv.paged.as_ref().is_some_and(|pages| pages.fits_screen) {
            5
        } else if fv.rendered.is_some() && fv.has_article_view() {
            3
        } else if fv.rendered.is_some() {
            2
        } else {
            0
        };
        let headings = usize::from(fv.has_headings());
        &self.help[kind][headings][usize::from(fv.views().is_some())]
    }

    fn file_mut(&mut self) -> &mut FileView {
        &mut self.files[self.current]
    }

    /// What the bottom of the window holds now: the status line unless it
    /// is turned off, and the keys line under it where it shows (see
    /// [`Bottom::with`]).
    fn bottom(&self) -> Bottom {
        Bottom::with(self.size.1, &self.opts)
    }

    /// The rows the text is laid out in: the whole window without the status
    /// line, else all but the bottom lines. A message or prompt drawn over
    /// the bottom row leaves the layout alone.
    fn content_height(&self) -> u16 {
        text_rows(self.size.1, self.bottom())
    }

    /// The rows the text is laid out in, as a rectangle from the top left.
    fn content_area(&self) -> Rect {
        Rect::new(0, 0, self.size.0, self.content_height())
    }

    fn set_mode(&mut self, mode: Mode) {
        if std::mem::discriminant(&mode) != std::mem::discriminant(&self.mode)
        {
            self.redraw = true;
            if mode.has_overlay() {
                self.pending_overlay = true;
            }
        }
        self.mode = mode;
    }

    fn resize(&mut self, w: u16, h: u16) {
        // The rows still to glide belong to the old height, the columns
        // still to slide to the old width.
        self.finish_scroll();
        self.anim.finish_slides();
        self.cancel_pulse();
        self.size = (w, h);
        let content = self.content_height();
        for fv in &mut self.files {
            fv.viewport.set_height(content);
        }
        let help_rows = self.help().row_count();
        if let Mode::Help { scroll } = &mut self.mode {
            *scroll = (*scroll).min(box_max_scroll(help_rows, content));
        }
        self.dirty = true;
        self.redraw = true;
    }

    fn on_indexed(&mut self, file: usize, upto: u64, total: u64) {
        let Some(fv) = self.files.get_mut(file) else {
            return;
        };
        fv.indexed = Some((upto, total));
        // A table's rows laid out from a guess are read again once the walk
        // through its records went past them.
        if fv.table.is_some() {
            self.settle_guesses(file, upto);
        }
        if file == self.current {
            self.dirty = true;
            if let Some(n) = self.pending_line {
                self.goto_line(n);
            }
            self.look_for_line();
            self.land_on_kept_line();
        }
    }

    /// The highlighter of `file` knows the state up to `upto`. The blocks
    /// before it that were shown from a guess are styled anew: the screen is
    /// drawn again if it shows one. A guess lies past where the previous
    /// report reached (or past the first report of a highlighter started
    /// over, which comes within a stride of where it starts), so only the
    /// blocks from there to `upto` can have changed; a report behind the
    /// previous one changes nothing shown.
    fn on_styled(&mut self, file: usize, upto: u64) {
        let Some(fv) = self.files.get_mut(file) else {
            return;
        };
        let from = std::mem::replace(&mut fv.styled, upto);
        if file != self.current {
            return;
        }
        if self
            .drawn
            .is_some_and(|d| d.shows_blocks_in(file, from..upto))
        {
            self.dirty = true;
        }
        self.restyle_ahead(from..upto);
    }

    /// Shows why highlighting `file` failed, unless that was the last
    /// failure said for it; a file not shown now is named. Its text may be
    /// plain now: it is drawn again.
    fn say_styling_failure(&mut self, file: usize, reason: String) {
        let current = self.current;
        let Some(fv) = self.files.get_mut(file) else {
            return;
        };
        fv.styling_stopped = true;
        if fv.styling_failure.as_ref() == Some(&reason) {
            return;
        }
        let text = if file == current {
            reason.clone()
        } else {
            format!("{}: {reason}", fv.name)
        };
        fv.styling_failure = Some(reason);
        self.error(text);
        self.dirty = true;
    }

    /// Says why styling a block on this thread failed, for each document
    /// that says so (once each). Only shown files are styled here.
    fn collect_styling_failures(&mut self) {
        for file in 0..self.files.len() {
            if !self.files[file].shown {
                continue;
            }
            if let Some(reason) = self.files[file].doc.take_styling_failure()
            {
                self.say_styling_failure(file, reason);
            }
        }
    }

    fn quit(&mut self, out: &mut Vec<Command>) {
        if self.quit.is_some() {
            return;
        }
        let header_rows =
            self.drawn.as_ref().map_or(0, compose::Drawn::header_rows);
        let (shown, blank_rule) = self.shown_rows();
        // The rule row a ruled table leaves blank under its last row is
        // nothing to print.
        let rows = (self.drawn.as_ref())
            .map_or(0, |d| d.content_rows - u16::from(blank_rule));
        self.quit = Some(QuitOutcome {
            last_frame_rows: 0..rows,
            header_rows,
            shown,
            drawn: self.drawn,
        });
        out.push(Command::Quit);
    }

    /// Turns new read errors into `Can't read NAME: REASON`, once each
    /// (until a frame draws without errors). Returns whether the current file
    /// had an error.
    fn collect_read_errors(&mut self) -> bool {
        let mut current_failed = false;
        for (i, fv) in self.files.iter_mut().enumerate() {
            let Some(e) = fv.doc.take_error() else {
                continue;
            };
            current_failed |= i == self.current;
            // A failed block was laid out as its error line; the layout must
            // not outlive the error (the block's real text differs).
            fv.layouts.clear();
            if fv.last_error.as_deref() != Some(e.as_str()) {
                let text = format!("Can't read {}: {e}", fv.name);
                self.message = Some(Message::new(text, MessageKind::Error));
                self.dirty = true;
                fv.last_error = Some(e);
            }
        }
        current_failed
    }
}
