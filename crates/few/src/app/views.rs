//! A file shown two ways: as its preview (an SVG's picture, a CSV or TSV
//! file's table, a PDF's pages, a page's preview) and as its source, its
//! text. One view shows at a time; the other waits beside it, opened the
//! first time it is asked for, and keeps its own marks, its place before a
//! jump, and (a picture) its zoom and pan; a PDF's pages and its text share
//! their marks and their place before a jump instead. `v` (`s` in the less
//! preset) swaps them, as a file switch hands one file over to another. A
//! picture and its source each keep their own place too; a table and its text
//! show from the same place in the file, a PDF's pages and its text from the
//! same place on a page, and a page's preview and its source from the line of
//! the source the other showed.

use std::sync::Arc;

use few_doc::{Anchor, BlockId, Book, ImageZoom, UnitPlace, Viewport};

use super::pages::TEXT_WAIT;
use super::reload::Origin;
use super::{App, Command, FileView};
use crate::effects::Effects;

/// One way a file is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// What the file looks like: an SVG's picture, a CSV or TSV file's
    /// table.
    Preview,
    /// The file's own text.
    Source,
}

/// Where the view a switch shows shows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// Where it was: a picture and its source show nothing alike, so each
    /// keeps its own place.
    Own,
    /// Where the view left was: the block holding the first byte of the one
    /// it had on top (a table's record holding a line of its text, the line
    /// a record starts on), or its first block when the view left showed
    /// from its very start (a table's first row brings its text's header
    /// line with it). For two views whose blocks start where they hold the
    /// file's bytes.
    Carried,
    /// The same height on the same page: a PDF's pages show from the top of
    /// the line on top of its text, and its text from the first line at or
    /// below the top of the pages shown.
    Paged,
    /// Through the source a preview is made from: the source shows from the
    /// line the block on top of the preview came from, and the preview from
    /// the first block that came from the line on top of the source (or from
    /// a line before it); each from its start, the other at its very start.
    Mapped,
}

impl View {
    /// What it is called in messages (`Can't show the source of …`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            View::Preview => "preview",
            View::Source => "source",
        }
    }
}

/// A file's two views: the one shown and the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewNames {
    /// The view shown.
    pub this: View,
    /// The view the key shows.
    pub other: View,
}

impl ViewNames {
    /// The names as the other view calls them.
    #[must_use]
    pub const fn flipped(self) -> ViewNames {
        ViewNames {
            this: self.other,
            other: self.this,
        }
    }
}

/// Why the views of a file swap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Switch {
    /// The reader asked (`v`): the views fade from one to the other, and a
    /// PDF without text says it has none.
    Asked,
    /// few chose, for a PDF the terminal draws no pages of: at once, and
    /// a PDF without text stays as it is, saying nothing.
    Quiet,
}

/// Opens a view of a file, or says why it can't be.
pub type OpenView = Box<dyn Fn() -> Result<FileView, Unopened> + Send>;

/// Why a view of a file didn't open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unopened {
    /// It can't be now (a file that can't be read); asked for again, it is
    /// tried again.
    Now(String),
    /// It never can be, as the file is now (a preview too large to show):
    /// said, as it is when asked for again, and no longer offered.
    Never(&'static str),
}

impl From<String> for Unopened {
    fn from(reason: String) -> Unopened {
        Unopened::Now(reason)
    }
}

/// The view of a file that isn't shown: what the two views are called,
/// where a switch shows the other from, and the other one, opened or not
/// yet.
pub struct OtherView {
    names: ViewNames,
    place: Place,
    view: Other,
}

/// The other view itself.
enum Other {
    /// Not asked for yet: opened the first time it is.
    Unopened(OpenView),
    /// Shown before, and where the reader left it.
    Opened(Box<FileView>),
    /// One that can't be shown, and why: the key says so, and the file shows
    /// as having one view.
    Refused(&'static str),
}

impl OtherView {
    /// A view called `names.other`, which `open` opens the first time it is
    /// asked for, beside one called `names.this`; each keeps its own place.
    #[must_use]
    pub fn unopened(names: ViewNames, open: OpenView) -> OtherView {
        OtherView {
            names,
            place: Place::Own,
            view: Other::Unopened(open),
        }
    }

    /// A view called `names.other` that can't be shown beside one called
    /// `names.this`, for `reason` (a preview too large to show): the key says
    /// it and stays.
    #[must_use]
    pub fn refused(names: ViewNames, reason: &'static str) -> OtherView {
        OtherView {
            names,
            place: Place::Own,
            view: Other::Refused(reason),
        }
    }

