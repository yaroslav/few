//! Image blocks: where the pixels come from and how an image fits the screen.

use std::fmt;
use std::num::NonZeroU32;
use std::ops::ControlFlow;
use std::sync::Arc;

use crate::formed::MIN_TEXT_COLS;
use crate::layout::{Layout, LayoutOpts, Row};
use crate::search::Cancel;

/// Pixels per terminal cell, width and height, assumed when the terminal
/// does not tell its cell size.
pub const FALLBACK_CELL_PX: (u16, u16) = (8, 16);

/// A decoded image: RGBA, 8 bits per channel, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes.
    pub pixels: Vec<u8>,
}

/// A picture decoded whole: upright, at its own size (see
/// [`ImageSource::whole_px`]), 8-bit RGBA. Kept, it is drawn at any size
/// without decoding it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    /// Its pixels.
    pub image: Arc<RgbaImage>,
    /// No pixel sees through (the file has no alpha): resizing it needs no
    /// copy with its colours multiplied by their alpha. `false` when
    /// unknown.
    pub opaque: bool,
}

/// How [`ImageSource::render`] decodes a picture for a drawing of a size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoding {
    /// Whole, at its own size ([`ImageSource::whole_px`]), whatever the
    /// drawing's: what it decodes can be kept.
    Whole,
    /// At a size of its own below that: decoding it whole costs more than
    /// this drawing does.
    Smaller,
    /// From vectors, at each size: there is nothing to keep.
    Drawn,
}

/// Why an image could not be produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageError(pub String);

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImageError {}

/// How many times a moving picture plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loops {
    /// Over and over.
    Forever,
    /// This many times, then it rests on its last frame.
    Times(NonZeroU32),
}

/// One frame of a moving picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnimationFrame {
    /// Its pixels.
    pub image: RgbaImage,
    /// How long it shows before the next one, in milliseconds.
    pub delay_ms: u32,
}

/// What reading a moving picture's frames found: how many there are and
/// how many times they play.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Animation {
    /// How many frames it has; at least two.
    pub frames: u32,
    /// How many times they play.
    pub loops: Loops,
}

/// Takes the frames of a moving picture, one at a time and in order, and
/// says how many bytes it keeps of each (they count against the memory
/// the frames are read within), or that it wants no more: then no other
/// frame is read. It runs on a thread of the source's.
pub type FrameSink =
    Box<dyn FnMut(AnimationFrame) -> ControlFlow<(), u64> + Send>;

/// A moving picture's own file, for a terminal that decodes and plays it
/// itself.
#[derive(Clone)]
pub struct AnimatedFile {
    /// The file's bytes, as they are; `None` for a file longer than was
    /// taken, which is neither decoded nor held.
    pub bytes: Option<Arc<[u8]>>,
    /// How many frames it has; at least two.
    pub frames: u32,
}

impl fmt::Debug for AnimatedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnimatedFile")
            .field("bytes", &self.bytes.as_ref().map(|b| b.len()))
            .field("frames", &self.frames)
            .finish()
    }
}

/// Where an image's pixels come from.
pub trait ImageSource: Send + Sync {
    /// Width and height in pixels, as shown (orientation already applied).
    /// Cheap: no decoding.
    fn size_px(&self) -> (u32, u32);

    /// A short name of the file format, such as `"png"`.
    fn format(&self) -> &'static str;

    /// The size its file says the picture is, when that is past what few
    /// decodes: [`size_px`](ImageSource::size_px) is then 1 by 1, so the
    /// claim never reaches the layout, and what is said of the picture
    /// names this size instead. `None` within the limits, and by default.
    fn claimed_px(&self) -> Option<(u32, u32)> {
        None
    }

    /// The image scaled to exactly `target_px`. A moving picture's is its
    /// first frame.
    ///
    /// # Errors
    /// When the image cannot be decoded.
    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError>;

