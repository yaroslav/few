//! Standard input: text that arrives while it is shown. It grows as the
//! spooler says, takes its format from its first bytes, and ends; until
//! then it has no end to measure a position by. Its spooler reads only so
//! far past what is shown, as less reads a pipe, so the program writing it
//! waits; what needs more asks for all of it while it waits: start commands
//! (`+N`, `+/pattern`), `<n>g` and `<n>%` waiting for what they look for, a
//! search reading on, `G` and `F` at the end, and a picture.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use few_doc::{
    Anchor, BlockId, BookView, Direction, Document, Match, Refresh, Viewport,
};
use few_fmt_text::PlainStyler;
use few_format::TextEncoding;
use few_stream::{ByteStore, MemStore, SpoolId, SpoolStore, StreamDocument};
use few_unpack::{Compression, Unpacking};

use super::estimate::LineEstimate;
use super::marks::{Lines, Spot};
use super::motion::Landing;
use super::reload::Change;
use super::views::{OpenView, OtherView, Unopened, View, ViewNames};
use super::{App, Command, FileView};

/// What text read as it arrives turned out to be, once its first bytes came.
pub struct Detected {
    /// The text opened as what it is, over the same bytes.
    pub doc: Arc<dyn Document>,
    /// The language it is highlighted as, if it is.
    pub language: Option<String>,
    /// Its format's name in the info box when it brings its own looks
    /// (`ANSI colours`, `man page`).
    pub format: Option<&'static str>,
    /// For a picture, which shows once all of it is in (`doc` shows nothing
    /// until then): what opens it then.
    pub picture: Option<Box<dyn PictureOrigin>>,
    /// For a page: what opens its source, shown beside it once it shows.
    pub source: Option<OpenSource>,
    /// For a page: where its article is found, once all of it came.
    pub article: Option<Arc<dyn super::Origin>>,
    /// What its text is encoded in, when it is text.
    pub encoding: Option<TextEncoding>,
}

/// Opens the source of a page standard input (or a pipe, or a compressed
/// file) brought: its bytes, as few kept them, highlighted.
pub type OpenSource =
    Arc<dyn Fn() -> Result<Arc<dyn Document>, String> + Send + Sync>;

/// Opens the preview of markdown a compressed file holds whose source shows
/// first, or says why it can't be, now or ever.
pub type OpenPreview =
    Arc<dyn Fn() -> Result<Preview, Unopened> + Send + Sync>;

/// A preview asked for: open, or opening beside the viewer.
pub enum Preview {
    /// The preview.
    Open(Arc<dyn Document>),
    /// What shows meanwhile (nothing), and what opens it once it is done.
    Opening(Arc<dyn Document>, Box<dyn PictureOrigin>),
}

/// A picture (or a PDF) arriving as a stream: it can be shown only whole.
pub trait PictureOrigin: Send {
    /// Opens the picture, all of it in now; or says why it can't be shown.
    ///
    /// # Errors
    ///
    /// Why the picture can't be shown, for people.
    fn open(&self) -> Result<Arc<dyn Document>, String>;

    /// What the info box calls it while it arrives, or when it can't be
    /// shown: `Image` unless told.
    fn called(&self) -> &'static str {
        "Image"
    }

    /// What the info box says of it while it is awaited: `arriving…` unless
    /// told.
    fn awaited_said(&self) -> &'static str {
        "arriving…"
    }

    /// Its opening beside the viewer, when it opens so (a PDF standard input
    /// brought whole): it comes in once that is done, as one that arrived
    /// does. The default is none: it opens when all of it has arrived.
    fn opening(&self) -> Option<Arc<dyn super::Opening>> {
        None
    }

    /// What opens it in its place now that all of it is in, when it opens
    /// beside the viewer (a page, read and lowered): what comes in once that
    /// is done. The default is none: it opens itself.
    fn arrived(&self) -> Option<Box<dyn PictureOrigin>> {
        None
    }

    /// What its view says the first time it shows, once it opened: why it
    /// shows as it does (a page too large to show as a page, shown as its
    /// source). None by default.
    fn said(&self) -> Option<&'static str> {
        None
    }

    /// Whether it is a web page (shown as one once all of it is in). False by
    /// default.
    fn is_page(&self) -> bool {
        false
    }

    /// Whether it shows as a preview (a web page's, markdown's) once all of
    /// it is in. False by default.
    fn is_preview(&self) -> bool {
        false
    }
}

/// What standard input is as a picture.
enum Picture {
    /// Not one.
    No,
    /// One still arriving, opened by its origin once all of it is in.
    Arriving(Box<dyn PictureOrigin>),
    /// One that opened.
    Opened,
    /// One that came and can't be shown, and why.
    Unshown(String),
}

/// What a look at text read as it arrives found.
pub enum Look {
    /// It is something other than it shows as, opened as that, for good.
    Is(Detected),
    /// It is in a language, which too little come tells: opened as that,
    /// and looked at again when more has, which may still find a picture,
    /// or text that brings its own looks (colours, a man page).
    IsForNow(Detected),
    /// It is what it shows as (plain text, or the language it shows in),
    /// for good: nothing is looked at again.
    Settled,
    /// What it shows as so far, with too little come to be sure: looked at
    /// again when more has.
    Later,
}

/// Where text read as it arrives comes from: it can't be read again, and
/// what it is shows only once its first bytes are in.
pub trait StreamOrigin: Send {
    /// Looks at what arrived so far (the document took it in): what it is,
    /// or whether to look again. `at_once`: while a look is asked to come
    /// later (see [`Look::Later`]), look now too, whatever came so far; when
    /// that finds plain text, the later look is still to come.
    fn look(&mut self, at_once: bool) -> Look;
}

