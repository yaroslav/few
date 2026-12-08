//! One open file as the app shows it: its document, where the reader is in
//! it, and what is known about it while its lines are counted.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use few_doc::{
    Anchor, Background, BlockId, Book, Document, ImageZoom, LayoutCache,
    LayoutOpts, Pane, Reading, Rendered, Unit, Viewport,
};
use few_format::{PROBE_LEN, TextEncoding, Told};

use super::article::Article;
use super::estimate::LineEstimate;
use super::headings::Seen;
use super::images::{FileImage, picture_block};
use super::lessopen::{Given, GivenTo};
use super::marks::{Lines, Marks, Spot};
use super::opening::{Opening, Reopening};
use super::pages::PagesView;
use super::pictures::PicturesView;
use super::reload::{LookError, OnDisk, Origin, Stamp};
use super::stream::{Stream, moved};
use super::table::TableView;
use super::views::OtherView;
use crate::lessopen::MadeRun;
use crate::links::RefStates;
use crate::origin::names_standard_input;
use crate::ui::{TablePans, percent};

/// Layouts kept per file: a few screens' worth, across wrap settings.
const LAYOUT_CACHE: usize = 1024;

/// What the `LESSOPEN` preprocessor was given to make the text a view
/// shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Original {
    /// A file, by its path as given: `e` edits it.
    File(PathBuf),
    /// Standard input, which can't be edited.
    StandardInput,
}

impl Original {
    /// Whether text shows a file named on the command line, which titles the
    /// terminal: text the `LESSOPEN` preprocessor made from one
    /// (`made_from`), or, shown as it is, when `as_it_is` says so.
    #[must_use]
    pub fn shows_a_file(
        made_from: Option<&Original>,
        as_it_is: bool,
    ) -> bool {
        match made_from {
            Some(Original::File(_)) => true,
            Some(Original::StandardInput) => false,
            None => as_it_is,
        }
    }
}

