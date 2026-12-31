//! The picture blocks of a document drawn many at a time (a PDF's pages):
//! every block on screen is drawn, one drawing at a time whatever file it is
//! for, the blocks on screen first, top to bottom, then the block next in the
//! direction of travel, then the one on the other side, those ahead only
//! while the drawings held keep within their bytes. Drawings are kept only
//! for the blocks the last frame planned; one dropped is deleted from the
//! terminal (kitty's). While a block is drawn anew, a drawing of it as large
//! stands in. What a document's view adds (a page's search hit drawn into it,
//! a zoom asked) it hands in.
//!
//! What a kitty terminal holds of them bounds the blocks ahead too; a block
//! on screen, or one a zoom asked shows, that it has no room for beside the
//! others, drawn or not, says so in its place, and is drawn once it has. One
//! it may have room for, once asked whether it holds more, waits for its
//! answer, blank. A block whose drawing the terminal refused says why in
//! its place.
//!
//! A block decoded whole (a scanned page, once zoomed) keeps those pixels
//! while its view shows, the blocks together within the pictures' cap: every
//! later drawing of it, at any zoom, the fit included, is drawn from them.
//! Room is made from the block drawn from least recently; one that would pass
//! the cap with the screen's blocks kept is neither kept nor decoded whole
//! for it.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use few_doc::{
    BlockId, Decoded, Decoding, Document, ImageBlock, ImageFit, ImageZoom,
    PageRect,
};
use few_graphics::{KittyImage, Protocol};

use super::images::{
    NO_ROOM, Outcome, PixelsFrom, Placed, ReadyImage, Room, kitty_bytes,
    new_generation, render_px,
};
use super::{App, FileView};
use crate::ui::ImageRows;

/// The most bytes the drawings of a view's blocks drawn through iTerm2's
/// protocol or sixel may hold beyond those on screen (each keeps its pixels:
/// all four bytes of each, or one): blocks are drawn ahead only within it.
pub(super) const HELD_BYTES: u64 = 512 << 20;

/// What a block is drawn for: any change needs another drawing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DrawingWanted {
    pub(super) protocol: Protocol,
    pub(super) cols: u16,
    pub(super) rows: u32,
    pub(super) shown: (u32, u32),
    pub(super) cell_px: (u16, u16),
    /// The marks drawn into it (a page's search hit), another number for
    /// each; 0 for none.
    pub(super) marks: u64,
    /// Which way its pages read, when they read side by side (a comic's
    /// spread): 0 for none, 1 left to right, 2 right to left.
    pub(super) reading: u8,
}

impl DrawingWanted {
    pub(super) fn new(
        protocol: Protocol,
        fit: &ImageFit,
        cell_px: (u16, u16),
        marks: u64,
    ) -> Self {
        DrawingWanted {
            protocol,
            cols: fit.cols,
            rows: fit.rows,
            shown: fit.shown,
            cell_px,
            marks,
            reading: 0,
        }
    }

    /// This drawing, its pages read `reading` (see
    /// [`DrawingWanted::reading`]).
    pub(super) fn reading(self, reading: u8) -> Self {
        DrawingWanted { reading, ..self }
    }

    /// Whether a drawing for `other` is as large as one for this, whatever
    /// marks are drawn into either and whichever way their pages read: it can
    /// stand in for it.
    pub(super) fn same_size(&self, other: &DrawingWanted) -> bool {
        let plain = |w: &DrawingWanted| DrawingWanted {
            marks: 0,
            reading: 0,
            ..*w
        };
        plain(self) == plain(other)
    }
}

/// A block's drawing, for one size and protocol.
pub(super) struct BlockDrawing {
    pub(super) block: BlockId,
    pub(super) wanted: DrawingWanted,
    /// The boxes inverted in it: a search hit's on its page.
    marks: Option<Arc<[PageRect]>>,
    /// From [`new_generation`]: app-wide, so a result finds its drawing.
    generation: u64,
    pub(super) outcome: Outcome,
    /// Its kitty ids, taken when its drawing starts; none for the other
    /// protocols.
    pub(super) ids: Range<u32>,
    /// The last frame that showed or planned it.
    pub(super) used: u64,
    /// The placement made anew it shows through while it stands in at another
    /// size than its own (a zoom kitty shows at once).
    pub(super) placed: Option<Placed>,
}