    /// This view, shown from where the view beside it was, and the other
    /// way: from the block holding the first byte of the block on top (or
    /// from the start, for a view at its start). For two views whose blocks
    /// start where they hold the file's bytes, as a table's records and its
    /// text's lines do.
    #[must_use]
    pub fn carrying_the_place(self) -> OtherView {
        OtherView {
            place: Place::Carried,
            ..self
        }
    }

    /// This view, of a PDF's pages or its text beside the other, shown from
    /// the same place on a page as the other was, and the other way: the
    /// pages from the top of the line on top of the text, the text from the
    /// first line at or below the top of the pages shown.
    #[must_use]
    pub fn carrying_pages(self) -> OtherView {
        OtherView {
            place: Place::Paged,
            ..self
        }
    }

    /// This view, a page's preview or its source beside the other, shown from
    /// where the other was through the source the preview is made from: the
    /// source from the line the block on top of the preview came from, the
    /// preview from the first block that came from the line on top of the
    /// source.
    #[must_use]
    pub fn carrying_through_the_source(self) -> OtherView {
        OtherView {
            place: Place::Mapped,
            ..self
        }
    }

    /// Whether it is a PDF's pages or its text, beside the other.
    pub(super) fn carries_pages(&self) -> bool {
        self.place == Place::Paged
    }

    /// This view, beside a page's article: each shows from its own place, as
    /// the article's blocks come from no line of the page's source.
    pub(super) fn beside_the_article(self) -> OtherView {
        OtherView {
            place: Place::Own,
            ..self
        }
    }
}

impl FileView {
    /// The view of the file `origin` opens, called `name`, with its other
    /// view when it has one (an SVG preview's source, a table's text); or
    /// why it can't be opened.
    ///
    /// # Errors
    ///
    /// Why the file can't be opened, for people.
    pub fn open(
        name: String,
        origin: Arc<dyn Origin>,
    ) -> Result<FileView, String> {
        // Before reading: a change in between is seen at the first key.
        let stamp = origin.stamp();
        let doc = origin.open()?;
        let other = origin.other_view();
        Ok(FileView::new(name, doc)
            .with_origin(origin, stamp)
            .with_other_view(other))
    }

    /// This view, with `other` beside it.
    #[must_use]
    pub fn with_other_view(mut self, other: Option<OtherView>) -> FileView {
        self.other = other;
        self
    }

    /// What this view and the other are called, when the file has two (one
    /// that can't be shown is none).
    #[must_use]
    pub fn views(&self) -> Option<ViewNames> {
        let other = self.other.as_ref()?;
        (!matches!(other.view, Other::Refused(_))).then_some(other.names)
    }

    /// The other view, when it was shown before.
    pub(super) fn parked(&self) -> Option<&FileView> {
        match &self.other.as_ref()?.view {
            Other::Opened(view) => Some(view),
            Other::Unopened(_) | Other::Refused(_) => None,
        }
    }

    /// [`FileView::parked`], to change.
    pub(super) fn parked_mut(&mut self) -> Option<&mut FileView> {
        match &mut self.other.as_mut()?.view {
            Other::Opened(view) => Some(view),
            Other::Unopened(_) | Other::Refused(_) => None,
        }
    }

    /// Calls `each` with every view of the file set aside: the other view,
    /// the page or its article beside the one shown, and those set aside
    /// beside each of them.
    pub(super) fn each_aside(&self, each: &mut dyn FnMut(&FileView)) {
        for view in self.parked().into_iter().chain(self.article_beside()) {
            each(view);
            view.each_aside(each);
        }
    }

    /// [`FileView::each_aside`], to change.
    pub(super) fn each_aside_mut(
        &mut self,
        each: &mut dyn FnMut(&mut FileView),
    ) {
        if let Some(view) = self.parked_mut() {
            each(view);
            view.each_aside_mut(each);
        }
        if let Some(view) = self.article_beside_mut() {
            each(view);
            view.each_aside_mut(each);
        }
    }

