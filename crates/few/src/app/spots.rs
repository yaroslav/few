//! Where marks and the place before a jump are in the view shown. Each is
//! kept as the view's own kind of place (a place in text, a height on a
//! PDF's page, with the line of its text it was set on when set there, or a
//! picture's view: its zoom, and the top and left of what shows as shares
//! of it) and turned into a row of the view as it is laid out at the time:
//! a letter in the mark column on every frame, the top row of a jump to it.
//! So a zoom or a resize, which lays a page or a picture out anew, never
//! moves a mark off its place, and a PDF's pages and its text show the same
//! marks. Going to a picture's mark at another zoom asks that zoom, and the
//! view lands on the mark's once the picture is laid out at it.

use std::time::Duration;

use few_doc::book::{RULE, Unit, block_id, split};
use few_doc::{Anchor, ImageBlock, LayoutOpts, UnitPlace, Viewport};

use super::images::picture_block;
use super::marks::{PictureSpot, Spot};
use super::pages::{Edge, TEXT_WAIT, page_row, page_row_on_top};
use super::{App, FileView, PendingFlash};

/// The cell of `cells` (rows or columns, counted from 0) where a share of
/// them falls: the first for a share of 0 or less, the last for one of 1 or
/// more.
pub(super) fn cell_at(share: f32, cells: u32) -> u32 {
    // The share of the start of cell `n` of `cells` is `n / cells`, which
    // times `cells` may come out a hair under `n` in an `f32`: a millionth
    // more lands it on its cell.
    let at = (f64::from(share) * f64::from(cells) * (1.0 + 1e-6)) as u32;
    at.min(cells.saturating_sub(1))
}

impl App {
    /// `m<name>`: marks the place on the top row (in a PDF, the height on
    /// its page where that row's top is; in a picture, its zoom and what
    /// shows of it). A file's first mark brings in the mark column, which
    /// lays pages and pictures out narrower: what was marked stays on top. A
    /// PDF still opening, or a picture still arriving, has no place to mark
    /// yet, which is said.
    pub(super) fn set_mark(&mut self, name: char) {
        if self.still_opening(true) {
            return;
        }
        if self.picture_arriving() {
            self.notice("The picture is still arriving");
            return;
        }
        let top = self.file().viewport.top();
        let spot = self.spot_at(top);
        let first = self.file().marks.is_empty();
        self.file_mut().marks.set(name, spot);
        if first {
            self.slide_marks_in();
            match spot {
                // A page's top shows on the same rows at any width.
                Spot::Page { place, .. }
                    if self.file().paged.is_some() && place.y > 0.0 =>
                {
                    self.show_on_page(place);
                }
                Spot::Picture(spot) => self.land_picture(spot),
                _ => {}
            }
        }
        // Text flashes the marked line; pages and pictures, whose rows are
        // pictures, the letter.
        self.pending_flash = Some(if self.picture_keys() {
            PendingFlash::Letter(name)
        } else {
            PendingFlash::Rows(top)
        });
    }

    /// The current view's spot for `at`, a place on its top row: in a PDF's
    /// pages, the height on its page where that row's top is (see
    /// [`App::page_place_at`]); in its text, the height of that line's top,
    /// and the line itself, unless it is at the page's top (a page's rule,
    /// the empty lines by it, what shows of a page not read yet); in a
    /// picture, the zoom asked, and the row on top and the pan as shares of
    /// the picture laid out as now; elsewhere `at` itself.
    pub(super) fn spot_at(&mut self, at: Anchor) -> Spot {
        if self.file().paged.is_some() {
            let place =
                self.page_place_at(at.block, at.offset as usize, Edge::Top);
            return Spot::Page { place, line: None };
        }
        if self.current_is_image() {
            let opts = self.layout_opts();
            let fv = self.file();
            if let Some(image) = picture_block(&*fv.doc) {
                let fit = image.fit(&opts);
                return Spot::Picture(PictureSpot {
                    zoom: fv.image.zoom(),
                    top: at.offset as f32 / fit.rows.max(1) as f32,
                    left: fv.hscroll as f32 / f32::from(fit.cols.max(1)),
                });
            }
        }
        let fv = self.file();
        match &fv.book {
            Some(book) => {
                let place = book.place_of(at);
                let line = (place.y > 0.0).then_some(at);
                Spot::Page { place, line }
            }
            None => Spot::Text(at),
        }
    }

