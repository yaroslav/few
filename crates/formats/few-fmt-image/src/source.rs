//! An image file as a source of pixels.

use std::error::Error;
use std::io::{self, BufReader};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use few_doc::{
    AnimatedFile, Animation, AnimationFrame, Cancel, Decoded, Decoding,
    FrameSink, ImageError, ImageSource, RgbaImage,
};
use image::error::ImageFormatHint;
use image::imageops::{self, FilterType};
use image::metadata::Orientation;
use image::{
    DynamicImage, ImageBuffer, ImageDecoder, ImageError as DecodeError,
    ImageFormat, ImageReader, Limits, Rgba, RgbaImage as Pixels,
};

use crate::animation;
use crate::bytes::{ByteReader, Bytes};
use crate::deadline::{self, Late};

/// The most pixels a picture may be wide or tall and still be decoded or
/// drawn.
pub const MAX_SIDE_PX: u32 = 16_384;

/// The most memory decoding may use, in bytes.
pub(crate) const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;

/// The most memory a JPEG XL or JPEG 2000 decode may use while it runs:
/// their decoders keep every channel as 32-bit numbers, and a 24 MP photo
/// decoded whole takes 630 to 750 MB.
pub(crate) const MAX_FLOAT_DECODE_BYTES: u64 = 1024 * 1024 * 1024;

/// The most memory drawing a decoded picture at the size it is shown may
/// take: the picture as RGBA, what resizing it takes, and the drawing.
pub const MAX_DRAWING_BYTES: u64 = 512 * 1024 * 1024;

/// The most pixels a picture may be drawn at for sixel, which paints the
/// drawing as it is: the encoder makes a palette index of each pixel while
/// it still holds the drawing, 5 bytes a pixel in all, within the memory a
/// drawing may take (512 MiB).
pub const MAX_SIXEL_PIXELS: u64 = MAX_DRAWING_BYTES / 5;

/// The filter a picture `from` large is resized with to `to`: nearest
/// neighbour when it is enlarged three times or more each way, Catmull-Rom
/// otherwise. From three times its size on, its own pixels are what one
/// zooms in to see: Catmull-Rom blurs them and rings at their edges, while
/// the nearest neighbour keeps each one a square, its blocks differing by
/// at most a third where the enlargement is uneven.
pub(crate) fn filter_for(from: (u32, u32), to: (u32, u32)) -> FilterType {
    let three_times =
        |from: u32, to: u32| u64::from(to) >= 3 * u64::from(from);
    if three_times(from.0, to.0) && three_times(from.1, to.1) {
        FilterType::Nearest
    } else {
        FilterType::CatmullRom
    }
}

/// How a decoded picture is brought to the size it is drawn at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Resize {
    /// It is that size already.
    None,
    /// Each pixel of the drawing the picture's pixel under its middle, with
    /// no copy between: for a picture enlarged with the nearest neighbour
    /// (see [`filter_for`]).
    Nearest,
    /// Smoothly (Catmull-Rom, in 8-bit integers): through a copy of the
    /// picture with its colours multiplied by their alpha (none for an
    /// opaque one), then a pass down its columns into a buffer as wide as
    /// the picture and as tall as the drawing.
    Smooth,
    /// Each pixel of the drawing the average of those it covers, with no
    /// copy between: for a drawing the smooth way would take more than the
    /// budget.
    Plain,
}

impl Resize {
    /// How a picture `source` large is drawn at `target`: as it is at its
    /// own size, with the nearest neighbour when [`filter_for`] says so,
    /// else smoothly when that keeps within [`MAX_DRAWING_BYTES`] and
    /// plainly when only that does. `None` when no way keeps within it, or
    /// a side of `target` is longer than [`MAX_SIDE_PX`].
    pub(crate) fn of(
        source: (u32, u32),
        target: (u32, u32),
    ) -> Option<Resize> {
        if target.0 > MAX_SIDE_PX || target.1 > MAX_SIDE_PX {
            return None;
        }
        let ways: &[Resize] = if source == target {
            &[Resize::None]
        } else if filter_for(source, target) == FilterType::Nearest {
            &[Resize::Nearest]
        } else {
            &[Resize::Smooth, Resize::Plain]
        };
        ways.iter()
            .copied()
            .find(|resize| resize.bytes(source, target) <= MAX_DRAWING_BYTES)
    }

