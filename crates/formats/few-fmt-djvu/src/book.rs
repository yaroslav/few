//! A DjVu as a book: how its pages' text is read, what it says of itself, its
//! pages' rules, sizes and outline, and its pages view.

use std::sync::Arc;

use few_doc::book::{
    BookReader, DrawsPages, Freshness, PageStack, PageView, ReadUnit, Unit,
    UnitReader, Units, Weights,
};
use few_doc::look::DocLooks;
use few_doc::{Document, Heading, ImageSource};

use crate::file::DjvuFile;
use crate::page::{self, DjvuPageImage};
use crate::text::{self, OcrText};

/// The name of the threads that read a DjVu's text beside the viewer and for
/// a search.
const TEXT_THREAD: &str = "few-djvu-text";

/// Their stack.
const TEXT_STACK_BYTES: usize = 4 << 20;

/// Every page an even share of a DjVu.
static EVEN: Weights = Weights::Even;

impl UnitReader for DjvuFile {
    type Read = OcrText;

    fn count(&self) -> u32 {
        DjvuFile::count(self)
    }

    fn layer(&self) -> &Units<DjvuFile> {
        self.text()
    }

    fn reading_thread(&self) -> (&'static str, usize) {
        (TEXT_THREAD, TEXT_STACK_BYTES)
    }

    /// Reads the pages handed out one after another, from the parse current
    /// when each is read, until none is or they are no longer wanted: asked
    /// between pages and every thousand zones or so of a page (its payload is
    /// unpacked whole first).
    fn read_units(
        &self,
        next: &mut dyn FnMut() -> Option<u32>,
        came: &mut dyn FnMut(u32, Option<OcrText>),
        unwanted: &dyn Fn() -> bool,
    ) {
        let looks =
            self.looks().map_or_else(DocLooks::plain, |looks| looks());
        while let Some(page) = next() {
            if unwanted() {
                came(page, None);
                return;
            }
            let parse = self.parse();
            let marks = self.marks(page);
            let mut zones = 0;
            let read = few_doc::catch_panic(|| {
                let Ok(shown) = parse.doc.page(page as usize) else {
                    return Some(OcrText::failed_for(text::DAMAGED));
                };
                text::read(shown, &marks, &looks, unwanted, &mut zones)
            });
            self.counted_zones(zones);
            match read {
                Ok(Some(read)) => came(page, Some(read)),
                Ok(None) => {
                    came(page, None);
                    return;
                }
                Err(_) => {
                    came(page, Some(OcrText::failed_for(text::DAMAGED)))
                }
            }
        }
    }
}

impl BookReader for DjvuFile {
    fn unit(&self) -> Unit {
        Unit::Page
    }

    fn called(&self) -> &'static str {
        "DjVu"
    }

    /// `── page N ──`: djvu-rs keeps no titles of a DjVu's pages, so they go
    /// by number.
    fn rule(&self, u: u32) -> Option<String> {
        Some(format!("── page {} ──", u64::from(u) + 1))
    }

    fn weights(&self) -> &Weights {
        &EVEN
    }

    fn len_bytes(&self) -> u64 {
        DjvuFile::len_bytes(self)
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        let mut rows = vec![("Format", "DjVu".to_owned())];
        if let Some(title) = DjvuFile::title(self) {
            rows.push(("Title", title.to_owned()));
        }
        if let Some(author) = self.author() {
            rows.push(("Author", author.to_owned()));
        }
        rows.push(("Pages", self.count().to_string()));
        if self.read_in_place() {
            let note = "read from the file itself: changing it while it \
                        shows may close few";
            rows.push(("Note", note.to_owned()));
        }
        rows
    }

    /// The title its metadata gives.
    fn title(&self) -> Option<String> {
        DjvuFile::title(self).map(str::to_owned)
    }

    /// Its outline's bookmarks that lead to its pages.
    fn contents(&self) -> Option<Arc<[Heading]>> {
        self.outline()
    }

    const DRAWS_PAGES: bool = true;

    fn pages_view(
        reader: &Arc<DjvuFile>,
        from: Option<Arc<dyn Freshness>>,
    ) -> Option<Arc<dyn Document>> {
        Some(Arc::new(PageView::over(Arc::clone(reader), from)))
    }

    fn widest_px(&self) -> (u32, u32) {
        self.stack()
            .widest()
            .map_or((0, 0), |widest| self.page_px(widest))
    }

    fn page_px(&self, u: u32) -> (u32, u32) {
        if u >= self.count() {
            return (0, 0);
        }
        page::size_px(self.size_pt(u))
    }
}

impl DrawsPages for DjvuFile {
    fn page(reader: &Arc<DjvuFile>, u: u32) -> Option<Arc<dyn ImageSource>> {
        let page = DjvuPageImage::new(Arc::clone(reader), u)?;
        Some(Arc::new(page))
    }

    fn stack(&self) -> &PageStack {
        DjvuFile::stack(self)
    }
}