/// The drawings of a document's picture blocks near the screen, and the plan
/// of the last frame.
#[derive(Default)]
pub(super) struct BlockDrawings {
    /// Blocks drawn, being drawn or failed, at the sizes the last frames
    /// asked for.
    pub(super) drawings: Vec<BlockDrawing>,
    /// The blocks the last frame planned, in the order they are drawn, each
    /// with its image and how it sits (reused frame to frame).
    plan: Vec<(BlockId, ImageBlock, ImageFit)>,
    /// Frames drawn, for [`BlockDrawing::used`].
    frame: u64,
    /// The drawing on its way, by its generation, and when it started on the
    /// app's clock.
    started: Option<(u64, Instant)>,
    /// How long the last drawing took: one drawing's time.
    pub(super) took: Duration,
    /// How many of the plan's first blocks a zoom asked shows.
    asked: usize,
    /// How many of the plan's first blocks the screen shows (those a zoom
    /// asked shows, and those on screen).
    on_screen: usize,
    /// The blocks decoded whole, their pixels kept to draw them from.
    whole: Vec<Whole>,
    /// Moves on each time pixels kept are drawn from or kept, for
    /// [`Whole::used`].
    uses: u64,
}

/// A block decoded whole, whose pixels its drawings are drawn from.
struct Whole {
    block: BlockId,
    decoded: Arc<Decoded>,
    /// When it was last drawn from, or kept (see [`BlockDrawings::uses`]).
    used: u64,
}

impl Whole {
    /// What its pixels take.
    fn bytes(&self) -> u64 {
        self.decoded.image.pixels.len() as u64
    }
}

/// What a document's drawings want done next.
pub(super) enum Next {
    /// A drawing on screen, or waiting to show, written to its files first.
    Write {
        image: ReadyImage,
        block: ImageBlock,
        fit: ImageFit,
    },
    /// The first block planned not drawn yet drawn, under `generation`, the
    /// boxes `marks` inverted in it, written to files as it is drawn when it
    /// shows (`on_screen`).
    Draw {
        generation: u64,
        image: ImageBlock,
        fit: ImageFit,
        marks: Option<Arc<[PageRect]>>,
        on_screen: bool,
    },
}

/// What a block's drawing for `protocol`, placed as `fit` in cells of
/// `cell_px`, holds while it is kept: iTerm2's its pixels, sixel's a byte
/// each, kitty's what the terminal holds for it, whether its pixels go
/// through files or not. Nothing where nothing draws.
fn held_bytes(
    protocol: Option<Protocol>,
    fit: ImageFit,
    scalable: bool,
    cell_px: (u16, u16),
) -> u64 {
    let pixels = || {
        let (w, h) = render_px(fit, protocol, scalable);
        u64::from(w) * u64::from(h)
    };
    match protocol {
        Some(Protocol::Iterm2) => pixels().saturating_mul(4),
        Some(Protocol::Sixel) => pixels(),
        Some(Protocol::Kitty) => kitty_bytes(fit, scalable, cell_px),
        None => 0,
    }
}

/// Whether kitty's terminal has room for a block's drawing beside those
/// taken before it (see [`BlockDrawings::use_planned`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Takes {
    /// It has: counted.
    Fits,
    /// It may have, asked: drawn once it says it has, else failed.
    Waits,
    /// It has none.
    Passes,
}

/// A drawing of `block` as large as `wanted` asks, with other marks or none,
/// drawn: one that can stand in while the one wanted is drawn.
fn stand_in<'a>(
    drawings: &'a mut [BlockDrawing],
    block: BlockId,
    wanted: &DrawingWanted,
) -> Option<&'a mut BlockDrawing> {
    drawings.iter_mut().find(|d| {
        d.block == block
            && d.wanted != *wanted
            && d.wanted.same_size(wanted)
            && matches!(d.outcome, Outcome::Ready { .. })
    })
}

/// `drawing`'s kitty image, when the terminal holds it, is deleted with the
/// next frame.
fn delete_sent(
    drawing: &BlockDrawing,
    deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
) {
    if let Outcome::Ready {
        image, sent: true, ..
    } = &drawing.outcome
        && let Some(k) = image.kitty()
    {
        deletes.push((k.ids.clone(), Arc::clone(&k.delete)));
    }
}

