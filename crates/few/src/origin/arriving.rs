//! A picture (or a PDF, or a page) still arriving through standard input:
//! nothing of it shows until all of it is in, and then it opens as the
//! picture it is (the PDF as its pages, the page as its preview, read and
//! lowered beside the viewer).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Document, Flow, LineNumber,
    Match, Query, Refresh, StyledLine,
};
use few_fmt_image::ImageFormat;
use few_fmt_pdf::has_header;
use few_format::{
    Format, Input, OpenCx, OpenError, TextEncoding, stream_head,
};
use few_stream::ByteStore;

use super::opening::{
    DocumentOpening, OpeningDocument, OpeningPicture, Opens,
};
use super::{
    BookKind, Highlighting, NOT_A_DJVU, NOT_A_PDF, OpenedDocument, Page,
    article_reason, encoding_of, find_article, open_reason, open_stream,
    source_of,
};
use crate::app::{
    LookError, OpenPreview, OpenSource, Opening, Origin, PictureOrigin,
    Preview, Stamp, Unopened,
};

/// Why a preview asked for before all of its markdown came isn't shown yet.
const STILL_ARRIVING: &str = "it is still arriving";

/// What shows of a picture still arriving: nothing (it has no blocks),
/// while it takes in what arrives, as text would.
pub(super) struct ArrivingPicture {
    store: Arc<dyn ByteStore>,
}

impl ArrivingPicture {
    pub(super) fn new(store: Arc<dyn ByteStore>) -> ArrivingPicture {
        ArrivingPicture { store }
    }
}

