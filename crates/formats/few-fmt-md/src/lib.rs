//! Markdown files (GitHub's flavour), told by their names
//! ([`MarkdownFormat`], [`is_markdown_name`]) and shown as their preview:
//! few writes the markdown as an HTML page ([`write_page`]), keeping where
//! each of its lines came from, and few-fmt-html shows that page as it
//! shows any ([`few_fmt_html::HtmlDocument::lower_written`]), each block
//! mapped to its line of the file. GitHub's callouts, task lists, footnotes
//! and emoji shortcodes show as GitHub shows them; raw HTML nests as a
//! browser nests it, GitHub's tag filter applied. Front matter (YAML between
//! `---` lines, TOML between `+++` lines, at the top) shows as a table of its
//! keys across the top and their values under them, or as its text when it is
//! no table. A file over [`MAX_MARKDOWN_BYTES`], or one whose page would hold
//! too much, is too large to show as a preview. Where its headings start in
//! its text ([`source_headings`]) is what its source view moves through it
//! by.

#![warn(missing_docs)]

mod detect;
mod emoji;
mod format;
mod front;
mod headings;
mod nesting;
mod write;

pub use detect::is_markdown_name;
pub use format::{MAX_MARKDOWN_BYTES, MarkdownFormat};
pub use headings::{source_headings, source_headings_in};
pub use write::{MAX_NESTING, WrittenPage, write_page};