/// One open file and where the reader is in it.
pub struct FileView {
    pub(super) name: String,
    pub(super) doc: Arc<dyn Document>,
    pub(super) viewport: Viewport,
    pub(super) marks: Marks,
    /// Where the last jump came from (`''` goes back there).
    pub(super) prev_pos: Option<Spot>,
    /// Columns scrolled sideways; only used while wrapping is off.
    pub(super) hscroll: u32,
    /// The line counter; dropping it stops the count.
    pub(super) counter: Option<Background>,
    /// The highlighter; dropping it stops it.
    pub(super) highlighter: Option<Background>,
    /// How far the highlighter's last report said the state is known: a
    /// block shown from a guess lies past it.
    pub(super) styled: u64,
    /// The last highlighting failure said, so a highlighter started again
    /// into the same failure does not say it again.
    pub(super) styling_failure: Option<String>,
    /// Highlighting failed (said or not), and since then neither was a
    /// highlighter started nor the file read again: the colours are no
    /// longer kept right.
    pub(super) styling_stopped: bool,
    /// Keyed by block id only, so each file needs its own.
    pub(super) layouts: LayoutCache,
    /// The last read error shown, so a block failing on every frame is
    /// reported once.
    pub(super) last_error: Option<String>,
    /// Line counting progress `(upto, total)` from the last `Indexed`.
    pub(super) indexed: Option<(u64, u64)>,
    /// The line count as far as it is known while the lines are counted.
    pub(super) estimate: LineEstimate,
    /// Shown at least once; the first time starts its line count.
    pub(super) shown: bool,
    /// Where the file comes from, to look at it on each key and reload
    /// it; `None` for text that can't be reloaded.
    pub(super) on_disk: Option<OnDisk>,
    /// Standard input, which is read as it arrives; `None` for a file.
    pub(super) stream: Option<Stream>,
    /// What the `LESSOPEN` preprocessor made its text from; `None` for text
    /// shown as it is.
    pub(super) made_from: Option<Original>,
    /// For a file the `LESSOPEN` preprocessor runs for: what it was given,
    /// to give it again when it changes.
    pub(super) given: Option<Given>,
    /// The run of the `LESSOPEN` preprocessor that made its text, closed
    /// once few is done with the text.
    pub(super) made: Option<MadeRun>,
    /// Its image, as far as the terminal goes.
    pub(super) image: FileImage,
    /// The folder of the file's path, where references to files in it are
    /// looked for first; `None` for a path without one, or for standard
    /// input.
    pub(super) base: Option<PathBuf>,
    /// What its references to files are known to be.
    pub(super) refs: RefStates,
    /// The file's other view, when it has one (an SVG's source beside its
    /// picture, a table's text beside the table); `v` swaps the two.
    pub(super) other: Option<OtherView>,
    /// The table its document is, when it is one.
    pub(super) table: Option<TableView>,
    /// What its pages are drawn as, when its document is the pages of a
    /// document of pages (a PDF's).
    pub(super) paged: Option<Box<PagesView>>,
    /// The book its document is a view of, when it is one (a PDF's pages or
    /// its text, a book's text).
    pub(super) book: Option<Arc<dyn Book>>,
    /// What that book's units are, asked once: the status line counts them
    /// every frame.
    pub(super) unit: Unit,
    /// The block of its book's cover, while it shows as a picture (see
    /// [`FileView::find_cover`]).
    pub(super) cover: Option<BlockId>,
    /// Its document's source and state, when it is made from a source it can
    /// also show as text (an HTML page's preview).
    pub(super) rendered: Option<Arc<dyn Rendered>>,
    /// How the pictures of a document made from a source are drawn, when it
    /// has any.
    pub(super) pictures: Option<Box<PicturesView>>,
    /// Where each of its framed tables shows from, by the table's number; one
    /// it doesn't hold shows from its start. Never more than shows: a frame
    /// shows a table from no further than where its right edge shows.
    pub(super) table_pans: TablePans,
    /// Moves on whenever a table pans: a frame of another pan is drawn anew,
    /// not shifted.
    pub(super) pans_moved: u32,
    /// Whether its framed tables show at their widest, each line of a cell
    /// whole, rather than fitted to the window.
    pub(super) tables_widest: bool,
    /// What it says the first time it shows (why it shows as it does), until
    /// said.
    pub(super) said: Option<&'static str>,
    /// Where it shows from once it opened, while it opens beside the viewer:
    /// the source's byte the view beside it showed from (its start for
    /// `None`).
    pub(super) mapped_to: Option<Option<u64>>,
    /// Whether its pages have text, once their census knows (asked of them
    /// until then); kept so a frame asks nothing more.
    text_found: Option<bool>,
    /// Whether `e` gives the editor a file for it: [`FileView::edited_path`]
    /// has a path, and not one to standard input. Decided as the view is
    /// made, as `e` decides.
    pub(super) editable: bool,
    /// Whether it is decided which of a PDF's views shows: few decides once
    /// it knows whether the terminal draws pictures, unless the reader
    /// switched views first.
    pub(super) flip_decided: bool,
    /// Whether its document's lines wrap between words (text reflowed from
    /// pages).
    pub(super) words: bool,
    /// Where it showed from when it last took the place of the view beside it
    /// (a PDF's pages or text). While a PDF's pages are still there, its text
    /// shows from its own line again, not from where the pages map to: going
    /// to the pages and back without moving leaves the text as it was.
    pub(super) landed: Option<Anchor>,
    /// What it opens as beside the viewer, while it does (a PDF, its pages
    /// listed): it shows nothing until then.
    pub(super) opening: Option<Arc<dyn Opening>>,
    /// Whether the runtime was asked to tell when [`FileView::opening`] is
    /// done.
    pub(super) awaited: bool,
    /// What it opened as beside the viewer (`PDF`, `HTML`) when that can't be
    /// read, and why: said in its place.
    pub(super) opening_failed: Option<(&'static str, String)>,
    /// The file read anew beside the viewer, while it opens: the old view
    /// stays until then.
    pub(super) reopening: Option<Reopening>,
    /// The `LESSOPEN` preprocessor it is given to, should what it opens as
    /// beside the viewer turn out unreadable (a PDF locked with a password),
    /// as one that fails at once is.
    pub(super) given_if_unreadable: Option<Given>,
    /// A web page's article, as far as its full page knows it; the full page,
    /// beside its article. `None` for anything else.
    pub(super) article: Option<Article>,
    /// Whether it shows a web page's article alone.
    pub(super) is_article: bool,
    /// What it knows of its document's headings and title.
    pub(super) seen: Seen,
    /// Which way the reader asked its pages to read (`o`, in a comic): asked
    /// again of its book read anew.
    pub(super) reading_asked: Option<Reading>,
}

impl FileView {
    /// A view of `doc` from its first line, or where its main content starts
    /// when it marks that (a page's `<main>`); the app sizes it to the
    /// screen.
    pub fn new(name: String, doc: Arc<dyn Document>) -> FileView {
        let book = doc.book();
        let rendered = doc.rendered();
        FileView {
            name,
            table: TableView::of(&*doc),
            paged: PagesView::of(book.as_ref()),
            unit: book.as_ref().map_or(Unit::Page, |book| book.unit()),
            cover: super::pictures::cover_of(book.as_ref(), &*doc),
            book,
            pictures: PicturesView::of(rendered.as_ref()),
            rendered,
            table_pans: TablePans::new(),
            pans_moved: 0,
            tables_widest: false,
            said: None,
            mapped_to: None,
            flip_decided: false,
            words: doc.wraps_at_words(),
            landed: None,
            opening: None,
            awaited: false,
            opening_failed: None,
            reopening: None,
            given_if_unreadable: None,
            article: None,
            is_article: false,
            viewport: opening_viewport(&*doc, 0),
            doc,
            marks: Marks::default(),
            prev_pos: None,
            hscroll: 0,
            counter: None,
            highlighter: None,
            styled: 0,
            styling_failure: None,
            styling_stopped: false,
            layouts: LayoutCache::new(LAYOUT_CACHE),
            last_error: None,
            indexed: None,
            estimate: LineEstimate::default(),
            shown: false,
            on_disk: None,
            stream: None,
            made_from: None,
            given: None,
            made: None,
            image: FileImage::default(),
            base: None,
            refs: RefStates::new(),
            other: None,
            text_found: None,
            editable: false,
            seen: Seen::default(),
            reading_asked: None,
        }
    }