impl BlockDrawings {
    /// A frame begins: drawings that can't be sent as they are go, to be
    /// drawn again (see [`BlockDrawings::drop_spent`]), and the plan starts
    /// empty.
    pub(super) fn begin(&mut self, files: bool) {
        self.frame += 1;
        self.drop_spent(files);
        self.plan.clear();
    }

    /// Plans `blocks` first, before those on screen (a zoom asked shows
    /// them).
    pub(super) fn plan_first(
        &mut self,
        blocks: Vec<(BlockId, ImageBlock, ImageFit)>,
    ) {
        self.plan.extend(blocks);
    }

    /// Plans the blocks on screen, `rows`, laid out as `opts` say, top to
    /// bottom; then the blocks `around` them (of `doc`), nearest the way the
    /// reader goes first, each while what the plan holds, drawn through
    /// `protocol`, keeps within `budget`.
    pub(super) fn plan(
        &mut self,
        rows: &[ImageRows],
        opts: &few_doc::LayoutOpts,
        around: [Option<BlockId>; 2],
        doc: &dyn Document,
        protocol: Option<Protocol>,
        budget: u64,
    ) {
        self.asked = self.plan.len();
        for r in rows {
            self.plan
                .push((r.block, r.image.clone(), r.image.fit(opts)));
        }
        self.on_screen = self.plan.len();
        if rows.is_empty() {
            return;
        }
        let held = |(_, image, fit): &(BlockId, ImageBlock, ImageFit)| {
            let scalable = image.source.scalable();
            held_bytes(protocol, *fit, scalable, opts.cell_px)
        };
        let mut bytes: u64 = self.plan.iter().map(held).sum();
        for id in around.into_iter().flatten() {
            let Some(image) = doc.block(id).as_image().cloned() else {
                continue;
            };
            let ahead = (id, image.clone(), image.fit(opts));
            let more = held(&ahead);
            if bytes.saturating_add(more) > budget {
                continue;
            }
            bytes += more;
            self.plan.push(ahead);
        }
    }