    /// Whether [`render`](ImageSource::render) draws the picture
    /// `target_px` large at its best within the memory a drawing may take:
    /// resized smoothly, or, enlarged three times or more each way, with
    /// each of its pixels a square block; drawn from vectors, at that size.
    /// When it doesn't, `render` resizes it more plainly, in less memory,
    /// or says it is too large; a terminal that paints the drawing as it is
    /// (sixel) shows such a picture smaller instead. Cheap: no decoding. By
    /// default, yes.
    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        let _ = target_px;
        true
    }

    /// Whether the picture is drawn from vectors, so that a render at any
    /// size is as sharp as at its own (an SVG's). By default, no.
    fn scalable(&self) -> bool {
        false
    }

    /// Whether [`render`](ImageSource::render) draws the picture
    /// `target_px` large within the limits its drawings keep to: the most
    /// pixels a side, and the memory a drawing may take, its resize
    /// included. Cheap: no decoding. By default, only at its own size or
    /// smaller each way.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        let (width, height) = self.size_px();
        target_px.0 <= width && target_px.1 <= height
    }

    /// Whether the picture may move, as far as its format tells without
    /// decoding (a GIF may; a JPEG never does): its frames are read only
    /// then. A source that gives frames says yes. By default, no.
    fn can_move(&self) -> bool {
        false
    }

    /// Reads the frames of a moving picture, handing each, drawn exactly
    /// `target_px` large as [`render`](ImageSource::render) draws, with its
    /// delay, to `each` as soon as it is read: no frame waits for the
    /// others, and none is held once handed over. What `each` keeps counts
    /// against the memory the frames are read within, with what reading
    /// the next one takes. Gives how many frames there are, as the file
    /// counts them, and how many times they play; when `each` wants no
    /// more, the reading stops there and gives the same. Reading them may
    /// take a while: the first frame, `render`'s, never waits for them.
    ///
    /// `None` for a still picture, one of a single frame, one whose frames
    /// are past the limits its format keeps to or can't all be read, and
    /// once `cancel` trips: its first frame is all it shows, and what
    /// `each` was handed is to be dropped (one more frame may still reach
    /// it after a reading given up for taking too long). By default, `None`.
    fn frames(
        &self,
        target_px: (u32, u32),
        cancel: &Cancel,
        each: FrameSink,
    ) -> Option<Animation> {
        let _ = (target_px, cancel, each);
        None
    }

    /// A moving picture's own file, for a terminal that decodes and plays
    /// it itself, once its frames are known to keep to the limits
    /// [`frames`](ImageSource::frames) keeps to (so a terminal is never
    /// sent a file it can't hold), and its length is one `takes`: a longer
    /// file is neither decoded nor held, only its frames counted. `None`
    /// whenever `frames` would be, and for a picture its file shows
    /// turned. By default, `None`.
    fn animated_file(
        &self,
        cancel: &Cancel,
        takes: &dyn Fn(u64) -> bool,
    ) -> Option<AnimatedFile> {
        let _ = (cancel, takes);
        None
    }

    /// How [`render`](ImageSource::render) decodes the picture for a
    /// drawing `target_px` large: whole, at a size of its own below the
    /// picture's, or drawn from vectors. Cheap: no decoding. By default,
    /// drawn.
    fn decoding(&self, target_px: (u32, u32)) -> Decoding {
        let _ = target_px;
        Decoding::Drawn
    }

    /// The size [`decode_whole`](ImageSource::decode_whole) gives the
    /// picture at: its own, [`size_px`](ImageSource::size_px), by default.
    /// A source drawn larger than it shows at 100% to keep all it holds (a
    /// scanned page, at its scan's resolution) says so. Cheap: no decoding.
    fn whole_px(&self) -> (u32, u32) {
        self.size_px()
    }

    /// The picture decoded whole, upright, at
    /// [`whole_px`](ImageSource::whole_px), within the limits and the time
    /// its drawings keep to (that size counted as the drawing): to keep,
    /// and draw at any size without decoding it again. Asked only when
    /// [`decoding`](ImageSource::decoding) is not [`Decoding::Drawn`]. By
    /// default there is nothing to decode.
    ///
    /// # Errors
    /// When it can't be decoded, as `render` would say.
    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        Err(ImageError("the picture is drawn, not decoded".to_owned()))
    }

    /// The parts of the picture its drawings leave blank now, each with why:
    /// a spread of a comic whose one page can't be drawn draws the other, and
    /// its half says why. None by default: a picture that can't be drawn
    /// fails its drawing.
    fn unshown(&self) -> Vec<Unshown> {
        Vec::new()
    }
}

/// A part of a picture its drawings leave blank, and why: its share of the
/// picture's width, from `from` to `to` (0 at its left edge, 1 at its right).
#[derive(Clone, Debug, PartialEq)]
pub struct Unshown {
    /// Where it starts, as a share of the width.
    pub from: f32,
    /// Where it ends, as a share of the width.
    pub to: f32,
    /// Why it is blank, for people.
    pub why: String,
}

/// A block that shows an image.
#[derive(Clone)]
pub struct ImageBlock {
    /// Where the pixels come from.
    pub source: Arc<dyn ImageSource>,
    /// What it is among the blocks around it: how it fits, and whether
    /// margins go with it.
    pub kind: ImageKind,
}

/// What an image block is among the blocks around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageKind {
    /// A picture: fitted by [`zoomed_fit`], with no margins.
    #[default]
    Picture,
    /// A page of a document of pages: fitted by [`page_fit`], with its
    /// [`PageMargins`]' blank rows above it and below, so pages one after
    /// another have twice that between them.
    Page,
    /// A picture among a document's lines (an HTML page's): fitted by
    /// [`image_fit`] at its browser size in the columns `indent` leaves, from
    /// its left edge (never centred), and never zoomed. An indent leaves it
    /// 16 columns at least, or half a narrower text, as a lead leaves the
    /// text of a line; a deeper one is cut.
    Inline {
        /// The columns before it: a list's or a quote's indent.
        indent: u16,
    },
    /// A book's cover: fitted by [`cover_fit`], whole on the first screen
    /// (the text rows [`PageMargins::screen_rows`] gives) and centred, and
    /// zoomed as a picture is.
    Cover,
}

