//! Images for tests: a one-block document over an in-memory image whose
//! size, rendering failure, decoding and frames are up to the test.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use few_doc::{
    Anchor, AnimatedFile, Animation, AnimationFrame, Block, BlockId, Book,
    BookView, Cancel, Decoded, Decoding, Direction, Document, Flow,
    FrameSink, ImageBlock, ImageError, ImageKind, ImageSource, LineNumber,
    Loops, Match, PageRect, Query, Refresh, RgbaImage, Unit, UnitPlace,
};

/// The file of a moving test picture, as a terminal that plays it gets it.
pub(crate) const MOVING_FILE: &[u8] =
    b"GIF89a, a moving picture as its file has it";

use crate::app::FileView;

/// A PNG of `size` pixels that renders opaque white (or, mapped, striped
/// or columned, each pixel saying where it is), or fails with the reason
/// it was told.
pub(crate) struct TestImage {
    size: (u32, u32),
    pixels: Pixels,
    failure: Mutex<Option<String>>,
    renders: AtomicUsize,
    rendered_at: Mutex<Option<(u32, u32)>>,
    /// How many frames it has: below 2 it is still.
    frames: u32,
    /// Its frames are noise, which compresses to nothing less.
    noisy: bool,
    /// Times its frames, or its file, were read.
    frames_read: AtomicUsize,
    /// How many frames it handed over.
    frames_handed: AtomicUsize,
    /// The size its frames were last drawn at.
    frames_at: Mutex<Option<(u32, u32)>>,
    /// A read of its frames found its cancel token tripped.
    saw_cancelled: AtomicBool,
    /// How long each render takes, and the renders running at once it
    /// counts in.
    slow: Option<(Duration, Arc<AtOnce>)>,
    /// The most pixels it draws smoothly at (`None`: any).
    smooth_up_to: Option<u64>,
    /// The size its file claims past the limits.
    claimed: Option<(u32, u32)>,
    /// It is drawn from vectors.
    vector: bool,
    /// The most pixels a side it can be drawn at.
    draws_up_to: (u32, u32),
    /// How its drawings decode it (drawn, unless told).
    decoding: Decoding,
    /// Times it was decoded whole.
    decodes: AtomicUsize,
    /// Decoding it whole fails, and once it has it is drawn at each size.
    whole_fails: bool,
}

/// Counts renders running at once, of every image that shares it.
#[derive(Default)]
pub(crate) struct AtOnce {
    now: AtomicUsize,
    most: AtomicUsize,
}

impl AtOnce {
    /// Counts a render while it runs.
    fn during<T>(&self, render: impl FnOnce() -> T) -> T {
        let now = self.now.fetch_add(1, SeqCst) + 1;
        self.most.fetch_max(now, SeqCst);
        let made = render();
        self.now.fetch_sub(1, SeqCst);
        made
    }
}

/// What a test image's pixels show.
#[derive(Clone, Copy, PartialEq)]
enum Pixels {
    White,
    Mapped,
    Striped,
}

impl TestImage {
    pub(crate) fn new(size: (u32, u32)) -> Arc<TestImage> {
        TestImage::of(size, Pixels::White)
    }

    /// One whose pixels, as rendered, say which row of 20 px (a row of
    /// 10×20 px cells) they are on, in few colours, so that a picture
    /// drawn in a palette (sixel) keeps them exactly: red and green the
    /// row's low and high four bits, times 16 (`striped_row` reads them
    /// back).
    pub(crate) fn striped(size: (u32, u32)) -> Arc<TestImage> {
        TestImage::of(size, Pixels::Striped)
    }

    /// One whose pixels are mapped, that moves through `frames` frames
    /// (still below 2), shown 100 ms each, over and over: frame `n` is all
    /// of colour `[n, 0, 0, 255]`, and its file is [`MOVING_FILE`].
    pub(crate) fn moving(size: (u32, u32), frames: u32) -> Arc<TestImage> {
        Arc::new(TestImage {
            frames,
            ..TestImage::plain(size, Pixels::Mapped)
        })
    }

    /// [`TestImage::moving`] whose frames are noise, each its own, so they
    /// compress to nothing less than their pixels.
    pub(crate) fn moving_noise(
        size: (u32, u32),
        frames: u32,
    ) -> Arc<TestImage> {
        Arc::new(TestImage {
            frames,
            noisy: true,
            ..TestImage::plain(size, Pixels::Mapped)
        })
    }

