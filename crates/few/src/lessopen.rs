//! The `LESSOPEN` input preprocessor (lesspipe and the like), run as less
//! 668 runs it.
//!
//! `LESSOPEN` is a command with `%s` where a file's name goes, in one of
//! three forms:
//!
//! - `cmd %s` prints the name of a file to show in the file's place (its
//!   first line, up to a NUL byte if there is one; nothing printed: the file
//!   as it is);
//! - `|cmd %s` prints the text to show (no output at all: the file as it
//!   is);
//! - `||cmd %s` the same, but when it prints nothing, exit status 0 means
//!   an empty text, and any other the file as it is.
//!
//! A `-` right after the bars (or first, in the first form) applies it to
//! standard input too, named `-`. `%%` is a percent sign; as in less, a
//! command without exactly one `%s`, or with another percent code, is
//! ignored. `LESSCLOSE` (at most two `%s`: the original's name, then the
//! replacement's, `-` for text) runs when few is done with the file.
//!
//! Commands run through `sh -c`. A name never becomes part of the shell's
//! command: `sh` gets it as a positional parameter, and the nth `%s` stands
//! for `${n}`, quoted to fit where it is: outside quotes, alone within
//! single or double ones, within a command substitution (`$(…)` or
//! backticks, which quote afresh, also within double quotes); a backslash
//! right before `%s` is dropped, as it would escape nothing of the name.
//!
//! A `%s` within quotes together with other text, at its own level (`bash -c
//! 'cat %s'`, `eval "cat %s"`), is refused, and so is the command: such text
//! is mostly handed to a second shell, which would read the name as commands,
//! and no quoting suits both a second shell and a plain quoted argument, so
//! few refuses rather than guess (less escapes the name for one shell and
//! leaves it to chance in the other).
//!
//! So a name reaches the preprocessor as one argument whatever it holds, and
//! the shell never reads it as commands, except where the command itself
//! hands a bare name to a shell again (`eval cat %s`, `sh -c %s`) or
//! computes with it in arithmetic (`$(( ))`, `[[ … -eq … ]]`), as it does
//! under less. Where the scan can't follow the shell (a here-document, a
//! `case` pattern within `$(…)`), a name may come split or as written, never
//! as commands.
//!
//! A run waits for a preprocessor's first byte or name on a thread of its
//! own, so a [`Stopper`] can end the wait at once: the process few started
//! is killed and waited for. A quiet run (few has the terminal) leads a
//! process group of its own on Unix, and a stop kills the whole group, the
//! processes it started included; so does closing what it made
//! ([`MadeRun::close`]), and a file preprocessor that printed its name and
//! runs on is within a stop's reach until it ends. A run at startup stays in
//! few's group, so the keyboard's `Ctrl+C` reaches it, and its own
//! processes keep running until they end or write to the output, whose read
//! end closes once the reading thread's read returns, and then die of
//! SIGPIPE at their next write.
//!
//! A preprocessor's errors go to few's stderr until few takes the
//! terminal ([`Preprocessor::hush`]), and nowhere from then on, as they
//! would be written over few's screen: they pass through a pipe of
//! few's, copied on a thread of their own while they are to be seen. That
//! thread takes bytes out of the pipe, and writes or drops them, only under
//! a lock the hush takes too, and the hush first waits a while for what
//! already waits in the pipe, so an error written before few takes the
//! terminal comes out before it does.
//!
//! On Windows commands run through `cmd /S /C`, each name in an environment
//! variable of its own (`FEW_LESSOPEN_1`, …) that `%s` names, in double
//! quotes unless the template puts it in some: cmd expands it once and reads
//! nothing in it.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::mem;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use few_stream::SpoolStore;
use few_term::platform;

/// The longest first line a file preprocessor's name is read from: longer
/// than any path a system opens.
const MOST_NAME: u64 = 64 * 1024;

/// How long a run that ended waits for the last of its errors to be
/// copied out, so they come before what few says or prints next, and how
/// long a hush waits for errors already in their pipes. They come at once,
/// unless a process the preprocessor left running still holds its stderr.
const ERRORS_LINGER: Duration = Duration::from_millis(250);

/// Why a `LESSOPEN` is ignored: in less's words where less has them.
const NOT_ONE_NAME: &str = "LESSOPEN ignored: must contain exactly one %s";
const NOT_ALONE: &str =
    "LESSOPEN ignored: %s must stand alone, or alone in quotes";
/// Why a `LESSCLOSE` is ignored.
const CLOSE_NOT_TWO_NAMES: &str =
    "LESSCLOSE ignored; must contain no more than 2 %s";
const CLOSE_NOT_ALONE: &str =
    "LESSCLOSE ignored: %s must stand alone, or alone in quotes";

/// The preprocessor `LESSOPEN` names, and the command `LESSCLOSE` names.
#[derive(Debug, Clone)]
pub struct Preprocessor {
    open: Template,
    form: Form,
    on_stdin: bool,
    close: Option<Template>,
    /// Why `LESSCLOSE` is ignored, when it is.
    close_ignored: Option<&'static str>,
    /// Where its errors go, which clones share.
    errors: Arc<Errors>,
}

/// Where the errors of a preprocessor's runs go: few's stderr until few
/// takes the terminal, nowhere from then on.
#[derive(Debug)]
struct Errors {
    state: Mutex<ErrorsState>,
    /// A copier took bytes out of its pipe (and wrote or dropped them).
    copied: Condvar,
}

#[derive(Debug)]
struct ErrorsState {
    /// Whether they are to be seen.
    seen: bool,
    /// The pipes of the runs whose errors are copied, while they are.
    pipes: Vec<Weak<File>>,
}

