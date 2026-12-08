//! A book: ordered units (a PDF's pages, a book's parts), each of which may
//! be drawn as a page, read as text, or both; what one view of it tells of
//! the other, and what it says of itself.
//!
//! A book's text is one model whatever the format: a format says how to read
//! a unit ([`UnitReader`]), what a unit read is ([`ReadUnit`]) and what the
//! book says of itself ([`BookReader`]); [`Units`] keeps what is read and
//! reads beside the viewer, [`UnitText`] is the text view as a [`Document`],
//! [`search`] goes through it unit by unit and [`UnitBook`] is the [`Book`]
//! of its views. A book whose units are drawn ([`DrawsPages`]) has a pages
//! view too, [`PageView`], one image block a page.

mod facet;
mod pages;
mod rendered;
mod search;
mod text;
mod units;

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;

use crate::block::Block;
use crate::document::{Document, Refresh};
use crate::headings::{Heading, Headings};
use crate::ids::{Anchor, BlockId};
use crate::rendered::Rendered;
use crate::search::Match;

pub use facet::UnitBook;
pub use pages::{
    DrawsPages, MAX_ASPECT, MAX_SIDE_PT, PageStack, PageView, shown_size,
};
pub use search::{Finds, search};
pub use text::UnitText;
pub use units::Units;

/// The views of a book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookView {
    /// Its units drawn as pages, one after another (a PDF's).
    Pages,
    /// The text read from its units, reflowed (a PDF's text layer).
    Text,
}

/// What a book's units are, for the status line, its rules and its messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// A page (a PDF's).
    Page,
    /// A part of a book's text (one file of an EPUB's spine).
    Part,
}

impl Unit {
    /// What one is called: `page`, `part`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Unit::Page => "page",
            Unit::Part => "part",
        }
    }
}

/// Which way two pages side by side are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The earlier page on the left (most comics).
    LeftToRight,
    /// The earlier page on the right (manga).
    RightToLeft,
}

impl Reading {
    /// The other way.
    #[must_use]
    pub fn flipped(self) -> Reading {
        match self {
            Reading::LeftToRight => Reading::RightToLeft,
            Reading::RightToLeft => Reading::LeftToRight,
        }
    }

    /// What it is called: `left to right`, `right to left`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Reading::LeftToRight => "left to right",
            Reading::RightToLeft => "right to left",
        }
    }
}

/// A place in a book: a unit (from 0) and how far down it, 0 at its top to 1
/// at its end. On a drawn page `y` is a height (its turn taken).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitPlace {
    /// The unit, from 0.
    pub unit: u32,
    /// How far down it, from 0 at its top as shown to 1 at its foot.
    pub y: f32,
}

/// A box on a page, in fractions of its width and height from its top left
/// corner as shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageRect {
    /// Its left edge.
    pub x0: f32,
    /// Its top edge.
    pub y0: f32,
    /// Its right edge.
    pub x1: f32,
    /// Its bottom edge.
    pub y1: f32,
}

