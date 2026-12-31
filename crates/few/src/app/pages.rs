//! A document of pages (a PDF's), as the app shows it: every page on screen
//! is drawn, as a document's picture blocks are drawn many at a time (see
//! [`BlockDrawings`]). Each page sits in the column the margins leave, at the
//! fit as wide as that column; a page that can't be drawn says why in its
//! place, and where the terminal draws no pictures each page says so. The
//! pages are searched through their text: a hit lands at its height on its
//! page, and its page is drawn with the hit's box inverted while the search's
//! matches are drawn; while a page is drawn anew, the drawing it had stands
//! in. A zoom kitty can show at once (every page it shows drawn as one image
//! at another size) is laid out at once, each such drawing placed anew over
//! its page's new cells until every page on screen is drawn at the zoom, when
//! they all show drawn in one frame. After a zoom key no page ahead of the
//! screen is drawn until the screen's pages at the zoom asked are, and one
//! drawing's time more: a next zoom key finds no drawing ahead in its way.

use std::fmt::Write;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use few_doc::{
    Anchor, BlockId, Book, BookView, Direction, Document, ImageBlock,
    ImageFit, ImageSource, ImageZoom, LayoutOpts, LineNumber, Match,
    PageRect, Reading, RgbaImage, Unit, UnitPlace, Viewport, page_fit,
};
use few_graphics::Protocol;
use few_term::{Frame, Picture};
use ratatui_core::layout::Rect;

use super::drawings::{BlockDrawing, BlockDrawings, DrawingWanted};
use super::images::{
    Drawing, Outcome, Showing, lands_within_a_cell, one_kitty_image,
    place_kitty,
};
use super::marks::Lines;
use super::spots::cell_at;
use super::views::{OtherView, Switch};
use super::{App, Command, FileView};
use crate::picture_files::Sending;
use crate::ui::{ImageLook, ImageRows, draw_page, draw_unshown_part};

/// A document of pages, as its view shows it: what each page near the
/// screen is drawn as.
pub(crate) struct PagesView {
    pub(super) book: Arc<dyn Book>,
    /// The text read from the pages, which a search of the pages goes
    /// through: its matches are places in it.
    pub(super) text: Arc<dyn Document>,
    /// The search hit drawn into its page, and the match it was found for
    /// (so it is worked out once per match).
    hit: Option<(Match, Option<PageHit>)>,
    /// Hits drawn so far, numbering each.
    hits: u64,
    /// While a zoom is asked that isn't shown yet: that zoom, and the
    /// drawings of the pages it shows, as the last frame planned them.
    asked: Option<(ImageZoom, Vec<(BlockId, DrawingWanted)>)>,
    /// A zoom laid out at once is being drawn (kitty's, every page it
    /// shows drawn as one image at another size): until every page on
    /// screen is drawn at it, each that has such a drawing shows it placed
    /// anew over its new cells, the terminal fitting the pixels into them;
    /// then all of them show drawn, in one frame.
    pub(super) re_placing: bool,
    /// A zoom key came since the screen's pages were last all drawn: pages
    /// ahead of the screen wait for them.
    zoomed: bool,
    /// Until when pages ahead of the screen wait once its pages are drawn
    /// after a zoom key: one drawing's time.
    ahead_from: Option<Instant>,
    /// The pages' drawings.
    pub(super) drawings: BlockDrawings,
    /// What a page's note says of it where nothing draws pictures (reused
    /// page to page).
    note: String,
    /// Whether its pages read side by side, two to a block, each block fitted
    /// whole to the screen at the fit: a comic's spreads (see
    /// [`Book::reading`]).
    pub(super) fits_screen: bool,
    /// Which way its pages read, as the reader last knew it: a comic whose
    /// own word on it comes late (its `ComicInfo.xml`) turning it says so.
    pub(super) read: Option<Reading>,
}

/// A search hit as its page draws it: the boxes it covers, in fractions of
/// the page.
#[derive(Clone)]
struct PageHit {
    page: BlockId,
    rects: Arc<[PageRect]>,
    /// Another for every hit, so a drawing for one is never taken for one
    /// for another.
    number: u64,
}

/// How long `v` waits for a page's text to be read, to show the line at the
/// height of the pages shown, or to tell a PDF has no text; and a search of
/// the pages, to start from the line at the height of the screen's edge.
pub(super) const TEXT_WAIT: Duration = Duration::from_millis(250);

/// An edge of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edge {
    Top,
    Bottom,
}

