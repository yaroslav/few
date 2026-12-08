//! Files that open beside the viewer: a PDF lists its pages before it shows
//! any, and an HTML page is read and lowered whole, which takes longer the
//! larger it is, so the first frame waits a moment for it at most. One that
//! takes longer shows a blank text area, its status row saying it is opening,
//! and comes in when it opened, as a picture that arrived does; one read anew
//! keeps the old view until then.

use std::fmt;
use std::sync::Arc;

use super::article::Article;
use super::reload::{OnDisk, ReloadCause, Stamp, past_the_end};
use super::stream::Reopened;
use super::{App, Command, Stream};
use crate::ui::MessageKind;
use few_doc::Anchor;
use few_opts::StartCmd;

/// A document opening beside the viewer.
pub trait Opening: Send + Sync {
    /// What it is called while it opens (`PDF`, `HTML`): the status row says
    /// `PDF · opening…`.
    fn called(&self) -> &'static str;

    /// Whether it is done, opened or not.
    fn is_done(&self) -> bool;

    /// Whether it opens a web page (as its preview). False by default.
    fn is_page(&self) -> bool {
        false
    }

    /// Calls `done` once it is done, opened or not: at once when it is.
    fn when_done(&self, done: Box<dyn FnOnce() + Send>);
}

/// An opening the runtime tells the app the end of (see
/// [`Command::AwaitOpening`]).
#[derive(Clone)]
pub struct Awaited(pub Arc<dyn Opening>);

impl fmt::Debug for Awaited {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Awaited")
    }
}

impl Awaited {
    /// Calls `done` once the opening is done (at once when it is).
    pub fn when_done(&self, done: impl FnOnce() + Send + 'static) {
        self.0.when_done(Box::new(done));
    }
}

/// What a file read anew is waiting for while it opens beside the viewer:
/// what it was before its bytes were taken, and what asked for the reload.
#[derive(Clone, Copy, Debug)]
pub(super) struct Reopening {
    pub(super) stamp: Stamp,
    pub(super) cause: ReloadCause,
}

/// What a key that needs a document open says while it opens as `called`
/// (`PDF`, `HTML`).
fn still_opening(called: &str) -> String {
    match called {
        "HTML" => "The page is still opening".to_owned(),
        called => format!("The {called} is still opening"),
    }
}

impl App {
    /// Whether the current file is still opening beside the viewer; if so, a
    /// key that needs it open (`m`, `v`) is told so when `say`.
    pub(super) fn still_opening(&mut self, say: bool) -> bool {
        let Some(called) =
            self.file().opening.as_ref().map(|opening| opening.called())
        else {
            return false;
        };
        if say {
            self.notice(still_opening(called));
        }
        true
    }

    /// The current file, shown for the first time, shows from where its main
    /// content starts when it marks that (a page's `<main>`), as a jump there
    /// does: the last screen of a page too short to show it on top.
    pub(super) fn open_at_main_content(&mut self) {
        let start = (self.file().rendered.as_ref())
            .and_then(|rendered| rendered.start_block());
        if let Some(start) = start {
            self.with_view(|v, p| v.goto(p, Anchor::start(start)));
        }
    }

    /// What the current file says the first time it shows, why it shows as it
    /// does (a page too large to show as a page, shown as its source): said
    /// once, over a notice (that it was reloaded) but never over an error.
    pub(super) fn say_what_it_says(&mut self) {
        if self.file().said.is_none() {
            return;
        }
        let said = self.file_mut().said.take();
        let error = (self.message.as_ref())
            .is_some_and(|m| m.kind == MessageKind::Error);
        if let (Some(said), false) = (said, error) {
            self.notice(said);
        }
    }

    /// Every file still opening beside the viewer, not awaited yet, is: the
    /// runtime tells when each is done.
    pub(super) fn await_openings(&mut self, out: &mut Vec<Command>) {
        for (file, fv) in self.files.iter_mut().enumerate() {
            if fv.awaited {
                continue;
            }
            if let Some(opening) = &fv.opening {
                fv.awaited = true;
                out.push(Command::AwaitOpening {
                    file,
                    opening: Awaited(Arc::clone(opening)),
                });
            }
        }
    }