/// Where a book's drawn units sit in the text, in the options it is laid out
/// under (see [`LayoutOpts::page_margins`]): the blank space round each page
/// of a document of pages, [`rows`](PageMargins::rows) above a page and below
/// it and [`cols`](PageMargins::cols) either side of the column pages are
/// fitted to; and the text rows a book's cover, or a comic's page, fits whole
/// in ([`screen_rows`](PageMargins::screen_rows), 0 where nothing does: a
/// PDF's pages, a book without a cover).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PageMargins {
    /// The rows in the low byte, the columns in the next, the screen's rows
    /// in the high half: one word, which the layout cache compares in one
    /// step on every lookup.
    pub(crate) packed: u32,
}

impl PageMargins {
    /// `rows` blank rows above each page and below it, `cols` blank columns
    /// either side; nothing fitted to the screen.
    #[must_use]
    pub const fn new(rows: u8, cols: u8) -> PageMargins {
        PageMargins {
            packed: rows as u32 | (cols as u32) << 8,
        }
    }

    /// These margins with a book's cover (see [`cover_fit`]), or a comic's
    /// page (see [`page_fit`]), fitted whole in `rows` text rows; with 0 a
    /// cover fits as [`image_fit`] fits a picture, and a page fits the
    /// column's width.
    #[must_use]
    pub const fn with_screen_rows(self, rows: u16) -> PageMargins {
        PageMargins {
            packed: self.packed & 0xFFFF | (rows as u32) << 16,
        }
    }

    /// The text rows a book's cover, or a comic's page, fits whole in; 0
    /// where nothing does.
    #[must_use]
    pub const fn screen_rows(self) -> u16 {
        (self.packed >> 16) as u16
    }

    /// The blank rows above a page and below it.
    #[must_use]
    pub const fn rows(self) -> u8 {
        self.packed as u8
    }

    /// The blank columns either side of the column pages are fitted to.
    #[must_use]
    pub const fn cols(self) -> u8 {
        (self.packed >> 8) as u8
    }
}

/// A blank row above and below each page, two columns either side.
impl Default for PageMargins {
    fn default() -> PageMargins {
        PageMargins::new(1, 2)
    }
}

impl fmt::Debug for PageMargins {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageMargins")
            .field("rows", &self.rows())
            .field("cols", &self.cols())
            .field("screen_rows", &self.screen_rows())
            .finish()
    }
}

impl ImageBlock {
    /// How it sits under `opts`: as [`zoomed_fit`] fits a picture, as
    /// [`page_fit`] a page, as [`cover_fit`] a book's cover, and a picture
    /// among lines as [`ImageKind::Inline`] says. The one answer its layout,
    /// its drawing and its zoom go by.
    #[must_use]
    pub fn fit(&self, opts: &LayoutOpts) -> ImageFit {
        let (size, cell, cols, scale, zoom) = (
            self.source.size_px(),
            opts.cell_px,
            opts.width,
            opts.image_scale,
            opts.image_zoom,
        );
        match self.kind {
            ImageKind::Picture => zoomed_fit(size, cell, cols, scale, zoom),
            ImageKind::Page => {
                page_fit(size, cell, cols, scale, zoom, opts.page_margins)
            }
            ImageKind::Cover => cover_fit(
                size,
                cell,
                cols,
                opts.page_margins.screen_rows(),
                scale,
                zoom,
            ),
            ImageKind::Inline { indent } => {
                // An indent leaves the picture what a lead leaves text: a
                // deep indent in a narrow window is cut.
                let cols = cols.max(1);
                let indent =
                    indent.min(cols - MIN_TEXT_COLS.min(cols.div_ceil(2)));
                ImageFit {
                    left: indent,
                    ..image_fit(size, cell, cols - indent, scale)
                }
            }
        }
    }

    /// The row of the picture, fitted as `fit`, that layout row `row` shows:
    /// `None` in a page's margin rows and past the last row.
    #[must_use]
    pub fn image_row(&self, row: usize, fit: &ImageFit) -> Option<u32> {
        let row = u32::try_from(row).ok()?.checked_sub(fit.top)?;
        (row < fit.rows).then_some(row)
    }
}

impl fmt::Debug for ImageBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageBlock")
            .field("format", &self.source.format())
            .field("size_px", &self.source.size_px())
            .field("kind", &self.kind)
            .finish()
    }
}

/// Two image blocks are equal when they share one source and are of one kind.
impl PartialEq for ImageBlock {
    fn eq(&self, other: &ImageBlock) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.kind == other.kind
    }
}