impl Errors {
    fn new() -> Errors {
        Errors {
            state: Mutex::new(ErrorsState {
                seen: true,
                pipes: Vec::new(),
            }),
            copied: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ErrorsState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What `LESSOPEN`'s command prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// `cmd %s`: the name of a file to show in the file's place.
    File,
    /// `|cmd %s`: the text to show.
    Pipe,
    /// `||cmd %s`: the text to show; when it prints none, the exit status
    /// tells an empty text (0) from none.
    PipeOrEmpty,
}

/// What the preprocessor made of a file.
#[derive(Debug)]
pub enum Preprocessed {
    /// Nothing in its place: show the file as it is.
    AsItIs,
    /// Show this file in its place (the form `cmd %s`).
    Replacement(PathBuf),
    /// Show this text in its place, as it comes.
    Piped(PipedOutput),
    /// Show an empty text (the form `||cmd %s` printed nothing and exited
    /// with status 0).
    Nothing,
}

/// A pipe preprocessor's text: the byte read to tell text from none, then
/// the rest of its output as it comes.
///
/// Its process is waited for when the text ends, so none is left a zombie.
/// If it still runs when this is dropped, it is killed, then waited for.
/// That is the process few started: the command itself where `sh` runs a
/// lone command in its own place (bash and dash do, unless it has a
/// redirection), else `sh`; with its group, when a quiet run leads one.
/// Processes started from it that still write die of SIGPIPE at their next
/// write, as the text's pipe is closed first.
/// [`PipedOutput::running`] stops it from elsewhere while something else
/// reads the text.
#[derive(Debug)]
pub struct PipedOutput {
    /// The byte read first, until it is handed out.
    first: Option<u8>,
    /// The preprocessor's output, until it ends.
    stdout: Option<ChildStdout>,
    running: Running,
    /// Its errors being copied out, until the text ends.
    errors: Option<CopiedErrors>,
}

/// A pipe preprocessor whose text is read elsewhere, to stop it: few is
/// done with it before its text ended.
#[derive(Debug, Clone)]
pub struct Running(Arc<Mutex<Leader>>);

/// The process a pipe preprocessor's run started.
#[derive(Debug)]
struct Leader {
    child: Child,
    /// The group of its own it leads (a quiet run, on Unix), until it is
    /// reaped: a reaped leader's group number may be another's, so it is
    /// forgotten as the leader is reaped, under the same lock.
    group: Option<u32>,
    /// How many times its group was signalled.
    #[cfg(test)]
    signals: usize,
}

impl Leader {
    /// Reaps it, if it ended, and forgets its group then.
    fn reaped(&mut self) -> bool {
        let reaped = matches!(self.child.try_wait(), Ok(Some(_)));
        if reaped {
            self.group = None;
        }
        reaped
    }
}

impl Running {
    fn new(child: Child, group: Option<u32>) -> Running {
        Running(Arc::new(Mutex::new(Leader {
            child,
            group,
            #[cfg(test)]
            signals: 0,
        })))
    }

    /// Kills the preprocessor if it still runs, with its whole group while
    /// it leads one (never once it is reaped), and waits for it.
    pub fn stop(&self) {
        let mut leader = self.lock();
        if let Some(group) = leader.group.take() {
            // Not reaped yet: the group is still its own.
            #[cfg(test)]
            {
                leader.signals += 1;
            }
            let _ = platform::kill_process_group(group);
        }
        if !leader.reaped() {
            stop(&mut leader.child);
        }
    }

    /// How many times its group was signalled.
    #[cfg(test)]
    pub(crate) fn group_signals(&self) -> usize {
        self.lock().signals
    }

    /// Waits for the preprocessor to end, then reaps it. Where the system
    /// can wait without reaping, the wait holds no lock, so a stop meanwhile
    /// ends it at once; it is reaped, its group forgotten, under the lock.
    fn wait(&self) {
        let pid = {
            let mut leader = self.lock();
            if leader.reaped() {
                return;
            }
            leader.child.id()
        };
        wait_until_exited(pid);
        let mut leader = self.lock();
        leader.group = None;
        let _ = leader.child.wait();
    }

    fn lock(&self) -> MutexGuard<'_, Leader> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl PipedOutput {
    /// The preprocessor making this text, to stop it from elsewhere.
    #[must_use]
    pub fn running(&self) -> Running {
        self.running.clone()
    }
}

/// A run of the preprocessor that made something, closed once few is
/// done with what it made (it shows something else in its place, or quits):
/// the spooler keeping its text is stopped, the preprocessor killed (with
/// the processes it started, when it has a group of its own), and
/// `LESSCLOSE` told. Clones close the same run, once; one closing waits for
/// another that is under way.
#[derive(Clone)]
pub struct MadeRun(Arc<Closing>);

struct Closing {
    preprocessor: Preprocessor,
    /// The name it was given.
    original: OsString,
    /// The file it named in the original's place; `None` for text.
    replacement: Option<PathBuf>,
    /// The preprocessor printing the text, for a pipe form.
    running: Option<Running>,
    /// What keeps its text.
    reader: Mutex<Reader>,
    /// Held while it closes, so one closing waits for another under way.
    closing: Mutex<()>,
    /// Whether its close is done.
    closed: AtomicBool,
}

/// What keeps a run's text.
enum Reader {
    /// The spooler keeping it, once there is one, until the run closes:
    /// letting go of it there frees what it holds of the text.
    Open(Option<Arc<SpoolStore>>),
    /// The run is closed, or closing: nothing keeps its text from then on.
    Closed,
}

impl MadeRun {
    /// The run of `preprocessor` on `original` that made `made`; `None`
    /// when it made nothing ([`Preprocessed::AsItIs`]).
    #[must_use]
    pub fn of(
        preprocessor: &Preprocessor,
        original: &OsStr,
        made: &Preprocessed,
    ) -> Option<Self> {
        let (replacement, running) = match made {
            Preprocessed::AsItIs => return None,
            Preprocessed::Replacement(path) => (Some(path.clone()), None),
            Preprocessed::Piped(text) => (None, Some(text.running())),
            Preprocessed::Nothing => (None, None),
        };
        Some(MadeRun(Arc::new(Closing {
            preprocessor: preprocessor.clone(),
            original: original.to_owned(),
            replacement,
            running,
            reader: Mutex::new(Reader::Open(None)),
            closing: Mutex::new(()),
            closed: AtomicBool::new(false),
        })))
    }

    /// Starts the spooler that keeps its text, with `start`, and keeps it
    /// to stop when the run closes. Once the run is closed (few is done
    /// with it), nothing is started: `Ok(None)`, and the text `start` would
    /// have kept goes with it. So a spooler is only ever stopped by the
    /// close, which holds nothing its reports may wait for (a caller may
    /// hold them back until it has given its answer).
    ///
    /// # Errors
    ///
    /// Why `start` could not start it.
    pub fn spool_with(
        &self,
        start: impl FnOnce() -> io::Result<Arc<SpoolStore>>,
    ) -> io::Result<Option<Arc<SpoolStore>>> {
        let mut reader =
            self.0.reader.lock().unwrap_or_else(PoisonError::into_inner);
        let Reader::Open(kept) = &mut *reader else {
            return Ok(None);
        };
        let spool = start()?;
        *kept = Some(Arc::clone(&spool));
        Ok(Some(spool))
    }

    /// Closes it, once: stops the spooler keeping its text (which lets go
    /// of the pipe), kills the preprocessor and its group if it still runs
    /// and waits for it, then runs `LESSCLOSE` and waits for that.
    pub fn close(&self) {
        let _closing = self
            .0
            .closing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.is_closed() {
            return;
        }
        let reader = mem::replace(
            &mut *self
                .0
                .reader
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            Reader::Closed,
        );
        if let Reader::Open(Some(spool)) = reader {
            spool.stop();
        }
        if let Some(running) = &self.0.running {
            running.stop();
        }
        let run = &self.0;
        run.preprocessor
            .close(&run.original, run.replacement.as_deref());
        self.0.closed.store(true, Ordering::Release);
    }

    /// Whether its close is done; not while one is under way.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.0.closed.load(Ordering::Acquire)
    }
}

impl fmt::Debug for MadeRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("MadeRun").field(&self.0.original).finish()
    }
}