    /// What drawing a picture `source` large at `target` takes resized this
    /// way: the RGBA picture (held for the drawing, or kept), what resizing
    /// takes besides ([`Resize::scratch_bytes`]), and the drawing (none at
    /// its own size: the picture is the drawing). A count past what a
    /// `u64` holds stays at its most, which is too large.
    pub(crate) fn bytes(self, source: (u32, u32), target: (u32, u32)) -> u64 {
        let picture = area(source).saturating_mul(4);
        let drawing = match self {
            Resize::None => 0,
            Resize::Nearest | Resize::Smooth | Resize::Plain => area(target)
                .saturating_mul(4)
                .saturating_add(DRAWING_RECORD),
        };
        picture
            .saturating_add(self.scratch_bytes(source, target))
            .saturating_add(drawing)
    }

    /// What resizing a picture `source` large to `target` this way takes
    /// besides the picture and the drawing: for [`Resize::Smooth`], the
    /// copy with colours multiplied by their alpha (counted always: whether
    /// a picture sees through is known only once it is decoded), the
    /// buffer the pass down the columns fills, and the filter's weights
    /// for each column and row, as 64-bit floats and again as 16-bit
    /// integers; nothing for the others.
    pub(crate) fn scratch_bytes(
        self,
        source: (u32, u32),
        target: (u32, u32),
    ) -> u64 {
        match self {
            Resize::Smooth => {
                let copy = area(source).saturating_mul(4);
                let columns = area((source.0, target.1)).saturating_mul(4);
                // Catmull-Rom reaches two pixels each way, as many more as
                // the picture is shrunk: about 4 × source + 5 × target
                // weights a side, 10 bytes each, and where each starts.
                let sides = u64::from(source.0) + u64::from(source.1);
                let drawn = u64::from(target.0) + u64::from(target.1);
                let weights = sides
                    .saturating_mul(48)
                    .saturating_add(drawn.saturating_mul(64));
                copy.saturating_add(columns).saturating_add(weights)
            }
            Resize::None | Resize::Nearest | Resize::Plain => 0,
        }
    }
}

/// What a drawing holds besides its pixels: the record of its size and
/// where its pixels are, shared.
const DRAWING_RECORD: u64 = 64;

/// Pixels in a picture `w` by `h` large.
fn area((w, h): (u32, u32)) -> u64 {
    u64::from(w) * u64::from(h)
}

/// What drawing a decoded picture `source` large at `target` takes, once the
/// decoder has let go of its memory, resized as a drawing of it is: the
/// picture, what resizing takes and the drawing; all a `u64` holds when no
/// way keeps within [`MAX_DRAWING_BYTES`] or a side of `target` is too
/// long.
pub fn drawing_bytes(source: (u32, u32), target: (u32, u32)) -> u64 {
    Resize::of(source, target)
        .map_or(u64::MAX, |resize| resize.bytes(source, target))
}

/// Whether a picture `source` large draws at `target` smoothly within the
/// budget (see [`ImageSource::draws_smoothly`]): any way but plainly.
pub(crate) fn draws_smoothly(source: (u32, u32), target: (u32, u32)) -> bool {
    matches!(
        Resize::of(source, target),
        Some(Resize::None | Resize::Nearest | Resize::Smooth)
    )
}