/// The row of `image`, a page laid out as `opts` say, holding the height
/// `place` says: the page's first row for its top, its last for its foot.
pub(super) fn page_row(
    image: &ImageBlock,
    place: UnitPlace,
    opts: &LayoutOpts,
) -> u32 {
    let fit = image.fit(opts);
    fit.top + cell_at(place.y, fit.rows)
}

/// The row of `image`, a page laid out as `opts` say, that a view showing
/// `place` puts on top: the first of the blank rows above the page for its
/// top, so the page shows from its edge, else the row holding that height
/// (see [`page_row`]).
pub(super) fn page_row_on_top(
    image: &ImageBlock,
    place: UnitPlace,
    opts: &LayoutOpts,
) -> u32 {
    if place.y <= 0.0 {
        0
    } else {
        page_row(image, place, opts)
    }
}

/// How `reading`, the way the pages of `doc` read side by side, is told in
/// what each block's drawing is wanted as: which way a comic's spread of two
/// pages reads; 0 for a page alone, drawn the same either way, and for pages
/// that never read side by side.
fn reading_of(
    doc: &dyn Document,
    reading: Option<Reading>,
) -> impl Fn(BlockId) -> u8 + '_ {
    let way = match reading {
        None => 0,
        Some(Reading::LeftToRight) => 1,
        Some(Reading::RightToLeft) => 2,
    };
    move |block| {
        let two = way != 0
            && doc.last_line_holding(block) != doc.line_number(block);
        if two { way } else { 0 }
    }
}

/// The block of `doc`, a document of pages, that shows its unit `unit`: the
/// page itself, or the spread of a comic holding it.
pub(super) fn unit_block(doc: &dyn Document, unit: u32) -> BlockId {
    let page = BlockId(u64::from(unit));
    doc.block_holding(page).unwrap_or(page)
}

/// The column pages are fitted to in the text, laid out as `opts` say, as
/// [`page_fit`] places them: its left edge in the text, and its width.
pub(super) fn page_column(opts: &LayoutOpts) -> (u16, u16) {
    let width = opts.width.max(1);
    let column = width
        .saturating_sub(2 * u16::from(opts.page_margins.cols()))
        .max(1);
    ((width - column) / 2, column)
}

impl PagesView {
    /// The view of a document of pages, `book`, when it shows the pages.
    pub(super) fn of(book: Option<&Arc<dyn Book>>) -> Option<Box<PagesView>> {
        let book = book?;
        (book.shows() == BookView::Pages).then(|| {
            Box::new(PagesView {
                book: Arc::clone(book),
                text: book.searched(),
                hit: None,
                hits: 0,
                asked: None,
                re_placing: false,
                zoomed: false,
                ahead_from: None,
                drawings: BlockDrawings::default(),
                note: String::new(),
                fits_screen: book.reading().is_some(),
                read: book.reading(),
            })
        })
    }

    /// The hit to draw into its page, a block of `doc`, while `shown` is the
    /// search's match drawn (none: the search's matches aren't drawn);
    /// worked out once per match. A hit whose page's text isn't kept has no
    /// box to draw.
    fn hit_for(
        &mut self,
        shown: Option<Match>,
        doc: &dyn Document,
    ) -> Option<&PageHit> {
        let known = self.hit.as_ref().map(|(m, _)| *m);
        if known != shown {
            self.hit = shown.map(|m| {
                let rects = self.book.boxes(m);
                let page = unit_block(doc, self.book.place_of(m.anchor).unit);
                self.hits += 1;
                let hit = (!rects.is_empty()).then(|| PageHit {
                    page,
                    rects: rects.into(),
                    number: self.hits,
                });
                (m, hit)
            });
        }
        self.hit.as_ref()?.1.as_ref()
    }

    /// Whether every page the zoom `zoom` shows, as the last frame planned
    /// them, is drawn, or can't be: those on screen may give way to them.
    fn asked_drawn(&self, zoom: ImageZoom) -> bool {
        let Some((asked, pages)) = &self.asked else {
            return false;
        };
        // Drawn, or it can't be; through files, written too, so the frame
        // that shows the zoom sends it.
        let drawn = |(page, wanted): &(BlockId, DrawingWanted)| {
            (self.drawings.drawings.iter()).any(|d| {
                d.block == *page
                    && d.wanted == *wanted
                    && d.outcome.shows_or_failed()
            })
        };
        *asked == zoom && pages.iter().all(drawn)
    }

    /// A zoom key came: pages ahead of the screen wait until the screen's
    /// pages at the zoom asked are drawn, and one drawing's time more.
    pub(super) fn zoom_key(&mut self) {
        self.zoomed = true;
        self.ahead_from = None;
    }

