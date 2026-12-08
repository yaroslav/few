//! A page as a picture: drawn by djvu-rs from a copy of the page, a scan's
//! mask at the page's own size and brought to the size asked smoothly,
//! anything else at the size asked, on a drawing thread waited for only so
//! long, once few's plan says it may be.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use djvu_rs::djvu_render::{
    CancelToken, RenderError, RenderOptions, RenderRequest, Resampling,
};
use few_doc::{Decoded, ImageError, ImageSource, RgbaImage};
use few_fmt_image::deadline::{self, DEADLINE, Late};
use few_fmt_image::draw_from;

use crate::file::{DjvuFile, Parse};
use crate::plan::{self, Layers, MAX_LAYER_BYTES, WORK_BUDGET};

/// A page of a DjVu as a picture. At 100% it is as large as a browser shows
/// paper, 96 pixels to the inch, as a PDF's page is; it is drawn at the size
/// it is shown, a scan's own pixels brought to it, so it is as sharp at any
/// size djvu-rs draws.
pub struct DjvuPageImage {
    file: Arc<DjvuFile>,
    page: u32,
    size_px: (u32, u32),
    /// The smallest drawing of this page that took too long.
    late: Late,
    /// How long a drawing is waited for.
    deadline: Duration,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

/// What a test runs on the drawing thread first, given the size djvu-rs draws
/// the page at.
#[cfg(feature = "test-support")]
type Hook = Arc<dyn Fn((u32, u32)) + Send + Sync>;

impl DjvuPageImage {
    /// Page `page` (from 0) of `file`; `None` past its last page.
    #[must_use]
    pub fn new(file: Arc<DjvuFile>, page: u32) -> Option<DjvuPageImage> {
        if page >= file.count() {
            return None;
        }
        Some(DjvuPageImage {
            size_px: size_px(file.size_pt(page)),
            file,
            page,
            late: Late::new(),
            deadline: DEADLINE,
            #[cfg(feature = "test-support")]
            hook: None,
        })
    }

    /// Waits `deadline` for a drawing instead of the usual time, and runs
    /// `hook` first on the drawing thread, given the size djvu-rs draws the
    /// page at.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_hook(
        mut self,
        deadline: Duration,
        hook: impl Fn((u32, u32)) + Send + Sync + 'static,
    ) -> DjvuPageImage {
        self.deadline = deadline;
        self.hook = Some(Arc::new(hook));
        self
    }

