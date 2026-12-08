//! A page as a picture: drawn from vectors at the size asked, on a drawing
//! thread waited for only so long.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use few_doc::{Decoded, Decoding, ImageError, ImageSource, RgbaImage};
use few_fmt_image::MAX_SIDE_PX;
use few_fmt_image::deadline::{self, Late};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::vello_cpu::{
    Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit,
};
use hayro::{RenderCache, RenderSettings};

use crate::file::{Parse, PdfFile};
use crate::plan::{self, Counted, Halt, Unwalked};

/// The stack a drawing gets: hayro interprets forms within forms, up to 50
/// deep, by recursion.
pub(crate) const DRAW_STACK_BYTES: usize = 256 * 1024 * 1024;

#[cfg(feature = "test-support")]
type Hook = Arc<dyn Fn() + Send + Sync>;

/// A page of a PDF as a picture. It is drawn from vectors, so it is as sharp
/// at any size; at 100% it is as large as a browser shows the page at 100%:
/// 96 pixels to the inch.
///
/// A scanned page (its drawing, as one counted it, paints nothing that shows
/// but pictures, covering nearly all of it) decodes whole: drawn once at its
/// scan's resolution, it can be kept and drawn at any size from that, never
/// decoded again; hayro decodes its pictures anew at every drawing.
pub struct PageImage {
    file: Arc<PdfFile>,
    page: u32,
    size_px: (u32, u32),
    /// The smallest drawing of this page that took too long.
    late: Late,
    /// What the drawings that counted the page found it to hold: shared with
    /// the drawing thread, which counts it.
    known: Arc<Mutex<Known>>,
    deadline: Duration,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

impl PageImage {
    /// Page `page` (from 0) of `file`; `None` past its last page.
    #[must_use]
    pub fn new(file: Arc<PdfFile>, page: u32) -> Option<PageImage> {
        if page >= file.count() {
            return None;
        }
        Some(PageImage {
            size_px: size_px(file.size_pt(page)),
            file,
            page,
            late: Late::new(),
            known: Arc::new(Mutex::new(Known::default())),
            deadline: deadline::DEADLINE,
            #[cfg(feature = "test-support")]
            hook: None,
        })
    }

    /// Waits `deadline` for a drawing instead of the usual time, and runs
    /// `hook` first on the drawing thread.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_hook(
        mut self,
        deadline: Duration,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> PageImage {
        self.deadline = deadline;
        self.hook = Some(Arc::new(hook));
        self
    }

    /// What drawing the page `target_px` large holds, besides the drawing, as
    /// few counts it before drawing: `None` when what it paints lies past
    /// what is looked through. Counted here, waiting for nothing.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn counted_bytes(&self, target_px: (u32, u32)) -> Option<u64> {
        let size = drawn_size(target_px);
        let parse = self.file.parse();
        let pages = parse.pdf.pages();
        let shown = &pages[self.page as usize];
        let halt = Halt {
            until: Instant::now() + self.deadline,
            unwanted: &|| false,
        };
        plan::count(
            shown,
            base(&self.file, self.page, shown, size),
            size,
            halt,
        )
        .ok()
        .map(|counted| counted.bytes())
    }

    /// The size the page is drawn whole at when it is a scan, as an earlier
    /// drawing counted it: the page at the resolution its largest picture is
    /// drawn at pixel for pixel (by the larger of its two sides' ratios), at
    /// most [`MOST_WHOLE`] times its size at 100% and [`MAX_SIDE_PX`] a side,
    /// keeping its shape. `None` when it is no scan, or not known to be one;
    /// when its pictures come out smaller than the page at 100%; when a
    /// drawing that large would be refused or once took too long; and once
    /// decoding it whole was refused or failed.
    fn whole(&self) -> Option<(u32, u32)> {
        let known =
            *self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if known.unwhole {
            return None;
        }
        let counted = known.passed?;
        let scan = counted.scan?;
        // The picture's sides on the page at 100%, from the drawing it was
        // counted on.
        let (width, height) =
            (f64::from(self.size_px.0), f64::from(self.size_px.1));
        let (along, down) = (
            width / f64::from(counted.size.0.max(1)),
            height / f64::from(counted.size.1.max(1)),
        );
        let [a, b, c, d] = scan.placed;
        let across = (a * along).hypot(b * down);
        let tall = (c * along).hypot(d * down);
        let scale = (f64::from(scan.picture.0) / across)
            .max(f64::from(scan.picture.1) / tall);
        // A scan of fewer pixels than the page shows at 100% is drawn as it
        // is asked.
        if !scale.is_finite() || scale < 1.0 - 1e-6 {
            return None;
        }
        let scale = scale
            .clamp(1.0, MOST_WHOLE)
            .min(f64::from(MAX_SIDE_PX) / width.max(height));
        let whole = (
            (width * scale).round() as u32,
            (height * scale).round() as u32,
        );
        let refused = whole.0 < self.size_px.0
            || whole.1 < self.size_px.1
            || known.refusal(whole).is_some()
            || self.late.covers(deadline::area(whole));
        (!refused).then_some(whole)
    }

