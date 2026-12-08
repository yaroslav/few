//! A document's headings: what a reader moves through it by, heading to
//! heading, and what its contents list.

use std::sync::Arc;

use crate::book::UnitPlace;
use crate::ids::Anchor;

/// Where a heading is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HeadingAt {
    /// A place in the document's text.
    Text(Anchor),
    /// A place in a book's unit (a PDF's page), whichever view shows it.
    Unit(UnitPlace),
}

/// One heading: its level (1 to 6), where it is, and its title as shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Heading {
    /// Its level: 1, the highest, to 6.
    pub level: u8,
    /// Where it is.
    pub at: HeadingAt,
    /// Its title, as the document shows it.
    pub title: Box<str>,
}

/// A document's headings, in document order.
pub trait Headings: Send + Sync {
    /// The headings known now. A PDF's may grow as its pages are read, a
    /// manual page's as it arrives; others never change. The same list comes
    /// back while nothing new is known.
    fn list(&self) -> Arc<[Heading]>;

    /// The document read its text anew (it got shorter, or was written over):
    /// headings read from that text are looked for again from its start. The
    /// default does nothing, for headings that never change.
    fn read_anew(&self) {}
}

/// Headings known once and for all (a page's, made when it opened) are their
/// own list.
impl Headings for Arc<[Heading]> {
    fn list(&self) -> Arc<[Heading]> {
        Arc::clone(self)
    }
}