    /// Each block planned keeps its drawing for `protocol` in cells of
    /// `cell_px`, the marks `marks` gives it drawn into it (their number and
    /// boxes) and its pages read as `reading` says (see
    /// [`DrawingWanted::reading`]): found, or made, to be drawn (or failed at
    /// once as too large to show, never tried, when its source can't be drawn
    /// that large); until it is drawn, a drawing of it as large with other
    /// marks, or another way, or none, stands in.
    ///
    /// With `room`, what kitty's terminal holds, the blocks a zoom asked
    /// shows and, apart, those on screen are taken in the order planned
    /// while each kind's bytes keep within it, drawn or not: one that would
    /// pass it is failed with [`NO_ROOM`], never tried, until it fits; one
    /// drawn the terminal holds is deleted with the next frame (`deletes`),
    /// so it never holds more of them than that. One the terminal may have
    /// room for once asked waits for its answer instead, blank: it has no
    /// drawing meanwhile, and counts for nothing. Gives the most bytes a
    /// block waiting needs held, beside those before it, when one does.
    pub(super) fn use_planned(
        &mut self,
        protocol: Protocol,
        cell_px: (u16, u16),
        marks: impl Fn(BlockId) -> Option<(u64, Arc<[PageRect]>)>,
        reading: impl Fn(BlockId) -> u8,
        room: Option<Room>,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) -> Option<u64> {
        let frame = self.frame;
        // What the blocks a zoom asked shows, and those on screen, take of
        // the store: each in place while the other shows.
        let mut taken = [0u64; 2];
        let mut needs = None;
        for (i, (block, image, fit)) in self.plan.iter().enumerate() {
            let source = &image.source;
            let kind = if i < self.asked {
                Some(0)
            } else if i < self.on_screen {
                Some(1)
            } else {
                None
            };
            // Whether the store holds it beside those before it of its
            // kind: then it is counted. A block ahead is planned only
            // within it.
            let mut takes = || {
                let (Some(room), Some(kind)) = (room, kind) else {
                    return Takes::Fits;
                };
                let scalable = source.scalable();
                let bytes = kitty_bytes(*fit, scalable, cell_px);
                let sum = taken[kind].saturating_add(bytes);
                if sum <= room.holds {
                    taken[kind] = sum;
                    Takes::Fits
                } else if sum <= room.may_hold {
                    needs = needs.max(Some(sum));
                    Takes::Waits
                } else {
                    Takes::Passes
                }
            };
            let marked = marks(*block);
            let number = marked.as_ref().map_or(0, |(number, _)| *number);
            let wanted = DrawingWanted::new(protocol, fit, cell_px, number)
                .reading(reading(*block));
            let found = (self.drawings.iter())
                .position(|d| d.block == *block && d.wanted == wanted);
            // Whether the terminal's room holds it back: no other drawing of
            // it stands in meanwhile.
            let (ready, held_back) = match found {
                Some(at) => {
                    let d = &mut self.drawings[at];
                    d.used = frame;
                    let takes = match &d.outcome {
                        Outcome::Ready { .. } | Outcome::Pending => {
                            let takes = takes();
                            if takes != Takes::Fits {
                                // Drawn, it leaves the terminal.
                                delete_sent(d, deletes);
                                d.outcome =
                                    Outcome::Failed(NO_ROOM.to_owned());
                                d.ids = 0..0;
                                d.placed = None;
                            }
                            takes
                        }
                        // Those around it have changed: it may fit now.
                        Outcome::Failed(reason) if reason == NO_ROOM => {
                            let takes = takes();
                            if takes == Takes::Fits {
                                // A drawing asked before it failed is not
                                // this one's.
                                d.generation = new_generation();
                                d.outcome = Outcome::Pending;
                            }
                            takes
                        }
                        // Not drawn for another reason: it takes no room.
                        Outcome::Failed(_) => Takes::Fits,
                    };
                    let ready = matches!(d.outcome, Outcome::Ready { .. });
                    if takes == Takes::Waits {
                        // Made anew once the terminal has room for it.
                        self.drawings.remove(at);
                    }
                    (ready, takes != Takes::Fits)
                }
                None => {
                    // A block that can't be drawn this large, or that the
                    // terminal can't hold, says so in its place, never
                    // tried; one it may hold, asked, is made once it says
                    // it does.
                    let drawn =
                        render_px(*fit, Some(protocol), source.scalable());
                    let (outcome, held_back) = if !source.can_draw_at(drawn) {
                        let why = "too large to show".to_owned();
                        (Outcome::Failed(why), false)
                    } else {
                        match takes() {
                            Takes::Fits => (Outcome::Pending, false),
                            Takes::Passes => {
                                (Outcome::Failed(NO_ROOM.to_owned()), true)
                            }
                            Takes::Waits => continue,
                        }
                    };
                    self.drawings.push(BlockDrawing {
                        block: *block,
                        wanted,
                        marks: marked.map(|(_, boxes)| boxes),
                        generation: new_generation(),
                        outcome,
                        ids: 0..0,
                        used: frame,
                        placed: None,
                    });
                    (false, held_back)
                }
            };
            // Until it is drawn, a drawing of the block as large with other
            // marks, or none, stands in (one the terminal has no room for
            // shows why instead, and one waiting for its answer nothing).
            if !(ready || held_back)
                && let Some(d) = stand_in(&mut self.drawings, *block, &wanted)
            {
                d.used = frame;
            }
        }
        needs
    }

    /// Keeps drawing `i` for this frame.
    pub(super) fn keep(&mut self, i: usize) {
        self.drawings[i].used = self.frame;
    }

    /// Drawings this frame neither planned nor kept go, kitty's the terminal
    /// holds deleted with the next frame. Files wait for the frame that sends
    /// them only: a drawing whose block doesn't show (`rows`) nor waits to
    /// show (`waits`) lets go of the files written for it (a jump took it
    /// away before they went), to be written again from its drawing once it
    /// shows.
    pub(super) fn keep_planned(
        &mut self,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
        rows: &[ImageRows],
        waits: impl Fn(BlockId, &DrawingWanted) -> bool,
    ) {
        let frame = self.frame;
        self.drawings.retain(|d| {
            let kept = d.used == frame;
            if !kept {
                delete_sent(d, deletes);
            }
            kept
        });
        for d in &self.drawings {
            let on_screen = rows.iter().any(|r| r.block == d.block);
            if let Outcome::Ready {
                image, sent: false, ..
            } = &d.outcome
                && !(on_screen || waits(d.block, &d.wanted))
            {
                image.drop_unsent_files();
            }
        }
    }