impl Preprocessor {
    /// The preprocessor `lessopen` (`LESSOPEN`) names, closed by
    /// `lessclose` (`LESSCLOSE`).
    ///
    /// `Ok(None)` when `lessopen` is unset or empty, or when `secure`
    /// (`LESSSECURE` is set and not empty: less takes an empty one as unset).
    ///
    /// # Errors
    ///
    /// Why the command is ignored, ready to say: as in less, without exactly
    /// one `%s` or with another percent code than `%s` and `%%`; and with a
    /// `%s` within quotes together with other text. A `lessclose` ignored for
    /// those reasons (more than two `%s` for less) runs nothing, and
    /// [`lessclose_ignored`](Self::lessclose_ignored) says why.
    pub fn from_env(
        lessopen: Option<&OsStr>,
        lessclose: Option<&OsStr>,
        secure: bool,
    ) -> Result<Option<Preprocessor>, String> {
        let Some(lessopen) =
            lessopen.map(bytes_of).filter(|text| !text.is_empty())
        else {
            return Ok(None);
        };
        if secure {
            return Ok(None);
        }
        let bars = lessopen.iter().take_while(|&&b| b == b'|').count();
        let after_bars = &lessopen[bars..];
        let on_stdin = after_bars.first() == Some(&b'-');
        let open = match Template::parse(&after_bars[usize::from(on_stdin)..])
        {
            Some(open) if open.names != 1 => {
                return Err(NOT_ONE_NAME.to_owned());
            }
            Some(open) if open.with_text => return Err(NOT_ALONE.to_owned()),
            Some(open) => open,
            None => return Err(NOT_ONE_NAME.to_owned()),
        };
        let lessclose =
            lessclose.map(bytes_of).filter(|text| !text.is_empty());
        let (close, close_ignored) =
            match lessclose.map(|text| Template::parse(&text)) {
                None => (None, None),
                Some(Some(close)) if close.names > 2 => {
                    (None, Some(CLOSE_NOT_TWO_NAMES))
                }
                Some(Some(close)) if close.with_text => {
                    (None, Some(CLOSE_NOT_ALONE))
                }
                Some(Some(close)) => (Some(close), None),
                Some(None) => (None, Some(CLOSE_NOT_TWO_NAMES)),
            };
        let form = match bars {
            0 => Form::File,
            1 => Form::Pipe,
            _ => Form::PipeOrEmpty,
        };
        Ok(Some(Preprocessor {
            open,
            form,
            on_stdin,
            close,
            close_ignored,
            errors: Arc::new(Errors::new()),
        }))
    }

    /// few takes the terminal: from now on the errors of every run that
    /// isn't quiet, runs still going included, go nowhere, as they would be
    /// written over few's screen. Clones are hushed too. Errors already
    /// waiting in a run's pipe come out first: this waits for them a while
    /// (`ERRORS_LINGER`), and anything read before it ends is written.
    pub fn hush(&self) {
        let until = Instant::now() + ERRORS_LINGER;
        let mut state = self.errors.lock();
        loop {
            state.pipes.retain(|pipe| pipe.strong_count() > 0);
            let waiting =
                state.pipes.iter().filter_map(Weak::upgrade).any(|pipe| {
                    platform::unread_bytes(&pipe).is_ok_and(|n| n > 0)
                });
            let left = until.saturating_duration_since(Instant::now());
            if !waiting || left.is_zero() {
                break;
            }
            state = self
                .errors
                .copied
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        state.seen = false;
    }

    /// Why `LESSCLOSE` is ignored, ready to say; `None` when it runs, or
    /// is unset.
    #[must_use]
    pub fn lessclose_ignored(&self) -> Option<&'static str> {
        self.close_ignored
    }

    /// Whether it applies to standard input too (`|-cmd %s`, `||-cmd %s`,
    /// `-cmd %s`).
    #[must_use]
    pub fn on_stdin(&self) -> bool {
        self.on_stdin
    }

    /// Runs the preprocessor on `name`: a file's path, or `-` for standard
    /// input. Standard input's preprocessor reads few's standard input; a
    /// file's reads nothing. Its errors go to few's stderr until it is
    /// hushed ([`hush`](Self::hush)), or nowhere when `quiet`.
    ///
    /// It waits until a pipe preprocessor prints its first byte or ends, and
    /// until a file preprocessor ends; a preprocessor that ended has its
    /// errors out before this returns (the last of piped text's, before the
    /// end of the text is read). `-` without the dash in `LESSOPEN` runs
    /// nothing and is the file as it is.
    ///
    /// # Errors
    ///
    /// When the command can't start, when its output can't be read, or when
    /// a file preprocessor's first line is longer than any file name.
    pub fn run(&self, name: &OsStr, quiet: bool) -> io::Result<Preprocessed> {
        self.run_stoppable(name, quiet, &Stopper::default())
    }

