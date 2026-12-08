//! What drawing an SVG takes at a size, worked out once from its parsed
//! document: the work its shapes, layers and filters do, and the memory
//! resvg holds for its layers, filter results and pattern tiles while it
//! draws. Both follow the size drawn, so one walk of the document answers
//! for any size, with passes over flat lists that allocate nothing: cheap
//! enough to ask at every step of a zoom.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use resvg::tiny_skia::{NonZeroRect, Rect, Transform};
use resvg::usvg::{self, filter::Kind};

/// The work a drawing may take, in the units of [`Cost::work`], whatever
/// its size: about what the costliest kinds of drawing do in 4 seconds,
/// half the time a drawing is waited for. Measured on an Apple silicon
/// laptop with resvg optimised, a unit took at most about 4 ns (blurs
/// drawn as boxes over 16 megapixels; other kinds take less).
pub(super) const WORK_BUDGET: f64 = 1.0e9;

/// The work painting a shape does for each pixel of its box, clipped to what
/// it is drawn on, by paint, in the same units: a colour (measured 2.2 ns a
/// pixel half-transparent, far less opaque), a gradient (5.2 ns), a pattern
/// (7.6 ns), and a raster picture stretched over its box (40 ns).
const COLOUR: f64 = 0.5;
const GRADIENT: f64 = 1.5;
const PATTERN: f64 = 2.0;
const PICTURE: f64 = 10.0;
/// What a shape or a picture costs whatever its size: setting it up (1.4 to
/// 2.4 µs).
const SHAPE: f64 = 600.0;
/// Compositing a layer (a group drawn apart, an embedded picture's canvas)
/// onto what is under it, a pixel of the layer (9.7 ns with its fill).
const LAYER: f64 = 2.5;
/// Applying a clip path or a mask to a layer, a pixel of it, besides the
/// layer's own (12.4 and 13.3 ns with it).
const CLIP_OR_MASK_WORK: f64 = 1.0;

/// The most paints counted for one document: past it, a shape's set-up is
/// still counted, which alone passes the budget before then.
const MAX_PAINTS: usize = 1 << 21;

/// How many pictures and patterns may be drawn inside one another when
/// counting; a deeper nest counts as too costly to draw.
const MAX_EMBEDDING: u32 = 8;

/// The most buffers counted for one document: far more than a document of
/// a million elements makes, unless patterns or filters draw layered
/// content over and over. Past it, the document counts as too large to
/// draw at any size.
const MAX_BUFFERS: usize = 1 << 20;

/// The work a step of a filter does for each pixel of its region, by kind,
/// in units that take about as long whatever the kind. A blur of a
/// deviation of 2 pixels or more either way is drawn as box blurs.
const BOX_BLUR: f64 = 12.0;
/// A blur of a smaller deviation is drawn with a recursive filter, which
/// takes about seven times as long a pixel.
const FINE_BLUR: f64 = 80.0;
/// A drop shadow's offset and compositing, besides its blur.
const SHADOW: f64 = 12.0;
/// Diffuse or specular lighting.
const LIGHTING: f64 = 40.0;
/// Each octave of turbulence.
const TURBULENCE_OCTAVE: f64 = 60.0;
/// Any other step: an offset, a merge, a colour matrix and the like.
const OTHER: f64 = 4.0;

/// Buffers of its region's size a filter holds besides its steps' results
/// while a step works: a copy of its input and the step's own (a blur's
/// back buffer; the recursive blur's takes two).
const FILTER_WORKING: f64 = 2.0;
/// The same for a filter with a drop shadow, which copies its input twice
/// and blurs one copy.
const SHADOW_WORKING: f64 = 4.0;
/// Buffers of its layer's size applying a clip path or a mask holds: the
/// clip or mask drawn, and the coverage made of it.
const CLIP_OR_MASK: f64 = 1.5;

/// How many times its canvas each way the layers drawn on it may be: an
/// embedded picture's, as the document's own; a filter step's picture is
/// bounded by its canvas, the filter's region.
const PICTURE_REACH: f64 = 5.0;
const FILTER_IMAGE_REACH: f64 = 1.0;