    /// Whether pages ahead of the screen's, `rows`, wait at `now`, the
    /// screen's drawn as `wanted` says (`None` where nothing draws pages),
    /// `asking` while a zoom asked doesn't show yet: after a zoom key, until
    /// the screen's pages are drawn (or can't be) at the zoom asked, and
    /// from then on for one drawing's time.
    fn ahead_waits(
        &mut self,
        now: Instant,
        asking: bool,
        rows: &[ImageRows],
        wanted: impl Fn(&ImageRows) -> Option<DrawingWanted>,
    ) -> bool {
        if self.zoomed && !asking {
            let drawn = rows.iter().all(|r| {
                wanted(r).is_some_and(|wanted| {
                    (self.drawings.drawings.iter()).any(|d| {
                        d.block == r.block
                            && d.wanted == wanted
                            && d.outcome.shows_or_failed()
                    })
                })
            });
            if drawn {
                self.zoomed = false;
                self.ahead_from = Some(now + self.drawings.took);
            }
        }
        self.zoomed || self.ahead_from.is_some_and(|from| now < from)
    }

    /// How far its pages pan in text `width` columns wide, laid out as
    /// `opts` say: the widest page's columns past the column the margins
    /// leave.
    pub(super) fn pan_room(&self, opts: &LayoutOpts) -> u32 {
        let (_, column) = page_column(opts);
        let fit = page_fit(
            self.book.widest_px(),
            opts.cell_px,
            opts.width,
            opts.image_scale,
            opts.image_zoom,
            opts.page_margins,
        );
        u32::from(fit.cols.saturating_sub(column))
    }
}

/// Writes what is said of `source`'s size into `out`: `1920×1080 px`, or
/// for one past the limits the size its file claims.
fn write_size_said(out: &mut String, source: &dyn ImageSource) {
    let _ = match source.claimed_px() {
        Some((w, h)) => write!(out, "too large to show ({w}×{h} px)"),
        None => {
            let (w, h) = source.size_px();
            write!(out, "{w}×{h} px")
        }
    };
}

/// A drawing of `page` drawn at another size than `wanted` asks, which can
/// stand in placed anew over `fit`'s cells while the page is drawn at that
/// size: kitty's, through the same protocol in cells of the same size, ready
/// to show, one image both as drawn and as `fit` lays it out (a placement
/// shows a whole image), and placed so the terminal's fit lands the page
/// within a cell of where `fit` draws it (see [`lands_within_a_cell`]). Of
/// several, the one of most cells.
fn placed_stand_in(
    drawings: &[BlockDrawing],
    page: BlockId,
    wanted: &DrawingWanted,
    fit: &ImageFit,
) -> Option<usize> {
    if !one_kitty_image(fit.cols, fit.rows, wanted.cell_px) {
        return None;
    }
    let stands_in = |d: &BlockDrawing| {
        let alike = (d.wanted.protocol, d.wanted.cell_px)
            == (wanted.protocol, wanted.cell_px);
        let from = (d.wanted.cols, d.wanted.rows);
        d.block == page
            && alike
            && !d.wanted.same_size(wanted)
            && lands_within_a_cell(
                from,
                d.wanted.shown,
                fit,
                d.wanted.cell_px,
            )
            && matches!(
                &d.outcome,
                Outcome::Ready { image, sent, .. }
                    if image.kitty().is_some_and(|k| k.ids.len() == 1)
                        && image.can_show(*sent)
            )
    };
    (drawings.iter().enumerate())
        .filter(|(_, d)| stands_in(d))
        .max_by_key(|(_, d)| {
            u64::from(d.wanted.cols) * u64::from(d.wanted.rows)
        })
        .map(|(i, _)| i)
}

/// Inverts in `img` the pixels of each of `marks`' boxes (fractions of the
/// picture), each widened by a pixel all round; a pixel two boxes take is
/// inverted once.
pub(super) fn mark(img: &mut RgbaImage, marks: &[PageRect]) {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut inverted = vec![false; w * h];
    let edge = |f: f32, len: usize, round: fn(f32) -> f32| {
        (round(f * len as f32) as i64).clamp(0, len as i64) as usize
    };
    for r in marks {
        let (x0, x1) = (edge(r.x0, w, f32::floor), edge(r.x1, w, f32::ceil));
        let (y0, y1) = (edge(r.y0, h, f32::floor), edge(r.y1, h, f32::ceil));
        let (x0, y0) = (x0.saturating_sub(1), y0.saturating_sub(1));
        let (x1, y1) = ((x1 + 1).min(w), (y1 + 1).min(h));
        for y in y0..y1 {
            for x in x0..x1 {
                let at = y * w + x;
                if inverted[at] {
                    continue;
                }
                inverted[at] = true;
                for c in &mut img.pixels[at * 4..at * 4 + 3] {
                    *c = 255 - *c;
                }
            }
        }
    }
}