/// How an image sits on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageFit {
    /// Columns the image covers (at least 1).
    pub cols: u16,
    /// Rows the image covers, rounded up (at least 1); not bounded by the
    /// screen height.
    pub rows: u32,
    /// Blank columns left of the image, which centre it.
    pub left: u16,
    /// Blank rows above the image, and as many below it: a page's margin
    /// rows; none for a picture.
    pub top: u32,
    /// The size to render it at, in pixels: never above its own size, so
    /// the terminal enlarges it to `shown`.
    pub px: (u32, u32),
    /// The size it is shown at, in the terminal's pixels.
    pub shown: (u32, u32),
}

/// Fits an image of `size_px` into `cols` columns of `cell_px`-sized cells
/// on a display of `scale` (its pixels per point, as a browser counts them).
///
/// An image is shown at `scale` times its size in pixels when that fits the
/// width; a wider one shrinks to the width, keeping its proportions. Height
/// never limits it: a tall image is taller than the screen and scrolls. It
/// is rendered at the size shown, but never above its own size: the
/// terminal enlarges it. A cell size of 0 in either direction means unknown
/// and counts as [`FALLBACK_CELL_PX`]; a scale of 0 counts as 1.
#[must_use]
pub fn image_fit(
    size_px: (u32, u32),
    cell_px: (u16, u16),
    cols: u16,
    scale: u8,
) -> ImageFit {
    let (cw, ch) = cell_size(cell_px);
    let scale = u64::from(scale.max(1));
    let cols = cols.max(1);
    let (w, h) = (u64::from(size_px.0.max(1)), u64::from(size_px.1.max(1)));
    let avail = u64::from(cols) * cw;
    let (sw, sh) = if scale * w <= avail {
        (scale * w, scale * h)
    } else {
        (avail, (h * avail / w).max(1))
    };
    let (pw, ph) = if sw >= w { (w, h) } else { (sw, sh) };
    // `sw` is at most `cols * cw`, so the columns fit a `u16`.
    let used = sw.div_ceil(cw) as u16;
    ImageFit {
        cols: used,
        rows: clamp(sh.div_ceil(ch)),
        left: (cols - used) / 2,
        top: 0,
        px: (pw as u32, ph as u32),
        shown: (clamp(sw), clamp(sh)),
    }
}

/// How large a picture is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ImageZoom {
    /// Fitted to the text, as [`image_fit`] fits it.
    #[default]
    Fit,
    /// This percentage of the size a browser shows it at, its pixels times
    /// the display's scale, whatever the width of the text.
    Percent(u16),
}

/// Fits an image of `size_px` to `cols` columns of `cell_px`-sized cells on
/// a display of `scale` at `zoom`.
///
/// [`ImageZoom::Fit`] is [`image_fit`]. At [`ImageZoom::Percent`] each side
/// is shown that percentage of `scale` times its size in pixels, to the
/// nearest pixel (halves up) and at least one, however wide the text: one
/// narrower than the text is centred, a wider one starts at its left edge.
/// Its columns stop at what a `u16` holds. It is rendered at its own size
/// only when shown at least that large on both sides (the terminal enlarges
/// it), else at the size shown. The cell size, the scale and the columns
/// fall back as `image_fit`'s do.
#[must_use]
pub fn zoomed_fit(
    size_px: (u32, u32),
    cell_px: (u16, u16),
    cols: u16,
    scale: u8,
    zoom: ImageZoom,
) -> ImageFit {
    let ImageZoom::Percent(percent) = zoom else {
        return image_fit(size_px, cell_px, cols, scale);
    };
    let (cw, ch) = cell_size(cell_px);
    let scale = u64::from(scale.max(1));
    let (w, h) = (size_px.0.max(1), size_px.1.max(1));
    // At most `u32::MAX × u8::MAX × u16::MAX`: well within a `u64`.
    let side = |px: u32| {
        clamp(
            ((u64::from(px) * scale * u64::from(percent) + 50) / 100).max(1),
        )
    };
    let shown = (side(w), side(h));
    let used =
        u16::try_from(u64::from(shown.0).div_ceil(cw)).unwrap_or(u16::MAX);
    // Rendered at its own size only when shown at least that large each
    // way: a side rounded up to its own size may go with one shown smaller.
    let px = if shown.0 >= w && shown.1 >= h {
        (w, h)
    } else {
        shown
    };
    ImageFit {
        cols: used,
        rows: clamp(u64::from(shown.1).div_ceil(ch)),
        left: cols.max(1).saturating_sub(used) / 2,
        top: 0,
        px,
        shown,
    }
}