impl Document for ArrivingPicture {
    fn first(&self) -> Option<BlockId> {
        None
    }
    fn last(&self) -> Option<BlockId> {
        None
    }
    fn next(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    fn prev(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    /// There are no blocks: never asked for one.
    fn block(&self, _: BlockId) -> Arc<Block> {
        Arc::new(Block::Line(StyledLine::default()))
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        None
    }
    fn fraction(&self, _: BlockId) -> f64 {
        1.0
    }
    fn line_number(&self, _: BlockId) -> LineNumber {
        LineNumber::NotApplicable
    }
    fn block_for_line(&self, _: u64) -> Option<BlockId> {
        None
    }
    fn total_lines(&self) -> Option<u64> {
        None
    }
    fn len_bytes(&self) -> u64 {
        self.store.len()
    }
    fn is_complete(&self) -> bool {
        self.store.is_complete()
    }
    /// The only refresh of the stream's store while the picture arrives.
    fn refresh(&self) -> Refresh {
        self.store.refresh().unwrap_or(Refresh::Unchanged)
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
}

/// What opens once all of a stream is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AtTheEnd {
    /// A picture.
    Picture,
    /// A book (a PDF, as its pages).
    Book(BookKind),
    /// A page, as its preview.
    Html,
    /// A markdown file, as its preview.
    Markdown,
}

impl AtTheEnd {
    /// What `opened`, a picture, a book or a page found among a stream's
    /// first bytes, opens as.
    pub(super) fn of(opened: &OpenedDocument) -> AtTheEnd {
        if let Some(kind) = opened.book {
            AtTheEnd::Book(kind)
        } else if opened.markdown {
            AtTheEnd::Markdown
        } else if opened.html {
            AtTheEnd::Html
        } else {
            AtTheEnd::Picture
        }
    }
}

/// The picture (or the PDF, or the page) standard input, a pipe or a
/// compressed file brings, once all of it is in.
pub(super) struct StdinPicture {
    /// What the stream is called.
    name: String,
    /// The name its bytes would have as a file (a compressed file's, less
    /// its suffix), which tells some pictures apart.
    hint: Option<PathBuf>,
    store: Arc<dyn ByteStore>,
    kind: AtTheEnd,
    /// How a page shows: as its preview, in these looks.
    highlighting: Highlighting,
}

impl StdinPicture {
    /// What opens what `store` brings, of `kind`, through the stream called
    /// `name`, whose bytes would be called `hint` as a file, as
    /// `highlighting` shows inputs.
    pub(super) fn over(
        name: &str,
        hint: Option<&Path>,
        store: &Arc<dyn ByteStore>,
        kind: AtTheEnd,
        highlighting: &Highlighting,
    ) -> Box<dyn PictureOrigin> {
        Box::new(StdinPicture {
            name: name.to_owned(),
            hint: hint.map(Path::to_path_buf),
            store: Arc::clone(store),
            kind,
            highlighting: highlighting.clone(),
        })
    }

    /// The page (or markdown) it brought, as few kept it.
    fn page(&self) -> PageSource {
        let hint = self.hint.as_deref();
        let page = if self.kind == AtTheEnd::Markdown {
            Page::Markdown
        } else {
            Page::Html
        };
        PageSource::new(
            &self.name,
            hint,
            &self.store,
            &self.highlighting,
            page,
        )
    }
}

impl PictureOrigin for StdinPicture {
    fn open(&self) -> Result<Arc<dyn Document>, String> {
        let input = Input::Stream {
            store: Arc::clone(&self.store),
            name: self.name.clone(),
            hint: self.hint.clone(),
        };
        let opened = match self.kind {
            AtTheEnd::Picture => ImageFormat.open(input, &OpenCx::default()),
            // Named a PDF before anything came: one that doesn't start as one
            // isn't damaged.
            AtTheEnd::Book(BookKind::Pdf)
                if !stream_head(&*self.store)
                    .is_ok_and(|head| has_header(&head)) =>
            {
                return Err(NOT_A_PDF.to_owned());
            }
            // So a DjVu.
            AtTheEnd::Book(BookKind::Djvu)
                if !stream_head(&*self.store)
                    .is_ok_and(|head| few_fmt_djvu::is_djvu(&head)) =>
            {
                return Err(NOT_A_DJVU.to_owned());
            }
            AtTheEnd::Book(kind) => kind.open(input, &self.highlighting),
            AtTheEnd::Html | AtTheEnd::Markdown => {
                let page = self.page();
                return OpeningPicture::new(page.start(), Some(page)).open();
            }
        };
        opened.map_err(|e| open_reason(&e))
    }

    /// A page is read and lowered beside the viewer, which takes longer the
    /// larger it is.
    fn arrived(&self) -> Option<Box<dyn PictureOrigin>> {
        matches!(self.kind, AtTheEnd::Html | AtTheEnd::Markdown).then(|| {
            let page = self.page();
            Box::new(OpeningPicture::new(page.start(), Some(page)))
                as Box<dyn PictureOrigin>
        })
    }

    fn called(&self) -> &'static str {
        match self.kind {
            AtTheEnd::Picture => "Image",
            AtTheEnd::Book(kind) => kind.called(),
            AtTheEnd::Html => "HTML",
            AtTheEnd::Markdown => "Markdown",
        }
    }

    /// Markdown is no web page: it has no article to wait for.
    fn is_page(&self) -> bool {
        self.kind == AtTheEnd::Html
    }

    fn is_preview(&self) -> bool {
        matches!(self.kind, AtTheEnd::Html | AtTheEnd::Markdown)
    }
}

/// A page a stream brought, as few kept it: read and lowered beside the
/// viewer, or, too large to show as a page, shown as its source over the same
/// bytes.
#[derive(Clone)]
pub(super) struct PageSource {
    /// What the stream is called.
    name: String,
    /// The name its bytes would have as a file (a compressed page's, less its
    /// suffix): its pictures and links are looked for beside it.
    hint: Option<PathBuf>,
    store: Arc<dyn ByteStore>,
    highlighting: Highlighting,
    /// What it is a preview of.
    page: Page,
}

impl PageSource {
    /// The `page` `store` holds, brought by the stream called `name`, whose
    /// bytes would be called `hint` as a file, shown as `highlighting` says.
    pub(super) fn new(
        name: &str,
        hint: Option<&Path>,
        store: &Arc<dyn ByteStore>,
        highlighting: &Highlighting,
        page: Page,
    ) -> PageSource {
        PageSource {
            name: name.to_owned(),
            hint: hint.map(Path::to_path_buf),
            store: Arc::clone(store),
            highlighting: highlighting.clone(),
            page,
        }
    }

    /// The stream, to read.
    fn input(&self) -> Input {
        Input::Stream {
            store: Arc::clone(&self.store),
            name: self.name.clone(),
            hint: self.hint.clone(),
        }
    }

    /// Starts reading and lowering the page beside the viewer, all of it in,
    /// and waits a moment for it: a small one is open when this returns.
    pub(super) fn start(&self) -> Arc<DocumentOpening> {
        let format = self.page.format(&self.highlighting);
        // Markdown is text, in the encoding its start tells (or the one
        // named); a web page tells its own.
        let cx = OpenCx {
            encoding: match self.page {
                Page::Html => TextEncoding::UTF_8,
                Page::Markdown => {
                    encoding_of(&*self.store, &self.highlighting)
                }
            },
        };
        let open = move |input| format.open(input, &cx);
        let opening =
            DocumentOpening::start(self.page.opens(), self.input(), open);
        opening.opens_soon();
        opening
    }