impl App {
    /// Blocks `blocks` of `file` were made anew (the text of a PDF's page
    /// came): its document shows them made anew from now on (until now it
    /// showed them as they were laid out), its blocks are laid out again,
    /// the view, the marks and the place before a jump go to where they are
    /// now (the page's blocks may be more or fewer), and the frame is drawn
    /// again when it showed any of them. A hit the end of the text kept
    /// from the top goes on top, while the view is still where it landed.
    /// A view keeping the end goes to the new end.
    pub(super) fn on_remade(&mut self, file: usize, blocks: &Range<u64>) {
        // A glide's rows belong to the blocks as they were: it lands first,
        // where the jump that started it lands.
        if file == self.current {
            self.finish_scroll();
        }
        let Some(fv) = self.files.get_mut(file) else {
            return;
        };
        fv.doc.take_remade(blocks.clone());
        fv.layouts.clear();
        // A comic's spreads paired anew, or a page that came: what was drawn
        // of them goes, to be drawn as they are now; its `ComicInfo.xml`,
        // read late, may give it a title.
        let mut turned = None;
        if let Some(pages) =
            fv.paged.as_deref_mut().filter(|pages| pages.fits_screen)
        {
            pages.drawings.forget_blocks(blocks, &mut fv.image.stale);
            let now = pages.book.reading();
            if now != pages.read {
                pages.read = now;
                turned = now;
            }
            fv.forget_title();
        }
        let current = file == self.current;
        let top = fv.viewport.top();
        if let Some(at) = fv.still_there(top).filter(|at| *at != top) {
            fv.viewport = Viewport::at(at, fv.viewport.height());
        }
        fv.recheck_marks(Lines::Moved);
        if !current {
            return;
        }
        // Once, as the comic turns the way its pages read.
        if let Some(reading) = turned {
            self.notice(format!(
                "Reading {}, as the comic says",
                reading.name()
            ));
        }
        self.recheck_match(blocks);
        self.land_hit_anew(top);
        self.settle_book_landing();
        if self
            .drawn
            .is_some_and(|d| d.shows_blocks_in(file, blocks.clone()))
        {
            self.dirty = true;
            self.redraw = true;
        }
        if self.follow.keeps_the_end() {
            self.show_the_end();
        }
    }

    /// A PDF the terminal draws no pages of opens in its text: for the
    /// current file, while its pages show and which of its views shows is
    /// still to be decided, once the terminal is known to draw no pictures,
    /// its text shows at once, unless it has none (a scan stays on its
    /// pages, each saying why it isn't drawn). Decided then either way, and
    /// once the reader switches views. While the terminal is asked, nothing
    /// is decided.
    pub(super) fn prefer_text_without_graphics(
        &mut self,
        out: &mut Vec<Command>,
    ) {
        let fv = self.file();
        let undecided = !fv.flip_decided
            && fv.paged.is_some()
            && fv.other.as_ref().is_some_and(OtherView::carries_pages);
        if !undecided || !matches!(self.images.drawing(), Drawing::Not(_)) {
            return;
        }
        self.file_mut().flip_decided = true;
        self.switch_views(out, Switch::Quiet);
    }

    /// Before a frame of the current file's pages: a zoom asked shows once
    /// the pages it shows are drawn (or can't be), and at once where the
    /// terminal draws no pages.
    pub(super) fn settle_page_zoom(&mut self) {
        let fv = self.file();
        if !fv.image.asks_zoom() {
            return;
        }
        let zoom = fv.image.zoom();
        let drawn = self.images.drawing().protocol().is_some();
        let ready = (fv.paged.as_deref())
            .is_some_and(|pages| pages.asked_drawn(zoom));
        if !drawn || ready {
            self.show_zoom_asked();
        }
    }