/// What few counts for drawing besides the buffers: the parsed document
/// and what is kept of it while it draws.
const WORKING_BYTES: u64 = 1 << 20;

/// No buffer: a link to none.
const NONE: u32 = u32::MAX;

/// What drawing a document takes, at any size.
pub(super) struct Plan {
    /// The document's own size, which a drawing fits (see [`fit`]).
    size: (f32, f32),
    /// Every filter drawing it applies.
    filters: Vec<Filter>,
    /// Every shape or picture drawing it paints, as far as
    /// [`MAX_PAINTS`].
    paints: Vec<Paint>,
    /// The work that doesn't follow the size: setting up each shape and
    /// picture past [`MAX_PAINTS`].
    fixed: f64,
    /// The buffers resvg makes while it draws, in the order it makes them,
    /// each after the one it is held in.
    buffers: Vec<Buffer>,
    /// Room to work out each buffer's size and what is held in it, made
    /// once, so a question allocates nothing.
    sizes: Mutex<Vec<Sized>>,
    /// Pictures or patterns drawn inside one another deeper than
    /// [`MAX_EMBEDDING`]: such a document takes too long at any size.
    too_deep: bool,
    /// More buffers than [`MAX_BUFFERS`]: too large at any size.
    too_many: bool,
}

/// A filter, as what it does at any scale.
struct Filter {
    /// Its region's width and height, in its own units.
    region: (f32, f32),
    /// From its units to the document's.
    transform: Transform,
    /// The work its steps do a pixel whatever the scale.
    fixed: f64,
    /// Its blurs' deviations, in its own units: drawn smaller than 2
    /// pixels, a blur takes the slower way.
    blurs: Vec<(f32, f32)>,
    /// Its morphology steps' radii, in its own units: their work grows
    /// with the square of the scale.
    radii: Vec<(f32, f32)>,
    /// The buffer its layer is drawn in, or [`NONE`] for the drawing: it is
    /// applied as many times as that is drawn.
    held_in: u32,
}

/// A fill or a stroke of a shape, or a picture, painted.
struct Paint {
    /// Its box's width and height in the document's units.
    area: (f32, f32),
    /// The work it does a pixel of its box.
    weight: f32,
    /// The buffer it is painted on, or [`NONE`] for the drawing: no more
    /// of its box is painted than that holds.
    held_in: u32,
}

/// What drawing a document at a size takes.
pub(super) struct Cost {
    /// Its work, in the units [`WORK_BUDGET`] is in.
    pub(super) work: f64,
    /// The most bytes it holds at once.
    pub(super) bytes: u64,
}

/// A buffer resvg holds while it draws part of the document.
struct Buffer {
    size: Size,
    /// How many buffers of that size: one for a layer, more for what a
    /// filter, a clip path or a mask holds.
    times: f64,
    /// The work it takes a pixel: compositing a layer, applying a clip
    /// path or a mask.
    work: f64,
    /// How many times it is made where it is: a pattern's tile once for
    /// every shape painted with it there, everything else once.
    uses: u32,
    /// The buffer it is held in, or [`NONE`] for the drawing.
    held_in: u32,
    /// The canvas the layers in it are bounded by, a [`Size::Canvas`]
    /// buffer, or [`NONE`] for the drawing.
    canvas: u32,
}

/// How large a buffer is.
enum Size {
    /// A group's own layer: its box in the document, after every
    /// transform; widened by 2 pixels each side when it has no filter, as
    /// resvg keeps the edges' smoothing. Never more than its canvas's
    /// reach.
    Group { area: NonZeroRect, widened: bool },
    /// As large as the layer it is held in: a filter's, clip path's or
    /// mask's buffers.
    Same,
    /// A canvas as large as the buffer it is held in, drawn on apart: an
    /// embedded picture's, or a filter step's picture. The layers drawn on
    /// it are bounded by `reach` times it each way.
    Canvas { reach: f64 },
    /// A pattern's tile: its size in the document's units at the scale it
    /// is used at, whatever that comes to.
    Tile { size: (f32, f32) },
}

