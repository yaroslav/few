//! HTML pages: told by their names or by how they start ([`HtmlFormat`],
//! [`is_html`], [`xhtml_root`]), their bytes decoded as browsers decide
//! ([`Charset`]), parsed (by html5ever, or xml5ever for XHTML) into few's
//! own compact [`Tree`], each element knowing the line it starts on, and
//! lowered once into few's blocks: an [`HtmlDocument`], the page's preview,
//! its headings, paragraphs, lists, quotes and code shown as every structured
//! document in few shows them ([`few_doc::look`]). A page another format
//! writes (markdown's preview) is lowered the same way, its blocks mapped to
//! that format's source ([`Written`], [`HtmlDocument::lower_written`]). A
//! book's chapter is lowered with its pictures read from the book and its
//! notes gathered at its end ([`Chapter`], [`HtmlDocument::lower_chapter`]).

#![warn(missing_docs)]

mod article;
mod decode;
mod detect;
mod document;
mod format;
mod lower;
mod picture;
mod rendered;
mod search;
mod tree;

pub use article::{MAX_ARTICLE_BYTES, article_of};
pub use detect::{Parser, is_html, may_be_a_page, xhtml_root};
pub use document::{
    BookFile, BookFiles, Chapter, HtmlDocument, TooLarge, Written,
};
pub use format::{HtmlFormat, HtmlSettings};

// For tests: the parsed tree and the decoding beneath the preview, and the
// code budget; for books: their package documents, parsed into the same tree
// keeping every attribute.
#[doc(hidden)]
pub use decode::{Charset, Found};
#[doc(hidden)]
pub use lower::CODE_BUDGET;
#[doc(hidden)]
pub use tree::{
    MAX_DEPTH, NodeId, NodeKind, Tree, parse_html, parse_package, parse_xhtml,
};

/// The largest page few shows as a page; a larger one shows as its source.
pub const MAX_PAGE_BYTES: u64 = 64 << 20;
