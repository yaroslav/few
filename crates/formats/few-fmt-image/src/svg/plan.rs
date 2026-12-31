//! What drawing an SVG takes at a size, worked out once from its parsed
//! document: the work its shapes, layers and filters do, and the memory
//! resvg holds for its layers, filter images and pattern tiles while it
//! draws. Both follow the size drawn, so one walk of the document answers
//! for any size, with passes over flat lists that allocate nothing: cheap
//! enough to ask at every step of a zoom.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use resvg::tiny_skia::{NonZeroRect, Rect, Transform};
use resvg::usvg::{
    self,
    filtra_types::{Input, Node, Primitive},
};

/// The work a drawing may take, in the units of [`Cost::work`], whatever
/// its size: about what the costliest kinds of drawing do in 4 seconds,
/// half the time a drawing is waited for. Measured on an Apple silicon
/// laptop with resvg optimised, a unit took at most about 4 ns (a blur
/// of a deviation just under 2 pixels over 23 megapixels; other kinds
/// take less).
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
/// in the same units: a blur, whatever its deviation (it is drawn smaller
/// and enlarged again, with at most 13 weights a side; the costliest,
/// just under 2 pixels, took 10.9 ns a pixel).
const BLUR: f64 = 3.0;
/// Erosion or dilation, whatever its radius (3.3 ns).
const MORPHOLOGY: f64 = 1.0;
/// Each weight of a convolution's kernel, besides the step's own work
/// (0.18 ns a weight for a kernel of 25 by 25, 0.28 for one of 9 by 9).
const CONVOLUTION_WEIGHT: f64 = 0.05;
/// Diffuse or specular lighting (3.2 and 6.4 ns).
const LIGHTING: f64 = 2.0;
/// Each octave of turbulence (4.7 ns).
const TURBULENCE_OCTAVE: f64 = 1.5;
/// Any other step: an offset, a merge, a colour matrix and the like (at
/// most 3.3 ns); and a drop shadow's besides its blur, three of them.
const OTHER: f64 = 1.0;
/// Changing an image between the filter's colour spaces (too little to
/// tell from an offset, under 0.5 ns).
const CONVERSION: f64 = 0.25;
/// The most octaves of turbulence drawn: later ones change nothing.
const MOST_OCTAVES: i32 = 24;

/// Bytes a blur holds besides its images: the image it works from, drawn
/// smaller, its rows' edges and the rows it is between.
const BLUR_BYTES: Extra = Extra {
    regions: 1.0,
    per_column: 128.0,
    per_row: 512.0,
    fixed: 0.0,
};
/// The same for erosion or dilation: the image half done, the rows its
/// window holds, and a band of columns.
const MORPHOLOGY_BYTES: Extra = Extra {
    regions: 2.0,
    per_column: 80.0,
    per_row: 0.0,
    fixed: 0.0,
};
/// The same for lighting and turbulence: a few rows of numbers.
const ROWS_BYTES: Extra = Extra {
    regions: 0.0,
    per_column: 32.0,
    per_row: 0.0,
    fixed: 0.0,
};
/// Buffers of its layer's size applying a clip path or a mask holds: the
/// clip or mask drawn, and the coverage made of it.
const CLIP_OR_MASK: f64 = 1.5;

/// How many times its canvas each way the filtered layers drawn on it may
/// be: an embedded picture's, as the document's own; a filter step's
/// picture's are bounded by its canvas, the step's image.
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
    /// The bytes of the fonts its text is set in, which the parsed
    /// document keeps a copy of while it lives.
    fonts: f64,
}

/// A filter, as what it does at any scale.
struct Filter {
    /// Its region's width and height, in its own units.
    region: (f32, f32),
    /// From its units to the document's.
    transform: Transform,
    /// The work its steps do a pixel of its region, at any scale.
    work: f64,
    /// The layer it is applied to: no more of its region is worked on
    /// than the layer holds, as many times as the layer is drawn.
    layer: u32,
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
    /// filter, a clip path or a mask holds, none for a canvas drawn
    /// straight into a filter's image.
    times: f64,
    /// What its work holds besides, by its size: a filter step's.
    extra: Extra,
    /// The work it takes a pixel: compositing a layer, applying a clip
    /// path or a mask.
    work: f64,
    /// How many times it is made where it is: a pattern's tile once for
    /// every shape painted with it there, everything else once.
    uses: u32,
    /// The buffer it is held in, or [`NONE`] for the drawing.
    held_in: u32,
}