/// A buffer's size in pixels, worked out for one question, how many times
/// it is drawn in all (its uses, times those of every tile it is drawn
/// in), and the most the buffers held in it hold at once.
#[derive(Clone, Copy, Default)]
struct Sized {
    width: f64,
    height: f64,
    drawn: f64,
    inside: f64,
}

impl Plan {
    /// What drawing `tree` takes.
    pub(super) fn of(tree: &usvg::Tree) -> Plan {
        let mut walk = Walk {
            filters: Vec::new(),
            paints: Vec::new(),
            fixed: 0.0,
            buffers: Vec::new(),
            held_in: NONE,
            tiles: HashMap::new(),
            too_deep: false,
            too_many: false,
        };
        walk.tree(tree, Transform::identity(), 0);
        let size = tree.size();
        Plan {
            size: (size.width(), size.height()),
            sizes: Mutex::new(vec![Sized::default(); walk.buffers.len()]),
            filters: walk.filters,
            paints: walk.paints,
            fixed: walk.fixed,
            buffers: walk.buffers,
            too_deep: walk.too_deep,
            too_many: walk.too_many,
        }
    }

    /// What drawing it `width` by `height` takes.
    ///
    /// Its work: each shape's or picture's box in pixels, no larger than
    /// what it is painted on, times its paint's work a pixel, and its
    /// set-up; each layer's pixels times the work compositing it takes, and
    /// applying its clip path or mask; for each filter, its region's pixels
    /// (never more than four times the drawing's) times what each of its
    /// steps does a pixel (blurs drawn as boxes cost the same whatever their
    /// deviation, finer ones more; morphology grows with its radius,
    /// convolution with its kernel, turbulence with its octaves). What is
    /// drawn on a pattern's tile counts once for every shape the tile
    /// paints. Infinite for pictures embedded too deeply.
    ///
    /// Its bytes: the drawing, the deepest stack of buffers resvg makes
    /// meanwhile (a group drawn apart from what is under it: one less than
    /// opaque, or with a filter, a clip path, a mask or a blend mode; an
    /// embedded picture's canvas; a pattern's tile), with what applying
    /// filters, clip paths and masks holds, and [`WORKING_BYTES`]. A count
    /// past what a `u64` holds stays at its most, as does one of too many
    /// buffers.
    pub(super) fn cost(&self, width: u32, height: u32) -> Cost {
        let drawing = (f64::from(width), f64::from(height));
        let fit = fit(self.size, width, height);
        let mut work = self.fixed;
        let mut sizes =
            self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
        // Top down, each buffer's size and how many times it is drawn, from
        // the one it is held in and the canvas bounding it, both made
        // before it.
        for (i, buffer) in self.buffers.iter().enumerate() {
            let (around, drawn) = match buffer.held_in {
                NONE => (drawing, 1.0),
                at => {
                    let outer = sizes[at as usize];
                    ((outer.width, outer.height), outer.drawn)
                }
            };
            let drawn = drawn * f64::from(buffer.uses);
            let reach = match buffer.canvas {
                NONE => {
                    (PICTURE_REACH * drawing.0, PICTURE_REACH * drawing.1)
                }
                at => {
                    let Size::Canvas { reach } =
                        self.buffers[at as usize].size
                    else {
                        unreachable!("a canvas")
                    };
                    let canvas = sizes[at as usize];
                    (reach * canvas.width, reach * canvas.height)
                }
            };
            let (width, height) = match buffer.size {
                Size::Group { area, widened } => {
                    layer_pixels(area, widened, fit, reach)
                }
                Size::Same | Size::Canvas { .. } => around,
                Size::Tile { size } => (
                    (f64::from(size.0) * f64::from(fit.sx)).round(),
                    (f64::from(size.1) * f64::from(fit.sy)).round(),
                ),
            };
            sizes[i] = Sized {
                width,
                height,
                drawn,
                inside: 0.0,
            };
            work += width * height * buffer.work * drawn;
        }
        // Each paint, no larger than what it is painted on, as many times
        // as that is drawn.
        let around = |held_in: u32| match held_in {
            NONE => (drawing.0, drawing.1, 1.0),
            at => {
                let outer = sizes[at as usize];
                (outer.width, outer.height, outer.drawn)
            }
        };
        for paint in &self.paints {
            let (around_width, around_height, drawn) = around(paint.held_in);
            let width = (f64::from(paint.area.0) * f64::from(fit.sx))
                .min(around_width);
            let height = (f64::from(paint.area.1) * f64::from(fit.sy))
                .min(around_height);
            work +=
                (width * height * f64::from(paint.weight) + SHAPE) * drawn;
        }
        // Each filter, as many times as what it is applied in is drawn.
        let most = 4.0 * drawing.0 * drawing.1;
        for filter in &self.filters {
            let (_, _, drawn) = around(filter.held_in);
            work += filter.work(fit, most) * drawn;
        }
        // Bottom up, the most each buffer holds at once, with what is held
        // in it.
        let mut deepest = 0.0f64;
        for (i, buffer) in self.buffers.iter().enumerate().rev() {
            let own = sizes[i];
            let held =
                own.width * own.height * 4.0 * buffer.times + own.inside;
            match buffer.held_in {
                NONE => deepest = deepest.max(held),
                at => {
                    let outer = &mut sizes[at as usize];
                    outer.inside = outer.inside.max(held);
                }
            }
        }
        let total =
            drawing.0 * drawing.1 * 4.0 + deepest + WORKING_BYTES as f64;
        Cost {
            work: if self.too_deep { f64::INFINITY } else { work },
            // Saturates at the most a `u64` holds.
            bytes: if self.too_many {
                u64::MAX
            } else {
                total as u64
            },
        }
    }
}