    fn of(size: (u32, u32), pixels: Pixels) -> Arc<TestImage> {
        Arc::new(TestImage::plain(size, pixels))
    }

    fn plain(size: (u32, u32), pixels: Pixels) -> TestImage {
        TestImage {
            size,
            pixels,
            failure: Mutex::new(None),
            renders: AtomicUsize::new(0),
            rendered_at: Mutex::new(None),
            frames: 0,
            noisy: false,
            frames_read: AtomicUsize::new(0),
            frames_handed: AtomicUsize::new(0),
            frames_at: Mutex::new(None),
            saw_cancelled: AtomicBool::new(false),
            slow: None,
            smooth_up_to: None,
            claimed: None,
            vector: false,
            draws_up_to: (16_384, 16_384),
            decoding: Decoding::Drawn,
            decodes: AtomicUsize::new(0),
            whole_fails: false,
        }
    }

    /// One drawn from vectors, as an SVG is, white: drawn at the size it
    /// shows, however large.
    pub(crate) fn drawn_from_vectors(size: (u32, u32)) -> Arc<TestImage> {
        Arc::new(TestImage {
            vector: true,
            ..TestImage::plain(size, Pixels::White)
        })
    }

    /// One whose drawings decode it as `decoding` says, white: decoded
    /// whole (to be kept) or smaller.
    pub(crate) fn decoding(
        size: (u32, u32),
        decoding: Decoding,
    ) -> Arc<TestImage> {
        Arc::new(TestImage {
            decoding,
            ..TestImage::plain(size, Pixels::White)
        })
    }

    /// One whose drawings decode it whole at a size of its own, white, until
    /// decoding it whole fails, as it does: it is drawn at each size from
    /// then on, as a page refused whole is.
    pub(crate) fn failing_whole(size: (u32, u32)) -> Arc<TestImage> {
        Arc::new(TestImage {
            decoding: Decoding::Smaller,
            whole_fails: true,
            ..TestImage::plain(size, Pixels::White)
        })
    }

    /// Counts a read of its frames: `false` when it stops at once.
    fn read_frames(&self, cancel: &Cancel) -> bool {
        self.frames_read.fetch_add(1, SeqCst);
        if cancel.is_cancelled() {
            self.saw_cancelled.store(true, SeqCst);
            return false;
        }
        self.frames >= 2
    }

    /// Rendering fails with `reason` from now on (`None`: it works again).
    pub(crate) fn fail(&self, reason: Option<&str>) {
        *self.failure.lock().unwrap() = reason.map(str::to_owned);
    }

    /// Times it was rendered.
    pub(crate) fn renders(&self) -> usize {
        self.renders.load(SeqCst)
    }

    /// Times it was decoded whole.
    pub(crate) fn decodes(&self) -> usize {
        self.decodes.load(SeqCst)
    }

    /// Its pixels drawn `width` by `height` large, or the failure it was
    /// told.
    fn drawn(&self, size: (u32, u32)) -> Result<RgbaImage, ImageError> {
        self.renders.fetch_add(1, SeqCst);
        *self.rendered_at.lock().unwrap() = Some(size);
        self.pixels_at(size)
    }

    /// Its pixels `width` by `height` large, or the failure it was told.
    fn pixels_at(
        &self,
        (width, height): (u32, u32),
    ) -> Result<RgbaImage, ImageError> {
        if let Some(reason) = self.failure.lock().unwrap().clone() {
            return Err(ImageError(reason));
        }
        let pixels = match self.pixels {
            Pixels::Mapped => (0..height)
                .flat_map(|y| {
                    (0..width).flat_map(move |x| {
                        [y as u8, (y >> 8) as u8, noise(x, y), 255]
                    })
                })
                .collect(),
            Pixels::Striped => (0..height)
                .flat_map(|y| {
                    let row = y / 20;
                    let colour = [
                        (row % 16 * 16) as u8,
                        (row / 16 % 16 * 16) as u8,
                        0,
                        255,
                    ];
                    std::iter::repeat_n(colour, width as usize).flatten()
                })
                .collect(),
            Pixels::White => vec![255; width as usize * height as usize * 4],
        };
        Ok(RgbaImage {
            width,
            height,
            pixels,
        })
    }
}

impl ImageSource for TestImage {
    fn size_px(&self) -> (u32, u32) {
        self.size
    }

