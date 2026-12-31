//! The pictures of a page's preview (or a book's text), drawn where they
//! stand: many at a time as a PDF's pages are (those on screen, then the one
//! next the way the reader goes, then the one behind, those ahead only while
//! what the drawings hold keeps within their bytes), each beside the lead of
//! what holds it (a quote's bar); or each as its one line where the terminal
//! draws none. A picture that can't be drawn becomes its line saying why, for
//! good; one held back by drawings still at work elsewhere is tried again. A
//! book's cover is drawn at the zoom asked while it shows at the zoom shown,
//! and pans.

use std::sync::Arc;

use few_doc::{
    Block, BlockId, Book, Direction, Document, ImageKind, LayoutOpts,
    Rendered, Viewport,
};
use few_fmt_image::deadline::BUSY;
use few_term::{Frame, Picture};
use ratatui_core::layout::Rect;

use super::drawings::{BlockDrawings, DrawingWanted};
use super::images::{Drawing, NO_ROOM, Outcome, Showing};
use super::{App, FileView};
use crate::picture_files::Sending;
use crate::ui::{
    ImageLook, ImageRows, draw_image, draw_lead, draw_unshown_part,
};
use few_doc::ImageZoom;

/// The drawings of a preview's pictures.
#[derive(Default)]
pub(crate) struct PicturesView {
    pub(super) drawings: BlockDrawings,
    /// Whether its pictures show as their lines, as its document was last
    /// told.
    lines: bool,
    /// While a book's cover is asked a zoom it doesn't show yet: that zoom,
    /// and the drawing of the cover it wants, as the last frame planned it.
    asked: Option<(ImageZoom, BlockId, DrawingWanted)>,
}

impl PicturesView {
    /// Whether the cover is drawn at `zoom`, as the last frame planned it, or
    /// can't be.
    fn asked_drawn(&self, zoom: ImageZoom) -> bool {
        self.asked.is_some_and(|(asked, cover, wanted)| {
            asked == zoom
                && (self.drawings.drawings.iter()).any(|d| {
                    d.block == cover
                        && d.wanted == wanted
                        && d.outcome.shows_or_failed()
                })
        })
    }

    /// Whether `block` drawn as `wanted` waits to show at the zoom asked.
    fn waits(&self, block: BlockId, wanted: &DrawingWanted) -> bool {
        self.asked.is_some_and(|(_, cover, asked)| {
            cover == block && asked == *wanted
        })
    }
}

impl PicturesView {
    /// The view of the pictures of a document made from a source, when it has
    /// any.
    pub(super) fn of(
        rendered: Option<&Arc<dyn Rendered>>,
    ) -> Option<Box<PicturesView>> {
        rendered
            .filter(|rendered| rendered.has_pictures())
            .map(|_| Box::default())
    }
}

/// The block of `book`'s cover in `doc`, its view: its first block, while
/// that shows as a cover (not as its line).
pub(super) fn cover_of(
    book: Option<&Arc<dyn Book>>,
    doc: &dyn Document,
) -> Option<BlockId> {
    book?;
    let first = doc.first()?;
    let cover = matches!(
        &*doc.block(first),
        Block::Image(image) if image.kind == ImageKind::Cover
    );
    cover.then_some(first)
}

impl FileView {
    /// The pictures of its document, taken in anew: the drawings of those it
    /// showed before go, kitty's the terminal holds deleted with the next
    /// frame.
    pub(super) fn pictures_anew(&mut self) {
        if let Some(old) = self.pictures.as_deref_mut() {
            old.drawings.forget(&mut self.image.stale);
        }
        self.pictures = PicturesView::of(self.rendered.as_ref());
        self.find_cover();
    }

    /// Looks again whether its book's cover shows as a picture.
    pub(super) fn find_cover(&mut self) {
        self.cover = cover_of(self.book.as_ref(), &*self.doc);
    }
}

impl App {
    /// Before the current preview is laid out: its pictures show as their
    /// lines when the terminal draws none, else as pictures (their boxes
    /// blank while it is asked). A change lays it out anew, the line on top
    /// staying on top.
    pub(super) fn settle_pictures(&mut self) {
        let Some(pictures) = &self.files[self.current].pictures else {
            return;
        };
        let lines = matches!(self.images.drawing(), Drawing::Not(_));
        if pictures.lines == lines {
            return;
        }
        let fv = self.file_mut();
        if let Some(pictures) = fv.pictures.as_deref_mut() {
            pictures.lines = lines;
        }
        let changed = (fv.rendered.as_ref())
            .is_some_and(|r| r.pictures_as_lines(lines));
        if changed {
            self.file_mut().find_cover();
            self.pictures_reshown();
        }
    }

    /// Before a frame of a book whose cover shows: a zoom asked of the cover
    /// shows once it is drawn at it (or can't be), and at once where the
    /// terminal draws no pictures or the cover is off screen.
    pub(super) fn settle_cover_zoom(&mut self) {
        let fv = self.file();
        if !fv.image.asks_zoom() {
            return;
        }
        let zoom = fv.image.zoom();
        let ready = (fv.pictures.as_deref())
            .is_some_and(|pictures| pictures.asked_drawn(zoom));
        let drawn = self.images.drawing().protocol().is_some()
            && self.cover_on_screen();
        if !drawn || ready {
            self.show_zoom_asked();
        }
    }

    /// Some of the current preview's pictures show otherwise now (as their
    /// lines): it is laid out anew, the block on top staying on top.
    fn pictures_reshown(&mut self) {
        let fv = self.file_mut();
        fv.layouts.clear();
        if let Some(at) = fv.still_there(fv.viewport.top()) {
            fv.viewport = Viewport::at(at, fv.viewport.height());
        }
        self.ahead = None;
        self.redraw = true;
        self.dirty = true;
    }