/// A walk of a document, making its plan: of what is drawn, where it is
/// drawn, as many times as it is (a mask's content where it masks, a
/// pattern's on each tile, a filter step's picture on its canvas). What is
/// defined but never drawn takes nothing.
struct Walk {
    filters: Vec<Filter>,
    paints: Vec<Paint>,
    fixed: f64,
    buffers: Vec<Buffer>,
    /// The buffer what is drawn now is held in, or [`NONE`].
    held_in: u32,
    /// The patterns' tiles already made, by pattern, size and the buffer
    /// they are held in, with the tile's buffer: a tile used over and over
    /// side by side is held once at a time, and drawn once for each use.
    tiles: HashMap<(usize, u32, u32, u32), u32>,
    too_deep: bool,
    too_many: bool,
}

impl Walk {
    /// Adds `tree`, placed in the document by `at`.
    fn tree(&mut self, tree: &usvg::Tree, at: Transform, depth: u32) {
        self.group(tree.root(), at, depth);
    }

    /// Adds what drawing `group`, placed in the document by `at`, takes.
    fn group(&mut self, group: &usvg::Group, at: Transform, depth: u32) {
        if depth > MAX_EMBEDDING {
            self.too_deep = true;
            return;
        }
        if self.too_many {
            return;
        }
        for filter in group.filters() {
            self.filter(filter, at.pre_concat(group.abs_transform()));
        }
        let layer = if group.should_isolate() {
            group.abs_layer_bounding_box().transform(at)
        } else {
            None
        };
        match layer {
            Some(area) => {
                let widened = group.filters().is_empty();
                let layer =
                    self.push(Size::Group { area, widened }, 1.0, LAYER);
                self.within(layer, |walk| {
                    walk.applied(group, at, depth);
                    walk.children(group, at, depth);
                });
            }
            None => self.children(group, at, depth),
        }
    }

