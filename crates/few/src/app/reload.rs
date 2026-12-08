//! Reloading a file that changed on disk: noticed before the next key or
//! wheel event is handled, or asked for with `r` / `R`. Follow mode keeps
//! its own polling but looks at the file with the same check, which tells
//! lines added at the end (taken in quietly) from any other change (read
//! anew), and takes changes in with the same bookkeeping, so marks follow
//! one rule across every reload.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use few_doc::{Anchor, BlockId, Document, Refresh, Viewport};
use few_format::TextEncoding;

use super::article::Article;
use super::estimate::LineEstimate;
use super::marks::Lines;
use super::opening::{Awaited, Opening, Reopening};
use super::spots::InPart;
use super::stream::{Reopened, moved, moved_match};
use super::views::OtherView;
use super::{App, Command};

/// What a file is on disk at one moment; while it stays the same, few
/// takes the file to be unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// Its size in bytes.
    pub len: u64,
    /// When it was last written, where the system tells.
    pub modified: Option<SystemTime>,
    /// Which file the name leads to (device, inode), where the system
    /// tells: an editor that saves by renaming a new file over the old one
    /// changes it.
    pub identity: Option<(u64, u64)>,
}

/// Why a file's name led to nothing few could look at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookError {
    /// Nothing has the name, perhaps only for a moment: an editor saving
    /// by renaming a new file over the old one.
    Missing(String),
    /// Anything else.
    Other(String),
}

impl LookError {
    /// Why, in the system's words (`No such file or directory`).
    #[must_use]
    pub fn reason(&self) -> &str {
        match self {
            LookError::Missing(reason) | LookError::Other(reason) => reason,
        }
    }
}

/// Where an open file comes from, so it can be looked at and opened again.
pub trait Origin: Send + Sync {
    /// What the file is now, or why its name leads nowhere readable.
    fn stamp(&self) -> Result<Stamp, LookError>;
    /// The file opened again as it is now, or why it can't be.
    fn open(&self) -> Result<Arc<dyn Document>, String>;
    /// The language the file was last opened highlighted as, or `None`
    /// when it is shown as plain text. The default is plain text.
    fn language(&self) -> Option<String> {
        None
    }
    /// What the file was last opened as when its text brings its own looks
    /// (`ANSI colours`, `man page`), as the info box names it; `None` for
    /// any other text. The default is none.
    fn format(&self) -> Option<&'static str> {
        None
    }
    /// What the file's text was encoded in when it was last opened, when it
    /// is text (not a picture, a book or a page, which read their bytes
    /// themselves). The default is none.
    fn encoding(&self) -> Option<TextEncoding> {
        None
    }
    /// What the file's text is encoded in as its first bytes tell it now,
    /// when they tell it (not named on the command line); `None` (the
    /// default) for a file whose encoding they don't tell.
    fn encoding_told_now(&self) -> Option<TextEncoding> {
        None
    }
    /// The path the file is opened by, as given: an editor opens it too,
    /// and references to files in its text are looked for beside it.
    /// `None` (the default) for text that has none.
    fn path(&self) -> Option<&Path> {
        None
    }
    /// The file's other view as it was last opened, when it has one (an
    /// SVG preview's source, a table's text, or the preview beside either
    /// source): what the two are called, where a switch shows the other
    /// from, and how to open it. The default is none.
    fn other_view(&self) -> Option<OtherView> {
        None
    }
    /// The opening under way of what its last [`open`](Origin::open) handed
    /// out a stand-in for (a PDF, its pages listed beside the viewer); `None`
    /// (the default) when nothing is opening, or what opened was taken in.
    fn opening(&self) -> Option<Arc<dyn Opening>> {
        None
    }
    /// What the opening under way came to, once it is done: the document the
    /// file opened as, or why it can't be read; taken once. `None` (the
    /// default) while it is under way, or when nothing is.
    fn opened(&self) -> Option<Result<Arc<dyn Document>, String>> {
        None
    }
    /// What the view of what the file last opened as says the first time it
    /// shows: why it shows as it does (a page too large to show as a page,
    /// shown as its source); taken once. None by default.
    fn said(&self) -> Option<&'static str> {
        None
    }

    /// Where the article of the page it shows comes from, found anew each
    /// time it is opened, when it shows a web page's preview; `None` (the
    /// default) for anything else. Its [`open`](Origin::open) says why when
    /// no article can be shown.
    fn article(&self) -> Option<Arc<dyn Origin>> {
        None
    }

    /// The markdown file whose text it shows, when it shows a markdown file's
    /// source as the file holds it: where that source's headings are read
    /// from. `None` (the default) for anything else.
    fn markdown_text(&self) -> Option<&Path> {
        None
    }
}

