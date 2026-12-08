//! A PDF's pages as a document: one image block a page, one after another.

use few_doc::book::PageView;

use crate::file::PdfFile;

/// A PDF's pages, one image block each
/// ([`ImageKind::Page`](few_doc::ImageKind::Page)), numbered as lines are:
/// page `n` is block `n − 1` and line `n`. How far down the pages a block
/// ends goes by their heights, stacked. It shows the bytes it was opened with
/// whatever happens to the file after, and tells from the file's size and
/// time written whether it changed. The book layer's pages view over a
/// [`PdfFile`].
pub type PdfDocument = PageView<PdfFile>;