    /// [`run`](Self::run), which `stopper` can stop from another thread
    /// while it waits for the preprocessor's first byte or name.
    ///
    /// # Errors
    ///
    /// As `run`, and when stopped.
    pub fn run_stoppable(
        &self,
        name: &OsStr,
        quiet: bool,
        stopper: &Stopper,
    ) -> io::Result<Preprocessed> {
        let stdin = name == "-";
        if stdin && !self.on_stdin {
            return Ok(Preprocessed::AsItIs);
        }
        if stopper.lock().stopped {
            return Err(stopped());
        }
        let mut command = self.open.command(&[name]);
        command
            .stdin(if stdin {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(if quiet { Stdio::null() } else { Stdio::piped() });
        // A quiet run (few has the terminal) leads a group of its own, so
        // stopping it ends what it started too; one at startup stays in
        // few's, so the keyboard's Ctrl+C reaches it.
        #[cfg(unix)]
        if quiet && OWN_GROUPS {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn()?;
        let group = (OWN_GROUPS && quiet).then(|| child.id());
        let stdout = child.stdout.take().expect("its output is piped");
        let errors = match child.stderr.take() {
            Some(stderr) => {
                match CopiedErrors::start(stderr, Arc::clone(&self.errors)) {
                    Ok(errors) => Some(errors),
                    Err(error) => {
                        stop(&mut child);
                        return Err(error);
                    }
                }
            }
            None => None,
        };
        let (tell, heard) = mpsc::channel();
        stopper.hold(child, group, tell.clone())?;
        // The wait happens on a thread of its own, which keeps the pipe until
        // its read returns, so that a stop needn't wait for the read.
        let form = self.form;
        let reading = thread::Builder::new()
            .name("few-lessopen".to_owned())
            .spawn(move || {
                let _ = tell.send(Heard::Read(read_first(stdout, form)));
            });
        if let Err(error) = reading {
            let (mut child, _) = stopper.release();
            end(&mut child, group);
            return Err(error);
        }
        let heard = heard.recv();
        let (mut child, stopped_now) = stopper.release();
        let Ok(Heard::Read(read)) = heard else {
            end(&mut child, group);
            return Err(stopped());
        };
        match read {
            FirstRead::Name(Ok(line)) => {
                // It printed its name: that counts, stopped or not, so the
                // file it made is told to `LESSCLOSE`.
                if stopped_now || !stopper.waited_for_exit(&mut child, group)
                {
                    end(&mut child, group);
                }
                CopiedErrors::wait_for(errors);
                Ok(if line.is_empty() {
                    Preprocessed::AsItIs
                } else {
                    Preprocessed::Replacement(PathBuf::from(os_string(line)))
                })
            }
            _ if stopped_now => {
                end(&mut child, group);
                Err(stopped())
            }
            FirstRead::Byte(Ok(Some(byte)), stdout) => {
                Ok(Preprocessed::Piped(PipedOutput {
                    first: Some(byte),
                    stdout: Some(stdout),
                    running: Running::new(child, group),
                    errors,
                }))
            }
            FirstRead::Byte(Ok(None), stdout) => {
                drop(stdout);
                if !stopper.waited_for_exit(&mut child, group) {
                    end(&mut child, group);
                    return Err(stopped());
                }
                let ended = child.wait()?;
                CopiedErrors::wait_for(errors);
                Ok(if form == Form::PipeOrEmpty && ended.success() {
                    Preprocessed::Nothing
                } else {
                    Preprocessed::AsItIs
                })
            }
            FirstRead::Name(Err(error)) | FirstRead::Byte(Err(error), _) => {
                end(&mut child, group);
                Err(error)
            }
        }
    }

    /// Runs `LESSCLOSE` for a file few is done with: `original` is the
    /// name the preprocessor was given, `replacement` the file it named, or
    /// `None` (`-`) for text. Its output and errors go nowhere, it reads
    /// nothing, and this waits for it. Nothing runs without `LESSCLOSE`.
    pub fn close(&self, original: &OsStr, replacement: Option<&Path>) {
        let Some(close) = &self.close else {
            return;
        };
        let replacement =
            replacement.map_or(OsStr::new("-"), Path::as_os_str);
        let _ = close
            .command(&[original, replacement])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// The name a file preprocessor prints: its first line, up to a NUL byte if
/// there is one, as less reads it. The pipe is closed after it, as less
/// closes it.
///
/// # Errors
///
/// When it can't be read, or runs past `MOST_NAME`: no file name is that
/// long.
fn first_line(stdout: ChildStdout) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(stdout.take(MOST_NAME + 1))
        .read_until(b'\n', &mut line)?;
    match line.iter().position(|&b| b == b'\n' || b == 0) {
        Some(end) => line.truncate(end),
        None if line.len() as u64 > MOST_NAME => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "what it printed is no file name",
            ));
        }
        None => {}
    }
    Ok(line)
}

/// What a run waits for: a file preprocessor's name, or a pipe
/// preprocessor's first byte with its output to read on.
enum FirstRead {
    Name(io::Result<Vec<u8>>),
    Byte(io::Result<Option<u8>>, ChildStdout),
}

/// What a waiting run hears: the reading thread's read, or a stop.
enum Heard {
    Read(FirstRead),
    Stopped,
}

/// Reads what a run waits for from a preprocessor's output.
fn read_first(mut stdout: ChildStdout, form: Form) -> FirstRead {
    if form == Form::File {
        FirstRead::Name(first_line(stdout))
    } else {
        FirstRead::Byte(first_byte(&mut stdout), stdout)
    }
}

/// The first byte a pipe preprocessor prints, or `None` when it ends
/// without one.
fn first_byte(stdout: &mut ChildStdout) -> io::Result<Option<u8>> {
    let mut first = [0];
    loop {
        match stdout.read(&mut first) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(first[0])),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// A preprocessor's errors, copied from its stderr to few's on a thread
/// of their own while they are to be seen, and dropped once they aren't
/// (still read, so the preprocessor never waits on a full pipe).
#[derive(Debug)]
struct CopiedErrors {
    /// Disconnected once the copying ends: the preprocessor's stderr closed.
    ended: Receiver<()>,
}

impl CopiedErrors {
    /// Starts copying `stderr` where `errors` says.
    ///
    /// The thread waits outside the lock for bytes, then takes out of the
    /// pipe only as many as wait there and writes or drops them, all under
    /// the lock, so a hush finds every byte either written or still in the
    /// pipe. Where the system can't tell how many wait, it reads as they
    /// come.
    ///
    /// # Errors
    ///
    /// When the thread can't be started.
    fn start(
        stderr: ChildStderr,
        errors: Arc<Errors>,
    ) -> io::Result<CopiedErrors> {
        let pipe = Arc::new(file_of(stderr));
        errors.lock().pipes.push(Arc::downgrade(&pipe));
        let (ends, ended) = mpsc::channel::<()>();
        thread::Builder::new()
            .name("few-lessopen-errors".to_owned())
            .spawn(move || {
                let _ends = ends;
                let mut buf = [0; 4096];
                loop {
                    let _ = platform::wait_until_readable(&pipe);
                    let state = errors.lock();
                    let waiting = platform::unread_bytes(&pipe).unwrap_or(0);
                    let read = if waiting > 0 {
                        let most = usize::try_from(waiting)
                            .map_or(buf.len(), |n| n.min(buf.len()));
                        let read = (&*pipe).read(&mut buf[..most]);
                        Self::pass_on(&state, &read, &buf);
                        drop(state);
                        read
                    } else {
                        // Nothing waits: its writers are gone (a read gives
                        // the end at once), or the system can't tell.
                        drop(state);
                        let read = (&*pipe).read(&mut buf);
                        Self::pass_on(&errors.lock(), &read, &buf);
                        read
                    };
                    errors.copied.notify_all();
                    match read {
                        Ok(0) => return,
                        Ok(_) => {}
                        Err(error)
                            if error.kind() == io::ErrorKind::Interrupted => {
                        }
                        Err(_) => return,
                    }
                }
            })?;
        Ok(CopiedErrors { ended })
    }

    /// Writes what `read` read into `buf` to few's stderr, while errors
    /// are to be seen (`state`, held).
    fn pass_on(state: &ErrorsState, read: &io::Result<usize>, buf: &[u8]) {
        if let Ok(n) = read
            && state.seen
        {
            let _ = io::stderr().write_all(&buf[..*n]);
        }
    }

    /// Waits a while for the copying to end, the preprocessor having ended:
    /// its last errors then come out before few goes on.
    fn wait_for(errors: Option<CopiedErrors>) {
        if let Some(errors) = errors {
            let _ = errors.ended.recv_timeout(ERRORS_LINGER);
        }
    }
}

/// Stops a run of [`Preprocessor::run_stoppable`] from another thread.
///
/// While the run waits for the preprocessor's first byte or name, `stop`
/// ends the wait at once: the process few started for it (see
/// [`PipedOutput`] for which that is), with its group when it leads one, is
/// killed and waited for, and the run gives an error, whatever else still
/// holds the output. A file preprocessor that printed its name and runs on
/// in a group of its own is killed too, and the run still gives the name. A
/// run not started yet never starts. Once the text is handed out, stopping
/// changes nothing: drop what the run gave (dropping [`PipedOutput`] stops a
/// preprocessor still printing), or close it ([`MadeRun::close`]). One
/// stopper serves one run at a time; clones stop the same run.
#[derive(Debug, Clone, Default)]
pub struct Stopper(Arc<Mutex<Stopping>>);

#[derive(Debug, Default)]
struct Stopping {
    stopped: bool,
    /// The preprocessor, while the run waits on its output.
    child: Option<Child>,
    /// The group of its own the preprocessor leads (a quiet run, on Unix),
    /// while the run waits on it: on its output, or for it to end.
    group: Option<u32>,
    /// Where the waiting run hears a stop.
    waiting: Option<Sender<Heard>>,
}

impl Stopper {
    /// Stops the run: kills its preprocessor if one is running (with its
    /// group when it has one), ends its wait, and keeps any from starting.
    pub fn stop(&self) {
        let mut stopping = self.lock();
        stopping.stopped = true;
        if let Some(group) = stopping.group {
            let _ = platform::kill_process_group(group);
        }
        if let Some(child) = &mut stopping.child {
            let _ = child.kill();
        }
        if let Some(waiting) = &stopping.waiting {
            let _ = waiting.send(Heard::Stopped);
        }
    }

    /// Whether it was stopped: a run it stopped gave an error for that.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    fn lock(&self) -> MutexGuard<'_, Stopping> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps `child` within reach of `stop`, and `waiting` to tell the run,
    /// while the run waits on it; when stopped already, ends it at once.
    fn hold(
        &self,
        mut child: Child,
        group: Option<u32>,
        waiting: Sender<Heard>,
    ) -> io::Result<()> {
        let mut stopping = self.lock();
        if stopping.stopped {
            drop(stopping);
            end(&mut child, group);
            return Err(stopped());
        }
        stopping.child = Some(child);
        stopping.group = group;
        stopping.waiting = Some(waiting);
        Ok(())
    }

    /// The child `hold` kept, once the wait is over, and whether the run was
    /// stopped meanwhile (the child is then the caller's to end).
    fn release(&self) -> (Child, bool) {
        let mut stopping = self.lock();
        stopping.waiting = None;
        stopping.group = None;
        let child = stopping.child.take().expect("held while the run waits");
        (child, stopping.stopped)
    }

    /// Waits for `child` to end, the run having read what it waited for. A
    /// stop meanwhile kills its group, when it has one, and so ends the wait;
    /// without one it waits on, as less does. The wait doesn't reap it: it is
    /// reaped once its group is out of a stop's reach, which never signals a
    /// group whose leader is reaped. False when it was stopped, before the
    /// wait or during it: the child may still run, and the caller ends it.
    fn waited_for_exit(&self, child: &mut Child, group: Option<u32>) -> bool {
        {
            let mut stopping = self.lock();
            if stopping.stopped {
                return false;
            }
            stopping.group = group;
        }
        // Where the system can't wait without reaping, this returns at once,
        // and the wait below is out of a stop's reach.
        wait_until_exited(child.id());
        let mut stopping = self.lock();
        stopping.group = None;
        let stopped = stopping.stopped;
        drop(stopping);
        // Stopped, it is left unreaped for the caller to end, group and all.
        if !stopped {
            let _ = child.wait();
        }
        !stopped
    }
}

/// The error of a stopped run.
fn stopped() -> io::Error {
    io::Error::other("stopped")
}

/// Kills a preprocessor and waits for it.
fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether a quiet run leads a process group of its own: on Unix, where
/// the system can wait for a child's end without reaping it, as a group is
/// signalled only while its leader is unreaped. Elsewhere a stop kills the
/// preprocessor alone.
const OWN_GROUPS: bool = cfg!(all(
    unix,
    not(any(target_os = "openbsd", target_os = "cygwin"))
));

/// Waits until `child` has ended, leaving it to be reaped, where the system
/// can (see [`platform::wait_until_exited`]); elsewhere it returns at once.
fn wait_until_exited(child: u32) {
    #[cfg(not(any(target_os = "openbsd", target_os = "cygwin")))]
    let _ = platform::wait_until_exited(child);
    #[cfg(any(target_os = "openbsd", target_os = "cygwin"))]
    let _ = child;
}

/// Kills a preprocessor, with the group of its own when it has one, and
/// waits for it.
fn end(child: &mut Child, group: Option<u32>) {
    if let Some(group) = group {
        let _ = platform::kill_process_group(group);
    }
    stop(child);
}

impl Read for PipedOutput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(byte) = self.first.take() {
            buf[0] = byte;
            return Ok(1);
        }
        let Some(stdout) = &mut self.stdout else {
            return Ok(0);
        };
        let read = stdout.read(buf)?;
        if read == 0 {
            // The text ended: the preprocessor has ended, or is about to.
            self.stdout = None;
            self.running.wait();
            CopiedErrors::wait_for(self.errors.take());
        }
        Ok(read)
    }
}