/// A book: its views, what one tells of the other, and what it says of
/// itself. Each of its views' [`Document::book`] gives it.
pub trait Book: Send + Sync {
    /// How many units it has.
    fn units(&self) -> u32;
    /// What its units are.
    fn unit(&self) -> Unit;
    /// What a book of its kind is called in what few says of it (`This PDF
    /// has no text`): [`BookReader::called`]. `book` by default.
    fn called(&self) -> &'static str {
        "book"
    }
    /// Whether it has the view `view`: told without making it, so cheap to
    /// ask.
    fn has(&self, view: BookView) -> bool;
    /// Which view this facet's document is.
    fn shows(&self) -> BookView;
    /// The document showing it as `view`, sharing what was read of it; `None`
    /// for a view it hasn't.
    fn view(&self, view: BookView) -> Option<Arc<dyn Document>>;
    /// The text view's document as a search of the pages goes through it: the
    /// same text and places, but what shows in the text view alone (a page's
    /// rule naming it) is never found, being on no page.
    fn searched(&self) -> Arc<dyn Document>;
    /// Where the text view's `at` came from: on a page, the top of its line.
    /// A unit's rule, or a unit not read yet, is the unit's top.
    fn place_of(&self, at: Anchor) -> UnitPlace;
    /// The text view's anchor for `place`: the start of the first line at or
    /// below `place.y` (the next unit's rule when none is). A unit not read
    /// yet is read, waited for up to `wait`; past it, its rule.
    fn text_at(&self, place: UnitPlace, wait: Duration) -> Anchor;
    /// Whether any unit has text (a glyph of any kind, invisible ones
    /// included): `None` while that isn't known after waiting up to `wait`.
    fn has_text(&self, wait: Duration) -> Option<bool>;
    /// What it says of itself, a row each for the info box: its format, its
    /// title and author when it has them, its units.
    fn facts(&self) -> Vec<(&'static str, String)>;
    /// Its own title, when it has one that says something:
    /// [`Document::title`] of its views. The default is none.
    fn title(&self) -> Option<String> {
        None
    }
    /// Its contents: [`Document::headings`] of its views. The default is
    /// none.
    fn contents(&self) -> Option<Arc<dyn Headings>> {
        None
    }
    /// The size in pixels (as
    /// [`ImageSource::size_px`](crate::ImageSource::size_px) gives a page's)
    /// of the widest page: how far pages pan. `(0, 0)` without drawn pages,
    /// the default.
    fn widest_px(&self) -> (u32, u32) {
        (0, 0)
    }
    /// The size in pixels of page `unit` (from 0), as its image source gives
    /// it; `(0, 0)` past the last, or without drawn pages (the default).
    fn page_px(&self, unit: u32) -> (u32, u32) {
        let _ = unit;
        (0, 0)
    }
    /// The boxes the text view's match `m` covers on its page, one per line
    /// it runs on; none without drawn pages (the default).
    fn boxes(&self, m: Match) -> Vec<PageRect> {
        let _ = m;
        Vec::new()
    }
    /// Whether the text view shows unit `unit`'s text now, not a placeholder
    /// standing in for it. No by default.
    fn unit_shown(&self, unit: u32) -> bool {
        let _ = unit;
        false
    }
    /// The text view shows `units` now (each frame of it says so): what is
    /// kept of them stays kept while they show, whatever their bytes. Nothing
    /// by default.
    fn showing(&self, units: RangeInclusive<u32>) {
        let _ = units;
    }
    /// The way its pages read side by side; `None` for a book that never
    /// shows two side by side (a PDF, a book of text). None by default.
    fn reading(&self) -> Option<Reading> {
        None
    }
    /// Reads its pages `reading` from now on, shared by all its views:
    /// whether that changed what they show (the viewer then draws its pages
    /// anew). No by default.
    fn set_reading(&self, reading: Reading) -> bool {
        let _ = reading;
        false
    }
}

/// Whether the file a book was read from changed since (few-stream's
/// `FileStamp`).
pub trait Freshness: Send + Sync {
    /// How the file differs now from what was read.
    fn refresh(&self) -> Refresh;
}

/// What a format reads its units' text with. The layer never owns it: every
/// call that reads takes it, as `file.text().read(&file, page, keep)` reads a
/// PDF's page.
pub trait UnitReader: Send + Sync + Sized + 'static {
    /// A unit's text as read (a PDF's `PageText`).
    type Read: ReadUnit;
    /// How many units' text is kept.
    const KEPT_UNITS: usize = 256;
    /// The most bytes the units kept may hold; past it, those read longest
    /// ago go.
    const KEPT_BYTES: usize = 48 << 20;
    /// How many units it has.
    fn count(&self) -> u32;
    /// Where what is read of its units is kept (a PDF's `PdfFile::text`).
    fn layer(&self) -> &Units<Self>;
    /// The name and stack size of the threads that read its units (a PDF's
    /// `few-pdf-text`, with its deep drawing stack).
    fn reading_thread(&self) -> (&'static str, usize);
    /// Reads the units `next` hands out, one after another, until it hands
    /// out none, giving each to `came` (`None`: given up on because
    /// `unwanted` said yes, after which it reads no more). What a format
    /// keeps across units while it reads (a PDF's parse and interpreter
    /// cache, for a batch of pages) lives in this call. A unit that can't be
    /// read comes as [`ReadUnit::failed_for`] its reason.
    fn read_units(
        &self,
        next: &mut dyn FnMut() -> Option<u32>,
        came: &mut dyn FnMut(u32, Option<Self::Read>),
        unwanted: &dyn Fn() -> bool,
    );
}

