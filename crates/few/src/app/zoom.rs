//! Zooming a picture: `+` and `-` step along a browser's ladder of sizes,
//! the size the picture opens at sitting among them where its size falls,
//! and `0` goes back to that size. Steps up stop where the picture can't be
//! drawn any larger, steps down below that size where it would be less
//! than a cell, so `-` always takes back a `+`. Each file keeps its own
//! zoom. The picture on screen stays there while the size asked is drawn,
//! and the screen keeps its layout until then; in kitty a still picture of
//! one image is placed anew at the size asked at once, the terminal fitting
//! the pixels it holds into it, and sharpens once drawn. A zoom keeps the
//! middle of what shows where it is, and a picture wider than the text
//! pans sideways. A document of pages zooms all its pages at once, on the
//! ladder of the page in the middle of the screen: the pages on screen stay
//! until the pages the zoom asked shows are drawn. A book's cover zooms as a
//! picture does, its fit a screen of text rows: the cover on screen stays
//! until it is drawn at the zoom asked, the line on top staying on top while
//! the cover lies above it.
//!
//! A kitty terminal keeps the images few sends up to a total of bytes, and
//! shows nothing for one past it: a step up stops where the picture, the
//! cover, or the pages that can show at once would need more than it holds.
//! Until it is asked, it is taken to hold the least such a terminal does;
//! the first step past that asks it, once, whether it holds more, and waits
//! for its answer (as does the first drawing that needs more, a size a
//! picture or the pages open at included).

use std::sync::Arc;

use few_doc::{
    Anchor, FALLBACK_CELL_PX, ImageBlock, ImageFit, ImageSource, ImageZoom,
    LayoutOpts, PageMargins, Viewport, cover_fit, page_fit, zoomed_fit,
};
use few_fmt_image::MAX_SIXEL_PIXELS;
use few_graphics::Protocol;

use super::images::{kitty_bytes, picture_block, render_px};
use super::marks::Spot;
use super::pages::page_column;
use super::{App, Stream};

/// The percentages of its browser size a picture steps through, as
/// browsers step through theirs.
pub(super) const ZOOM_LADDER: [u16; 18] = [
    10, 25, 33, 50, 67, 75, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400,
    500, 800,
];

/// The most steps one key takes: past them, every stop was passed.
const MOST_STEPS: u64 = ZOOM_LADDER.len() as u64 + 1;

/// What shows of a picture: its size in cells (columns, rows), its column
/// and its row shown first, and the text area it shows in (columns, rows).
#[derive(Clone, Copy, Debug)]
pub(super) struct PictureView {
    cells: (u16, u32),
    pan: u32,
    top: u32,
    area: (u16, u16),
}

/// The column and the row a picture shown as `from` shows from once it is
/// `to_cells` large: what was in the middle of the text area stays there,
/// as near as whole cells allow, the view inside the picture; a side that
/// fits the area shows from its edge.
pub(super) fn keep_middle(
    from: PictureView,
    to_cells: (u16, u32),
) -> (u32, u32) {
    let (cols, rows) = from.cells;
    let (width, height) = from.area;
    let columns = (from.pan, u32::from(width), u32::from(cols));
    (
        middle_kept(columns, u32::from(to_cells.0)),
        middle_kept((from.top, u32::from(height), rows), to_cells.1),
    )
}

/// How many columns a step sideways pans a picture laid out in cells of
/// `cell_px`: as far as a line down moves it, a cell's height, in the
/// whole columns nearest to that (halves up), at least one.
pub(super) fn pan_step(cell_px: (u16, u16)) -> u32 {
    let (w, h) = if cell_px.0 == 0 || cell_px.1 == 0 {
        FALLBACK_CELL_PX
    } else {
        cell_px
    };
    let (w, h) = (u32::from(w), u32::from(h));
    ((2 * h + w) / (2 * w)).max(1)
}

