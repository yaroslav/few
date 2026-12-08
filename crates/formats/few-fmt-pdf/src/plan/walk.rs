//! The walk over what a page draws, as hayro-interpret 0.8.0 draws it: its
//! operators, through the forms, patterns, soft masks, Type 3 glyphs and
//! annotations they paint, each stream hayro decodes measured before it is
//! read (content, forms, pictures, fonts and the maps they read codes
//! through, colour profiles and tables, functions), each paint counted where
//! it lands, and the work hayro will do counted as it would do it. Counting a
//! drawing, it tells whether the page is a scan: what shows on the page's own
//! drawing, outside glyphs, is pictures alone (invisible text and clips
//! aside), and where they cover it.
//!
//! The same walk comes before a page's text is read: hayro's interpreter
//! decodes the same streams then, though it decodes no picture and draws
//! nothing.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use hayro::hayro_interpret::CacheKey;
use hayro::hayro_syntax::content::{Instruction, UntypedIter};
use hayro::hayro_syntax::object::dict::keys::{
    ALTERNATE, AP, AS, BBOX, BITS_PER_SAMPLE, CHAR_PROCS, CID_TO_GID_MAP,
    COLORSPACE, CS, DESCENDANT_FONTS, DIFFERENCES, ENCODING, F, FONT,
    FONT_DESC, FONT_FILE, FONT_FILE2, FONT_FILE3, FONT_MATRIX, FUNCTION,
    FUNCTION_TYPE, FUNCTIONS, G, GROUP, MASK, MATRIX, N, PATTERN_TYPE, RECT,
    RESOURCES, SHADING, SHADING_TYPE, SMASK, SUBTYPE, TO_UNICODE, TR, TR2,
    TYPE3, X_STEP, Y_STEP,
};
use hayro::hayro_syntax::object::{
    Array, Dict, Name, Object, ObjectIdentifier, Rect, Stream,
};
use hayro::hayro_syntax::page::{Page, Resources};
use hayro::kurbo::{Affine, Point};

use super::pictures::{self, Coded};
use super::scan::{Scan, Scanning};
use super::streams::{self, STREAM_CAP, TooLarge};
use super::{Part, Tally};

/// The most forms, patterns, soft masks and glyphs nested in one another that
/// a drawing looks into; a page nesting them deeper is refused.
pub(crate) const MAX_DEPTH: usize = 8;

/// How deep hayro-interpret 0.8.0 interprets forms within forms; past it, it
/// draws nothing more, and reading text looks no further.
const HAYRO_DEPTH: usize = 50;

/// How deep colour spaces and functions are followed into one another; one
/// deeper refuses the page (hayro follows them without bound).
const MAX_SPACE_DEPTH: usize = 8;

/// The most names a page's drawing looks up in its resources (each name once,
/// whatever it names, nothing included); a page looking up more is refused.
pub(crate) const MAX_LOOKUPS: usize = 4096;

/// The most work drawing a page, or reading its text, may take, in units of
/// about what hayro takes to interpret an operator or show a glyph: about
/// what it does in the drawing deadline (8 s; hayro 0.8.0 was measured
/// reading text at 5 to 6 million units a second).
pub(crate) const WORK_BUDGET: u64 = 40_000_000;

/// Bytes of a stream decoded (each time it is decoded) for a unit of work.
const BYTES_PER_WORK: u64 = 128;

/// Pixels of a picture decoded, or of a tile or mask drawn, for a unit of
/// work.
const PIXELS_PER_WORK: u64 = 16;

/// How often, in units of work, the walk looks at the time and at whether it
/// is still wanted.
const LOOK_EVERY: u64 = 4096;

/// Rows of the grid a scan is told on (see [`super::scan`]) looked at for a
/// unit of work.
const SCAN_ROWS_PER_WORK: u64 = 4;

/// What a painting operation keeps in the scene until it is rasterized,
/// besides its strips: its record, and its commands. With [`STRIP_BYTES`],
/// set above what vello_cpu 0.3.0 was measured to hold for pages of thousands
/// of paths and glyphs (about a third of the count, tests/memory.rs).
const PAINT_BYTES: u64 = 256;

/// What a path keeps for each row of tiles (4 pixels tall) one of its edges
/// crosses: a strip, its coverage, and a command as the scene is rasterized.
const STRIP_BYTES: u64 = 96;

/// The height of vello_cpu's tiles, in pixels.
const TILE_ROWS: f64 = 4.0;

/// The edges of a glyph crossing a row of tiles, as many as a letter has.
const GLYPH_EDGES: u64 = 6;

/// What a soft mask holds while hayro draws it: a drawing of the canvas's
/// size (four bytes a pixel), the mask made from it and a copy through its
/// transfer function (a byte each), and the drawing's own buffers (a byte).
const MASK_DRAWING_PER_PIXEL: u64 = 7;

/// What a soft mask keeps until the page is rasterized: a byte a pixel of its
/// canvas.
const MASK_KEPT_PER_PIXEL: u64 = 1;

/// What a pattern's tile holds while hayro draws it, besides its content: its
/// pixels and its drawing's buffers.
const TILE_DRAWING_PER_PIXEL: u64 = 5;

/// What a tile keeps until the page is rasterized: its pixels.
const TILE_KEPT_PER_PIXEL: u64 = 4;

/// What a shading drawn as a picture (one that isn't a plain gradient) keeps:
/// its pixels, over the box it fills.
const TEXTURE_PER_PIXEL: u64 = 4;

/// hayro's largest tile side for a pattern's content, before its step.
const MAX_TILE_SCALE: f32 = 3000.0;

/// A stream hayro reads once for the page and keeps while it draws it, by
/// what hayro makes of it.
#[derive(Clone, Copy)]
enum Kept {
    /// A font's program: kept, and copied for a Type 1 or CFF font.
    FontProgram,
    /// A map of codes to text or to characters: parsed into its ranges.
    CodeMap,
    /// A CID font's map of characters to glyphs: two map entries of 16 bytes
    /// for each two bytes of it.
    GlyphMap,
    /// A colour profile, kept and parsed.
    Profile,
    /// An indexed colour space's table.
    Table,
    /// A PostScript function's program, parsed: an operation of 16 bytes for
    /// each two bytes of its text.
    Program,
    /// A sampled function's samples: four bytes each, however few bits each
    /// has.
    Samples { bits: u64 },
}

impl Kept {
    /// What hayro keeps of the stream decoded to `len` bytes.
    fn bytes(self, len: u64) -> u64 {
        let times = match self {
            Kept::FontProgram => 2,
            Kept::CodeMap => 4,
            Kept::GlyphMap => 16,
            Kept::Profile => 3,
            Kept::Table => 1,
            Kept::Program => 8,
            Kept::Samples { bits } => {
                return len
                    .saturating_mul(8)
                    .div_ceil(bits.clamp(1, 32))
                    .saturating_mul(4)
                    .saturating_add(len);
            }
        };
        len.saturating_mul(times)
    }
}

/// What the walk is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Drawing the page: everything hayro decodes, paints and holds is
    /// counted.
    Drawing,
    /// Reading its text: hayro's interpreter decodes the content, forms,
    /// fonts, colour spaces, functions and soft masks' groups, but no picture
    /// and no tile, and draws nothing.
    Reading,
}

/// Why a walk gave no count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unwalked {
    /// What it paints lies past what is looked through, or a stream decodes
    /// to too much.
    Large,
    /// It would take more work than a page may.
    Slow,
    /// It ran out of time.
    Late,
    /// Whoever wanted it stopped wanting it.
    Unwanted,
}

/// When a walk gives up, and how it tells whether it is still wanted.
#[derive(Clone, Copy)]
pub(crate) struct Halt<'h> {
    pub(crate) until: Instant,
    pub(crate) unwanted: &'h dyn Fn() -> bool,
}

