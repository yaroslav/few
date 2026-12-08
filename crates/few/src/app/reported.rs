//! Values the runtime shows outside the frame (the terminal title, the
//! progress bar, what few says of piped input): drawn with every frame,
//! handed out only when they change.

use std::sync::Arc;

use super::{App, Stream};

/// What the terminal's progress bar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// No bar: there is no position to report (the whole document is on
    /// screen), and nothing goes on (text still arriving waits for the
    /// reader to read on).
    Clear,
    /// The reading position, in percent.
    At(u8),
    /// Moving, but going nowhere: the text is still arriving and being
    /// read, so its end is not known.
    Busy,
}

/// What few says of itself to the terminal (OSC 7501), of piped input it
/// shows: working while it arrives, done (or failed, saying why) once it
/// ended, idle once the reader saw that. Nothing for a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramStatus {
    /// Still arriving.
    Working,
    /// It ended, and the reader hasn't seen that yet.
    Done,
    /// It stopped, as few said: `Reading standard input stopped: …`.
    Error(Arc<str>),
    /// At rest: its end seen, or a file shown after it.
    Idle,
}

/// What the runtime does with the terminal's title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Title {
    /// Set it to this text.
    Set(String),
    /// Put the terminal's own title back: nothing here names a file.
    Restore,
}

/// A value drawn with each frame and handed to the runtime only when it
/// changed.
#[derive(Clone, Debug)]
pub(super) struct Reported<T> {
    /// What the last frame drew.
    now: Option<T>,
    /// What was last handed out.
    told: Option<T>,
}

impl<T> Default for Reported<T> {
    fn default() -> Self {
        Self {
            now: None,
            told: None,
        }
    }
}

impl<T: Clone + PartialEq> Reported<T> {
    /// What the frame just drawn shows.
    pub(super) fn set(&mut self, v: T) {
        self.now = Some(v);
    }

    /// The value, when it changed since it was last handed out.
    pub(super) fn take_change(&mut self) -> Option<T> {
        let now = self.now.as_ref()?;
        if self.told.as_ref() == Some(now) {
            return None;
        }
        self.told = Some(now.clone());
        self.told.clone()
    }

    /// Forgets what was handed out (the runtime took it off the screen), so
    /// the next [`Reported::take_change`] hands the value out again.
    pub(super) fn forget(&mut self) {
        self.told = None;
    }

    /// What was last handed out.
    pub(super) fn told(&self) -> Option<&T> {
        self.told.as_ref()
    }
}

impl App {
    /// What few says of the view shown now, for the frame just drawn: its
    /// piped input's state; for a file, idle once a stream said anything,
    /// else nothing.
    pub(super) fn set_program_status(&mut self) {
        let fv = self.file();
        // What the `LESSOPEN` preprocessor made shows a file.
        let piped = (fv.stream.as_ref())
            .filter(|_| fv.made_from.is_none())
            .and_then(Stream::program_status);
        let told = self.program_status.told().is_some();
        if let Some(status) = piped.or(told.then_some(ProgramStatus::Idle)) {
            self.program_status.set(status);
        }
    }

    /// What few says of piped input to the terminal, when it changed since
    /// the last call.
    pub fn take_program_status(&mut self) -> Option<ProgramStatus> {
        self.program_status.take_change()
    }

    /// What few says as it quits: idle, unless it said nothing, or that
    /// already.
    pub fn program_status_at_quit(&self) -> Option<ProgramStatus> {
        let told = self.program_status.told()?;
        (*told != ProgramStatus::Idle).then_some(ProgramStatus::Idle)
    }

    /// The reader saw what the view shows (a key, the wheel, the terminal
    /// taken back): piped input that ended has its end seen.
    pub(super) fn saw_the_end(&mut self) {
        if let Some(stream) = self.file_mut().stream.as_mut() {
            stream.end_seen();
        }
    }
}