    /// The file the editor opens for this view: the one the `LESSOPEN`
    /// preprocessor made the text from, else the file shown; `None` for
    /// standard input, and for text with no file on disk.
    pub(super) fn edited_path(&self) -> Option<&Path> {
        match &self.made_from {
            Some(Original::File(path)) => Some(path.as_path()),
            Some(Original::StandardInput) => None,
            None => self.on_disk.as_ref().and_then(OnDisk::path),
        }
    }

    /// Decides [`FileView::editable`] for where its text comes from now.
    fn decide_editable(&mut self) {
        let path = self.edited_path();
        self.editable = path.is_some_and(|path| !names_standard_input(path));
    }

    /// Whether its pages are known to have no text (a scan). Asked of the
    /// pages, without waiting, until their census knows, then kept.
    pub(super) fn pages_without_text(&mut self) -> bool {
        if self.text_found.is_none() {
            let book = self.book.as_ref();
            self.text_found =
                book.and_then(|pages| pages.has_text(Duration::ZERO));
        }
        self.text_found == Some(false)
    }

    /// Forgets what the census of its pages found: they are read anew.
    pub(super) fn forget_text_found(&mut self) {
        self.text_found = None;
    }

    /// The view of a file that `origin` can open again, whose stamp was
    /// `stamp` when it was opened: it is reloaded when it changes. The
    /// folder of its path is where references to files in it are looked
    /// for first.
    #[must_use]
    pub fn with_origin(
        mut self,
        origin: Arc<dyn Origin>,
        stamp: Result<Stamp, LookError>,
    ) -> FileView {
        self.base = origin.path().and_then(folder_of);
        self.opening = origin.opening();
        self.said = origin.said();
        self.article = origin.article().map(Article::Unfound);
        self.on_disk = Some(OnDisk::new(origin, stamp));
        self.decide_editable();
        self
    }