/// Along one side: where a view `view` long that shows a picture `size`
/// long from `start` starts once the picture is `new_size` long.
fn middle_kept((start, view, size): (u32, u32, u32), new_size: u32) -> u32 {
    let size = f64::from(size.max(1));
    let end = f64::from(start.saturating_add(view)).min(size);
    // The share of the picture at the middle of what shows of it.
    let middle = (f64::from(start) + end) / 2.0 / size;
    let last = new_size.saturating_sub(view);
    let start =
        (middle * f64::from(new_size) - f64::from(view) / 2.0).round();
    // Within 0..=last, a whole number: exact as a u32.
    start.clamp(0.0, f64::from(last)) as u32
}

/// What a zoom key asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ZoomStep {
    /// The next size up.
    In,
    /// The next size down.
    Out,
    /// The size the picture opened at.
    Reset,
}

/// The sizes the current picture can be shown at, as the screen lays it
/// out at its fit.
struct Ladder {
    source: Arc<dyn ImageSource>,
    /// The picture's size in pixels.
    size: (u32, u32),
    cell_px: (u16, u16),
    /// The text's width in columns at the fit.
    width: u16,
    /// The display's scale: at 100% each of the picture's pixels is this
    /// many of the terminal's a side, as a browser shows it.
    scale: u8,
    /// The scale the fit is shown at: the display's, or less where sixel
    /// can't draw it that large.
    fit_scale: u8,
    /// Whose limits the drawing keeps to: the protocol pictures are drawn
    /// through, sixel's while that is still being found out, none where
    /// nothing draws them.
    protocol: Option<Protocol>,
    /// How it is fitted: as a picture, or as a page in the column its
    /// margins leave.
    fits: Fits,
    /// The most bytes of kitty's images the terminal holds together, when
    /// it draws kitty's.
    store: Option<u64>,
}

/// How what a ladder sizes is fitted to the text.
#[derive(Clone, Copy, Debug)]
enum Fits {
    /// A picture ([`zoomed_fit`]).
    Picture,
    /// A page among others, with these margins round it ([`page_fit`]), of
    /// `count` pages shown over `text_rows` rows.
    Page {
        margins: PageMargins,
        text_rows: u16,
        count: u32,
    },
    /// A book's cover, fitted to this many text rows ([`cover_fit`]).
    Cover(u16),
}

impl Ladder {
    /// Where and how large the picture shows at `zoom`.
    fn fit(&self, zoom: ImageZoom) -> ImageFit {
        let scale = match zoom {
            ImageZoom::Fit => self.fit_scale,
            ImageZoom::Percent(_) => self.scale,
        };
        match self.fits {
            Fits::Picture => {
                zoomed_fit(self.size, self.cell_px, self.width, scale, zoom)
            }
            Fits::Page { margins, .. } => page_fit(
                self.size,
                self.cell_px,
                self.width,
                scale,
                zoom,
                margins,
            ),
            Fits::Cover(rows) => cover_fit(
                self.size,
                self.cell_px,
                self.width,
                rows,
                scale,
                zoom,
            ),
        }
    }

    /// The picture's longer side, and whether it is its width.
    fn long_side(&self) -> (u64, bool) {
        let (w, h) = (self.size.0.max(1), self.size.1.max(1));
        (u64::from(w.max(h)), w >= h)
    }

    /// How large `zoom` shows the picture, exactly, to put the stops in
    /// order: its longer side in hundredths of a pixel.
    fn order(&self, zoom: ImageZoom) -> u64 {
        let (long, wide) = self.long_side();
        match zoom {
            ImageZoom::Fit => {
                let shown = self.fit(ImageZoom::Fit).shown;
                100 * u64::from(if wide { shown.0 } else { shown.1 })
            }
            ImageZoom::Percent(p) => {
                u64::from(p) * long * u64::from(self.scale.max(1))
            }
        }
    }

    /// The fit's share of the browser's size along the picture's longer
    /// side, in percent: rounded, at least 1.
    fn fit_percent(&self) -> u16 {
        let (long, _) = self.long_side();
        let whole = long * u64::from(self.scale.max(1));
        // Halves up: round(100 · fit / whole).
        let percent = (2 * self.order(ImageZoom::Fit) + whole) / (2 * whole);
        u16::try_from(percent.max(1)).unwrap_or(u16::MAX)
    }

