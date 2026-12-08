//! PDF files: their pages drawn as pictures.
//!
//! [`PdfFormat`] takes a file whose first kibibyte holds a PDF's header and
//! opens it as a [`PdfDocument`]: its pages one after another, each an image
//! block of the [page kind](few_doc::ImageKind::Page), and one view of a
//! [book](few_doc::Book).
//!
//! Its text goes through the book layer every book shares
//! ([`few_doc::book`]): a [`PdfFile`] reads its pages' text, a [`PageText`]
//! each, kept in its [`TextLayer`] and shown page by page by a
//! [`PdfTextDocument`].
//!
//! A [`PdfFile`] is a PDF parsed once from its bytes (never copied): its
//! pages' sizes, what it says of itself, its [`Outline`] and its pages'
//! labels (read within bounds, the first time they are asked for), and the
//! parse its pages are drawn from. A [`PageImage`] is one page as an
//! [`ImageSource`](few_doc::ImageSource), drawn from vectors with hayro at
//! exactly the size asked, on a thread of its own and within few's limits
//! for pictures. Before hayro draws a page, few walks what it paints (its
//! pictures, as hayro decodes them; pattern tiles, soft masks, Type 3 glyphs,
//! annotations; every stream it would read) and counts the most it would
//! hold: a page past the limits is refused before it holds much, and one that
//! takes too long is given up on. The same walk tells a scan (a page that
//! paints nothing that shows but pictures, covering nearly all of it): it
//! decodes whole, drawn once at its scan's resolution for its viewer to keep
//! and draw from at any size, since hayro decodes a page's pictures anew at
//! every drawing.

#![warn(missing_docs)]

mod annots;
mod detect;
mod document;
mod facet;
mod file;
mod format;
mod labels;
mod layer;
mod outline;
mod page;
mod page_tree;
mod plan;
mod strings;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
mod text;
mod text_document;

pub use detect::{has_header, is_pdf, may_be_a_pdf};
pub use document::PdfDocument;
pub use file::{Facts, PdfError, PdfFile};
pub use format::{PdfFormat, PdfOpens};
pub use layer::TextLayer;
pub use outline::{Bookmark, Outline};
pub use page::PageImage;
pub use text::{
    BlockKind, CharSpot, HeadingFrom, LineSpot, PageText, TextBlock,
};
pub use text_document::PdfTextDocument;