    /// The drawing `block` shows for `wanted`: its own unless it is still
    /// being drawn, else one as large standing in, else its own on its way.
    pub(super) fn shown(
        &self,
        block: BlockId,
        wanted: &DrawingWanted,
    ) -> Option<usize> {
        let drawings = &self.drawings;
        let exact = (drawings.iter())
            .position(|d| d.block == block && d.wanted == *wanted);
        let standing_in = || {
            drawings.iter().position(|d| {
                d.block == block
                    && d.wanted.same_size(wanted)
                    && matches!(d.outcome, Outcome::Ready { .. })
            })
        };
        match exact {
            Some(i) if !matches!(drawings[i].outcome, Outcome::Pending) => {
                Some(i)
            }
            _ => standing_in().or(exact),
        }
    }

    /// What to do next for the blocks planned, drawn through `protocol` in
    /// cells of `cell_px` with the marks numbered `marks`, their pages read
    /// as `reading` says: a drawing of a block on screen (`rows`) or waiting
    /// to show (`waits`) that waits for its files written first; else the
    /// first block planned not drawn yet drawn.
    pub(super) fn next_job(
        &self,
        rows: &[ImageRows],
        protocol: Protocol,
        cell_px: (u16, u16),
        (marks, reading): (impl Fn(BlockId) -> u64, impl Fn(BlockId) -> u8),
        waits: impl Fn(BlockId, &DrawingWanted) -> bool,
    ) -> Option<Next> {
        let wanted_for = |block: BlockId, fit: &ImageFit| {
            DrawingWanted::new(protocol, fit, cell_px, marks(block))
                .reading(reading(block))
        };
        let showing = |block: BlockId, wanted: &DrawingWanted| {
            rows.iter().any(|r| r.block == block) || waits(block, wanted)
        };
        let drawing_of = |block: BlockId, wanted: &DrawingWanted| {
            (self.drawings.iter())
                .find(|d| d.block == block && d.wanted == *wanted)
        };
        let to_write = self.plan.iter().find_map(|(block, image, fit)| {
            let wanted = wanted_for(*block, fit);
            if !showing(*block, &wanted) {
                return None;
            }
            match &drawing_of(*block, &wanted)?.outcome {
                Outcome::Ready {
                    image: drawn,
                    sent: false,
                    ..
                } if drawn.waits_for_files() => Some(Next::Write {
                    image: drawn.clone(),
                    block: image.clone(),
                    fit: *fit,
                }),
                _ => None,
            }
        });
        to_write.or_else(|| {
            self.plan.iter().find_map(|(block, image, fit)| {
                let wanted = wanted_for(*block, fit);
                let d = drawing_of(*block, &wanted)?;
                matches!(d.outcome, Outcome::Pending).then(|| Next::Draw {
                    generation: d.generation,
                    image: image.clone(),
                    fit: *fit,
                    marks: d.marks.clone(),
                    on_screen: showing(*block, &wanted),
                })
            })
        })
    }

    /// The pixels `block` was decoded to whole, when they are kept: its
    /// drawing is drawn from them, which counts as their latest use.
    pub(super) fn draw_from_whole(
        &mut self,
        block: BlockId,
    ) -> Option<Arc<Decoded>> {
        let whole = self.whole.iter_mut().find(|w| w.block == block)?;
        self.uses += 1;
        whole.used = self.uses;
        Some(Arc::clone(&whole.decoded))
    }

    /// Whether `block`'s pixels decoded whole, `bytes` of them, would be kept
    /// within `cap` bytes beside the screen's blocks kept (as the last frame
    /// planned them): room for them is made from the others.
    pub(super) fn has_room(
        &self,
        block: BlockId,
        bytes: u64,
        cap: u64,
    ) -> bool {
        let held: u64 = (self.whole.iter())
            .filter(|w| w.block != block && self.on_screen(w.block))
            .map(Whole::bytes)
            .sum();
        held.saturating_add(bytes) <= cap
    }

    /// Whether the last frame planned `block` as the screen's (shown, or
    /// shown at a zoom asked).
    fn on_screen(&self, block: BlockId) -> bool {
        let screen = &self.plan[..self.on_screen.min(self.plan.len())];
        screen.iter().any(|(b, ..)| *b == block)
    }