/// `picture` drawn at `target` (at least a pixel each way), resized as
/// [`Resize::of`] chooses; smoothly with its colours multiplied by their
/// alpha, since whether it sees through is not known (see [`drawn`]).
///
/// # Errors
/// "too large to show" when no way of resizing it keeps within the budget.
#[cfg(any(feature = "heic", target_os = "macos"))]
pub(crate) fn scaled(
    picture: Pixels,
    target: (u32, u32),
) -> Result<RgbaImage, ImageError> {
    scaled_as(picture, false, target)
}

/// [`scaled`], for a picture known to be `opaque` or not.
pub(crate) fn scaled_as(
    picture: Pixels,
    opaque: bool,
    target: (u32, u32),
) -> Result<RgbaImage, ImageError> {
    let (width, height) = drawn_size(target);
    let size = picture.dimensions();
    let resize = Resize::of(size, (width, height)).ok_or_else(too_large)?;
    let pixels = match resize {
        Resize::None => picture.into_raw(),
        Resize::Nearest => nearest(picture.as_raw(), size, (width, height)),
        Resize::Smooth => {
            smooth(picture.as_raw(), size, opaque, (width, height))?
        }
        Resize::Plain => {
            imageops::thumbnail(&picture, width, height).into_raw()
        }
    };
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

/// `decoded` drawn `target_px` large (at least a pixel each way), resized as
/// a drawing of it would be, the picture kept: at its own size the kept
/// pixels themselves, no copy made; enlarged three times or more each way,
/// each pixel a square block; otherwise smoothly (Catmull-Rom), with
/// colours multiplied by their alpha unless the picture is opaque, or, when
/// that takes more memory than a drawing may, plainly.
///
/// # Errors
/// "too large to show" when no way of resizing it keeps within the budget.
pub fn draw_from(
    decoded: &Decoded,
    target_px: (u32, u32),
) -> Result<Arc<RgbaImage>, ImageError> {
    let image = &*decoded.image;
    let (width, height) = drawn_size(target_px);
    let size = (image.width, image.height);
    let resize = Resize::of(size, (width, height)).ok_or_else(too_large)?;
    let pixels = match resize {
        Resize::None => return Ok(Arc::clone(&decoded.image)),
        Resize::Nearest => nearest(&image.pixels, size, (width, height)),
        Resize::Smooth => {
            smooth(&image.pixels, size, decoded.opaque, (width, height))?
        }
        Resize::Plain => {
            let view = ImageBuffer::<Rgba<u8>, &[u8]>::from_raw(
                size.0,
                size.1,
                &image.pixels[..],
            )
            .ok_or_else(damaged)?;
            imageops::thumbnail(&view, width, height).into_raw()
        }
    };
    Ok(Arc::new(RgbaImage {
        width,
        height,
        pixels,
    }))
}

/// `pixels`, a picture `size` large, resized to `target` with Catmull-Rom
/// in 8-bit integers, on this thread; its colours multiplied by their alpha
/// for the resize unless it is `opaque`, so a transparent edge brings no
/// dark fringe.
fn smooth(
    pixels: &[u8],
    size: (u32, u32),
    opaque: bool,
    target: (u32, u32),
) -> Result<Vec<u8>, ImageError> {
    use fast_image_resize::images::{Image, ImageRef};
    use fast_image_resize::{
        FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    };
    let source = ImageRef::new(size.0, size.1, pixels, PixelType::U8x4)
        .map_err(|_| damaged())?;
    let mut drawing = Image::new(target.0, target.1, PixelType::U8x4);
    let options = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom))
        .use_alpha(!opaque);
    Resizer::new()
        .resize(&source, &mut drawing, &options)
        .map_err(|_| damaged())?;
    Ok(drawing.into_vec())
}