/// Where an open file comes from, and what few knows about it on disk.
pub(super) struct OnDisk {
    origin: Arc<dyn Origin>,
    /// What the file was when the text shown was read: at opening, by a
    /// reload, or by follow mode.
    taken: Result<Stamp, LookError>,
    /// The name led nowhere at the last input; an editor may be saving, so
    /// it is looked at again before that is an error.
    missing: bool,
    /// The last failure said, so the same one is not said on every key.
    said: Option<String>,
    /// What the text it opened as is encoded in, as `origin` says it: read
    /// once it opened (each frame asks).
    encoding: Option<TextEncoding>,
}

impl OnDisk {
    /// A file `origin` can open again, which was `stamp` when its text was
    /// read.
    #[must_use]
    pub(super) fn new(
        origin: Arc<dyn Origin>,
        stamp: Result<Stamp, LookError>,
    ) -> OnDisk {
        OnDisk {
            encoding: origin.encoding(),
            origin,
            taken: stamp,
            missing: false,
            said: None,
        }
    }

    /// The language the file is highlighted as, if it is.
    pub(super) fn language(&self) -> Option<String> {
        self.origin.language()
    }

    /// What its looks are, when its text brings its own.
    pub(super) fn format(&self) -> Option<&'static str> {
        self.origin.format()
    }

    /// What its text is encoded in, when it is text.
    pub(super) fn encoding(&self) -> Option<TextEncoding> {
        self.encoding
    }

    /// What it opened beside the viewer is open: what that is encoded in is
    /// read again.
    pub(super) fn opened_beside(&mut self) {
        self.encoding = self.origin.encoding();
    }

    /// The path it is opened by, when it has one.
    pub(super) fn path(&self) -> Option<&Path> {
        self.origin.path()
    }

    /// What the file is on disk now.
    pub(super) fn look(&self) -> Result<Stamp, LookError> {
        self.origin.stamp()
    }

    /// Whether `look` asks for a reload: not when it is what was taken, nor
    /// the first time the name leads nowhere (an editor may be saving by
    /// renaming a new file over it; the next input looks again).
    pub(super) fn asks_reload(
        &mut self,
        look: &Result<Stamp, LookError>,
    ) -> bool {
        if *look == self.taken {
            self.missing = false;
            return false;
        }
        let gone = matches!(look, Err(LookError::Missing(_)));
        if gone && self.taken.is_ok() && !self.missing {
            self.missing = true;
            return false;
        }
        true
    }

    /// Whether `look` is what the file was when its text was taken.
    pub(super) fn holds(&self, look: &Result<Stamp, LookError>) -> bool {
        *look == self.taken
    }

    /// Where the file comes from.
    pub(super) fn origin(&self) -> &Arc<dyn Origin> {
        &self.origin
    }

    /// The origin, to open the file again; a missing name is looked at
    /// afresh after this attempt.
    fn reopen_origin(&mut self) -> Arc<dyn Origin> {
        self.missing = false;
        self.origin.clone()
    }

    /// Whether `now` is the file whose text was taken (written anew, or
    /// not), not another one put under its name: where the system tells
    /// which file a name leads to.
    fn is_same_file(&self, now: &Stamp) -> bool {
        matches!(
            &self.taken,
            Ok(then)
                if then.identity.is_some() && then.identity == now.identity
        )
    }

    /// The file was opened again as `stamp`; no failure is outstanding.
    fn reopened(&mut self, stamp: Stamp) {
        self.taken = Ok(stamp);
        self.said = None;
        self.encoding = self.origin.encoding();
    }

    /// The text took in what the file is now; `look` is what it was just
    /// before it was read (a write in between is taken in by the next look).
    pub(super) fn taken_in(&mut self, look: Result<Stamp, LookError>) {
        self.taken = look;
        self.missing = false;
        self.said = None;
    }

    /// Whether `reason` is said: always when asked for, else only when it
    /// differs from the last one.
    pub(super) fn should_say(
        &mut self,
        reason: &str,
        cause: ReloadCause,
    ) -> bool {
        let repeated = self.said.as_deref() == Some(reason);
        if !repeated {
            self.said = Some(reason.to_owned());
        }
        cause == ReloadCause::Asked || !repeated
    }
}