/// Text read as it arrives, opened anew as what a look found it to be.
pub(crate) struct Reopened {
    /// The same bytes, shown as what they are.
    pub doc: Arc<dyn Document>,
    /// An earlier look found plain text or a language, so the reader may
    /// have moved since: the view stays where it is. The first look's text
    /// is shown from the top.
    pub second_look: bool,
}

/// How standard input's bytes come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    /// Through a pipe (or any stream), still coming: there is no end yet.
    Open,
    /// Through a pipe, and over: nothing more comes.
    Ended,
    /// From a file, read in place: all there, though it may grow as a file
    /// does.
    InPlace,
}

/// Standard input as the app shows it.
pub struct Stream {
    arrival: Arrival,
    /// The language it is highlighted as.
    language: Option<String>,
    /// Its format's name in the info box when it brings its own looks.
    format: Option<&'static str>,
    /// What its text is encoded in, when it is text.
    encoding: Option<TextEncoding>,
    /// Looks at the first bytes once they are in; dropped once it decided.
    detect: Option<Box<dyn StreamOrigin>>,
    /// A look found plain text or a language and asked to look again later.
    looked: bool,
    /// Whether it is a picture, and how that went.
    picture: Picture,
    /// What the info box calls the picture it is (`Image`, `PDF`).
    picture_called: &'static str,
    /// Whether it is standard input, not a pipe named on the command line.
    standard_input: bool,
    /// The spooler that keeps it as it arrives (a pipe); `None` for a file.
    spool: Option<Arc<SpoolStore>>,
    /// What its view says the first time it shows: why it shows as it does.
    said: Option<&'static str>,
    /// For a page, what opens its source, which shows beside its preview.
    source: Option<OpenSource>,
    /// For markdown whose source shows first, what opens its preview beside
    /// it.
    preview: Option<OpenPreview>,
    /// For a page, where its article is found once all of it came.
    article: Option<Arc<dyn super::Origin>>,
    /// For markdown, what holds its text: where its source's headings are
    /// read from.
    markdown: Option<Arc<dyn ByteStore>>,
    /// For what is unpacked as it is read: how it is compressed and how far
    /// it was read, and the compressed file it comes from (`None` for a
    /// pipe or standard input).
    unpacking: Option<(Arc<Unpacking>, Option<PathBuf>)>,
    /// Why it stopped, as few said it, when it did.
    stopped: Option<Arc<str>>,
    /// The reader saw it ended.
    end_seen: bool,
}

/// What the compressed file at `path` shows before it is unpacked: nothing,
/// in an empty store, called by its name.
#[must_use]
pub fn not_unpacked_yet(
    path: &Path,
) -> (Arc<dyn ByteStore>, Arc<dyn Document>, Stream) {
    let store: Arc<dyn ByteStore> = Arc::new(MemStore::new(Vec::new()));
    let doc = Arc::new(StreamDocument::new(Arc::clone(&store), PlainStyler));
    let stream = Stream::new(None, None, None, None)
        .named()
        .unpacking(Arc::default(), Some(path.to_path_buf()));
    (store, doc, stream)
}

impl Stream {
    /// Standard input, shown as `language` or in the looks `format` names:
    /// read as it comes (a pipe) by `spool`, else (`None`) all there (a
    /// file). `detect`, when given, opens it as what its first bytes say,
    /// once they arrived.
    #[must_use]
    pub fn new(
        spool: Option<Arc<SpoolStore>>,
        language: Option<String>,
        format: Option<&'static str>,
        detect: Option<Box<dyn StreamOrigin>>,
    ) -> Stream {
        Stream {
            arrival: if spool.is_some() {
                Arrival::Open
            } else {
                Arrival::InPlace
            },
            language,
            format,
            encoding: None,
            detect,
            looked: false,
            picture: Picture::No,
            picture_called: "Image",
            standard_input: true,
            spool,
            said: None,
            source: None,
            preview: None,
            article: None,
            markdown: None,
            unpacking: None,
            stopped: None,
            end_seen: false,
        }
    }

    /// This stream, whose view says `said` the first time it shows (a page
    /// too large to show as a page, shown as its source, says why).
    #[must_use]
    pub fn saying(self, said: Option<&'static str>) -> Stream {
        Stream { said, ..self }
    }

    /// This stream, text in `encoding` (`None` for what isn't text).
    #[must_use]
    pub fn in_encoding(self, encoding: Option<TextEncoding>) -> Stream {
        Stream { encoding, ..self }
    }

    /// This stream, a page whose source `open` opens: it shows beside the
    /// page.
    #[must_use]
    pub fn with_source(self, open: Option<OpenSource>) -> Stream {
        Stream {
            source: open,
            ..self
        }
    }

    /// This stream, markdown shown as its source, whose preview `open` opens:
    /// it shows beside the source.
    #[must_use]
    pub fn with_preview(self, open: Option<OpenPreview>) -> Stream {
        Stream {
            preview: open,
            ..self
        }
    }

    /// This stream, a page whose article `article` finds, once all of it
    /// came.
    #[must_use]
    pub fn with_article(
        self,
        article: Option<Arc<dyn super::Origin>>,
    ) -> Stream {
        Stream { article, ..self }
    }

    /// This stream, markdown whose text `markdown` holds (`None` for anything
    /// else).
    #[must_use]
    pub fn with_markdown(
        self,
        markdown: Option<Arc<dyn ByteStore>>,
    ) -> Stream {
        Stream { markdown, ..self }
    }

    /// What holds the markdown it shows as text (its source), where that
    /// source's headings are read from; `None` for anything else, and for a
    /// preview still to come.
    pub(super) fn markdown_text(&self) -> Option<&Arc<dyn ByteStore>> {
        self.markdown.as_ref().filter(|_| !self.awaits_preview())
    }