impl Drop for PipedOutput {
    fn drop(&mut self) {
        self.stdout = None;
        self.running.stop();
    }
}

/// A command as `LESSOPEN` and `LESSCLOSE` write it, read as less reads it:
/// `%s` where a name goes, `%%` for a percent sign.
#[derive(Debug, Clone)]
struct Template {
    pieces: Vec<Piece>,
    /// How many names go into it.
    names: usize,
    /// A name stands within quotes together with other text.
    with_text: bool,
}

#[derive(Debug, Clone)]
enum Piece {
    /// The command's own text.
    Text(Vec<u8>),
    /// The next name, within these quotes.
    Name(Quotes),
}

/// The quotes a place in a command stands within.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quotes {
    Outside,
    Single,
    Double,
}

/// How far a scan of a command has got in the shell's quoting.
struct Scan {
    /// The command's own level, then one for each command substitution open
    /// within it (`$(…)` or backticks), which quotes afresh. Never empty.
    levels: Vec<Level>,
    /// Right after a backslash, which takes the next byte literally.
    escaped: bool,
    /// Right after a `$`, which a `(` makes a command substitution.
    dollar: bool,
    /// Right after the quote that opened the quotes it stands within (a
    /// backslash after it, which a name takes away, left out).
    just_opened: bool,
    /// Right after a name alone in quotes, which the next byte must close.
    closing: bool,
    /// A name stands within quotes together with other text.
    with_text: bool,
}

