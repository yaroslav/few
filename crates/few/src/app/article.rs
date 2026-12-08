//! A web page's article alone, as a reader view shows it: its navigation,
//! sidebars, banners and footers left out, its title above. `a` flips a page
//! between its full preview and its article, each a view of its own (its own
//! place, marks and search), the source beside both. The article is found
//! beside the viewer the first time it is asked for, then kept; a page where
//! none is found says so and stays as it is. `--article` shows a page's
//! article the first time the page shows.

use std::sync::Arc;

use super::opening::Awaited;
use super::reload::{LookError, Origin, Stamp};
use super::views::{OtherView, Switch};
use super::{App, Command, FileView};
use crate::origin::article_said;

/// What `a` says while a page's article is found beside the viewer.
const FINDING: &str = "Finding the article…";

/// What a page's preview knows of its article; the article's view keeps the
/// full page here.
pub(super) enum Article {
    /// Not looked for yet: `origin` finds it.
    Unfound(Arc<dyn Origin>),
    /// Being found beside the viewer by `origin`, the file read when it was
    /// `stamp`: shown once found, while the page is.
    Finding {
        origin: Arc<dyn Origin>,
        stamp: Result<Stamp, LookError>,
    },
    /// None to show: what `a` says.
    NotFound(String),
    /// The other of the two, set aside: the article beside the full page, the
    /// full page beside the article.
    Beside(Box<FileView>),
}

impl FileView {
    /// The page or its article set aside beside this view, when one is.
    pub(super) fn article_beside(&self) -> Option<&FileView> {
        match &self.article {
            Some(Article::Beside(view)) => Some(view),
            _ => None,
        }
    }

    /// [`FileView::article_beside`], to change.
    pub(super) fn article_beside_mut(&mut self) -> Option<&mut FileView> {
        match &mut self.article {
            Some(Article::Beside(view)) => Some(view),
            _ => None,
        }
    }

    /// Whether `a` shows another view of it: its article (being found, or
    /// found), or the full page it is the article of.
    pub(super) fn has_article_view(&self) -> bool {
        matches!(
            self.article,
            Some(
                Article::Unfound(_)
                    | Article::Finding { .. }
                    | Article::Beside(_)
            )
        )
    }

    /// Whether this view, or the other view set aside beside it, waits for
    /// its article.
    fn waits_for_its_article(&self) -> bool {
        matches!(self.article, Some(Article::Finding { .. }))
    }

    /// The view of `article`, this page's article found by `origin` in the
    /// file when it was `stamp`, showing in its place: this page beside it,
    /// the page's source beside both (as `a` leaves them).
    #[must_use]
    pub(crate) fn showing_its_article(
        mut self,
        origin: Arc<dyn Origin>,
        stamp: Result<Stamp, LookError>,
        article: Arc<dyn few_doc::Document>,
    ) -> FileView {
        let mut view = article_view(&self, article, origin, stamp);
        view.other = self.other.take().map(OtherView::beside_the_article);
        view.article = Some(Article::Beside(Box::new(self)));
        view
    }

    /// This page, whose article could not be shown for `reason`: `a` says
    /// why, as does `--article` when the page first shows.
    #[must_use]
    pub(crate) fn without_an_article(mut self, reason: &str) -> FileView {
        self.article = Some(Article::NotFound(article_said(reason)));
        self
    }
}

/// The view of the article `doc` of the page `page` shows, found by `origin`
/// in the file when it was `stamp`, or in the bytes a stream brought (read
/// once: never read anew).
fn article_view(
    page: &FileView,
    doc: Arc<dyn few_doc::Document>,
    origin: Arc<dyn Origin>,
    stamp: Result<Stamp, LookError>,
) -> FileView {
    let view = FileView::new(page.name.clone(), doc);
    let mut view = match &page.stream {
        Some(stream) => view.with_stream(stream.beside()),
        None => view.with_origin(origin, stamp),
    };
    view.is_article = true;
    view
}

impl App {
    /// `a`: a page's preview shows its article alone, found the first time
    /// (beside the viewer, the page staying meanwhile), and its article the
    /// full page again; a page with none says so and stays. In a page's
    /// source it shows the article. Any other file has no article view.
    pub(super) fn article_view(&mut self, out: &mut Vec<Command>) {
        // A page still opening says so; anything else opening, nothing.
        let page_opening =
            (self.file().opening.as_ref()).is_some_and(|o| o.is_page());
        if self.still_opening(page_opening) {
            return;
        }
        // A page still arriving: its article is found in all of it.
        if (self.file().stream.as_ref())
            .is_some_and(|stream| stream.awaits_page())
        {
            self.notice("The article view needs the whole page");
            return;
        }
        match self.file_mut().article.take() {
            Some(Article::Beside(view)) => self.flip_article(*view, out),
            Some(Article::Unfound(origin)) => self.find_article(origin, out),
            Some(waiting @ Article::Finding { .. }) => {
                self.file_mut().article = Some(waiting);
                self.notice(FINDING);
            }
            Some(Article::NotFound(said)) => {
                self.notice(said.clone());
                self.file_mut().article = Some(Article::NotFound(said));
            }
            None => self.article_from_the_source(out),
        }
    }