    /// Jumps to `spot` in the current view as it is laid out now, as any
    /// jump (so `''` comes back, and the view may glide): its row on top, or
    /// the last screen when that is near the end. In a PDF's pages a page's
    /// top shows from the blank rows above it; in its text, the line the
    /// mark was set on while it is there, else the first line at or below
    /// its height, its page's text waited for a moment. A picture's goes to
    /// its zoom and view (see [`App::go_to_picture`]). A spot that doesn't
    /// suit the view goes nowhere.
    pub(super) fn go_to_spot(&mut self, spot: Spot) {
        if let Spot::Picture(spot) = spot {
            self.go_to_picture(spot);
            return;
        }
        let opts = self.layout_opts();
        let fv = self.file();
        let target = match spot {
            Spot::Page { place, line } if fv.paged.is_none() => fv
                .line_shown(line)
                .or_else(|| fv.text_of_place(place, TEXT_WAIT)),
            Spot::Page { place, .. } => {
                fv.on_page(place, &opts, page_row_on_top)
            }
            spot => fv.spot_shown(spot, &opts),
        };
        let Some(at) = target else {
            return;
        };
        self.jump_to(at);
        // Pages whose zoom is still drawn show the place on top once drawn.
        let fv = self.file_mut();
        if fv.paged.is_some() && fv.image.asks_zoom() {
            fv.image.landing = Some(spot);
        }
    }

    /// Goes to `spot`, a view of the current file's picture. At the zoom in
    /// use it is a jump there, the pan set at once. At another zoom, that
    /// zoom is asked, and the view lands on the mark's once the picture is
    /// laid out at it: at once where it shows at once, else once it is
    /// drawn (see [`App::land_picture`]); `''` comes back to the view before.
    /// A zoom the picture can't take now (other cells, a scale that draws it
    /// larger) is said, and the marked place shows at the zoom in use.
    fn go_to_picture(&mut self, spot: PictureSpot) {
        if !self.current_is_image() {
            return;
        }
        let image = &self.file().image;
        let (asked, shown) = (image.zoom(), image.layout_zoom());
        if spot.zoom == asked && spot.zoom == shown {
            self.jump_to_picture(spot);
            return;
        }
        if spot.zoom != asked && !self.takes_zoom(spot.zoom) {
            let percent = self.zoom_percent(spot.zoom).unwrap_or_default();
            self.notice(format!("Can't zoom to {percent}%"));
            self.jump_to_picture(spot);
            return;
        }
        self.finish_scroll();
        let top = self.file().viewport.top();
        let came_from = self.spot_at(top);
        let fv = self.file_mut();
        fv.prev_pos = Some(came_from);
        fv.image.landing = Some(Spot::Picture(spot));
        self.zoom_to(spot.zoom);
        // Laid out at its zoom already (at once, or the picture on screen is
        // at it): it lands now.
        let image = &mut self.file_mut().image;
        if image.layout_zoom() == spot.zoom {
            image.landing = None;
            self.land_picture(spot);
        }
    }

    /// Jumps to `spot`'s view of the current file's picture laid out as now:
    /// the row holding its top share on top (or the last screen), panned to
    /// the column holding its left share, no further than the picture goes.
    fn jump_to_picture(&mut self, spot: PictureSpot) {
        let Some((at, pan)) = self.picture_place(spot) else {
            return;
        };
        self.jump_to(at);
        // After the jump, which kept the pan before it for `''`.
        self.file_mut().hscroll = pan;
    }

    /// The current file's picture, laid out at the zoom of `spot` now, shows
    /// `spot`'s view: as [`App::jump_to_picture`] puts it, without a jump.
    pub(super) fn land_picture(&mut self, spot: PictureSpot) {
        let Some((at, pan)) = self.picture_place(spot) else {
            return;
        };
        self.file_mut().hscroll = pan;
        self.with_view(|v, p| v.goto(p, at));
    }

    /// The row of the current file's picture, laid out as now, holding
    /// `spot`'s top share, and the column it pans to for its left share, no
    /// further than it pans (see [`App::pan_room`]).
    fn picture_place(&mut self, spot: PictureSpot) -> Option<(Anchor, u32)> {
        let opts = self.layout_opts();
        let fv = self.file();
        let image = picture_block(&*fv.doc)?;
        let block = fv.doc.first()?;
        let fit = image.fit(&opts);
        let row = cell_at(spot.top, fit.rows);
        let pan = cell_at(spot.left, u32::from(fit.cols))
            .min(self.pan_room(fit, opts.width));
        Some((Anchor { block, offset: row }, pan))
    }

    /// Where the letters of `file`'s marks sit, laid out as `opts` say, in
    /// the order the marks were set, into a list kept from frame to frame.
    pub(super) fn place_marks(&mut self, file: usize, opts: &LayoutOpts) {
        let fv = &self.files[file];
        self.marks_shown.clear();
        self.marks_shown
            .extend((fv.marks.as_slice().iter()).filter_map(
                |&(name, spot)| Some((name, fv.spot_shown(spot, opts)?)),
            ));
    }
}

