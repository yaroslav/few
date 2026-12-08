//! Files the `LESSOPEN` preprocessor runs for (few shows them as plain
//! text, or they are directories), given to it while few pages: a file
//! shown after the first when it is first shown (it shows as it is
//! meanwhile), and any such file again when it changes on disk or on `r`
//! (its old text shows meanwhile). A file it gave back as it is is looked
//! at as a file is, so lines added at its end come in quietly; only another
//! change goes to it again. The runtime runs it on a worker; each run has a
//! number, and only the answer of the run awaited is shown, swapped in as a
//! reload that rewrote the file, the reader kept on the same line where the
//! new text is that long. The run that made the text replaced, or an answer
//! dropped, is closed at once (on a worker).
//!
//! A compressed file few unpacks goes the same way, given to few's own
//! unpacking instead (see [`GivenTo`]): one shown after the first is
//! unpacked when first shown, and any is unpacked anew when it changes on
//! disk or on `r`, quietly (it takes milliseconds). Left, what few
//! unpacked of it goes (its spooler, decoder and text), so files flipped
//! through hold nothing; shown again, it is unpacked anew on the line it
//! was left on.

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use few_doc::{Anchor, BlockId, ImageZoom, LineNumber, Viewport};

use super::estimate::LineEstimate;
use super::reload::{
    Change, Found, LookError, OnDisk, ReloadCause, Stamp, past_the_end,
};
use super::stream::{Stream, not_unpacked_yet};
use super::{App, Command, FileView};

/// What the bottom row says while the preprocessor runs.
pub(super) const RUNNING_LESSOPEN: &str = "Running LESSOPEN…";

/// What a file is given to, to make its text anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GivenTo {
    /// The `LESSOPEN` preprocessor (few shows the file as plain text, or
    /// it is a directory, or few shows what a compressed file holds only
    /// as binary: a tarball): its runs are said, and its failures named
    /// after it.
    Lessopen,
    /// few's own unpacking (a compressed file): quiet, as it takes
    /// milliseconds.
    Unpacking,
}

/// A file the `LESSOPEN` preprocessor (or few's own unpacking) runs for,
/// as its view knows it.
pub(super) struct Given {
    /// The file, by its path as given, and what it was when it was last
    /// given to the preprocessor (or opened, before that).
    file: OnDisk,
    /// What it is given to.
    by: GivenTo,
    /// Whether it was given to it: a file shown after the first is, when
    /// first shown.
    ran: bool,
    /// The run asked for whose answer is awaited: what asked for it, and
    /// its number.
    asked: Option<(Asked, u64)>,
    /// The marks a read of the file anew dropped while the preprocessor runs
    /// on the change: said with its answer.
    dropped: Vec<char>,
    /// What it showed when what few unpacked of it was let go of (the
    /// file was left): its first answer since gives it back.
    left: Option<Left>,
}

/// What a compressed file showed as it was left, when few let go of what
/// it unpacked: given back once the same bytes are unpacked again. Its marks
/// and the place before a jump stay in its view meanwhile.
#[derive(Clone, Copy, Debug)]
struct Left {
    /// The line on top.
    line: Option<u64>,
    /// The zoom asked of its picture (or pages), and the columns scrolled
    /// sideways.
    zoom: ImageZoom,
    hscroll: u32,
    /// Its table's first column, and whether its cells wrap.
    table: Option<(usize, bool)>,
}

/// What asked for a run of the preprocessor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// The file is shown, and was never given to it.
    First,
    /// A reload: the look before a key found the file changed, or `r`.
    Reload(ReloadCause),
}

impl Given {
    pub(super) fn new(file: OnDisk, ran: bool, by: GivenTo) -> Given {
        Given {
            file,
            by,
            ran,
            asked: None,
            dropped: Vec::new(),
            left: None,
        }
    }

    /// The file's path, as given.
    pub(super) fn path(&self) -> Option<&Path> {
        self.file.path()
    }
}