    /// What its view says the first time it shows, taken.
    pub(super) fn take_said(&mut self) -> Option<&'static str> {
        self.said.take()
    }

    /// A stream like this one, whole, for a view beside it (a PDF's text
    /// beside its pages): read once, never again, called as this one is.
    pub(super) fn beside(&self) -> Stream {
        Stream {
            arrival: Arrival::Ended,
            language: None,
            format: None,
            encoding: None,
            detect: None,
            looked: false,
            picture: Picture::No,
            picture_called: self.picture_called,
            standard_input: self.standard_input,
            spool: None,
            said: None,
            source: None,
            preview: None,
            article: None,
            markdown: self.markdown.clone(),
            unpacking: self.unpacking.clone(),
            // Another view of what was seen arriving: at rest.
            stopped: None,
            end_seen: true,
        }
    }

    /// Asks for its bytes up to `upto` (what is shown, or measured): its
    /// spooler reads ahead of the furthest byte asked for, and no further.
    pub(crate) fn want(&self, upto: u64) {
        if let Some(spool) = &self.spool {
            spool.want(upto);
        }
    }

    /// While `all`, asks for all of it, as it comes.
    pub(crate) fn want_all(&self, all: bool) {
        if let Some(spool) = &self.spool {
            spool.want_all(all);
        }
    }

    /// Stops its spooler, if it has one: nothing more of it is read (what
    /// it unpacks or the pipe it reads is let go of).
    pub(crate) fn stop_reading(&self) {
        if let Some(spool) = &self.spool {
            spool.stop();
        }
    }

    /// Whether its spooler holds the program writing it back: it read as
    /// far ahead as it reads, and waits for the reader to read on.
    #[must_use]
    pub(crate) fn holds_back(&self) -> bool {
        self.arriving() && self.spool.as_ref().is_some_and(|s| s.holds_back())
    }

    /// This stream, a pipe named on the command line: what few says of
    /// it calls it by its name, not standard input.
    #[must_use]
    pub fn named(mut self) -> Stream {
        self.standard_input = false;
        self
    }

    /// This stream, unpacked as it is read: `told` says how it is
    /// compressed and how far it was read, `file` the compressed file it
    /// comes from (`None` for a pipe or standard input).
    #[must_use]
    pub fn unpacking(
        mut self,
        told: Arc<Unpacking>,
        file: Option<PathBuf>,
    ) -> Stream {
        self.unpacking = Some((told, file));
        self
    }

    /// How it is compressed, once that is known, and how large it is
    /// compressed: a file's size on disk, else the bytes read so far.
    #[must_use]
    pub(crate) fn compressed(&self) -> Option<(Compression, u64)> {
        let (told, file) = self.unpacking.as_ref()?;
        let size = file
            .as_deref()
            .and_then(|file| std::fs::metadata(file).ok())
            .map_or_else(|| told.taken(), |meta| meta.len());
        Some((told.kind()?, size))
    }

    /// The compressed file it is what holds, when it is one.
    #[must_use]
    pub(crate) fn compressed_file(&self) -> Option<&Path> {
        self.unpacking.as_ref()?.1.as_deref()
    }

    /// Whether it is what a compressed file holds: it shows a file.
    #[must_use]
    pub(crate) fn is_compressed_file(&self) -> bool {
        self.compressed_file().is_some()
    }

    /// What few says of it to the terminal: working while it arrives, done
    /// (or failed, saying why) once it ended, idle once the reader saw that;
    /// nothing for a file it reads (in place, or one compressed that it
    /// unpacks).
    pub(super) fn program_status(&self) -> Option<super::ProgramStatus> {
        use super::ProgramStatus::{Done, Error, Idle, Working};
        match self.arrival {
            _ if self.is_compressed_file() => None,
            Arrival::InPlace => None,
            Arrival::Open => Some(Working),
            Arrival::Ended if self.end_seen => Some(Idle),
            Arrival::Ended => Some(self.stopped.clone().map_or(Done, Error)),
        }
    }

    /// The reader saw it as it is: once it ended, that was seen.
    pub(super) fn end_seen(&mut self) {
        self.end_seen |= self.arrival == Arrival::Ended;
    }

    /// What few calls it when it says something of it: standard input,
    /// or `name`, a pipe's path as given.
    pub(super) fn called(&self, name: &str) -> String {
        if self.standard_input {
            "standard input".to_owned()
        } else {
            name.to_owned()
        }
    }

    /// This stream, a picture: opened already, or opened by `at_the_end`
    /// once all of it is in.
    #[must_use]
    pub fn as_picture(
        mut self,
        at_the_end: Option<Box<dyn PictureOrigin>>,
    ) -> Stream {
        if let Some(origin) = &at_the_end {
            self.picture_called = origin.called();
        }
        self.picture = at_the_end.map_or(Picture::Opened, Picture::Arriving);
        self
    }

    /// What the info box calls the picture it is.
    pub(crate) fn picture_called(&self) -> &'static str {
        self.picture_called
    }

    /// What the info box says of the picture it awaits.
    pub(crate) fn awaited_said(&self) -> &'static str {
        match &self.picture {
            Picture::Arriving(origin) => origin.awaited_said(),
            _ => "arriving…",
        }
    }

    /// The opening beside the viewer of the picture it awaits, when it opens
    /// so.
    pub(super) fn opening(&self) -> Option<Arc<dyn super::Opening>> {
        match &self.picture {
            Picture::Arriving(origin) => origin.opening(),
            _ => None,
        }
    }

    /// Whether it is a picture, shown or still to come.
    #[must_use]
    pub(crate) fn is_picture(&self) -> bool {
        !matches!(self.picture, Picture::No)
    }

    /// Whether it is a picture still to come whole.
    #[must_use]
    pub(crate) fn awaits_picture(&self) -> bool {
        matches!(self.picture, Picture::Arriving(_))
    }

    /// Whether it is a web page still to come whole.
    #[must_use]
    pub(super) fn awaits_page(&self) -> bool {
        matches!(&self.picture, Picture::Arriving(origin) if origin.is_page())
    }

    /// Whether it shows as a preview (a web page's, markdown's) once it came
    /// whole.
    #[must_use]
    pub(crate) fn awaits_preview(&self) -> bool {
        matches!(
            &self.picture,
            Picture::Arriving(origin) if origin.is_preview()
        )
    }

    /// What the picture still to come whole opens as, all of it in now,
    /// opened apart from the one the viewer opens when it shows it; `None`
    /// for no picture to come.
    pub(crate) fn open_arriving_picture(
        &self,
    ) -> Option<Result<Arc<dyn Document>, String>> {
        match &self.picture {
            Picture::Arriving(origin) => Some(origin.open()),
            _ => None,
        }
    }

    /// For a page that came whole: where its article is found.
    #[must_use]
    pub(crate) fn article(&self) -> Option<&Arc<dyn super::Origin>> {
        self.article.as_ref()
    }

    /// Why the picture that came can't be shown, when it can't.
    #[must_use]
    pub(crate) fn unshown(&self) -> Option<&str> {
        match &self.picture {
            Picture::Unshown(reason) => Some(reason),
            _ => None,
        }
    }

    /// What opens the picture still to come whole, taken to open it now.
    pub(super) fn take_arriving_picture(
        &mut self,
    ) -> Option<Box<dyn PictureOrigin>> {
        if !self.awaits_picture() {
            return None;
        }
        match std::mem::replace(&mut self.picture, Picture::Opened) {
            Picture::Arriving(origin) => Some(origin),
            _ => None,
        }
    }

    /// Whether it is still to be looked at again, so it may still turn out
    /// something else than it shows as now (a picture, say).
    #[must_use]
    pub(crate) fn looks_again(&self) -> bool {
        self.detect.is_some()
    }

    /// Whether it is still arriving.
    #[must_use]
    pub(crate) fn arriving(&self) -> bool {
        self.arrival == Arrival::Open
    }

    /// The language it is highlighted as.
    #[must_use]
    pub(crate) fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    /// Its format's name in the info box when it brings its own looks
    /// (`ANSI colours`, `man page`).
    #[must_use]
    pub(crate) fn format(&self) -> Option<&'static str> {
        self.format
    }

    /// What its text is encoded in, when it is text.
    #[must_use]
    pub(crate) fn encoding(&self) -> Option<TextEncoding> {
        self.encoding
    }

    /// Once its document took in what arrived: the text opened anew as what
    /// its first bytes say it is, when that is something else (a language,
    /// colours, a man page, a picture, a table). The first call looks; when
    /// that finds plain text, or a language, with too little come, a later
    /// call looks once more (see [`Look::Later`] and [`Look::IsForNow`]);
    /// after that, calls give nothing.
    pub(crate) fn detect(&mut self) -> Option<Reopened> {
        self.look(false)
    }

    /// [`Stream::detect`], and a look now too while the second one is still
    /// to come: for `-F`, which must decide on what came so far. When it
    /// finds nothing new, the second look still comes.
    pub(crate) fn detect_at_once(&mut self) -> Option<Reopened> {
        self.look(self.looked)
    }

    fn look(&mut self, at_once: bool) -> Option<Reopened> {
        let look = self.detect.as_mut()?.look(at_once);
        let second_look = self.looked;
        let detected = match look {
            Look::Is(detected) => {
                self.detect = None;
                detected
            }
            Look::IsForNow(detected) => {
                self.looked = true;
                detected
            }
            Look::Settled => {
                self.detect = None;
                return None;
            }
            Look::Later => {
                self.looked = true;
                return None;
            }
        };
        self.language = detected.language;
        self.format = detected.format;
        self.encoding = detected.encoding;
        // A picture has no places to carry over: it shows from its top.
        let picture = detected.picture.is_some();
        if let Some(origin) = detected.picture {
            self.picture_called = origin.called();
            self.picture = Picture::Arriving(origin);
        }
        if detected.source.is_some() {
            self.source = detected.source;
            self.article = detected.article;
        }
        Some(Reopened {
            doc: detected.doc,
            second_look: second_look && !picture,
        })
    }
}