/// What started a reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReloadCause {
    /// The look before a key or the wheel found the file changed.
    Check,
    /// `r` / `R` asked for it.
    Asked,
}

/// How a file's text changed, as far as a reload knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    /// Only more text at its end.
    Appended,
    /// The same bytes read again from their start (a compressed file shown
    /// again after few let go of what it unpacked): every place in them
    /// stays where it was.
    Same,
    /// Anything: a shorter file, or one read again from its start.
    Any,
}

/// What a look at the current file found, against the text shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// Nothing the text shown lacks.
    Nothing,
    /// Only bytes added at its end, which the document took in.
    Appended,
    /// Only bytes added at its end, and the text, opened while shorter than a
    /// look at its start reads and that long now, is told to be in another
    /// encoding than it shows in.
    Retold,
    /// A change before the old end that the document read itself (the
    /// file is shorter, or was written anew and is longer): its text is the
    /// file's now, and what was known of the old one goes.
    ReadAnew(Refresh),
    /// A change the document can't take in (another file under the name,
    /// one written anew at the same size): the file is opened again.
    Reopen,
}

/// What a reload's notice adds about the marks it dropped:
/// `; mark a was past the end`, `; marks a, b were past the end`.
#[must_use]
pub(super) fn past_the_end(dropped: &[char]) -> String {
    match dropped {
        [] => String::new(),
        [one] => format!("; mark {one} was past the end"),
        many => {
            let names: Vec<String> =
                many.iter().map(char::to_string).collect();
            format!("; marks {} were past the end", names.join(", "))
        }
    }
}

impl App {
    /// Before a key or the wheel is handled: a current file that is no
    /// longer what it was when its text was taken in is looked at. Lines
    /// added at the end are taken in quietly, keeping the place, the marks,
    /// the search and the line count so far; any other change reads the
    /// file anew and says so. While following, follow mode's own polling
    /// watches the file.
    pub(super) fn check_file(&mut self, out: &mut Vec<Command>) {
        if self.follow.is_on() {
            return;
        }
        if self.file().given.is_some() {
            self.check_given(out);
            return;
        }
        let Some(on_disk) = &mut self.file_mut().on_disk else {
            return;
        };
        let look = on_disk.look();
        if !on_disk.asks_reload(&look) {
            return;
        }
        let dropped = if look.is_err() {
            // Says why it can't be read.
            self.take_in(look, ReloadCause::Check, out)
        } else {
            match self.look_at_the_file(Some(&look)) {
                Found::Nothing => None,
                Found::Appended => {
                    self.reloaded(Change::Appended, out);
                    None
                }
                Found::Retold => {
                    self.retold(out);
                    None
                }
                Found::ReadAnew(_) => {
                    // The glide's rows and anchor belong to the text as it
                    // was.
                    self.finish_scroll();
                    Some(self.taken_anew(out))
                }
                Found::Reopen => self.take_in(look, ReloadCause::Check, out),
            }
        };
        if let Some(dropped) = dropped {
            let past = past_the_end(&dropped);
            self.notice(format!("The file changed on disk, reloaded{past}"));
            self.reloaded_by_key = Some(dropped);
        }
    }