/// What a name looked up in a page's resources is.
#[derive(Clone)]
enum Named<'a> {
    Nothing,
    Picture(Stream<'a>),
    Form(Stream<'a>),
    Tiling(Stream<'a>),
    /// A shading, or a shading pattern: drawn as a picture unless it is a
    /// plain gradient.
    Shading {
        texture: bool,
    },
    /// A graphics state: its soft mask, the font it sets with its size (a
    /// Type 3 one the walk follows, or another), and what it sets of what
    /// shows through what is painted.
    State {
        mask: Option<Dict<'a>>,
        font: Option<(Option<Rc<Type3<'a>>>, f64)>,
        through: Through<Option<bool>>,
    },
    Type3(Rc<Type3<'a>>),
    Font,
    /// A colour space, its streams measured.
    Space,
}

/// A Type 3 font: its glyphs are content streams.
struct Type3<'a> {
    dict: Dict<'a>,
    procs: Dict<'a>,
    /// The names its encoding's differences give codes.
    names: HashMap<u8, Vec<u8>>,
    matrix: Affine,
}

/// Which resource dictionary a name is looked up in.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    XObject,
    Pattern,
    Shading,
    State,
    Font,
    Space,
}

/// What is drawn on: the page's drawing, a pattern's tile, a soft mask.
struct Canvas {
    /// Told apart from the others the walk draws on.
    id: u32,
    /// Its pixels.
    pixels: u64,
    /// Its height, in pixels: what a path crosses beyond it is not drawn.
    height: f64,
    /// The soft masks drawn on it so far (hayro draws each once a canvas, by
    /// the mask and the transform of the content that set it).
    masks: HashSet<(usize, [u64; 6])>,
}

/// How a path is painted with.
#[derive(Clone)]
enum Paint<'a> {
    Plain,
    Tiling(Stream<'a>),
    Texture,
}

/// What shows through what is painted: its fill's transparency, its blend,
/// its soft mask.
#[derive(Clone, Copy, Default)]
struct Through<T> {
    alpha: T,
    blend: T,
    mask: T,
}

impl Through<bool> {
    /// What a graphics state sets of it.
    fn set(&mut self, by: Through<Option<bool>>) {
        self.alpha = by.alpha.unwrap_or(self.alpha);
        self.blend = by.blend.unwrap_or(self.blend);
        self.mask = by.mask.unwrap_or(self.mask);
    }

    fn any(self) -> bool {
        self.alpha || self.blend || self.mask
    }
}

/// The graphics state few follows.
#[derive(Clone)]
struct State<'a> {
    ctm: Affine,
    fill: Paint<'a>,
    stroke: Paint<'a>,
    font: Option<Rc<Type3<'a>>>,
    size: f64,
    text: Affine,
    stretch: f64,
    /// How text is rendered (`Tr`): 3 and 7 paint nothing.
    render: u8,
    /// What shows through what is painted.
    through: Through<bool>,
}

/// What the path being built crosses on its canvas: rows of tiles over all
/// its edges, and its box.
struct PathSoFar {
    /// The canvas's height.
    height: f64,
    rows: u64,
    current: Option<Point>,
    start: Option<Point>,
    /// Its box on the canvas: left, top, right, bottom.
    bounds: Option<[f64; 4]>,
}

impl PathSoFar {
    fn on(canvas: &Canvas) -> PathSoFar {
        PathSoFar {
            height: canvas.height,
            rows: 0,
            current: None,
            start: None,
            bounds: None,
        }
    }

    fn reset(&mut self) {
        *self = PathSoFar {
            height: self.height,
            rows: 0,
            current: None,
            start: None,
            bounds: None,
        };
    }

    /// An edge from the current point through `points` (control points bound
    /// a curve), placed through `ctm`.
    fn edge(&mut self, ctm: Affine, points: &[Point]) {
        let Some(from) = self.current else {
            self.move_to(ctm, points[points.len() - 1]);
            return;
        };
        let mut low = (ctm * from).y;
        let mut high = low;
        for &point in points {
            let on = ctm * point;
            self.cover(on);
            low = low.min(on.y);
            high = high.max(on.y);
        }
        self.rows =
            self.rows
                .saturating_add(rows_within(low, high, self.height));
        self.current = Some(points[points.len() - 1]);
    }

    fn move_to(&mut self, ctm: Affine, point: Point) {
        self.current = Some(point);
        self.start = Some(point);
        self.cover(ctm * point);
    }

    fn cover(&mut self, on: Point) {
        let [left, top, right, bottom] =
            self.bounds.unwrap_or([on.x, on.y, on.x, on.y]);
        self.bounds = Some([
            left.min(on.x),
            top.min(on.y),
            right.max(on.x),
            bottom.max(on.y),
        ]);
    }

    /// The pixels of its box, no more than `canvas` has.
    fn box_pixels(&self, canvas: u64) -> u64 {
        let Some([left, top, right, bottom]) = self.bounds else {
            return 0;
        };
        let area = (right - left) * (bottom - top);
        if area.is_finite() {
            (area as u64).min(canvas)
        } else {
            canvas
        }
    }
}

/// The rows of tiles between two heights, within a canvas `height` pixels
/// tall (vello_cpu draws nothing past it): none when both lie past the same
/// edge.
fn rows_within(low: f64, high: f64, height: f64) -> u64 {
    let (low, high) = (low.max(0.0), high.min(height));
    if high >= low {
        ((high - low) / TILE_ROWS) as u64 + 2
    } else {
        0
    }
}

/// A stream measured: how long it decodes to, and the most decoding it holds.
#[derive(Clone, Copy)]
struct Measure {
    len: u64,
    peak: u64,
}

/// The work drawing takes: what it takes whatever the drawing's size, and
/// what grows with its area (soft masks, tiles and shadings drawn the
/// canvas's size).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub(crate) fixed: u64,
    pub(crate) scaled: u64,
}

impl std::ops::Sub for Work {
    type Output = Work;

    fn sub(self, before: Work) -> Work {
        Work {
            fixed: self.fixed - before.fixed,
            scaled: self.scaled - before.scaled,
        }
    }
}

/// Something drawn once: what drawing it holds, and the work it takes, each
/// time hayro draws it again; and whether something other than a picture
/// showed of it on the page.
#[derive(Clone, Copy)]
struct Walked {
    tally: Tally,
    work: Work,
    shows: bool,
}

pub(crate) struct Walk<'a, 'h> {
    purpose: Purpose,
    /// The size of the page's drawing.
    drawing: (u32, u32),
    halt: Halt<'h>,
    lookups: usize,
    named: HashMap<(usize, Kind, Vec<u8>), Named<'a>>,
    pictures: HashMap<ObjectIdentifier, Option<Rc<Coded<'a>>>>,
    /// Streams measured, by object.
    measures: HashMap<ObjectIdentifier, Measure>,
    /// Streams hayro reads once for the page and keeps (fonts, maps,
    /// profiles, functions).
    kept: HashSet<ObjectIdentifier>,
    /// A Type 3 glyph's drawing by its font, its code and its size on the
    /// drawing (the linear part of its transform).
    glyphs: HashMap<(usize, u8, [u64; 4]), Walked>,
    /// A pattern's tile, by the pattern and its scale: what drawing it holds,
    /// and the work.
    tiles: HashMap<(ObjectIdentifier, u32, u32), (u64, Work)>,
    /// A form's drawing, by the form, the transform it is drawn through, its
    /// canvas, whether it is drawn inside a glyph (see [`Walk::hidden`]) and
    /// whether what it paints shows what lies under it through.
    forms: HashMap<(ObjectIdentifier, [u64; 6], u32, bool, bool), Walked>,
    /// What the streams hayro keeps for the page hold.
    streams_kept: u64,
    /// The most reading one of them holds.
    streams_peak: u64,
    /// The work counted so far, and when the walk next looks at the time (by
    /// the work whatever the size, which is what the walk itself goes
    /// through).
    work: Work,
    next_look: u64,
    canvases: u32,
    /// Why the walk stopped short, when it did for time, work or want.
    stopped: Option<Unwalked>,
    /// Whether the count stopped because the page holds more than it may.
    over: bool,
    /// Reading text: each font met, as hayro keys it, whether it is a Type 3
    /// font, and its dictionary.
    fonts: Vec<(u128, bool, Dict<'a>)>,
    /// The canvas of the page's own drawing: only what is painted there
    /// shows.
    page_canvas: u32,
    /// How deep the walk is in a Type 3 glyph's content: what it paints there
    /// is the glyph's, told by the text that shows it.
    hidden: u32,
    /// Whether the page is a scan, as far as it has been walked.
    scanning: Scanning,
    /// What shows through what is painted, as the form drawn next inherits it
    /// from the content drawing it: taken as its content starts.
    entering: Through<bool>,
}

impl<'a, 'h> Walk<'a, 'h> {
    pub(crate) fn new(
        purpose: Purpose,
        drawing: (u32, u32),
        halt: Halt<'h>,
    ) -> Walk<'a, 'h> {
        Walk {
            purpose,
            drawing,
            halt,
            lookups: 0,
            named: HashMap::new(),
            pictures: HashMap::new(),
            measures: HashMap::new(),
            kept: HashSet::new(),
            glyphs: HashMap::new(),
            tiles: HashMap::new(),
            forms: HashMap::new(),
            streams_kept: 0,
            streams_peak: 0,
            work: Work::default(),
            next_look: LOOK_EVERY,
            canvases: 0,
            stopped: None,
            over: false,
            fonts: Vec::new(),
            page_canvas: 0,
            hidden: 0,
            scanning: Scanning::new(drawing),
            entering: Through::default(),
        }
    }