    /// Why a drawing `size` large isn't made, as far as is known without
    /// reading the file: its size, and what earlier drawings counted the page
    /// to hold.
    fn refusal(&self, size: (u32, u32)) -> Option<ImageError> {
        let known =
            *self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.refusal(size)
    }
}

/// The most times its size at 100% a scan is drawn whole at, each way: 800%
/// on a display of three pixels to a point is as large as a page is ever
/// drawn.
const MOST_WHOLE: f64 = 24.0;

/// The size in pixels of a page `points` large: as large as a browser shows
/// it at 100%, 96 pixels to an inch of 72 points, rounded, at least one.
pub(crate) fn size_px((width, height): (f32, f32)) -> (u32, u32) {
    let px = |points: f32| {
        (f64::from(points) * 96.0 / 72.0).round().max(1.0) as u32
    };
    (px(width), px(height))
}

/// What is known of what a page holds while it is drawn, from the drawings
/// that counted it: nothing, before the first.
#[derive(Clone, Copy, Debug, Default)]
struct Known {
    /// The latest count that passed the size it was made at: other sizes are
    /// estimated from it.
    passed: Option<Counted>,
    /// The largest size a count passed: a drawing no larger either way is
    /// never refused before it is counted itself.
    largest: Option<(u32, u32)>,
    /// The count that refused the smallest size, among those no count passed:
    /// a size at least as large either way is refused; while no count passed,
    /// others are estimated from it.
    refused: Option<Counted>,
    /// Why the page couldn't be counted (what it paints lies past what is
    /// looked through, or drawing it would take too long): it is refused at
    /// any size but those a count passed.
    never: Option<Unwalked>,
    /// Decoding it whole was refused or failed: it is drawn at the size asked
    /// from then on, as a page that is no scan.
    unwhole: bool,
}

impl Known {
    /// Why a drawing `size` large isn't made, as far as is known: its size,
    /// else what the counts say of it.
    fn refusal(&self, size: (u32, u32)) -> Option<ImageError> {
        if let Some(refusal) = plan::size_refusal(size) {
            return Some(refusal);
        }
        if self.largest.is_some_and(|largest| within(size, largest)) {
            return None;
        }
        if let Some(why) = self.never {
            return Some(plan::refusal(why));
        }
        if let Some(refused) = self.refused
            && within(refused.size, size)
        {
            return Some(
                refused
                    .refusal(pixels(size))
                    .unwrap_or_else(plan::too_large),
            );
        }
        self.passed.or(self.refused)?.refusal(pixels(size))
    }

    /// What a count for a drawing `size` large came to. A refusal of a size
    /// no larger than one a count passed is left out: that count still says
    /// what holds.
    fn take_in(
        &mut self,
        size: (u32, u32),
        counted: Result<Counted, Unwalked>,
    ) {
        let passed_larger =
            self.largest.is_some_and(|largest| within(size, largest));
        match counted {
            Ok(counted) if counted.refusal(pixels(size)).is_none() => {
                self.passed = Some(counted);
                if self
                    .largest
                    .is_none_or(|largest| pixels(size) > pixels(largest))
                {
                    self.largest = Some(size);
                }
                if self
                    .refused
                    .is_some_and(|refused| within(refused.size, size))
                {
                    self.refused = None;
                }
            }
            Ok(_) | Err(_) if passed_larger => {}
            Ok(counted) => {
                if self
                    .refused
                    .is_none_or(|refused| pixels(size) < pixels(refused.size))
                {
                    self.refused = Some(counted);
                }
            }
            Err(why) => self.never = Some(why),
        }
    }
}

/// Whether `size` is no larger than `than` either way.
fn within(size: (u32, u32), than: (u32, u32)) -> bool {
    size.0 <= than.0 && size.1 <= than.1
}

fn pixels((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

impl fmt::Debug for PageImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageImage")
            .field("page", &self.page)
            .field("size_px", &self.size_px)
            .finish_non_exhaustive()
    }
}