    /// `decoded`, the pixels the drawing of `generation` decoded its block to
    /// whole, is kept to draw that block from, when the drawing is still
    /// waiting for it: room is made within `cap` bytes for all the blocks
    /// kept, from the block drawn from least recently, the screen's (as the
    /// last frame planned them) never; when there is no room left beside
    /// those, it isn't kept.
    pub(super) fn keep_whole(
        &mut self,
        generation: u64,
        decoded: Arc<Decoded>,
        cap: u64,
    ) {
        let Some(block) = (self.drawings.iter())
            .find(|d| {
                d.generation == generation
                    && matches!(d.outcome, Outcome::Pending)
            })
            .map(|d| d.block)
        else {
            return;
        };
        self.whole.retain(|w| w.block != block);
        let bytes = decoded.image.pixels.len() as u64;
        loop {
            let held: u64 = self.whole.iter().map(Whole::bytes).sum();
            if held.saturating_add(bytes) <= cap {
                break;
            }
            let oldest = (self.whole.iter().enumerate())
                .filter(|(_, w)| !self.on_screen(w.block))
                .min_by_key(|(_, w)| w.used)
                .map(|(i, _)| i);
            let Some(oldest) = oldest else {
                return;
            };
            self.whole.swap_remove(oldest);
        }
        self.uses += 1;
        self.whole.push(Whole {
            block,
            decoded,
            used: self.uses,
        });
    }

    /// The kitty ids its drawings take, sent, kept or on their way.
    pub(super) fn ids(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        self.drawings
            .iter()
            .map(|d| d.ids.clone())
            .filter(|ids| !ids.is_empty())
    }

    /// The drawings ready, each with whether kitty's went to the terminal.
    pub(super) fn ready(
        &mut self,
    ) -> impl Iterator<Item = (&ReadyImage, &mut bool)> {
        self.drawings
            .iter_mut()
            .filter_map(|d| match &mut d.outcome {
                Outcome::Ready { image, sent, .. } => Some((&*image, sent)),
                Outcome::Pending | Outcome::Failed(_) => None,
            })
    }

    /// The drawing of `generation` ended at `now`, drawn or failed: how long
    /// it took, when it was the one on its way, is one drawing's time.
    fn ended(&mut self, generation: u64, now: Instant) {
        if let Some((on_its_way, at)) = self.started
            && on_its_way == generation
        {
            self.took = now.saturating_duration_since(at);
            self.started = None;
        }
    }

    /// The drawing waiting for a result of `generation`.
    pub(super) fn waiting(
        &mut self,
        generation: u64,
    ) -> Option<&mut BlockDrawing> {
        self.drawings.iter_mut().find(|d| {
            d.generation == generation
                && matches!(d.outcome, Outcome::Pending)
        })
    }

    /// Every drawing goes, and the pixels kept; kitty's the terminal holds
    /// are deleted with the next frame.
    pub(super) fn forget(
        &mut self,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) {
        for drawing in self.drawings.drain(..) {
            delete_sent(&drawing, deletes);
        }
        self.whole.clear();
    }

    /// The view leaves the screen: kitty's drawings the terminal holds are
    /// deleted with the next frame and sent again when it shows again; those
    /// not drawn yet, or failed, go, to be tried again then. Files written
    /// for a send that won't come go: a block sent through files is written
    /// again from its drawing when it shows again. The pixels kept go: a
    /// block is decoded again when it is drawn again.
    pub(super) fn set_aside(
        &mut self,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) {
        self.whole.clear();
        self.drawings
            .retain(|d| matches!(d.outcome, Outcome::Ready { .. }));
        for (image, sent) in self.ready() {
            if let Some(k) = image.kitty().filter(|_| *sent) {
                deletes.push((k.ids.clone(), Arc::clone(&k.delete)));
                *sent = false;
            }
            image.drop_unsent_files();
        }
    }

    /// Drawings that can't be sent as they are go, to be drawn again: their
    /// pixels can no longer go through files (`files` false, once the
    /// terminal answered a file with an error), or there is nothing left to
    /// write them from.
    fn drop_spent(&mut self, files: bool) {
        self.drawings.retain(|d| match &d.outcome {
            Outcome::Ready { image, sent, .. } => {
                image.sendable(*sent, files)
            }
            Outcome::Pending | Outcome::Failed(_) => true,
        });
    }

    /// Whether `image` is the drawing of one of its blocks, not sent yet.
    pub(super) fn holds_unsent(&self, image: &ReadyImage) -> bool {
        (self.drawings.iter()).any(|d| {
            matches!(
                &d.outcome,
                Outcome::Ready { image: i, sent: false, .. } if i == image
            )
        })
    }