    /// What `file` was opening as is done: a file read anew takes it in (when
    /// shown; else when it next shows), one shown while it opened shows it
    /// from its top, as a picture that arrived does, or says in its place why
    /// it can't be read.
    pub(super) fn on_opened(&mut self, file: usize, out: &mut Vec<Command>) {
        self.article_found(file, out);
        let Some(fv) = self.files.get_mut(file) else {
            return;
        };
        if fv.reopening.is_some() {
            if file == self.current {
                self.finish_reopening(out);
            }
            return;
        }
        if fv.opening.is_none() {
            return;
        }
        // Standard input read in place: as a picture that came.
        if let Some(picture) =
            fv.stream.as_mut().and_then(Stream::take_arriving_picture)
        {
            fv.opening = None;
            self.open_arrived_picture(file, &*picture, None, out);
            self.after_opening(file, out);
            return;
        }
        let Some(opened) =
            fv.on_disk.as_ref().and_then(|d| d.origin().opened())
        else {
            return;
        };
        match opened {
            Ok(doc) => {
                fv.opening = None;
                if let Some(on_disk) = fv.on_disk.as_mut() {
                    on_disk.opened_beside();
                }
                let reopened = Reopened {
                    doc,
                    second_look: false,
                };
                self.open_arrived_as(file, reopened, out);
                let fv = &mut self.files[file];
                let origin = fv.on_disk.as_ref().map(OnDisk::origin);
                fv.other = origin.and_then(|origin| origin.other_view());
                fv.said = origin.and_then(|origin| origin.said());
                fv.article = origin
                    .and_then(|origin| origin.article())
                    .map(Article::Unfound);
                // Shown from where the view beside it was, else from its main
                // content.
                let mapped = fv.mapped_to.take();
                if file == self.current {
                    match mapped {
                        Some(byte) => self.show_source_byte(byte),
                        None => {
                            self.open_at_main_content();
                            self.open_as_the_article(out);
                        }
                    }
                }
                self.after_opening(file, out);
            }
            // Named by what it was opening as.
            Err(reason) => self.opening_unreadable(file, reason, out),
        }
    }

    /// `file` opened: shown, it shows its text where the terminal draws no
    /// pictures, and the startup commands that waited for it run (one not
    /// shown runs them when it next shows).
    fn after_opening(&mut self, file: usize, out: &mut Vec<Command>) {
        self.dirty = true;
        if file != self.current {
            return;
        }
        self.redraw = true;
        if self.start_waits == Some(file) {
            self.start_commands(out);
        } else {
            self.prefer_text_without_graphics(out);
        }
    }

    /// What `file` was opening as can't be read: it says why in its place.
    /// Given to the `LESSOPEN` preprocessor where one runs (now when shown,
    /// else when it next shows), whose text the startup commands that waited
    /// for it then run in; otherwise said, the startup commands with it as
    /// not run.
    pub(super) fn opening_unreadable(
        &mut self,
        file: usize,
        reason: String,
        out: &mut Vec<Command>,
    ) {
        let current = file == self.current;
        let fv = &mut self.files[file];
        let called =
            fv.opening.take().map_or("PDF", |opening| opening.called());
        fv.opening_failed = Some((called, reason.clone()));
        self.dirty = true;
        if let Some(given) = fv.given_if_unreadable.take() {
            fv.given = Some(given);
            if current {
                self.check_given(out);
            }
            return;
        }
        let name = fv.name.clone();
        let not_run = self.not_run(file);
        if current {
            self.error(format!("Can't show {name}: {reason}{not_run}"));
        }
    }

    /// The startup commands that waited for `file`, said as not run (` (+G
    /// not run)`), and dropped; nothing when none did.
    fn not_run(&mut self, file: usize) -> String {
        if self.start_waits != Some(file) {
            return String::new();
        }
        self.start_waits = None;
        let commands: Vec<String> = std::mem::take(&mut self.opts.start)
            .into_iter()
            .map(|command| match command {
                StartCmd::Line(n) => format!("+{n}"),
                StartCmd::Search(pattern) => format!("+/{pattern}"),
                StartCmd::End => "+G".to_owned(),
                StartCmd::Follow => "+F".to_owned(),
            })
            .collect();
        if commands.is_empty() {
            return String::new();
        }
        format!(" ({} not run)", commands.join(", "))
    }

    /// The current file read anew beside the viewer is done: taken in as a
    /// reload is, and said as its cause says; the old view stays when it
    /// can't be read, or when the file changed again meanwhile (the next look
    /// reads it; one still opening has no old view to keep).
    pub(super) fn finish_reopening(&mut self, out: &mut Vec<Command>) {
        let Some(Reopening { stamp, cause }) =
            self.file_mut().reopening.take()
        else {
            return;
        };
        let Some(origin) =
            (self.file().on_disk.as_ref()).map(|d| Arc::clone(d.origin()))
        else {
            return;
        };
        match origin.opened() {
            // A later reading, still under way.
            None => {
                self.file_mut().reopening = Some(Reopening { stamp, cause })
            }
            // Never shown: what it opened as first was overtaken by this.
            Some(Err(reason)) if self.file().opening.is_some() => {
                let current = self.current;
                self.opening_unreadable(current, reason, out);
            }
            Some(Err(reason)) => self.said_reload_failure(&reason, cause),
            Some(Ok(doc)) => {
                if self.still_being_written(&*origin, stamp) {
                    return;
                }
                let dropped = self.take_in_opened(stamp, doc, &*origin, out);
                let past = past_the_end(&dropped);
                self.notice(match cause {
                    ReloadCause::Check => {
                        format!("The file changed on disk, reloaded{past}")
                    }
                    ReloadCause::Asked => format!("Reloaded{past}"),
                });
                self.dirty = true;
            }
        }
    }
}