impl ImageSource for PageImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        "PDF"
    }

    fn scalable(&self) -> bool {
        true
    }

    /// Drawn from vectors at the size asked, it is at its best at any size it
    /// can be drawn.
    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        self.can_draw_at(target_px)
    }

    /// At any size whose sides and drawing keep within the limits, and whose
    /// pictures, patterns, masks and paths keep within theirs as an earlier
    /// drawing counted them; answered from what is known, never by reading
    /// the file. A drawing counts the page again, at its size, before
    /// anything is drawn.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        self.refusal(drawn_size(target_px)).is_none()
    }

    /// A scan, once a drawing counted it, decodes whole
    /// ([`Decoding::Smaller`] at any smaller drawing); any other page is
    /// drawn from vectors at each size.
    fn decoding(&self, target_px: (u32, u32)) -> Decoding {
        let Some(whole) = self.whole() else {
            return Decoding::Drawn;
        };
        let target = drawn_size(target_px);
        if target.0 < whole.0 || target.1 < whole.1 {
            Decoding::Smaller
        } else {
            Decoding::Whole
        }
    }

    /// A scan's own size (see [`PageImage`]); any other page's, its size at
    /// 100%.
    fn whole_px(&self) -> (u32, u32) {
        self.whole().unwrap_or(self.size_px)
    }

    /// The page drawn at [`whole_px`](ImageSource::whole_px), on white. When
    /// that is refused, or fails, it is no scan from then on: it is drawn at
    /// the size asked.
    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        match self.render(self.whole_px()) {
            Ok(image) => Ok(Decoded {
                image: Arc::new(image),
                opaque: true,
            }),
            Err(e) => {
                self.known
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .unwhole = true;
                Err(e)
            }
        }
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        let size = drawn_size(target_px);
        if let Some(refusal) = self.refusal(size) {
            return Err(refusal);
        }
        let file = Arc::clone(&self.file);
        let known = Arc::clone(&self.known);
        let page = self.page;
        let deadline = self.deadline;
        #[cfg(feature = "test-support")]
        let hook = self.hook.clone();
        let drawn = deadline::draw_within(
            deadline,
            Some(DRAW_STACK_BYTES),
            &self.late,
            deadline::area(size),
            move || {
                #[cfg(feature = "test-support")]
                if let Some(hook) = hook {
                    hook();
                }
                let parse = file.parse();
                let pages = parse.pdf.pages();
                let shown = &pages[page as usize];
                let base = base(&file, page, shown, size);
                // Counted here, under the deadline, before hayro draws a
                // thing. The count gives up in half the time, leaving hayro
                // the rest: a page too slow to count is refused before its
                // drawing is given up on.
                let halt = Halt {
                    until: Instant::now() + deadline / 2,
                    unwanted: &|| false,
                };
                let counted = plan::count(shown, base, size, halt);
                let refusal = match counted {
                    Ok(counted) => counted.refusal(pixels(size)),
                    Err(why) => Some(plan::refusal(why)),
                };
                (known.lock().unwrap_or_else(PoisonError::into_inner))
                    .take_in(size, counted);
                if let Some(refusal) = refusal {
                    return Err(refusal);
                }
                Ok(draw(&parse, page, shown, base, size))
            },
        )?;
        // Here, not on the drawing thread: parsing the file again may take a
        // while, and the drawing is done.
        self.file.held(&drawn.parse, self.page, drawn.stream);
        Ok(drawn.image)
    }
}

/// The size a page is drawn at, asked for `target_px`: at least a pixel each
/// way.
fn drawn_size(target_px: (u32, u32)) -> (u32, u32) {
    (target_px.0.max(1), target_px.1.max(1))
}

/// Page `page` of `file` drawn exactly `size` large (sides within `u16`), on
/// white, its annotations drawn as viewers draw them. A page drawn, and what
/// drawing it left held.
struct Drawn {
    image: RgbaImage,
    /// The parse it was drawn from.
    parse: Arc<Parse>,
    /// The bytes of its content stream that parse now holds, decoded.
    stream: usize,
}

/// The transform from page `page` of `file` (`shown`) onto a drawing `size`
/// large: each way scaled on its own, so the drawing fills exactly the size
/// asked.
fn base(
    file: &PdfFile,
    page: u32,
    shown: &Page<'_>,
    (width, height): (u32, u32),
) -> Affine {
    // The page's own size, so all of it fills the drawing (one larger than
    // few shows pages keeps its shape); one of no finite size is drawn at
    // the size few shows it.
    let (points_w, points_h) = match shown.render_dimensions() {
        (w, h) if w.is_finite() && h.is_finite() => (w, h),
        _ => file.size_pt(page),
    };
    Affine::scale_non_uniform(
        f64::from(width) / f64::from(points_w),
        f64::from(height) / f64::from(points_h),
    ) * shown.initial_transform(true).to_kurbo()
}

/// Page `page` of `parse` (`shown`) drawn exactly `size` large (sides within
/// `u16`) through `base`, on white, its annotations drawn as viewers draw
/// them.
fn draw(
    parse: &Arc<Parse>,
    page: u32,
    shown: &Page<'_>,
    base: Affine,
    size: (u32, u32),
) -> Drawn {
    let _ = page;
    let (width, height) = size;
    let (w, h) = (width as u16, height as u16);
    let mut context = RenderContext::new(w, h);
    hayro::render_into(
        shown,
        &RenderCache::new(),
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &mut context,
        base,
    );
    context.flush();
    let mut pixmap = Pixmap::new(w, h);
    context.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..RasterizerSettings::default()
        },
    );
    drop(context);
    let stream = shown.page_stream().map_or(0, <[u8]>::len);
    Drawn {
        image: RgbaImage {
            width,
            height,
            pixels: pixmap.take_rgba8(ImageAlphaType::Alpha),
        },
        stream,
        parse: Arc::clone(parse),
    }
}
