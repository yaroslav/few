//! The `LESSOPEN` preprocessor: run for each file few would show as plain
//! text (binary files too) and each directory (lesspipe lists one), and for
//! standard input when `LESSOPEN` says so (a file redirected in only when it
//! shows as plain text, a pipe before anything reads it); what it makes is
//! shown, or copied, in the input's place under its name, and `LESSCLOSE`
//! is told once few is done with it.
//!
//! At startup it runs for the input shown first, a directory and standard
//! input; while few pages, for a file shown after the first when it is
//! first shown, and for any file it runs for again when that changes or on
//! `r` (see [`rerunner`]). Every run that made something is
//! closed (`LESSCLOSE` told) once few is done with what it made: when it
//! shows something else in its place, or at the end.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use few_fmt_text::PlainStyler;
use few_opts::Options;
use few_stream::{ByteStore, MemStore, Spool, StreamDocument, io_reason};
use few_unpack::{Compression, inner_name};

use super::unpacked::{file_head, open_unpacked};
use super::{
    Bytes, Env, Opened, Source, StdinSource, is_directory, open_file,
    open_file_at_once, views,
};
use crate::app::{
    FileView, GivenTo, LookError, Origin, Original, Remake, Stamp, Stream,
};
use crate::lessopen::{
    MadeRun, PipedOutput, Preprocessed, Preprocessor, Stopper,
};
use crate::origin::{
    FileOrigin, Highlighting, STDIN, StdinBytes, is_book_file, open_pipe,
    open_stdin,
};
use crate::paint::{self, Kind};
use crate::run::{Preprocess, Spooling};

/// The preprocessor `LESSOPEN` names, as few runs it at startup.
pub(super) struct Preprocessing {
    lessopen: Arc<Lessopen>,
    /// What went wrong, not said yet: `Can't run LESSOPEN for NAME: REASON`.
    failed: Vec<String>,
}

/// The preprocessor, and the runs that made something not closed yet,
/// shared with the runs few makes while it pages: each is closed at the
/// end unless what it made was done with before.
struct Lessopen {
    preprocessor: Preprocessor,
    made: Mutex<Vec<MadeRun>>,
}

/// What one run of the preprocessor came to.
enum Ran {
    /// What it made (`AsItIs`: nothing), and the run to close once few is
    /// done with it (`None` for nothing).
    Made(Preprocessed, Option<MadeRun>),
    /// It failed, and why.
    Failed(String),
    /// It was stopped.
    Stopped,
}

impl Preprocessing {
    /// The preprocessor `LESSOPEN` names; `None` when it is not set, or
    /// `opts` (`-L`, `lessopen = false`) or `LESSSECURE` turn it off, or
    /// when few ignores it. Why few ignores `LESSOPEN` or `LESSCLOSE` is
    /// said on `err` and added to `said`, for the status line. With
    /// `LESSOPEN` unset this reads nothing else.
    pub(super) fn of(
        opts: &Options,
        env: Env,
        said: &mut Vec<String>,
        err: &mut dyn Write,
    ) -> Option<Preprocessing> {
        if !opts.lessopen {
            return None;
        }
        let lessopen = env("LESSOPEN")?;
        let lessclose = env("LESSCLOSE");
        let secure = env("LESSSECURE").is_some_and(|value| !value.is_empty());
        let mut say = |message: &str| {
            paint::say(
                err,
                Kind::GoesOn,
                None,
                format_args!("few: {message}"),
            );
            said.push(message.to_owned());
        };
        let lessclose = lessclose.as_deref().map(OsStr::new);
        match Preprocessor::from_env(
            Some(OsStr::new(&lessopen)),
            lessclose,
            secure,
        ) {
            Ok(Some(preprocessor)) => {
                if let Some(why) = preprocessor.lessclose_ignored() {
                    say(why);
                }
                Some(Preprocessing {
                    lessopen: Arc::new(Lessopen {
                        preprocessor,
                        made: Mutex::default(),
                    }),
                    failed: Vec::new(),
                })
            }
            Ok(None) => None,
            Err(why) => {
                say(&why);
                None
            }
        }
    }