/// A unit's text as read: its blocks in reading order (from [`SAID`] on in
/// the view). Its default says nothing: what a unit past the last reads as.
#[allow(clippy::len_without_is_empty)]
pub trait ReadUnit: Default + Send + Sync + Sized + 'static {
    /// A unit whose text couldn't be read, for `reason`.
    fn failed_for(reason: &str) -> Self;
    /// Why its text couldn't be read, when it couldn't.
    fn failed(&self) -> Option<&str>;
    /// How many blocks it says.
    fn len(&self) -> usize;
    /// Its block `n`, as the view shows it.
    fn block(&self, n: usize) -> Arc<Block>;
    /// Whether block `n` holds text: placed, a heading's home, and searched
    /// by default (no for a blank line, a rule, a picture).
    fn holds_text(&self, n: usize) -> bool;
    /// Block `n`'s text, as searched.
    fn text(&self, n: usize) -> &str;
    /// The matches of `re` in block `n` from byte `at` on, as `find_iter`
    /// would go on from there: each one's start and length. A search goes by
    /// these alone, through every block. The default finds them in
    /// [`text`](ReadUnit::text) of a block that [holds
    /// text](ReadUnit::holds_text), and none in any other; a unit whose other
    /// blocks may be found (a picture shown as its line) says so here.
    fn matches_from(
        &self,
        n: usize,
        re: &Regex,
        at: usize,
        each: &mut dyn FnMut(u32, u32),
    ) {
        if self.holds_text(n) {
            search::each_from(re, self.text(n), at, |m| {
                each(m.start() as u32, m.len() as u32);
            });
        }
    }
    /// Whether it has text, as the census looks for it (a PDF's page: a glyph
    /// of any kind).
    fn has_text(&self) -> bool;
    /// About how many bytes it holds.
    fn bytes(&self) -> usize;
    /// How far down its unit block `n`'s byte `offset` is, 0 at its top to 1
    /// at its foot (a PDF's page: the top of its line).
    fn place_of(&self, n: usize, offset: u32) -> f32;
    /// Where the first text at or below `y` starts, in reading order: its
    /// block and byte; `None` when none is.
    fn text_at(&self, y: f32) -> Option<(usize, u32)>;
    /// Where the last line of its text starts, in reading order: its block
    /// and byte; `None` when it has no text. A place below all the text of a
    /// book's last unit goes there. The default is the start of its last
    /// block that holds text.
    fn last_line(&self) -> Option<(usize, u32)> {
        (0..self.len())
            .rev()
            .find(|&n| self.holds_text(n))
            .map(|n| (n, 0))
    }
    /// The headings it shows, in order: each one's level, block and title.
    /// None by default.
    fn headings(&self) -> Vec<(u8, usize, Box<str>)> {
        Vec::new()
    }
    /// The boxes the bytes `start..end` of block `n` cover on its page, one
    /// per line they run on. None by default (a unit not drawn as a page).
    fn boxes(&self, n: usize, start: u32, end: u32) -> Vec<PageRect> {
        let _ = (n, start, end);
        Vec::new()
    }
    /// Its pictures' and tables' state, when it has any, its blocks numbered
    /// from 0. None by default.
    fn rendered(&self) -> Option<Arc<dyn Rendered>> {
        None
    }
}

/// What a book says of itself and how its units show.
pub trait BookReader: UnitReader {
    /// What its units are.
    fn unit(&self) -> Unit;
    /// What a book of its kind is called in what few says of it: `PDF`,
    /// `DjVu`. `book` by default.
    fn called(&self) -> &'static str {
        "book"
    }
    /// The rule opening unit `u` (a PDF's `── page iv ──`); `None`: it opens
    /// with no rule. Only a unit before
    /// [`numbered_from`](BookReader::numbered_from) (a book's front) may open
    /// with none: it is asked of those alone, and every other unit opens with
    /// its rule (an empty line where this says none).
    fn rule(&self, u: u32) -> Option<String>;
    /// Whether a search finds the rules (a PDF's: yes, `page iv` finds its
    /// rule). Yes by default.
    fn rules_searched(&self) -> bool {
        true
    }
    /// The first unit with a number: those before it go with its line. 0 by
    /// default.
    fn numbered_from(&self) -> u32 {
        0
    }
    /// Each unit's share of the book.
    fn weights(&self) -> &Weights;
    /// The length of the bytes it was read from.
    fn len_bytes(&self) -> u64;
    /// What it says of itself, a row each for the info box.
    fn facts(&self) -> Vec<(&'static str, String)>;
    /// Its title, when it has one that says something.
    fn title(&self) -> Option<String>;
    /// Its own contents (a PDF's bookmarks); `None`: the headings its units
    /// showed so far stand in.
    fn contents(&self) -> Option<Arc<[Heading]>>;
    /// Whether its units hold pictures or framed tables, so its text view
    /// answers [`Document::rendered`]. No by default.
    fn rendered_units(&self) -> bool {
        false
    }
    /// Whether its units are drawn as pages too:
    /// [`pages_view`](BookReader::pages_view) gives a view exactly when they
    /// are. No by default.
    const DRAWS_PAGES: bool = false;
    /// Its pages view, when it has drawn pages, read from the file `from`
    /// stamps (none for a stream's bytes). None by default.
    fn pages_view(
        reader: &Arc<Self>,
        from: Option<Arc<dyn Freshness>>,
    ) -> Option<Arc<dyn Document>> {
        let _ = (reader, from);
        None
    }
    /// The size in pixels of its widest page: `(0, 0)` without drawn pages,
    /// the default.
    fn widest_px(&self) -> (u32, u32) {
        (0, 0)
    }
    /// The size in pixels of page `u`: `(0, 0)` past the last or without
    /// drawn pages, the default.
    fn page_px(&self, u: u32) -> (u32, u32) {
        let _ = u;
        (0, 0)
    }
}

