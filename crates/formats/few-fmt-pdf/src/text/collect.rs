//! What a page draws of text: each glyph with its characters and its place,
//! gathered by a device hayro's interpreter draws through; then the runs they
//! make, a word or more on one baseline in the order they were drawn.

use std::collections::HashMap;
use std::time::Instant;

use hayro::hayro_interpret::font::{
    Glyph as Drawn, GlyphRun, PositionedGlyph,
};
use hayro::hayro_interpret::hayro_cmap::BfString;
use hayro::hayro_interpret::{
    BlendMode, CacheKey, ClipPath, Device, DrawMode, DrawProps, Image,
    ImageDrawProps, SoftMask,
};
use hayro::kurbo::{BezPath, Point, Rect, Shape, Vec2};

use super::fonts::{FontLook, FontTable};
use crate::plan::{Halt, WORK_BUDGET};

/// The most glyphs of a page kept; the rest are left out.
pub(crate) const MAX_GLYPHS: usize = 1 << 20;

/// The most characters a glyph says: a ligature says a few, and a glyph
/// mapped to more is cut there.
pub(crate) const MAX_GLYPH_CHARS: usize = 64;

/// The most characters of a page kept: glyphs past them are left out.
pub(crate) const MAX_PAGE_CHARS: usize = 1 << 20;

/// How many calls the interpreter makes of a device between two looks at the
/// time and at whether the reading is still wanted.
const LOOK_EVERY: u64 = 1024;

#[cfg(feature = "test-support")]
thread_local! {
    /// The device calls readings on this thread took once whoever asked for
    /// them no longer wanted them: asked on every call, whether or not the
    /// reading looks then.
    static CALLS_UNWANTED: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

/// The device calls readings on this thread took once no longer wanted, since
/// this was last asked.
#[cfg(feature = "test-support")]
pub(crate) fn take_calls_unwanted() -> u64 {
    CALLS_UNWANTED.take()
}

/// Why reading a page's text stopped short, carried out of hayro's
/// interpreter as an unwind (with no panic message) to where the page is
/// read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Halted {
    /// It took more of hayro's work than a page may.
    Slow,
    /// It ran out of time.
    Late,
    /// Whoever asked for it stopped wanting it.
    Unwanted,
}

/// The calls a device takes from the interpreter, against the work a page may
/// take, the time it has and whether it is still wanted.
struct Ticks<'h> {
    halt: Halt<'h>,
    calls: u64,
}

impl Ticks<'_> {
    /// `calls` more calls of the device; past what a page may take, unwinds
    /// with why.
    ///
    /// Whether the reading is still wanted is a cheap flag (an atomic load,
    /// or a search's cancel), so it is looked at on every call: a page whose
    /// cost is in decoding between a handful of device calls (a form drawn
    /// again and again, each decoded afresh by hayro) is then given up within
    /// one call of being dropped, not only at the next multiple of
    /// [`LOOK_EVERY`]. The clock, costlier to read, is looked at as before.
    fn tick(&mut self, calls: u64) {
        #[cfg(feature = "test-support")]
        if (self.halt.unwanted)() {
            CALLS_UNWANTED.set(CALLS_UNWANTED.get() + 1);
        }
        let before = self.calls;
        self.calls = self.calls.saturating_add(calls);
        let halted = if self.calls > WORK_BUDGET {
            Some(Halted::Slow)
        } else if (self.halt.unwanted)() {
            Some(Halted::Unwanted)
        } else if before / LOOK_EVERY != self.calls / LOOK_EVERY
            && Instant::now() >= self.halt.until
        {
            Some(Halted::Late)
        } else {
            None
        };
        if let Some(why) = halted {
            std::panic::resume_unwind(Box::new(why));
        }
    }
}

/// How far from upright, either way, a glyph may lean and still read along a
/// line: 5°.
const UPRIGHT_SLOPE: f64 = 0.087_488_663_525_924;

/// The characters a glyph stands for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GlyphText {
    /// One character.
    Char(char),
    /// Several, as a ligature's.
    Text(Box<str>),
    /// A space: a break between words.
    Space,
}