    /// Whether it runs for standard input too.
    pub(super) fn on_stdin(&self) -> bool {
        self.lessopen.preprocessor.on_stdin()
    }

    /// few takes the terminal: from now on the preprocessor's errors go
    /// nowhere, as they would be written over few's screen.
    pub(super) fn hush(&self) {
        self.lessopen.preprocessor.hush();
    }

    /// Says on `err` what went wrong since the last time, and adds it to
    /// `said`, for the status line.
    pub(super) fn say_failures(
        &mut self,
        said: &mut Vec<String>,
        err: &mut dyn Write,
    ) {
        for failure in self.failed.drain(..) {
            paint::say(
                err,
                Kind::GoesOn,
                None,
                format_args!("few: {failure}"),
            );
            said.push(failure);
        }
    }

    /// What the preprocessor makes of `original`, the input at place `at`
    /// among those that opened, opened to show it under the original's name
    /// as `highlighting` says (text kept by `streams`'s spooler as it
    /// arrives, as standard input is); `None` when the input shows as it
    /// is: the preprocessor made nothing of it, or failed (kept to say).
    pub(super) fn show(
        &mut self,
        original: Original,
        at: usize,
        highlighting: &Highlighting,
        streams: &dyn StdinSource,
    ) -> Option<Opened> {
        let (made, run) =
            match self.lessopen.run(&original, false, &Stopper::default()) {
                Ran::Made(made, run) => (made, run),
                Ran::Failed(reason) => {
                    self.failed.push(cant_run(&original, &reason));
                    return None;
                }
                Ran::Stopped => return None,
            };
        let spool = |spool, text| streams.spool(spool, text, at);
        match self
            .lessopen
            .open(made, run, &original, highlighting, &spool)
        {
            Ok(opened) => opened,
            Err(reason) => {
                self.failed.push(cant_run(&original, &reason));
                None
            }
        }
    }

    /// What is copied in place of `input` (cat mode): what the preprocessor
    /// makes of a file few would show as plain text or of a directory, or
    /// of standard input when it runs for that too; else `input` as it is.
    /// What went wrong is said on `err` at once.
    pub(super) fn in_place_of<'a>(
        &mut self,
        input: Bytes<'a>,
        err: &mut dyn Write,
    ) -> Bytes<'a> {
        let original = match &input {
            Bytes::Plain(path)
            | Bytes::Directory { path, .. }
            | Bytes::Unpacked {
                path,
                through: true,
                ..
            } => Original::File(path.clone()),
            Bytes::Stdin { through: true, .. } => Original::StandardInput,
            _ => return input,
        };
        let text: Option<Box<dyn Read>> =
            match self.lessopen.run(&original, false, &Stopper::default()) {
                Ran::Made(Preprocessed::AsItIs, _) | Ran::Stopped => None,
                Ran::Failed(reason) => {
                    self.failed.push(cant_run(&original, &reason));
                    None
                }
                Ran::Made(Preprocessed::Replacement(path), _) => {
                    match File::open(&path) {
                        Ok(file) => Some(Box::new(file)),
                        Err(e) => {
                            let reason = format!(
                                "{}: {}",
                                path.display(),
                                io_reason(&e)
                            );
                            self.failed.push(cant_run(&original, &reason));
                            None
                        }
                    }
                }
                Ran::Made(Preprocessed::Piped(text), _) => {
                    Some(Box::new(text))
                }
                Ran::Made(Preprocessed::Nothing, _) => {
                    Some(Box::new(io::empty()))
                }
            };
        self.say_failures(&mut Vec::new(), err);
        match text {
            Some(text) => Bytes::Made {
                name: name_of(&original),
                text,
            },
            None => input,
        }
    }

    /// Closes every run that made something and is not closed yet: few
    /// is done with what they made. A preprocessor still printing text is
    /// stopped before `LESSCLOSE` is told, as less closes its pipe first.
    pub(super) fn close_all(&mut self) {
        self.lessopen.close_all();
    }
}