    /// While a zoom is asked that isn't shown yet: that zoom, and the pages
    /// the screen would show at it, as the view would show them then (see
    /// [`App::pages_view_at`]), each with how it sits, top to bottom.
    #[expect(
        clippy::type_complexity,
        reason = "the pages a plan holds, with the zoom they are planned for"
    )]
    fn asked_pages(
        &mut self,
        opts: &LayoutOpts,
    ) -> Option<(ImageZoom, Vec<(BlockId, ImageBlock, ImageFit)>)> {
        let st = &self.file().image;
        if !st.asks_zoom() {
            return None;
        }
        let zoom = st.zoom();
        Some((zoom, self.pages_at(opts, zoom)))
    }

    /// The pages the screen would show, laid out as `opts` say now, at
    /// `zoom`, as the view would show them then (see
    /// [`App::pages_view_at`]), each with how it sits, top to bottom.
    fn pages_at(
        &mut self,
        opts: &LayoutOpts,
        zoom: ImageZoom,
    ) -> Vec<(BlockId, ImageBlock, ImageFit)> {
        let to = LayoutOpts {
            image_zoom: zoom,
            ..*opts
        };
        let (view, _) = self.pages_view_at(*opts, to);
        let fv = self.file_mut();
        let rows = {
            let (_, mut p) = fv.parts(to);
            view.visible_rows(&mut p)
        };
        let mut pages: Vec<(BlockId, ImageBlock, ImageFit)> = Vec::new();
        for r in rows {
            if pages.last().is_some_and(|(page, ..)| *page == r.block) {
                continue;
            }
            if let Some(image) = fv.doc.block(r.block).as_image() {
                pages.push((r.block, image.clone(), image.fit(&to)));
            }
        }
        pages
    }

    /// Whether the current file's pages show at once at `zoom`, and whether
    /// some of them then stand in placed anew: kitty draws them, and every
    /// page the screen would show at it is drawn at that size already (a
    /// zoom back before the zoom left was drawn), or has a drawing ready to
    /// stand in placed anew over its cells there (see [`placed_stand_in`]).
    /// `None` otherwise: a page not drawn yet would show blank, so the
    /// pages on screen stay until the zoom is drawn.
    pub(super) fn pages_at_once(&mut self, zoom: ImageZoom) -> Option<bool> {
        if self.images.drawing() != Drawing::Kitty {
            return None;
        }
        let opts = self.layout_opts();
        let shown = self.pages_at(&opts, zoom);
        let cell_px = self.images.cell_px();
        let pages = self.file().paged.as_deref()?;
        if shown.is_empty() {
            return None;
        }
        let mut stand_ins = false;
        let reading = reading_of(&*self.file().doc, pages.book.reading());
        for (page, _, fit) in &shown {
            let wanted = DrawingWanted::new(Protocol::Kitty, fit, cell_px, 0)
                .reading(reading(*page));
            let drawings = &pages.drawings.drawings;
            let drawn = (drawings.iter()).any(|d| {
                d.block == *page
                    && d.wanted.same_size(&wanted)
                    && d.outcome.shows_or_failed()
            });
            if drawn {
                continue;
            }
            placed_stand_in(drawings, *page, &wanted, fit)?;
            stand_ins = true;
        }
        Some(stand_ins)
    }

    /// Until when pages ahead of the current file's screen wait after a
    /// zoom key, when they wait for the time alone.
    pub(super) fn ahead_deadline(&self) -> Option<Instant> {
        let pages = self.file().paged.as_deref()?;
        pages.ahead_from.filter(|_| !pages.zoomed)
    }

    /// Pages ahead of the current file's screen waiting until `now` or
    /// before are drawn from the next frame on.
    pub(super) fn ahead_overdue(&mut self, now: Instant) {
        if let Some(pages) = self.file_mut().paged.as_deref_mut()
            && !pages.zoomed
            && pages.ahead_from.is_some_and(|from| from <= now)
        {
            pages.ahead_from = None;
            self.dirty = true;
        }
    }

    /// Where on its page the top row of the current file's pages is (see
    /// [`App::page_place_at`]).
    pub(super) fn page_place_of_top(&mut self) -> UnitPlace {
        let top = self.file().viewport.top();
        self.page_place_at(top.block, top.offset as usize, Edge::Top)
    }

    /// Where on its page an edge of row `row` of the current file's page
    /// `block` is: a row of the page, that edge's height on it; the blank
    /// rows above a page, its top; those below, the top of the next (the
    /// foot of the last page).
    pub(super) fn page_place_at(
        &mut self,
        block: BlockId,
        row: usize,
        edge: Edge,
    ) -> UnitPlace {
        let opts = self.layout_opts();
        let fv = self.file();
        let page = |id: BlockId| u32::try_from(id.0).unwrap_or(u32::MAX);
        let on = |id, y| UnitPlace { unit: page(id), y };
        let shown = fv.doc.block(block);
        let Some(image) = shown.as_image() else {
            return on(block, 0.0);
        };
        let fit = image.fit(&opts);
        let below = match edge {
            Edge::Top => 0,
            Edge::Bottom => 1,
        };
        match image.image_row(row, &fit) {
            Some(r) => on(block, (r + below) as f32 / fit.rows as f32),
            None if row < fit.top as usize => on(block, 0.0),
            None => match fv.doc.next(block) {
                Some(next) => on(next, 0.0),
                None => on(block, 1.0),
            },
        }
    }

    /// The current file's pages from `place` on: the row of its page at
    /// that height on top, or from the blank rows above the page for its
    /// top.
    pub(super) fn show_on_page(&mut self, place: UnitPlace) {
        let opts = self.layout_opts();
        let block = unit_block(&*self.file().doc, place.unit);
        let shown = self.file().doc.block(block);
        let Some(image) = shown.as_image() else {
            return;
        };
        let at = Anchor {
            block,
            offset: page_row_on_top(image, place, &opts),
        };
        self.with_view(|v, p| v.goto(p, at));
    }

    /// The info box's rows for a book, any view: what it says of itself (its
    /// format, title, author and units); for a PDF's pages, their zoom and
    /// what draws them; for a book's text with pictures, what draws those.
    /// `None` for any other document.
    pub(super) fn book_info(
        &mut self,
    ) -> Option<Vec<(&'static str, String)>> {
        let book = self.file().book.clone()?;
        let mut rows = book.facts();
        if self.file().paged.is_some() {
            rows.extend(self.zoom_said().map(|zoom| ("Zoom", zoom)));
            rows.push(("Graphics", self.graphics_said().to_owned()));
        } else if self.file().pictures.is_some() {
            rows.push(("Graphics", self.graphics_said().to_owned()));
        }
        Some(rows)
    }
}