#[derive(Debug, Clone, Copy)]
struct Level {
    quotes: Quotes,
    /// The byte that ends it: none for the command's own level, `)` or a
    /// backtick for a substitution.
    end: Option<u8>,
    /// Parentheses opened within it and not closed yet: their `)` doesn't
    /// end it.
    parens: u32,
}

impl Level {
    fn new(end: Option<u8>) -> Level {
        Level {
            quotes: Quotes::Outside,
            end,
            parens: 0,
        }
    }
}

impl Scan {
    fn new() -> Scan {
        Scan {
            levels: vec![Level::new(None)],
            escaped: false,
            dollar: false,
            just_opened: false,
            closing: false,
            with_text: false,
        }
    }

    /// Moves past a name standing here, and gives the quotes it stands
    /// within. Within quotes it must stand alone.
    fn name(&mut self) -> Quotes {
        let quotes = self
            .levels
            .last()
            .map_or(Quotes::Outside, |level| level.quotes);
        if quotes != Quotes::Outside {
            if !self.just_opened || self.closing {
                self.with_text = true;
            }
            self.closing = true;
        }
        self.escaped = false;
        self.dollar = false;
        self.just_opened = false;
        quotes
    }

    /// Moves past `byte`.
    fn take(&mut self, byte: u8) {
        let dollar = mem::take(&mut self.dollar);
        let just_opened = mem::take(&mut self.just_opened);
        let closing = mem::take(&mut self.closing);
        if mem::take(&mut self.escaped) {
            return;
        }
        let Some(level) = self.levels.last_mut() else {
            return;
        };
        let closes = matches!(
            (level.quotes, byte),
            (Quotes::Single, b'\'') | (Quotes::Double, b'"')
        );
        if closing && !closes {
            self.with_text = true;
        }
        match (level.quotes, byte) {
            (Quotes::Single, b'\'') => level.quotes = Quotes::Outside,
            (Quotes::Single, _) => {}
            (_, b'\\') => {
                self.escaped = true;
                self.just_opened = just_opened;
            }
            (_, b'$') => self.dollar = true,
            (_, b'(') if dollar => self.levels.push(Level::new(Some(b')'))),
            (_, b'`') if level.end == Some(b'`') => {
                self.levels.pop();
            }
            (_, b'`') => self.levels.push(Level::new(Some(b'`'))),
            (Quotes::Double, b'"') => level.quotes = Quotes::Outside,
            (Quotes::Outside, b'"') => {
                level.quotes = Quotes::Double;
                self.just_opened = true;
            }
            (Quotes::Outside, b'\'') => {
                level.quotes = Quotes::Single;
                self.just_opened = true;
            }
            (Quotes::Outside, b'(') => level.parens += 1,
            (Quotes::Outside, b')') if level.parens > 0 => level.parens -= 1,
            (Quotes::Outside, b')') if level.end == Some(b')') => {
                self.levels.pop();
            }
            _ => {}
        }
    }
}

impl Template {
    /// `command` as less reads it; `None` for a percent sign followed by
    /// anything but `s` or `%`, as less ignores such a command.
    fn parse(command: &[u8]) -> Option<Template> {
        let mut pieces = Vec::new();
        let mut text = Vec::new();
        let mut names = 0;
        let mut scan = Scan::new();
        let mut bytes = command.iter().copied();
        while let Some(byte) = bytes.next() {
            if byte == b'%' {
                match bytes.next()? {
                    b's' => {
                        if scan.escaped {
                            // It would escape the name's first byte, or, in a
                            // comment, nothing: either way the name stands as
                            // it would without it.
                            text.pop();
                        }
                        pieces.push(Piece::Text(mem::take(&mut text)));
                        pieces.push(Piece::Name(scan.name()));
                        names += 1;
                        continue;
                    }
                    b'%' => {}
                    _ => return None,
                }
            }
            scan.take(byte);
            text.push(byte);
        }
        pieces.push(Piece::Text(text));
        Some(Template {
            pieces,
            names,
            with_text: scan.with_text,
        })
    }

    /// The command for `sh -c`, the names given as its positional
    /// parameters: the nth `%s` is `${n}`, quoted to stay one word where it
    /// stands.
    #[cfg(unix)]
    fn command(&self, names: &[&OsStr]) -> Command {
        let mut text = Vec::new();
        let mut n = 0;
        for piece in &self.pieces {
            match piece {
                Piece::Text(bytes) => text.extend_from_slice(bytes),
                Piece::Name(quotes) => {
                    n += 1;
                    let parameter = format!("${{{n}}}");
                    let quoted = match quotes {
                        Quotes::Outside => format!("\"{parameter}\""),
                        Quotes::Double => parameter,
                        Quotes::Single => format!("'\"{parameter}\"'"),
                    };
                    text.extend_from_slice(quoted.as_bytes());
                }
            }
        }
        let mut command = Command::new("sh");
        command.arg("-c").arg(os_string(text)).arg("sh").args(names);
        command
    }

    /// The command for `cmd`: the nth name is the child's environment
    /// variable `FEW_LESSOPEN_n`, which the nth `%s` names in double quotes
    /// (the template's own, or added). cmd expands it once and reads nothing
    /// in its value, and no file name on Windows holds a double quote.
    #[cfg(windows)]
    fn command(&self, names: &[&OsStr]) -> Command {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new("cmd");
        // With `/S`, cmd takes off exactly the quotes around the whole line.
        let mut line = OsString::from("\"");
        let mut n = 0;
        for piece in &self.pieces {
            match piece {
                Piece::Text(bytes) => line.push(os_string(bytes.clone())),
                Piece::Name(quotes) => {
                    n += 1;
                    let variable = format!("FEW_LESSOPEN_{n}");
                    command.env(
                        &variable,
                        names.get(n - 1).copied().unwrap_or_default(),
                    );
                    // cmd knows double quotes only, and the template's own
                    // already hold the name alone.
                    line.push(if *quotes == Quotes::Double {
                        format!("%{variable}%")
                    } else {
                        format!("\"%{variable}%\"")
                    });
                }
            }
        }
        line.push("\"");
        command.args(["/S", "/C"]).raw_arg(line);
        command
    }
}

/// The read end of a preprocessor's stderr, as a file, which the platform
/// can wait on and look into.
#[cfg(unix)]
fn file_of(stderr: ChildStderr) -> File {
    File::from(std::os::fd::OwnedFd::from(stderr))
}

/// The read end of a preprocessor's stderr, as a file.
#[cfg(windows)]
fn file_of(stderr: ChildStderr) -> File {
    File::from(std::os::windows::io::OwnedHandle::from(stderr))
}

/// The bytes of an environment value or a name.
#[cfg(unix)]
fn bytes_of(text: &OsStr) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(text.as_bytes())
}

