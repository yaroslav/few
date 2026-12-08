//! Moving the view, and the glides that animate it.
//!
//! Every move goes through [`App::move_rows`] or [`App::jump`], the two
//! places where the animation policy decides whether it glides. In an
//! image document drawn as a picture over the cells, nothing glides: each
//! step would draw the picture anew.

use std::time::Instant;

use few_doc::{Anchor, Direction, ImageZoom, Pane, Viewport};
use ratatui_core::layout::Rect;

use super::animator::Animator;
use super::zoom::pan_step;
use super::{App, PendingFlash};
use crate::anim::{AnimSpec, MoveKind};

/// Where a jump to a target (a search hit, a line, a mark, `''`) put the
/// view: the target, and the reading position the view landed on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Landing {
    pub target: Anchor,
    pub top: Anchor,
}

/// A glide to start: the rows it moves (negative: up) and how it is timed.
#[derive(Clone, Copy, Debug)]
struct Glide {
    rows: i64,
    spec: AnimSpec,
}

impl App {
    /// A user move ends follow mode and any wait for line counting.
    pub(super) fn stop_waiting(&mut self) {
        self.follow.stop();
        self.pending_line = None;
    }

    /// Whether the page keys turn a spread at a time: the current file shows
    /// a comic's spreads at the fit, each whole on the screen.
    pub(super) fn turns_spreads(&self) -> bool {
        let fv = self.file();
        fv.paged.as_ref().is_some_and(|pages| pages.fits_screen)
            && fv.image.layout_zoom() == ImageZoom::Fit
    }

    /// Turns to the next spread's top (`way` forward), or back to the top of
    /// the spread on top, or of the one before when that shows from its top:
    /// a page's move, from where a glide under way lands, when that top is at
    /// most a screen away. Further (a strip taller than the screen), or with
    /// no spread that way, a screen's rows, as ever, so every row of a strip
    /// is read.
    pub(super) fn turn_spread(&mut self, way: Direction) {
        let place = self.placement();
        let screen = i64::from(place.area.height.max(1));
        let rest = self.anim.glide_remaining();
        let (v, mut p) = self.files[self.current].parts(place.opts);
        let mut from = *v;
        from.scroll(&mut p, rest);
        let top = from.top();
        let target = match way {
            Direction::Forward => p.doc.next(top.block),
            Direction::Backward if top.offset > 0 => Some(top.block),
            Direction::Backward => p.doc.prev(top.block),
        };
        let limit = u32::try_from(screen).unwrap_or(u32::MAX);
        let rows = target.and_then(|block| {
            from.distance_to(&mut p, Anchor::start(block), limit)
        });
        let rows = rows.unwrap_or(match way {
            Direction::Forward => screen,
            Direction::Backward => -screen,
        });
        self.move_rows(MoveKind::Page, rows);
    }

    /// Moves `rows` down (negative: up). The view glides when the policy
    /// says so; a move during a glide starts from where that glide was
    /// heading, so the rows it had left are added to the new move. An
    /// immediate move during a glide joins the glide instead of cutting it.
    pub(super) fn move_rows(&mut self, kind: MoveKind, rows: i64) {
        self.stop_waiting();
        self.drop_landing();
        let travel = if rows < 0 {
            Direction::Backward
        } else {
            Direction::Forward
        };
        // The text's rows, below a table's pinned header.
        let place = self.placement();
        let (opts, screen_rows) = (place.opts, place.area.height);
        let glides = !self.moves_land_at_once();
        let rest = self.anim.glide_remaining();
        let (v, mut p) = self.files[self.current].parts(opts);
        let mut target = *v;
        let carried = target.scroll(&mut p, rest);
        let moved = target.scroll(&mut p, rows);
        let spec = (moved != 0 && glides)
            .then(|| self.anim.spec(kind, moved, screen_rows))
            .flatten();
        if spec.is_none() && self.anim.gliding() {
            if moved != 0 {
                self.anim.add_to_glide(moved);
                if !self.anim.gliding() {
                    // The move took back every row the glide had left, so it
                    // ends without another step, the view still where it
                    // began: on the move's row, but maybe inside it (where a
                    // search hit put it). The view goes where the move heads,
                    // the row's start, as it would without the glide.
                    *v = target;
                }
                self.final_anchor = None;
                self.cancel_pulse();
            }
            self.travel = travel;
            return;
        }
        self.anim.cancel_glide();
        self.final_anchor = None;
        let rows = carried + moved;
        let plan = spec
            .and_then(|spec| limit_travel(v, &mut p, Glide { rows, spec }));
        if plan.is_none() {
            *v = target;
        }
        if moved != 0 {
            self.cancel_pulse();
        }
        if let Some(g) = plan {
            self.begin_scroll(g);
        }
        self.travel = travel;
    }

