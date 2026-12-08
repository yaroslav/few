//! Animated scrolling: the easing curves, the [`Scroll`] that spreads a move
//! over time in whole rows, the [`Slide`] of a column left of the text (the
//! line-number gutter, the mark column) in whole columns, and the animation
//! policy hook.
//!
//! Nothing here reads a clock: every function takes the `Instant` it should
//! act at, so the mechanics are deterministic. Whole rows keep an animation
//! cheap: each frame is a scroll-region shift plus the rows that came into
//! view.

use std::time::{Duration, Instant};

/// Time between animation frames (about 60 per second).
pub const FRAME: Duration = Duration::from_millis(16);

/// What kind of move is being made; the policy decides per kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveKind {
    /// `j` / `k` / arrows / the wheel.
    Line,
    /// `d` / `u`.
    HalfPage,
    /// Space / `b` / PageUp / PageDown.
    Page,
    /// `g`, `G`, `%`, search hits, marks, `''`.
    Jump,
    /// A column left of the text sliding in or out: the line-number gutter
    /// (`l`, `-N`) or the mark column (a file's first mark). The distance is
    /// its width in columns: positive sliding in, negative sliding out.
    Gutter,
}

/// How progress through an animation maps to progress through the distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Easing {
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "a constant-speed glide that tests rely on"
        )
    )]
    Linear,
    EaseOutCubic,
    EaseInOutCubic,
}

impl Easing {
    /// The fraction of the distance covered at fraction `t` of the time.
    /// `t` is clamped to `0..=1` (NaN counts as 0); the result is monotone
    /// and runs from exactly 0 to exactly 1.
    #[must_use]
    pub fn apply(self, t: f32) -> f32 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        match self {
            Easing::Linear => t,
            Easing::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
            Easing::EaseInOutCubic if t < 0.5 => 4.0 * t.powi(3),
            Easing::EaseInOutCubic => 1.0 - (2.0 - 2.0 * t).powi(3) / 2.0,
        }
    }
}

/// How one move is animated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimSpec {
    pub duration: Duration,
    pub easing: Easing,
    /// At most this many rows visibly travel; the rest of a longer move
    /// happens at once, before the animation starts.
    pub max_rows: Option<u32>,
}

/// What the policy may take into account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimCtx {
    /// False under `--no-animation` (the policy is then never consulted).
    pub enabled: bool,
    /// `SSH_CONNECTION` or `SSH_TTY` is set.
    pub over_ssh: bool,
    /// Rows of document content on screen.
    pub screen_rows: u16,
}

/// The signature of an animation policy (see [`animation_for`]).
pub type Policy = fn(MoveKind, i64, &AnimCtx) -> Option<AnimSpec>;

/// Decides whether, and how, a move is animated. `rows` is the signed
/// distance of the move (for a jump to somewhere more than two screens away,
/// the signed length of the one screen that will be shown travelling; for
/// a sliding column, its width). Returning `None` moves at once.
///
/// The policy:
/// - `Line` moves (`j` / `k` / the wheel) and moves of at most one row are
///   immediate: they must feel instant and a glide only adds latency.
/// - `HalfPage` eases out over 100 ms and `Page` over 130 ms: long enough to
///   see where the text went, short enough not to be waited for.
/// - `Jump` eases in and out over 150 ms and travels at most one screen
///   (`max_rows`), so a far jump shows its last screen arriving instead of
///   a blur.
/// - `Gutter` (the line-number gutter or the mark column sliding in or out)
///   eases out over 160 ms: it moves fast at first, then settles into place.
/// - Over SSH every frame costs bandwidth and latency, so durations drop to
///   80 ms and a jump travels half a screen (at least one row).
///
/// Every duration stays at or below 300 ms; longer feels smoother but makes
/// the reader wait.
#[must_use]
pub fn animation_for(
    kind: MoveKind,
    rows: i64,
    cx: &AnimCtx,
) -> Option<AnimSpec> {
    if !cx.enabled || rows.unsigned_abs() <= 1 {
        return None;
    }
    let (ms, easing, max_rows) = match kind {
        MoveKind::Line => return None,
        MoveKind::HalfPage => (100, Easing::EaseOutCubic, None),
        MoveKind::Page => (130, Easing::EaseOutCubic, None),
        MoveKind::Jump => {
            let screen = u32::from(cx.screen_rows);
            let travel = if cx.over_ssh {
                (screen / 2).max(1)
            } else {
                screen
            };
            (150, Easing::EaseInOutCubic, Some(travel))
        }
        MoveKind::Gutter => (160, Easing::EaseOutCubic, None),
    };
    Some(AnimSpec {
        duration: Duration::from_millis(if cx.over_ssh { 80 } else { ms }),
        easing,
        max_rows,
    })
}