    fn format(&self) -> &'static str {
        "PNG"
    }

    fn render(&self, target: (u32, u32)) -> Result<RgbaImage, ImageError> {
        match &self.slow {
            Some((delay, at_once)) => at_once.during(|| {
                std::thread::sleep(*delay);
                self.drawn(target)
            }),
            None => self.drawn(target),
        }
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.claimed
    }

    fn draws_smoothly(&self, (width, height): (u32, u32)) -> bool {
        let pixels = u64::from(width) * u64::from(height);
        self.smooth_up_to.is_none_or(|most| pixels <= most)
    }

    fn scalable(&self) -> bool {
        self.vector
    }

    fn can_draw_at(&self, (width, height): (u32, u32)) -> bool {
        width <= self.draws_up_to.0 && height <= self.draws_up_to.1
    }

    fn can_move(&self) -> bool {
        self.frames > 0
    }

    fn decoding(&self, _target_px: (u32, u32)) -> Decoding {
        if self.whole_fails && self.decodes() > 0 {
            return Decoding::Drawn;
        }
        self.decoding
    }

    /// Opaque, at its own size, as it renders there.
    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        self.decodes.fetch_add(1, SeqCst);
        if self.whole_fails {
            return Err(ImageError("too large to show".to_owned()));
        }
        Ok(Decoded {
            image: Arc::new(self.pixels_at(self.size)?),
            opaque: true,
        })
    }

    fn frames(
        &self,
        target: (u32, u32),
        cancel: &Cancel,
        each: FrameSink,
    ) -> Option<Animation> {
        match &self.slow {
            Some((delay, at_once)) => at_once.during(|| {
                std::thread::sleep(*delay);
                self.read_each(target, cancel, each)
            }),
            None => self.read_each(target, cancel, each),
        }
    }

    fn animated_file(
        &self,
        cancel: &Cancel,
        takes: &dyn Fn(u64) -> bool,
    ) -> Option<AnimatedFile> {
        self.read_frames(cancel).then(|| AnimatedFile {
            bytes: takes(MOVING_FILE.len() as u64)
                .then(|| MOVING_FILE.into()),
            frames: self.frames,
        })
    }
}

impl TestImage {
    /// Its frames, each handed to `each` drawn `width` by `height` large.
    fn read_each(
        &self,
        (width, height): (u32, u32),
        cancel: &Cancel,
        mut each: FrameSink,
    ) -> Option<Animation> {
        if !self.read_frames(cancel) {
            return None;
        }
        *self.frames_at.lock().unwrap() = Some((width, height));
        for n in 0..self.frames {
            let pixels = if self.noisy {
                (0..width * height * 4).map(|i| noise(i, n)).collect()
            } else {
                [n as u8, 0, 0, 255].repeat((width * height) as usize)
            };
            self.frames_handed.fetch_add(1, SeqCst);
            let flow = each(AnimationFrame {
                image: RgbaImage {
                    width,
                    height,
                    pixels,
                },
                delay_ms: 100,
            });
            if flow.is_break() {
                break;
            }
        }
        Some(Animation {
            frames: self.frames,
            loops: Loops::Forever,
        })
    }
}

/// The row of 20 px a striped image's pixel is on, from its colour as a
/// sixel register defines it (each channel in percent).
pub(crate) fn striped_row([r, g, _]: [u32; 3]) -> u32 {
    // Each step of 16 is 6.3 %: the nearest step.
    let step = |percent: u32| ((percent * 255 + 50) / 100 + 8) / 16;
    step(r) + 16 * step(g)
}

/// A sixel picture read back, as a terminal paints it.
pub(crate) struct Sixel {
    /// Its size in pixels, as its raster attributes give it.
    pub(crate) size: (u32, u32),
    /// Each pixel, row after row: the colour painted there (each channel
    /// in percent), `None` where nothing was.
    pub(crate) pixels: Vec<Option<[u32; 3]>>,
}