    /// The next stop up or down from `at`: the rungs of the ladder, but the
    /// one at the fit's own percentage, and the fit where its size falls.
    fn next(&self, at: ImageZoom, up: bool) -> Option<ImageZoom> {
        let fit = self.fit_percent();
        let here = self.order(at);
        let stops = ZOOM_LADDER
            .iter()
            .filter(|&&p| p != fit)
            .map(|&p| ImageZoom::Percent(p))
            .chain([ImageZoom::Fit])
            .map(|zoom| (self.order(zoom), zoom));
        let next = if up {
            stops.filter(|(o, _)| *o > here).min_by_key(|(o, _)| *o)
        } else {
            stops.filter(|(o, _)| *o < here).max_by_key(|(o, _)| *o)
        };
        next.map(|(_, zoom)| zoom)
    }

    /// Whether the picture may be shown at `zoom`, reached going up or
    /// down: it can be drawn (see [`Ladder::drawable`]), and going up the
    /// terminal has room for it (see [`Ladder::past_the_store`]).
    fn allows(&self, zoom: ImageZoom, up: bool) -> bool {
        self.drawable(zoom, up) && !(up && self.past_the_store(zoom))
    }

    /// Whether the picture at `zoom`, larger than the fit, takes more bytes
    /// than kitty's terminal holds of images (never under another
    /// protocol).
    fn past_the_store(&self, zoom: ImageZoom) -> bool {
        zoom != ImageZoom::Fit
            && self.order(zoom) >= self.order(ImageZoom::Fit)
            && self.store.is_some_and(|store| self.stored(zoom) > store)
    }

    /// The bytes kitty's terminal holds for the picture at `zoom`: four a
    /// pixel of its drawing, padded to whole cells. For pages, those of the
    /// page sized, times the most that show at once: as many as cover the
    /// text rows and one more, where one ends and the next begins.
    fn stored(&self, zoom: ImageZoom) -> u64 {
        let fit = self.fit(zoom);
        let one = kitty_bytes(fit, self.source.scalable(), self.cell_px);
        let Fits::Page {
            margins,
            text_rows,
            count,
        } = self.fits
        else {
            return one;
        };
        let rows = fit.rows.saturating_add(2 * u32::from(margins.rows()));
        let most = u32::from(text_rows).div_ceil(rows.max(1)) + 1;
        one.saturating_mul(u64::from(most.min(count)))
    }

    /// Whether the picture can be shown at `zoom`, reached going up or
    /// down. The fit, where it opens, always: a page fitted to its column
    /// may show larger than any other stop. Smaller than the fit, either
    /// way, while it is at least one cell each way. Larger, going down
    /// always (so `-` always takes back a `+`, and `+` a `-`), and going up
    /// while its columns fit the screen's count of them and the source
    /// draws what few would render for it, for sixel no larger than its
    /// encoder may hold.
    fn drawable(&self, zoom: ImageZoom, up: bool) -> bool {
        if zoom == ImageZoom::Fit {
            return true;
        }
        let fit = self.fit(zoom);
        let (cw, ch) = self.cell_px;
        if self.order(zoom) < self.order(ImageZoom::Fit) {
            return fit.shown.0 >= u32::from(cw)
                && fit.shown.1 >= u32::from(ch);
        }
        if !up {
            return true;
        }
        let cols = u64::from(fit.shown.0).div_ceil(u64::from(cw.max(1)));
        let drawn = render_px(fit, self.protocol, self.source.scalable());
        let pixels = u64::from(drawn.0) * u64::from(drawn.1);
        let held = self.protocol != Some(Protocol::Sixel)
            || pixels <= MAX_SIXEL_PIXELS;
        cols <= u64::from(u16::MAX) && held && self.source.can_draw_at(drawn)
    }
}

impl App {
    /// Whether the zoom keys are the current file's: it is a picture, a
    /// picture still arriving, a document's pages, or a book whose cover
    /// shows on screen as a picture (past it the keys are the text's).
    pub(super) fn picture_keys(&mut self) -> bool {
        self.file().paged.is_some()
            || self.current_is_image()
            || self.picture_arriving()
            || self.cover_on_screen()
    }