    /// What opens the page's source: its bytes, highlighted as its markup.
    pub(super) fn source(&self) -> OpenSource {
        let page = self.clone();
        Arc::new(move || {
            let highlighting =
                page.highlighting.in_language(page.page.source_language());
            let head = stream_head(&*page.store)
                .map_err(|e| few_stream::io_reason(&e))?;
            let (hint, store) =
                (page.hint.as_deref(), Arc::clone(&page.store));
            open_stream(&page.name, hint, store, &head, &highlighting, false)
                .map(|source| source.doc)
                .map_err(|e| open_reason(&e))
        })
    }

    /// What opens the preview of markdown whose source shows first: read and
    /// lowered beside the viewer once all of it came (asked for before, it
    /// says it is still arriving), open when that takes no more than a
    /// moment; none when it is too large to show as one.
    pub(super) fn preview(&self) -> OpenPreview {
        let page = self.clone();
        Arc::new(move || {
            if !page.store.is_complete() {
                return Err(Unopened::Now(STILL_ARRIVING.to_owned()));
            }
            let opening = page.start();
            if !opening.is_done() {
                let nothing =
                    Arc::new(OpeningDocument::new(page.store.len()));
                let opens = OpeningPicture::new(opening, Some(page.clone()));
                return Ok(Preview::Opening(nothing, Box::new(opens)));
            }
            match opening.take() {
                Some(Ok(doc)) => Ok(Preview::Open(doc)),
                Some(Err(OpenError::TooLarge(_))) => {
                    Err(Unopened::Never(page.page.too_large()))
                }
                Some(Err(e)) => Err(Unopened::Now(open_reason(&e))),
                None => {
                    Err(Unopened::Now("it was opened already".to_owned()))
                }
            }
        })
    }

    /// Where the page's article is found: in its bytes, all of them in by
    /// then; markdown has none.
    pub(super) fn article(&self) -> Option<Arc<dyn Origin>> {
        (self.page == Page::Html).then(|| {
            Arc::new(StreamArticle {
                page: self.clone(),
                opening: Mutex::new(None),
            }) as Arc<dyn Origin>
        })
    }

    /// What the page opened as, `found`: its preview, or for one too large to
    /// show as a page its source, which says why.
    pub(super) fn opened(
        &self,
        found: Result<Arc<dyn Document>, OpenError>,
    ) -> Result<OpenedDocument, OpenError> {
        match found {
            Err(OpenError::TooLarge(_)) => {
                source_of(&self.input(), &self.highlighting, self.page)
            }
            found => found.map(|doc| OpenedDocument {
                html: true,
                markdown: self.page == Page::Markdown,
                ..OpenedDocument::of(doc)
            }),
        }
    }
}

/// The article of a page a stream brought (piped, redirected or compressed),
/// found in the bytes kept once all of them came, as a file's article is
/// found in the file (see [`Origin::article`]); never read anew: its bytes
/// don't change.
struct StreamArticle {
    page: PageSource,
    /// The finding under way beside the viewer, until what it found is taken.
    opening: Mutex<Option<Arc<DocumentOpening>>>,
}

impl StreamArticle {
    fn lock(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<Arc<DocumentOpening>>> {
        self.opening.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Origin for StreamArticle {
    /// The bytes never change: what they are stays.
    fn stamp(&self) -> Result<Stamp, LookError> {
        Ok(Stamp {
            len: self.page.store.len(),
            modified: None,
            identity: None,
        })
    }

    /// Found beside the viewer, unless found within a moment.
    fn open(&self) -> Result<Arc<dyn Document>, String> {
        let settings =
            self.page.highlighting.html.clone().unwrap_or_default();
        let find = move |input| find_article(input, &settings);
        let opening =
            DocumentOpening::start(Opens::Article, self.page.input(), find);
        if !opening.opens_soon() {
            *self.lock() = Some(opening);
            return Ok(Arc::new(OpeningDocument::new(self.page.store.len())));
        }
        let found = opening.take().unwrap_or(Err(OpenError::NoFormat));
        found.map_err(article_reason)
    }

    fn opening(&self) -> Option<Arc<dyn Opening>> {
        self.lock()
            .clone()
            .map(|opening| opening as Arc<dyn Opening>)
    }

    fn opened(&self) -> Option<Result<Arc<dyn Document>, String>> {
        let opening = {
            let mut opening = self.lock();
            if !opening.as_ref()?.is_done() {
                return None;
            }
            opening.take()?
        };
        Some(opening.take()?.map_err(article_reason))
    }
}