    /// The reader moves the view of a picture while the zoom of a mark gone
    /// to is drawn: the zoom keeps the middle once drawn, as `+` does.
    fn drop_landing(&mut self) {
        self.file_mut().image.landing = None;
    }

    /// The view moves: a flash on a row would hit whatever line is there
    /// next.
    pub(super) fn cancel_pulse(&mut self) {
        self.pending_pulse = None;
        self.pending_flash = None;
        self.anim.cancel_pulse();
    }

    pub(super) fn move_jump(
        &mut self,
        to: impl FnOnce(&mut Viewport, &mut Pane),
    ) -> Anchor {
        self.stop_waiting();
        self.jump(to)
    }

    /// Jumps to `target`: its row on top, or the last screen when that is
    /// near the end. Remembered, so that the target is never drawn under a
    /// message or a prompt (see [`App::compose`]).
    pub(super) fn jump_to(&mut self, target: Anchor) {
        self.jump_landing_on(target, |v, p| v.goto(p, target));
    }

    /// Jumps with `to`, remembering `target` as where the jump lands.
    pub(super) fn jump_landing_on(
        &mut self,
        target: Anchor,
        to: impl FnOnce(&mut Viewport, &mut Pane),
    ) {
        let top = self.jump(to);
        self.landing = Some(Landing { target, top });
    }

    /// Moves the view with `to`, remembering where it was for `''`. Like
    /// [`App::move_rows`] it may glide: over the real distance when the
    /// target is within two screens, otherwise over the last screen before
    /// it. Returns the reading position the view ends on.
    pub(super) fn jump(
        &mut self,
        to: impl FnOnce(&mut Viewport, &mut Pane),
    ) -> Anchor {
        // A move of its own wins over the line kept from a text made anew.
        self.kept_line = None;
        self.drop_landing();
        self.cancel_pulse();
        let place = self.placement();
        let (opts, screen_rows) = (place.opts, place.area.height);
        let glides = self.anim.enabled() && !self.moves_land_at_once();
        let rest = self.anim.cancel_glide();
        let pinned = self.final_anchor.take();
        let fv = &mut self.files[self.current];
        let (v, mut p) = fv.parts(opts);
        let mut target = *v;
        target.scroll(&mut p, rest);
        // Where the running jump was heading, exactly (for `''`).
        if let Some(a) = pinned {
            target.settle_on(&mut p, a);
        }
        let before = target.top();
        to(&mut target, &mut p);
        let after = target.top();
        let plan = if glides {
            plan_jump(v, target, &mut p, &self.anim, screen_rows)
        } else {
            *v = target;
            None
        };
        let came_from = self.spot_at(before);
        self.file_mut().prev_pos = Some(came_from);
        self.travel = if after < before {
            Direction::Backward
        } else {
            Direction::Forward
        };
        if let Some(g) = plan {
            self.final_anchor = Some(after);
            self.begin_scroll(g);
        }
        after
    }

    // ---- glides ----

    fn begin_scroll(&mut self, g: Glide) {
        self.anim.glide(g.rows, g.spec);
        self.dirty = true;
    }

    /// Moves the view by `rows` as a frame of a glide.
    fn scroll_view(&mut self, rows: i64) {
        self.with_view(|v, p| v.scroll(p, rows));
    }

    /// Ends a glide at once, at its target.
    pub(super) fn finish_scroll(&mut self) {
        let rest = self.anim.cancel_glide();
        if rest != 0 {
            self.scroll_view(rest);
            self.dirty = true;
        }
        self.settle();
    }

    /// When a glide has ended, puts the view on the exact anchor of the jump
    /// that started it (the same row, but keeping e.g. a match offset).
    fn settle(&mut self) {
        if self.anim.gliding() {
            return;
        }
        let Some(anchor) = self.final_anchor.take() else {
            return;
        };
        self.with_view(|v, p| v.settle_on(p, anchor));
    }