    /// Whether the current file is a picture still arriving.
    pub(super) fn picture_arriving(&self) -> bool {
        let stream = self.file().stream.as_ref();
        stream.is_some_and(Stream::awaits_picture)
    }

    /// The sizes the current file's picture can be shown at, every one
    /// reckoned at the width its fit is laid out at; `None` when it is no
    /// picture.
    fn ladder(&mut self) -> Option<Ladder> {
        // Laid out at the display's scale, as a frame would be.
        self.settle_display_scale();
        if self.file().paged.is_some() {
            return self.page_ladder();
        }
        if let Some(cover) = self.file().cover {
            return self.cover_ladder(cover);
        }
        let doc = &self.file().doc;
        let source = picture_block(&**doc)?.source;
        let size = source.size_px();
        let width = self.fit_width(size);
        Some(Ladder {
            size,
            source,
            cell_px: self.images.cell_px(),
            width,
            scale: self.images.scale(),
            fit_scale: self.picture_scale(width),
            protocol: self.images.limiting_protocol(),
            fits: Fits::Picture,
            store: self.images.kitty_store(),
        })
    }

    /// The sizes the current file's pages can be shown at: those of the
    /// page in the middle of the screen, in the column its margins leave,
    /// reckoned at the width the pages are laid out at now. Every other
    /// page shows at the same percentage, in its own shape.
    fn page_ladder(&mut self) -> Option<Ladder> {
        let page = self.reference_page()?;
        let count = self.file().paged.as_deref()?.book.units();
        let text_rows = self.view_height();
        let opts = self.layout_opts();
        let scale = self.images.scale();
        Some(Ladder {
            size: page.source.size_px(),
            source: page.source,
            cell_px: self.images.cell_px(),
            width: opts.width,
            scale,
            fit_scale: scale,
            protocol: self.images.limiting_protocol(),
            fits: Fits::Page {
                margins: opts.page_margins,
                text_rows,
                count,
            },
            store: self.images.kitty_store(),
        })
    }

    /// The sizes the current book's cover, block `cover`, can be shown at:
    /// fitted to the text rows at the width the text is laid out at now.
    fn cover_ladder(&mut self, cover: few_doc::BlockId) -> Option<Ladder> {
        let image = self.file().doc.block(cover).as_image()?.clone();
        let opts = self.layout_opts();
        let scale = self.images.scale();
        Some(Ladder {
            size: image.source.size_px(),
            source: image.source,
            cell_px: self.images.cell_px(),
            width: opts.width,
            scale,
            fit_scale: scale,
            protocol: self.images.limiting_protocol(),
            fits: Fits::Cover(opts.page_margins.screen_rows()),
            store: self.images.kitty_store(),
        })
    }

    /// Whether the current book's cover shows on screen now.
    pub(super) fn cover_on_screen(&mut self) -> bool {
        let Some(cover) = self.file().cover else {
            return false;
        };
        let mut shown = false;
        self.with_view(|v, p| {
            v.each_visible_row(p, |_, r| shown |= r.block == cover)
        });
        shown
    }

    /// The page holding the screen's middle row (the first page when no
    /// row shows).
    fn reference_page(&mut self) -> Option<ImageBlock> {
        let rows = self.with_view(|v, p| v.visible_rows(p));
        let doc = &self.file().doc;
        let id = rows
            .get(rows.len() / 2)
            .map(|r| r.block)
            .or_else(|| doc.first())?;
        doc.block(id).as_image().cloned()
    }

    /// The text's width while the current file's picture, `size` pixels,
    /// shows at its fit, as [`App::placement`] lays it out then: without
    /// the mark column and the gutter, and with `--scrollbar` without its
    /// column too when the fit is taller than the text rows. A zoom that
    /// fits the screen has every column, while the fit keeps its own width,
    /// so the stops stay where they are whatever the zoom.
    fn fit_width(&mut self, size: (u32, u32)) -> u16 {
        let w = self.size.0;
        let full = self.place_at(w, false);
        let width = full.opts.width;
        if !self.opts.scrollbar || w < 2 || full.area.height == 0 {
            return width;
        }
        let scale = self.picture_scale(width);
        let fit = zoomed_fit(
            size,
            self.images.cell_px(),
            width,
            scale,
            ImageZoom::Fit,
        );
        if fit.rows <= u32::from(full.area.height) {
            width
        } else {
            self.place_at(w - 1, true).opts.width
        }
    }