/// What the `LESSOPEN` preprocessor made of a file given to it while few
/// pages, ready to show in its view.
pub struct Remake {
    /// What the file was just before it was given to it; `None` when that
    /// is not known (the run could not start).
    pub stamp: Option<Result<Stamp, LookError>>,
    /// A view of what to show: what it made, or the file as it is (it made
    /// nothing, it failed, or few shows the file itself now); or why the
    /// file can't be shown, and the old text stays.
    pub shown: Result<FileView, String>,
    /// What went wrong running it, said as it is
    /// (`Can't run LESSOPEN for NAME: REASON`).
    pub failure: Option<String>,
    /// What the file is given to now, when that was decided (a compressed
    /// file to the preprocessor while it holds a tarball, else to few's
    /// unpacking); `None` leaves it as it was.
    pub by: Option<GivenTo>,
}

impl Remake {
    /// No run: why, and the old text stays.
    #[must_use]
    pub fn failed(reason: String) -> Remake {
        Remake {
            stamp: None,
            shown: Err(reason),
            failure: None,
            by: None,
        }
    }
}

/// A [`Remake`] on its way from a worker to the app, which takes it once.
#[derive(Clone)]
pub struct Remade(Arc<Mutex<Option<Remake>>>);

impl Remade {
    /// `remake`, to hand over.
    #[must_use]
    pub fn new(remake: Remake) -> Remade {
        Remade(Arc::new(Mutex::new(Some(remake))))
    }

    /// The remake, the first time.
    fn take(&self) -> Option<Remake> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

impl fmt::Debug for Remade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Remade")
    }
}

impl PartialEq for Remade {
    fn eq(&self, other: &Remade) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl FileView {
    /// Whether it shows its file as it is: neither text the preprocessor
    /// made nor text that arrives, and read from the file's own path.
    fn shows_the_file_as_it_is(&self) -> bool {
        self.made_from.is_none()
            && self.stream.is_none()
            && self.on_disk.is_some()
    }
}

impl App {
    /// The look before a key (and showing a file) for a file the
    /// preprocessor runs for: one never given to it is now; one it gave
    /// back as it is is looked at as a file is (see
    /// [`App::check_as_it_is`]); one whose text it made is given to it again
    /// once the file changed on disk, as a file is reloaded (a name missing
    /// once is an editor saving; one that can't be looked at is said once).
    /// Nothing while an answer is awaited.
    pub(super) fn check_given(&mut self, out: &mut Vec<Command>) {
        let as_it_is = self.file().shows_the_file_as_it_is();
        let Some(given) = self.file_mut().given.as_mut() else {
            return;
        };
        if given.asked.is_some() {
            return;
        }
        if !given.ran {
            self.ask_preprocessor(Asked::First, out);
            return;
        }
        if as_it_is {
            self.check_as_it_is(out);
            return;
        }
        let look = given.file.look();
        if !given.file.asks_reload(&look) {
            return;
        }
        match look {
            Ok(_) => {
                self.ask_preprocessor(Asked::Reload(ReloadCause::Check), out)
            }
            Err(e) => self.say_given_failure(e.reason(), ReloadCause::Check),
        }
    }

    /// A file the preprocessor gave back as it is, looked at as a file is:
    /// lines added at its end come in quietly, keeping the place, the
    /// search and the count; any other change (written anew, cut short,
    /// another file under the name) goes to the preprocessor, which decides
    /// by what the file is now. A file read anew shows meanwhile.
    fn check_as_it_is(&mut self, out: &mut Vec<Command>) {
        let Some(on_disk) = self.file_mut().on_disk.as_mut() else {
            return;
        };
        let look = on_disk.look();
        if !on_disk.asks_reload(&look) {
            return;
        }
        if look.is_err() {
            // Says why it can't be read, once.
            self.take_in(look, ReloadCause::Check, out);
            return;
        }
        match self.look_at_the_file(Some(&look)) {
            Found::Nothing => {}
            // What a preprocessor makes is told once, as it is made.
            Found::Appended | Found::Retold => {
                _ = self.reloaded(Change::Appended, out)
            }
            Found::ReadAnew(_) => {
                // The text took the new bytes in: what was known of the old
                // one goes now.
                self.finish_scroll();
                let dropped = self.taken_anew(out);
                if let Some(given) = self.file_mut().given.as_mut() {
                    given.dropped = dropped;
                }
                self.ask_preprocessor(Asked::Reload(ReloadCause::Check), out);
            }
            Found::Reopen => {
                self.ask_preprocessor(Asked::Reload(ReloadCause::Check), out)
            }
        }
    }