    pub(super) fn tick_animation(&mut self, now: Instant) {
        if let Some(t) = self.anim.tick(now) {
            if t.rows != 0 {
                self.scroll_view(t.rows);
            }
            self.settle();
            self.dirty |= t.changed;
        }
    }

    /// Flashes the mark just set, once the view stands still, in the text
    /// as drawn from `top`: in text, the row holding the mark down to the
    /// line's last visible row; in pages and pictures, the flag and the
    /// letter in the mark column, once the column is in.
    pub(super) fn start_pending_flash(&mut self, top: Anchor) {
        let Some(pending) = self.pending_flash else {
            return;
        };
        if self.anim.gliding() {
            return;
        }
        let cells = match pending {
            PendingFlash::Rows(anchor) => self.visible_rows_of(top, anchor),
            PendingFlash::Letter(_) if self.anim.marks_slide().is_some() => {
                return;
            }
            PendingFlash::Letter(name) => self.letter_of(top, name),
        };
        self.pending_flash = None;
        if let Some(cells) = cells {
            self.anim.flash_mark(cells);
        }
    }

    /// The flag and the letter of mark `name` in the mark column, in the
    /// text drawn from `top` as the frame just drawn placed the letters.
    /// `None` when its row is not on screen.
    fn letter_of(&mut self, top: Anchor, name: char) -> Option<Rect> {
        let (_, at) =
            *self.marks_shown.iter().rev().find(|(c, _)| *c == name)?;
        let place = self.placement();
        // A window too narrow for the column shows no letter.
        if place.left.marks() == 0 {
            return None;
        }
        let area = place.area;
        self.with_view(|v, p| {
            let drawn = Viewport::at(top, v.height());
            let row = drawn
                .distance_to(p, at, u32::from(v.height()))
                .and_then(|d| u16::try_from(d).ok())
                .filter(|row| *row < v.height())?;
            Some(Rect::new(area.x, area.y + row, 2, 1))
        })
    }

    /// The full-width screen rows from the one holding `anchor` down to its
    /// line's last visible row (a table row's rule left out), in the text
    /// drawn from `top`. `None` when its row is not on screen.
    fn visible_rows_of(
        &mut self,
        top: Anchor,
        anchor: Anchor,
    ) -> Option<Rect> {
        // The text area: the scrollbar column stays out of it, and a table's
        // pinned header lies above it.
        let area = self.placement().area;
        self.with_view(|v, p| {
            let drawn = Viewport::at(top, v.height());
            let row = drawn
                .distance_to(p, anchor, u32::from(v.height()))
                .and_then(|d| u16::try_from(d).ok())
                .filter(|row| *row < v.height())?;
            let layout = p.layout(anchor.block);
            let first = layout.row_containing(anchor.offset);
            let lines =
                layout.table().map_or(layout.rows.len(), |row| row.height());
            let rows = u16::try_from(lines.saturating_sub(first).max(1))
                .unwrap_or(u16::MAX);
            Some(Rect::new(
                area.x,
                area.y + row,
                area.width,
                rows.min(v.height() - row),
            ))
        })
    }

    // ---- line and column moves ----

    /// `<n>g`: jump to line `n` (the first line for 0, the end past it), or
    /// wait for the line counter to get there.
    pub(super) fn goto_line(&mut self, n: u64) {
        self.kept_line = None;
        self.finish_scroll();
        let doc = self.file().doc.clone();
        let target = doc.block_for_line(n.max(1));
        if target.is_none() && doc.total_lines().is_none() {
            self.pending_line = Some(n);
            let pct = self.file().counting_percent();
            self.notice(format!("Counting lines… {pct}%"));
            return;
        }
        if self.pending_line.take().is_some() {
            self.message = None;
        }
        match (target, doc.last()) {
            (Some(b), _) => self.jump_to(Anchor::start(b)),
            // Past the end: the end, landing on the last line.
            (None, Some(last)) => {
                self.jump_landing_on(Anchor::start(last), Viewport::to_bottom)
            }
            (None, None) => _ = self.jump(Viewport::to_bottom),
        }
    }