    /// The drawings of the blocks in `blocks` go, to be drawn again (a
    /// comic's spreads paired anew, a page of one that came); kitty's the
    /// terminal holds are deleted with the next frame.
    pub(super) fn forget_blocks(
        &mut self,
        blocks: &Range<u64>,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) {
        self.whole.retain(|w| !blocks.contains(&w.block.0));
        self.drawings.retain(|d| {
            let made_anew = blocks.contains(&d.block.0);
            if made_anew {
                delete_sent(d, deletes);
            }
            !made_anew
        });
    }

    /// The drawing that is `image` goes, to be drawn again; kitty's the
    /// terminal holds is deleted with the next frame.
    pub(super) fn forget_image(
        &mut self,
        image: &ReadyImage,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) {
        self.drawings.retain(|d| {
            let is = matches!(
                &d.outcome,
                Outcome::Ready { image: i, .. } if i == image
            );
            if is {
                delete_sent(d, deletes);
            }
            !is
        });
    }

    /// The drawing holding kitty image `id`, which the terminal refused,
    /// when its pixels went through the terminal (not through files): it
    /// fails with `reason`, said in its place, never drawn again while it
    /// is kept, and its other tiles the terminal holds are deleted with the
    /// next frame. Says whether there was one.
    pub(super) fn refused(
        &mut self,
        id: u32,
        reason: &str,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) -> bool {
        let Some(d) = self.drawings.iter_mut().find(|d| {
            d.ids.contains(&id)
                && matches!(
                    &d.outcome,
                    Outcome::Ready { image, .. }
                        if image.kitty().is_some_and(|k| k.files.is_none())
                )
        }) else {
            return false;
        };
        delete_sent(d, deletes);
        d.outcome = Outcome::Failed(reason.to_owned());
        d.ids = 0..0;
        d.placed = None;
        true
    }

    /// The drawing of image `id`, which the terminal could not take, goes: it
    /// is drawn again.
    pub(super) fn forget_holding(
        &mut self,
        id: u32,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) {
        self.drawings.retain(|d| {
            let holds = d.ids.contains(&id);
            if holds {
                delete_sent(d, deletes);
            }
            !holds
        });
    }

    /// The blocks drawn or being drawn: each block's number from 1, whether
    /// marks are drawn into it, and whether it is drawn, in the order of the
    /// blocks.
    #[cfg(test)]
    pub(super) fn drawn(&self) -> Vec<(u64, bool, bool)> {
        let mut drawn: Vec<_> = (self.drawings.iter())
            .map(|d| {
                let ready = matches!(d.outcome, Outcome::Ready { .. });
                (d.block.0 + 1, d.wanted.marks != 0, ready)
            })
            .collect();
        drawn.sort_unstable();
        drawn
    }
}

impl FileView {
    /// The drawings of its document's picture blocks, when it draws them many
    /// at a time (a PDF's pages, a page's pictures).
    pub(super) fn block_drawings(&self) -> Option<&BlockDrawings> {
        match (&self.paged, &self.pictures) {
            (Some(pages), _) => Some(&pages.drawings),
            (None, Some(pictures)) => Some(&pictures.drawings),
            (None, None) => None,
        }
    }

    /// The drawings of its document's picture blocks, to change.
    pub(super) fn block_drawings_mut(
        &mut self,
    ) -> Option<&mut BlockDrawings> {
        match (&mut self.paged, &mut self.pictures) {
            (Some(pages), _) => Some(&mut pages.drawings),
            (None, Some(pictures)) => Some(&mut pictures.drawings),
            (None, None) => None,
        }
    }
}

impl App {
    /// Does what `file`'s drawings want done next (see
    /// [`BlockDrawings::next_job`]), drawn through `protocol`.
    pub(super) fn start_next(
        &mut self,
        file: usize,
        next: Next,
        protocol: Protocol,
    ) {
        match next {
            Next::Write { image, block, fit } => {
                let source = (Arc::clone(&block.source), fit);
                self.images.start_writing(
                    file,
                    image,
                    source,
                    PixelsFrom::Render,
                );
            }
            Next::Draw {
                generation,
                image,
                fit,
                marks,
                on_screen,
            } => self.start_block_drawing(
                file,
                &image,
                fit,
                (generation, protocol, marks, on_screen),
            ),
        }
    }