/// When an animation started, when it last stepped, how long it runs and how
/// it eases.
#[derive(Clone, Copy, Debug)]
struct Timeline {
    start: Instant,
    /// When the last step (or the start) happened; the next frame is due
    /// [`FRAME`] after it.
    last: Instant,
    duration: Duration,
    easing: Easing,
}

impl Timeline {
    fn new(now: Instant, duration: Duration, easing: Easing) -> Timeline {
        Timeline {
            start: now,
            last: now,
            duration,
            easing,
        }
    }

    /// Steps to `now` (never back in time): the eased share of the way, or
    /// `None` once the time is up.
    fn advance(&mut self, now: Instant) -> Option<f32> {
        let now = now.max(self.last);
        self.last = now;
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= self.duration {
            return None;
        }
        let t = elapsed.as_secs_f32() / self.duration.as_secs_f32();
        Some(self.easing.apply(t))
    }

    /// Time left after `now` (never back in time).
    fn left(&self, now: Instant) -> Duration {
        (self.start + self.duration)
            .saturating_duration_since(now.max(self.last))
    }

    /// When the next frame is due.
    fn next_deadline(&self) -> Instant {
        self.last + FRAME
    }
}

/// A move being spread over time.
#[derive(Debug, Default)]
pub struct Scroll {
    run: Option<Run>,
}

#[derive(Debug)]
struct Run {
    time: Timeline,
    total: i64,
    moved: i64,
}

impl Scroll {
    /// Starts moving `total` rows (negative: up) from `now`, replacing any
    /// running scroll. A zero total does not start anything.
    pub fn begin(&mut self, now: Instant, total: i64, spec: AnimSpec) {
        self.run = (total != 0).then_some(Run {
            time: Timeline::new(now, spec.duration, spec.easing),
            total,
            moved: 0,
        });
    }

    /// The rows to move now to be where the animation is at `now`. A late
    /// call catches up and never goes past the total; the last step ends the
    /// scroll.
    pub fn step(&mut self, now: Instant) -> i64 {
        let Some(run) = &mut self.run else {
            return 0;
        };
        let share = run.time.advance(now);
        let target = share.map_or(run.total, |share| {
            let rows = (run.total as f64 * f64::from(share)).round() as i64;
            // Rounding must not step outside `0..=total`.
            if run.total > 0 {
                rows.clamp(0, run.total)
            } else {
                rows.clamp(run.total, 0)
            }
        });
        let rows = target - run.moved;
        run.moved = target;
        if share.is_none() {
            self.run = None;
        }
        rows
    }

    pub fn active(&self) -> bool {
        self.run.is_some()
    }

    /// When the next step is due: [`FRAME`] after the previous one.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.run.as_ref().map(|r| r.time.next_deadline())
    }

    /// The rows not moved yet, without stopping.
    pub fn remaining(&self) -> i64 {
        self.run.as_ref().map_or(0, |r| r.total - r.moved)
    }

    /// Adds `rows` to the running scroll without restarting its clock: what
    /// is left (plus `rows`) is spread over the time that was left. Does
    /// nothing when idle.
    pub fn add(&mut self, now: Instant, rows: i64) {
        let Some(run) = &mut self.run else {
            return;
        };
        let now = now.max(run.time.last);
        let total = run.total - run.moved + rows;
        let time = Timeline::new(now, run.time.left(now), run.time.easing);
        self.run = (total != 0).then_some(Run {
            time,
            total,
            moved: 0,
        });
    }

    /// Stops the scroll. Returns the rows it had not moved yet.
    pub fn cancel(&mut self) -> i64 {
        self.run.take().map_or(0, |r| r.total - r.moved)
    }
}

/// Where a sliding column left of the text is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlideOffset {
    /// The width of the column that slides.
    pub width: u16,
    /// How many of its columns are hidden; whatever lies right of it, the
    /// text included, is drawn as many columns to the left.
    pub hidden: u16,
}

/// A column left of the text (the line-number gutter, the mark column)
/// sliding in or out, in whole columns. While it runs, the column and the
/// text after it move together; when it ends, the column is either fully
/// shown or gone, and nothing is offset any more.
#[derive(Debug, Default)]
pub struct Slide {
    run: Option<SlideRun>,
}

#[derive(Debug)]
struct SlideRun {
    time: Timeline,
    width: u16,
    /// Hidden columns at the start, at the end and now.
    from: u16,
    to: u16,
    hidden: u16,
}

impl Slide {
    /// Starts moving a `width`-column column from `from` hidden columns to
    /// `to` (both at most `width`), replacing any running slide. `spec`
    /// times a slide across the whole column; a shorter one (a slide
    /// reversed half way) takes proportionally less. Nothing starts when
    /// there is nowhere to go.
    pub fn begin(
        &mut self,
        now: Instant,
        width: u16,
        from: u16,
        to: u16,
        spec: AnimSpec,
    ) {
        let (from, to) = (from.min(width), to.min(width));
        let distance = from.abs_diff(to);
        self.run = (distance > 0).then(|| SlideRun {
            time: Timeline::new(
                now,
                spec.duration * u32::from(distance) / u32::from(width),
                spec.easing,
            ),
            width,
            from,
            to,
            hidden: from,
        });
    }