impl FileView {
    /// The page view of its document, taken in anew: the drawings of the
    /// pages it showed before go, kitty's the terminal holds deleted with
    /// the next frame.
    pub(super) fn pages_anew(&mut self) {
        if let Some(old) = self.paged.as_deref_mut() {
            old.drawings.forget(&mut self.image.stale);
        }
        self.book = self.doc.book();
        // The way its reader asked a comic to read.
        if let (Some(book), Some(asked)) = (&self.book, self.reading_asked)
            && book.reading().is_some()
        {
            book.set_reading(asked);
        }
        self.unit = self.book.as_ref().map_or(Unit::Page, |book| book.unit());
        self.find_cover();
        self.forget_text_found();
        self.paged = PagesView::of(self.book.as_ref());
    }
}

impl App {
    /// Draws the pages of the current file's document whose rows the text
    /// pass left blank, `rows`, in the text area `text` laid out as `opts`
    /// say: each page in the column the margins leave, from the column it
    /// is panned to (the file's sideways scroll, no further than its own
    /// edge); the pages near the screen planned, nearest first, those drawn
    /// ahead only while the drawings held keep within their bytes; drawings
    /// no longer planned dropped; and the first page not drawn yet asked
    /// for, when no drawing is on its way. Allocates nothing once its lists
    /// have grown.
    pub(super) fn draw_page_rows(
        &mut self,
        f: &mut Frame,
        text: Rect,
        opts: &LayoutOpts,
        rows: &[ImageRows],
    ) {
        self.ask_about_images();
        let drawing = self.images.drawing();
        let protocol = drawing.protocol();
        let cell_px = self.images.cell_px();
        let budget = self.images.plan_budget();
        let room = self.images.kitty_room();
        let files = (self.images.files.as_ref())
            .is_some_and(|f| f.sending() == Sending::Files);
        let travel = self.travel;
        let file = self.current;
        let (margin, column_width) = page_column(opts);
        let column =
            Rect::new(text.x + margin, text.y, column_width, text.height);
        let shown_match = self.search.shown_match();
        let now = self.anim.now();
        // A zoom asked: the pages it shows are drawn first, while those on
        // screen stay.
        let asked = protocol.and_then(|_| self.asked_pages(opts));
        let asking = asked.is_some();
        let shown_doc = Arc::clone(&self.files[file].doc);
        let FileView {
            name,
            paged,
            hscroll,
            doc,
            ..
        } = &mut self.files[file];
        let (hscroll, doc, name) = (*hscroll, &**doc, &**name);
        let Some(pages) = paged.as_deref_mut() else {
            return;
        };
        pages.drawings.begin(files);
        // A comic's spreads are drawn the way its pages read now.
        let reading = reading_of(&*shown_doc, pages.book.reading());
        let hit = pages.hit_for(shown_match, doc).cloned();
        let hit_on = |page: BlockId| hit.as_ref().filter(|h| h.page == page);
        let marks = |page: BlockId| hit_on(page).map_or(0, |h| h.number);
        let wanted_for = |protocol, page, fit: &ImageFit| {
            DrawingWanted::new(protocol, fit, cell_px, marks(page))
                .reading(reading(page))
        };

        // The plan: the pages a zoom asked shows; the pages on screen, top to
        // bottom; then the next page the way the reader goes, then the one
        // on the other side, each while what is held keeps within the
        // budget, and not while a zoom key holds them off.
        pages.asked = None;
        if let (Some((zoom, asked)), Some(protocol)) = (asked, protocol) {
            let planned = (asked.iter())
                .map(|(page, _, fit)| {
                    (*page, wanted_for(protocol, *page, fit))
                })
                .collect();
            pages.asked = Some((zoom, planned));
            pages.drawings.plan_first(asked);
        }
        let wanted_on_screen = |r: &ImageRows| {
            protocol.map(|protocol| {
                wanted_for(protocol, r.block, &r.image.fit(opts))
            })
        };
        let held_off = pages.ahead_waits(now, asking, rows, wanted_on_screen);
        let around = match (rows.first(), rows.last()) {
            _ if held_off => [None, None],
            (Some(first), Some(last)) => {
                let (after, before) =
                    (doc.next(last.block), doc.prev(first.block));
                match travel {
                    Direction::Forward => [after, before],
                    Direction::Backward => [before, after],
                }
            }
            _ => [None, None],
        };
        pages
            .drawings
            .plan(rows, opts, around, doc, protocol, budget);
        // A page the terminal may have room for, asked, waits for its
        // answer.
        let mut needs = None;
        if let Some(protocol) = protocol {
            needs = pages.drawings.use_planned(
                protocol,
                cell_px,
                |page| hit_on(page).map(|h| (h.number, Arc::clone(&h.rects))),
                &reading,
                room,
                &mut self.images.deletes,
            );
            // A zoom laid out at once: until every page on screen is drawn
            // at it, each shows a drawing of another size placed anew over
            // its cells; then they all show drawn in one frame.
            if pages.re_placing {
                let done = rows.iter().all(|r| {
                    let wanted =
                        wanted_for(protocol, r.block, &r.image.fit(opts));
                    (pages.drawings.drawings.iter()).any(|d| {
                        d.block == r.block
                            && d.wanted == wanted
                            && d.outcome.shows_or_failed()
                    })
                });
                pages.re_placing = !done;
            }
            if pages.re_placing {
                for r in rows {
                    let fit = r.image.fit(opts);
                    let wanted = wanted_for(protocol, r.block, &fit);
                    if let Some(i) = placed_stand_in(
                        &pages.drawings.drawings,
                        r.block,
                        &wanted,
                        &fit,
                    ) {
                        pages.drawings.keep(i);
                    }
                }
            }
        }
        // Drawings no longer planned go; so do the files of those that
        // neither show nor wait to show at a zoom asked.
        let asked = &pages.asked;
        let waits = |page: BlockId, wanted: &DrawingWanted| {
            (asked.as_ref())
                .is_some_and(|(_, asked)| asked.contains(&(page, *wanted)))
        };
        pages
            .drawings
            .keep_planned(&mut self.images.deletes, rows, waits);

        // Each page on screen.
        for r in rows {
            let fit = r.image.fit(opts);
            let pan = if protocol.is_some() {
                hscroll.min(u32::from(fit.cols.saturating_sub(column_width)))
            } else {
                0
            };
            let in_column = ImageFit {
                left: fit.left.saturating_sub(margin),
                ..fit
            };
            // Its pages, from 1: a comic's spread holds two.
            let first = r.block.0 + 1;
            let last = match doc.last_line_holding(r.block) {
                LineNumber::Known(last) => last.max(first),
                _ => first,
            };
            let drawn = protocol.and_then(|protocol| {
                let wanted = wanted_for(protocol, r.block, &fit);
                let drawings = &pages.drawings;
                if pages.re_placing
                    && let Some(i) = placed_stand_in(
                        &drawings.drawings,
                        r.block,
                        &wanted,
                        &fit,
                    )
                {
                    return Some(i);
                }
                drawings.shown(r.block, &wanted)
            });
            let look = match (
                drawing,
                drawn.map(|i| &mut pages.drawings.drawings[i]),
            ) {
                (Drawing::Not(why), _) => {
                    let source = &*r.image.source;
                    pages.note.clear();
                    let format = source.format();
                    let _ = if last > first {
                        write!(
                            pages.note,
                            "{format} · pages {first}–{last} · "
                        )
                    } else {
                        write!(pages.note, "{format} · page {first} · ")
                    };
                    write_size_said(&mut pages.note, source);
                    ImageLook::Note {
                        name,
                        about: &pages.note,
                        why,
                    }
                }
                (_, Some(d)) => match &d.outcome {
                    Outcome::Ready { image, sent, .. } => match image.kitty()
                    {
                        Some(k) if image.can_show(*sent) => {
                            let im = &mut self.images;
                            im.on_screen.push(k.ids.clone());
                            // Placed anew while it stands in at another size.
                            let over = (fit.cols, fit.rows);
                            place_kitty(
                                k,
                                &mut d.placed,
                                over,
                                *sent,
                                &mut im.places,
                            )
                        }
                        Some(_) | None => ImageLook::Blank,
                    },
                    Outcome::Failed(reason) => ImageLook::PageFailed {
                        pages: (first, last),
                        reason,
                    },
                    Outcome::Pending => ImageLook::Blank,
                },
                _ => ImageLook::Blank,
            };
            let area = draw_page(f, text, column, r, in_column, pan, &look);
            let outcome = drawn.map(|i| &pages.drawings.drawings[i].outcome);
            // A part its drawing left blank (a comic's page that can't be
            // drawn, beside one that is) says why over its cells.
            let mut words = Vec::new();
            if let Some(Outcome::Ready { .. }) = outcome {
                for part in r.image.source.unshown() {
                    let column_at = |share: f32| {
                        let col =
                            (share * f32::from(fit.cols)).round() as u32;
                        let x = u32::from(area.x) + col.saturating_sub(pan);
                        u16::try_from(x).unwrap_or(u16::MAX).min(area.right())
                    };
                    let (x0, x1) = (column_at(part.from), column_at(part.to));
                    let blank = Rect::new(x0, area.y, x1 - x0, area.height);
                    words.push(draw_unshown_part(f, blank, &part.why));
                }
            }
            if let Some(Outcome::Ready { image, .. }) = outcome
                && let Some(picture) = image.picture()
            {
                self.images.showing.push(Showing {
                    picture: Picture {
                        id: picture.id,
                        area,
                        first_row: r.first,
                        first_col: u16::try_from(pan).unwrap_or(u16::MAX),
                        parts: Vec::new(),
                        layer: picture.layer,
                        slicer: Arc::clone(&picture.slicer),
                    },
                    cells: picture.cells,
                    playing: None,
                    words,
                });
            }
        }

        // Pages the terminal may have room for: it is asked, once, and they
        // wait, blank, for its answer (with no question to ask, they say
        // they have no room from the next frame on).
        if let Some(needs) = needs {
            self.ask_the_store(needs, None);
        }
        // One job at a time: a page on screen whose drawing waits for its
        // files first, then the first page planned not drawn yet.
        let Some(protocol) = protocol else {
            return;
        };
        if self.images.running.is_some() || self.images.job.is_some() {
            return;
        }
        let next = self.files[file].paged.as_deref().and_then(|pages| {
            // Shows, or waits to show at a zoom asked.
            let asked = &pages.asked;
            let waits = |page: BlockId, wanted: &DrawingWanted| {
                (asked.as_ref()).is_some_and(|(_, asked)| {
                    asked.contains(&(page, *wanted))
                })
            };
            pages.drawings.next_job(
                rows,
                protocol,
                cell_px,
                (marks, &reading),
                waits,
            )
        });
        if let Some(next) = next {
            self.start_next(file, next, protocol);
        }
    }