    /// Adds the buffers applying `group`'s filters, clip path and mask to
    /// its layer holds.
    fn applied(&mut self, group: &usvg::Group, at: Transform, depth: u32) {
        if !group.filters().is_empty() {
            // Each filter in turn, its buffers let go before the next.
            let times = group
                .filters()
                .iter()
                .map(|filter| {
                    let steps = filter.primitives();
                    let shadow = steps
                        .iter()
                        .any(|s| matches!(s.kind(), Kind::DropShadow(_)));
                    let working = if shadow {
                        SHADOW_WORKING
                    } else {
                        FILTER_WORKING
                    };
                    steps.len() as f64 + working
                })
                .fold(0.0, f64::max);
            // Their work is the filters' own.
            let buffers = self.push(Size::Same, times, 0.0);
            // A step drawing a picture draws it on a canvas of the region,
            // at the filter's scale.
            let (sx, sy) = at.pre_concat(group.abs_transform()).get_scale();
            self.within(buffers, |walk| {
                let steps =
                    group.filters().iter().flat_map(|f| f.primitives());
                for step in steps {
                    if let Kind::Image(image) = step.kind() {
                        let canvas = walk.push(
                            Size::Canvas {
                                reach: FILTER_IMAGE_REACH,
                            },
                            1.0,
                            0.0,
                        );
                        walk.within(canvas, |walk| {
                            let placed = Transform::from_scale(sx, sy);
                            walk.group(image.root(), placed, depth + 1);
                        });
                    }
                }
            });
        }
        // A clip path's content is filled, unfiltered: its work is the
        // clip's own.
        if let Some(clip) = group.clip_path() {
            let chain = std::iter::successors(Some(clip), |c| c.clip_path())
                .count() as f64;
            self.push(
                Size::Same,
                CLIP_OR_MASK * chain,
                CLIP_OR_MASK_WORK * chain,
            );
        }
        if let Some(mask) = group.mask() {
            let masks = || std::iter::successors(Some(mask), |m| m.mask());
            let chain = masks().count() as f64;
            let buffers = self.push(
                Size::Same,
                CLIP_OR_MASK * chain,
                CLIP_OR_MASK_WORK * chain,
            );
            // What the masks draw, drawn for this layer.
            self.within(buffers, |walk| {
                for mask in masks() {
                    walk.group(mask.root(), at, depth);
                }
            });
        }
    }

    /// Adds what `group`'s children take.
    fn children(&mut self, group: &usvg::Group, at: Transform, depth: u32) {
        for node in group.children() {
            match node {
                usvg::Node::Group(child) => self.group(child, at, depth),
                usvg::Node::Text(text) => {
                    self.group(text.flattened(), at, depth)
                }
                usvg::Node::Image(image) => self.image(image, at, depth),
                usvg::Node::Path(path) => self.path(path, at, depth),
            }
        }
    }

    /// Adds an embedded picture: a raster one painted over its box, or an
    /// SVG one drawn on a canvas of its own fitted into the image's box,
    /// under the image's transform.
    fn image(&mut self, image: &usvg::Image, at: Transform, depth: u32) {
        let usvg::ImageKind::SVG(nested) = image.kind() else {
            if image.is_visible() {
                self.paint(image.abs_bounding_box(), at, PICTURE);
            }
            return;
        };
        let (shown, own) = (image.size(), nested.size());
        let fit = Transform::from_scale(
            shown.width() / own.width(),
            shown.height() / own.height(),
        );
        let placed = at.pre_concat(image.abs_transform()).pre_concat(fit);
        let canvas = self.push(
            Size::Canvas {
                reach: PICTURE_REACH,
            },
            1.0,
            LAYER,
        );
        self.within(canvas, |walk| walk.tree(nested, placed, depth + 1));
    }