    /// `r` / `R` for a file the preprocessor runs for: it is given to it
    /// again, unless an answer is awaited already; whether the view is
    /// one.
    pub(super) fn reload_given(&mut self, out: &mut Vec<Command>) -> bool {
        let Some(given) = self.file_mut().given.as_mut() else {
            return false;
        };
        if given.asked.is_some() {
            if self.says_runs() {
                self.notice(RUNNING_LESSOPEN);
            }
            return true;
        }
        let asked = if given.ran {
            Asked::Reload(ReloadCause::Asked)
        } else {
            Asked::First
        };
        match given.file.look() {
            Ok(_) => self.ask_preprocessor(asked, out),
            Err(e) => self.say_given_failure(e.reason(), ReloadCause::Asked),
        }
        true
    }

    /// The current file is left: a run of the preprocessor for it whose
    /// answer is awaited stops (a file never given to it is given when shown
    /// again; one that changed, at the look then), and the marks a read
    /// dropped meanwhile are not named by a later answer.
    pub(super) fn leave_given(&mut self, out: &mut Vec<Command>) {
        let file = self.current;
        self.kept_line = None;
        let Some(given) = self.file_mut().given.as_mut() else {
            return;
        };
        given.dropped.clear();
        if given.asked.take().is_some() {
            out.push(Command::StopPreprocessing { file });
            self.clear_notice(RUNNING_LESSOPEN);
        }
    }

    /// Asks the runtime to give the current file to the preprocessor (or
    /// to few's unpacking), as a run of its own number; its text stays
    /// until the answer.
    fn ask_preprocessor(&mut self, asked: Asked, out: &mut Vec<Command>) {
        let file = self.current;
        self.lessopen_runs += 1;
        let run = self.lessopen_runs;
        if let Some(given) = self.file_mut().given.as_mut() {
            given.asked = Some((asked, run));
            out.push(Command::Preprocess { file, run });
            if self.says_runs() {
                self.notice(RUNNING_LESSOPEN);
            }
        }
    }

    /// Run `run` of `file`'s preprocessing gave it to the `LESSOPEN`
    /// preprocessor (few's unpacking found a tarball): said while it runs,
    /// as its later runs are, while that run is awaited.
    pub(super) fn on_lessopen_runs(&mut self, file: usize, run: u64) {
        let awaited = file == self.current;
        let Some(given) = self.files[file].given.as_mut() else {
            return;
        };
        if awaited && given.asked.is_some_and(|(_, asked)| asked == run) {
            given.by = GivenTo::Lessopen;
            self.notice(RUNNING_LESSOPEN);
            self.dirty = true;
        }
    }

    /// Whether the current file's runs are said: the `LESSOPEN`
    /// preprocessor's, or any while what it made shows; never few's own
    /// unpacking alone, which takes milliseconds.
    fn says_runs(&self) -> bool {
        let fv = self.file();
        fv.made_from.is_some()
            || fv.given.as_ref().is_some_and(|g| g.by == GivenTo::Lessopen)
    }

    /// `Can't reload NAME: REASON`, unless the look before a key said just
    /// that already.
    fn say_given_failure(&mut self, reason: &str, cause: ReloadCause) {
        let Some(given) = self.file_mut().given.as_mut() else {
            return;
        };
        if given.file.should_say(reason, cause) {
            let name = self.file().name.clone();
            self.error(format!("Can't reload {name}: {reason}"));
        }
    }

