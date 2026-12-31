//! DjVu files: their pages drawn as pictures, and the text of their hidden
//! layer.
//!
//! [`DjvuFormat`] takes a file whose first bytes are a DjVu document's (one
//! page, many bundled, or an index of pages kept in files beside it) and
//! opens it as a [`DjvuDocument`]: its pages one after another, each an image
//! block of the [page kind](few_doc::ImageKind::Page), and one view of a
//! [book](few_doc::Book).
//!
//! A [`DjvuFile`] is a DjVu parsed once by djvu-rs (which copies the pages'
//! chunks, so a file is at most [`MAX_FILE_BYTES`]): its pages' sizes, what
//! it says of itself, its outline as the book's contents. Its outline, its
//! metadata and its pages' hidden text are read by few within bounds of its
//! own (djvu-rs would keep an outline of any size, and holds many times a
//! metadata chunk's size while it reads one). A [`DjvuPageImage`] is one page
//! as an [`ImageSource`](few_doc::ImageSource), drawn by djvu-rs from a
//! copy of the page at exactly the size asked, on a thread of its own and
//! within few's limits for pictures. Before a page is drawn, few reads
//! what its layers' headers say and plans what drawing it would hold and how
//! long it would take: a page past the limits is refused before djvu-rs
//! decodes anything.
//!
//! Its text goes through the book layer every book shares
//! ([`few_doc::book`]): a [`DjvuFile`] reads its pages' hidden text, an
//! [`OcrText`] each, shown page by page by a [`DjvuTextDocument`].

#![warn(missing_docs)]

mod book;
mod detect;
mod facts;
mod file;
mod format;
mod jb2;
mod open;
mod outline;
mod page;
mod plan;
mod text;

use few_doc::book::{PageView, UnitText};

pub use detect::{is_djvu, may_be_a_djvu};
pub use file::{DjvuError, DjvuFile};
pub use format::DjvuFormat;
pub use open::MAX_FILE_BYTES;
pub use page::DjvuPageImage;
pub use plan::{DICTS_HELD, MAX_LAYER_BYTES, WORK_BUDGET};
pub use text::OcrText;

/// A DjVu's pages, one image block each, numbered as lines are: the book
/// layer's pages view over a [`DjvuFile`].
pub type DjvuDocument = PageView<DjvuFile>;

/// A DjVu's hidden text, page by page: the book layer's text view over a
/// [`DjvuFile`].
pub type DjvuTextDocument = UnitText<DjvuFile>;