    /// The page's largest picture, when its drawing, walked whole, paints
    /// nothing that shows but pictures, and they cover at least 90% of it: a
    /// scan.
    pub(crate) fn scan(&self) -> Option<Scan> {
        if self.over || self.stopped.is_some() || !self.drawing() {
            return None;
        }
        self.scanning.scan()
    }

    /// Whether what is painted on `canvas` shows on the page: on its own
    /// canvas, outside a glyph.
    fn on_page(&self, canvas: &Canvas) -> bool {
        canvas.id == self.page_canvas && self.hidden == 0
    }

    /// Something painted on `canvas` that isn't a picture, where on it isn't
    /// followed.
    fn shows_anywhere(&mut self, canvas: &Canvas) {
        if self.on_page(canvas) {
            self.scanning.shows_anywhere();
        }
    }

    /// Something painted on `canvas` that isn't a picture, within the box of
    /// `path`.
    fn shows_within(
        &mut self,
        canvas: &Canvas,
        path: &PathSoFar,
    ) -> Result<(), TooLarge> {
        let Some(bounds) = path.bounds.filter(|_| self.on_page(canvas))
        else {
            return Ok(());
        };
        let rows = self.scanning.shows_within(bounds);
        self.spend(rows / SCAN_ROWS_PER_WORK)
    }

    /// The fonts the walk met reading text: each as hayro keys it, whether it
    /// is a Type 3 font, and its dictionary. None when drawing.
    pub(crate) fn fonts(self) -> Vec<(u128, bool, Dict<'a>)> {
        self.fonts
    }

    fn drawing(&self) -> bool {
        self.purpose == Purpose::Drawing
    }

    /// Counts `page` drawn through `base` (its space onto the drawing): its
    /// content, then (drawn) its annotations' appearances, as hayro draws
    /// them. Once it holds more than a page may, the count stops there, and
    /// gives what it came to.
    pub(crate) fn page(
        &mut self,
        page: &Page<'a>,
        base: Affine,
    ) -> Result<(Tally, Work), Unwalked> {
        let mut tally = Tally::default();
        let walked = self.drawn(page, base, &mut tally);
        match (walked, self.stopped) {
            (Err(TooLarge), Some(why)) => Err(why),
            // A stream given up part way through measuring it, no longer
            // wanted (once set, the flag stays).
            (Err(TooLarge), None) if (self.halt.unwanted)() => {
                Err(Unwalked::Unwanted)
            }
            (Err(TooLarge), None) if !self.over => Err(Unwalked::Large),
            _ => {
                tally.keep(Part::Fixed, self.streams_kept);
                tally.pass(Part::Fixed, self.streams_peak);
                Ok((tally, self.work))
            }
        }
    }

    fn new_canvas(&mut self, (width, height): (u32, u32)) -> Canvas {
        self.canvases += 1;
        Canvas {
            id: self.canvases,
            pixels: u64::from(width) * u64::from(height),
            height: f64::from(height),
            masks: HashSet::new(),
        }
    }

    /// `units` more work, whatever the drawing's size: past the budget, past
    /// the time, or no longer wanted, the walk stops.
    fn spend(&mut self, units: u64) -> Result<(), TooLarge> {
        self.work.fixed = self.work.fixed.saturating_add(units);
        if self.work.fixed > WORK_BUDGET {
            return self.stop(Unwalked::Slow);
        }
        if self.work.fixed >= self.next_look {
            self.next_look = self.work.fixed.saturating_add(LOOK_EVERY);
            if (self.halt.unwanted)() {
                return self.stop(Unwalked::Unwanted);
            }
            if Instant::now() >= self.halt.until {
                return self.stop(Unwalked::Late);
            }
        }
        Ok(())
    }

    /// `units` more work that grows with the drawing's area: weighed against
    /// the budget at each size the page is asked for.
    fn spend_scaled(&mut self, units: u64) {
        self.work.scaled = self.work.scaled.saturating_add(units);
    }

    /// Work walked once and done by hayro again: counted again.
    fn spend_again(&mut self, work: Work) -> Result<(), TooLarge> {
        self.spend_scaled(work.scaled);
        self.spend(work.fixed)
    }

    fn stop(&mut self, why: Unwalked) -> Result<(), TooLarge> {
        self.stopped.get_or_insert(why);
        Err(TooLarge)
    }

    /// Measures `stream` once: what it decodes to, and the work of decoding
    /// it.
    fn measure(&mut self, stream: &Stream<'_>) -> Result<Measure, TooLarge> {
        let id = stream.obj_id();
        if let Some(&measure) = self.measures.get(&id) {
            return Ok(measure);
        }
        let decoded =
            streams::decoded(stream, STREAM_CAP, self.halt.unwanted)?;
        let measure = Measure {
            len: decoded.len,
            peak: decoded.peak,
        };
        self.measures.insert(id, measure);
        self.spend(measure.len / BYTES_PER_WORK)?;
        Ok(measure)
    }

    /// The work of decoding a stream of `measure` once more, as hayro does
    /// each time it draws a form.
    fn decoded_again(&mut self, measure: Measure) -> Result<(), TooLarge> {
        self.spend(1 + measure.len / BYTES_PER_WORK)
    }

    /// A stream hayro reads once for the page and keeps while it draws it.
    fn keep_stream(
        &mut self,
        stream: &Stream<'_>,
        kept: Kept,
    ) -> Result<(), TooLarge> {
        if !self.kept.insert(stream.obj_id()) {
            return Ok(());
        }
        let measure = self.measure(stream)?;
        self.streams_kept =
            self.streams_kept.saturating_add(kept.bytes(measure.len));
        self.streams_peak = self.streams_peak.max(measure.peak);
        if self.streams_kept > pictures::MAX_PICTURE_BYTES {
            self.over = true;
            return Err(TooLarge);
        }
        Ok(())
    }