    /// The answer of run `run` for `file`: shown when it is the run awaited.
    /// Any other answer (a run stopped as the file was left, which answered
    /// anyway) goes, and the run that made its text is closed. What the
    /// preprocessor made (or the file as it is) takes the old text's place
    /// as a reload that rewrote the file, the run that made the old text
    /// closed; the notice says so, after a reload. What went wrong is said.
    pub(super) fn on_preprocessed(
        &mut self,
        file: usize,
        run: u64,
        outcome: &Remade,
        out: &mut Vec<Command>,
    ) {
        let Some(remake) = outcome.take() else {
            return;
        };
        let awaited = file == self.current
            && self.files[file]
                .given
                .as_ref()
                .and_then(|given| given.asked)
                .is_some_and(|(_, asked)| asked == run);
        if !awaited {
            if let Ok(view) = remake.shown {
                let_go(view, out);
            }
            return;
        }
        let as_it_is = self.file().shows_the_file_as_it_is();
        let fv = self.file_mut();
        let Some(given) = fv.given.as_mut() else {
            return;
        };
        let by = given.by;
        let Some((asked, _)) = given.asked.take() else {
            return;
        };
        given.ran = true;
        given.by = remake.by.unwrap_or(given.by);
        // Shown again after few let go of what it unpacked: the same bytes
        // come back as they were left; a file changed meanwhile is read anew,
        // as a reload does.
        let left = given.left.take();
        let same = left.is_some()
            && remake
                .stamp
                .as_ref()
                .is_some_and(|stamp| given.file.holds(stamp));
        let asked = match left {
            Some(_) if !same => Asked::Reload(ReloadCause::Check),
            _ => asked,
        };
        let mut dropped = std::mem::take(&mut given.dropped);
        if let Some(stamp) = remake.stamp {
            given.file.taken_in(stamp.clone());
            // A file shown as it is goes on being looked at by its own
            // stamp: the change the run answers is taken in.
            if let (true, Some(on_disk)) = (as_it_is, fv.on_disk.as_mut()) {
                on_disk.taken_in(stamp);
            }
        }
        self.clear_notice(RUNNING_LESSOPEN);
        let name = self.file().name.clone();
        match (remake.shown, asked) {
            (Ok(view), asked) => {
                let back = left.map(|left| Back { left, same });
                dropped.extend(self.show_remade(view, asked, back, out));
                dropped.sort_unstable();
                dropped.dedup();
                let past = past_the_end(&dropped);
                match asked {
                    Asked::First => {}
                    Asked::Reload(ReloadCause::Check) => {
                        self.notice(format!(
                            "The file changed on disk, reloaded{past}"
                        ));
                    }
                    Asked::Reload(ReloadCause::Asked) => {
                        self.notice(format!("Reloaded{past}"))
                    }
                }
            }
            (Err(reason), Asked::First) if by == GivenTo::Unpacking => {
                self.error(format!("Can't open {name}: {reason}"));
            }
            (Err(reason), Asked::First) => {
                self.error(format!(
                    "Can't run LESSOPEN for {name}: {reason}"
                ));
            }
            (Err(reason), Asked::Reload(_)) => {
                self.error(format!("Can't reload {name}: {reason}"))
            }
        }
        if let Some(failure) = remake.failure {
            self.error(failure);
        }
        self.dirty = true;
    }

    /// Shows `view`'s text in place of the current file's: everything known
    /// about the old text goes, as on a reload that rewrote the file, and
    /// the run that made it is closed. After a reload, the reader stays on
    /// the line at the top (once the new text is known that far), or at
    /// the top when it is shorter; at the end while the view keeps to the
    /// end. A file shown for the first time shows from the top. One shown
    /// again after few let go of what it unpacked (`back`) shows from the
    /// line it was left on, and, the same bytes back, as it was left: its
    /// marks, the place before a jump, its picture's zoom and pan, its
    /// table's column and wrapping. A search reading on starts again, in the
    /// new text, from where it was asked. Returns the names of the marks
    /// that were past its end.
    fn show_remade(
        &mut self,
        view: FileView,
        asked: Asked,
        back: Option<Back>,
        out: &mut Vec<Command>,
    ) -> Vec<char> {
        let fv = self.file();
        let line = match (back, fv.doc.line_holding(fv.viewport.top().block))
        {
            (Some(back), _) => back.left.line,
            (None, LineNumber::Known(n)) if asked != Asked::First => Some(n),
            _ => None,
        };
        let same = back.is_some_and(|back| back.same);
        // The glide's rows and a flash's cells belong to the text as it was.
        self.finish_scroll();
        self.cancel_pulse();
        let fv = self.file_mut();
        if let Some(made) = fv.take_text_of(view) {
            out.push(Command::CloseMade { made });
        }
        fv.viewport = Viewport::new(&*fv.doc, fv.viewport.height());
        if let Some(back) = back {
            fv.give_back(back);
        }
        let fv = &self.files[self.current];
        let top = Anchor::start(fv.doc.first().unwrap_or(BlockId(0)));
        let read_on = self
            .search
            .read_on_anew(|at| fv.still_there(at).unwrap_or(top));
        let change = if same {
            Change::Same
        } else {
            // Matches show again once a search runs in the new text.
            self.search.clear_highlight();
            Change::Any
        };
        let dropped = self.reloaded(change, out);
        self.await_openings(out);
        if self.follow.keeps_the_end() {
            self.show_the_end();
        } else {
            self.kept_line = line.filter(|&n| n > 1);
            self.land_on_kept_line();
        }
        if read_on {
            self.read_on(out);
        }
        // What a PDF that turned out unreadable held its startup commands
        // for: run in what the preprocessor made of it.
        if self.start_waits == Some(self.current)
            && self.file().opening.is_none()
        {
            self.start_commands(out);
        }
        dropped
    }

