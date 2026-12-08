//! The animation engine: the view's glide, the columns left of the text
//! sliding, and the effects, all on one animation time.
//!
//! Animation time starts at the clock's reading when something starts while
//! nothing runs, and then moves only with ticks. The effects are handed the
//! time that passed when the next frame draws them. While nothing runs there
//! is no deadline, so an idle pager sleeps.

use std::sync::Arc;
use std::time::{Duration, Instant};

use few_term::Frame;
use ratatui_core::layout::Rect;

use crate::anim::{
    AnimCtx, AnimSpec, FRAME, LeftSlide, MoveKind, Policy, Scroll,
    SlideOffset, animation_for,
};
use crate::effects::Effects;
use crate::ui::Rgb;

/// Where animation time comes from (tests install their own).
pub(super) type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// Glides, slides and effects, and the animation time they run on.
pub(super) struct Animator {
    /// The glide in progress, if any; the viewport shows where it is.
    scroll: Scroll,
    /// The mark column sliding in with a file's first mark, the line-number
    /// gutter in or out after a toggle.
    slide: LeftSlide,
    effects: Effects,
    /// Decides which moves animate.
    policy: Policy,
    /// False under `--no-animation`: nothing moves over time.
    enabled: bool,
    /// Running over SSH, which the policy may care about.
    over_ssh: bool,
    /// When animation time was last advanced.
    last: Instant,
    /// Animation time passed since the last frame, for the effects.
    fx_dt: Duration,
    clock: Clock,
}

/// What a tick did.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tick {
    /// The rows the glide moves (negative: up).
    pub rows: i64,
    /// Whether the drawing changed.
    pub changed: bool,
}

impl Animator {
    /// An idle engine; with `enabled` false (`--no-animation`) nothing ever
    /// animates.
    pub(super) fn new(enabled: bool) -> Animator {
        Animator {
            scroll: Scroll::default(),
            slide: LeftSlide::default(),
            effects: Effects::new(enabled),
            policy: animation_for,
            enabled,
            over_ssh: false,
            last: Instant::now(),
            fx_dt: Duration::ZERO,
            clock: Arc::new(Instant::now),
        }
    }

    /// The clock's reading.
    #[must_use]
    pub(super) fn now(&self) -> Instant {
        (self.clock)()
    }

    /// Whether anything needs frames.
    fn running(&self) -> bool {
        self.scroll.active() || self.slide.active() || self.effects.running()
    }

    /// Starts animation time at now unless frames are already being drawn.
    fn wake(&mut self) {
        if !self.running() {
            self.last = self.now();
        }
    }

    /// When an animation starting now starts: never before the animation
    /// time frames are drawn at.
    fn start_time(&mut self) -> Instant {
        self.wake();
        self.last.max(self.now())
    }

    // ---- the glide ----

    /// Starts a glide of `rows` (negative: up) timed by `spec`, replacing
    /// any running one.
    pub(super) fn glide(&mut self, rows: i64, spec: AnimSpec) {
        let now = self.start_time();
        self.scroll.begin(now, rows, spec);
    }

    /// Adds `rows` to the running glide, in the time it has left.
    pub(super) fn add_to_glide(&mut self, rows: i64) {
        let now = self.now();
        self.scroll.add(now, rows);
    }

    /// Whether a glide is running.
    #[must_use]
    pub(super) fn gliding(&self) -> bool {
        self.scroll.active()
    }

    /// The rows the running glide has not moved yet; 0 when none runs.
    #[must_use]
    pub(super) fn glide_remaining(&self) -> i64 {
        self.scroll.remaining()
    }

    /// Stops the glide; returns the rows it had not moved yet.
    pub(super) fn cancel_glide(&mut self) -> i64 {
        self.scroll.cancel()
    }

    // ---- the slides ----

    /// Slides the `width`-column gutter from `from` hidden columns to `to`,
    /// timed by `spec`.
    pub(super) fn slide_gutter(
        &mut self,
        width: u16,
        from: u16,
        to: u16,
        spec: AnimSpec,
    ) {
        let now = self.start_time();
        self.slide.gutter.begin(now, width, from, to, spec);
    }

    /// Slides the `width`-column mark column from `from` hidden columns to
    /// `to`, timed by `spec`.
    pub(super) fn slide_marks(
        &mut self,
        width: u16,
        from: u16,
        to: u16,
        spec: AnimSpec,
    ) {
        let now = self.start_time();
        self.slide.marks.begin(now, width, from, to, spec);
    }

    /// Where the sliding gutter is drawn; `None` when it does not slide.
    #[must_use]
    pub(super) fn gutter_slide(&self) -> Option<SlideOffset> {
        self.slide.gutter.offset()
    }