    fn drawn(
        &mut self,
        page: &Page<'a>,
        base: Affine,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        let mut canvas = self.new_canvas(self.drawing);
        self.page_canvas = canvas.id;
        // The page's content, read and kept by hayro for as long as the parse
        // lives: its streams measured one at a time.
        let mut length = 0u64;
        let mut peak = 0;
        let mut add = |walk: &mut Walk<'a, 'h>, stream: &Stream<'a>| {
            let measured = walk.measure(stream)?;
            length = length.saturating_add(measured.len + 1);
            peak = peak.max(measured.peak);
            if length > STREAM_CAP {
                return Err(TooLarge);
            }
            Ok(())
        };
        match page.raw().get::<Object<'_>>(b"Contents") {
            Some(Object::Stream(stream)) => add(self, &stream)?,
            Some(Object::Array(array)) => {
                for stream in array.iter::<Stream<'_>>() {
                    add(self, &stream)?;
                }
            }
            _ => {}
        }
        tally.keep(Part::Fixed, length);
        tally
            .pass(Part::Fixed, peak.saturating_add(length * streams::GROWTH));
        let data = page.page_stream().unwrap_or_default();
        self.content(data, page.resources(), base, 0, &mut canvas, tally)?;
        if self.drawing() {
            self.annotations(page, base, &mut canvas, tally)?;
        }
        Ok(())
    }

    /// The annotations hayro draws: each one not hidden, by its normal
    /// appearance, mapped onto its rectangle.
    fn annotations(
        &mut self,
        page: &Page<'a>,
        base: Affine,
        canvas: &mut Canvas,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        let Some(annots) = page.raw().get::<Array<'_>>(b"Annots") else {
            return Ok(());
        };
        for annot in annots.iter::<Dict<'_>>() {
            self.spend(1)?;
            if annot.get::<u32>(F).unwrap_or(0) & 2 != 0 {
                continue;
            }
            let Some(appearance) = appearance(&annot) else {
                continue;
            };
            let (Some(rect), Some(bbox)) = (
                annot.get::<Rect>(RECT),
                appearance.dict().get::<[f64; 4]>(BBOX),
            ) else {
                continue;
            };
            let matrix = form_matrix(appearance.dict());
            let corners = [
                Point::new(bbox[0], bbox[1]),
                Point::new(bbox[2], bbox[1]),
                Point::new(bbox[0], bbox[3]),
                Point::new(bbox[2], bbox[3]),
            ]
            .map(|p| matrix * p);
            let (x0, x1) =
                corners.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
                    (lo.min(p.x), hi.max(p.x))
                });
            let (y0, y1) =
                corners.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| {
                    (lo.min(p.y), hi.max(p.y))
                });
            // An appearance of no size draws nothing.
            if !(x1 > x0 && y1 > y0) {
                continue;
            }
            let fitted = Affine::new([
                (rect.x1 - rect.x0) / (x1 - x0),
                0.0,
                0.0,
                (rect.y1 - rect.y0) / (y1 - y0),
                rect.x0 - x0,
                rect.y0 - y0,
            ]);
            // Drawn over the page, it shows.
            self.scanning.never();
            self.form(
                &appearance,
                page.resources(),
                base * fitted,
                0,
                canvas,
                tally,
            )?;
        }
        Ok(())
    }

    /// Counts the content `data` drawn with `resources` from `ctm`, `depth`
    /// deep in forms, patterns, masks and glyphs.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn content(
        &mut self,
        data: &[u8],
        resources: &Resources<'a>,
        ctm: Affine,
        depth: usize,
        canvas: &mut Canvas,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        // Patterns are placed from the transform their content stream started
        // with.
        let root = ctm;
        let mut state = State {
            ctm,
            fill: Paint::Plain,
            stroke: Paint::Plain,
            font: None,
            size: 1.0,
            text: Affine::IDENTITY,
            stretch: 1.0,
            render: 0,
            through: std::mem::take(&mut self.entering),
        };
        let mut saved: Vec<State<'a>> = Vec::new();
        let mut path = PathSoFar::on(canvas);
        let mut clip = false;
        let mut ops = UntypedIter::new(data);
        while let Some(op) = ops.next() {
            self.spend(1)?;
            match &**op.operator {
                b"q" => saved.push(state.clone()),
                b"Q" => {
                    if let Some(before) = saved.pop() {
                        state = before;
                    }
                }
                b"cm" => {
                    if let Some(m) = numbers::<6>(&op) {
                        state.ctm *= Affine::new(m);
                    }
                }
                b"m" => {
                    if let Some([x, y]) = numbers::<2>(&op) {
                        path.move_to(state.ctm, Point::new(x, y));
                    }
                }
                b"l" => {
                    if let Some([x, y]) = numbers::<2>(&op) {
                        path.edge(state.ctm, &[Point::new(x, y)]);
                    }
                }
                b"c" => {
                    if let Some([a, b, c, d, e, f]) = numbers::<6>(&op) {
                        let points = [
                            Point::new(a, b),
                            Point::new(c, d),
                            Point::new(e, f),
                        ];
                        path.edge(state.ctm, &points);
                    }
                }
                b"v" | b"y" => {
                    if let Some([a, b, c, d]) = numbers::<4>(&op) {
                        path.edge(
                            state.ctm,
                            &[Point::new(a, b), Point::new(c, d)],
                        );
                    }
                }
                b"re" => {
                    if let Some([x, y, w, h]) = numbers::<4>(&op) {
                        path.move_to(state.ctm, Point::new(x, y));
                        path.edge(state.ctm, &[Point::new(x + w, y)]);
                        path.edge(state.ctm, &[Point::new(x + w, y + h)]);
                        path.edge(state.ctm, &[Point::new(x, y + h)]);
                        path.edge(state.ctm, &[Point::new(x, y)]);
                    }
                }
                b"h" => {
                    if let Some(start) = path.start {
                        path.edge(state.ctm, &[start]);
                    }
                }
                b"W" | b"W*" => clip = true,
                b"n" | b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*"
                | b"b" | b"b*" => {
                    if self.drawing() {
                        let operator = &**op.operator;
                        let fill = matches!(
                            operator,
                            b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*"
                        );
                        let stroke = matches!(
                            operator,
                            b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*"
                        );
                        // A path drawn, as a fill, a stroke (an outline
                        // either side) and a clip.
                        let layers = u64::from(fill)
                            + 2 * u64::from(stroke)
                            + u64::from(clip);
                        if layers > 0 {
                            let rows = path.rows.saturating_mul(layers);
                            tally.keep(
                                Part::Scaled,
                                rows.saturating_mul(STRIP_BYTES),
                            );
                            tally.keep(Part::Fixed, PAINT_BYTES * layers);
                        }
                        // Where a stroke lands depends on its width, which
                        // isn't followed.
                        if stroke {
                            self.shows_anywhere(canvas);
                        } else if fill {
                            self.shows_within(canvas, &path)?;
                        }
                        let covered = path.box_pixels(canvas.pixels);
                        if fill {
                            self.paint_with(
                                &state.fill,
                                root,
                                covered,
                                depth,
                                tally,
                            )?;
                        }
                        if stroke {
                            self.paint_with(
                                &state.stroke,
                                root,
                                covered,
                                depth,
                                tally,
                            )?;
                        }
                    }
                    path.reset();
                    clip = false;
                }
                b"sc" | b"g" | b"rg" | b"k" => state.fill = Paint::Plain,
                b"SC" | b"G" | b"RG" | b"K" => state.stroke = Paint::Plain,
                b"cs" | b"CS" => {
                    if let Some(name) = last_name(&op) {
                        self.named_space(&name, resources)?;
                    }
                    if &**op.operator == b"cs" {
                        state.fill = Paint::Plain;
                    } else {
                        state.stroke = Paint::Plain;
                    }
                }
                b"scn" | b"SCN" => {
                    let paint = match last_name(&op) {
                        Some(name) => {
                            match self.lookup(
                                Kind::Pattern,
                                &resources.patterns,
                                &name,
                            )? {
                                Named::Tiling(stream) => {
                                    Paint::Tiling(stream)
                                }
                                Named::Shading { texture: true } => {
                                    Paint::Texture
                                }
                                _ => Paint::Plain,
                            }
                        }
                        None => Paint::Plain,
                    };
                    if &**op.operator == b"scn" {
                        state.fill = paint;
                    } else {
                        state.stroke = paint;
                    }
                }
                b"sh" => {
                    if let Some(name) = last_name(&op)
                        && let Named::Shading { texture: true } = self
                            .lookup(
                                Kind::Shading,
                                &resources.shadings,
                                &name,
                            )?
                        && self.drawing()
                    {
                        tally.keep(
                            Part::Scaled,
                            canvas.pixels.saturating_mul(TEXTURE_PER_PIXEL),
                        );
                        self.spend_scaled(canvas.pixels / PIXELS_PER_WORK);
                    }
                    if self.drawing() {
                        self.shows_anywhere(canvas);
                        tally.keep(Part::Fixed, PAINT_BYTES);
                    }
                }
                b"gs" => {
                    if let Some(name) = last_name(&op)
                        && let Named::State {
                            mask,
                            font,
                            through,
                        } = self.lookup(
                            Kind::State,
                            &resources.ext_g_states,
                            &name,
                        )?
                    {
                        state.through.set(through);
                        // A font it sets is set as `Tf` sets one.
                        if let Some((font, size)) = font {
                            state.font = font;
                            state.size = size;
                        }
                        if let Some(mask) = mask {
                            self.soft_mask(
                                &mask, root, resources, depth, canvas, tally,
                            )?;
                        }
                    }
                }
                b"Do" => {
                    if let Some(name) = last_name(&op) {
                        match self.lookup(
                            Kind::XObject,
                            &resources.x_objects,
                            &name,
                        )? {
                            Named::Picture(stream) => {
                                self.picture_space(stream.dict(), resources)?;
                                if self.drawing()
                                    && let Some(coded) =
                                        self.picture(&stream, resources)?
                                {
                                    let dict = stream.dict();
                                    let kind = (
                                        pictures::is_stencil(dict),
                                        masked(dict),
                                    );
                                    self.painted(
                                        &coded, &state, kind, canvas, tally,
                                    )?;
                                }
                            }
                            Named::Form(stream) => {
                                self.entering = state.through;
                                self.form(
                                    &stream, resources, state.ctm, depth,
                                    canvas, tally,
                                )?;
                            }
                            _ => {}
                        }
                    }
                }
                b"BI" => {
                    if let Some(Object::Stream(inline)) = op.operands().last()
                    {
                        self.picture_space(inline.dict(), resources)?;
                        if self.drawing()
                            && let Some(coded) = pictures::coded(
                                inline,
                                resources,
                                false,
                                self.halt.unwanted,
                            )?
                        {
                            let dict = inline.dict();
                            let kind =
                                (pictures::is_stencil(dict), masked(dict));
                            self.painted(
                                &coded, &state, kind, canvas, tally,
                            )?;
                        }
                    }
                }
                b"BT" => state.text = Affine::IDENTITY,
                b"Tm" => {
                    if let Some(m) = numbers::<6>(&op) {
                        state.text = Affine::new(m);
                    }
                }
                b"Tz" => {
                    if let Some([stretch]) = numbers::<1>(&op) {
                        state.stretch = stretch / 100.0;
                    }
                }
                b"Tr" => {
                    if let Some([render]) = numbers::<1>(&op) {
                        state.render = render.clamp(0.0, 255.0) as u8;
                    }
                }
                b"Tf" => {
                    let size = op.operands().last().and_then(number);
                    if let Some(size) = size {
                        state.size = size;
                    }
                    state.font = None;
                    if let Some(name) = op.operands().find_map(|o| match o {
                        Object::Name(name) => Some(name.to_vec()),
                        _ => None,
                    }) && let Named::Type3(font) =
                        self.lookup(Kind::Font, &resources.fonts, &name)?
                    {
                        state.font = Some(font);
                    }
                }
                b"Tj" | b"'" | b"\"" | b"TJ" => {
                    let mut codes = Vec::new();
                    for operand in op.operands() {
                        match operand {
                            Object::String(text) => {
                                codes.extend_from_slice(text)
                            }
                            Object::Array(parts) => {
                                for part in parts.iter::<Object<'_>>() {
                                    if let Object::String(text) = part {
                                        codes.extend_from_slice(&text);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    self.text(
                        &codes, &state, resources, root, depth, canvas, tally,
                    )?;
                }
                _ => {}
            }
            if tally.total() > pictures::MAX_PICTURE_BYTES {
                self.over = true;
                return Err(TooLarge);
            }
        }
        Ok(())
    }

    /// Counts the picture `coded` painted with `state`, a stencil mask or
    /// not, with a mask of its own or not: decoded again each time.
    fn painted(
        &mut self,
        coded: &Coded<'_>,
        state: &State<'a>,
        (stencil, masked): (bool, bool),
        canvas: &Canvas,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        self.spend(coded.pixels() / PIXELS_PER_WORK)?;
        if self.on_page(canvas) {
            let opaque = !(stencil || masked || state.through.any());
            let rows = self.scanning.picture(coded.size, state.ctm, opaque);
            self.spend(rows / SCAN_ROWS_PER_WORK)?;
        }
        let painted = coded.painted(state.ctm);
        tally.pass(Part::Fixed, painted.passing);
        tally.keep(Part::Scaled, painted.held);
        // Its box's two sides, down the canvas.
        let [_, _, c, d, _, _] = state.ctm.as_coeffs();
        tally.keep(
            Part::Scaled,
            rows_within(0.0, c.hypot(d), canvas.height) * 2 * STRIP_BYTES,
        );
        tally.keep(Part::Fixed, PAINT_BYTES);
        if stencil && !matches!(state.fill, Paint::Plain) {
            let pixels = canvas.pixels;
            tally.pass(
                Part::Scaled,
                pixels.saturating_mul(
                    pictures::PATTERNED_STENCIL_PASSING_PER_PIXEL,
                ),
            );
            tally.keep(
                Part::Scaled,
                pixels.saturating_mul(
                    pictures::PATTERNED_STENCIL_HELD_PER_PIXEL,
                ),
            );
        }
        Ok(())
    }

    /// What decoding the picture `stream` takes: once a picture.
    fn picture(
        &mut self,
        stream: &Stream<'a>,
        resources: &Resources<'a>,
    ) -> Result<Option<Rc<Coded<'a>>>, TooLarge> {
        let id = stream.obj_id();
        if let Some(known) = self.pictures.get(&id) {
            return Ok(known.clone());
        }
        let coded =
            pictures::coded(stream, resources, false, self.halt.unwanted)?
                .map(Rc::new);
        self.pictures.insert(id, coded.clone());
        Ok(coded)
    }

    /// The colour space of a picture (an image or an inline one), which hayro
    /// reads as it meets the picture, drawn or not.
    fn picture_space(
        &mut self,
        dict: &Dict<'_>,
        resources: &Resources<'a>,
    ) -> Result<(), TooLarge> {
        match dict
            .get::<Object<'_>>(CS)
            .or_else(|| dict.get::<Object<'_>>(COLORSPACE))
        {
            Some(Object::Name(name)) => self.named_space(&name, resources),
            Some(space) => self.space(&space, 0),
            None => Ok(()),
        }
    }

    /// The colour space `name`: a device's, or one the resources name.
    fn named_space(
        &mut self,
        name: &[u8],
        resources: &Resources<'a>,
    ) -> Result<(), TooLarge> {
        if matches!(
            name,
            b"DeviceGray"
                | b"DeviceRGB"
                | b"DeviceCMYK"
                | b"G"
                | b"RGB"
                | b"CMYK"
                | b"Pattern"
        ) {
            return Ok(());
        }
        self.lookup(Kind::Space, &resources.color_spaces, name)
            .map(|_| ())
    }

    /// Measures the streams of the colour space `space`, `depth` deep in
    /// others, as hayro reads them: an ICC profile, an indexed table, a tint
    /// function, and the spaces they lean on.
    fn space(
        &mut self,
        space: &Object<'_>,
        depth: usize,
    ) -> Result<(), TooLarge> {
        let Object::Array(array) = space else {
            return Ok(());
        };
        if depth >= MAX_SPACE_DEPTH {
            return Err(TooLarge);
        }
        self.spend(1)?;
        let mut items = array.iter::<Object<'_>>();
        let Some(Object::Name(family)) = items.next() else {
            return Ok(());
        };
        let items: Vec<Object<'_>> = items.take(4).collect();
        match &*family {
            b"ICCBased" => {
                if let Some(Object::Stream(profile)) = items.first() {
                    self.keep_stream(profile, Kept::Profile)?;
                    if let Some(alternate) =
                        profile.dict().get::<Object<'_>>(ALTERNATE)
                    {
                        self.space(&alternate, depth + 1)?;
                    }
                }
            }
            b"Indexed" | b"I" => {
                if let Some(base) = items.first() {
                    self.space(base, depth + 1)?;
                }
                if let Some(Object::Stream(table)) = items.get(2) {
                    self.keep_stream(table, Kept::Table)?;
                }
            }
            b"Separation" | b"DeviceN" => {
                if let Some(alternate) = items.get(1) {
                    self.space(alternate, depth + 1)?;
                }
                if let Some(tint) = items.get(2) {
                    self.function(tint, depth + 1)?;
                }
            }
            b"Pattern" => {
                if let Some(base) = items.first() {
                    self.space(base, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Measures the function `function` (or each of an array of them),
    /// `depth` deep: a sampled function's samples, a PostScript function's
    /// program, a stitching function's parts.
    fn function(
        &mut self,
        function: &Object<'_>,
        depth: usize,
    ) -> Result<(), TooLarge> {
        if depth >= MAX_SPACE_DEPTH {
            return Err(TooLarge);
        }
        self.spend(1)?;
        match function {
            Object::Stream(stream) => {
                let dict = stream.dict();
                let kept = match dict.get::<u8>(FUNCTION_TYPE) {
                    Some(0) => Kept::Samples {
                        bits: u64::from(
                            dict.get::<u8>(BITS_PER_SAMPLE).unwrap_or(8),
                        ),
                    },
                    _ => Kept::Program,
                };
                self.keep_stream(stream, kept)
            }
            Object::Dict(dict) => {
                if let Some(parts) = dict.get::<Array<'_>>(FUNCTIONS) {
                    for part in parts.iter::<Object<'_>>() {
                        self.function(&part, depth + 1)?;
                    }
                }
                Ok(())
            }
            Object::Array(parts) => {
                for part in parts.iter::<Object<'_>>() {
                    self.function(&part, depth + 1)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Counts the form `stream` drawn from `ctm`: its stream measured, then
    /// held while its content is drawn on the same canvas. Walked once for a
    /// transform and a canvas, and counted again, as hayro draws it again,
    /// each time it is drawn there.
    #[allow(clippy::too_many_arguments)]
    fn form(
        &mut self,
        stream: &Stream<'a>,
        resources: &Resources<'a>,
        ctm: Affine,
        depth: usize,
        canvas: &mut Canvas,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        let through = std::mem::take(&mut self.entering);
        if self.drawing() && depth == MAX_DEPTH {
            return Err(TooLarge);
        }
        if depth >= HAYRO_DEPTH {
            // hayro reads no deeper.
            return Ok(());
        }
        let measure = self.measure(stream)?;
        self.decoded_again(measure)?;
        let key = (
            stream.obj_id(),
            ctm.as_coeffs().map(f64::to_bits),
            canvas.id,
            self.hidden > 0,
            through.any(),
        );
        let walked = match self.forms.get(&key) {
            Some(&walked) => {
                self.spend_again(walked.work)?;
                // What it showed shows again, over what was painted since.
                if walked.shows {
                    self.shows_anywhere(canvas);
                }
                walked
            }
            None => {
                let Ok(data) = stream.decoded() else {
                    return Ok(());
                };
                let dict = stream.dict();
                let own = dict.get::<Dict<'_>>(RESOURCES).map(Resources::new);
                let started = self.work;
                let marks = self.scanning.marks();
                let mut inner = Tally::default();
                inner.pass(Part::Fixed, measure.peak);
                let held = inner.hold(measure.len);
                self.entering = through;
                self.content(
                    &data,
                    own.as_ref().unwrap_or(resources),
                    ctm * form_matrix(dict),
                    depth + 1,
                    canvas,
                    &mut inner,
                )?;
                inner.release(held);
                if self.drawing() {
                    // Its box clips what it draws.
                    inner.keep(Part::Fixed, PAINT_BYTES);
                }
                let walked = Walked {
                    tally: inner,
                    work: self.work - started,
                    shows: self.scanning.marks() != marks,
                };
                self.forms.insert(key, walked);
                walked
            }
        };
        tally.absorb(&walked.tally);
        if tally.total() > pictures::MAX_PICTURE_BYTES {
            self.over = true;
            return Err(TooLarge);
        }
        Ok(())
    }

    /// Counts a painted path's paint: a pattern's tile drawn for it, or a
    /// shading drawn as a picture over its box.
    fn paint_with(
        &mut self,
        paint: &Paint<'a>,
        root: Affine,
        covered: u64,
        depth: usize,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        match paint {
            Paint::Plain => Ok(()),
            Paint::Texture => {
                tally.keep(
                    Part::Scaled,
                    covered.saturating_mul(TEXTURE_PER_PIXEL),
                );
                self.spend_scaled(covered / PIXELS_PER_WORK);
                Ok(())
            }
            Paint::Tiling(pattern) => self.tile(pattern, root, depth, tally),
        }
    }

    /// Counts the tile of `pattern` drawn once more: hayro draws its content
    /// into a tile, sized by the pattern's step on the drawing (its matrix
    /// after `root`), no larger than 3000 times its step over its box, for
    /// every path painted with it.
    fn tile(
        &mut self,
        pattern: &Stream<'a>,
        root: Affine,
        depth: usize,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        if depth == MAX_DEPTH {
            return Err(TooLarge);
        }
        let dict = pattern.dict();
        let (Some(bbox), Some(x_step), Some(y_step)) = (
            dict.get::<Rect>(BBOX),
            dict.get::<f32>(X_STEP),
            dict.get::<f32>(Y_STEP),
        ) else {
            return Ok(());
        };
        let (width, height) = (bbox.width() as f32, bbox.height() as f32);
        if x_step.abs() < 1e-6 || y_step.abs() < 1e-6 || width * height == 0.0
        {
            return Ok(());
        }
        let [a, b, c, d, _, _] = (root * form_matrix(dict)).as_coeffs();
        let scale = |advance: f64, side: f32| {
            (advance as f32).max(1.0 / side).min(MAX_TILE_SCALE / side)
        };
        let (xs, ys) = (scale(a.hypot(b), width), scale(c.hypot(d), height));
        // As hayro rounds them: to 16 bits, at most.
        let tile_size = (
            u32::from((xs * x_step).abs().round() as u16),
            u32::from((ys * y_step).abs().round() as u16),
        );
        let pixels = u64::from(tile_size.0) * u64::from(tile_size.1);
        // Its drawing is the same for every path painted with it at this
        // size: walked once, and drawn by hayro again each time.
        let key = (pattern.obj_id(), xs.to_bits(), ys.to_bits());
        // A tile larger than a page may hold is refused before its content is
        // walked.
        let held = pixels
            .saturating_mul(TILE_DRAWING_PER_PIXEL + TILE_KEPT_PER_PIXEL);
        if held > pictures::MAX_PICTURE_BYTES {
            tally.pass(Part::Scaled, held);
            self.over = true;
            return Err(TooLarge);
        }
        let drawing = match self.tiles.get(&key) {
            Some(&(drawing, work)) => {
                self.spend_again(work)?;
                drawing
            }
            None => {
                let measured = self.measure(pattern)?;
                let Ok(data) = pattern.decoded() else {
                    return Ok(());
                };
                let started = self.work;
                self.spend_scaled(pixels / PIXELS_PER_WORK);
                let own = Resources::new(
                    dict.get::<Dict<'_>>(RESOURCES).unwrap_or_default(),
                );
                let mut inside = Tally::default();
                let mut tile = self.new_canvas(tile_size);
                let placed =
                    Affine::scale_non_uniform(f64::from(xs), f64::from(ys))
                        * Affine::translate((-bbox.x0, -bbox.y0));
                self.content(
                    &data,
                    &own,
                    placed,
                    depth + 1,
                    &mut tile,
                    &mut inside,
                )?;
                let drawing = inside
                    .total()
                    .saturating_add(measured.peak)
                    .saturating_add(
                        pixels.saturating_mul(TILE_DRAWING_PER_PIXEL),
                    );
                self.tiles.insert(key, (drawing, self.work - started));
                drawing
            }
        };
        tally.pass(Part::Scaled, drawing);
        tally.keep(Part::Scaled, pixels.saturating_mul(TILE_KEPT_PER_PIXEL));
        Ok(())
    }

    /// Counts the soft mask `mask` set by content placed from `root`: drawn
    /// once on its canvas, at the canvas's size, and kept. Reading text, its
    /// group is decoded (hayro reads it as the mask is set) but not drawn.
    fn soft_mask(
        &mut self,
        mask: &Dict<'a>,
        root: Affine,
        resources: &Resources<'a>,
        depth: usize,
        canvas: &mut Canvas,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        if let Some(transfer) = mask.get::<Object<'_>>(TR) {
            self.function(&transfer, 0)?;
        }
        let group = mask.get::<Stream<'_>>(G);
        if let Some(space) = group
            .as_ref()
            .and_then(|group| group.dict().get::<Dict<'_>>(GROUP))
            .and_then(|attributes| attributes.get::<Object<'_>>(CS))
        {
            self.space(&space, 0)?;
        }
        if !self.drawing() {
            if let Some(group) = &group {
                let measure = self.measure(group)?;
                self.decoded_again(measure)?;
                tally.pass(
                    Part::Fixed,
                    measure.peak.saturating_add(measure.len),
                );
            }
            return Ok(());
        }
        let key = (
            mask.data().as_ptr() as usize,
            root.as_coeffs().map(f64::to_bits),
        );
        if !canvas.masks.insert(key) {
            return Ok(());
        }
        if depth == MAX_DEPTH {
            return Err(TooLarge);
        }
        let pixels = canvas.pixels;
        self.spend_scaled(pixels / PIXELS_PER_WORK);
        let mut inside = Tally::default();
        let mut drawn_on = self.new_canvas((1, 1));
        drawn_on.pixels = pixels;
        drawn_on.height = canvas.height;
        if let Some(group) = group {
            self.form(
                &group,
                resources,
                root,
                depth + 1,
                &mut drawn_on,
                &mut inside,
            )?;
        }
        tally.pass(
            Part::Scaled,
            inside.total().saturating_add(
                pixels.saturating_mul(MASK_DRAWING_PER_PIXEL),
            ),
        );
        tally.keep(Part::Scaled, pixels.saturating_mul(MASK_KEPT_PER_PIXEL));
        Ok(())
    }

    /// Counts the glyphs of `codes` shown with `state`: a path each, and for
    /// a Type 3 font, what its glyph's content draws (drawn, each glyph
    /// shown; reading text, where a glyph ends is found once a glyph and
    /// size).
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        codes: &[u8],
        state: &State<'a>,
        resources: &Resources<'a>,
        root: Affine,
        depth: usize,
        canvas: &mut Canvas,
        tally: &mut Tally,
    ) -> Result<(), TooLarge> {
        if codes.is_empty() {
            return Ok(());
        }
        let glyphs = codes.len() as u64;
        self.spend(glyphs)?;
        // Render modes 3 and 7 paint nothing; where the rest lands isn't
        // followed.
        if !matches!(state.render, 3 | 7) {
            self.shows_anywhere(canvas);
        }
        let text = state.ctm
            * state.text
            * Affine::scale_non_uniform(
                state.size * state.stretch,
                state.size,
            );
        if self.drawing() {
            let [_, _, c, d, _, _] = text.as_coeffs();
            let rows = rows_within(0.0, c.hypot(d), canvas.height);
            tally.keep(
                Part::Scaled,
                glyphs.saturating_mul(
                    rows.saturating_mul(GLYPH_EDGES * STRIP_BYTES),
                ),
            );
            tally.keep(Part::Fixed, glyphs.saturating_mul(PAINT_BYTES));
            // A paint of the run: a pattern's tile, a shading's picture.
            let covered = rows.saturating_mul(rows) * glyphs * 16;
            self.paint_with(
                &state.fill,
                root,
                covered.min(canvas.pixels),
                depth,
                tally,
            )?;
        }
        let Some(font) = &state.font else {
            return Ok(());
        };
        if self.drawing() && depth == MAX_DEPTH {
            return Err(TooLarge);
        }
        if depth >= HAYRO_DEPTH {
            return Ok(());
        }
        let glyph_ctm = text * font.matrix;
        let font_key = font.dict.data().as_ptr() as usize;
        let [a, b, c, d, _, _] = glyph_ctm.as_coeffs();
        let sized = [a, b, c, d].map(f64::to_bits);
        for &code in codes {
            let key = (font_key, code, sized);
            let walked = match self.glyphs.get(&key) {
                Some(&walked) => {
                    if self.drawing() {
                        self.spend_again(walked.work)?;
                    }
                    walked
                }
                None => {
                    let started = self.work;
                    let mut drawn = Tally::default();
                    let names: Vec<Vec<u8>> = match font.names.get(&code) {
                        Some(name) => vec![name.clone()],
                        // A code its differences don't name: as costly as its
                        // costliest glyph.
                        None => {
                            font.procs.keys().map(|n| n.to_vec()).collect()
                        }
                    };
                    let own = font
                        .dict
                        .get::<Dict<'_>>(RESOURCES)
                        .map(Resources::new);
                    for name in names {
                        self.spend(1)?;
                        let Some(proc) = font.procs.get::<Stream<'_>>(&*name)
                        else {
                            continue;
                        };
                        let measured = self.measure(&proc)?;
                        let Ok(data) = proc.decoded() else {
                            continue;
                        };
                        let mut one = Tally::default();
                        one.pass(Part::Fixed, measured.peak);
                        self.hidden += 1;
                        let walked = self.content(
                            &data,
                            own.as_ref().unwrap_or(resources),
                            glyph_ctm,
                            depth + 1,
                            canvas,
                            &mut one,
                        );
                        self.hidden -= 1;
                        walked?;
                        drawn = drawn.costlier(one);
                    }
                    let walked = Walked {
                        tally: drawn,
                        work: self.work - started,
                        shows: false,
                    };
                    self.glyphs.insert(key, walked);
                    walked
                }
            };
            tally.absorb(&walked.tally);
            if tally.total() > pictures::MAX_PICTURE_BYTES {
                self.over = true;
                return Err(TooLarge);
            }
        }
        Ok(())
    }

    /// What `name` names in the resource dictionary `dict` of `kind`, looked
    /// up once.
    fn lookup(
        &mut self,
        kind: Kind,
        dict: &Dict<'a>,
        name: &[u8],
    ) -> Result<Named<'a>, TooLarge> {
        let key = (dict.data().as_ptr() as usize, kind, name.to_vec());
        if let Some(named) = self.named.get(&key) {
            return Ok(named.clone());
        }
        self.lookups += 1;
        if self.lookups > MAX_LOOKUPS {
            return Err(TooLarge);
        }
        self.spend(1)?;
        let named = match kind {
            Kind::XObject => match dict.get::<Stream<'_>>(name) {
                Some(stream) => {
                    match stream.dict().get::<Name<'_>>(SUBTYPE).as_deref() {
                        Some(b"Image") => Named::Picture(stream),
                        Some(b"Form") => Named::Form(stream),
                        _ => Named::Nothing,
                    }
                }
                None => Named::Nothing,
            },
            Kind::Pattern => match dict.get::<Object<'_>>(name) {
                Some(Object::Stream(stream))
                    if stream.dict().get::<u8>(PATTERN_TYPE).unwrap_or(1)
                        == 1 =>
                {
                    Named::Tiling(stream)
                }
                Some(Object::Dict(pattern)) => {
                    match pattern.get::<Object<'_>>(SHADING) {
                        Some(shading) => self.shading(&shading)?,
                        None => Named::Nothing,
                    }
                }
                _ => Named::Nothing,
            },
            Kind::Shading => match dict.get::<Object<'_>>(name) {
                Some(shading) => self.shading(&shading)?,
                None => Named::Nothing,
            },
            Kind::State => match dict.get::<Dict<'_>>(name) {
                Some(state) => {
                    if let Some(transfer) = state
                        .get::<Object<'_>>(TR2)
                        .or_else(|| state.get::<Object<'_>>(TR))
                    {
                        self.function(&transfer, 0)?;
                    }
                    // `[font size]`, as hayro reads it.
                    let font = match state.get::<Array<'_>>(FONT) {
                        Some(set) => {
                            let mut parts = set.iter::<Object<'_>>();
                            match (
                                parts.next(),
                                parts.next().as_ref().and_then(number),
                            ) {
                                (Some(Object::Dict(font)), Some(size)) => {
                                    let named = self.font(&font)?;
                                    let type3 = match named {
                                        Named::Type3(font) => Some(font),
                                        _ => None,
                                    };
                                    Some((type3, size))
                                }
                                _ => None,
                            }
                        }
                        None => None,
                    };
                    Named::State {
                        mask: state.get::<Dict<'_>>(SMASK),
                        font,
                        through: Through {
                            alpha: state
                                .get::<f32>(b"ca")
                                .map(|alpha| alpha < 1.0),
                            blend: state
                                .get::<Object<'_>>(b"BM")
                                .map(|blend| blends(&blend)),
                            mask: state
                                .get::<Object<'_>>(SMASK)
                                .map(|mask| !matches!(mask, Object::Name(_))),
                        },
                    }
                }
                None => Named::Nothing,
            },
            Kind::Font => match dict.get::<Dict<'_>>(name) {
                Some(font) => self.font(&font)?,
                None => Named::Nothing,
            },
            Kind::Space => {
                if let Some(space) = dict.get::<Object<'_>>(name) {
                    self.space(&space, 0)?;
                }
                Named::Space
            }
        };
        self.named.insert(key, named.clone());
        Ok(named)
    }

    /// A shading: its data measured when it is a stream, its function and
    /// colour space; drawn as a picture unless it is a plain gradient (axial
    /// or radial).
    fn shading(
        &mut self,
        shading: &Object<'a>,
    ) -> Result<Named<'a>, TooLarge> {
        let dict = match shading {
            Object::Stream(stream) => {
                self.measure(stream)?;
                stream.dict().clone()
            }
            Object::Dict(dict) => dict.clone(),
            _ => return Ok(Named::Nothing),
        };
        if let Some(function) = dict.get::<Object<'_>>(FUNCTION) {
            self.function(&function, 0)?;
        }
        if let Some(space) = dict.get::<Object<'_>>(COLORSPACE) {
            self.space(&space, 0)?;
        }
        Ok(Named::Shading {
            texture: !matches!(dict.get::<u8>(SHADING_TYPE), Some(2 | 3)),
        })
    }

    /// A font: a Type 3 font's glyphs, or another's program; and the maps it
    /// reads codes through. Each measured, and kept while the page is drawn.
    fn font(&mut self, font: &Dict<'a>) -> Result<Named<'a>, TooLarge> {
        if self.purpose == Purpose::Reading {
            let type3 =
                font.get::<Name<'_>>(SUBTYPE).as_deref() == Some(TYPE3);
            self.fonts.push((font.cache_key(), type3, font.clone()));
        }
        if let Some(map) = font.get::<Stream<'_>>(TO_UNICODE) {
            self.keep_stream(&map, Kept::CodeMap)?;
        }
        if let Some(map) = font.get::<Stream<'_>>(ENCODING) {
            self.keep_stream(&map, Kept::CodeMap)?;
        }
        if font.get::<Name<'_>>(SUBTYPE).as_deref() == Some(TYPE3) {
            let Some(procs) = font.get::<Dict<'_>>(CHAR_PROCS) else {
                return Ok(Named::Nothing);
            };
            let mut names = HashMap::new();
            if let Some(differences) = font
                .get::<Dict<'_>>(ENCODING)
                .and_then(|encoding| encoding.get::<Array<'_>>(DIFFERENCES))
            {
                let mut code = 0u32;
                for entry in differences.iter::<Object<'_>>() {
                    match entry {
                        Object::Number(n) => {
                            code = n.as_f64().clamp(0.0, 256.0) as u32
                        }
                        Object::Name(name) => {
                            if let Ok(byte) = u8::try_from(code) {
                                names.insert(byte, name.to_vec());
                            }
                            code += 1;
                        }
                        _ => {}
                    }
                }
            }
            let matrix = font
                .get::<[f64; 6]>(FONT_MATRIX)
                .map_or(Affine::scale(0.001), Affine::new);
            return Ok(Named::Type3(Rc::new(Type3 {
                dict: font.clone(),
                procs,
                names,
                matrix,
            })));
        }
        let descendant = font
            .get::<Array<'_>>(DESCENDANT_FONTS)
            .and_then(|fonts| fonts.iter::<Dict<'_>>().next());
        if let Some(map) = descendant.as_ref().and_then(|descendant| {
            descendant.get::<Stream<'_>>(CID_TO_GID_MAP)
        }) {
            self.keep_stream(&map, Kept::GlyphMap)?;
        }
        let descriptor = font.get::<Dict<'_>>(FONT_DESC).or_else(|| {
            descendant.and_then(|font| font.get::<Dict<'_>>(FONT_DESC))
        });
        if let Some(program) = descriptor.and_then(|descriptor| {
            descriptor
                .get::<Stream<'_>>(FONT_FILE)
                .or_else(|| descriptor.get::<Stream<'_>>(FONT_FILE2))
                .or_else(|| descriptor.get::<Stream<'_>>(FONT_FILE3))
        }) {
            self.keep_stream(&program, Kept::FontProgram)?;
        }
        Ok(Named::Font)
    }
}