/// Bytes held besides a buffer's own, by its size: regions as large as
/// it, so many bytes a column and a row of it, and a number of bytes.
#[derive(Clone, Copy, Default)]
struct Extra {
    regions: f64,
    per_column: f64,
    per_row: f64,
    fixed: f64,
}

impl Extra {
    /// As much as the most of either, part by part.
    fn max(self, other: Extra) -> Extra {
        Extra {
            regions: self.regions.max(other.regions),
            per_column: self.per_column.max(other.per_column),
            per_row: self.per_row.max(other.per_row),
            fixed: self.fixed.max(other.fixed),
        }
    }
}

/// How large a buffer is.
enum Size {
    /// The layer of a group without a filter: its box in the document,
    /// after every transform, widened by 2 pixels each side as resvg keeps
    /// the edges' smoothing; never more than what it is drawn on, as
    /// resvg leaves out what wouldn't show there.
    Group { area: NonZeroRect },
    /// The layer of a group with filters: their region, in the group's
    /// own units, scaled by `transform` each way but never turned, as
    /// resvg filters a turned group unturned and turns the result; never
    /// more than the reach of what it is drawn on, turned back likewise.
    Filtered {
        region: (f32, f32),
        transform: Transform,
    },
    /// As large as the layer it is held in: a filter's, clip path's or
    /// mask's buffers.
    Same,
    /// A canvas as large as the buffer it is held in, drawn on apart: an
    /// embedded picture's, or a filter step's picture. The filtered layers
    /// drawn on it are bounded by `reach` times it each way.
    Canvas { reach: f64 },
    /// A pattern's tile: its size in the document's units at the scale it
    /// is used at, whatever that comes to.
    Tile { size: (f32, f32) },
}