    /// `+` and `-` take `count` steps (one without), stopping at the first
    /// one the picture can't take, which is said; `0` goes back to the size
    /// it opened at. A picture still arriving has no size yet: that is said.
    /// A step up that only kitty's terminal has no room for asks it, once,
    /// whether it holds more (see [`App::ask_the_store`]): the key waits
    /// for its answer, then goes again from the zoom asked; meanwhile a
    /// step up waits in its place (see [`App::zoom_waits`]).
    pub(super) fn zoom(&mut self, step: ZoomStep, count: Option<u64>) {
        if self.picture_arriving() {
            self.notice("The picture is still arriving");
            return;
        }
        let Some(ladder) = self.ladder() else {
            return;
        };
        if self.zoom_waits(step, count) {
            return;
        }
        let from = self.file().image.zoom();
        let to = match step {
            ZoomStep::Reset => ImageZoom::Fit,
            ZoomStep::In | ZoomStep::Out => {
                let up = step == ZoomStep::In;
                let mut at = from;
                for _ in 0..count.unwrap_or(1).min(MOST_STEPS) {
                    let next = ladder.next(at, up);
                    match next.filter(|&zoom| ladder.allows(zoom, up)) {
                        Some(next) => at = next,
                        None => {
                            // Past the room kitty's terminal is known to
                            // have, and no other limit: it may have more.
                            if let Some(next) = next
                                && up
                                && ladder.drawable(next, up)
                                && self.ask_the_store(
                                    ladder.stored(next),
                                    Some((step, count)),
                                )
                            {
                                return;
                            }
                            self.notice(if up {
                                "Can't zoom in further"
                            } else {
                                "Can't zoom out further"
                            });
                            break;
                        }
                    }
                }
                at
            }
        };
        if to == from {
            return;
        }
        // Asked by its key: the view of a mark gone to is landed on no more,
        // and pages ahead wait for those it shows.
        self.file_mut().image.landing = None;
        if let Some(pages) = self.file_mut().paged.as_deref_mut() {
            pages.zoom_key();
        }
        self.ask_zoom_of(&ladder, to);
    }

    /// Asks the current file's picture, or its pages, to show at `to`, as
    /// a zoom key does once it knows where it goes; nothing when it is the
    /// zoom asked already, or for a file of neither.
    pub(super) fn zoom_to(&mut self, to: ImageZoom) {
        let Some(ladder) = self.ladder() else {
            return;
        };
        if to != self.file().image.zoom() {
            self.ask_zoom_of(&ladder, to);
        }
    }

    /// Whether the current file's picture can show at `zoom` now, reached
    /// from the zoom asked as `+` or `-` would reach it (see
    /// [`Ladder::allows`]): other cells, or another display, may refuse a
    /// zoom it once took.
    pub(super) fn takes_zoom(&mut self, zoom: ImageZoom) -> bool {
        let Some(ladder) = self.ladder() else {
            return false;
        };
        let from = self.file().image.zoom();
        ladder.allows(zoom, ladder.order(zoom) > ladder.order(from))
    }