    /// Puts the line the reader was on before the text was made anew at the
    /// top, once the new text is known that far (its lines counted, or
    /// arrived; while it arrives, all of it is read on until then); when it
    /// ends before it, the view stays at the top. A key, or any move the
    /// view makes meanwhile (a line asked for, a match found), leaves the
    /// view where that puts it.
    pub(super) fn land_on_kept_line(&mut self) {
        let Some(line) = self.kept_line else {
            return;
        };
        let doc = Arc::clone(&self.file().doc);
        match doc.block_for_line(line) {
            Some(block) => {
                self.kept_line = None;
                let at = Anchor::start(block);
                let fv = self.file_mut();
                fv.viewport = Viewport::at(at, fv.viewport.height());
                self.with_view(|v, p| v.goto(p, at));
                self.dirty = true;
            }
            None if doc.total_lines().is_some() && !self.arriving() => {
                self.kept_line = None
            }
            None => {}
        }
    }
}

/// A view made for an answer nobody waits for: the run that made its text
/// is closed, and what few unpacked is read no further.
fn let_go(view: FileView, out: &mut Vec<Command>) {
    match view.made.clone() {
        Some(made) => out.push(Command::CloseMade { made }),
        None => {
            if let Some(stream) = &view.stream {
                stream.stop_reading();
            }
        }
    }
}

/// A compressed file shown again after few let go of what it unpacked:
/// what it showed then, and whether the bytes unpacked now are the same.
#[derive(Clone, Copy, Debug)]
struct Back {
    left: Left,
    same: bool,
}

impl FileView {
    /// The file is left: what few unpacked of it (its text, and the
    /// spooler and decoder still reading) goes, and it is given to the
    /// unpacking again when shown, which gives back what it showed (see
    /// [`Left`]). Text the preprocessor made stays, as for any file.
    pub(super) fn let_go_of_unpacked(&mut self) {
        let unpacked = self.made.is_none()
            && self.given.as_ref().is_some_and(|given| given.ran);
        let Some(path) = (self.stream.as_ref())
            .filter(|_| unpacked)
            .and_then(Stream::compressed_file)
            .map(Path::to_path_buf)
        else {
            return;
        };
        let line = match self.doc.line_holding(self.viewport.top().block) {
            LineNumber::Known(n) => Some(n),
            _ => None,
        };
        let left = Left {
            line,
            zoom: self.image.zoom(),
            hscroll: self.hscroll,
            table: (self.table.as_ref())
                .map(|table| (table.first_column, table.wrapped)),
        };
        if let Some(stream) = &self.stream {
            stream.stop_reading();
        }
        let (_, doc, stream) = not_unpacked_yet(&path);
        self.counter = None;
        self.highlighter = None;
        self.read_anew(doc);
        self.table_anew(true);
        self.stream = Some(stream);
        self.viewport = Viewport::new(&*self.doc, self.viewport.height());
        self.layouts.clear();
        self.indexed = None;
        self.estimate = LineEstimate::default();
        self.styled = 0;
        if let Some(given) = self.given.as_mut() {
            given.ran = false;
            given.left = Some(left);
        }
    }

    /// Shown again after few let go of what it unpacked: the table's
    /// wrapping comes back, and, the bytes being the same, its first column
    /// and the picture's zoom and pan too.
    fn give_back(&mut self, back: Back) {
        let Back { left, same } = back;
        if let (Some(table), Some((first, wrapped))) =
            (self.table.as_mut(), left.table)
        {
            table.wrapped = wrapped;
            if same {
                table.first_column = first;
            }
        }
        if same {
            self.image.set_zoom(left.zoom);
            self.hscroll = left.hscroll;
        }
    }
}