    /// What drawing the page `target_px` large is planned to hold at most,
    /// the drawing included, as few plans it before drawing.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn planned(&self, target_px: (u32, u32)) -> u64 {
        let size = drawn_size(target_px);
        let drawn = self.drawn_at(size);
        let parse = self.file.parse();
        let layers = self.file.layers(&parse, self.page);
        let decoded = self.decoded(&parse, layers);
        layers.bytes(self.stored_width(drawn), decoded)
            + resize_bytes(drawn, size)
            + drawing(drawn)
    }

    /// The size djvu-rs draws the page at for a drawing `size` large: the
    /// page's own, for a page with a bilevel mask (a scan's letters) that the
    /// plan allows at its own size and that has never taken too long there;
    /// else that size. djvu-rs draws a mask exactly at its own size but puts
    /// its shapes a few per cent off at any other (wider, taller, cut off at
    /// an edge); drawn whole and brought to the size asked smoothly, a page
    /// looks as DjVuLibre draws it. A page with no mask is drawn as asked.
    fn drawn_at(&self, size: (u32, u32)) -> (u32, u32) {
        let own = self.file.pixels(self.page);
        let bilevel =
            self.file.layers(&self.file.parse(), self.page).bilevel();
        if bilevel
            && size != own
            && !self.late.covers(deadline::area(own))
            && self.planned_refusal(own, size).is_none()
        {
            own
        } else {
            size
        }
    }

    /// The width a drawing `size` large has as the page is stored: its height
    /// when the page is turned a quarter.
    fn stored_width(&self, (width, height): (u32, u32)) -> u32 {
        if self.file.across(self.page) {
            height
        } else {
            width
        }
    }

    /// Whether `parse` holds the shared dictionary `layers` draw with decoded
    /// already.
    fn decoded(&self, parse: &Parse, layers: &Layers) -> bool {
        layers.dictionary().is_some_and(|id| parse.decoded(id))
    }

    /// Why a drawing `size` large isn't made, from what the page's layers'
    /// headers say, at the size djvu-rs draws it at: its size, what it would
    /// hold besides the drawing (and bringing it down to `size`), and the
    /// work it would take.
    fn refusal(&self, size: (u32, u32)) -> Option<ImageError> {
        plan::size_refusal(size)
            .or_else(|| self.planned_refusal(self.drawn_at(size), size))
    }

    /// Why djvu-rs doesn't draw the page `drawn` large for a drawing `size`
    /// large.
    fn planned_refusal(
        &self,
        drawn: (u32, u32),
        size: (u32, u32),
    ) -> Option<ImageError> {
        if let Some(refusal) = plan::size_refusal(drawn) {
            return Some(refusal);
        }
        let parse = self.file.parse();
        let layers = self.file.layers(&parse, self.page);
        let width = self.stored_width(drawn);
        let bytes = layers.bytes(width, self.decoded(&parse, layers))
            + resize_bytes(drawn, size);
        if bytes > MAX_LAYER_BYTES {
            return Some(plan::too_large());
        }
        (layers.work(width) > WORK_BUDGET).then(plan::too_slow)
    }

    /// The page drawn `at` that size by djvu-rs and brought to `size`.
    fn drawn(
        &self,
        at: (u32, u32),
        size: (u32, u32),
    ) -> Result<RgbaImage, ImageError> {
        if let Some(refusal) = plan::size_refusal(size)
            .or_else(|| self.planned_refusal(at, size))
        {
            return Err(refusal);
        }
        let parse = self.file.parse();
        let dictionary = self
            .file
            .layers(&parse, self.page)
            .dictionary()
            .map(Box::<str>::from);
        let drawing_parse = Arc::clone(&parse);
        let page = self.page as usize;
        let across = self.file.across(self.page);
        let cancel = CancelToken::new();
        let stop = cancel.clone();
        #[cfg(feature = "test-support")]
        let hook = self.hook.clone();
        let drawn = deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            deadline::area(at),
            move || {
                #[cfg(feature = "test-support")]
                if let Some(hook) = hook {
                    hook(at);
                }
                few_doc::catch_panic(|| {
                    let drawn = draw(&drawing_parse, page, at, across, stop)?;
                    brought_to(drawn, size)
                })
                .unwrap_or_else(|_| Err(damaged()))
            },
        );
        // A drawing given up on stops before it composes the page.
        cancel.cancel();
        // Here, not on the drawing thread: parsing the file again may take a
        // while, and the drawing is done. A drawing that failed may have
        // decoded the dictionary too.
        if let Some(dictionary) = dictionary {
            self.file.decoded(&parse, &dictionary);
        }
        drawn
    }
}

/// The size in pixels of a page `points` large: as large as a browser shows
/// it at 100%, 96 pixels to an inch of 72 points, rounded, at least one.
pub(crate) fn size_px((width, height): (f32, f32)) -> (u32, u32) {
    let px = |points: f32| {
        (f64::from(points) * 96.0 / 72.0).round().max(1.0) as u32
    };
    (px(width), px(height))
}

/// The size a page is drawn at, asked for `target_px`: at least a pixel each
/// way.
fn drawn_size(target_px: (u32, u32)) -> (u32, u32) {
    (target_px.0.max(1), target_px.1.max(1))
}