    /// Moves to where the slide is at `now`. A late call catches up; the
    /// last step ends the slide. Returns whether the drawing changes: it
    /// moved by one cell or more, or the slide ended.
    pub fn step(&mut self, now: Instant) -> bool {
        let Some(run) = &mut self.run else {
            return false;
        };
        let Some(share) = run.time.advance(now) else {
            self.run = None;
            return true;
        };
        let distance = run.from.abs_diff(run.to);
        // At most `distance`: the eased fraction never passes 1.
        let moved = (f32::from(distance) * share).round() as u16;
        let hidden = if run.to < run.from {
            run.from - moved
        } else {
            run.from + moved
        };
        let changed = hidden != run.hidden;
        run.hidden = hidden;
        changed
    }

    /// Where the column is drawn while it slides; `None` when it is not
    /// sliding.
    pub fn offset(&self) -> Option<SlideOffset> {
        self.run.as_ref().map(|r| SlideOffset {
            width: r.width,
            hidden: r.hidden,
        })
    }

    pub fn active(&self) -> bool {
        self.run.is_some()
    }

    /// When the next step is due: [`FRAME`] after the previous one.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.run.as_ref().map(|r| r.time.next_deadline())
    }

    /// Ends the slide at once, where it was heading. Returns whether one was
    /// running.
    pub fn finish(&mut self) -> bool {
        self.run.take().is_some()
    }
}

/// The columns left of the text sliding: the mark column in (a file's first
/// mark) and the line-number gutter in or out (line numbers toggled). Each
/// moves on its own, so one starting while the other runs takes nothing from
/// it; the text after them moves with both.
#[derive(Debug, Default)]
pub struct LeftSlide {
    pub marks: Slide,
    pub gutter: Slide,
}

impl LeftSlide {
    pub fn active(&self) -> bool {
        self.marks.active() || self.gutter.active()
    }

    /// When the next step of either is due.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.marks
            .next_deadline()
            .into_iter()
            .chain(self.gutter.next_deadline())
            .min()
    }

    /// Steps both to `now`; whether the drawing changes.
    pub fn step(&mut self, now: Instant) -> bool {
        let marks = self.marks.step(now);
        let gutter = self.gutter.step(now);
        marks || gutter
    }

    /// Ends both at once, where they were heading.
    pub fn finish(&mut self) {
        self.marks.finish();
        self.gutter.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::time::{Duration, Instant};

    fn spec(ms: u64, easing: Easing) -> AnimSpec {
        AnimSpec {
            duration: Duration::from_millis(ms),
            easing,
            max_rows: None,
        }
    }

    const EASINGS: [Easing; 3] =
        [Easing::Linear, Easing::EaseOutCubic, Easing::EaseInOutCubic];

    // ---- Scroll mechanics ----

    proptest! {

        #[test]
        fn add_keeps_the_sum_exact(
            total in -500i64..500,
            extra in -500i64..500,
            at in 0u64..150,
        ) {
            prop_assume!(total != 0);
            let mut s = Scroll::default();
            let t0 = Instant::now();
            s.begin(t0, total, spec(100, Easing::EaseOutCubic));
            let moved = s.step(t0 + Duration::from_millis(at));
            // Adding to a finished scroll does nothing.
            let extra = if s.active() { extra } else { 0 };
            s.add(t0 + Duration::from_millis(at), extra);
            let rest = s.step(t0 + Duration::from_secs(5));
            prop_assert_eq!(moved + rest + s.cancel(), total + extra);
        }

        #[test]
        fn steps_sum_exactly_to_total_with_jittery_ticks(
            total in -5000i64..5000,
            ms in 0u64..400,
            easing in 0usize..3,
            jitters in proptest::collection::vec(1u64..80, 1..80),
        ) {
            let mut s = Scroll::default();
            let t0 = Instant::now();
            s.begin(t0, total, spec(ms, EASINGS[easing]));
            let (mut sum, mut t) = (0i64, t0);
            for j in jitters {
                t += Duration::from_millis(j);
                let d = s.step(t);
                // never against the direction, never past the total
                prop_assert!(d == 0 || d.signum() == total.signum());
                sum += d;
                prop_assert!(sum.abs() <= total.abs());
            }
            // one very late tick always finishes it
            sum += s.step(t + Duration::from_secs(10));
            prop_assert_eq!(sum, total);
            prop_assert!(!s.active());
        }

    }

    // ---- Slide mechanics ----
}
