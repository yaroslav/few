//! A PDF's text as a document: the book layer's text view over its pages,
//! page by page, a rule naming the page with an empty line either side, then
//! its paragraphs, each one block that few's layout wraps.

use few_doc::book::UnitText;

use crate::file::PdfFile;

/// The name of the threads that read a PDF's text beside the viewer and for a
/// search.
pub(crate) const TEXT_THREAD: &str = "few-pdf-text";

/// A PDF's text, page by page: block `(page << 32) | k` is page `page`'s
/// `k`-th, `k = 0` its rule (`── page N ──`, dim), `k = 1` an empty line,
/// then its paragraphs from `k = 2`, then, unless it is the last page or says
/// nothing, an empty line over the next page's rule (`k = u32::MAX`, whatever
/// the page says, so it keeps its place as the page's text comes). A page not
/// read yet shows a placeholder in place of its paragraphs (a dim `…`) and is
/// read beside the viewer; when it comes, the view is told
/// ([`Progress::Remade`](few_doc::Progress::Remade)). Pages are numbered as
/// lines are, at their rules.
///
/// The empty lines show nothing, are never found, and lead to their rule's
/// page: its top on the pages.
pub type PdfTextDocument = UnitText<PdfFile>;

/// Page `page`'s rule, as it shows: its label when `file` numbers it its own
/// way, else its number from 1.
pub(crate) fn rule(file: &PdfFile, page: u32) -> String {
    match file.label(page) {
        Some(label) => format!("── page {label} ──"),
        None => format!("── page {} ──", u64::from(page) + 1),
    }
}