    /// This view, of a file still opening beside the viewer, given to the
    /// `LESSOPEN` preprocessor (by `file`, as it was when `stamp`) should it
    /// turn out unreadable.
    #[must_use]
    pub fn given_if_unreadable(
        mut self,
        file: Arc<dyn Origin>,
        stamp: Result<Stamp, LookError>,
    ) -> FileView {
        if self.opening.is_some() {
            let given = Given::new(
                OnDisk::new(file, stamp),
                false,
                GivenTo::Lessopen,
            );
            self.given_if_unreadable = Some(given);
        }
        self
    }

    /// The view of standard input (or a pipe, or what a compressed file
    /// holds), `stream`: it is never read again. What a compressed file
    /// holds has its references to files looked for beside it.
    #[must_use]
    pub fn with_stream(mut self, mut stream: Stream) -> FileView {
        if let Some(file) = stream.compressed_file() {
            self.base = folder_of(file);
        }
        self.opening = stream.opening();
        self.said = stream.take_said();
        self.stream = Some(stream);
        // A page read in place, open already.
        self.offer_its_source();
        self.offer_its_preview();
        self
    }

    /// This view, of what the `LESSOPEN` preprocessor made of `original`:
    /// the info box says so, `e` edits the original, and references to
    /// files in the text are looked for beside it (never beside a file the
    /// preprocessor named in its place).
    #[must_use]
    pub fn through_lessopen(mut self, original: Original) -> FileView {
        self.base = match &original {
            Original::File(path) => folder_of(path),
            Original::StandardInput => None,
        };
        self.made_from = Some(original);
        self.decide_editable();
        self
    }

    /// This view, of a file given to `by` to make its text: the `LESSOPEN`
    /// preprocessor (few shows it as plain text, or it is a directory), or
    /// few's own unpacking (a compressed file). `file` is where it comes
    /// from, `stamp` what it was when it was given, and `ran` whether it
    /// was; one that was not yet is given when first shown, and shows as it
    /// is (or empty) until the answer. Given again whenever it changes, and
    /// on `r`.
    #[must_use]
    pub fn given_to(
        mut self,
        file: Arc<dyn Origin>,
        stamp: Result<Stamp, LookError>,
        ran: bool,
        by: GivenTo,
    ) -> FileView {
        self.given = Some(Given::new(OnDisk::new(file, stamp), ran, by));
        self
    }

    /// This view, of text `run` of the `LESSOPEN` preprocessor made: the run
    /// is closed once few is done with the text (it shows another in its
    /// place, or quits).
    #[must_use]
    pub fn made_by(mut self, run: MadeRun) -> FileView {
        self.made = Some(run);
        self
    }

    /// The file the `LESSOPEN` preprocessor is given for this view, by its
    /// path as given; `None` for text it can't be given again.
    #[must_use]
    pub(crate) fn lessopen_input(&self) -> Option<&Path> {
        self.given.as_ref().and_then(Given::path)
    }

    /// Whether its text still arrives.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn arriving(&self) -> bool {
        self.stream.as_ref().is_some_and(Stream::arriving)
    }