/// A start command, `<n>g` or `<n>%` waiting for text still arriving to
/// bring what it looks for. Any key or wheel turn stops it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Awaited {
    /// `+N` or `<n>g`: line `N` once it came and was counted; the last line
    /// if the text ends first.
    Line(u64),
    /// `+/pattern`: the search running (it reads on into what comes) is a
    /// start command's; its match lands on the top row.
    Match,
    /// `<n>%`: that share of the text, once it all came.
    Share(f64),
    /// A mark (`mark`, `None` for the place before a jump) whose place lies
    /// past what came so far (what a compressed file shown again holds is
    /// unpacked anew): it, once the text reaches it.
    Spot { spot: Spot, mark: Option<char> },
}

impl App {
    /// Whether the current file is text still arriving: it has no end yet.
    pub(super) fn arriving(&self) -> bool {
        self.file().stream.as_ref().is_some_and(Stream::arriving)
    }

    /// Whether the current file is text that came through a pipe and
    /// ended: it can't grow any more.
    pub(super) fn arrived_in_full(&self) -> bool {
        self.file()
            .stream
            .as_ref()
            .is_some_and(|s| s.arrival == Arrival::Ended)
    }

    /// `+N`, or `<n>g` past what came, on text still arriving: waits for
    /// line `n` (at once when it is there already).
    pub(super) fn await_line(&mut self, n: u64) {
        self.awaited = Some(Awaited::Line(n));
        self.look_for_line();
    }

