//! What passes between the app and the runtime: the events the app handles,
//! the commands it asks the runtime to execute, and what it leaves behind.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use few_doc::{Anchor, Decoded, Direction, ImageBlock, Match, Query};
use few_stream::SpoolId;
use few_term::Input;

use super::compose::Drawn;
use super::{ReadyAnimation, ReadyImage, Remade};
use crate::lessopen::MadeRun;

/// Something that happened, for the app to take in.
#[derive(Clone, Debug, PartialEq)]
pub enum AppEvent {
    /// A key, a wheel turn or a reply from the terminal.
    Input(Input),
    /// The terminal's size: columns, then rows.
    Resize(u16, u16),
    /// Line counting of `file` reached `upto` of `total` bytes.
    Indexed {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// Bytes counted so far.
        upto: u64,
        /// Bytes to count.
        total: u64,
    },
    /// The highlighter of `file` knows the styler's state up to byte
    /// `upto`: what was shown before it from a guess is styled anew.
    Styled {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// Bytes the state is known for.
        upto: u64,
    },
    /// What `file` was opening as beside the viewer (a PDF) is done: it is
    /// taken in.
    Opened {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
    },
    /// Blocks of `file` were made anew (the text of a PDF's page was read):
    /// they are laid out again, and drawn again where they show.
    Remade {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The ids of the blocks made anew.
        blocks: Range<u64>,
    },
    /// More of `file`, text read as it arrives (standard input), came in.
    StreamGrew {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
    },
    /// `file`, text read as it arrives, ended: nothing more comes.
    StreamEnded {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The spool that ended: the file's text is another's once it was
        /// read anew.
        spool: SpoolId,
        /// Why it ended early, for people: a read failed. `None` at the end
        /// of the stream.
        error: Option<String>,
    },
    /// Run `run` of `file`'s preprocessing ([`Command::Preprocess`]) gave
    /// the file to the `LESSOPEN` preprocessor (few's unpacking found a
    /// tarball), which runs now.
    LessopenRuns {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The run, as [`Command::Preprocess`] numbered it.
        run: u64,
    },
    /// What the `LESSOPEN` preprocessor made of `file`, given to it on a
    /// worker ([`Command::Preprocess`]).
    Preprocessed {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The run, as [`Command::Preprocess`] numbered it: the answer of
        /// another run than the one awaited is dropped.
        run: u64,
        /// The view of what to show, and what went wrong.
        outcome: Remade,
    },
    /// The highlighter of `file` stopped; the reason is shown.
    StylingFailed {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// Why, as the document says it.
        reason: String,
    },
    /// A search found its match.
    SearchHit {
        /// The search's generation: a superseded one's hit is dropped.
        generation: u64,
        /// Where the match is.
        m: Match,
    },
    /// The end of a search (`total` matches found, `wrapped` when it went
    /// past an end of the document) or of a count (`total` matches).
    SearchDone {
        /// The request's generation: a superseded one's end is dropped.
        generation: u64,
        /// Matches found.
        total: u64,
        /// The direction the search went in when it went past an end.
        wrapped: Option<Direction>,
    },
    /// A worker decoded `file`'s image and prepared it for the terminal.
    ImageReady {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The image generation it was decoded for: an older one is dropped.
        generation: u64,
        /// The image, ready to send.
        image: ReadyImage,
        /// The picture decoded whole for it, to be kept as the pixels of
        /// that block (when it was decoded so).
        decoded: Option<(ImageBlock, Arc<Decoded>)>,
    },
    /// A worker read the frames of `file`'s moving picture and prepared
    /// them for the terminal to play.
    Animated {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The image generation they were read for: an older one is dropped.
        generation: u64,
        /// What plays them; `None` when the picture does not move (or not
        /// within the limits), which leaves its first frame.
        animation: Option<ReadyAnimation>,
    },
    /// A worker wrote `file`'s picture `image` to new files the terminal
    /// reads, to send it again (`written`), or could not, and it is drawn
    /// again.
    ImageWritten {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The job's own generation.
        generation: u64,
        /// The picture written.
        image: ReadyImage,
        /// Its files are ready for its next send.
        written: bool,
    },
    /// `file`'s image can't be shown; the reason is shown in its place.
    ImageFailed {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The image generation it was decoded for: an older one is dropped.
        generation: u64,
        /// Why, for people.
        reason: String,
    },
    /// A worker looked for the file a reference in `file` names.
    LinkChecked {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// As [`LinkCheck::generation`](super::LinkCheck) has it: an
        /// answer to a check made before the file was read again counts
        /// for nothing.
        generation: u64,
        /// The reference, as [`LinkCheck::text`](super::LinkCheck) has it.
        text: Box<str>,
        /// The regular file it names (its canonical path); `None` when
        /// none of the places it was looked for holds one.
        found: Option<PathBuf>,
    },
    /// The time now: animations step and a follow poll may be due.
    Tick(Instant),
    /// The pager is about to give the terminal to the shell.
    Suspended,
    /// The pager has the terminal again after the shell had it.
    Resumed,
    /// Suspending was asked for where nothing would continue the pager (its
    /// process group is orphaned): it goes on, and says so.
    CantSuspend,
    /// The pager has the terminal again after the editor had it
    /// ([`Command::Edit`]).
    Edited {
        /// Why the editor could not be started, for people; `None` when it
        /// ran (however it ended).
        failed: Option<String>,
    },
    /// A search or a line counter failed; the reason is shown.
    WorkerFailed(String),
}