    /// Asks `to` of the current file's picture or pages, whose sizes
    /// `ladder` gives.
    fn ask_zoom_of(&mut self, ladder: &Ladder, to: ImageZoom) {
        // A glide or a flash lands first: its rows belong to the size shown.
        self.finish_scroll();
        self.cancel_pulse();
        if self.file().paged.is_some() {
            // The pages on screen stay there until those the size asked
            // shows are drawn (see `App::show_zoom_asked`); where the
            // terminal draws none, that size is laid out now, and so it is
            // where kitty can place every page it shows anew at once.
            let drawn = self.images.drawing().protocol().is_some();
            let at_once = self.pages_at_once(to);
            let shown = self.file().image.layout_zoom();
            if self
                .file_mut()
                .image
                .ask_page_zoom(to, drawn && at_once.is_none())
            {
                if let Some(pages) = self.file_mut().paged.as_deref_mut() {
                    pages.re_placing = at_once == Some(true);
                }
                self.refit_pages(shown, to);
            }
            return;
        }
        if self.file().cover.is_some() {
            // The cover on screen stays there until it is drawn at the size
            // asked; one not on screen, or where the terminal draws none,
            // takes it at once.
            let drawn = self.images.drawing().protocol().is_some()
                && self.cover_on_screen();
            let shown = self.file().image.layout_zoom();
            if self.file_mut().image.ask_page_zoom(to, drawn) {
                self.refit_cover(ladder, shown, to);
            }
            return;
        }
        // A picture on screen stays there until the size asked is drawn
        // (see `App::show_zoom_asked`): placed anew at that size at once
        // where kitty can, else at its own size; with none, that size is
        // laid out now.
        let re_place = self.re_places(ladder.fit(to));
        let fit_of = |zoom| ladder.fit(zoom);
        if let Some((shown, laid_out)) =
            self.file_mut().image.ask_zoom(to, &fit_of, re_place)
        {
            self.refit_picture(
                ladder.fit(shown),
                ladder.fit(laid_out),
                laid_out,
            );
        }
    }

    /// The current file's picture, laid out as `from`, is laid out as `to`,
    /// at `zoom`: the view lands on the mark gone to at that zoom (see
    /// [`App::land_picture`]), else keeps the middle of what showed (see
    /// [`App::refit_view`]).
    fn refit_picture(
        &mut self,
        from: ImageFit,
        to: ImageFit,
        zoom: ImageZoom,
    ) {
        let landing = &mut self.file_mut().image.landing;
        match landing.take_if(
            |spot| matches!(spot, Spot::Picture(p) if p.zoom == zoom),
        ) {
            Some(Spot::Picture(spot)) => self.land_picture(spot),
            _ => self.refit_view(from, to),
        }
    }

    /// The current book's cover, whose sizes `ladder` gives, is laid out at
    /// zoom `to`, no longer at `from`: on top, it keeps the middle of what
    /// showed of it (see [`App::refit_view`]); the line on top stays on top
    /// while the cover lies above it.
    fn refit_cover(
        &mut self,
        ladder: &Ladder,
        from: ImageZoom,
        to: ImageZoom,
    ) {
        let fv = self.file();
        if fv.cover == Some(fv.viewport.top().block) {
            self.refit_view(ladder.fit(from), ladder.fit(to));
        }
    }

    /// The current book's cover shows at the zoom asked, no longer at the one
    /// shown.
    pub(super) fn show_cover_zoom(&mut self) {
        let st = &self.file().image;
        let (shown, asked) = (st.layout_zoom(), st.zoom());
        if let Some(ladder) = self.ladder() {
            self.refit_cover(&ladder, shown, asked);
        }
        self.file_mut().image.set_zoom(asked);
    }

    /// The current file's pages are laid out at zoom `to`, no longer at
    /// `from`: the view keeps the middle of what showed (see
    /// [`App::pages_view_at`]).
    pub(super) fn refit_pages(&mut self, from: ImageZoom, to: ImageZoom) {
        if from == to {
            return;
        }
        let base = self.layout_opts();
        let at = |image_zoom| LayoutOpts { image_zoom, ..base };
        let (viewport, pan) = self.pages_view_at(at(from), at(to));
        let fv = self.file_mut();
        fv.viewport = viewport;
        fv.hscroll = pan;
    }