    /// Adds `path`'s fill and stroke, each over its box, and the tiles of
    /// the patterns it is painted with, each held while the path is drawn:
    /// as resvg makes it, the pattern's size at the scale of its use, its
    /// content drawn on it at that scale (in layers bounded by the canvas,
    /// not the tile), once for every path it paints.
    fn path(&mut self, path: &usvg::Path, at: Transform, depth: u32) {
        if !path.is_visible() {
            return;
        }
        let paints = [
            path.fill().map(|f| (f.paint(), path.abs_bounding_box())),
            path.stroke()
                .map(|s| (s.paint(), path.abs_stroke_bounding_box())),
        ];
        for (paint, area) in paints.iter().flatten() {
            let weight = match paint {
                usvg::Paint::Color(_) => COLOUR,
                usvg::Paint::LinearGradient(_)
                | usvg::Paint::RadialGradient(_) => GRADIENT,
                usvg::Paint::Pattern(_) => PATTERN,
            };
            self.paint(*area, at, weight);
        }
        for (paint, _) in paints.into_iter().flatten() {
            let usvg::Paint::Pattern(pattern) = paint else {
                continue;
            };
            if self.too_many {
                return;
            }
            let used = at
                .pre_concat(path.abs_transform())
                .pre_concat(pattern.transform());
            let (sx, sy) = used.get_scale();
            let rect = pattern.rect();
            let size = (rect.width() * sx, rect.height() * sy);
            let pattern_at = Arc::as_ptr(pattern) as usize;
            let key = (
                pattern_at,
                size.0.to_bits(),
                size.1.to_bits(),
                self.held_in,
            );
            if let Some(&tile) = self.tiles.get(&key) {
                let uses = &mut self.buffers[tile as usize].uses;
                *uses = uses.saturating_add(1);
                continue;
            }
            // Painting with the tile is the path's own work.
            let tile = self.push(Size::Tile { size }, 1.0, 0.0);
            self.tiles.insert(key, tile);
            self.within(tile, |walk| {
                let placed = Transform::from_scale(sx, sy);
                walk.group(pattern.root(), placed, depth + 1);
            });
        }
    }

    /// Adds a shape's fill or stroke, or a picture, whose box in its own
    /// units is `area` and which `at` places in the document, painted at
    /// `weight` a pixel; past [`MAX_PAINTS`], its set-up alone.
    fn paint(&mut self, area: Rect, at: Transform, weight: f64) {
        if self.paints.len() >= MAX_PAINTS {
            self.fixed += SHAPE;
            return;
        }
        let Some(area) = area.transform(at) else {
            return;
        };
        self.paints.push(Paint {
            area: (area.width(), area.height()),
            weight: weight as f32,
            held_in: self.held_in,
        });
    }

    /// Adds `filter`, whose units `transform` takes to the document's,
    /// applied on a layer drawn in the buffer held in now.
    fn filter(
        &mut self,
        filter: &usvg::filter::Filter,
        transform: Transform,
    ) {
        let rect = filter.rect();
        let mut work = Filter {
            region: (rect.width(), rect.height()),
            transform,
            fixed: 0.0,
            blurs: Vec::new(),
            radii: Vec::new(),
            held_in: self.held_in,
        };
        for primitive in filter.primitives() {
            match primitive.kind() {
                Kind::GaussianBlur(blur) => {
                    work.blurs.push((
                        blur.std_dev_x().get(),
                        blur.std_dev_y().get(),
                    ));
                }
                Kind::DropShadow(shadow) => {
                    work.blurs.push((
                        shadow.std_dev_x().get(),
                        shadow.std_dev_y().get(),
                    ));
                    work.fixed += SHADOW;
                }
                Kind::Morphology(m) => {
                    work.radii.push((m.radius_x().get(), m.radius_y().get()))
                }
                Kind::ConvolveMatrix(m) => {
                    work.fixed += f64::from(m.matrix().columns())
                        * f64::from(m.matrix().rows());
                }
                Kind::Turbulence(t) => {
                    work.fixed +=
                        TURBULENCE_OCTAVE * f64::from(t.num_octaves())
                }
                Kind::DiffuseLighting(_) | Kind::SpecularLighting(_) => {
                    work.fixed += LIGHTING
                }
                // Its picture is drawn on the filter's canvas: see `applied`.
                _ => work.fixed += OTHER,
            }
        }
        self.filters.push(work);
    }