/// Fits a book's cover of `size_px` to `cols` columns and `rows` text rows of
/// `cell_px`-sized cells on a display of `scale`, at `zoom`.
///
/// At [`ImageZoom::Fit`] it is the largest size keeping its shape that fits
/// both the columns and the rows, so it is whole on the first screen and
/// about a screen tall, and centred in the text; it is rendered at no more
/// than its own size (`px`), the terminal enlarging a smaller one, as
/// [`zoomed_fit`] does. At [`ImageZoom::Percent`] it is as [`zoomed_fit`]
/// sizes a picture: centred when narrower than the text, from its left edge
/// when wider. With `rows` 0 (no screen told) it fits as [`image_fit`] fits a
/// picture. The cell size and the columns fall back as `image_fit`'s do.
#[must_use]
pub fn cover_fit(
    size_px: (u32, u32),
    cell_px: (u16, u16),
    cols: u16,
    rows: u16,
    scale: u8,
    zoom: ImageZoom,
) -> ImageFit {
    if rows == 0 || zoom != ImageZoom::Fit {
        return zoomed_fit(size_px, cell_px, cols, scale, zoom);
    }
    let (cw, ch) = cell_size(cell_px);
    let cols = cols.max(1);
    let (w, h) = (u64::from(size_px.0.max(1)), u64::from(size_px.1.max(1)));
    let (wide, tall) = (u64::from(cols) * cw, u64::from(rows) * ch);
    // The side that binds: the height when the cover is taller than the
    // screen's shape.
    let (sw, sh) = if w * tall <= h * wide {
        ((w * tall / h).max(1), tall)
    } else {
        (wide, (h * wide / w).max(1))
    };
    let (pw, ph) = if sw >= w && sh >= h { (w, h) } else { (sw, sh) };
    // `sw` is at most `cols * cw`, so the columns fit a `u16`.
    let used = sw.div_ceil(cw) as u16;
    ImageFit {
        cols: used,
        rows: clamp(sh.div_ceil(ch)),
        left: (cols - used) / 2,
        top: 0,
        px: (clamp(pw), clamp(ph)),
        shown: (clamp(sw), clamp(sh)),
    }
}

/// A page more than this many times as tall as it is wide is a strip (a
/// webtoon's): it fits the column's width at any screen size, and never pairs
/// with another.
pub const STRIP_RATIO: u32 = 2;

/// Fits a page of `size_px` among `cols` text columns of `cell_px`-sized
/// cells on a display of `scale`, at `zoom`, with `margins` round it.
///
/// The page goes in the column the margins leave, [`cols`](PageMargins::cols)
/// each side of it (at least one column, centred in the text when narrower
/// than both margins), with [`rows`](PageMargins::rows) blank rows above it
/// and below (`top`). At [`ImageZoom::Fit`] it is as wide as that column,
/// enlarged as much as it takes: a page is drawn from vectors, so it is sharp
/// at any size. With [`screen_rows`](PageMargins::screen_rows) (a comic's
/// page, read whole) it is no taller either than those rows less its margin
/// rows (one at least): the largest size keeping its shape within both,
/// centred in the column; a strip (taller than [`STRIP_RATIO`] times its
/// width) still fits the column's width. At [`ImageZoom::Percent`] it is as
/// large as [`zoomed_fit`] makes it, centred in the column when narrower,
/// from the column's left edge when wider. `left` counts from the text's left
/// edge, the margin included. It is drawn at the size shown (`px` is
/// `shown`). The cell size and the columns fall back as `image_fit`'s do.
#[must_use]
pub fn page_fit(
    size_px: (u32, u32),
    cell_px: (u16, u16),
    cols: u16,
    scale: u8,
    zoom: ImageZoom,
    margins: PageMargins,
) -> ImageFit {
    let cols = cols.max(1);
    let column = cols.saturating_sub(2 * u16::from(margins.cols())).max(1);
    let margin = (cols - column) / 2;
    let top = u32::from(margins.rows());
    if let ImageZoom::Percent(_) = zoom {
        let zoomed = zoomed_fit(size_px, cell_px, column, scale, zoom);
        return ImageFit {
            left: margin + zoomed.left,
            top,
            px: zoomed.shown,
            ..zoomed
        };
    }
    let (cw, ch) = cell_size(cell_px);
    let (w, h) = (u64::from(size_px.0.max(1)), u64::from(size_px.1.max(1)));
    let screen = margins.screen_rows();
    if screen > 0 && h <= u64::from(STRIP_RATIO) * w {
        return on_one_screen(
            (w, h),
            (cw, ch),
            (column, margin),
            screen,
            margins,
        );
    }
    // At most `u16::MAX × u16::MAX` pixels wide, and `u32::MAX` times that
    // over the width tall: within a `u64`.
    let width = u64::from(column) * cw;
    let height = (h * width / w).max(1);
    let shown = (clamp(width), clamp(height));
    ImageFit {
        cols: column,
        rows: clamp(height.div_ceil(ch)),
        left: margin,
        top,
        px: shown,
        shown,
    }
}