    /// The current file's page drawings: each page's number from 1, whether
    /// a hit is drawn into it, and whether it is drawn.
    #[cfg(test)]
    pub(crate) fn page_drawings(&self) -> Vec<(u64, bool, bool)> {
        self.file()
            .block_drawings()
            .map_or_else(Vec::new, BlockDrawings::drawn)
    }

    /// The most bytes a view's page drawings beyond those on screen may hold.
    #[cfg(test)]
    pub(crate) fn set_held_page_bytes(&mut self, bytes: u64) {
        self.images.page_bytes = bytes;
    }

    /// The most bytes pixels decoded whole may take to be kept: a picture's,
    /// a view's pages' together.
    #[cfg(test)]
    pub(crate) fn set_kept_bytes(&mut self, bytes: u64) {
        self.images.set_kept_cap(bytes);
    }

    /// The ids the current file's page drawings the terminal holds take.
    #[cfg(test)]
    pub(crate) fn page_ids_sent(&mut self) -> Vec<Range<u32>> {
        let Some(drawings) = self.files[self.current].block_drawings_mut()
        else {
            return Vec::new();
        };
        drawings
            .ready()
            .filter(|(_, sent)| **sent)
            .filter_map(|(image, _)| image.kitty().map(|k| k.ids.clone()))
            .collect()
    }
}
