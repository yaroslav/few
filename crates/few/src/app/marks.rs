//! A file's marks (`m<x>`), remembered in the order they were set, and the
//! places they keep: in text a place in it; on a PDF's pages, and in its
//! text, a height on a page; in a picture its zoom and its view as shares
//! of it. So a mark holds whatever the pages or the picture are laid out
//! as.

use few_doc::{Anchor, ImageZoom, UnitPlace};

/// Where a mark, or the place before a jump, is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Spot {
    /// In text, a table or a picture's source.
    Text(Anchor),
    /// On a PDF's page, for both its views; `line` is the line of its text
    /// it was set on (none when set in the pages).
    Page {
        place: UnitPlace,
        line: Option<Anchor>,
    },
    /// A picture's view.
    Picture(PictureSpot),
}

/// A picture's view: the zoom asked, and the top and left of what shows, as
/// shares of the picture's height and width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PictureSpot {
    pub zoom: ImageZoom,
    pub top: f32,
    pub left: f32,
}

impl Spot {
    /// This spot with its place in text moved by `to`; a spot elsewhere
    /// stays.
    pub(super) fn text_moved(
        self,
        to: impl FnOnce(Anchor) -> Anchor,
    ) -> Spot {
        match self {
            Spot::Text(at) => Spot::Text(to(at)),
            other => other,
        }
    }
}

/// How the text a view's marks are kept in changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lines {
    /// Its lines moved, the file being the same (a page's text came, a
    /// table's rows guessed were found for sure).
    Moved,
    /// The file was read anew: no line of the old text is known to be
    /// there.
    ReadAnew,
}

/// A file's marks, oldest first. Setting a mark again moves it to the end,
/// so where several marks share a row the mark column shows the one set last.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks(Vec<(char, Spot)>);

impl Marks {
    /// Where mark `name` is.
    #[must_use]
    pub(super) fn get(&self, name: char) -> Option<Spot> {
        self.0.iter().find(|(c, _)| *c == name).map(|(_, at)| *at)
    }

    /// Puts mark `name` at `at`, as the one set last.
    pub(super) fn set(&mut self, name: char, at: Spot) {
        self.remove(name);
        self.0.push((name, at));
    }

    /// Moves mark `name` to `at` (the place it marked moved), keeping its
    /// place in the order the marks were set.
    pub(super) fn move_to(&mut self, name: char, at: Spot) {
        if let Some(mark) = self.0.iter_mut().find(|(c, _)| *c == name) {
            mark.1 = at;
        }
    }

    /// Forgets mark `name`, if it is set.
    pub fn remove(&mut self, name: char) {
        self.0.retain(|(c, _)| *c != name);
    }

    /// Whether no mark is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Every mark and where it is, oldest first.
    #[must_use]
    pub(super) fn as_slice(&self) -> &[(char, Spot)] {
        &self.0
    }
}