    /// The file was opened again, and is now what its origin says: it keeps
    /// the other view it had while it still has one of that kind (its place
    /// stays; it is looked at again when it shows), takes the one `now`
    /// offers when it had none or one of another kind (an SVG's source for
    /// a table's text), and loses it when it has none now. A PDF's other
    /// view is always the one `now` offers, so both views share the file's
    /// new reading.
    ///
    /// A PDF's pages set aside keep their zoom and pan through it while
    /// every page keeps its size, as the pages shown do (see
    /// [`FileView::read_anew`]).
    pub(super) fn reopened(&mut self, now: Option<OtherView>) {
        self.other = match (self.other.take(), now) {
            (Some(kept), Some(now))
                if (kept.names, kept.place) == (now.names, now.place)
                    && kept.place != Place::Paged =>
            {
                Some(kept)
            }
            (Some(kept), Some(now))
                if (kept.place, now.place)
                    == (Place::Paged, Place::Paged) =>
            {
                Some(self.pages_kept_as_they_were(kept, now))
            }
            (_, now) => now,
        };
    }

    /// `now`, the other view of this PDF read anew, in place of `kept`: the
    /// pages set aside, when `kept` is them, keep their zoom and pan where
    /// every page keeps its size, and what of theirs the terminal holds is
    /// deleted.
    fn pages_kept_as_they_were(
        &mut self,
        kept: OtherView,
        now: OtherView,
    ) -> OtherView {
        let Other::Opened(mut old) = kept.view else {
            return now;
        };
        self.image.stale.append(&mut old.image.stale);
        if let Some(drawings) = old.block_drawings_mut() {
            drawings.forget(&mut self.image.stale);
        }
        let same = match (&old.book, &self.book) {
            (Some(old), Some(new)) => same_pages(&**old, &**new),
            _ => false,
        };
        let (zoom, pan) = (old.image.zoom(), old.hscroll);
        let Other::Unopened(open) = now.view else {
            return now;
        };
        let keeps = same
            && old.paged.is_some()
            && (zoom != ImageZoom::Fit || pan > 0);
        let open: OpenView = if keeps {
            Box::new(move || {
                let mut view = open()?;
                view.image.set_zoom(zoom);
                view.hscroll = pan;
                Ok(view)
            })
        } else {
            open
        };
        OtherView {
            view: Other::Unopened(open),
            ..now
        }
    }

    /// Its document read anew, after a preview made from `old`: the place
    /// read, the marks and the place before a jump go where the source lines
    /// their blocks came from are in it (the line holding each byte, its
    /// first block for a preview).
    pub(super) fn carry_through_the_source(
        &mut self,
        old: &dyn few_doc::Rendered,
    ) {
        let rendered = self.rendered.clone();
        let doc = Arc::clone(&self.doc);
        let carry = |at: Anchor| {
            let byte = old.source_byte(at.block);
            let block = match &rendered {
                Some(new) => new.block_at_byte(byte),
                // A text's block holding a byte is the one starting at the
                // start of its line.
                None => doc.block_holding(BlockId(byte)),
            };
            block.map_or(at, Anchor::start)
        };
        let height = self.viewport.height();
        self.viewport = Viewport::at(carry(self.viewport.top()), height);
        for (name, spot) in self.marks.as_slice().to_vec() {
            self.marks.move_to(name, spot.text_moved(carry));
        }
        self.prev_pos = self.prev_pos.map(|spot| spot.text_moved(carry));
    }

    /// Whether its lines are known to be all counted.
    fn counted(&self) -> bool {
        self.indexed.is_some_and(|(upto, total)| upto >= total)
    }
}

impl App {
    /// `v` (`s` in the less preset): the current file shows its other view,
    /// opened the first time; a file with one view says so, and a book of
    /// pages with no text (a scan) that it has none, by what it is called (a
    /// PDF, a DjVu). What a file switch does around it
    /// is done here too: a glide ends, a search running stops (the last
    /// pattern stays for `n`), the picture left leaves the terminal (and is
    /// sent again when it shows again; one drawn meanwhile is kept for it,
    /// and other files' stay prepared), the view left stops its highlighter
    /// and its line count, and the view shown is looked at on disk, then
    /// highlighted, and counted on from where its count got to unless all
    /// its lines were counted. A view carrying the place then shows from
    /// where the view left was, in the file as it is now (see
    /// [`Place::Carried`] and [`Place::Paged`]).
    pub(super) fn switch_view(&mut self, out: &mut Vec<Command>) {
        self.switch_views(out, Switch::Asked);
    }