/// A buffer's size in pixels, worked out for one question; how many times
/// it is drawn in all (its uses, times those of every tile it is drawn
/// in); how large the filtered layers drawn on it may be (resvg's bound
/// on filters, five times the drawing each way at the top); and the most
/// the buffers held in it hold at once.
#[derive(Clone, Copy, Default)]
struct Sized {
    width: f64,
    height: f64,
    drawn: f64,
    reach: (f64, f64),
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
            steps: HashMap::new(),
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
            fonts: font_bytes(tree),
        }
    }

    /// What drawing it `width` by `height` takes.
    ///
    /// Its work: each shape's or picture's box in pixels, no larger than
    /// what it is painted on, times its paint's work a pixel, and its
    /// set-up; each layer's pixels times the work compositing it takes, and
    /// applying its clip path or mask; for each filter, its region's pixels
    /// (never more than its layer's) times what each of the steps it takes
    /// does a pixel (a blur or a morphology the same whatever its size;
    /// convolution growing with its kernel, turbulence with its octaves).
    /// What is drawn on a pattern's tile counts once for every shape the
    /// tile paints. Infinite for pictures embedded too deeply.
    ///
    /// Its bytes: the drawing, the deepest stack of buffers resvg makes
    /// meanwhile (a group drawn apart from what is under it: one less than
    /// opaque, or with a filter, a clip path, a mask or a blend mode; an
    /// embedded picture's canvas; a pattern's tile), with what applying
    /// filters, clip paths and masks holds, the fonts its text is set in,
    /// and [`WORKING_BYTES`]. A count past what a `u64` holds stays at its
    /// most, as does one of too many buffers.
    pub(super) fn cost(&self, width: u32, height: u32) -> Cost {
        let drawing = (f64::from(width), f64::from(height));
        let fit = fit(self.size, width, height);
        let mut work = self.fixed;
        let mut sizes =
            self.sizes.lock().unwrap_or_else(PoisonError::into_inner);
        // Top down, each buffer's size, how many times it is drawn and the
        // reach of the filtered layers drawn on it, from the one it is
        // held in, made before it.
        let top = (PICTURE_REACH * drawing.0, PICTURE_REACH * drawing.1);
        for (i, buffer) in self.buffers.iter().enumerate() {
            let (around, reach, drawn) = match buffer.held_in {
                NONE => (drawing, top, 1.0),
                at => {
                    let outer = sizes[at as usize];
                    ((outer.width, outer.height), outer.reach, outer.drawn)
                }
            };
            let drawn = drawn * f64::from(buffer.uses);
            let (width, height, reach) = match buffer.size {
                Size::Group { area } => {
                    let (width, height) = layer_pixels(area, fit, around);
                    (width, height, reach)
                }
                Size::Filtered { region, transform } => {
                    filtered_pixels(region, fit.pre_concat(transform), reach)
                }
                Size::Same => (around.0, around.1, reach),
                Size::Canvas { reach } => {
                    (around.0, around.1, (reach * around.0, reach * around.1))
                }
                Size::Tile { size } => (
                    (f64::from(size.0) * f64::from(fit.sx)).round(),
                    (f64::from(size.1) * f64::from(fit.sy)).round(),
                    reach,
                ),
            };
            sizes[i] = Sized {
                width,
                height,
                drawn,
                reach,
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
        // Each filter, as many times as its layer is drawn.
        for filter in &self.filters {
            let layer = sizes[filter.layer as usize];
            let pixels = filter.pixels(fit, (layer.width, layer.height));
            work += pixels * filter.work * layer.drawn;
        }
        // Bottom up, the most each buffer holds at once, with what is held
        // in it.
        let mut deepest = 0.0f64;
        for (i, buffer) in self.buffers.iter().enumerate().rev() {
            let own = sizes[i];
            let extra = buffer.extra;
            let held =
                own.width * own.height * 4.0 * (buffer.times + extra.regions)
                    + own.width * extra.per_column
                    + own.height * extra.per_row
                    + extra.fixed
                    + own.inside;
            match buffer.held_in {
                NONE => deepest = deepest.max(held),
                at => {
                    let outer = &mut sizes[at as usize];
                    outer.inside = outer.inside.max(held);
                }
            }
        }
        let total = drawing.0 * drawing.1 * 4.0
            + deepest
            + self.fonts
            + WORKING_BYTES as f64;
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
/// defined but never drawn takes nothing, nor do a filter's steps that
/// lead to nothing it shows.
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
    /// What each filter's steps take, by filter, worked out the first
    /// time a group uses it.
    steps: HashMap<usize, Steps>,
    too_deep: bool,
    too_many: bool,
}

/// What a filter's steps take, at any scale.
#[derive(Clone, Copy)]
struct Steps {
    /// Their work a pixel of its region.
    work: f64,
    /// The images they hold besides its layer, and what they hold while
    /// they work: see [`held`].
    images: f64,
    extra: Extra,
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
        if !group.should_isolate() {
            self.children(group, at, depth);
            return;
        }
        // A group drawn apart whose layer has no box is not drawn at all.
        let placed = at.pre_concat(group.abs_transform());
        let size = if group.filters().is_empty() {
            let Some(area) =
                group.abs_layer_bounding_box().and_then(|b| b.transform(at))
            else {
                return;
            };
            Size::Group { area }
        } else {
            let Some(region) = group.layer_bounding_box() else {
                return;
            };
            Size::Filtered {
                region: (region.width(), region.height()),
                transform: placed,
            }
        };
        let layer = self.push(size, 1.0, LAYER);
        for filter in group.filters() {
            let rect = filter.rect();
            let work = self.steps(filter).work;
            self.filters.push(Filter {
                region: (rect.width(), rect.height()),
                transform: placed,
                work,
                layer,
            });
        }
        self.within(layer, |walk| {
            walk.applied(group, at, depth);
            walk.children(group, at, depth);
        });
    }

    /// Adds the buffers applying `group`'s filters, clip path and mask to
    /// its layer holds.
    fn applied(&mut self, group: &usvg::Group, at: Transform, depth: u32) {
        if !group.filters().is_empty() {
            // Each filter in turn, its images let go before the next.
            let (mut times, mut extra) = (0.0, Extra::default());
            for filter in group.filters() {
                let steps = self.steps(filter);
                times = f64::max(times, steps.images);
                extra = extra.max(steps.extra);
            }
            // Their work is the filters' own.
            let images = self.push(Size::Same, times, 0.0);
            self.buffers[images as usize].extra = extra;
            // A step drawing a picture draws it straight into its image,
            // as large as the region at most, at the filter's scale.
            let (sx, sy) = at.pre_concat(group.abs_transform()).get_scale();
            self.within(images, |walk| {
                for filter in group.filters() {
                    let nodes = filter.nodes();
                    for node in shown(nodes) {
                        let Primitive::Image(root) = &node.primitive else {
                            continue;
                        };
                        let canvas = walk.push(
                            Size::Canvas {
                                reach: FILTER_IMAGE_REACH,
                            },
                            0.0,
                            0.0,
                        );
                        walk.within(canvas, |walk| {
                            let placed = Transform::from_scale(sx, sy);
                            walk.group(root, placed, depth + 1);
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
    /// content drawn on it at that scale (its filtered layers bounded by
    /// the reach of what the path is drawn on, not by the tile), once for
    /// every path it paints.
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
            let Some(area) = area else {
                continue;
            };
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

    /// What `filter`'s steps take, worked out once.
    fn steps(&mut self, filter: &Arc<usvg::filter::Filter>) -> Steps {
        *self
            .steps
            .entry(Arc::as_ptr(filter) as usize)
            .or_insert_with(|| {
                let (images, extra) = held(filter);
                Steps {
                    work: steps_work(filter.nodes()),
                    images,
                    extra,
                }
            })
    }

    /// Adds a buffer held in the one buffers are held in now, `times` as
    /// large as `size` says, taking `work` a pixel; gives its index.
    fn push(&mut self, size: Size, times: f64, work: f64) -> u32 {
        if self.buffers.len() >= MAX_BUFFERS {
            self.too_many = true;
        }
        let at = u32::try_from(self.buffers.len()).unwrap_or(NONE);
        self.buffers.push(Buffer {
            size,
            times,
            extra: Extra::default(),
            work,
            uses: 1,
            held_in: self.held_in,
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
    /// Its region's pixels drawn under `fit`, no more each way than its
    /// layer's, `layer`.
    fn pixels(&self, fit: Transform, layer: (f64, f64)) -> f64 {
        let (dx, dy) = scales(fit.pre_concat(self.transform));
        (f64::from(self.region.0) * dx).min(layer.0)
            * (f64::from(self.region.1) * dy).min(layer.1)
    }
}

/// The steps of a filter, `nodes`, that resvg takes: the last one, and
/// those whose images it reads, and theirs, as filtra plans them.
fn shown<I>(nodes: &[Node<I>]) -> impl Iterator<Item = &Node<I>> {
    let mut wanted = vec![false; nodes.len()];
    if let Some(last) = wanted.last_mut() {
        *last = true;
    }
    for i in (0..nodes.len()).rev() {
        if wanted[i] {
            for input in &nodes[i].inputs {
                if let Input::Result(read) = *input
                    && let Some(read) = wanted.get_mut(read)
                {
                    *read = true;
                }
            }
        }
    }
    nodes
        .iter()
        .zip(wanted)
        .filter_map(|(node, wanted)| wanted.then_some(node))
}

/// The work a filter of `nodes` does a pixel of its region: each step it
/// takes by its kind, the source's alpha when a step reads it, and a
/// change of colour space for each image at most, the source's and the
/// result's among them.
fn steps_work<I>(nodes: &[Node<I>]) -> f64 {
    let mut work = 0.0;
    let mut images = 2.0;
    let mut alpha = false;
    for node in shown(nodes) {
        images += 1.0;
        alpha |= node.inputs.contains(&Input::SourceAlpha);
        work += match &node.primitive {
            Primitive::GaussianBlur(_) => BLUR,
            Primitive::DropShadow(_) => BLUR + 3.0 * OTHER,
            Primitive::Morphology(m)
                if m.radius_x > 0.0 && m.radius_y > 0.0 =>
            {
                MORPHOLOGY
            }
            Primitive::ConvolveMatrix(m) => match kernel(m) {
                Some((columns, rows)) => {
                    OTHER
                        + CONVOLUTION_WEIGHT
                            * f64::from(columns)
                            * f64::from(rows)
                }
                None => OTHER,
            },
            Primitive::Turbulence(t) => {
                OTHER + TURBULENCE_OCTAVE * f64::from(octaves(t))
            }
            Primitive::DiffuseLighting(_)
            | Primitive::SpecularLighting(_) => LIGHTING,
            Primitive::Merge(_) => OTHER * node.inputs.len().max(1) as f64,
            _ => OTHER,
        };
    }
    if alpha {
        work += OTHER;
    }
    work + CONVERSION * images
}

/// What applying a filter holds besides its layer: filtra's images, as
/// many as its plan has buffers (an image is held in one while a later
/// step reads it, and every buffer is kept to the end), each no larger
/// than the layer; and besides, as much again as one image while a buffer
/// grows, or what its costliest step holds while it works if that is
/// more.
fn held(filter: &usvg::filter::Filter) -> (f64, Extra) {
    let planned = filtra::Plan::new(
        &**filter,
        filtra::Transform::new(1.0, 1.0, 0.0, 0.0),
        1,
        1,
    );
    let mut extra = Extra {
        regions: 1.0,
        ..Extra::default()
    };
    for node in shown(filter.nodes()) {
        let step = match &node.primitive {
            Primitive::GaussianBlur(_) | Primitive::DropShadow(_) => {
                BLUR_BYTES
            }
            Primitive::Morphology(m)
                if m.radius_x > 0.0 && m.radius_y > 0.0 =>
            {
                MORPHOLOGY_BYTES
            }
            // The rows its kernel covers, as numbers a pixel's channel, and
            // its weights.
            Primitive::ConvolveMatrix(m) => match kernel(m) {
                Some((columns, rows)) => {
                    let (columns, rows) =
                        (f64::from(columns), f64::from(rows));
                    Extra {
                        regions: 0.0,
                        per_column: 16.0 * rows + 4.0,
                        per_row: 0.0,
                        fixed: 16.0 * rows * (columns + 7.0)
                            + 4.0 * columns * rows,
                    }
                }
                None => Extra::default(),
            },
            Primitive::Turbulence(_)
            | Primitive::DiffuseLighting(_)
            | Primitive::SpecularLighting(_) => ROWS_BYTES,
            _ => Extra::default(),
        };
        extra = extra.max(step);
    }
    (planned.buffer_count() as f64, extra)
}

/// A convolution's kernel's columns and rows, as filtra reads them: 3 by 3
/// for an order of 0; `None` when its weights don't fill it, and it passes
/// its image on unchanged.
fn kernel(m: &usvg::filtra_types::ConvolveMatrix) -> Option<(u32, u32)> {
    let (columns, rows) = match (m.order_x, m.order_y) {
        (0, _) | (_, 0) => (3, 3),
        order => order,
    };
    let filled =
        u64::from(columns) * u64::from(rows) == m.kernel.len() as u64;
    filled.then_some((columns, rows))
}

/// The octaves of turbulence filtra draws: one for a count less than 0,
/// and no more than [`MOST_OCTAVES`].
fn octaves(t: &usvg::filtra_types::Turbulence) -> i32 {
    if t.num_octaves < 0 {
        1
    } else {
        t.num_octaves.min(MOST_OCTAVES)
    }
}

/// How much `transform` scales its x and y axes, whatever it turns.
fn scales(transform: Transform) -> (f64, f64) {
    let t = transform;
    (f64::from(t.sx.hypot(t.ky)), f64::from(t.kx.hypot(t.sy)))
}

/// The size of the layer of a group without a filter whose box in the
/// document is `area`, drawn under `fit` on what is `around` large, as
/// resvg makes it: whole pixels widened by 2 each side, no larger than
/// that.
fn layer_pixels(
    area: NonZeroRect,
    fit: Transform,
    around: (f64, f64),
) -> (f64, f64) {
    let Some(shown) = area.transform(fit) else {
        return (0.0, 0.0);
    };
    // Its edges are rounded out to whole pixels, a pixel more at most.
    (
        (f64::from(shown.width()).ceil() + 5.0).min(around.0),
        (f64::from(shown.height()).ceil() + 5.0).min(around.1),
    )
}

/// The size of the layer of a group with filters whose region, in its
/// units, is `region`, and which `abs` takes to the drawing's pixels, as
/// resvg makes it: the region scaled as `abs` scales each axis, unturned,
/// in whole pixels, one at least; no larger than `reach`, what it is drawn
/// on bounds filtered layers to, turned back as `abs` turns, its edges
/// rounded out. Gives that turned reach too: it bounds the filtered
/// layers drawn on this one. A transform that flattens it gives nothing.
fn filtered_pixels(
    region: (f32, f32),
    abs: Transform,
    reach: (f64, f64),
) -> (f64, f64, (f64, f64)) {
    let (a, b, c, d) = (
        f64::from(abs.sx),
        f64::from(abs.ky),
        f64::from(abs.kx),
        f64::from(abs.sy),
    );
    let (dx, dy) = scales(abs);
    let det = (a * d - b * c).abs();
    if !(det > 0.0 && det.is_finite()) {
        return (0.0, 0.0, (0.0, 0.0));
    }
    // The inverse of the turn taken off, `abs` with its axes made unit
    // length, holds `dx d, dx c` and `dy b, dy a` over the determinant: the
    // reach's corners under it span this much each way.
    let turned = (
        (dx * (d.abs() * reach.0 + c.abs() * reach.1) / det).ceil() + 1.0,
        (dy * (b.abs() * reach.0 + a.abs() * reach.1) / det).ceil() + 1.0,
    );
    (
        (f64::from(region.0) * dx).ceil().max(1.0).min(turned.0),
        (f64::from(region.1) * dy).ceil().max(1.0).min(turned.1),
        turned,
    )
}

/// The bytes of the fonts the text of `tree` and of the SVG pictures in it
/// is set in: usvg keeps each font a document's text uses, copied whole,
/// as long as the document lives (a picture copied over and over shares
/// its copies).
fn font_bytes(tree: &usvg::Tree) -> f64 {
    /// What a look through a document has found.
    #[derive(Default)]
    struct Found {
        /// The fonts' bytes, each copy once.
        copies: HashSet<*const u8>,
        bytes: f64,
        /// The groups drawn from elsewhere (a pattern's, a mask's, a clip
        /// path's) looked through already: looked through once, however
        /// many times they are drawn.
        seen: HashSet<*const usvg::Group>,
    }
    fn gather(
        tree: &usvg::Tree,
        group: &usvg::Group,
        depth: u32,
        found: &mut Found,
    ) {
        for node in group.children() {
            match node {
                usvg::Node::Text(text) => {
                    let glyphs = text
                        .layouted()
                        .iter()
                        .flat_map(|span| &span.positioned_glyphs);
                    for glyph in glyphs {
                        let Some(font) = tree.font(glyph.font) else {
                            continue;
                        };
                        let copy = Arc::as_ptr(&font.data).cast::<u8>();
                        if found.copies.insert(copy) {
                            found.bytes += font.as_bytes().len() as f64;
                        }
                    }
                    continue;
                }
                // A picture's text has its own document's fonts.
                usvg::Node::Image(image) => {
                    if let usvg::ImageKind::SVG(nested) = image.kind()
                        && depth < MAX_EMBEDDING
                    {
                        gather(nested, nested.root(), depth + 1, found);
                    }
                    continue;
                }
                usvg::Node::Group(child) => gather(tree, child, depth, found),
                usvg::Node::Path(_) => {}
            }
            node.subroots(|root| {
                if found.seen.insert(root) {
                    gather(tree, root, depth, found);
                }
            });
        }
    }
    let mut found = Found::default();
    gather(tree, tree.root(), 0, &mut found);
    found.bytes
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
