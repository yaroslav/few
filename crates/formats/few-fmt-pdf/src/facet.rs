//! A PDF as a book: what it says of itself, its pages' rules, sizes and
//! bookmarks, and its pages view, for the book layer that reads its text.

use std::sync::Arc;

use few_doc::book::{
    BookReader, DrawsPages, Freshness, PageStack, Unit, Weights,
};
use few_doc::{Document, Heading, ImageSource};

use crate::document::PdfDocument;
use crate::file::PdfFile;
use crate::page::{self, PageImage};
use crate::text_document::rule;

/// Every page an even share of a PDF.
static EVEN: Weights = Weights::Even;

impl BookReader for PdfFile {
    fn unit(&self) -> Unit {
        Unit::Page
    }

    fn called(&self) -> &'static str {
        "PDF"
    }

    /// `── page N ──`, or the page's label where the PDF numbers it its own
    /// way.
    fn rule(&self, u: u32) -> Option<String> {
        Some(rule(self, u))
    }

    fn weights(&self) -> &Weights {
        &EVEN
    }

    fn len_bytes(&self) -> u64 {
        PdfFile::len_bytes(self)
    }

    fn facts(&self) -> Vec<(&'static str, String)> {
        let facts = PdfFile::facts(self);
        let mut rows = vec![("Format", format!("PDF {}", facts.version))];
        if let Some(title) = &facts.title {
            rows.push(("Title", title.clone()));
        }
        if let Some(author) = &facts.author {
            rows.push(("Author", author.clone()));
        }
        rows.push(("Pages", self.count().to_string()));
        if self.read_in_place() {
            let note = "read from the file itself: changing it while it \
                        shows may close few";
            rows.push(("Note", note.to_owned()));
        }
        rows
    }

    /// Its Title.
    fn title(&self) -> Option<String> {
        PdfFile::facts(self).title.clone()
    }

    /// Its bookmarks, once its outline is read and has any.
    fn contents(&self) -> Option<Arc<[Heading]>> {
        self.bookmarks()
    }

    const DRAWS_PAGES: bool = true;

    fn pages_view(
        reader: &Arc<PdfFile>,
        from: Option<Arc<dyn Freshness>>,
    ) -> Option<Arc<dyn Document>> {
        Some(Arc::new(PdfDocument::over(Arc::clone(reader), from)))
    }

    fn widest_px(&self) -> (u32, u32) {
        self.widest()
            .map_or((0, 0), |widest| page::size_px(self.size_pt(widest)))
    }

    fn page_px(&self, u: u32) -> (u32, u32) {
        if u >= self.count() {
            return (0, 0);
        }
        page::size_px(self.size_pt(u))
    }
}

impl DrawsPages for PdfFile {
    fn page(reader: &Arc<PdfFile>, u: u32) -> Option<Arc<dyn ImageSource>> {
        let page = PageImage::new(Arc::clone(reader), u)?;
        Some(Arc::new(page))
    }

    fn stack(&self) -> &PageStack {
        PdfFile::stack(self)
    }
}