    /// Where the sliding mark column is drawn; `None` when it does not slide.
    #[must_use]
    pub(super) fn marks_slide(&self) -> Option<SlideOffset> {
        self.slide.marks.offset()
    }

    /// Ends the gutter's slide at once, where it was heading.
    pub(super) fn finish_gutter_slide(&mut self) {
        self.slide.gutter.finish();
    }

    /// Ends the mark column's slide at once, where it was heading.
    pub(super) fn finish_marks_slide(&mut self) {
        self.slide.marks.finish();
    }

    /// Ends both slides at once, where they were heading.
    pub(super) fn finish_slides(&mut self) {
        self.slide.finish();
    }

    /// Whether a column left of the text is sliding.
    #[must_use]
    pub(super) fn sliding(&self) -> bool {
        self.slide.active()
    }

    // ---- policy, deadlines, ticks and effects ----

    /// The policy's spec for a move of `rows` on a `screen_rows`-row screen;
    /// `None` under `--no-animation` and for zero-length specs (those are
    /// plain moves).
    #[must_use]
    pub(super) fn spec(
        &self,
        kind: MoveKind,
        rows: i64,
        screen_rows: u16,
    ) -> Option<AnimSpec> {
        let ctx = AnimCtx {
            enabled: self.enabled,
            over_ssh: self.over_ssh,
            screen_rows,
        };
        if !ctx.enabled {
            return None;
        }
        (self.policy)(kind, rows, &ctx).filter(|s| !s.duration.is_zero())
    }

    /// False under `--no-animation`.
    #[must_use]
    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    /// When the next animation frame is due; `None` while nothing runs.
    #[must_use]
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        let effects = self.effects.running().then(|| self.last + FRAME);
        [
            self.scroll.next_deadline(),
            self.slide.next_deadline(),
            effects,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Advances to `now`: the rows the glide moves and whether the drawing
    /// changed; `None` when idle.
    pub(super) fn tick(&mut self, now: Instant) -> Option<Tick> {
        if !self.running() {
            return None;
        }
        let dt = now.saturating_duration_since(self.last);
        self.last = self.last.max(now);
        let effects = self.effects.running();
        if effects {
            self.fx_dt += dt;
        }
        let animating = self.scroll.active() || self.slide.active();
        let rows = self.scroll.step(now);
        let slid = self.slide.step(now);
        // The frame after an animation ends is drawn even when its last step
        // moved nothing: what waited for the end (a flash) starts there.
        let ended =
            animating && !(self.scroll.active() || self.slide.active());
        Some(Tick {
            rows,
            changed: effects || rows != 0 || slid || ended,
        })
    }

    /// Starts an effect over `area` (never the status row), blending toward
    /// the terminal's `colors` when they are known.
    pub(super) fn start_effect(
        &mut self,
        colors: Option<(Rgb, Rgb)>,
        area: Rect,
        add: fn(&mut Effects, Rect),
    ) {
        self.wake();
        self.effects.set_colors(colors);
        add(&mut self.effects, area);
    }

    /// Flashes the search hit's cells.
    pub(super) fn pulse(&mut self, cells: &[Rect]) {
        self.wake();
        self.effects.search_hit(cells);
    }

    /// Flashes the rows of a mark just set.
    pub(super) fn flash_mark(&mut self, rows: Rect) {
        self.wake();
        self.effects.mark_set(rows);
    }

    /// Stops the search hit and mark flashes.
    pub(super) fn cancel_pulse(&mut self) {
        self.effects.cancel_pulse();
    }

    /// A zero-size frame: stop the effects and slides.
    pub(super) fn halt(&mut self) {
        self.effects.clear();
        self.slide.finish();
        self.fx_dt = Duration::ZERO;
    }

    /// Draws the effects into `f` within `area`, advanced by the animation
    /// time since the last frame.
    pub(super) fn draw_effects(&mut self, f: &mut Frame, area: Rect) {
        let dt = std::mem::take(&mut self.fx_dt);
        self.effects.process(dt, f, area);
    }

    /// Tells the policy whether the terminal is on the other end of SSH.
    pub(super) fn set_over_ssh(&mut self, over_ssh: bool) {
        self.over_ssh = over_ssh;
    }

    /// Replaces the animation clock.
    #[cfg(test)]
    pub(super) fn set_clock(&mut self, clock: Clock) {
        self.last = clock();
        self.clock = clock;
    }

    /// Replaces the animation policy.
    #[cfg(test)]
    pub(super) fn set_policy(&mut self, policy: Policy) {
        self.policy = policy;
    }
}