impl Drop for Preprocessing {
    /// few is done with what the preprocessor made (it quit, the terminal
    /// given back): `LESSCLOSE` is told, so it can remove the files it made.
    fn drop(&mut self) {
        self.close_all();
    }
}

impl Lessopen {
    fn made(&self) -> std::sync::MutexGuard<'_, Vec<MadeRun>> {
        self.made.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs the preprocessor on `original` until `stopper` stops it, its
    /// errors going nowhere when `quiet`, else to few's stderr until few
    /// takes the terminal; what it made is kept for `LESSCLOSE`.
    fn run(
        &self,
        original: &Original,
        quiet: bool,
        stopper: &Stopper,
    ) -> Ran {
        let given: OsString = match original {
            Original::File(path) => path.clone().into_os_string(),
            Original::StandardInput => OsString::from("-"),
        };
        match self.preprocessor.run_stoppable(&given, quiet, stopper) {
            Ok(made) => {
                let run = MadeRun::of(&self.preprocessor, &given, &made);
                if let Some(run) = &run {
                    let mut kept = self.made();
                    // A close under way stays, for quitting to wait for.
                    kept.retain(|kept| !kept.is_closed());
                    kept.push(run.clone());
                }
                Ran::Made(made, run)
            }
            Err(_) if stopper.is_stopped() => Ran::Stopped,
            Err(e) => Ran::Failed(io_reason(&e)),
        }
    }

    /// What the preprocessor made of `original`, opened to show it under the
    /// original's name as `highlighting` says (text kept by `spool` as it
    /// arrives); `None` when it made nothing; or why it can't be opened.
    fn open(
        &self,
        made: Preprocessed,
        run: Option<MadeRun>,
        original: &Original,
        highlighting: &Highlighting,
        spool: &Spooling<'_>,
    ) -> Result<Option<Opened>, String> {
        let opened = match made {
            Preprocessed::AsItIs => return Ok(None),
            Preprocessed::Replacement(path) => {
                open_file(path.clone(), highlighting).map_err(|reason| {
                    format!("{}: {reason}", path.display())
                })?
            }
            Preprocessed::Piped(text) => {
                spooled(text, run.as_ref(), original, highlighting, spool)?
            }
            Preprocessed::Nothing => empty(original),
        };
        Ok(Some(Opened {
            made_from: Some(original.clone()),
            run,
            ..opened
        }))
    }

    /// Closes every run not closed yet (one closing on a worker is waited
    /// for).
    fn close_all(&self) {
        let runs = std::mem::take(&mut *self.made());
        for run in runs {
            run.close();
        }
    }
}

/// What makes the text of a file anew while few pages, on the runtime's
/// workers: few's own unpacking for a compressed file, and `lessopen`, the
/// preprocessor (when it runs), for what few shows as plain text; what
/// it makes is opened as `highlighting` says, and told to `LESSCLOSE` with
/// the rest.
pub(super) fn rerunner(
    highlighting: &Highlighting,
    lessopen: Option<&Preprocessing>,
) -> Arc<dyn Preprocess> {
    Arc::new(Rerun {
        lessopen: lessopen
            .map(|preprocessing| Arc::clone(&preprocessing.lessopen)),
        highlighting: highlighting.clone(),
    })
}

/// What makes files' text anew while few pages with no preprocessor:
/// few's own unpacking, what it unpacks opened as `highlighting` says.
#[cfg(test)]
pub(crate) fn unpacking_rerunner(
    highlighting: &Highlighting,
) -> Arc<dyn Preprocess> {
    rerunner(highlighting, None)
}