/// Each unit's share of a book, for its fractions and seeks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Weights {
    /// Every unit an even share (a PDF's pages).
    Even,
    /// Unit `u`'s share runs from the `u`-th sum to the next: a book of
    /// `count` units holds `count + 1` sums from 0, so the last is all of
    /// them. Any other count of sums, or sums adding up to nothing, share
    /// evenly.
    Prefix(Box<[u64]>),
}

impl Weights {
    /// Where unit `u`'s share starts, how large it is, and all units'
    /// together, in a book of `count` units.
    fn span(&self, u: u32, count: u32) -> (f64, f64, f64) {
        match self.sums(count) {
            Some(sums) => {
                let at = |i: u32| sums[i as usize] as f64;
                (at(u), at(u + 1) - at(u), at(count))
            }
            None => (f64::from(u), 1.0, f64::from(count)),
        }
    }

    /// The unit whose share holds fraction `f` of a book of `count` units
    /// (one at least): the first whose share ends past it, clamped to the
    /// first and the last.
    fn unit_at(&self, f: f64, count: u32) -> u32 {
        let last = count - 1;
        match self.sums(count) {
            Some(sums) => {
                let at = f * sums[count as usize] as f64;
                let ended =
                    sums[1..].partition_point(|&end| end as f64 <= at);
                u32::try_from(ended).map_or(last, |ended| ended.min(last))
            }
            None => {
                (f * f64::from(count)).floor().clamp(0.0, f64::from(last))
                    as u32
            }
        }
    }

    /// Its sums for a book of `count` units, when they share it unevenly.
    fn sums(&self, count: u32) -> Option<&[u64]> {
        match self {
            Weights::Prefix(sums)
                if sums.len() == count as usize + 1
                    && sums.last().is_some_and(|&t| t > 0) =>
            {
                Some(sums)
            }
            _ => None,
        }
    }
}

/// The text view's block `k` of unit `unit`: it numbers its blocks unit by
/// unit, unit `unit`'s from `unit << 32`.
#[must_use]
pub fn block_id(unit: u32, k: u32) -> BlockId {
    BlockId(u64::from(unit) << 32 | u64::from(k))
}

/// The unit and the place in it of the text view's block `id`.
#[must_use]
pub fn split(id: BlockId) -> (u32, u32) {
    ((id.0 >> 32) as u32, id.0 as u32)
}

/// The place in its unit of a unit's rule in the text view.
pub const RULE: u32 = 0;

/// The place in its unit of the empty line under a unit's rule.
pub const UNDER_RULE: u32 = 1;

/// The place in its unit of the first block of what a unit says: its first
/// paragraph, why its text couldn't be read, or the placeholder shown until
/// it is read.
pub const SAID: u32 = 2;

/// The place of the empty line over the next unit's rule, the last of its
/// unit whatever the unit says: it stays where it is when the unit's text
/// comes in place of its placeholder.
pub const OVER_NEXT_RULE: u32 = u32::MAX;

/// The text view's block of the `n`-th block of what unit `unit` says.
fn said_block(unit: u32, n: usize) -> BlockId {
    block_id(unit, SAID + n as u32)
}

/// Which block of what its unit says the place `k` is; `None` for the rule
/// and the empty lines around it.
fn said_index(k: u32) -> Option<usize> {
    let n = k.checked_sub(SAID)?;
    (k != OVER_NEXT_RULE).then_some(n as usize)
}

/// The most bytes of a heading's text its title keeps: more than a contents
/// shows.
const MOST_TITLE: usize = 1024;

/// `text` as a heading's title (a book's contents', a rule's): its white
/// space collapsed to one space and trimmed, its control characters left out,
/// its first 1,024 bytes at most.
#[must_use]
pub fn titled(text: &str) -> Box<str> {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if out.len() >= MOST_TITLE {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().filter(|c| !c.is_control()));
    }
    let out = out.trim_end();
    out[..out.floor_char_boundary(MOST_TITLE)].into()
}

/// Whether unit `u` of `reader` opens with a rule: every unit from the first
/// numbered one on does, and one before it when it has a rule (asked of the
/// reader only there, so a book whose units all have numbers is never asked).
fn opens_with_rule<R: BookReader>(reader: &R, u: u32) -> bool {
    u >= reader.numbered_from() || reader.rule(u).is_some()
}

/// The place of unit `u`'s first block: its rule, or what it says when it
/// opens with none.
fn first_place<R: BookReader>(reader: &R, u: u32) -> u32 {
    if opens_with_rule(reader, u) {
        RULE
    } else {
        SAID
    }
}