    /// Where the current file's pages, laid out as `from` shows them now,
    /// show from once laid out as `to`, and how far they pan: the page at
    /// the screen's middle row stays there, that row's height on it in
    /// the middle of the screen (its blank rows above or below keeping
    /// their side), and the middle column of that page stays the middle
    /// column, as near as whole cells allow.
    pub(super) fn pages_view_at(
        &mut self,
        from: LayoutOpts,
        to: LayoutOpts,
    ) -> (Viewport, u32) {
        let (_, column) = page_column(&from);
        let fv = self.file_mut();
        let (viewport, hscroll) = (fv.viewport, fv.hscroll);
        let rows = {
            let (v, mut p) = fv.parts(from);
            v.visible_rows(&mut p)
        };
        let Some(middle) = rows.get(rows.len() / 2).copied() else {
            return (viewport, hscroll);
        };
        // Back at the fit a comic's spread is whole on the screen: the one in
        // the middle, from its top.
        let whole = fv.paged.as_ref().is_some_and(|pages| pages.fits_screen);
        if whole && to.image_zoom == ImageZoom::Fit {
            return (
                Viewport::at(Anchor::start(middle.block), viewport.height()),
                0,
            );
        }
        let block = fv.doc.block(middle.block);
        let Some(image) = block.as_image() else {
            return (viewport, hscroll);
        };
        let (was, now) = (image.fit(&from), image.fit(&to));
        let row = match image.image_row(middle.row, &was) {
            Some(r) => {
                let y = r as f32 / was.rows as f32;
                let within = ((y * now.rows as f32) as u32)
                    .min(now.rows.saturating_sub(1));
                now.top + within
            }
            None if middle.row < was.top as usize => middle.row as u32,
            None => now.top + now.rows,
        };
        let at = Anchor {
            block: middle.block,
            offset: row,
        };
        let mut v = Viewport::at(at, viewport.height());
        let (_, mut p) = fv.parts(to);
        v.scroll(&mut p, -(rows.len() as i64 / 2));
        let column = u32::from(column);
        let room = u32::from(was.cols).saturating_sub(column);
        let start = (hscroll.min(room), column, u32::from(was.cols));
        (v, middle_kept(start, u32::from(now.cols)))
    }

    /// The current file's picture is laid out at zoom `to`, no longer at
    /// `from`: the view keeps the middle of what showed (see
    /// [`App::refit_view`]), or lands on the mark gone to at `to`.
    pub(super) fn refit_zoom(&mut self, from: ImageZoom, to: ImageZoom) {
        if let Some(ladder) = self.ladder() {
            self.refit_picture(ladder.fit(from), ladder.fit(to), to);
        }
    }

    /// Where and how large the current file's picture shows at `zoom`, laid
    /// out as the screen would; `None` when it is no picture.
    pub(super) fn fit_at(&mut self, zoom: ImageZoom) -> Option<ImageFit> {
        Some(self.ladder()?.fit(zoom))
    }

    /// The percentage of its browser size the current file's picture shows
    /// at `zoom` (at the fit, rounded, at least 1); `None` when it is no
    /// picture.
    pub(super) fn zoom_percent(&mut self, zoom: ImageZoom) -> Option<u16> {
        match zoom {
            ImageZoom::Percent(percent) => Some(percent),
            ImageZoom::Fit => Some(self.ladder()?.fit_percent()),
        }
    }

    /// The picture's layout went from `from` to `to`: the view keeps what
    /// showed in its middle there (see [`keep_middle`]), inside the
    /// picture, never past where its last row or column is the text's last.
    pub(super) fn refit_view(&mut self, from: ImageFit, to: ImageFit) {
        if from == to {
            return;
        }
        let area = (self.layout_opts().width, self.content_height());
        let fv = self.file_mut();
        let top = fv.viewport.top();
        let shown = PictureView {
            cells: (from.cols, from.rows),
            pan: fv.hscroll,
            top: top.offset,
            area,
        };
        let (pan, row) = keep_middle(shown, (to.cols, to.rows));
        fv.hscroll = pan;
        let top = Anchor { offset: row, ..top };
        fv.viewport = Viewport::at(top, fv.viewport.height());
    }