impl Sixel {
    /// Reads `ESC P … q "1;1;W;H … ESC \`; panics on anything else, or on
    /// a pixel painted outside its size.
    pub(crate) fn read(bytes: &[u8]) -> Sixel {
        let body = bytes
            .strip_prefix(b"\x1bP0;1;0q\"1;1;")
            .and_then(|b| b.strip_suffix(b"\x1b\\"))
            .unwrap_or_else(|| {
                panic!("not a sixel picture: {:?}", bytes.escape_ascii())
            });
        let mut i = 0;
        let size = numbers(body, &mut i);
        let (w, h) = (size[0], size[1]);
        let mut out = Sixel {
            size: (w, h),
            pixels: vec![None; (w * h) as usize],
        };
        let mut registers = std::collections::HashMap::new();
        let (mut x, mut top, mut colour) = (0, 0, None);
        let paint = |out: &mut Sixel,
                     x: u32,
                     top: u32,
                     colour: Option<[u32; 3]>,
                     c: u8| {
            for bit in 0..6 {
                if (c - b'?') & (1 << bit) != 0 {
                    let y = top + bit;
                    assert!(
                        x < w && y < h,
                        "painted at {x},{y} outside {w}×{h}"
                    );
                    out.pixels[(y * w + x) as usize] = colour;
                }
            }
        };
        while i < body.len() {
            let b = body[i];
            i += 1;
            match b {
                b'#' => {
                    let n = numbers(body, &mut i);
                    if let [register, 2, r, g, b] = n[..] {
                        registers.insert(register, [r, g, b]);
                    }
                    colour = Some(registers[&n[0]]);
                }
                b'!' => {
                    let n = numbers(body, &mut i)[0];
                    for _ in 0..n {
                        paint(&mut out, x, top, colour, body[i]);
                        x += 1;
                    }
                    i += 1;
                }
                b'$' => x = 0,
                b'-' => (x, top) = (0, top + 6),
                c => {
                    paint(&mut out, x, top, colour, c);
                    x += 1;
                }
            }
        }
        out
    }

    /// The colour painted at `x`, `y`.
    pub(crate) fn at(&self, x: u32, y: u32) -> Option<[u32; 3]> {
        self.pixels[(y * self.size.0 + x) as usize]
    }

    /// For a striped image drawn in 20 px rows: the image row each row of
    /// it shows, read from its first painted pixel.
    pub(crate) fn striped_rows(&self) -> Vec<u32> {
        (0..self.size.1.div_ceil(20))
            .map(|row| {
                let colour = self.at(0, row * 20).expect("painted");
                striped_row(colour)
            })
            .collect()
    }
}

/// The numbers of `bytes` from `*i` on, `n;n;…`.
fn numbers(bytes: &[u8], i: &mut usize) -> Vec<u32> {
    let mut out = vec![0];
    while let Some(&b) = bytes.get(*i) {
        match b {
            b'0'..=b'9' => {
                let last = out.last_mut().unwrap();
                *last = *last * 10 + u32::from(b - b'0');
            }
            b';' => out.push(0),
            _ => break,
        }
        *i += 1;
    }
    out
}

/// A byte that looks random, from where a pixel is.
fn noise(x: u32, y: u32) -> u8 {
    let mut h = (u64::from(x) << 32 | u64::from(y))
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 29;
    (h.wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 56) as u8
}

/// A document of one block, the image, as image files open.
pub(crate) struct ImageDoc {
    block: Arc<Block>,
}

impl ImageDoc {
    pub(crate) fn new(source: Arc<dyn ImageSource>) -> ImageDoc {
        ImageDoc {
            block: Arc::new(Block::Image(ImageBlock {
                source,
                kind: ImageKind::Picture,
            })),
        }
    }
}