/// What bringing a drawing `drawn` large to `size` holds besides the drawing:
/// the resize's pass between its two directions and its weights, and the
/// picture it makes (as few-fmt-image counts a smooth resize). Nothing when
/// it is drawn at that size.
fn resize_bytes(drawn: (u32, u32), size: (u32, u32)) -> u64 {
    if drawn == size {
        return 0;
    }
    let (dw, dh) = (u64::from(drawn.0), u64::from(drawn.1));
    let (w, h) = (u64::from(size.0), u64::from(size.1));
    dw * h * 4 + 48 * (dw + dh) + 64 * (w + h) + w * h * 4 + 64
}

/// What a drawing `size` large holds: its pixels, and as much again (a turned
/// page is turned into a picture of its own).
#[cfg(feature = "test-support")]
fn drawing((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height) * 4 * 2
}

impl ImageSource for DjvuPageImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        "DjVu"
    }

    /// A scan's pixels are many more than a page shows at 96 dpi: it is drawn
    /// at the size it is shown (or from the scan's own pixels), never
    /// enlarged from a smaller drawing.
    fn scalable(&self) -> bool {
        true
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        self.can_draw_at(target_px)
    }

    /// At any size within the limits for a drawing, whose layers keep within
    /// few's plan as their headers tell it; answered from those headers,
    /// never by decoding.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        self.refusal(drawn_size(target_px)).is_none()
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        let size = drawn_size(target_px);
        let at = self.drawn_at(size);
        let drawn = self.drawn(at, size);
        // A drawing at the page's own size that took too long: at the size
        // asked, at once and from then on.
        if drawn.is_err()
            && at != size
            && self.late.covers(deadline::area(at))
        {
            return self.drawn(self.drawn_at(size), size);
        }
        drawn
    }
}

/// Page `page` of `parse` drawn exactly `size` large (as shown: `across` when
/// the page is turned a quarter), from a copy of the page, which takes what
/// djvu-rs decodes for it away with it. A damaged layer draws what it can, as
/// DjVuLibre's viewers draw it.
fn draw(
    parse: &Parse,
    page: usize,
    (width, height): (u32, u32),
    across: bool,
    cancel: CancelToken,
) -> Result<RgbaImage, ImageError> {
    let shown = parse.doc.page(page).map_err(|_| damaged())?.clone();
    let (stored_width, stored_height) = if across {
        (height, width)
    } else {
        (width, height)
    };
    let options = RenderOptions {
        width: stored_width,
        height: stored_height,
        permissive: true,
        resampling: Resampling::Bilinear,
        ..RenderOptions::default()
    };
    let pixmap = RenderRequest::new(options)
        .cancel(cancel)
        .pixmap(&shown)
        .map_err(|e| match e {
            RenderError::Cancelled => plan::too_slow(),
            RenderError::ResourceLimit(_) => plan::too_large(),
            _ => damaged(),
        })?;
    drop(shown);
    if (pixmap.width, pixmap.height) != (width, height) {
        return Err(damaged());
    }
    Ok(RgbaImage {
        width,
        height,
        pixels: pixmap.data,
    })
}

/// `drawn`, a page drawn at another size than `size`, brought to it smoothly
/// (as few-fmt-image resizes every picture); as it is when drawn at that
/// size.
fn brought_to(
    drawn: RgbaImage,
    size: (u32, u32),
) -> Result<RgbaImage, ImageError> {
    if (drawn.width, drawn.height) == size {
        return Ok(drawn);
    }
    let page = Decoded {
        image: Arc::new(drawn),
        // A page is drawn on white: no pixel of it sees through.
        opaque: true,
    };
    let brought = draw_from(&page, size)?;
    drop(page);
    Ok(Arc::try_unwrap(brought).unwrap_or_else(|shared| (*shared).clone()))
}

/// The reason a page that can't be drawn at all isn't.
fn damaged() -> ImageError {
    ImageError("the page is damaged".to_owned())
}

impl fmt::Debug for DjvuPageImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DjvuPageImage")
            .field("page", &self.page)
            .field("size_px", &self.size_px)
            .finish_non_exhaustive()
    }
}