/// A glyph a page draws, in points on the page as shown (its turn taken),
/// down from its top.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Glyph {
    pub(crate) text: GlyphText,
    /// Where its baseline starts.
    pub(crate) origin: (f32, f32),
    /// Where its baseline ends: its advance on; for a glyph that tells none
    /// (a Type 3 glyph's), where the next glyph of its run starts, else half
    /// its size on.
    pub(crate) end: (f32, f32),
    /// The size of its font.
    pub(crate) size: f32,
    /// Whether it reads left to right along a level baseline (within 5°).
    pub(crate) upright: bool,
    /// What its font gives it.
    pub(crate) look: FontLook,
    /// The middle of its box: halfway along its advance, 0.3 of its size up
    /// from its baseline.
    pub(crate) centre: (f32, f32),
}

impl Glyph {
    pub(crate) fn x0(&self) -> f32 {
        self.origin.0.min(self.end.0)
    }

    pub(crate) fn x1(&self) -> f32 {
        self.origin.0.max(self.end.0)
    }

    pub(crate) fn baseline(&self) -> f32 {
        self.origin.1
    }
}

/// A device that keeps the glyphs a page draws and nothing else: no path is
/// filled and no picture decoded.
pub(crate) struct Collect<'h> {
    pub(crate) glyphs: Vec<Glyph>,
    /// The characters the glyphs kept say.
    chars: usize,
    /// The page's size as shown, in points.
    page: (f32, f32),
    /// The last run kept, so a run drawn twice in one go (filled, then
    /// stroked) counts once: where its glyphs were held, how many, and where
    /// the first was placed.
    last_run: Option<(usize, usize, [f64; 6])>,
    /// How far right of its origin a Type 3 glyph's ink reaches, by the glyph
    /// and the linear part of its transform: found once, however often it is
    /// shown.
    inks: HashMap<(u128, [u64; 4]), Option<f64>>,
    ticks: Ticks<'h>,
    /// The looks of the page's fonts, by the keys hayro gives their glyphs.
    fonts: &'h FontTable,
    /// The page's outline fonts met so far, by their keys, each joined once
    /// with what hayro read of its program.
    joined: HashMap<u128, FontLook>,
}