/// What gives files to the preprocessor `lessopen` names while few
/// pages, opening what it makes as plain text, with no `LESSCLOSE`.
#[cfg(test)]
pub(crate) fn rerunner_for(lessopen: &str) -> Arc<dyn Preprocess> {
    let preprocessor =
        Preprocessor::from_env(Some(OsStr::new(lessopen)), None, false);
    Arc::new(Rerun {
        lessopen: Some(Arc::new(Lessopen {
            preprocessor: preprocessor.unwrap().expect("a preprocessor"),
            made: Mutex::default(),
        })),
        highlighting: Highlighting::plain(),
    })
}

/// Makes files' text anew while few pages, on the runtime's workers.
struct Rerun {
    /// The preprocessor, when it runs.
    lessopen: Option<Arc<Lessopen>>,
    highlighting: Highlighting,
}

impl Preprocess for Rerun {
    /// A compressed file is unpacked from its start (as it is now; text
    /// kept by `spool`); the file itself goes to the preprocessor when few
    /// shows what it holds only as binary (a tarball), decided from its
    /// first bytes before anything reads on. Any other file few shows as
    /// plain text, or a directory, goes to the preprocessor; any other
    /// shows as few shows it.
    fn remake(
        &self,
        given: &Path,
        stopper: &Stopper,
        spool: &Spooling<'_>,
        runs_lessopen: &dyn Fn(),
    ) -> Option<Remake> {
        // Before anything is read: a change in between is seen at the next
        // look.
        let stamp = FileOrigin::new(given.to_owned()).stamp();
        // On a worker: a book is opened whole here, to tell one it can't
        // read.
        let opened = open_file_at_once(given.to_owned(), &self.highlighting);
        let original = Original::File(given.to_owned());
        if let Some(kind) = opened.as_ref().ok().and_then(Opened::packed) {
            return self.unpack(
                &original,
                kind,
                stamp,
                stopper,
                spool,
                runs_lessopen,
            );
        }
        let through = match &opened {
            Ok(opened) => opened.is_plain(),
            Err(_) => is_directory(given) || is_book_file(given),
        };
        let mut failure = None;
        let made = match &self.lessopen {
            Some(lessopen) if through => {
                match self.run(lessopen, &original, stopper, spool) {
                    Some(Ok(made)) => made,
                    Some(Err(reason)) => {
                        failure = Some(reason);
                        None
                    }
                    None => return None,
                }
            }
            _ => None,
        };
        let shown = made.map_or(opened, Ok).map(view_of);
        Some(Remake {
            stamp: Some(stamp),
            shown,
            failure,
            // Given to the preprocessor only where one runs.
            by: self.lessopen.as_ref().map(|_| GivenTo::Lessopen),
        })
    }
}

impl Rerun {
    /// What the preprocessor makes of `original` (`None` when it made
    /// nothing), or why it couldn't run, as said; `None` once `stopper`
    /// stopped it.
    fn run(
        &self,
        lessopen: &Lessopen,
        original: &Original,
        stopper: &Stopper,
        spool: &Spooling<'_>,
    ) -> Option<Result<Option<Opened>, String>> {
        let made = match lessopen.run(original, true, stopper) {
            Ran::Made(made, run) => {
                lessopen.open(made, run, original, &self.highlighting, spool)
            }
            Ran::Failed(reason) => Err(reason),
            Ran::Stopped => return None,
        };
        Some(made.map_err(|reason| cant_run(original, &reason)))
    }