    /// `+/pattern` on text still arriving: searches what came, and reads on
    /// into what comes while that has no match, which lands on the top row.
    /// A pattern that does not compile is said, as for any search.
    pub(super) fn await_match(
        &mut self,
        pattern: &str,
        out: &mut Vec<Command>,
    ) {
        let Some(query) = self.compile_search(pattern, Direction::Forward)
        else {
            return;
        };
        self.awaited = Some(Awaited::Match);
        self.search_arriving(query, Anchor::start(BlockId(0)), false, out);
    }

    /// A mark (`mark`, `None` for the place before a jump) at `spot`: when
    /// its place lies past what came of text still arriving, it waits for
    /// the text to reach it, reading on, and says so; whether it waits.
    pub(super) fn await_spot(
        &mut self,
        spot: Spot,
        mark: Option<char>,
    ) -> bool {
        if !self.arriving() || self.reached(spot) {
            return false;
        }
        self.awaited = Some(Awaited::Spot { spot, mark });
        self.notice(waiting_for_spot(mark));
        true
    }

    /// Whether the current file's text reaches `spot`: a place in text once
    /// the block it lies in came; any other once all of it came.
    fn reached(&self, spot: Spot) -> bool {
        match spot {
            Spot::Text(at) => {
                self.file().doc.block_holding(at.block).is_some()
            }
            _ => !self.arriving(),
        }
    }

    /// A waiting mark goes to its place once the text reaches it (on the
    /// top row while more may come), or stays where it is once the text
    /// ended before it.
    fn look_for_spot(&mut self) {
        let Some(Awaited::Spot { spot, mark }) = self.awaited else {
            return;
        };
        let reached = self.reached(spot);
        if !reached && self.arriving() {
            return;
        }
        self.awaited = None;
        self.clear_notice(&waiting_for_spot(mark));
        match spot {
            Spot::Text(at) if reached && self.arriving() => {
                self.land_on_top(at)
            }
            _ if reached => {
                self.go_to_spot(spot);
                self.finish_scroll();
            }
            _ => {}
        }
    }

    /// `<n>%` on text still arriving: that share of all of it, once all of
    /// it came (until then its end is not known).
    pub(super) fn await_share(&mut self, share: f64) {
        self.awaited = Some(Awaited::Share(share));
        self.notice(READING_TO_THE_END);
    }

    /// A key or the wheel: a start command, `<n>g` or `<n>%` still waiting
    /// stops, and a start search with it; whether one was waiting.
    pub(super) fn stop_awaiting(&mut self) -> bool {
        match self.awaited.take() {
            Some(Awaited::Match) => {
                self.search.cancel_find();
                true
            }
            Some(_) => true,
            None => false,
        }
    }

    /// Shows the match at `target` of a waiting start search: on the top row
    /// while the text still arrives, else as a jump that lands at once, as a
    /// file's start command does. Whether it was one.
    pub(super) fn land_awaited_match(&mut self, target: Anchor) -> bool {
        if self.awaited != Some(Awaited::Match) {
            return false;
        }
        self.awaited = None;
        if self.arriving() {
            self.land_on_top(target);
        } else {
            self.jump_to(target);
            self.finish_scroll();
        }
        true
    }

    /// The search a start command waited for found nothing: the wait is
    /// over.
    pub(super) fn start_search_over(&mut self) {
        if self.awaited == Some(Awaited::Match) {
            self.awaited = None;
        }
    }

    /// Puts `target`, which a start command waited for, on the top row:
    /// even at the end of what came so far, since more comes below it.
    /// Nothing moves the view when it does. At once: a glide would stop at
    /// the last full screen.
    pub(super) fn land_on_top(&mut self, target: Anchor) {
        self.kept_line = None;
        self.finish_scroll();
        self.cancel_pulse();
        let before = self.file().viewport.top();
        let spot = self.spot_at(before);
        let fv = self.file_mut();
        fv.prev_pos = Some(spot);
        fv.viewport = Viewport::at(target, fv.viewport.height());
        self.travel = if target < before {
            Direction::Backward
        } else {
            Direction::Forward
        };
        self.landing = Some(Landing {
            target,
            top: target,
        });
        self.dirty = true;
    }

    /// The text grew, was counted further or ended: whether what a wait or
    /// a search reading on looks for is there now.
    fn look_for_awaited(&mut self, out: &mut Vec<Command>) {
        self.land_on_kept_line();
        self.look_for_line();
        self.look_for_share();
        self.look_for_spot();
        self.read_on(out);
    }

    /// A waiting `+N` or `<n>g` goes to its line once it is counted (on the
    /// top row while more may come), or to the last line once the text
    /// ended shorter and all of it is counted. Once the text ended it lands
    /// at once, as a file's start command does.
    pub(super) fn look_for_line(&mut self) {
        let Some(Awaited::Line(n)) = self.awaited else {
            return;
        };
        let doc = &self.file().doc;
        let arriving = self.arriving();
        match doc.block_for_line(n.max(1)) {
            Some(block) if arriving => {
                self.awaited = None;
                self.clear_notice(&waiting_for_line(n));
                self.land_on_top(Anchor::start(block));
            }
            found
                if found.is_some()
                    || (!arriving && doc.total_lines().is_some()) =>
            {
                self.awaited = None;
                self.clear_notice(&waiting_for_line(n));
                self.goto_line(n);
                self.finish_scroll();
            }
            _ => {}
        }
    }