impl FileView {
    /// Where `spot`'s letter sits in this view laid out as `opts`, at once:
    /// a place in text where it is, in a view that is no picture; a height
    /// on a PDF's page, in its pages, on the row of the page holding it (see
    /// [`page_row`]); in its text, on the line it was set on while that
    /// shows, else on the first line at or below its height, on the page's
    /// rule for its top, and on the rule too while the page's text isn't
    /// shown yet; a picture's view on the picture's row holding its top
    /// share. `None` for a spot that doesn't suit the view.
    pub(super) fn spot_shown(
        &self,
        spot: Spot,
        opts: &LayoutOpts,
    ) -> Option<Anchor> {
        match spot {
            Spot::Text(at) => (self.paged.is_none()
                && !self.image.seen_as_picture())
            .then_some(at),
            Spot::Page { place, .. } if self.paged.is_some() => {
                self.on_page(place, opts, page_row)
            }
            Spot::Page { place, line } => {
                if let Some(at) = self.line_shown(line) {
                    return Some(at);
                }
                let at = self.text_of_place(place, Duration::ZERO)?;
                if self.shows(at) {
                    Some(at)
                } else {
                    self.rule_of(place.unit)
                }
            }
            Spot::Picture(spot) => {
                let image = picture_block(&*self.doc)?;
                let block = self.doc.first()?;
                let fit = image.fit(opts);
                Some(Anchor {
                    block,
                    offset: cell_at(spot.top, fit.rows),
                })
            }
        }
    }

    /// The row of its page `row` gives for `place`, laid out as `opts`, in
    /// a PDF's pages.
    pub(super) fn on_page(
        &self,
        place: UnitPlace,
        opts: &LayoutOpts,
        row: fn(&ImageBlock, UnitPlace, &LayoutOpts) -> u32,
    ) -> Option<Anchor> {
        self.paged.as_ref()?;
        let block = super::pages::unit_block(&*self.doc, place.unit);
        let shown = self.doc.block(block);
        let image = shown.as_image()?;
        Some(Anchor {
            block,
            offset: row(image, place, opts),
        })
    }

    /// `line`, a line of a PDF's text, while this view shows it.
    pub(super) fn line_shown(&self, line: Option<Anchor>) -> Option<Anchor> {
        line.filter(|at| self.shows(*at))
    }

    /// Whether this view shows `at`'s block as itself (a page's text not
    /// shown yet shows a placeholder in place of its paragraphs).
    fn shows(&self, at: Anchor) -> bool {
        self.doc.block_holding(at.block) == Some(at.block)
    }

    /// The rule of unit `unit` in a book's text (a PDF's page's), or where
    /// the unit starts when it opens with none (a book's front).
    fn rule_of(&self, unit: u32) -> Option<Anchor> {
        let rule = self.doc.block_holding(block_id(unit, RULE))?;
        Some(Anchor::start(rule))
    }

    /// Where `place` is in a PDF's text: its page's rule for its top, else
    /// the first line at or below it, its page's text waited for up to
    /// `wait` (past it, the rule). `None` for any other document.
    pub(super) fn text_of_place(
        &self,
        place: UnitPlace,
        wait: Duration,
    ) -> Option<Anchor> {
        let book = self.book.as_ref()?;
        if place.y <= 0.0
            && let Some(rule) = self.rule_of(place.unit)
        {
            return Some(rule);
        }
        Some(book.text_at(place, wait))
    }

    /// Where a heading at `place` lands in a book of parts' text: its own
    /// line, the first text at or below the place, its part's text waited for
    /// up to `wait`; at a part's top too, unlike a mark, as a chapter's
    /// heading often starts its part under its rule. `None` in any other
    /// view.
    pub(super) fn heading_line(
        &self,
        place: UnitPlace,
        wait: Duration,
    ) -> Option<Anchor> {
        if self.unit != Unit::Part || self.paged.is_some() {
            return None;
        }
        Some(self.book.as_ref()?.text_at(place, wait))
    }
}

/// Where the current view of a book's text is to land once the part holding
/// it is read: the view went to the part's start meanwhile (`top`), and lands
/// there once the part shows, while the reader leaves it there.
#[derive(Clone, Copy, Debug)]
pub(super) struct BookLanding {
    file: usize,
    top: Anchor,
    /// The part it waits for: for the end, the first of those to the end.
    unit: u32,
    at: InPart,
}