/// `source`, a picture `size` large, enlarged to `target`, each pixel of
/// the drawing the picture's pixel under its middle. A row of the drawing
/// under the same row of the picture as the one before is a copy of it.
fn nearest(
    source: &[u8],
    (w, h): (u32, u32),
    (width, height): (u32, u32),
) -> Vec<u8> {
    let (own_row, row) = (w as usize * 4, width as usize * 4);
    let mut pixels = vec![0; row * height as usize];
    // The picture's row last drawn, and where the drawing's copy of it is.
    let mut made: Option<(usize, usize)> = None;
    for (y, from) in Under::new(h, height).take(height as usize).enumerate() {
        let start = y * row;
        match made {
            Some((made_from, at)) if made_from == from => {
                pixels.copy_within(at..at + row, start);
            }
            _ => {
                let (line, _) =
                    source[from * own_row..][..own_row].as_chunks::<4>();
                let (drawn, _) =
                    pixels[start..start + row].as_chunks_mut::<4>();
                for (pixel, x) in drawn.iter_mut().zip(Under::new(w, width)) {
                    *pixel = line[x];
                }
                made = Some((from, start));
            }
        }
    }
    pixels
}

/// The picture's columns (or rows), `own` of them, under the middles of
/// the drawing's, `drawn` of them and no fewer, in turn: under the `n`th
/// is column ⌊(2n + 1) × own / (2 × drawn)⌋, worked out step by step
/// without dividing.
struct Under {
    /// The column under the drawing's next one.
    at: usize,
    /// (2n + 1) × own less `at` × `whole`: always less than `whole`.
    rest: u64,
    /// 2 × own: what `rest` grows by from one of the drawing's columns to
    /// the next.
    step: u64,
    /// 2 × drawn.
    whole: u64,
}

impl Under {
    fn new(own: u32, drawn: u32) -> Under {
        Under {
            at: 0,
            rest: u64::from(own),
            step: 2 * u64::from(own),
            whole: 2 * u64::from(drawn),
        }
    }
}

impl Iterator for Under {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let at = self.at;
        // With no more columns than the drawing has, it moves on by one
        // at most.
        self.rest += self.step;
        if self.rest >= self.whole {
            self.rest -= self.whole;
            self.at += 1;
        }
        Some(at)
    }
}

/// An image file, read and decoded each time it is rendered.
#[derive(Debug)]
pub struct FileImage {
    bytes: Bytes,
    /// The format as people call it: "PNG", "WebP", "farbfeld" and so on.
    format: &'static str,
    /// Width and height as shown, with the orientation applied; (1, 1) when
    /// the header claims more than may be decoded, so a huge claim never
    /// reaches the layout.
    size_px: (u32, u32),
    /// Whether the header claims more than may be decoded.
    too_large: bool,
    /// The size the header claims, oriented.
    claimed: (u32, u32),
    /// The format the decoder reads it as.
    codec: ImageFormat,
    /// Whether it is shown turned or mirrored from how it is stored.
    turned: bool,
    /// The most bytes reading a moving picture's frames may take: reading
    /// one (see [`animation::reading_bytes`]) and what is kept of the
    /// others.
    frames_budget: u64,
    /// Whether a reading of its frames took longer than it is waited for:
    /// each frame decoded whole whatever the size drawn, they are not read
    /// again at any size (and a reading left running stops at its next
    /// frame).
    frames_late: Arc<Late>,
    /// How long reading its frames is waited for.
    frames_deadline: Duration,
}

impl FileImage {
    /// Reads the header of the image file at `path`.
    ///
    /// # Errors
    /// When the file cannot be read or its header is not a valid header of a
    /// format few shows.
    pub fn open(path: &Path) -> Result<FileImage, ImageError> {
        FileImage::from_bytes(Bytes::Path(path.to_path_buf()))
    }