    /// A waiting `<n>%` goes to its share of the text once all of it came.
    fn look_for_share(&mut self) {
        let Some(Awaited::Share(share)) = self.awaited else {
            return;
        };
        if self.arriving() {
            return;
        }
        self.awaited = None;
        self.clear_notice(READING_TO_THE_END);
        self.move_jump(|v, p| v.to_fraction(p, share));
    }

    /// Asks each spooler for what the reader needs. The current file's
    /// reads on to its end while something waits for more of it: `+N`,
    /// `<n>g` or `<n>%` waiting, the view kept at the end (`G`, `F`), the
    /// line kept from a text the `LESSOPEN` preprocessor made anew, a
    /// picture that shows only whole. A search reading on (`+/pattern`
    /// too) asks for what it searched without a match, so the spooler reads
    /// only its read-ahead past that. Otherwise, and for every other file,
    /// only what is shown is asked for (each frame asks for its own), and the
    /// spooler reads ahead of it.
    pub(super) fn pace_reading(&self) {
        let wants_all = self.follow.keeps_the_end()
            || matches!(
                self.awaited,
                Some(
                    Awaited::Line(_)
                        | Awaited::Share(_)
                        | Awaited::Spot { .. }
                )
            )
            || self.kept_line.is_some();
        let searched = self.search.searched_without_a_match();
        for (i, fv) in self.files.iter().enumerate() {
            if let Some(stream) = &fv.stream {
                let current = i == self.current;
                if let (true, Some(upto)) = (current, searched) {
                    stream.want(upto);
                }
                stream.want_all(
                    current && (wants_all || stream.awaits_picture()),
                );
            }
        }
    }

    /// `G` on text still arriving goes to what is the end now, and stays
    /// at the end while more comes, until the view is moved away.
    pub(super) fn stay_at_the_end(&mut self) {
        if self.arriving() {
            self.follow.pin();
        }
    }

    /// More of `file` arrived.
    pub(super) fn on_stream_grew(
        &mut self,
        file: usize,
        out: &mut Vec<Command>,
    ) {
        self.take_in_arrived(file, out);
    }

    /// `file`'s spool `spool` ended, `error` saying why when a read failed:
    /// what came last is taken in, and the end is known from now on, when
    /// `spool` is the one its text is read from. Nothing more can come, so
    /// the view no longer waits at the end for it.
    pub(super) fn on_stream_ended(
        &mut self,
        file: usize,
        spool: SpoolId,
        error: Option<String>,
        out: &mut Vec<Command>,
    ) {
        self.take_in_arrived(file, out);
        let Some(stream) =
            self.files.get_mut(file).and_then(|f| f.stream.as_mut())
        else {
            return;
        };
        // The end of another spool is another text's: one the view showed
        // before it was read anew (the `LESSOPEN` preprocessor run again, a
        // compressed file unpacked again), told before its spooler stopped.
        if !stream.spool.as_ref().is_some_and(|own| own.id() == spool) {
            return;
        }
        stream.arrival = Arrival::Ended;
        // Nothing more is read: the spooler's handle goes, so a picture
        // that opens keeps nothing of the stream it came through.
        stream.spool = None;
        let picture = stream.take_arriving_picture();
        if file == self.current {
            self.follow.stop();
        }
        if let Some(reason) = &error {
            let fv = &mut self.files[file];
            let what = fv.stream.as_ref().map(|s| s.called(&fv.name));
            let what = what.unwrap_or_else(|| fv.name.clone());
            let said = format!("Reading {what} stopped: {reason}");
            if let Some(stream) = fv.stream.as_mut() {
                stream.stopped = Some(said.as_str().into());
            }
            self.error(said);
        }
        match (picture, error) {
            (Some(picture), None) => {
                let picture = picture.arrived().unwrap_or(picture);
                self.arrived_picture(file, picture, out);
            }
            (Some(picture), error) => {
                self.open_arrived_picture(file, &*picture, error, out)
            }
            (None, _) => {}
        }
        if file == self.current {
            self.look_for_awaited(out);
        }
        self.dirty = true;
    }

    /// `picture`, all of it in: opened now, or, while it opens beside the
    /// viewer (a page, read and lowered), awaited, to come in once that is
    /// done as a picture standard input brought whole does.
    fn arrived_picture(
        &mut self,
        file: usize,
        picture: Box<dyn PictureOrigin>,
        out: &mut Vec<Command>,
    ) {
        let Some(opening) =
            picture.opening().filter(|opening| !opening.is_done())
        else {
            self.open_arrived_picture(file, &*picture, None, out);
            return;
        };
        let fv = &mut self.files[file];
        if let Some(stream) = fv.stream.as_mut() {
            stream.picture = Picture::Arriving(picture);
        }
        fv.opening = Some(opening);
        fv.awaited = false;
        self.await_openings(out);
    }

    /// Takes in what arrived of `file` since the last time, through its
    /// document. What arrived may say the text is something else (a
    /// language, colours, a man page, a table): then it is opened as that,
    /// over the same bytes. A view at the end (following, or `G`) moves to
    /// the new end.
    fn take_in_arrived(&mut self, file: usize, out: &mut Vec<Command>) {
        let Some(fv) = self.files.get_mut(file) else {
            return;
        };
        let Some(stream) = fv.stream.as_mut() else {
            return;
        };
        // Bytes are only ever added.
        let grew = fv.doc.refresh() != Refresh::Unchanged;
        if let Some(reopened) = stream.detect() {
            self.open_arrived_as(file, reopened, out);
        } else if grew {
            self.arrived(file, out);
        } else {
            return;
        }
        if file != self.current {
            return;
        }
        if self.follow.keeps_the_end() {
            self.finish_scroll();
            self.show_the_end();
        }
        self.look_for_awaited(out);
    }