    /// Draws the pictures of the current preview whose rows the text pass
    /// left blank, `rows`, in the text area `text` laid out as `opts` say, as
    /// [`App::draw_page_rows`] draws pages: planned, the first not drawn yet
    /// asked for, each in its box beside its lead. A picture whose drawing
    /// failed becomes its line from the next frame on, unless only drawings
    /// at work elsewhere held it back.
    pub(super) fn draw_picture_rows(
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
        let asks = self.files[file]
            .image
            .asks_zoom()
            .then(|| self.files[file].image.zoom());
        let FileView {
            pictures,
            doc,
            rendered,
            cover,
            hscroll,
            ..
        } = &mut self.files[file];
        let (Some(pictures), Some(rendered)) =
            (pictures.as_deref_mut(), rendered.as_ref())
        else {
            return;
        };
        let (cover, hscroll) = (*cover, *hscroll);
        let asked = &mut pictures.asked;
        let drawings = &mut pictures.drawings;
        drawings.begin(files);
        // A zoom asked of the cover: it is drawn at that zoom first, while it
        // stays on screen at the zoom shown.
        *asked = None;
        if let (Some(zoom), Some(cover), Some(protocol)) =
            (asks, cover, protocol)
            && let Some(image) = doc.block(cover).as_image().cloned()
        {
            let fit = image.fit(&LayoutOpts {
                image_zoom: zoom,
                ..*opts
            });
            *asked = Some((
                zoom,
                cover,
                DrawingWanted::new(protocol, &fit, cell_px, 0),
            ));
            drawings.plan_first(vec![(cover, image, fit)]);
        }
        // The pictures on screen, then the next one the way the reader goes,
        // then the one on the other side.
        let around = match (rows.first(), rows.last()) {
            (Some(first), Some(last)) => {
                let after =
                    rendered.picture_near(last.block, Direction::Forward);
                let before =
                    rendered.picture_near(first.block, Direction::Backward);
                match travel {
                    Direction::Forward => [after, before],
                    Direction::Backward => [before, after],
                }
            }
            _ => [None, None],
        };
        drawings.plan(rows, opts, around, &**doc, protocol, budget);
        // A picture the terminal may have room for, asked, waits for its
        // answer.
        let mut needs = None;
        if let Some(protocol) = protocol {
            let deletes = &mut self.images.deletes;
            needs = drawings.use_planned(
                protocol,
                cell_px,
                |_| None,
                |_| 0,
                room,
                deletes,
            );
        }
        let waits = |block, wanted: &DrawingWanted| {
            asked.is_some_and(|(_, cover, asked)| {
                cover == block && asked == *wanted
            })
        };
        drawings.keep_planned(&mut self.images.deletes, rows, waits);
        for r in rows {
            let fit = r.image.fit(opts);
            let shown = protocol.and_then(|protocol| {
                drawings.shown(
                    r.block,
                    &DrawingWanted::new(protocol, &fit, cell_px, 0),
                )
            });
            let outcome = shown.map(|i| &drawings.drawings[i].outcome);
            let look = match outcome {
                Some(Outcome::Ready { image, sent, .. }) => {
                    match image.kitty() {
                        Some(k) if image.can_show(*sent) => {
                            self.images.on_screen.push(k.ids.clone());
                            ImageLook::Kitty(&k.kitty)
                        }
                        Some(_) | None => ImageLook::Blank,
                    }
                }
                // A failure shows as the picture's line from the next frame
                // on, but for want of room, said over its cells.
                Some(Outcome::Pending | Outcome::Failed(_)) | None => {
                    ImageLook::Blank
                }
            };
            // A cover wider than the text pans, no further than its edge.
            let pan = if Some(r.block) == cover && protocol.is_some() {
                hscroll.min(u32::from(fit.cols.saturating_sub(text.width)))
            } else {
                0
            };
            let area = draw_image(f, text, r, fit, pan, &look);
            if let Some(Outcome::Failed(reason)) = outcome
                && reason == NO_ROOM
            {
                draw_unshown_part(f, area, reason);
            }
            if let Some(lead) = rendered.picture_lead(r.block) {
                draw_lead(f, text, r, &lead, fit.left);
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
                    words: Vec::new(),
                });
            }
        }
        // A picture that can't be drawn is its line saying why, for good; one
        // held back by drawings still at work elsewhere is tried again, as is
        // one the terminal has no room for, once it has.
        let mut reshown = false;
        drawings.drawings.retain(|d| match &d.outcome {
            Outcome::Failed(reason) if reason == BUSY => false,
            Outcome::Failed(reason) if reason == NO_ROOM => true,
            Outcome::Failed(reason) => {
                reshown |= rendered.picture_failed(d.block, reason);
                false
            }
            Outcome::Pending | Outcome::Ready { .. } => true,
        });
        // Pictures the terminal may have room for: it is asked, once, and
        // they wait, blank, for its answer.
        if let Some(needs) = needs {
            self.ask_the_store(needs, None);
        }
        if reshown {
            self.pictures_reshown();
            return;
        }
        // One drawing at a time, whatever the file: the first picture planned
        // not drawn yet.
        let Some(protocol) = protocol else {
            return;
        };
        if self.images.running.is_some() || self.images.job.is_some() {
            return;
        }
        let next =
            (self.files[file].pictures.as_deref()).and_then(|pictures| {
                let waits = |block, wanted: &DrawingWanted| {
                    pictures.waits(block, wanted)
                };
                pictures.drawings.next_job(
                    rows,
                    protocol,
                    cell_px,
                    (|_| 0, |_| 0),
                    waits,
                )
            });
        if let Some(next) = next {
            self.start_next(file, next, protocol);
        }
    }
}