/// A page of `w` by `h` pixels fitted whole on the screen at
/// [`ImageZoom::Fit`]: the largest size keeping its shape within the `column`
/// columns `margin` columns from the text's left edge and the `screen` rows
/// less the margin rows above it and below (one at least), centred in the
/// column, drawn at the size shown.
fn on_one_screen(
    (w, h): (u64, u64),
    (cw, ch): (u64, u64),
    (column, margin): (u16, u16),
    screen: u16,
    margins: PageMargins,
) -> ImageFit {
    let rows = screen.saturating_sub(2 * u16::from(margins.rows())).max(1);
    let (wide, tall) = (u64::from(column) * cw, u64::from(rows) * ch);
    // The side that binds: the height when the page is taller than the room's
    // shape. At most `u32::MAX` times `u16::MAX × u16::MAX` pixels: within a
    // `u64`.
    let (sw, sh) = if w * tall <= h * wide {
        ((w * tall / h).max(1), tall)
    } else {
        (wide, (h * wide / w).max(1))
    };
    // `sw` is at most `column * cw`, so the columns fit a `u16`.
    let used = sw.div_ceil(cw) as u16;
    let shown = (clamp(sw), clamp(sh));
    ImageFit {
        cols: used,
        rows: clamp(sh.div_ceil(ch)),
        left: margin + (column - used) / 2,
        top: u32::from(margins.rows()),
        px: shown,
        shown,
    }
}

/// The cell size, width and height, with [`FALLBACK_CELL_PX`] for an
/// unknown one.
fn cell_size(cell_px: (u16, u16)) -> (u64, u64) {
    let (cw, ch) = if cell_px.0 == 0 || cell_px.1 == 0 {
        FALLBACK_CELL_PX
    } else {
        cell_px
    };
    (u64::from(cw), u64::from(ch))
}