    /// Whether it shows a file named on the command line (as it is, what a
    /// compressed one holds, or as the `LESSOPEN` preprocessor made it): it
    /// titles the terminal.
    pub(super) fn shows_a_file(&self) -> bool {
        let as_it_is =
            self.stream.as_ref().is_none_or(Stream::is_compressed_file);
        Original::shows_a_file(self.made_from.as_ref(), as_it_is)
    }

    /// What the text it shows is encoded in, when it is text: told from its
    /// first bytes, or named.
    pub(super) fn encoding(&self) -> Option<TextEncoding> {
        match &self.stream {
            Some(stream) => stream.encoding(),
            None => self.on_disk.as_ref().and_then(OnDisk::encoding),
        }
    }

    /// Whether more text may move where its long lines were cut before its
    /// old end: text in another encoding than UTF-8, whose cut the old bytes
    /// left undecided may land elsewhere once more of them come.
    pub(super) fn moves_cuts(&self) -> bool {
        self.encoding().is_some_and(|encoding| !encoding.is_utf8())
    }

    /// After its text grew, where it moves cuts: a place held from before
    /// (the top, a mark, the place before a jump) in a block that starts no
    /// block now stays at its byte, in the block that holds that byte now.
    pub(super) fn grown(&mut self) {
        if !self.moves_cuts() {
            return;
        }
        let doc = Arc::clone(&self.doc);
        let carry = |at| moved(&*doc, at);
        let top = self.viewport.top();
        let at = carry(top);
        if at != top {
            self.viewport = Viewport::at(at, self.viewport.height());
        }
        for (name, spot) in self.marks.as_slice().to_vec() {
            self.marks.move_to(name, spot.text_moved(carry));
        }
        self.prev_pos = self.prev_pos.map(|spot| spot.text_moved(carry));
    }

    /// Whether its text, opened while shorter than a look at its start reads
    /// and that long now (it was `before` bytes long), is told to be in
    /// another encoding than it shows in: a file's text whose start tells its
    /// encoding (neither named nor marked), which is no table, page or book
    /// and has no other view.
    pub(super) fn tells_another_encoding(&self, before: u64) -> bool {
        let look = PROBE_LEN as u64;
        let plain_text = self.given.is_none()
            && self.other.is_none()
            && self.table.is_none()
            && self.rendered.is_none()
            && self.book.is_none();
        if before >= look || self.doc.len_bytes() < look || !plain_text {
            return false;
        }
        let Some(on_disk) = &self.on_disk else {
            return false;
        };
        let Some(shown) = on_disk.encoding() else {
            return false;
        };
        if matches!(shown.told(), Told::Named | Told::ByteOrderMark) {
            return false;
        }
        on_disk
            .origin()
            .encoding_told_now()
            .is_some_and(|now| now.encoding() != shown.encoding())
    }

    /// The text shown.
    #[must_use]
    pub fn doc(&self) -> &Arc<dyn Document> {
        &self.doc
    }

    /// What a search of this view goes through: the text read from a
    /// PDF's pages for its pages, else the text shown.
    #[must_use]
    pub fn search_doc(&self) -> &Arc<dyn Document> {
        self.paged.as_ref().map_or(&self.doc, |pages| &pages.text)
    }

    /// Shows `doc`, the file read anew, in place of the text: a zoom, and
    /// the place in the picture, stay for a picture of the same size (any
    /// other goes back to the size it opens at), and a highlighting failure
    /// of the old text is not the new one's.
    pub(super) fn read_anew(&mut self, doc: Arc<dyn Document>) {
        let size =
            |doc: &dyn Document| Some(picture_block(doc)?.source.size_px());
        let same = match (&self.book, doc.book()) {
            // A document of pages: the same count of pages, each of the same
            // size.
            (Some(old), Some(new)) => super::views::same_pages(&**old, &*new),
            _ => size(&*self.doc).is_some_and(|old| size(&*doc) == Some(old)),
        };
        if self.image.zoom() != ImageZoom::Fit && !same {
            self.image.set_zoom(ImageZoom::Fit);
            self.hscroll = 0;
        }
        self.words = doc.wraps_at_words();
        self.rendered = doc.rendered();
        self.pictures_anew();
        self.tables_anew();
        self.doc = doc;
        self.forget_headings();
        self.pages_anew();
        self.image.document_changed();
        self.styling_failure = None;
        self.styling_stopped = false;
    }