    /// How far the current file's picture pans sideways: the columns it
    /// takes past the text's width; 0 when it fits, when it isn't drawn,
    /// or for text.
    pub(super) fn max_pan(&mut self) -> u32 {
        let opts = self.layout_opts();
        if let Some(pages) = self.file().paged.as_deref() {
            // Each page pans no further than its own edge as it is drawn.
            let drawn = self.images.protocol().is_some();
            return if drawn { pages.pan_room(&opts) } else { 0 };
        }
        if let Some(cover) = self.file().cover {
            // A book's cover, as it is drawn.
            let block = self.file().doc.block(cover);
            let drawn = self.images.protocol().is_some();
            let room = |image: &few_doc::ImageBlock| {
                u32::from(image.fit(&opts).cols.saturating_sub(opts.width))
            };
            return block.as_image().filter(|_| drawn).map_or(0, room);
        }
        let Some(size) = self.current_picture_px() else {
            return 0;
        };
        let cell_px = self.images.cell_px();
        let fit = zoomed_fit(
            size,
            cell_px,
            opts.width,
            opts.image_scale,
            opts.image_zoom,
        );
        self.pan_room(fit, opts.width)
    }

    /// How far the current file's picture, placed as `fit` in text `width`
    /// columns wide, pans: the columns it takes past them, while it is
    /// drawn or on its way to be. A note or a failure in its place shows
    /// the same whatever the pan, so then there is none.
    pub(super) fn pan_room(&self, fit: ImageFit, width: u16) -> u32 {
        if self.picture_is_drawn() {
            u32::from(fit.cols.saturating_sub(width))
        } else {
            0
        }
    }

    /// What `=` says of the current picture's zoom: at the fit its
    /// percentage (`42%`), else the zoom and where `0` goes back to (`150%
    /// (0: back to 42%)`).
    pub(super) fn zoom_said(&mut self) -> Option<String> {
        let fit = self.ladder()?.fit_percent();
        Some(match self.file().image.zoom() {
            ImageZoom::Fit => format!("{fit}%"),
            ImageZoom::Percent(p) => format!("{p}% (0: back to {fit}%)"),
        })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{PictureView, keep_middle};

    /// On one axis, a view `view` long from `start` of a picture `size`
    /// long went to `new_start` of it grown or shrunk to `new_size`: it
    /// lies within the picture, from its first cell when it fits the view;
    /// and where it is larger than the view and the view is not held at
    /// one of its edges, the middle of what showed is in the middle of
    /// what shows, within a cell.
    fn keeps_its_middle(
        (start, view, size): (u32, u32, u32),
        (new_start, new_size): (u32, u32),
    ) -> Result<(), TestCaseError> {
        let last = new_size.saturating_sub(view);
        prop_assert!(new_start <= last, "{new_start} past {last}");
        let end = (start + view).min(size);
        let middle = f64::from(start + end) / 2.0 / f64::from(size);
        if new_size > view && new_start != 0 && new_start != last {
            let shown = f64::from(new_start) + f64::from(view) / 2.0;
            let off = (shown - middle * f64::from(new_size)).abs();
            prop_assert!(off <= 1.0, "{off} cells off");
        }
        Ok(())
    }

    proptest! {
        /// Whatever the picture, the window, the place shown and the new
        /// size, along both sides.
        #[test]
        fn the_middle_stays_within_a_cell(
            cells in (1u16..3000, 1u32..3000),
            area in (1u16..400, 1u16..200),
            starts in (0u32..3000, 0u32..3000),
            to_cells in (1u16..3000, 1u32..3000),
        ) {
            // Shown from anywhere it can be.
            let pan =
                starts.0 % (u32::from(cells.0.saturating_sub(area.0)) + 1);
            let top =
                starts.1 % (cells.1.saturating_sub(u32::from(area.1)) + 1);
            let from = PictureView {
                cells,
                pan,
                top,
                area,
            };
            let (new_pan, new_top) = keep_middle(from, to_cells);
            let (cols, to_cols) = (u32::from(cells.0), u32::from(to_cells.0));
            keeps_its_middle(
                (pan, u32::from(area.0), cols),
                (new_pan, to_cols),
            )?;
            keeps_its_middle(
                (top, u32::from(area.1), cells.1),
                (new_top, to_cells.1),
            )?;
        }
    }
}