    /// The one look that tells lines added at the end of the current file
    /// from any other change, for follow mode's polls and the look before a
    /// key. `look` is what the file is by its name now; without one, or
    /// while the name leads nowhere, the open file is all there is to go
    /// by. It is an append only when it is the same file (its identity,
    /// where the system tells), longer, and the bytes just before its old
    /// end are still what they were (the document compares its last few KiB
    /// as it takes the growth in); whatever the document took in is
    /// recorded as taken. A file shown two ways is opened again on any
    /// other change while its name leads to a file: what it is decides
    /// whether it still has two.
    pub(super) fn look_at_the_file(
        &mut self,
        look: Option<&Result<Stamp, LookError>>,
    ) -> Found {
        let fv = &self.files[self.current];
        let now = look.and_then(|l| l.as_ref().ok());
        if let (Some(on_disk), Some(now)) = (&fv.on_disk, now) {
            match &on_disk.taken {
                Ok(then) if then == now => return Found::Nothing,
                Ok(then)
                    if then.identity == now.identity
                        && then.len != now.len => {}
                // Another file, one changed at the same size, or one that
                // could not be looked at when it was read.
                _ => return Found::Reopen,
            }
        }
        let before = fv.doc.len_bytes();
        let found = match fv.doc.refresh() {
            Refresh::Grew if fv.tells_another_encoding(before) => {
                Found::Retold
            }
            Refresh::Grew => Found::Appended,
            // What the name shows now came in with an earlier read.
            Refresh::Unchanged
                if now.is_none_or(|now| now.len == fv.doc.len_bytes()) =>
            {
                Found::Nothing
            }
            Refresh::Unchanged => return Found::Reopen,
            // A file shown two ways (an SVG and its source) may be something
            // else now: it is opened again, as what it is. Lines added keep
            // it what it was, its kind being told by its start. A book is
            // held as it was read, so it is opened again too. Without a
            // name to open it by (gone, while following), the open file,
            // which took the change in, is all there is to show.
            Refresh::Shrank | Refresh::Rewritten
                if (fv.other.is_some() || fv.book.is_some())
                    && now.is_some() =>
            {
                return Found::Reopen;
            }
            change @ (Refresh::Shrank | Refresh::Rewritten) => {
                Found::ReadAnew(change)
            }
        };
        if let (Some(look), Some(on_disk)) =
            (look, self.file_mut().on_disk.as_mut())
            && (found != Found::Nothing || look.is_ok())
        {
            on_disk.taken_in(look.clone());
        }
        found
    }

    /// The current file's text grew, and its start, long enough now to tell,
    /// says it is in another encoding than it showed in: it is opened again
    /// in that encoding, its place, its marks and the last match carried
    /// through its bytes. Should it fail to open, the bytes added are taken
    /// in as they are.
    pub(super) fn retold(&mut self, out: &mut Vec<Command>) {
        let Some(on_disk) = self.file_mut().on_disk.as_mut() else {
            return;
        };
        let origin = on_disk.reopen_origin();
        match origin.open() {
            Ok(doc) => {
                let reopened = Reopened {
                    doc,
                    second_look: true,
                };
                self.open_arrived_as(self.current, reopened, out);
                if let Some(on_disk) = self.file_mut().on_disk.as_mut() {
                    on_disk.opened_beside();
                }
            }
            Err(_) => _ = self.reloaded(Change::Appended, out),
        }
    }

    /// `r` / `R`: reloads even when nothing changed, unless this very key's
    /// check just did.
    pub(super) fn reload_now(&mut self, out: &mut Vec<Command>) {
        if self.reload_given(out) {
            return;
        }
        let dropped = match self.reloaded_by_key.take() {
            Some(dropped) => Some(dropped),
            None => {
                let Some(on_disk) = &self.file().on_disk else {
                    let fv = self.file();
                    let name = fv.stream.as_ref().map(|s| s.called(&fv.name));
                    let name = name.unwrap_or_else(|| fv.name.clone());
                    self.error(format!("Can't reload {name}"));
                    return;
                };
                let look = on_disk.look();
                self.take_in(look, ReloadCause::Asked, out)
            }
        };
        if let Some(dropped) = dropped {
            self.notice(format!("Reloaded{}", past_the_end(&dropped)));
        }
    }