    /// `--article`: a page shown for the first time shows its article (once
    /// found), or says it has none.
    pub(super) fn open_as_the_article(&mut self, out: &mut Vec<Command>) {
        if !self.opts.article {
            return;
        }
        match self.file_mut().article.take() {
            Some(Article::Unfound(origin)) => self.find_article(origin, out),
            Some(Article::NotFound(said)) => {
                self.notice(said.clone());
                self.file_mut().article = Some(Article::NotFound(said));
            }
            other => self.file_mut().article = other,
        }
    }

    /// `a` in a page's source: the preview beside it shows, its article. In
    /// anything but a page, `a` does nothing.
    fn article_from_the_source(&mut self, out: &mut Vec<Command>) {
        let preview = self.file().parked();
        let Some(preview) =
            preview.filter(|v| v.is_article || v.article.is_some())
        else {
            return;
        };
        let full_page = !preview.is_article;
        self.switch_view(out);
        if full_page {
            self.article_view(out);
        }
    }

    /// The current page's article, which `origin` finds: shown when found
    /// within a moment, else found beside the viewer and shown once found;
    /// when none can be shown, said, now and on every `a`.
    fn find_article(
        &mut self,
        origin: Arc<dyn Origin>,
        out: &mut Vec<Command>,
    ) {
        let stamp = origin.stamp();
        match origin.open() {
            Err(reason) => {
                let said = article_said(&reason);
                self.notice(said.clone());
                self.file_mut().article = Some(Article::NotFound(said));
            }
            Ok(doc) => match origin.opening() {
                Some(opening) => {
                    self.file_mut().article =
                        Some(Article::Finding { origin, stamp });
                    self.notice(FINDING);
                    out.push(Command::AwaitOpening {
                        file: self.current,
                        opening: Awaited(opening),
                    });
                }
                None => {
                    let view = article_view(self.file(), doc, origin, stamp);
                    self.flip_article(view, out);
                }
            },
        }
    }

    /// The article `file` waited for was found, or none can be shown: kept
    /// beside the page (the page set aside for its source meanwhile too), and
    /// shown while the page shows (said, when none can be). Nothing while it
    /// is still being found.
    pub(super) fn article_found(
        &mut self,
        file: usize,
        out: &mut Vec<Command>,
    ) {
        let Some(fv) = self.files.get(file) else {
            return;
        };
        let parked = !fv.waits_for_its_article();
        if parked && !fv.parked().is_some_and(FileView::waits_for_its_article)
        {
            return;
        }
        let shown = file == self.current && !parked;
        let fv = &mut self.files[file];
        let Some(page) = (if parked { fv.parked_mut() } else { Some(fv) })
        else {
            return;
        };
        let Some(Article::Finding { origin, .. }) = &page.article else {
            return;
        };
        let Some(found) = origin.opened() else {
            return;
        };
        let Some(Article::Finding { origin, stamp }) = page.article.take()
        else {
            return;
        };
        self.dirty = true;
        match found {
            Ok(doc) => {
                let view = article_view(page, doc, origin, stamp);
                if shown {
                    self.flip_article(view, out);
                    // The finding said is over.
                    self.clear_notice(FINDING);
                } else {
                    page.article = Some(Article::Beside(Box::new(view)));
                }
            }
            Err(reason) => {
                let said = article_said(&reason);
                page.article = Some(Article::NotFound(said.clone()));
                if shown {
                    self.notice(said);
                }
            }
        }
    }

    /// `shown`, the current page's article or its full page, takes the place
    /// of the other, which is set aside beside it, as a view switch does; the
    /// page's source goes with the view shown, beside the article at its own
    /// place, beside the full page at the line each shows.
    fn flip_article(&mut self, shown: FileView, out: &mut Vec<Command>) {
        self.leave_view(out);
        let source = self.file_mut().other.take();
        let to_article = shown.is_article;
        let left = self.swap_view(shown);
        let fv = self.file_mut();
        fv.other = source.map(|source| {
            if to_article {
                source.beside_the_article()
            } else {
                source.carrying_through_the_source()
            }
        });
        fv.article = Some(Article::Beside(Box::new(left)));
        self.view_swapped(Switch::Asked, out);
        // The article read anew meanwhile may itself be found beside the
        // viewer.
        self.await_openings(out);
    }
}