    /// Reads the header of the image in `bytes`.
    pub(crate) fn from_bytes(bytes: Bytes) -> Result<FileImage, ImageError> {
        let reader = reader(&bytes)
            .map_err(|e| io_failure(&e))?
            .with_guessed_format()
            .map_err(|e| io_failure(&e))?;
        let format = reader.format().and_then(name_of).ok_or_else(|| {
            ImageError("not an image few can show".to_owned())
        })?;
        let codec = reader.format().expect("named above");
        let mut decoder = reader.into_decoder().map_err(reason)?;
        let (w, h) = decoder.dimensions();
        let bytes_per_pixel =
            u64::from(decoder.color_type().bytes_per_pixel());
        let orientation = orientation_of(&mut decoder);
        let size_px = if swaps_sides(orientation) {
            (h, w)
        } else {
            (w, h)
        };
        if size_px.0 == 0 || size_px.1 == 0 {
            return Err(ImageError("the image is empty".to_owned()));
        }
        // Decoding holds the pixels as the file has them (floats take 12 or
        // 16 bytes a pixel), and drawing an 8-bit RGBA copy as well: count
        // whichever is more.
        let bytes_per_pixel = bytes_per_pixel.max(4);
        let too_large = size_px.0 > MAX_SIDE_PX
            || size_px.1 > MAX_SIDE_PX
            || u64::from(size_px.0) * u64::from(size_px.1) * bytes_per_pixel
                > MAX_DECODE_BYTES;
        Ok(FileImage {
            bytes,
            format,
            size_px: if too_large { (1, 1) } else { size_px },
            too_large,
            claimed: size_px,
            codec,
            turned: orientation != Orientation::NoTransforms,
            frames_budget: MAX_DECODE_BYTES,
            frames_late: Arc::new(Late::new()),
            frames_deadline: deadline::DEADLINE,
        })
    }

    /// The same picture whose frames are read within `bytes`.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_frames_budget(mut self, bytes: u64) -> FileImage {
        self.frames_budget = bytes;
        self
    }

    /// Walks its frames on a thread of its own, within the limits and the
    /// time drawings get (see [`animation::walk`]), handing each, as it is
    /// read, to `each` there, which says what it keeps of it; drawn
    /// `target` large when there is a target, else at its own size. `None`
    /// for a picture that can't move, when the walk gives up, and once
    /// `cancel` trips.
    fn walk_frames(
        &self,
        cancel: &Cancel,
        target: Option<(u32, u32)>,
        mut each: impl FnMut(DynamicImage, u32) -> ControlFlow<(), u64>
        + Send
        + 'static,
    ) -> Option<animation::Walked> {
        if !self.can_move() {
            return None;
        }
        let (bytes, codec, budget) =
            (self.bytes.clone(), self.codec, self.frames_budget);
        let (cancel, late) = (cancel.clone(), Arc::clone(&self.frames_late));
        // Keyed by its own size: every frame is decoded whole.
        let area = deadline::area(self.size_px);
        deadline::draw_within(
            self.frames_deadline,
            None,
            &self.frames_late,
            area,
            move || {
                let stop = || cancel.is_cancelled() || late.covers(area);
                Ok(animation::walk(
                    &bytes, codec, budget, target, &stop, &mut each,
                ))
            },
        )
        .ok()
        .flatten()
    }

    fn decode(&self) -> Result<DynamicImage, DecodeError> {
        let mut decoder =
            reader(&self.bytes)?.with_guessed_format()?.into_decoder()?;
        decoder.set_limits(limits())?;
        let orientation = orientation_of(&mut decoder);
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        Ok(image)
    }
}