    /// Adds a buffer held in the one buffers are held in now, `times` as
    /// large as `size` says, taking `work` a pixel; gives its index.
    fn push(&mut self, size: Size, times: f64, work: f64) -> u32 {
        let held_in = self.held_in;
        let canvas = match held_in {
            NONE => NONE,
            at => match self.buffers[at as usize].size {
                Size::Canvas { .. } => at,
                _ => self.buffers[at as usize].canvas,
            },
        };
        if self.buffers.len() >= MAX_BUFFERS {
            self.too_many = true;
        }
        let at = u32::try_from(self.buffers.len()).unwrap_or(NONE);
        self.buffers.push(Buffer {
            size,
            times,
            work,
            uses: 1,
            held_in,
            canvas,
        });
        at
    }

    /// Runs `walk` with what it adds held in `buffer`.
    fn within(&mut self, buffer: u32, walk: impl FnOnce(&mut Walk)) {
        let outer = std::mem::replace(&mut self.held_in, buffer);
        walk(self);
        self.held_in = outer;
    }
}

impl Filter {
    /// Its work drawn under `fit`, its region counted at no more than
    /// `most` pixels.
    fn work(&self, fit: Transform, most: f64) -> f64 {
        let abs = fit.pre_concat(self.transform);
        let dx = f64::from(abs.sx.hypot(abs.ky));
        let dy = f64::from(abs.kx.hypot(abs.sy));
        let area =
            (f64::from(self.region.0) * dx * f64::from(self.region.1) * dy)
                .min(most);
        let blurs: f64 = self
            .blurs
            .iter()
            .map(|&(x, y)| blur_work(f64::from(x) * dx, f64::from(y) * dy))
            .sum();
        let morphology: f64 = self
            .radii
            .iter()
            .map(|&(x, y)| {
                let (rx, ry) =
                    ((f64::from(x) * dx).ceil(), (f64::from(y) * dy).ceil());
                (2.0 * rx + 1.0) * (2.0 * ry + 1.0)
            })
            .sum();
        area * (self.fixed + blurs + morphology)
    }
}

/// The work a pixel of a blur of deviations `x` and `y` in drawing pixels,
/// as resvg draws it: none below a twentieth of a pixel either way (a
/// copy), as boxes from 2 pixels either way, finely below.
fn blur_work(x: f64, y: f64) -> f64 {
    let (x, y) = (
        if x < 0.05 { 0.0 } else { x },
        if y < 0.05 { 0.0 } else { y },
    );
    if x == 0.0 && y == 0.0 {
        OTHER
    } else if x >= 2.0 || y >= 2.0 {
        BOX_BLUR
    } else {
        FINE_BLUR
    }
}

/// The size of the layer of a group whose box in the document is `area`,
/// drawn under `fit`, as resvg makes it: whole pixels, widened by 2 each
/// side when `widened`, and no larger than `reach` each way.
fn layer_pixels(
    area: NonZeroRect,
    widened: bool,
    fit: Transform,
    reach: (f64, f64),
) -> (f64, f64) {
    let Some(shown) = area.transform(fit) else {
        return (0.0, 0.0);
    };
    // Its edges are rounded out to whole pixels, a pixel more at most.
    let edge = if widened { 5.0 } else { 1.0 };
    (
        (f64::from(shown.width()).ceil() + edge).min(reach.0),
        (f64::from(shown.height()).ceil() + edge).min(reach.1),
    )
}

/// How a drawing `width` by `height` fits a document `size` large: drawn
/// as vectors at that size, not scaled as a bitmap. A document whose own
/// size has another shape than that (one sized in em or %) is fitted whole
/// and centred rather than stretched.
pub(super) fn fit(size: (f32, f32), width: u32, height: u32) -> Transform {
    let (sx, sy) = (width as f32 / size.0, height as f32 / size.1);
    if (sx / sy - 1.0).abs() > 0.01 {
        let fit = sx.min(sy);
        Transform::from_scale(fit, fit).post_translate(
            (width as f32 - size.0 * fit) / 2.0,
            (height as f32 - size.1 * fit) / 2.0,
        )
    } else {
        Transform::from_scale(sx, sy)
    }
}