impl Document for ImageDoc {
    fn first(&self) -> Option<BlockId> {
        Some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        Some(BlockId(0))
    }
    fn next(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    fn prev(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    fn block(&self, _: BlockId) -> Arc<Block> {
        Arc::clone(&self.block)
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        Some(BlockId(0))
    }
    fn fraction(&self, _: BlockId) -> f64 {
        1.0
    }
    fn line_number(&self, _: BlockId) -> LineNumber {
        LineNumber::NotApplicable
    }
    fn block_for_line(&self, _: u64) -> Option<BlockId> {
        None
    }
    fn total_lines(&self) -> Option<u64> {
        None
    }
    fn len_bytes(&self) -> u64 {
        1000
    }
    fn is_complete(&self) -> bool {
        true
    }
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
}

/// The view of an image file named `name`.
pub(crate) fn image_view(name: &str, source: Arc<TestImage>) -> FileView {
    FileView::new(name.to_owned(), Arc::new(ImageDoc::new(source)))
}

/// A document of pages, each a test image laid out as a page
/// ([`ImageKind::Page`]): numbered as lines are, a page each its equal share
/// of the document, and one view of a document of pages whose book says
/// little of the text: none, or that a hit on a page covers `found` there.
pub(crate) struct PagesDoc {
    pages: Arc<[Arc<Block>]>,
    found: Option<PageRect>,
}

impl PagesDoc {
    pub(crate) fn new(pages: &[Arc<TestImage>]) -> PagesDoc {
        let pages = pages.iter().map(|source| {
            Arc::new(Block::Image(ImageBlock {
                source: Arc::clone(source) as Arc<dyn ImageSource>,
                kind: ImageKind::Page,
            }))
        });
        PagesDoc {
            pages: pages.collect(),
            found: None,
        }
    }

    /// Pages whose text a search may look through, a hit on a page covering
    /// `found` there.
    pub(crate) fn with_text(
        pages: &[Arc<TestImage>],
        found: PageRect,
    ) -> PagesDoc {
        PagesDoc {
            found: Some(found),
            ..PagesDoc::new(pages)
        }
    }

    fn count(&self) -> u64 {
        self.pages.len() as u64
    }
}

impl Document for PagesDoc {
    fn first(&self) -> Option<BlockId> {
        (self.count() > 0).then_some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        self.count().checked_sub(1).map(BlockId)
    }
    fn next(&self, id: BlockId) -> Option<BlockId> {
        (id.0 + 1 < self.count()).then(|| BlockId(id.0 + 1))
    }
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        id.0.checked_sub(1).map(BlockId)
    }
    fn block(&self, id: BlockId) -> Arc<Block> {
        Arc::clone(&self.pages[id.0 as usize])
    }
    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let last = self.count().checked_sub(1)?;
        Some(BlockId(((f * self.count() as f64) as u64).min(last)))
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.count() as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        LineNumber::Known(id.0 + 1)
    }
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        (1..=self.count())
            .contains(&line)
            .then(|| BlockId(line - 1))
    }
    fn total_lines(&self) -> Option<u64> {
        Some(self.count())
    }
    fn len_bytes(&self) -> u64 {
        1000
    }
    fn is_complete(&self) -> bool {
        true
    }
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
    fn book(&self) -> Option<Arc<dyn Book>> {
        Some(Arc::new(TestPages {
            pages: Arc::clone(&self.pages),
            found: self.found,
        }))
    }
}

/// The book of a [`PagesDoc`]: its pages, and no text, or text whose hits
/// cover `found` on their page.
struct TestPages {
    pages: Arc<[Arc<Block>]>,
    found: Option<PageRect>,
}

impl Book for TestPages {
    fn units(&self) -> u32 {
        self.pages.len() as u32
    }
    fn unit(&self) -> Unit {
        Unit::Page
    }
    fn has(&self, _: BookView) -> bool {
        true
    }
    fn widest_px(&self) -> (u32, u32) {
        let size = |block: &Arc<Block>| {
            block.as_image().map(|image| image.source.size_px())
        };
        let sizes = self.pages.iter().filter_map(size);
        sizes.max_by_key(|size| size.0).unwrap_or((0, 0))
    }
    fn page_px(&self, page: u32) -> (u32, u32) {
        let block = self.pages.get(page as usize);
        let image = block.and_then(|block| block.as_image());
        image.map_or((0, 0), |image| image.source.size_px())
    }
    fn shows(&self) -> BookView {
        BookView::Pages
    }
    fn view(&self, _: BookView) -> Option<Arc<dyn Document>> {
        Some(self.searched())
    }
    fn searched(&self) -> Arc<dyn Document> {
        Arc::new(PagesDoc {
            pages: Arc::clone(&self.pages),
            found: self.found,
        })
    }
    fn place_of(&self, at: Anchor) -> UnitPlace {
        UnitPlace {
            unit: at.block.0 as u32,
            y: 0.0,
        }
    }
    fn text_at(&self, place: UnitPlace, _: Duration) -> Anchor {
        Anchor::start(BlockId(u64::from(place.unit)))
    }
    fn boxes(&self, _: Match) -> Vec<PageRect> {
        self.found.into_iter().collect()
    }
    fn has_text(&self, _: Duration) -> Option<bool> {
        Some(self.found.is_some())
    }
    fn facts(&self) -> Vec<(&'static str, String)> {
        vec![("Pages", self.pages.len().to_string())]
    }
}

/// The view of a document of pages named `name`, a page each of `pages`.
pub(crate) fn pages_view(name: &str, pages: &[Arc<TestImage>]) -> FileView {
    FileView::new(name.to_owned(), Arc::new(PagesDoc::new(pages)))
}

/// [`pages_view`] of pages with text, a hit on a page covering `found` there.
pub(crate) fn pages_view_with_text(
    name: &str,
    pages: &[Arc<TestImage>],
    found: PageRect,
) -> FileView {
    FileView::new(
        name.to_owned(),
        Arc::new(PagesDoc::with_text(pages, found)),
    )
}