    /// [`App::switch_view`], as `how` says.
    pub(super) fn switch_views(
        &mut self,
        out: &mut Vec<Command>,
        how: Switch,
    ) {
        if self.still_opening(how == Switch::Asked) {
            return;
        }
        let fv = self.file();
        let scan = fv
            .book
            .as_ref()
            .filter(|_| {
                fv.paged.is_some()
                    && fv.other.as_ref().is_some_and(OtherView::carries_pages)
            })
            .filter(|book| book.has_text(TEXT_WAIT) == Some(false))
            .map(|book| book.called());
        if let Some(called) = scan {
            if how == Switch::Asked {
                self.notice(format!("This {called} has no text"));
            }
            return;
        }
        let Some(OtherView { names, place, view }) =
            self.file_mut().other.take()
        else {
            // A book of one view (of text) says nothing.
            if self.file().book.is_none() {
                self.notice("This file has no other view");
            }
            return;
        };
        // A PDF's text shown before keeps its own line when the pages left
        // were not moved since they took their place from it: a line in a
        // second column maps to a height the first column's lines share.
        let had_a_place = matches!(view, Other::Opened(_));
        let mut shown = match view {
            Other::Opened(view) => *view,
            Other::Refused(reason) => {
                self.file_mut().other =
                    Some(OtherView::refused(names, reason));
                self.notice(reason);
                return;
            }
            Other::Unopened(open) => match open() {
                Ok(view) => view,
                Err(Unopened::Now(reason)) => {
                    let name = self.file().name.clone();
                    self.error(format!(
                        "Can't show the {} of {name}: {reason}",
                        names.other.name()
                    ));
                    let view = Other::Unopened(open);
                    self.file_mut().other =
                        Some(OtherView { names, place, view });
                    return;
                }
                Err(Unopened::Never(reason)) => {
                    self.file_mut().other =
                        Some(OtherView::refused(names, reason));
                    self.notice(reason);
                    return;
                }
            },
        };
        self.leave_view(out);
        // Where the view left is, the glide done.
        let carried = (place == Place::Carried).then(|| {
            let left = self.file();
            let top = left.viewport.top();
            let from_the_start =
                left.doc.first().map(Anchor::start) == Some(top);
            (!from_the_start).then_some(top.block)
        });
        // Through the source: the source's byte the view left shows from
        // (none from its very start).
        let mapped = (place == Place::Mapped).then(|| {
            let left = self.file();
            let top = left.viewport.top();
            let from_the_start =
                left.doc.first().map(Anchor::start) == Some(top);
            let byte = match &left.rendered {
                Some(rendered) => rendered.source_byte(top.block),
                // A text's block starts at its line's first byte.
                None => top.block.0,
            };
            (!from_the_start).then_some(byte)
        });
        let unmoved = self.file().paged.is_some()
            && self.file().landed == Some(self.file().viewport.top());
        let on_page = (place == Place::Paged && !(had_a_place && unmoved))
            .then(|| self.page_place_shown())
            .flatten();
        // A PDF's pages and its text have one set of marks, and one place
        // before a jump: the view shown takes them as the view left has them.
        if place == Place::Paged {
            shown.marks = self.file().marks.clone();
            shown.prev_pos = self.file().prev_pos;
        }
        let left = self.swap_view(shown);
        let view = Other::Opened(Box::new(left));
        self.file_mut().other = Some(OtherView {
            names: names.flipped(),
            place,
            view,
        });
        self.view_swapped(how, out);
        if let Some(top) = carried {
            self.show_from(top);
        }
        if let Some(byte) = mapped {
            self.show_source_byte(byte);
        }
        if let Some(place) = on_page {
            self.show_page_place(place);
        }
        // A view opened here may itself open beside the viewer.
        self.await_openings(out);
        if place == Place::Paged {
            let fv = self.file_mut();
            fv.landed = Some(fv.viewport.top());
        }
    }

    /// What leaving the view shown for another view of its file does first,
    /// as leaving the file does: a search's place in it is forgotten (the
    /// last pattern stays for `n`), what waits for its text stops, as does a
    /// run of the `LESSOPEN` preprocessor awaited for it, and a glide ends.
    pub(super) fn leave_view(&mut self, out: &mut Vec<Command>) {
        self.search.forget_position();
        self.stop_waiting();
        self.leave_given(out);
        self.finish_scroll();
    }