    /// Shows the text of `new`, a view of the same file made anew (by the
    /// `LESSOPEN` preprocessor run again), with where it comes from; the
    /// place, the marks and what is given to the preprocessor stay. Returns
    /// the run that made the old text, which few is done with.
    pub(super) fn take_text_of(&mut self, new: FileView) -> Option<MadeRun> {
        // What few unpacked itself is read no further: a run of the
        // preprocessor that made the old text stops its spooler as it is
        // closed.
        if self.made.is_none()
            && let Some(stream) = &self.stream
        {
            stream.stop_reading();
        }
        self.read_anew(new.doc);
        // A table still shows from the column it did (while it has it), as
        // the reader stays on the line.
        self.table_anew(true);
        // What the file is now says whether it has another view.
        self.reopened(new.other);
        self.on_disk = new.on_disk;
        self.stream = new.stream;
        self.made_from = new.made_from;
        self.editable = new.editable;
        self.base = new.base;
        // What it shows may still be opening beside the viewer.
        self.opening = new.opening;
        self.awaited = false;
        self.opening_failed = None;
        self.reopening = None;
        // A new highlighter reports from the start.
        self.styled = 0;
        std::mem::replace(&mut self.made, new.made)
    }

    /// Stops the line counter, then keeps the one `start` returns.
    pub(super) fn restart_counter(
        &mut self,
        start: impl FnOnce(&dyn Document) -> Option<Background>,
    ) {
        self.counter = None;
        self.counter = start(&*self.doc);
    }

    /// Stops the highlighter, then keeps the one `start` returns: never two
    /// at once on one document. One started is at work: highlighting no
    /// longer counts as stopped.
    pub(super) fn restart_highlighter(
        &mut self,
        start: impl FnOnce(&dyn Document) -> Option<Background>,
    ) {
        self.highlighter = None;
        self.highlighter = start(&*self.doc);
        if self.highlighter.is_some() {
            self.styling_stopped = false;
        }
    }

    /// How far line counting got, 0–100.
    #[must_use]
    pub(super) fn counting_percent(&self) -> u8 {
        self.indexed
            .filter(|(_, total)| *total > 0)
            .map_or(0, |(upto, total)| percent(upto as f64 / total as f64))
    }

    /// Where a position kept from before the text changed is now: itself
    /// while a line (or a block of a long one) still starts where it did,
    /// the start of the line now holding it otherwise, `None` once it lies
    /// past the end.
    #[must_use]
    pub(super) fn still_there(&self, at: Anchor) -> Option<Anchor> {
        let block = self.doc.block_holding(at.block)?;
        Some(if block == at.block {
            at
        } else {
            Anchor::start(block)
        })
    }

    /// After the text changed (`lines` says how): every mark still inside
    /// the file stays, a place in text moved to the start of the line now
    /// holding it, a height on a page while the page is there, a picture's
    /// view while it is a picture; the others, and those of a kind the view
    /// no longer is (a picture written anew as text), are dropped, and their
    /// names returned in order. The previous position past the end, or of
    /// another kind, is forgotten.
    pub(super) fn recheck_marks(&mut self, lines: Lines) -> Vec<char> {
        let picture = picture_block(&*self.doc).is_some();
        let mut dropped = Vec::new();
        for (name, spot) in self.marks.as_slice().to_vec() {
            if let Some(spot) = self.still_holds(spot, lines, picture) {
                self.marks.move_to(name, spot);
            } else {
                self.marks.remove(name);
                dropped.push(name);
            }
        }
        self.prev_pos = self
            .prev_pos
            .and_then(|spot| self.still_holds(spot, lines, picture));
        dropped.sort_unstable();
        dropped
    }