    /// The compressed file `original`, compressed as `kind` (`stamp` what it
    /// was before it was read): what it holds, unpacked from its start; or,
    /// while its first bytes say it is a tarball and the preprocessor runs,
    /// what the preprocessor makes of it, `runs_lessopen` told first.
    fn unpack(
        &self,
        original: &Original,
        kind: Compression,
        stamp: Result<Stamp, LookError>,
        stopper: &Stopper,
        spool: &Spooling<'_>,
        runs_lessopen: &dyn Fn(),
    ) -> Option<Remake> {
        let Original::File(path) = original else {
            unreachable!("a compressed file is a file");
        };
        let remake = |shown, failure, by| {
            Some(Remake {
                stamp: Some(stamp.clone()),
                shown,
                failure,
                by: Some(by),
            })
        };
        let head = match file_head(path, kind) {
            Ok(head) => head,
            Err(reason) => {
                return remake(Err(reason), None, GivenTo::Unpacking);
            }
        };
        let name = path.display().to_string();
        let hint = inner_name(path);
        let lessopen = (self.lessopen.as_ref()).filter(|_| {
            head.holds_binary(&name, Some(&hint), &self.highlighting)
        });
        let mut failure = None;
        if let Some(lessopen) = lessopen {
            runs_lessopen();
            match self.run(lessopen, original, stopper, spool)? {
                Ok(Some(made)) => {
                    return remake(
                        Ok(view_of(made)),
                        None,
                        GivenTo::Lessopen,
                    );
                }
                // It made nothing: what it holds shows.
                Ok(None) => {}
                Err(reason) => failure = Some(reason),
            }
        }
        let by = if lessopen.is_some() {
            GivenTo::Lessopen
        } else {
            GivenTo::Unpacking
        };
        let shown =
            open_unpacked(path, head, &self.highlighting, spool).map(view_of);
        remake(shown, failure, by)
    }
}

/// The view of `opened`.
fn view_of(opened: Opened) -> FileView {
    let mut views = views(vec![opened]);
    views.pop().expect("one view of one input")
}

/// `Can't run LESSOPEN for NAME: REASON`.
fn cant_run(original: &Original, reason: &str) -> String {
    let called = match original {
        Original::File(path) => path.display().to_string(),
        Original::StandardInput => "standard input".to_owned(),
    };
    format!("Can't run LESSOPEN for {called}: {reason}")
}

/// What the status line calls `original`: its path as given, or `stdin`.
fn name_of(original: &Original) -> String {
    match original {
        Original::File(path) => path.display().to_string(),
        Original::StandardInput => STDIN.to_owned(),
    }
}

/// The preprocessor's `text` for `original`, kept by `spool` as it arrives
/// and shown as standard input (or a pipe named on the command line) is.
/// Closing `run` stops that spooler; once `run` is closed (few quits),
/// nothing is kept.
fn spooled(
    text: PipedOutput,
    run: Option<&MadeRun>,
    original: &Original,
    highlighting: &Highlighting,
    spool: &Spooling<'_>,
) -> Result<Opened, String> {
    let start = || spool(Spool::new(), Box::new(text));
    let spool = match run {
        Some(run) => run.spool_with(start),
        None => start().map(Some),
    };
    let spool = spool
        .map_err(|e| io_reason(&e))?
        .ok_or_else(|| "few is done with it".to_owned())?;
    let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
    let name = name_of(original);
    let (doc, stream) = match original {
        Original::File(_) => open_pipe(&name, spool, highlighting)?,
        Original::StandardInput => {
            open_stdin(StdinBytes::Arriving(spool), highlighting)?
        }
    };
    Ok(Opened {
        from: Source::Stream {
            name,
            stream: Box::new(stream),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    })
}

/// An empty text in place of `original`.
fn empty(original: &Original) -> Opened {
    let store: Arc<dyn ByteStore> = Arc::new(MemStore::new(Vec::new()));
    let doc = Arc::new(StreamDocument::new(Arc::clone(&store), PlainStyler));
    let stream = Stream::new(None, None, None, None);
    let stream = match original {
        Original::File(_) => stream.named(),
        Original::StandardInput => stream,
    };
    Opened {
        from: Source::Stream {
            name: name_of(original),
            stream: Box::new(stream),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    }
}