    /// `←` / `→` (`dir` forward is to the right) while wrapping is off,
    /// and in a picture whether it is or not: `count` columns, else half
    /// the text width, and in a picture as far as a line down goes; a
    /// picture no further than its edges. In a table, whether its cells are
    /// cut or wrapped: `count` whole columns, else one.
    pub(super) fn sideways(&mut self, dir: Direction, count: Option<u64>) {
        self.stop_waiting();
        self.drop_landing();
        // A book's cover wider than the text pans while it shows, as a
        // picture does.
        if self.cover_on_screen() {
            let room = self.max_pan();
            if room > 0 {
                let opts = self.layout_opts();
                let step = pan_step(opts.cell_px).saturating_mul(
                    u32::try_from(count.unwrap_or(1)).unwrap_or(u32::MAX),
                );
                let fv = self.file_mut();
                let pan = match dir {
                    Direction::Forward => {
                        fv.hscroll.saturating_add(step).min(room)
                    }
                    Direction::Backward => {
                        fv.hscroll.min(room).saturating_sub(step)
                    }
                };
                if pan != fv.hscroll {
                    fv.hscroll = pan;
                    self.cancel_pulse();
                }
                return;
            }
        }
        // A page's text never moves sideways: its tables do.
        if self.file().rendered.is_some() {
            if self.pan_tables(dir, count) {
                self.cancel_pulse();
            }
            return;
        }
        if self.file().table.is_some() {
            let count =
                count.map_or(1, |c| usize::try_from(c).unwrap_or(usize::MAX));
            let opts = self.layout_opts();
            let moved =
                (self.file_mut().table.as_mut()).is_some_and(|table| {
                    // Only frames widen the columns, so their widths now are
                    // those the last frame drew (before the first frame,
                    // those the table opened with).
                    table.take_widths(opts.table.column_cap);
                    table.move_columns(dir, count, opts.width)
                });
            if moved {
                self.cancel_pulse();
            }
            return;
        }
        // Pages pan as a picture does.
        let picture = self.file().paged.is_some() || self.current_is_image();
        if !self.opts.chop && !picture {
            return;
        }
        let opts = self.layout_opts();
        let step = match count {
            Some(c) => u32::try_from(c).unwrap_or(u32::MAX),
            None if picture => pan_step(opts.cell_px),
            None => (u32::from(opts.width) / 2).max(1),
        };
        let most = if picture { self.max_pan() } else { u32::MAX };
        let fv = self.file_mut();
        let before = fv.hscroll;
        fv.hscroll = match dir {
            Direction::Forward => fv.hscroll.saturating_add(step),
            Direction::Backward => fv.hscroll.saturating_sub(step),
        }
        .min(most);
        if fv.hscroll != before {
            self.cancel_pulse();
        }
    }
}

/// Honours `g.spec.max_rows`: moves `shown` at once by what exceeds it.
/// The glide that is left; `None` when nothing is.
fn limit_travel(
    shown: &mut Viewport,
    p: &mut Pane,
    g: Glide,
) -> Option<Glide> {
    // A cap of zero rows would mean no animation at all: no cap.
    let rows = match g.spec.max_rows.map(i64::from).filter(|m| *m > 0) {
        Some(max) if g.rows.abs() > max => {
            let at_once = g.rows - g.rows.signum() * max;
            g.rows - shown.scroll(p, at_once)
        }
        _ => g.rows,
    };
    (rows != 0).then_some(Glide { rows, ..g })
}

/// Decides how a jump from `shown` to `target` plays out, as `anim` times
/// jumps on a `screen_rows`-row screen. Leaves `shown` where the glide
/// starts (at `target` when it is immediate) and returns the glide.
fn plan_jump(
    shown: &mut Viewport,
    target: Viewport,
    p: &mut Pane,
    anim: &Animator,
    screen_rows: u16,
) -> Option<Glide> {
    let height = u32::from(shown.height());
    let plan = match shown.distance_to(p, target.top(), 2 * height) {
        Some(0) => None,
        Some(d) => anim
            .spec(MoveKind::Jump, d, screen_rows)
            .map(|spec| Glide { rows: d, spec }),
        None => {
            // Too far to show the journey: land one screen short of the
            // target, on the side we came from, and glide the last screen.
            let up = target.top() < shown.top();
            let leg = i64::from(height);
            let leg = if up { -leg } else { leg };
            anim.spec(MoveKind::Jump, leg, screen_rows)
                .and_then(|spec| {
                    let mut start = target;
                    let back = start.scroll(p, -leg);
                    *shown = start;
                    (back != 0).then_some(Glide { rows: -back, spec })
                })
        }
    };
    let Some(g) = plan else {
        *shown = target;
        return None;
    };
    limit_travel(shown, p, g)
}