/// What the app asks the runtime to do.
#[derive(Clone, Debug)]
pub enum Command {
    /// Tell [`AppEvent::Opened`] for `file` once `opening` is done (at once
    /// when it is).
    AwaitOpening {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// What it is opening as.
        opening: super::Awaited,
    },
    /// Run `job` over `file`; its results carry `generation`.
    Search {
        /// The search generation the request belongs to.
        generation: u64,
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// What to look for.
        job: SearchJob,
    },
    /// The file is shown for the first time or changed: start its line
    /// counter and its highlighter again.
    RestartIndexing {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
    },
    /// The file is shown again: start its highlighter again (it goes on
    /// from where the last one got to); its lines stay counted.
    RestartStyling {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
    },
    /// Give the file `file` comes from to the `LESSOPEN` preprocessor on a
    /// worker, its errors going nowhere; [`AppEvent::Preprocessed`] brings
    /// what it made, and nothing comes when the run is stopped first.
    Preprocess {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
        /// The run's number, which its answer carries.
        run: u64,
    },
    /// Stop the runs of the `LESSOPEN` preprocessor for `file` still
    /// waiting for it: the file was left.
    StopPreprocessing {
        /// Which open file, by its place in
        /// [`App::files`](super::App::files).
        file: usize,
    },
    /// Close, on a worker, a run of the `LESSOPEN` preprocessor whose text
    /// few no longer shows: its spooler stopped, its processes ended,
    /// `LESSCLOSE` told.
    CloseMade {
        /// The run.
        made: MadeRun,
    },
    /// Give the terminal to the shell until the pager is continued.
    Suspend,
    /// Give the terminal to the editor on `path` until it exits; then
    /// [`AppEvent::Edited`] comes.
    Edit {
        /// The file, as it was opened.
        path: PathBuf,
        /// The line being read, for the editor to start at; `None` when it
        /// is not known (lines not counted that far, a picture).
        line: Option<u64>,
    },
    /// Draw the whole screen with the next frame, not just what changed.
    FullRedraw,
    /// End the pager.
    Quit,
}

/// What a search worker is asked to do.
#[derive(Clone, Debug)]
pub enum SearchJob {
    /// The first match from `from` in `dir`, wrapping past the end when
    /// asked.
    Find {
        /// What to look for.
        query: Query,
        /// Where the search starts.
        from: Anchor,
        /// Which way it goes.
        dir: Direction,
        /// Whether it goes on from the other end after reaching one.
        wrap: bool,
    },
    /// The first match from the start of the text up to `until`: what is
    /// left of a forward search that wraps once all from `until` on was
    /// searched, as text that was still arriving was. A match is found after
    /// wrapping.
    FromTheTop {
        /// What to look for.
        query: Query,
        /// Where the search stops.
        until: Anchor,
    },
    /// Every match in the document.
    Count {
        /// What to look for.
        query: Query,
    },
}

/// How the app ended, for `-X` emulation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuitOutcome {
    /// The rows of the last composed frame that held document content (the
    /// rule row a ruled table leaves blank under its last row aside).
    pub last_frame_rows: Range<u16>,
    /// The first of those rows a table's pinned header took, its rule
    /// included (0 for text): they show no row of the document.
    pub header_rows: u16,
    /// What each of the rows below them showed of the text, in order.
    pub shown: Vec<ShownRow>,
    /// What that frame drew, to draw its page again for printing.
    pub(super) drawn: Option<Drawn>,
}

/// What a row of the last frame showed of the text: where in its bytes,
/// so the text can be printed from a byte on (`-F -X` printed what came
/// before it already).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShownRow {
    /// Its block's first byte.
    pub block: u64,
    /// Which of its block's rows it is, from 0.
    pub row: usize,
    /// The byte after its block: the next block's first, or the end.
    pub block_end: u64,
    /// The byte where the row's text ends (past the escape codes that end
    /// there too; the block's end on its last row, and on a table record's
    /// last line of cells); `None` when its document does not say which
    /// bytes its rows show (a picture, a table record's lines before its
    /// last).
    pub goes_on_after: Option<u64>,
}

/// What drawing the previous frame cost, shown by `--debug-stats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Bytes written to the terminal for the frame.
    pub bytes: usize,
    /// Microseconds spent composing and rendering it.
    pub micros: u64,
    /// Screen rows laid out (not served from the layout cache) for it.
    pub rows: u64,
}