    /// `file`, a picture, ended: whole, it opens as the picture, in place of
    /// what showed while it came. One a read cut short (`error`), or that
    /// can't be read, says why in its place instead (and in the status row,
    /// unless the read error was said there).
    pub(super) fn open_arrived_picture(
        &mut self,
        file: usize,
        picture: &dyn PictureOrigin,
        error: Option<String>,
        out: &mut Vec<Command>,
    ) {
        let read_failed = error.is_some();
        let opened = error.map_or_else(|| picture.open(), Err);
        let shown = match opened {
            Ok(doc) => {
                // What showed while it came has no blocks: nothing to carry.
                let reopened = Reopened {
                    doc,
                    second_look: false,
                };
                self.open_arrived_as(file, reopened, out);
                self.pages_beside_their_text(file);
                self.files[file].offer_its_source();
                self.files[file].said = picture.said();
                // A page shows from its main content, as one from a file
                // does, or as its article when asked; a preview `v` opened,
                // from where its source was.
                if file == self.current {
                    match self.files[file].mapped_to.take() {
                        Some(byte) => self.show_source_byte(byte),
                        None => {
                            self.open_at_main_content();
                            self.open_as_the_article(out);
                        }
                    }
                }
                Picture::Opened
            }
            Err(reason) => {
                if !read_failed {
                    let name = &self.files[file].name;
                    self.error(format!("Can't show {name}: {reason}"));
                }
                Picture::Unshown(reason)
            }
        };
        let opened = matches!(shown, Picture::Opened);
        if let Some(stream) = self.files[file].stream.as_mut() {
            stream.picture = shown;
        }
        // A PDF the terminal draws no pages of shows its text, as one from a
        // file does.
        if opened && file == self.current {
            self.prefer_text_without_graphics(out);
        }
    }

    /// `file`, a PDF that came through a stream and shows its pages now, has
    /// its text beside them, shown from the same place on a page, read
    /// from the same reading of the file. A book of text alone has nothing
    /// beside it.
    fn pages_beside_their_text(&mut self, file: usize) {
        let fv = &mut self.files[file];
        let (Some(book), Some(stream)) =
            (fv.book.clone(), fv.stream.as_ref())
        else {
            return;
        };
        if book.shows() != BookView::Pages {
            return;
        }
        let like = stream.beside();
        let open: OpenView = Box::new(move || {
            let doc = book
                .view(BookView::Text)
                .ok_or(Unopened::Never("it has no text"))?;
            let text = FileView::new(String::new(), doc);
            Ok(text.with_stream(like.beside()))
        });
        let names = ViewNames {
            this: View::Preview,
            other: View::Source,
        };
        fv.other = Some(OtherView::unopened(names, open).carrying_pages());
    }

    /// `file`'s text is opened anew as `reopened` says, the same bytes shown
    /// as what they turned out to be: from the top, as a file is, after the
    /// first look; after a second one where the reader is, with the marks,
    /// the last search's match and a running search where they were (each
    /// place in the old text goes to where its byte shows in the new one),
    /// from the left edge (its lines are as long as they show now).
    pub(super) fn open_arrived_as(
        &mut self,
        file: usize,
        reopened: Reopened,
        out: &mut Vec<Command>,
    ) {
        let current = file == self.current;
        if current {
            // The glide's rows and a flash's cells belong to the text as it
            // was.
            self.finish_scroll();
            self.cancel_pulse();
            self.redraw = true;
        }
        let fv = &mut self.files[file];
        fv.highlighter = None;
        let old = std::mem::replace(&mut fv.doc, reopened.doc);
        fv.forget_headings();
        fv.table_anew(false);
        fv.pages_anew();
        fv.words = fv.doc.wraps_at_words();
        fv.rendered = fv.doc.rendered();
        fv.pictures_anew();
        fv.tables_anew();
        let new = Arc::clone(&fv.doc);
        let keep = reopened.second_look;
        let carry = |at| carried(&*old, &*new, at);
        let height = fv.viewport.height();
        let top = keep.then(|| carry(fv.viewport.top()));
        fv.viewport = match top {
            Some(top) => Viewport::at(top, height),
            None => super::file::opening_viewport(&*new, height),
        };
        if keep {
            // Only a place in text has a byte to go by.
            for (name, spot) in fv.marks.as_slice().to_vec() {
                fv.marks.move_to(name, spot.text_moved(carry));
            }
            fv.prev_pos = fv.prev_pos.map(|spot| spot.text_moved(carry));
            fv.hscroll = 0;
        } else {
            // Nothing is carried: a mark, or the place before a jump, of a
            // kind it no longer is (made while a PDF opened, or in text that
            // turned out a picture) goes.
            let _ = fv.recheck_marks(Lines::ReadAnew);
            if current && fv.marks.is_empty() {
                self.anim.finish_marks_slide();
            }
        }
        let fv = &mut self.files[file];
        fv.image.document_changed();
        fv.estimate = LineEstimate::default();
        fv.styled = 0;
        fv.styling_failure = None;
        fv.styling_stopped = false;
        if keep && current {
            self.search.carry(|m| carried_match(&*old, &*new, m), carry);
        }
        self.arrived(file, out);
        if let Some(top) = top.filter(|_| current) {
            self.with_view(|v, p| v.goto(p, top));
        }
        if keep && current {
            // A running search goes on in the new text (one reading on
            // carried where it goes on from).
            self.resume_search(out);
        }
    }