/// An annotation's normal appearance, as hayro chooses it: the stream, or the
/// one for its state, else the one for `Off`.
fn appearance<'a>(annot: &Dict<'a>) -> Option<Stream<'a>> {
    match annot.get::<Dict<'_>>(AP)?.get::<Object<'_>>(N)? {
        Object::Stream(stream) => Some(stream),
        Object::Dict(states) => annot
            .get::<Name<'_>>(AS)
            .and_then(|state| states.get::<Stream<'_>>(&*state))
            .or_else(|| states.get::<Stream<'_>>(b"Off")),
        _ => None,
    }
}

/// Whether the blend mode `blend` lets what lies under the paint show: any
/// but `Normal` (`Compatible` is the same).
fn blends(blend: &Object<'_>) -> bool {
    !matches!(
        blend,
        Object::Name(name) if matches!(&**name, b"Normal" | b"Compatible")
    )
}

/// Whether a picture of `dict` has a mask of its own, whatever its kind: a
/// soft mask, a mask (a stencil or colours keyed out), or one in its data (a
/// JPEG 2000 picture's).
fn masked(dict: &Dict<'_>) -> bool {
    dict.contains_key(SMASK)
        || dict.contains_key(MASK)
        || dict
            .get::<u8>(b"SMaskInData")
            .is_some_and(|alpha| alpha != 0)
}

/// A form's (or pattern's) matrix.
fn form_matrix(dict: &Dict<'_>) -> Affine {
    dict.get::<[f64; 6]>(MATRIX)
        .map_or(Affine::IDENTITY, Affine::new)
}

fn number(object: &Object<'_>) -> Option<f64> {
    match object {
        Object::Number(n) => Some(n.as_f64()),
        _ => None,
    }
}

/// The operator's numbers, when it has exactly `N` of them.
fn numbers<const N: usize>(op: &Instruction<'_, '_>) -> Option<[f64; N]> {
    let mut found = [0.0; N];
    let mut count = 0;
    for operand in op.operands() {
        let value = number(operand)?;
        *found.get_mut(count)? = value;
        count += 1;
    }
    (count == N).then_some(found)
}

/// The operator's last operand, as a name.
fn last_name(op: &Instruction<'_, '_>) -> Option<Vec<u8>> {
    match op.operands().last()? {
        Object::Name(name) => Some(name.to_vec()),
        _ => None,
    }
}