impl ImageSource for FileImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        self.format
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.too_large.then_some(self.claimed)
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        // A drawing that can't keep within the budget is refused before the
        // picture is decoded.
        if !self.can_draw_at(target_px) {
            return Err(too_large());
        }
        drawn(self.decode().map_err(reason)?, target_px)
    }

    /// Whole, at whatever size it is drawn.
    fn decoding(&self, _target_px: (u32, u32)) -> Decoding {
        Decoding::Whole
    }

    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        if !self.can_draw_at(self.size_px) {
            return Err(too_large());
        }
        Ok(whole(self.decode().map_err(reason)?))
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        draws_smoothly(self.size_px, drawn_size(target_px))
    }

    /// Decoded at its own size, then resized as `Resize::of` chooses.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        !self.too_large
            && Resize::of(self.size_px, drawn_size(target_px)).is_some()
    }

    /// GIF, WebP and PNG pictures may move, within the limits.
    fn can_move(&self) -> bool {
        !self.too_large && animation::can_move(self.codec)
    }

    fn frames(
        &self,
        target_px: (u32, u32),
        cancel: &Cancel,
        mut each: FrameSink,
    ) -> Option<Animation> {
        let walked = self.walk_frames(
            cancel,
            Some(target_px),
            move |image, delay_ms| match drawn(image, target_px) {
                Ok(image) => each(AnimationFrame { image, delay_ms }),
                Err(_) => ControlFlow::Break(()),
            },
        )?;
        Some(Animation {
            frames: walked.frames,
            loops: walked.loops,
        })
    }

    /// The terminal keeps every frame decoded at its own size: each counts
    /// as kept, so all of them must fit in the budget together. A file
    /// longer than `takes` takes, or whose frames don't fit, has its frames
    /// counted (without decoding them), nothing more.
    fn animated_file(
        &self,
        cancel: &Cancel,
        takes: &dyn Fn(u64) -> bool,
    ) -> Option<AnimatedFile> {
        if self.turned || !self.can_move() {
            return None;
        }
        let stop = || cancel.is_cancelled();
        let frames = animation::frame_count(&self.bytes, self.codec, &stop)?;
        let frame_bytes =
            u64::from(self.size_px.0) * u64::from(self.size_px.1) * 4;
        // Reading the last frame, all the others are kept.
        let all = animation::reading_bytes(self.codec, self.size_px, None)
            .saturating_add(
                u64::from(frames - 1).saturating_mul(frame_bytes),
            );
        if all > self.frames_budget
            || !takes(self.bytes.open().ok()?.len().ok()?)
        {
            return Some(AnimatedFile {
                bytes: None,
                frames,
            });
        }
        let walked = self.walk_frames(cancel, None, move |_, _| {
            ControlFlow::Continue(frame_bytes)
        })?;
        let bytes = match &self.bytes {
            Bytes::Memory(held, _) => Arc::clone(held),
            Bytes::Path(_) | Bytes::Fetched(..) => {
                self.bytes.all(MAX_DECODE_BYTES).ok()??.shared()
            }
        };
        Some(AnimatedFile {
            bytes: Some(bytes),
            frames: walked.frames,
        })
    }
}

/// The limits every decode through the `image` crate is held to.
pub(crate) fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE_PX);
    limits.max_image_height = Some(MAX_SIDE_PX);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

/// `image` drawn `target_px` large (at least a pixel each way), resized as
/// [`scaled`] does.
///
/// # Errors
/// "too large to show" when no way of resizing it keeps within the budget.
pub(crate) fn drawn(
    image: DynamicImage,
    target_px: (u32, u32),
) -> Result<RgbaImage, ImageError> {
    let opaque = !image.color().has_alpha();
    // Out-of-range values (OpenEXR and HDR go beyond white) are clamped
    // first, so a bright spot doesn't light up its neighbours when the
    // picture shrinks.
    scaled_as(image.into_rgba8(), opaque, target_px)
}

/// `image`, decoded whole, as it is kept: 8-bit RGBA (out-of-range values
/// clamped, as [`drawn`] does), opaque when it has no alpha.
pub(crate) fn whole(image: DynamicImage) -> Decoded {
    let opaque = !image.color().has_alpha();
    kept(image.into_rgba8(), opaque)
}

/// `picture`, decoded whole, as it is kept, `opaque` or not.
pub(crate) fn kept(picture: Pixels, opaque: bool) -> Decoded {
    let (width, height) = picture.dimensions();
    Decoded {
        image: Arc::new(RgbaImage {
            width,
            height,
            pixels: picture.into_raw(),
        }),
        opaque,
    }
}

/// Whether no pixel of `pixels` (RGBA) sees through: for a decoder that
/// doesn't say whether its picture has alpha.
pub(crate) fn opaque(pixels: &[u8]) -> bool {
    let (pixels, _) = pixels.as_chunks::<4>();
    pixels.iter().all(|pixel| pixel[3] == u8::MAX)
}