    /// Where the drawing of `file`'s page `block`, `image`, `target` large
    /// takes its pixels from: the pixels the page was decoded to whole, when
    /// its view keeps them; else, while the page is zoomed to a percentage, a
    /// decode of it whole, to keep, when its source decodes so (a scan's
    /// does) and the pixels would be kept (room for them within the cap
    /// beside the screen's pages kept, and drawable that large); else the
    /// source draws it at that size, keeping nothing.
    fn page_pixels(
        &mut self,
        file: usize,
        block: BlockId,
        image: &ImageBlock,
        target: (u32, u32),
    ) -> PixelsFrom {
        let cap = self.images.kept_cap();
        let fv = &mut self.files[file];
        let zoomed = matches!(fv.image.zoom(), ImageZoom::Percent(_));
        let Some(pages) = fv.paged.as_deref_mut() else {
            return PixelsFrom::Render;
        };
        if let Some(decoded) = pages.drawings.draw_from_whole(block) {
            return PixelsFrom::Kept(decoded);
        }
        let source = &image.source;
        let (w, h) = source.whole_px();
        let bytes = u64::from(w) * u64::from(h) * 4;
        let fits = pages.drawings.has_room(block, bytes, cap)
            && source.can_draw_at((w, h));
        match source.decoding(target) {
            Decoding::Whole | Decoding::Smaller if zoomed && fits => {
                PixelsFrom::DecodeAndKeep(image.clone())
            }
            Decoding::Whole | Decoding::Smaller | Decoding::Drawn => {
                PixelsFrom::Render
            }
        }
    }

    /// Starts drawing block `image` of `file`, its drawing `generation`, as
    /// `fit` through `protocol`: kitty's under ids no image held, kept or on
    /// its way takes; without any, it fails as too large. Through files, a
    /// block on screen (`on_screen`) is written as it is drawn, one ahead
    /// once it shows.
    fn start_block_drawing(
        &mut self,
        file: usize,
        image: &ImageBlock,
        fit: ImageFit,
        (generation, protocol, marks, on_screen): (
            u64,
            Protocol,
            Option<Arc<[PageRect]>>,
            bool,
        ),
    ) {
        let count = match protocol {
            Protocol::Kitty => {
                let cell_px = self.images.cell_px();
                KittyImage::ids_for(fit.cols, fit.rows, cell_px)
            }
            Protocol::Iterm2 | Protocol::Sixel => 0,
        };
        let first_id = if count == 0 {
            Some(0)
        } else {
            let in_use = self.ids_in_use();
            self.images.take_ids(count, &in_use)
        };
        let now = self.anim.now();
        let Some(d) =
            self.files[file].block_drawings_mut().and_then(|drawings| {
                drawings.started = Some((generation, now));
                drawings.waiting(generation)
            })
        else {
            return;
        };
        let Some(first_id) = first_id else {
            d.outcome = Outcome::Failed("too large to show".to_owned());
            return;
        };
        d.ids = first_id..first_id + count;
        let ids = d.ids.clone();
        let block = d.block;
        // A page's pixels may come from its decode whole, kept.
        let pixels = if self.files[file].paged.is_some() {
            let target =
                render_px(fit, Some(protocol), image.source.scalable());
            self.page_pixels(file, block, image, target)
        } else {
            PixelsFrom::Render
        };
        let source = Arc::clone(&image.source);
        self.images.start_picture(
            file,
            generation,
            source,
            (protocol, fit),
            ids,
        );
        if let Some(job) = &mut self.images.job {
            job.marks = marks;
            job.send_now = on_screen;
            job.pixels = pixels;
            job.of_block = true;
        }
    }

    /// The block drawing of `file` (or of its view set aside) waiting for a
    /// result of `generation`, which has come: how long it took is noted (see
    /// [`BlockDrawings::took`]).
    pub(super) fn waiting_drawing(
        &mut self,
        file: usize,
        generation: u64,
    ) -> Option<&mut BlockDrawing> {
        let now = self.anim.now();
        let fv = self.files.get_mut(file)?;
        if let Some(drawings) = fv.block_drawings_mut() {
            drawings.ended(generation, now);
        }
        if let Some(drawings) =
            fv.parked_mut().and_then(FileView::block_drawings_mut)
        {
            drawings.ended(generation, now);
        }
        let found = fv
            .block_drawings_mut()
            .is_some_and(|drawings| drawings.waiting(generation).is_some());
        if found {
            return fv.block_drawings_mut()?.waiting(generation);
        }
        fv.parked_mut()?.block_drawings_mut()?.waiting(generation)
    }
}