/// The bytes of an environment value or a name, as UTF-8.
#[cfg(not(unix))]
fn bytes_of(text: &OsStr) -> Cow<'_, [u8]> {
    match text.to_string_lossy() {
        Cow::Borrowed(text) => Cow::Borrowed(text.as_bytes()),
        Cow::Owned(text) => Cow::Owned(text.into_bytes()),
    }
}

/// Bytes `bytes_of` gave, or cut from them at ASCII, as an `OsString`.
#[cfg(unix)]
fn os_string(bytes: Vec<u8>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes)
}

/// Bytes `bytes_of` gave, or cut from them at ASCII, as an `OsString`.
#[cfg(not(unix))]
fn os_string(bytes: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    use std::process::Command;
    use std::sync::atomic::AtomicUsize;

    use std::thread;
    use std::time::{Duration, Instant};

    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;

    /// A temporary directory, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let path = std::env::temp_dir()
                .join(format!("few-lessopen-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Dir(path)
        }

        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        /// Writes a shell script and gives its path. Commands run it as `sh
        /// PATH`, never as a program of its own: a file just written can't
        /// be run while a fork elsewhere still holds it open ("text file
        /// busy").
        fn script(&self, name: &str, body: &str) -> PathBuf {
            let path = self.path(name);
            fs::write(&path, body).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The preprocessor `LESSOPEN` sets, without `LESSCLOSE`.
    fn preprocessor(lessopen: &str) -> Preprocessor {
        match Preprocessor::from_env(Some(OsStr::new(lessopen)), None, false)
        {
            Ok(Some(preprocessor)) => preprocessor,
            other => panic!(
                "LESSOPEN={lessopen:?} sets no preprocessor: {other:?}"
            ),
        }
    }

    /// What a run came to, with piped output read to its end.
    #[derive(Debug, PartialEq)]
    enum Seen {
        AsItIs,
        Replacement(PathBuf),
        Piped(Vec<u8>),
        Nothing,
    }

    fn seen(outcome: Preprocessed) -> Seen {
        match outcome {
            Preprocessed::AsItIs => Seen::AsItIs,
            Preprocessed::Replacement(path) => Seen::Replacement(path),
            Preprocessed::Piped(mut piped) => {
                let mut bytes = Vec::new();
                piped.read_to_end(&mut bytes).unwrap();
                Seen::Piped(bytes)
            }
            Preprocessed::Nothing => Seen::Nothing,
        }
    }

    /// Whether the process `pid` is there, a zombie included.
    fn alive(pid: &str) -> bool {
        Command::new("sh")
            .args(["-c", "kill -0 \"$1\" 2>/dev/null", "sh", pid])
            .status()
            .unwrap()
            .success()
    }

    /// Whether the process `pid` is gone within a few seconds. One killed
    /// after its parent died is reaped by init, in its own time, and until
    /// then `kill -0` still finds it.
    fn gone_soon(pid: &str) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while alive(pid) {
            if Instant::now() > until {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
        true
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// However the command quotes the place of the name (not at all,
        /// within single or double quotes, after a backslash, within a
        /// command substitution), the name comes as one argument, byte for
        /// byte.
        #[test]
        fn a_name_stays_one_argument_however_the_command_quotes_it(
            pieces in vec(
                prop_oneof![
                    Just(b"'".to_vec()),
                    Just(b"\"".to_vec()),
                    Just(b"$".to_vec()),
                    Just(b"`".to_vec()),
                    Just(b"\\".to_vec()),
                    Just(b"\n".to_vec()),
                    Just(b" ".to_vec()),
                    Just(b"*".to_vec()),
                    Just(b"%s".to_vec()),
                    Just(b"${1}".to_vec()),
                    Just(b"$(echo ran)".to_vec()),
                    vec(1u8..=255, 1..4),
                ],
                0..8,
            ),
            around in 0usize..8,
        ) {
            let dir = Dir::new("quoting");
            let record = dir.path("record");
            let script = dir.script(
                        "R",
                        &format!(
                            "printf '%s\\n' \"$#\" > '{0}'\n\
                             printf '%s' \"$1\" >> '{0}'\n",
                            record.display()
                        ),
                    );
            // What comes before and after `%s`, and what a substitution adds
            // after the name (a dot, so that its trailing newlines stay).
            let (before, after, added) = [
                ("", "", ""),
                ("'", "'", ""),
                ("\"", "\"", ""),
                ("\\", "", ""),
                // A command substitution quotes afresh, within double
                // quotes too, and parentheses within it don't end it.
                ("\"$(printf %%s. ", ")\"", "."),
                ("\"$(printf %%s. '", "')\"", "."),
                ("\"`printf %%s. ", "`\"", "."),
                ("\"$( (true); printf %%s. ", " )\"", "."),
            ][around];
            let lessopen =
                format!("sh '{}' {before}%s{after}", script.display());
            let name = OsString::from_vec(pieces.concat());
            preprocessor(&lessopen).run(&name, true).unwrap();
            let recorded = fs::read(&record).unwrap();
            let count_ends =
                recorded.iter().position(|&b| b == b'\n').unwrap() + 1;
            let (count, arg) = recorded.split_at(count_ends);
            prop_assert_eq!(count, b"1\n", "{:?} in {}", name, lessopen);
            let want = [name.as_bytes(), added.as_bytes()].concat();
            prop_assert_eq!(arg, &want[..], "{}", lessopen);
        }

        /// Piped output comes out byte for byte however it is read, and none
        /// at all is the file as it is.
        #[test]
        fn piped_output_comes_whole_in_any_pieces(
            output in vec(any::<u8>(), 0..3000),
            sizes in vec(prop_oneof![Just(0usize), 1usize..700], 1..8),
        ) {
            let dir = Dir::new("pieces");
            let file = dir.path("output");
            fs::write(&file, &output).unwrap();
            match preprocessor("|cat %s").run(file.as_os_str(), true).unwrap()
            {
                Preprocessed::Piped(mut piped) => {
                    let mut got = Vec::new();
                    // A size that reads on comes round each time.
                    for &size in sizes.iter().chain([&4096]).cycle() {
                        let mut buf = vec![0; size];
                        let read = piped.read(&mut buf).unwrap();
                        if read == 0 && size > 0 {
                            break;
                        }
                        got.extend_from_slice(&buf[..read]);
                    }
                    prop_assert_eq!(got, output);
                }
                Preprocessed::AsItIs => prop_assert!(output.is_empty()),
                _ => {
                    prop_assert!(false, "neither text nor the file as it is")
                }
            }
        }
    }

    /// A quiet run of `script` (in `dir`) on a file, and the run that made
    /// its text, to close.
    fn quiet_run(script: &Path) -> (PipedOutput, MadeRun) {
        let lessopen = format!("|sh '{}' %s", script.display());
        let preprocessor = preprocessor(&lessopen);
        let made = preprocessor.run(OsStr::new("f"), true).unwrap();
        let run = MadeRun::of(&preprocessor, OsStr::new("f"), &made).unwrap();
        let Preprocessed::Piped(text) = made else {
            panic!("no text");
        };
        (text, run)
    }

    #[test]
    #[cfg(not(any(target_os = "openbsd", target_os = "cygwin")))]
    fn closing_a_run_signals_its_group_only_while_its_leader_is_not_reaped() {
        let dir = Dir::new("group");
        // Its text read to the end: the preprocessor was waited for, and
        // its group's number may be another's by now.
        let ends = dir.script("G1", "printf done\n");
        let (mut text, run) = quiet_run(&ends);
        let running = text.running();
        let mut all = Vec::new();
        text.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"done");
        run.close();
        assert_eq!(running.group_signals(), 0);
        // Still printing: its group goes.
        let pid = dir.path("pid");
        let prints = dir.script(
            "G2",
            &format!(
                "printf '%s' \"$$\" > '{}'\nprintf x\nexec sleep 60\n",
                pid.display()
            ),
        );
        let (mut text, run) = quiet_run(&prints);
        let running = text.running();
        text.read_exact(&mut [0]).unwrap();
        let pid = fs::read_to_string(&pid).unwrap();
        run.close();
        assert_eq!(running.group_signals(), 1);
        assert!(gone_soon(&pid));
    }

    #[test]
    fn a_stop_ends_a_preprocessor_whose_text_ended_but_which_runs_on() {
        let dir = Dir::new("runs-on");
        let pid = dir.path("pid");
        // It closes its output, then runs on: the reader of its text waits
        // for it to end.
        let script = dir.script(
            "R",
            &format!(
                "printf '%s' \"$$\" > '{}'\nprintf x\nexec >&-\nsleep 60\n",
                pid.display()
            ),
        );
        let (mut text, _run) = quiet_run(&script);
        let running = text.running();
        let reader = thread::spawn(move || {
            let mut all = Vec::new();
            text.read_to_end(&mut all).unwrap();
            all
        });
        let pid_text = || fs::read_to_string(&pid).unwrap_or_default();
        while pid_text().is_empty() {
            thread::sleep(Duration::from_millis(10));
        }
        // Give the reader time to reach the end and wait.
        thread::sleep(Duration::from_millis(200));
        let stopping = Instant::now();
        running.stop();
        assert!(
            stopping.elapsed() < Duration::from_secs(5),
            "the stop waited"
        );
        assert!(gone_soon(&pid_text()));
        assert_eq!(reader.join().unwrap(), b"x");
    }

    #[test]
    fn a_run_closed_before_its_text_is_kept_waits_for_no_report() {
        let dir = Dir::new("closed-first");
        let script = dir.script("C", "printf x\nexec sleep 60\n");
        let (text, run) = quiet_run(&script);
        // few quits while the text is still to be kept.
        run.close();
        // The text's reports wait for the answer its keeper is still
        // making, as a run's answer goes before its text's growth. Started,
        // its spooler has a report on the way before keeping it goes on.
        let gate = Arc::new(Mutex::new(()));
        let answering = gate.lock().unwrap();
        let told = Arc::new(AtomicUsize::new(0));
        let (kept, keeping) = mpsc::channel();
        thread::spawn({
            let (gate, told) = (Arc::clone(&gate), Arc::clone(&told));
            move || {
                let start = || {
                    let (reporting, reported) = mpsc::channel();
                    let spool = few_stream::Spool::new().start(
                        Box::new(text),
                        move |_| {
                            told.fetch_add(1, Ordering::SeqCst);
                            let _ = reporting.send(());
                            let _answered = gate.lock();
                        },
                    );
                    let _ = reported.recv_timeout(Duration::from_secs(10));
                    spool
                };
                let _ = kept.send(run.spool_with(start).unwrap().is_some());
            }
        });
        let kept = keeping.recv_timeout(Duration::from_secs(5));
        drop(answering);
        assert_eq!(kept, Ok(false), "nothing keeps it, nor waits");
        assert_eq!(told.load(Ordering::SeqCst), 0, "nothing told");
    }

    #[test]
    fn a_preprocessor_still_waiting_for_its_first_byte_can_be_stopped() {
        let dir = Dir::new("stop");
        let pid = dir.path("pid");
        let worker = dir.path("worker");
        // Neither ever prints anything. One is the process few starts
        // itself; the other waits on a worker of its own, which holds the
        // output too, as lesspipe waits on pdftotext.
        let alone = dir.script(
            "A",
            &format!(
                "printf '%s' \"$$\" > '{}'\nexec sleep 10\n",
                pid.display()
            ),
        );
        let with_worker = dir.script(
            "W",
            &format!(
                "printf '%s' \"$$\" > '{}'\nsleep 10 &\n\
                 printf '%s' \"$!\" > '{}'\nwait\n",
                pid.display(),
                worker.display()
            ),
        );
        for script in [&alone, &with_worker] {
            for bars in ["", "|", "||"] {
                let _ = fs::remove_file(&pid);
                let _ = fs::remove_file(&worker);
                let lessopen = format!("{bars}sh '{}' %s", script.display());
                let stopper = Stopper::default();
                // Stopped from elsewhere a while after it started.
                let stopping = {
                    let stopper = stopper.clone();
                    let pid = pid.clone();
                    thread::spawn(move || {
                        while !pid.exists() {
                            thread::sleep(Duration::from_millis(5));
                        }
                        thread::sleep(Duration::from_millis(300));
                        stopper.stop();
                        Instant::now()
                    })
                };
                let outcome = preprocessor(&lessopen).run_stoppable(
                    OsStr::new("f"),
                    true,
                    &stopper,
                );
                let ended = Instant::now();
                assert!(
                    outcome.is_err(),
                    "{lessopen}: {:?}",
                    outcome.map(seen)
                );
                let stopped = stopping.join().unwrap();
                let took = ended.saturating_duration_since(stopped);
                assert!(
                    took < Duration::from_secs(1),
                    "{lessopen}: {took:?}"
                );
                let pid = fs::read_to_string(&pid).unwrap();
                assert!(gone_soon(&pid), "{lessopen}: {pid} is still there");
                // The worker runs on until it writes or ends.
                if let Ok(worker) = fs::read_to_string(&worker) {
                    let _ = Command::new("kill").arg(&worker).status();
                }
            }
        }
        // Stopped before it runs, it never does.
        let _ = fs::remove_file(&pid);
        let stopper = Stopper::default();
        stopper.stop();
        let lessopen = format!("|sh '{}' %s", alone.display());
        let outcome = preprocessor(&lessopen).run_stoppable(
            OsStr::new("f"),
            true,
            &stopper,
        );
        assert!(outcome.is_err(), "{:?}", outcome.map(seen));
        assert!(!pid.exists(), "it ran");
    }
}