    /// `shown`, a view of the current file, takes the place of the view
    /// shown, which is returned: slides and flashes end, the view left stops
    /// its highlighter and its count (their reports name the file, not the
    /// view; the count goes on where it got to when it shows again), forgets
    /// what it knew of its references to files (looked for again when it
    /// shows) and sets its picture aside; the view shown takes its name and
    /// the height of the text, and finds links as every file does.
    pub(super) fn swap_view(&mut self, mut shown: FileView) -> FileView {
        self.anim.finish_slides();
        self.cancel_pulse();
        self.landing = None;
        self.book_landing = None;
        // What was styled ahead belongs to the view left.
        self.ahead = None;
        let left = self.file_mut();
        left.highlighter = None;
        left.counter = None;
        left.refs.clear();
        self.set_image_aside();
        shown.name = self.file().name.clone();
        shown.viewport.set_height(self.content_height());
        shown.layouts.detect_links(self.opts.links);
        shown.shown = true;
        // Which of a PDF's views shows is the reader's from now on.
        shown.flip_decided = true;
        let current = self.current;
        std::mem::replace(&mut self.files[current], shown)
    }

    /// The view shown after [`App::swap_view`]: it is drawn anew (a picture
    /// sent again, as the terminal deleted it), fading in when the reader
    /// asked, looked at on disk (it may have changed while another view
    /// showed: read again, it is counted and highlighted anew already), else
    /// highlighted, and counted on unless all its lines were counted.
    pub(super) fn view_swapped(
        &mut self,
        how: Switch,
        out: &mut Vec<Command>,
    ) {
        self.resend_image();
        self.redraw = true;
        if how == Switch::Asked {
            self.anim.start_effect(
                self.colors.both(),
                self.content_area(),
                Effects::file_switched,
            );
        }
        let current = self.current;
        let before = out.len();
        self.check_file(out);
        let reread = out[before..].iter().any(|c| {
            matches!(
                c,
                Command::RestartIndexing { file } if *file == current
            )
        });
        if !reread {
            out.push(if self.file().counted() {
                Command::RestartStyling { file: current }
            } else {
                Command::RestartIndexing { file: current }
            });
        }
    }

    /// The current view shows from source byte `byte` (from its start for
    /// `None`): a preview from the first block that came from the line
    /// holding it (once open, when it is still opening), a source from the
    /// line holding it.
    pub(super) fn show_source_byte(&mut self, byte: Option<u64>) {
        let fv = self.file_mut();
        let Some(rendered) = fv.rendered.clone() else {
            if fv.opening.is_some() {
                fv.mapped_to = Some(byte);
                return;
            }
            self.show_from(byte.map(BlockId));
            return;
        };
        let Some(at) = byte.map_or_else(
            || fv.doc.first(),
            |byte| rendered.block_at_byte(byte),
        ) else {
            return;
        };
        let at = Anchor::start(at);
        self.with_view(|v, p| v.goto(p, at));
    }

    /// Where on a page the current view of a PDF is: the top of the pages
    /// shown, or the top of the line of its text on top; `None` for other
    /// documents.
    fn page_place_shown(&mut self) -> Option<UnitPlace> {
        let fv = self.file();
        let book = fv.book.clone()?;
        if fv.paged.is_some() {
            return Some(self.page_place_of_top());
        }
        Some(book.place_of(fv.viewport.top()))
    }

    /// Shows `place` in the current view of a PDF: in its pages, that
    /// height of that page on top; in its text, the page's rule for its top,
    /// else the first line at or below it on top, waiting a moment for the
    /// page's text to be read. Pages after it whose text isn't read yet show
    /// a row each, so it stays on top however few rows follow it now: they
    /// fill in as their text comes.
    fn show_page_place(&mut self, place: UnitPlace) {
        if self.file().paged.is_some() {
            self.show_on_page(place);
            return;
        }
        let fv = self.file_mut();
        let Some(at) = fv.text_of_place(place, TEXT_WAIT) else {
            return;
        };
        fv.viewport = Viewport::at(at, fv.viewport.height());
    }

    /// The view shown shows from the block holding byte `top` of the file
    /// (from its first block for `None`), as near the top as the end
    /// allows; its place before a jump stays its own. A byte past the end
    /// of the file as the view has it leaves the view where it was.
    fn show_from(&mut self, top: Option<BlockId>) {
        let doc = &self.file().doc;
        let Some(at) =
            top.map_or_else(|| doc.first(), |top| doc.block_holding(top))
        else {
            return;
        };
        let at = Anchor::start(at);
        self.with_view(|v, p| v.goto(p, at));
    }
}

/// Whether `new`, a PDF read anew, has as many pages as `old`, each of the
/// same size: what was zoomed and panned of one is so of the other.
pub(super) fn same_pages(old: &dyn Book, new: &dyn Book) -> bool {
    old.units() == new.units()
        && (0..old.units()).all(|page| old.page_px(page) == new.page_px(page))
}