/// `n`, or as much of it as a `u32` holds.
fn clamp(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The rows of an image block under `opts`: one per cell row of the image as
/// it fits, a page's margin rows besides, each named by its index.
pub(crate) fn layout(block: &ImageBlock, opts: &LayoutOpts) -> Layout {
    let fit = block.fit(opts);
    let rows = fit.rows.saturating_add(2 * fit.top);
    Layout::of_rows(
        (0..rows)
            .map(|r| Row {
                start: r,
                end: r + 1,
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a picture lands: columns, rows, left margin, pixels to render
    /// and pixels shown.
    type Placed = (u16, u32, u16, (u32, u32), (u32, u32));

    /// A picture's size in pixels, the cell size, the text's columns and
    /// the display's scale, and where the picture lands.
    type Case = ((u32, u32), (u16, u16), u16, u8, Placed);

    fn fit((cols, rows, left, px, shown): Placed) -> ImageFit {
        ImageFit {
            cols,
            rows,
            left,
            top: 0,
            px,
            shown,
        }
    }

    #[test]
    fn image_fit_shrinks_only_to_the_width_and_survives_degenerate_input() {
        for (size, cell, cols, scale, placed) in fitted() {
            assert_eq!(
                image_fit(size, cell, cols, scale),
                fit(placed),
                "{size:?} {cell:?} {cols} x{scale}"
            );
        }

        {
            let fit = image_fit((0, 0), (10, 20), 0, 1);
            assert_eq!(
                (fit.cols, fit.rows, fit.left, fit.px),
                (1, 1, 0, (1, 1))
            );
            for scale in [1, u8::MAX] {
                let fit =
                    image_fit((u32::MAX, u32::MAX), (1, 1), u16::MAX, scale);
                assert_eq!(fit.cols, u16::MAX);
                assert_eq!(
                    (fit.px.0, fit.shown.0),
                    (u32::from(u16::MAX), u32::from(u16::MAX))
                );
            }
        }
    }

    /// Pictures fitted to the text, and where each lands.
    fn fitted() -> Vec<Case> {
        let at =
            |size, cols, scale, placed| (size, (10, 20), cols, scale, placed);
        vec![
            at((100, 50), 80, 1, (10, 3, 35, (100, 50), (100, 50))),
            at((4000, 2000), 80, 1, (80, 20, 0, (800, 400), (800, 400))),
            // Fits the width, so it keeps its size however tall it is.
            at((400, 8000), 80, 1, (40, 400, 20, (400, 8000), (400, 8000))),
            // An unknown cell size counts as 8 by 16.
            ((80, 32), (0, 0), 20, 1, (10, 2, 5, (80, 32), (80, 32))),
            // One pixel over shrinks; the height rounds down but not below 1.
            at((801, 1), 80, 1, (80, 1, 0, (800, 1), (800, 1))),
            // On a display of scale 2 an image is shown twice its size,
            // rendered at its own size: the terminal enlarges it; wider than
            // the text, as wide as the text, still rendered at its own size.
            at((100, 50), 80, 2, (20, 5, 30, (100, 50), (200, 100))),
            at((500, 100), 80, 2, (80, 8, 0, (500, 100), (800, 160))),
        ]
    }

    #[test]
    fn zoomed_fit_is_a_percentage_of_browser_size_and_survives_any_input() {
        use ImageZoom::Percent;
        // (size in px, cell in px, columns, scale, zoom) -> (cols, rows,
        // left, pixels to render, pixels shown)
        let cases = [
            // Larger than its own size: rendered at it, the terminal
            // enlarges it.
            (
                (100, 50),
                (10, 20),
                40,
                1,
                Percent(200),
                (20, 5, 10, (100, 50), (200, 100)),
            ),
            // Wider than the text at a zoom: never shrunk to it, no margin.
            (
                (4000, 2000),
                (10, 20),
                80,
                1,
                Percent(25),
                (100, 25, 0, (1000, 500), (1000, 500)),
            ),
            // Rounded to the nearest pixel, halves up, and never less than
            // one.
            (
                (30, 30),
                (10, 20),
                40,
                1,
                Percent(75),
                (3, 2, 18, (23, 23), (23, 23)),
            ),
            // An unknown cell size counts as 8 by 16, and a scale of 0 as 1.
            (
                (80, 32),
                (8, 0),
                20,
                0,
                Percent(200),
                (20, 4, 0, (80, 32), (160, 64)),
            ),
        ];
        for (size, cell, cols, scale, zoom, placed) in cases {
            assert_eq!(
                zoomed_fit(size, cell, cols, scale, zoom),
                fit(placed),
                "{size:?} {cell:?} {cols} x{scale} {zoom:?}"
            );
        }
        // The default is the fit to the text.
        for (size, cell, cols, scale, _) in fitted() {
            assert_eq!(
                zoomed_fit(size, cell, cols, scale, ImageZoom::Fit),
                image_fit(size, cell, cols, scale),
                "{size:?} {cell:?} {cols} x{scale}"
            );
        }

        {
            let tiny =
                zoomed_fit((0, 0), (10, 20), 0, 0, ImageZoom::Percent(0));
            assert_eq!(tiny, fit((1, 1, 0, (1, 1), (1, 1))));
            // Past what a `u16` of columns and a `u32` of pixels hold: as
            // many as they hold.
            let huge = zoomed_fit(
                (u32::MAX, u32::MAX),
                (1, 1),
                u16::MAX,
                u8::MAX,
                ImageZoom::Percent(u16::MAX),
            );
            assert_eq!(
                huge,
                fit((
                    u16::MAX,
                    u32::MAX,
                    0,
                    (u32::MAX, u32::MAX),
                    (u32::MAX, u32::MAX)
                ))
            );
            // Columns stop at what a `u16` holds; the rows go on.
            let wide = zoomed_fit(
                (100_000, 10),
                (1, 1),
                80,
                3,
                ImageZoom::Percent(800),
            );
            assert_eq!(
                wide,
                fit((u16::MAX, 240, 0, (100_000, 10), (2_400_000, 240)))
            );
        }

        // A book's cover fits the first screen whole and centred, and zooms
        // as a picture.
        {
            use ImageZoom::Fit;
            // (size in px, columns, text rows, zoom) -> (cols, rows, left,
            // pixels to render, pixels shown), at cells of 10 by 20 px on a
            // display of scale 1.
            let cases = [
                // 80 by 120 px on 80 columns of 22 rows (800 by 440 px): the
                // height binds, 440 px tall and 80 × 440 / 120 = 293 px wide,
                // 30 columns from column 25. Rendered at its own size, the
                // terminal enlarging it.
                ((80, 120), 80, 22, Fit, (30, 22, 25, (80, 120), (293, 440))),
                // 1,200 by 600 px on 40 columns of 22 rows (400 by 440 px):
                // the width binds, 400 px wide and 200 px tall, 10 rows from
                // column 0, rendered at that size.
                (
                    (1200, 600),
                    40,
                    22,
                    Fit,
                    (40, 10, 0, (400, 200), (400, 200)),
                ),
                // At 200% it is twice its own size, whatever the screen: 160
                // by 240 px, 16 columns and 12 rows, centred in the 80
                // columns.
                (
                    (80, 120),
                    80,
                    22,
                    Percent(200),
                    (16, 12, 32, (80, 120), (160, 240)),
                ),
            ];
            for (size, cols, rows, zoom, placed) in cases {
                assert_eq!(
                    cover_fit(size, (10, 20), cols, rows, 1, zoom),
                    fit(placed),
                    "{size:?} {cols}x{rows} {zoom:?}"
                );
            }
            // With no screen told it fits as a picture fits the text.
            for (size, cell, cols, scale, _) in fitted() {
                assert_eq!(
                    cover_fit(size, cell, cols, 0, scale, Fit),
                    image_fit(size, cell, cols, scale),
                    "{size:?} {cell:?} {cols} x{scale}"
                );
            }
        }
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn the_fit_stays_inside_the_width_and_keeps_proportions(
                w in 1u32..100_000,
                h in 1u32..100_000,
                cw in 1u16..64,
                ch in 1u16..64,
                cols in 1u16..400,
                scale in 1u8..=3,
            ) {
                let fit = image_fit((w, h), (cw, ch), cols, scale);
                let s = u64::from(scale);
                let (shown, px) = (fit.shown, fit.px);
                prop_assert!(fit.cols >= 1 && fit.cols <= cols);
                prop_assert!(fit.rows >= 1);
                prop_assert!(
                    u32::from(fit.left) + u32::from(fit.cols)
                        <= u32::from(cols)
                );
                // Shown no wider than the text, nor larger than `scale`
                // times.
                prop_assert!(shown.0 <= u32::from(cols) * u32::from(cw));
                prop_assert!(u64::from(shown.0) <= s * u64::from(w));
                prop_assert!(u64::from(shown.1) <= s * u64::from(h));
                // Rendered never above its own size nor what is shown, and
                // only below its own size when shown smaller.
                prop_assert!(
                    px.0 <= w
                        && px.1 <= h
                        && px.0 <= shown.0
                        && px.1 <= shown.1
                );
                prop_assert!(px == shown || px == (w, h));
                // The box of cells covers what is shown, with less than a
                // cell spare.
                prop_assert!(
                    u64::from(fit.cols) * u64::from(cw) >= u64::from(shown.0)
                );
                prop_assert!(
                    u64::from(fit.cols - 1) * u64::from(cw)
                        < u64::from(shown.0)
                );
                prop_assert!(
                    u64::from(fit.rows) * u64::from(ch) >= u64::from(shown.1)
                );
                prop_assert!(
                    u64::from(fit.rows - 1) * u64::from(ch)
                        < u64::from(shown.1)
                );
                // Aspect ratio kept to within a pixel of rounding.
                for (x, y) in [shown, px] {
                    let (a, b) = (
                        u128::from(x) * u128::from(h),
                        u128::from(y) * u128::from(w),
                    );
                    prop_assert!(a.abs_diff(b) <= u128::from(w.max(h)));
                }
            }

            #[test]
            fn a_zoomed_fit_covers_what_it_shows_and_keeps_its_shape(
                w in 1u32..20_000,
                h in 1u32..20_000,
                cw in 1u16..64,
                ch in 1u16..64,
                cols in 1u16..400,
                scale in 1u8..=3,
                p in 1u16..=1000,
                q in 1u16..=1000,
            ) {
                let at = |p| {
                    zoomed_fit(
                        (w, h),
                        (cw, ch),
                        cols,
                        scale,
                        ImageZoom::Percent(p),
                    )
                };
                let fit = at(p);
                let (shown, px) = (fit.shown, fit.px);
                // Each side is `side × scale × p / 100` to the nearest
                // pixel, halves up, and at least a pixel.
                for (side, got) in [(w, shown.0), (h, shown.1)] {
                    let hundredths =
                        u64::from(side) * u64::from(scale) * u64::from(p);
                    let got = u64::from(got) * 100;
                    if hundredths >= 50 {
                        prop_assert!(
                            got <= hundredths + 50 && got + 50 > hundredths
                        );
                    } else {
                        prop_assert_eq!(got, 100);
                    }
                }
                // 100% is the picture's pixels times the display's scale.
                let s = u32::from(scale);
                prop_assert_eq!(at(100).shown, (w * s, h * s));
                // A larger zoom shows it no smaller either way.
                let (smaller, larger) =
                    (at(p.min(q)).shown, at(p.max(q)).shown);
                prop_assert!(smaller.0 <= larger.0 && smaller.1 <= larger.1);
                // The box of cells covers what is shown with less than a
                // cell spare; only the columns stop, at what a `u16` holds.
                prop_assert!(fit.cols >= 1 && fit.rows >= 1);
                prop_assert!(
                    u64::from(fit.cols - 1) * u64::from(cw)
                        < u64::from(shown.0)
                );
                if fit.cols < u16::MAX {
                    prop_assert!(
                        u64::from(fit.cols) * u64::from(cw)
                            >= u64::from(shown.0)
                    );
                }
                prop_assert!(
                    u64::from(fit.rows) * u64::from(ch) >= u64::from(shown.1)
                );
                prop_assert!(
                    u64::from(fit.rows - 1) * u64::from(ch)
                        < u64::from(shown.1)
                );
                // Centred in the text when narrower, the margins at most a
                // column apart; flush left when wider.
                if fit.cols <= cols {
                    prop_assert!(
                        u32::from(fit.left) + u32::from(fit.cols)
                            <= u32::from(cols)
                    );
                    let right = cols - fit.cols - fit.left;
                    prop_assert!(fit.left <= right && right <= fit.left + 1);
                } else {
                    prop_assert_eq!(fit.left, 0);
                }
                // Rendered never above its own size nor what is shown, and
                // either at its own size or at the size shown.
                prop_assert!(
                    px.0 <= w
                        && px.1 <= h
                        && px.0 <= shown.0
                        && px.1 <= shown.1
                );
                prop_assert!(px == shown || px == (w, h));
                // Aspect ratio kept to within a pixel of rounding.
                for (x, y) in [shown, px] {
                    let (a, b) = (
                        u128::from(x) * u128::from(h),
                        u128::from(y) * u128::from(w),
                    );
                    prop_assert!(a.abs_diff(b) <= u128::from(w.max(h)));
                }
            }
        }
    }
}