impl<'h> Collect<'h> {
    /// A device for a page `page` points large, reading until `halt`, its
    /// glyphs' fonts told by `fonts`.
    pub(crate) fn new(
        page: (f32, f32),
        halt: Halt<'h>,
        fonts: &'h FontTable,
    ) -> Collect<'h> {
        Collect {
            glyphs: Vec::new(),
            chars: 0,
            page,
            last_run: None,
            inks: HashMap::new(),
            ticks: Ticks { halt, calls: 0 },
            fonts,
            joined: HashMap::new(),
        }
    }

    /// What the font of `drawn` gives it: an outline glyph's font by its key
    /// (joined, the first time the page meets it, with what hayro read of its
    /// program), a Type 3 glyph's by the glyph's own key.
    fn look_of(&mut self, drawn: &Drawn<'_>) -> FontLook {
        match drawn {
            Drawn::Outline(outline) => {
                let key = outline.font_cache_key();
                *self.joined.entry(key).or_insert_with(|| {
                    let read = outline
                        .font_data()
                        .as_ref()
                        .map_or(FontLook::PLAIN, FontLook::of_data);
                    self.fonts.outline(key).with(read)
                })
            }
            Drawn::Type3(glyph) => self.fonts.type3(glyph.cache_key()),
        }
    }

    /// Keeps `drawn`, drawn with `props` in a font of `look`, unless it lies
    /// wholly off the page; `next` is where the next glyph of its run starts.
    fn keep<'a>(
        &mut self,
        drawn: &PositionedGlyph<'a>,
        props: &DrawProps<'a>,
        next: Option<Point>,
        look: FontLook,
    ) {
        let transform = props.transform * drawn.transform();
        let origin = transform * Point::ZERO;
        let up: Vec2 = transform * Point::new(0.0, 1000.0) - origin;
        let size = up.hypot();
        if !(size.is_finite() && size > 0.0) {
            return;
        }
        let along = transform * Point::new(1000.0, 0.0) - origin;
        // Up is towards the page's top, which is towards smaller y here; and
        // it reads forward, not mirrored.
        let upright = up.y < 0.0
            && up.x.abs() <= -up.y * UPRIGHT_SLOPE
            && along.x > 0.0;
        let advance = match &**drawn {
            Drawn::Outline(outline) => outline
                .advance_width()
                .filter(|width| width.is_finite() && *width > 0.0)
                .map(|width| transform * Point::new(f64::from(width), 0.0)),
            // A Type 3 glyph tells no advance: it ends where its ink does,
            // found once for the glyph at its size and turn.
            Drawn::Type3(glyph) if upright => {
                let [a, b, c, d, _, _] = transform.as_coeffs();
                let key = (glyph.cache_key(), [a, b, c, d].map(f64::to_bits));
                let reach = match self.inks.get(&key) {
                    Some(&reach) => reach,
                    None => {
                        let mut ink = Ink {
                            right: None,
                            ticks: &mut self.ticks,
                        };
                        glyph.interpret(
                            &mut ink,
                            props.transform,
                            drawn.transform(),
                            &props.paint,
                        );
                        let reach = ink.right.map(|right| right - origin.x);
                        self.inks.insert(key, reach);
                        reach
                    }
                };
                reach
                    .filter(|reach| *reach > 0.0)
                    .map(|reach| Point::new(origin.x + reach, origin.y))
            }
            Drawn::Type3(_) => None,
        };
        let ahead = |to: Point| {
            let step = to - origin;
            step.dot(along) > 0.0 && step.hypot() <= 3.0 * size
        };
        let end = match (advance, next) {
            (Some(end), _) => end,
            // Where the next glyph of the run starts, its advance taken.
            (None, Some(next)) if ahead(next) => next,
            (None, _) if along.hypot() > 0.0 => {
                origin + along * (0.5 * size / along.hypot())
            }
            (None, _) => origin + Vec2::new(0.5 * size, 0.0),
        };
        let text = match drawn.as_unicode() {
            Some(unicode) => glyph_text(unicode),
            None => Some(GlyphText::Char(char::REPLACEMENT_CHARACTER)),
        };
        let Some(text) = text else {
            return;
        };
        let says = match &text {
            GlyphText::Text(text) => text.chars().count(),
            GlyphText::Char(_) | GlyphText::Space => 1,
        };
        if self.chars + says > MAX_PAGE_CHARS {
            self.chars = MAX_PAGE_CHARS;
            return;
        }
        let glyph = Glyph {
            text,
            origin: (origin.x as f32, origin.y as f32),
            end: (end.x as f32, end.y as f32),
            size: size as f32,
            upright,
            look,
            centre: {
                let centre = origin.midpoint(end) + up * 0.3;
                (centre.x as f32, centre.y as f32)
            },
        };
        if self.on_the_page(&glyph) {
            self.chars += says;
            self.glyphs.push(glyph);
        }
    }

    /// Whether any of `glyph`'s box lies on the page.
    fn on_the_page(&self, glyph: &Glyph) -> bool {
        let places =
            [glyph.origin.0, glyph.origin.1, glyph.end.0, glyph.end.1];
        if !places.iter().all(|place| place.is_finite()) {
            return false;
        }
        let top = glyph.origin.1.min(glyph.end.1) - 0.8 * glyph.size;
        let bottom = glyph.origin.1.max(glyph.end.1) + 0.2 * glyph.size;
        glyph.x1() >= 0.0
            && glyph.x0() <= self.page.0
            && bottom >= 0.0
            && top <= self.page.1
    }
}

/// What a glyph's Unicode text reads as: its characters (the first
/// [`MAX_GLYPH_CHARS`] of them), less control characters, a soft hyphen shown
/// as a hyphen and ligatures of Latin letters as their letters; a space for
/// white space alone; `None` when nothing is left.
fn glyph_text(unicode: BfString) -> Option<GlyphText> {
    let text = match unicode {
        BfString::Char(c) => match letters(c) {
            Some(letters) => letters.to_owned(),
            None if c.is_whitespace() => return Some(GlyphText::Space),
            None if c.is_control() => return None,
            None => return Some(GlyphText::Char(shown(c))),
        },
        BfString::String(text) => text,
    };
    let mut kept = String::new();
    for c in text
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_GLYPH_CHARS)
    {
        match letters(c) {
            Some(letters) => kept.push_str(letters),
            None => kept.push(shown(c)),
        }
    }
    if kept.is_empty() {
        return None;
    }
    if kept.chars().all(char::is_whitespace) {
        return Some(GlyphText::Space);
    }
    let mut chars = kept.chars();
    Some(match (chars.next(), chars.next()) {
        (Some(c), None) => GlyphText::Char(c),
        _ => GlyphText::Text(kept.into_boxed_str()),
    })
}

/// A soft hyphen, drawn where a line breaks, is a hyphen.
fn shown(c: char) -> char {
    if c == '\u{AD}' { '-' } else { c }
}