    /// Opens the current file again (`look` is what it is now) and takes
    /// its text in; returns the names of the marks that were past its end.
    /// `None` when the old view stays: a failure is said (once on a key's
    /// check, every time when asked for), and a file that changed again
    /// while it was being opened is still being written, so the next input
    /// looks again (see [`App::still_being_written`]).
    pub(super) fn take_in(
        &mut self,
        look: Result<Stamp, LookError>,
        cause: ReloadCause,
        out: &mut Vec<Command>,
    ) -> Option<Vec<char>> {
        // Already being read beside the viewer, as it is now: that reading is
        // taken in once done (it may have ended while another file showed),
        // and waited for until then.
        if let (Some(pending), Ok(now)) = (&self.file().reopening, &look)
            && pending.stamp == *now
        {
            self.finish_reopening(out);
            return None;
        }
        let origin = self.file_mut().on_disk.as_mut()?.reopen_origin();
        let opened = look
            .map_err(|e| e.reason().to_owned())
            .and_then(|stamp| origin.open().map(|doc| (stamp, doc)));
        let (stamp, doc) = match opened {
            Ok(opened) => opened,
            Err(reason) => {
                self.file_mut().reopening = None;
                if self.file().opening.is_some() {
                    // Never shown: what it opened as first was overtaken.
                    self.opening_unreadable(self.current, reason, out);
                } else {
                    self.said_reload_failure(&reason, cause);
                }
                return None;
            }
        };
        if self.still_being_written(&*origin, stamp) {
            return None;
        }
        if let Some(opening) = origin.opening() {
            // Read beside the viewer: the old view stays until it is open.
            self.file_mut().reopening = Some(Reopening { stamp, cause });
            out.push(Command::AwaitOpening {
                file: self.current,
                opening: Awaited(opening),
            });
            return None;
        }
        self.file_mut().reopening = None;
        Some(self.take_in_opened(stamp, doc, &*origin, out))
    }

    /// Whether the current file, read when it was `stamp`, has changed
    /// again since, so its old view stays: it is still being written, and
    /// the next input looks again. A file still opening has no old view to
    /// keep: it shows what its newest reading came to.
    pub(super) fn still_being_written(
        &self,
        origin: &dyn Origin,
        stamp: Stamp,
    ) -> bool {
        self.file().opening.is_none() && origin.stamp() != Ok(stamp)
    }

    /// Takes in `doc`, the current file opened again from `origin` when it
    /// was `stamp`: returns the names of the marks that were past its end.
    pub(super) fn take_in_opened(
        &mut self,
        stamp: Stamp,
        doc: Arc<dyn Document>,
        origin: &dyn Origin,
        out: &mut Vec<Command>,
    ) -> Vec<char> {
        let mut same = false;
        if let Some(on_disk) = self.file_mut().on_disk.as_mut() {
            same = on_disk.is_same_file(&stamp);
            on_disk.reopened(stamp);
        }
        // The glide's rows and anchor belong to the text as it was.
        self.finish_scroll();
        let fv = self.file_mut();
        // A preview's places are where its blocks came from in its source; a
        // book's, where in it they are: its pages carried as they are read
        // anew, its text's line here.
        let mapped = fv.rendered.clone().filter(|_| fv.book.is_none());
        let top = fv.viewport.top();
        let place = (fv.book.as_ref())
            .filter(|_| fv.paged.is_none())
            .map(|book| (book.place_of(top), top));
        fv.read_anew(doc);
        if let Some(old) = mapped {
            fv.carry_through_the_source(&*old);
        }
        fv.said = origin.said();
        // The article of the page as it was is not the article of the page as
        // it is: found anew when asked for. The full page beside an article
        // is looked at when it shows.
        if !fv.is_article {
            fv.article = origin.article().map(Article::Unfound);
        }
        fv.opening = None;
        fv.opening_failed = None;
        // The same file written anew, a table still, shows from the column
        // it did (while it has it); another file under the name, from its
        // first.
        fv.table_anew(same);
        // What the file is now says whether it has another view.
        fv.reopened(origin.other_view());
        let dropped = self.taken_anew(out);
        if let Some((place, top)) = place
            && !self.follow.is_on()
            && self.file().book.is_some()
        {
            self.land_in_book(InPart::Place(place, top));
        }
        // A PDF whose first opening this reading overtook: the startup
        // commands that waited for it run in it.
        if self.start_waits == Some(self.current) {
            self.start_commands(out);
        }
        dropped
    }