    /// Where `spot`, kept from before the text changed, is now, in this view
    /// of a picture or not (`picture`): a place in text as
    /// [`FileView::still_there`] says, in text; a height on a page while the
    /// page is there, the line of its text it was set on kept while the text
    /// shows it (the pages can't tell: they keep it), unless the file was
    /// read anew; a picture's view as it was, in a picture; `None` once past
    /// the end, or when the view is no longer of its kind.
    fn still_holds(
        &self,
        spot: Spot,
        lines: Lines,
        picture: bool,
    ) -> Option<Spot> {
        match spot {
            Spot::Text(at) if self.paged.is_none() && !picture => {
                self.still_there(at).map(Spot::Text)
            }
            Spot::Page { place, line }
                if self
                    .book
                    .as_ref()
                    .is_some_and(|book| place.unit < book.units()) =>
            {
                let line = match lines {
                    Lines::ReadAnew => None,
                    Lines::Moved if self.paged.is_some() => line,
                    Lines::Moved => self.line_shown(line),
                };
                Some(Spot::Page { place, line })
            }
            Spot::Picture(_) if picture => Some(spot),
            _ => None,
        }
    }

    /// The viewport and a pane over this file's document and layouts.
    pub(super) fn parts(
        &mut self,
        opts: LayoutOpts,
    ) -> (&mut Viewport, Pane<'_>) {
        let ViewParts { viewport, pane, .. } = self.parts_mut(opts);
        (viewport, pane)
    }

    /// Everything a draw of this file needs at once, its pane laid out
    /// with `opts`.
    pub(super) fn parts_mut(&mut self, opts: LayoutOpts) -> ViewParts<'_> {
        ViewParts {
            viewport: &mut self.viewport,
            pane: Pane {
                doc: &*self.doc,
                layouts: &mut self.layouts,
                opts,
            },
            estimate: &mut self.estimate,
            refs: &mut self.refs,
            base: self.base.as_deref(),
            table: self.table.as_ref(),
            pans: &self.table_pans,
        }
    }

    /// Its framed tables, read anew, show from their first columns, fitted to
    /// the window.
    pub(super) fn tables_anew(&mut self) {
        self.table_pans.clear();
        self.pans_moved = self.pans_moved.wrapping_add(1);
        self.tables_widest = false;
    }
}

/// The parts of a file view one draw needs at once.
pub(super) struct ViewParts<'a> {
    /// Where the reader is in the file.
    pub viewport: &'a mut Viewport,
    /// The file's document and layouts, laid out as asked.
    pub pane: Pane<'a>,
    /// For sizing the scrollbar's thumb while the lines are counted.
    pub estimate: &'a mut LineEstimate,
    /// For linking the references to files it draws.
    pub refs: &'a mut RefStates,
    /// Where those references are looked for first.
    pub base: Option<&'a Path>,
    /// The table the document is, when it is one.
    pub table: Option<&'a TableView>,
    /// Where each of its framed tables shows from.
    pub pans: &'a TablePans,
}

/// A viewport of `height` rows over `doc` as it opens: at its start, or where
/// its main content starts when it marks that.
pub(super) fn opening_viewport(doc: &dyn Document, height: u16) -> Viewport {
    match doc.rendered().and_then(|rendered| rendered.start_block()) {
        Some(start) => Viewport::at(Anchor::start(start), height),
        None => Viewport::new(doc, height),
    }
}

/// The folder of `path`, where references to files in its text are looked
/// for first; `None` for a path without one.
fn folder_of(path: &Path) -> Option<PathBuf> {
    path.parent()
        .filter(|folder| !folder.as_os_str().is_empty())
        .map(Path::to_path_buf)
}
