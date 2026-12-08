//! Pure document-model types shared by every `few` crate.
//!
//! - A [`Document`] is what the viewer pages through: blocks named by
//!   [`BlockId`], each a [`Block`] of [`StyledLine`] text that a [`Styler`]
//!   produced, with line numbers, search, and [`Background`] work that
//!   reports [`Progress`].
//! - [`StyledLine::layout`] splits a line into screen [`Row`]s under
//!   [`LayoutOpts`], [`StyledLine::glyphs`] yields the cells of one row, and
//!   a [`LayoutCache`] keeps the layouts of recently shown blocks.
//! - [`find_links`] finds web addresses and references to files in a line's
//!   text; a [`LayoutCache`] told to
//!   [`detect_links`](LayoutCache::detect_links) keeps them in each
//!   [`Layout`], found when the block is laid out. A line also keeps the
//!   targets of links its styler gave it ([`StyledLine::push_linked`]).
//! - An [`ImageBlock`] shows an [`ImageSource`]; [`image_fit`] sizes it to
//!   the screen width, [`zoomed_fit`] at an [`ImageZoom`], and it lays out as
//!   one row per cell row of the image. A page ([`ImageKind::Page`]) is
//!   fitted to the column its margins leave by [`page_fit`], with blank rows
//!   above and below ([`PageMargins`]); a document made of pages is one view
//!   of a [`Book`]. A picture among a document's lines
//!   ([`ImageKind::Inline`]) is fitted from its indent, never zoomed. A
//!   book's cover ([`ImageKind::Cover`]) is fitted by [`cover_fit`] whole on
//!   the first screen. A moving picture's source also gives its
//!   [`Animation`], or its [`AnimatedFile`] for a terminal that plays it.
//! - A [`Viewport`] holds the reading position, an [`Anchor`], and moves
//!   over a [`Pane`]: the document, its layouts and the options.
//! - A search is a [`Query`] run in a [`Direction`]; it reports each
//!   [`Match`], the callback answers with a [`Flow`], and a [`Cancel`] stops
//!   it from outside.
//! - [`cell_width`] is the single rule for how many columns a text takes;
//!   layout, drawing and the status row all measure with it.
//! - Code that reports its own panics (a document styling a block) catches
//!   them with [`catch_panic`], or has them caught on threads of a name
//!   ([`catch_panics_on_threads_named`]); [`panic_is_caught`] lets a panic
//!   hook tell. Calls through a C interface run in [`cannot_unwind`], where
//!   a panic aborts; [`panic_aborts`] tells.
//! - A thread making a frame gives its styling a budget ([`style_within`]);
//!   once it is spent, documents hand out blocks they have not styled yet
//!   plain ([`spend_styling`]), and say so ([`take_styling_deferred`]).
//! - A [`FormedLine`] is a line set in a structured document: a [`Lead`]
//!   before each of its rows (a list's marker, a quote's bar), or its text
//!   kept as it is, or a rule. The [`look`] module decides how a document's
//!   headings, paragraphs, list items, quotes, code and rules show, the
//!   same for every format.
//! - A table's rows are blocks of their own ([`table::TableRow`]), laid out
//!   in columns the table shares ([`table::TableColumns`]) under
//!   [`TableOpts`]; a document that is one table is a [`table::Sheet`]. A
//!   framed table's rows, a page's, are laid out and drawn as its
//!   [`table::Grid`] decides, with a border round them.
//! - A document few makes from a source it can also show as text (an HTML
//!   page) is a [`Rendered`] ([`Document::rendered`]): its blocks map to the
//!   source and back, and its viewer sets how its tables and pictures show.
//! - A document with headings (a page, a PDF) lists them
//!   ([`Document::headings`]): each [`Heading`]'s level, title and where it
//!   is ([`HeadingAt`]), for moving heading to heading and a contents. A
//!   document with a title of its own says it ([`Document::title`]).
//! - A [`Book`] is a document of units (a PDF's pages) shown as drawn pages,
//!   as text, or both ([`Document::book`]). Its text is read unit by unit
//!   beside the viewer by the [`book`] module's shared model, whatever the
//!   format: a format gives how a unit is read ([`book::UnitReader`]), what
//!   it reads ([`book::ReadUnit`]) and what the book says of itself
//!   ([`book::BookReader`]). A book whose units are drawn
//!   ([`book::DrawsPages`]) shows them one after another in its
//!   [`book::PageView`]. A book whose pages show two side by side (a comic's)
//!   reads them one way or the other ([`Reading`]).

#![warn(missing_docs)]

mod background;
mod block;
pub mod book;
mod budget;
mod catch;
mod document;
mod formed;
mod headings;
mod ids;
mod image;
mod layout;
mod layout_cache;
mod line_text;
mod links;
pub mod look;
mod pane;
mod rendered;
mod search;
mod styled;
mod styler;
pub mod table;
#[cfg(test)]
mod test_support;
mod viewport;
mod width;

pub use background::{Background, Notify, Progress};
pub use block::Block;
pub use book::{Book, BookView, PageRect, Reading, Unit, UnitPlace};
pub use budget::{
    blocks_styled, spend_styling, style_within, take_styling_deferred,
};
pub use catch::{
    cannot_unwind, catch_panic, catch_panics_on_threads_named, panic_aborts,
    panic_is_caught,
};
pub use document::{Document, Refresh};
pub use formed::{
    Form, FormedLine, Lead, LeadGlyph, LeadGlyphs, MIN_TEXT_COLS,
};
pub use headings::{Heading, HeadingAt, Headings};
pub use ids::{Anchor, BlockId, LineNumber};
pub use image::{
    AnimatedFile, Animation, AnimationFrame, Decoded, Decoding,
    FALLBACK_CELL_PX, FrameSink, ImageBlock, ImageError, ImageFit, ImageKind,
    ImageSource, ImageZoom, Loops, PageMargins, RgbaImage, STRIP_RATIO,
    Unshown, cover_fit, image_fit, page_fit, zoomed_fit,
};
pub use layout::{Glyph, Layout, LayoutOpts, Row, RowPlace, TableOpts, Wrap};
pub use layout_cache::LayoutCache;
pub use line_text::{Cuts, LineText, MATCH_REACH};
pub use links::{
    FoundLink, FoundTarget, MAX_LINK_LEN, MAX_LINKS_PER_BLOCK, find_links,
};
pub use pane::{Pane, VisibleRow};
pub use rendered::{LinePicture, LinePictures, Rendered};
pub use search::{Cancel, CaseMode, Direction, Flow, Match, Query};
pub use styled::{Extras, LinkId, Span, StyledLine, UnderlineKind};
pub use styler::{DisplayWalk, Styler, check_walk_display};
pub use viewport::{Viewport, fraction_before};
pub use width::cell_width;