    /// The current file's text is the file as it is now, read from its
    /// start: everything known about the old text goes, and the view keeps
    /// its place (shows the end while following). Returns the names of the
    /// marks that were past its end.
    pub(super) fn taken_anew(&mut self, out: &mut Vec<Command>) -> Vec<char> {
        // Matches show again once a search runs in the new text.
        self.search.clear_highlight();
        let dropped = self.reloaded(Change::Any, out);
        if self.follow.is_on() {
            self.show_the_end();
        } else {
            self.keep_reading_position();
        }
        dropped
    }

    /// `Can't reload NAME: REASON`, unless a key's check said just that
    /// already.
    pub(super) fn said_reload_failure(
        &mut self,
        reason: &str,
        cause: ReloadCause,
    ) {
        let Some(on_disk) = self.file_mut().on_disk.as_mut() else {
            return;
        };
        if on_disk.should_say(reason, cause) {
            let name = self.file().name.clone();
            self.error(format!("Can't reload {name}: {reason}"));
        }
    }

    /// The current file's text was read again: its lines are counted and
    /// highlighted anew and its layouts made again. Text that only grew
    /// keeps every row before its old end, so a glide may go on through it
    /// (standard input grows while the reader scrolls), and its count goes
    /// on from where it was, as does what was found of its references to
    /// files. On any other change
    /// the caller finished any glide first (its rows belong to the old
    /// text), and the size estimates start over, the marks and the previous
    /// position are checked against the new text, a table's guessed rows
    /// are forgotten, a running search starts again in it, and its
    /// references to files are looked for again (a reload is also how to ask
    /// whether a file came or went); returns the names of the marks that
    /// were past its end.
    pub(super) fn reloaded(
        &mut self,
        change: Change,
        out: &mut Vec<Command>,
    ) -> Vec<char> {
        let file = self.current;
        let fv = self.file_mut();
        // The counter and the highlighter do not restart themselves, and
        // the counter's progress no longer covers the file; stale layouts
        // of a grown last line must go.
        fv.counter = None;
        fv.highlighter = None;
        fv.indexed = None;
        fv.layouts.clear();
        // A markdown source's headings, read from its text, are read again.
        fv.forget_text_headings();
        // Nothing styled ahead of the old text is known to be there.
        self.ahead = None;
        out.push(Command::RestartIndexing { file });
        self.dirty = true;
        if change == Change::Appended {
            // Where cuts move, what the glide holds of the text as it was may
            // be no block's start now, nor the last match's.
            if self.file().moves_cuts() {
                self.finish_scroll();
                let doc = Arc::clone(&self.file().doc);
                let carry = |at| moved(&*doc, at);
                self.search.carry(|m| moved_match(&*doc, m), carry);
                self.file_mut().grown();
            }
            return Vec::new();
        }
        self.redraw = true;
        if change == Change::Same {
            return Vec::new();
        }
        self.search.forget_match();
        self.file_mut().estimate = LineEstimate::default();
        self.file_mut().refs.clear();
        let dropped = self.file_mut().recheck_marks(Lines::ReadAnew);
        if self.file().marks.is_empty() {
            // The mark column goes at once, even half way in.
            self.anim.finish_marks_slide();
        }
        // What a table's rows were guessed from is gone: no guess is left to
        // be found for sure.
        self.file_mut().layouts.forget_guesses();
        self.resume_search(out);
        dropped
    }

    /// After a reload, the top line stays where it is when it is still
    /// inside the file (from the start of the line now holding it); past
    /// the new end, the view shows the end.
    fn keep_reading_position(&mut self) {
        let Some(at) = self.file().still_there(self.file().viewport.top())
        else {
            self.show_the_end();
            return;
        };
        let fv = self.file_mut();
        fv.viewport = Viewport::at(at, fv.viewport.height());
        self.with_view(|v, p| v.goto(p, at));
    }

    /// Shows the end of the current file after its text changed.
    pub(super) fn show_the_end(&mut self) {
        let fv = self.file_mut();
        // The old top may lie past the new end.
        fv.viewport = Viewport::at(
            Anchor::start(fv.doc.first().unwrap_or(BlockId(0))),
            fv.viewport.height(),
        );
        self.with_view(Viewport::to_bottom);
    }

    /// What the current file is on disk now, when it came from one.
    pub(super) fn look(&self) -> Option<Result<Stamp, LookError>> {
        self.file().on_disk.as_ref().map(OnDisk::look)
    }
}
