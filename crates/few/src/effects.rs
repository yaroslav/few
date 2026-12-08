//! Subtle effects for overlays, search hits, new marks and file switches,
//! built on tachyonfx. The fades blend toward the terminal background when
//! its colours are known and dim otherwise; the flash only changes modifiers.
//! Nothing costs anything while no effect is running.
//!
//! No effect touches an image's placeholder cells: their colour names the
//! image, so changing it would show another image, or none.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use few_graphics::is_placeholder;
use few_term::Frame;
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Modifier};
use tachyonfx::{Effect, EffectManager, EffectTimer, Interpolation, fx};

use crate::ui::Rgb;

/// Overlay (help, info) fade-in.
pub const OVERLAY_FADE: Duration = Duration::from_millis(150);
/// The reverse-video double flash of a search hit's matched cells or a new
/// mark's line.
pub const FLASH: Duration = Duration::from_millis(400);
/// Fade-in of a newly shown file.
pub const FILE_FADE: Duration = Duration::from_millis(200);

/// Each kind runs once at a time: a new one replaces the running one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
enum EffectKey {
    #[default]
    Overlay,
    SearchHit,
    MarkFlash,
    FileSwitch,
}

pub struct Effects {
    enabled: bool,
    /// The terminal's default foreground and background, when known.
    colors: Option<(Rgb, Rgb)>,
    /// Set when an effect of the key is replaced or cancelled: tachyonfx lets
    /// such an effect draw once more, which would leave a stale frame.
    stale: BTreeMap<EffectKey, Arc<AtomicBool>>,
    manager: EffectManager<EffectKey>,
}

impl Effects {
    /// With `enabled` false (`--no-animation`) nothing is ever added.
    pub fn new(enabled: bool) -> Self {
        Effects {
            enabled,
            colors: None,
            stale: BTreeMap::new(),
            manager: EffectManager::default(),
        }
    }

    /// The terminal colours the fades blend toward (`None`: dim instead).
    pub fn set_colors(&mut self, colors: Option<(Rgb, Rgb)>) {
        self.colors = colors;
    }

    /// Stops the search hit and mark flashes (the view moved from under
    /// them). Starts nothing: tachyonfx cancels by putting an effect that
    /// runs for one frame in the old one's place, so a flash that already
    /// ended is left alone.
    pub fn cancel_pulse(&mut self) {
        for key in [EffectKey::SearchHit, EffectKey::MarkFlash] {
            let Some(stale) = self.stale.remove(&key) else {
                continue;
            };
            stale.store(true, Ordering::Relaxed);
            // The effect holds the flag's other reference while the manager
            // keeps it; the manager drops an effect once it ended.
            if Arc::strong_count(&stale) > 1 {
                self.manager.cancel_unique_effect(key);
            }
        }
    }

    /// Drops every running effect.
    pub fn clear(&mut self) {
        self.manager = EffectManager::default();
        self.stale.clear();
    }

    /// A 150 ms fade-in of the overlay's `area`.
    pub fn overlay_opened(&mut self, area: Rect) {
        self.add_fade(EffectKey::Overlay, area, OVERLAY_FADE);
    }

    /// A 400 ms double flash of the hit's cells, one rect per row segment.
    pub fn search_hit(&mut self, areas: &[Rect]) {
        self.flash(EffectKey::SearchHit, areas);
    }

    /// A 400 ms double flash of the marked line's rows `area`.
    pub fn mark_set(&mut self, area: Rect) {
        self.flash(EffectKey::MarkFlash, &[area]);
    }

    /// Inverts the reverse video of `areas` in the first and third quarters
    /// of [`FLASH`]: plain text is reversed, a highlighted match is not.
    fn flash(&mut self, key: EffectKey, areas: &[Rect]) {
        self.add(
            key,
            areas,
            FLASH,
            |alpha| ((alpha * 4.0) as u32).is_multiple_of(2),
            |m| m.toggle(Modifier::REVERSED),
        );
    }

    /// A 200 ms fade-in of the content `area`.
    pub fn file_switched(&mut self, area: Rect) {
        self.add_fade(EffectKey::FileSwitch, area, FILE_FADE);
    }