/// The letters of a Latin ligature (U+FB00 to U+FB06).
fn letters(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        '\u{FB05}' => "\u{17F}t",
        '\u{FB06}' => "st",
        _ => return None,
    })
}

impl<'a> Device<'a> for Collect<'_> {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {
        self.ticks.tick(1);
    }

    fn push_clip_path(&mut self, _: &ClipPath) {
        self.ticks.tick(1);
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
    ) {
        self.ticks.tick(1);
    }

    /// Keeps each glyph, painted or not (an invisible one is text a scanner
    /// read), once.
    fn draw_glyph_run(
        &mut self,
        run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        mode: &DrawMode,
    ) {
        let glyphs = run.glyphs();
        self.ticks.tick(glyphs.len() as u64);
        let first = glyphs
            .first()
            .map_or([0.0; 6], |glyph| glyph.transform().as_coeffs());
        let key = (glyphs.as_ptr() as usize, glyphs.len(), first);
        // Text filled and stroked comes as the same run twice, the stroke
        // after the fill.
        if matches!(mode, DrawMode::Stroke(_)) && self.last_run == Some(key) {
            return;
        }
        self.last_run = Some(key);
        // Every glyph of a run is in one font.
        let look = glyphs
            .first()
            .map_or(FontLook::PLAIN, |first| self.look_of(first));
        for (at, glyph) in glyphs.iter().enumerate() {
            if self.glyphs.len() >= MAX_GLYPHS {
                return;
            }
            let next = glyphs
                .get(at + 1)
                .map(|next| props.transform * next.transform() * Point::ZERO);
            self.keep(glyph, &props, next, look);
        }
    }

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {
        self.ticks.tick(1);
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}
}

/// A device that finds how far right what a Type 3 glyph draws reaches: its
/// paths and its pictures, as their boxes. Nothing is filled or decoded.
struct Ink<'t, 'h> {
    right: Option<f64>,
    ticks: &'t mut Ticks<'h>,
}

impl Ink<'_, '_> {
    fn reaches(&mut self, right: f64) {
        if right.is_finite() {
            self.right =
                Some(self.right.map_or(right, |known| known.max(right)));
        }
    }
}

impl<'a> Device<'a> for Ink<'_, '_> {
    fn draw_path(
        &mut self,
        path: &BezPath,
        props: DrawProps<'a>,
        _: &DrawMode,
    ) {
        self.ticks.tick(1);
        if !path.elements().is_empty() {
            self.reaches((props.transform * path.clone()).bounding_box().x1);
        }
    }

    fn push_clip_path(&mut self, _: &ClipPath) {
        self.ticks.tick(1);
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
    ) {
        self.ticks.tick(1);
    }

    fn draw_glyph_run(
        &mut self,
        run: &GlyphRun<'_, 'a>,
        _: DrawProps<'a>,
        _: &DrawMode,
    ) {
        self.ticks.tick(run.glyphs().len() as u64);
    }

    /// A picture fills the unit square its transform places.
    fn draw_image(&mut self, _: Image<'a, '_>, props: ImageDrawProps<'a>) {
        self.ticks.tick(1);
        let unit = Rect::new(0.0, 0.0, 1.0, 1.0).to_path(0.1);
        self.reaches((props.transform * unit).bounding_box().x1);
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}
}

/// Glyphs drawn one after another along one baseline, a word or more, in
/// points.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// Its glyphs' characters, spaces between words marked on the glyph after
    /// them.
    pub(crate) pieces: Vec<Piece>,
    pub(crate) x0: f32,
    pub(crate) x1: f32,
    pub(crate) baseline: f32,
    /// Its largest glyph's size.
    pub(crate) size: f32,
    /// The top of its tallest glyph, and the bottom of its lowest.
    pub(crate) top: f32,
    pub(crate) bottom: f32,
}

/// A glyph's characters and where they lie along the line, in points.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub(crate) text: GlyphText,
    pub(crate) x0: f32,
    pub(crate) x1: f32,
    pub(crate) size: f32,
    /// Whether a space comes before it: a space glyph, or a gap wider than
    /// 0.15 of its size.
    pub(crate) space_before: bool,
    /// What its font gives it.
    pub(crate) look: FontLook,
    /// The middle of its glyph's box, in points on the page as shown.
    pub(crate) centre: (f32, f32),
}