/// The size a picture is drawn at, asked for `target_px`: at least a pixel
/// each way.
pub(crate) fn drawn_size(target_px: (u32, u32)) -> (u32, u32) {
    (target_px.0.max(1), target_px.1.max(1))
}

/// A reader of the image in `bytes`. A file's extension names its format
/// until its first bytes say otherwise; bytes in memory have only those.
fn reader(bytes: &Bytes) -> io::Result<ImageReader<BufReader<ByteReader>>> {
    let mut reader = ImageReader::new(BufReader::new(bytes.open()?));
    if let Some(format) =
        bytes.name().and_then(|p| ImageFormat::from_path(p).ok())
    {
        reader.set_format(format);
    }
    Ok(reader)
}

/// What people call the format, for the formats few shows.
fn name_of(format: ImageFormat) -> Option<&'static str> {
    Some(match format {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::Gif => "GIF",
        ImageFormat::WebP => "WebP",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Ico => "ICO",
        ImageFormat::Tiff => "TIFF",
        ImageFormat::Qoi => "QOI",
        ImageFormat::OpenExr => "OpenEXR",
        ImageFormat::Hdr => "HDR",
        ImageFormat::Pnm => "PNM",
        ImageFormat::Tga => "TGA",
        ImageFormat::Dds => "DDS",
        ImageFormat::Farbfeld => "farbfeld",
        _ => return None,
    })
}

/// How the picture must be turned to show upright; none when the file says
/// nothing usable.
fn orientation_of(decoder: &mut impl ImageDecoder) -> Orientation {
    decoder.orientation().unwrap_or(Orientation::NoTransforms)
}

pub(crate) fn swaps_sides(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// Why a decode failed, for people, in few's words whatever the decoder
/// said: past the limits, cut short (where the decoder tells that the file
/// ended), a kind few can't read, or damaged.
pub(crate) fn reason(e: DecodeError) -> ImageError {
    match e {
        DecodeError::Limits(_) => too_large(),
        DecodeError::IoError(e) => io_failure(&e),
        DecodeError::Unsupported(e) => match e.format_hint() {
            ImageFormatHint::Exact(format) if name_of(format).is_some() => {
                ImageError(format!(
                    "few can't read this kind of {} file",
                    name_of(format).expect("named")
                ))
            }
            _ => ImageError("few can't read this kind of picture".to_owned()),
        },
        DecodeError::Decoding(e) if ends_early(&e) => cut_short(),
        DecodeError::Decoding(_)
        | DecodeError::Parameter(_)
        | DecodeError::Encoding(_) => damaged(),
    }
}

/// Whether a decoder's error says the file ended before the picture did:
/// an I/O error saying so anywhere in its chain, or the GIF decoder's own.
fn ends_early(e: &(dyn Error + 'static)) -> bool {
    let mut next = Some(e);
    while let Some(e) = next {
        let io_eof = e
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof);
        let gif_eof = matches!(
            e.downcast_ref::<gif::DecodingError>(),
            Some(gif::DecodingError::UnexpectedEof)
        );
        if io_eof || gif_eof {
            return true;
        }
        next = e.source();
    }
    false
}

/// A read failed: the file ended too soon, or the system says why.
pub(crate) fn io_failure(e: &io::Error) -> ImageError {
    if e.kind() == io::ErrorKind::UnexpectedEof {
        cut_short()
    } else {
        ImageError(few_stream::io_reason(e))
    }
}

/// The file ends before the picture does.
pub(crate) fn cut_short() -> ImageError {
    ImageError("the file is cut short".to_owned())
}

/// The file's bytes make no picture.
pub(crate) fn damaged() -> ImageError {
    ImageError("the file is damaged".to_owned())
}

pub(crate) fn too_large() -> ImageError {
    ImageError("too large to show".to_owned())
}