    fn add_fade(&mut self, key: EffectKey, area: Rect, duration: Duration) {
        match self.colors {
            Some((fg, bg)) => {
                let stale = self.supersede(key);
                self.add_effect(
                    key,
                    !area.is_empty(),
                    color_fade(area, duration, fg, bg, stale),
                );
            }
            None => self.add(
                key,
                &[area],
                duration,
                |alpha| alpha < 0.5,
                |m| m.insert(Modifier::DIM),
            ),
        }
    }

    /// Marks the running effect of `key` stale; returns the new one's flag.
    fn supersede(&mut self, key: EffectKey) -> Arc<AtomicBool> {
        let fresh = Arc::new(AtomicBool::new(false));
        if !self.enabled {
            return fresh;
        }
        if let Some(old) = self.stale.insert(key, fresh.clone()) {
            old.store(true, Ordering::Relaxed);
        }
        fresh
    }

    fn add_effect(&mut self, key: EffectKey, has_area: bool, effect: Effect) {
        if self.enabled && has_area {
            self.manager.add_unique_effect(key, effect);
        }
    }

    fn add(
        &mut self,
        key: EffectKey,
        areas: &[Rect],
        duration: Duration,
        on: fn(f32) -> bool,
        apply: fn(&mut Modifier),
    ) {
        let stale = self.supersede(key);
        let has_area = areas.iter().any(|a| !a.is_empty());
        self.add_effect(
            key,
            has_area,
            modifier_effect(areas.into(), duration, on, apply, stale),
        );
    }

    /// Advances every effect by `dt` and draws it into `f` within `area`
    /// (the rows above the status row). Finished effects are dropped.
    pub fn process(&mut self, dt: Duration, f: &mut Frame, area: Rect) {
        if self.manager.is_running() {
            self.manager.process_effects(dt.into(), &mut f.buf, area);
        }
    }

    /// Whether any effect still needs frames.
    pub fn running(&self) -> bool {
        self.manager.is_running()
    }
}

/// Applies `apply` to the modifier of the cells of `areas` while
/// `on(progress)` holds.
fn modifier_effect(
    areas: Arc<[Rect]>,
    duration: Duration,
    on: fn(f32) -> bool,
    apply: fn(&mut Modifier),
    stale: Arc<AtomicBool>,
) -> Effect {
    let timer = EffectTimer::new(duration.into(), Interpolation::Linear);
    fx::effect_fn((), timer, move |_, ctx, cells| {
        // Never on the completing frame, so nothing is left behind.
        if !stale.load(Ordering::Relaxed)
            && ctx.alpha() < 1.0
            && on(ctx.alpha())
        {
            // Clipped to the processing area as well, so an effect can never
            // reach the status row.
            cells
                .filter(|(pos, cell)| {
                    areas.iter().any(|a| a.contains(*pos))
                        && !is_placeholder(cell.symbol())
                })
                .for_each(|(_, cell)| apply(&mut cell.modifier));
        }
    })
}

/// Fades the text in from the background colour.
fn color_fade(
    area: Rect,
    duration: Duration,
    fg: Rgb,
    bg: Rgb,
    stale: Arc<AtomicBool>,
) -> Effect {
    let timer = EffectTimer::new(duration.into(), Interpolation::Linear);
    fx::effect_fn((), timer, move |_, ctx, cells| {
        let alpha = ctx.alpha();
        if alpha >= 1.0 || stale.load(Ordering::Relaxed) {
            return;
        }
        let blend = |c: Rgb| {
            let ch = |c: u8, b: u8| {
                (f32::from(b) + (f32::from(c) - f32::from(b)) * alpha).round()
                    as u8
            };
            Color::Rgb(ch(c.0, bg.0), ch(c.1, bg.1), ch(c.2, bg.2))
        };
        cells
            .filter(|(pos, cell)| {
                area.contains(*pos) && !is_placeholder(cell.symbol())
            })
            .for_each(|(_, cell)| match cell.fg {
                Color::Reset => cell.fg = blend(fg),
                Color::Rgb(r, g, b) => cell.fg = blend((r, g, b)),
                _ => {}
            });
    })
}