    /// Takes `text` off the bottom row, if it is the message there.
    pub(super) fn clear_notice(&mut self, text: &str) {
        if self.message.as_ref().is_some_and(|m| m.text == text) {
            self.message = None;
        }
    }

    /// More of `file` arrived after its old end: its lines are counted on
    /// from there and laid out again (its last line may have grown). A file
    /// not shown yet is counted when it first is. A glide goes on: the rows
    /// before the old end are as they were.
    fn arrived(&mut self, file: usize, out: &mut Vec<Command>) {
        if file == self.current {
            self.reloaded(Change::Appended, out);
            return;
        }
        let fv = &mut self.files[file];
        fv.counter = None;
        fv.indexed = None;
        fv.layouts.clear();
        fv.grown();
        if fv.shown {
            out.push(Command::RestartIndexing { file });
        }
    }
}

/// What `<n>%` on text still arriving says while it waits for the end.
const READING_TO_THE_END: &str = "Reading to the end…";

/// What `<n>g` past what came says while it waits for line `n`.
/// What a mark waiting for its place says: `mark`'s, or the place before a
/// jump's.
fn waiting_for_spot(mark: Option<char>) -> String {
    match mark {
        Some(mark) => format!("Reading on to mark '{mark}'…"),
        None => "Reading on to the place before the jump…".to_owned(),
    }
}

pub(super) fn waiting_for_line(n: u64) -> String {
    format!("Waiting for line {n}…")
}

/// Where a place held in `doc`'s text before it grew is in it now: where it
/// was while its block still starts a block, else at its byte, in the block
/// that holds that byte now.
pub(super) fn moved(doc: &dyn Document, at: Anchor) -> Anchor {
    match doc.block_holding(at.block) {
        Some(block) if block == at.block => at,
        _ => carried(doc, doc, at),
    }
}

/// Where match `m` in `doc`'s text before it grew is now (see [`moved`]);
/// `None` when it no longer lies in one block.
pub(super) fn moved_match(doc: &dyn Document, m: Match) -> Option<Match> {
    match doc.block_holding(m.anchor.block) {
        Some(block) if block == m.anchor.block => Some(m),
        _ => carried_match(doc, doc, m),
    }
}

/// Where `at`, a place in `old`'s text, is in `new`'s, over the same bytes:
/// where the byte it shows shows now. The start of its block when either
/// can't tell. A place in no block of `new` (a table's header, which is
/// pinned above its rows) goes to the start of the block holding it (the
/// table's first row).
fn carried(old: &dyn Document, new: &dyn Document, at: Anchor) -> Anchor {
    let to = old
        .byte_at(at)
        .and_then(|byte| new.anchor_at(byte))
        .unwrap_or(Anchor::start(at.block));
    match new.block_holding(to.block) {
        Some(block) if block != to.block => Anchor::start(block),
        _ => to,
    }
}

/// Where match `m` in `old`'s text is in `new`'s, over the same bytes: from
/// where its first byte shows to where its last one ends; `None` when either
/// can't tell, or it no longer lies in one block.
fn carried_match(
    old: &dyn Document,
    new: &dyn Document,
    m: Match,
) -> Option<Match> {
    let to_new = |offset| {
        let at = Anchor {
            block: m.anchor.block,
            offset,
        };
        new.anchor_at(old.byte_at(at)?)
    };
    let start = to_new(m.anchor.offset)?;
    let end = to_new(m.anchor.offset.saturating_add(m.len))?;
    (start.block == end.block).then(|| Match {
        anchor: start,
        len: end.offset.saturating_sub(start.offset),
    })
}

impl FileView {
    /// A page standard input (or a pipe, or a compressed file) brought, shown
    /// as its preview: its source beside it, its bytes highlighted, opened
    /// the first time it is asked for, each shown from the line of the source
    /// the other shows; and its article, found when first asked for.
    pub(super) fn offer_its_source(&mut self) {
        if self.rendered.is_none() || self.is_article {
            return;
        }
        let Some(stream) = &self.stream else {
            return;
        };
        if self.article.is_none()
            && let Some(article) = stream.article.clone()
        {
            self.article = Some(super::article::Article::Unfound(article));
        }
        if self.other.is_some() {
            return;
        }
        let Some(source) = stream.source.clone() else {
            return;
        };
        let like = stream.beside();
        let open: OpenView = Box::new(move || {
            Ok(FileView::new(String::new(), source()?)
                .with_stream(like.beside()))
        });
        let names = ViewNames {
            this: View::Preview,
            other: View::Source,
        };
        self.other = Some(
            OtherView::unopened(names, open).carrying_through_the_source(),
        );
    }

    /// Markdown a compressed file holds, shown as its source first: its
    /// preview beside it, read and lowered the first time it is asked for,
    /// once all of it came; each shown from the line of the source the other
    /// shows.
    pub(super) fn offer_its_preview(&mut self) {
        if self.other.is_some() || self.rendered.is_some() {
            return;
        }
        let Some(stream) = &self.stream else {
            return;
        };
        let Some(preview) = stream.preview.clone() else {
            return;
        };
        let like = stream.beside();
        let open: OpenView = Box::new(move || {
            Ok(match preview()? {
                Preview::Open(doc) => FileView::new(String::new(), doc)
                    .with_stream(like.beside()),
                // Read and lowered beside the viewer: it comes in once that
                // is done.
                Preview::Opening(nothing, opening) => {
                    FileView::new(String::new(), nothing)
                        .with_stream(like.beside().as_picture(Some(opening)))
                }
            })
        });
        let names = ViewNames {
            this: View::Source,
            other: View::Preview,
        };
        self.other = Some(
            OtherView::unopened(names, open).carrying_through_the_source(),
        );
    }
}