/// A place in a book's text: a height in a part where a reload found the line
/// on top (and that anchor, the row on top kept while the part's block there
/// is the same), a share of the whole book (`<n>%`), or its end (`G`).
#[derive(Clone, Copy, Debug)]
pub(super) enum InPart {
    Place(UnitPlace, Anchor),
    Share(f64),
    End,
}

impl App {
    /// Shows `at` on top in the current book's text, its part's text waited
    /// for a moment; a part not read by then is landed in once it shows (see
    /// [`App::settle_book_landing`]).
    pub(super) fn land_in_book(&mut self, at: InPart) {
        let top = self.land_in_part(at, TEXT_WAIT);
        if let (Some(top), InPart::Place(place, _)) = (top, at) {
            self.await_part(place.unit, top, at);
        }
    }

    /// Where `<n>%` went in the current book's text, `top`: a part not read
    /// yet is shown from its start meanwhile, and the share lands within it
    /// once it shows.
    pub(super) fn landed_on_share(&mut self, share: f64, top: Anchor) {
        let fv = self.file();
        if fv.book.is_none() || fv.paged.is_some() {
            return;
        }
        if let Some(first) = fv.doc.seek_fraction(share) {
            self.await_part(split(first).0, top, InPart::Share(share));
        }
    }

    /// Where `G` went in the current book's text, `top`: laid out over the
    /// placeholders of parts not read yet, it shows the end again as they
    /// come, until every part from the one on top to the end shows.
    pub(super) fn landed_at_the_end(&mut self, top: Anchor) {
        let fv = self.file();
        if fv.book.is_none() || fv.paged.is_some() {
            return;
        }
        self.await_part(split(top.block).0, top, InPart::End);
    }

    /// The view, at `top`, lands at `at` once part `unit` shows (for the end,
    /// every part from `unit` on), unless that shows now.
    fn await_part(&mut self, unit: u32, top: Anchor, at: InPart) {
        let shown = self.landing_shows(unit, at);
        self.book_landing = (!shown).then_some(BookLanding {
            file: self.current,
            top,
            unit,
            at,
        });
    }

    /// Whether what a landing at `at` waits for shows: part `unit`, or for
    /// the end every part from `unit` on.
    fn landing_shows(&self, unit: u32, at: InPart) -> bool {
        let Some(book) = self.file().book.as_ref() else {
            return true;
        };
        match at {
            InPart::End => (unit..book.units()).all(|u| book.unit_shown(u)),
            InPart::Place(..) | InPart::Share(_) => book.unit_shown(unit),
        }
    }

    /// The view lands where it waits to, once what it waits for shows: looked
    /// at on every frame and as parts come, so a part read with no word of it
    /// (beside the viewer, before a frame showed it) is landed in too. The
    /// end is shown again as its parts come. A move of the reader's own, or
    /// another file or view, forgets it.
    pub(super) fn settle_book_landing(&mut self) {
        let Some(landing) = self.book_landing else {
            return;
        };
        // A jump's glide lands on the landing's top first.
        if self.anim.gliding() {
            return;
        }
        let fv = self.file();
        if landing.file != self.current || landing.top != fv.viewport.top() {
            self.book_landing = None;
            return;
        }
        if let InPart::End = landing.at {
            let top = self.land_in_part(InPart::End, Duration::ZERO);
            let Some(top) = top.filter(|top| *top != landing.top) else {
                if self.landing_shows(landing.unit, InPart::End) {
                    self.book_landing = None;
                }
                return;
            };
            self.dirty = true;
            self.book_landing = None;
            self.await_part(split(top.block).0, top, InPart::End);
            return;
        }
        if !self.landing_shows(landing.unit, landing.at) {
            return;
        }
        self.book_landing = None;
        self.land_in_part(landing.at, Duration::ZERO);
        self.dirty = true;
    }

    /// Shows `at` on top in the current book's text, waiting up to `wait` for
    /// its part: the top the view lands on.
    fn land_in_part(&mut self, at: InPart, wait: Duration) -> Option<Anchor> {
        match at {
            InPart::Place(place, was) => {
                let to = self.file().text_of_place(place, wait)?;
                // The same block there: the row that was on top, not the
                // block's first.
                let to = if to.block == was.block { was } else { to };
                let fv = self.file_mut();
                fv.viewport = Viewport::at(to, fv.viewport.height());
                self.with_view(|v, p| v.goto(p, to));
            }
            InPart::Share(share) => {
                self.with_view(|v, p| v.to_fraction(p, share))
            }
            InPart::End => self.with_view(Viewport::to_bottom),
        }
        Some(self.file().viewport.top())
    }
}