/// How far apart two glyphs of a run may be before a space goes between them,
/// in their size.
pub(crate) const WORD_GAP: f32 = 0.15;

impl Run {
    /// Whether all of it is in a fixed-width font: code.
    pub(crate) fn fixed(&self) -> bool {
        self.pieces.iter().all(|piece| piece.look.fixed())
    }

    /// A run about to start with `glyph`, holding nothing yet.
    fn start(glyph: &Glyph) -> Run {
        Run {
            pieces: Vec::new(),
            x0: glyph.x0(),
            x1: glyph.x1(),
            baseline: glyph.baseline(),
            size: glyph.size,
            top: glyph.baseline() - 0.8 * glyph.size,
            bottom: glyph.baseline() + 0.2 * glyph.size,
        }
    }

    /// Whether `next`, drawn right after `last`, goes on this run: on its
    /// baseline, going right, not far on.
    fn goes_on(last: &Glyph, next: &Glyph) -> bool {
        let size = last.size.max(next.size);
        (next.baseline() - last.baseline()).abs() <= 0.2 * size
            && next.x0() >= last.x1() - 0.5 * size
            && next.x0() - last.x1() <= 3.0 * size
    }

    /// Adds `glyph`, a space before it when `space_before`.
    fn push(&mut self, glyph: &Glyph, space_before: bool) {
        self.pieces.push(Piece {
            text: glyph.text.clone(),
            x0: glyph.x0(),
            x1: glyph.x1(),
            size: glyph.size,
            space_before,
            look: glyph.look,
            centre: glyph.centre,
        });
        self.x0 = self.x0.min(glyph.x0());
        self.x1 = self.x1.max(glyph.x1());
        self.size = self.size.max(glyph.size);
        self.top = self.top.min(glyph.baseline() - 0.8 * glyph.size);
        self.bottom = self.bottom.max(glyph.baseline() + 0.2 * glyph.size);
    }
}

/// The runs `glyphs` make, in the order drawn: those reading along a level
/// line, then those turned (a margin note on its side), which make runs of
/// their own.
pub(crate) fn runs(glyphs: &[Glyph]) -> (Vec<Run>, Vec<Run>) {
    (runs_of(glyphs, true), runs_of(glyphs, false))
}

/// The runs of the glyphs that are `upright`, or of those that aren't.
fn runs_of(glyphs: &[Glyph], upright: bool) -> Vec<Run> {
    let mut out = Vec::new();
    let mut run: Option<Run> = None;
    // The run's last glyph, a space or not; its last that isn't; whether a
    // space came since.
    let mut last: Option<&Glyph> = None;
    let mut kept: Option<&Glyph> = None;
    let mut spaced = false;
    for glyph in glyphs.iter().filter(|glyph| glyph.upright == upright) {
        let goes_on = last.is_some_and(|last| {
            if upright {
                Run::goes_on(last, glyph)
            } else {
                turned_goes_on(last, glyph)
            }
        });
        if !goes_on {
            out.extend(run.take());
            kept = None;
            spaced = false;
        }
        last = Some(glyph);
        if glyph.text == GlyphText::Space {
            spaced = kept.is_some();
            continue;
        }
        let apart = kept.is_some_and(|kept| {
            gap(kept, glyph, upright) > WORD_GAP * glyph.size
        });
        run.get_or_insert_with(|| Run::start(glyph))
            .push(glyph, kept.is_some() && (spaced || apart));
        kept = Some(glyph);
        spaced = false;
    }
    out.extend(run);
    out
}

/// How far `next` starts past where `last` ends: along the line, or for
/// turned glyphs as the crow flies.
fn gap(last: &Glyph, next: &Glyph, upright: bool) -> f32 {
    if upright {
        next.x0() - last.x1()
    } else {
        (next.origin.0 - last.end.0).hypot(next.origin.1 - last.end.1)
    }
}

/// Whether `next`, turned, goes on the run of `last`: it starts near where
/// `last` ends, leaning the same way.
fn turned_goes_on(last: &Glyph, next: &Glyph) -> bool {
    let direction =
        |g: &Glyph| (g.end.1 - g.origin.1).atan2(g.end.0 - g.origin.0);
    let reach = 3.0 * last.size.max(next.size);
    let (dx, dy) = (next.origin.0 - last.end.0, next.origin.1 - last.end.1);
    (direction(last) - direction(next)).abs() <= 0.09 && dx.hypot(dy) <= reach
}
