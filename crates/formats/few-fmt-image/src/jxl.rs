//! JPEG XL pictures, decoded with jxl-oxide.
//!
//! The picture is the file's first frame as shown (the layers that make it
//! put together), turned as its header says, in sRGB at 8 bits a channel:
//! brighter than white is white. An animation shows its first frame.

mod refusals;

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
#[cfg(feature = "test-support")]
use std::sync::Arc;
use std::time::Duration;

use few_doc::{Decoded, Decoding, ImageError, ImageSource, RgbaImage};
use image::RgbaImage as Pixels;
use jxl_bitstream::{Bitstream, ContainerParser, ParseEvent};
use jxl_oxide::color::ColourEncoding;
use jxl_oxide::{
    AllocTracker, ColorEncodingWithProfile, EnumColourEncoding, ImageHeader,
    InitializeResult, JxlImage as Decoder, RenderingIntent,
};
use jxl_oxide_common::Bundle;

use crate::bytes::{ByteReader, Bytes};
use crate::deadline::{self, Late};
use crate::source::{
    self, MAX_DRAWING_BYTES, MAX_FLOAT_DECODE_BYTES, MAX_SIDE_PX,
    drawing_bytes, drawn_size, too_large,
};

/// What a bare JPEG XL codestream starts with.
pub(crate) const CODESTREAM_SIGNATURE: &[u8] = b"\xFF\x0A";

/// What a JPEG XL file in its container starts with: the signature box.
pub(crate) const CONTAINER_SIGNATURE: &[u8] = b"\0\0\0\x0CJXL \r\n\x87\n";

/// The most of a codestream read for its image header, which takes a few
/// dozen bytes.
const HEADER_BYTES: usize = 64 * 1024;

/// The most of a file read to find its image header: a container's boxes of
/// metadata may come before its codestream.
const HEAD_BYTES: usize = 16 * 1024 * 1024;

/// How much of the file is handed to the decoder at a time.
const CHUNK_BYTES: usize = 64 * 1024;

/// What decoding takes besides the picture's pixels: the decoder's tables
/// and the like, about 3 MB for a small picture.
const DECODER_BYTES: u64 = 16 * 1024 * 1024;

/// Whether `bytes` are a JPEG XL file, by its signature.
pub(crate) fn sniff(bytes: &Bytes) -> bool {
    bytes.head(12).is_ok_and(|head| {
        head.starts_with(CODESTREAM_SIGNATURE)
            || head.starts_with(CONTAINER_SIGNATURE)
    })
}

/// Whether `head`, the start of a bare codestream, holds an image header
/// that makes sense, in full.
pub(crate) fn header_parses(head: &[u8]) -> bool {
    few_doc::catch_panic(|| {
        parse_header(head).is_ok_and(|header| header.is_some())
    })
    .unwrap_or(false)
}

/// What a JPEG XL file's image header says.
struct Header {
    /// The size as shown, turned as the header says.
    size: (u32, u32),
    /// How many colour channels the decoder works on: one for grey stored
    /// as it is, three otherwise (XYB, in which lossy pictures are coded,
    /// has three for grey too).
    colour_channels: u64,
    /// Channels besides the colour ones: transparency, depth and the like.
    extra_channels: u64,
    /// How long the colour profile the file carries is, coded.
    profile_bytes: u64,
}

/// The image header at the start of `codestream`, or `None` when it needs
/// more bytes than there are.
fn parse_header(codestream: &[u8]) -> Result<Option<Header>, ImageError> {
    let mut bits = Bitstream::new(codestream);
    let header = match ImageHeader::parse(&mut bits, ()) {
        Ok(header) => header,
        Err(e) if e.unexpected_eof() => return Ok(None),
        Err(_) => return Err(undecodable()),
    };
    // A colour profile follows, coded: how long it is comes first.
    let profile_bytes = if header.metadata.colour_encoding.want_icc() {
        match bits.read_u64() {
            Ok(bytes) => bytes,
            Err(e) if e.unexpected_eof() => return Ok(None),
            Err(_) => return Err(undecodable()),
        }
    } else {
        0
    };
    let metadata = &header.metadata;
    Ok(Some(Header {
        size: (
            header.width_with_orientation(),
            header.height_with_orientation(),
        ),
        colour_channels: if metadata.grayscale() && !metadata.xyb_encoded {
            1
        } else {
            3
        },
        extra_channels: metadata.ec_info.len() as u64,
        profile_bytes,
    }))
}

/// Reads the image header from the start of `file`, taking the codestream
/// out of its container's boxes when it is in one.
fn read_header(file: &mut impl Read) -> Result<Header, ImageError> {
    let mut parser = ContainerParser::new();
    let mut codestream = Vec::new();
    let mut unread = Vec::new();
    let mut chunk = [0; 4096];
    let mut total = 0;
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|e| crate::source::io_failure(&e))?;
        if n == 0 {
            return Err(cut_short());
        }
        total += n;
        unread.extend_from_slice(&chunk[..n]);
        for event in parser.feed_bytes(&unread) {
            if let ParseEvent::Codestream(bytes) =
                event.map_err(|_| undecodable())?
            {
                codestream.extend_from_slice(bytes);
            }
        }
        let consumed = parser.previous_consumed_bytes();
        unread.drain(..consumed);
        if let Some(header) = parse_header(&codestream)? {
            return Ok(header);
        }
        if codestream.len() >= HEADER_BYTES {
            return Err(ImageError(
                "its image header is too large".to_owned(),
            ));
        }
        if total >= HEAD_BYTES {
            return Err(ImageError(
                "the file describes no picture near its start".to_owned(),
            ));
        }
    }
}

/// What decoding a file takes, and how much of it the decoder's own count
/// may have.
struct Plan {
    /// The most bytes held at once, decoding or drawing; all there are when
    /// a side is too long.
    bytes: u64,
    /// What drawing the picture takes, once the decoder has let go.
    drawing: u64,
    /// What the decoder may allocate for its channels: what is left of the
    /// budget once the rest of the decode is counted.
    channel_bytes: u64,
}

impl Plan {
    /// The plan for decoding the picture `header` describes, from a file
    /// `file_bytes` long, and drawing it at `target` when that is known.
    fn of(
        header: &Header,
        file_bytes: u64,
        target: Option<(u32, u32)>,
    ) -> Plan {
        let (w, h) = header.size;
        if w > MAX_SIDE_PX || h > MAX_SIDE_PX {
            return Plan {
                bytes: u64::MAX,
                drawing: 0,
                channel_bytes: 0,
            };
        }
        let pixels = u64::from(w) * u64::from(h);
        // jxl-oxide keeps each channel as 32-bit numbers while it decodes
        // and again while it renders, 8 bytes a pixel in all (measured: 27
        // bytes a pixel for a 12 MP photo, the 8-bit samples included).
        let channels =
            (header.colour_channels + header.extra_channels) * pixels * 8;
        // Besides: the file's data, which it keeps; the profile, coded and
        // decoded; its tables; the 8-bit samples it hands out (at most four
        // a pixel) and the RGBA picture made of them.
        let rest = file_bytes
            .saturating_add(header.profile_bytes.saturating_mul(2))
            .saturating_add(DECODER_BYTES)
            .saturating_add(pixels * 8);
        // The drawing comes after: by then the decoder is gone.
        let drawing =
            target.map_or(0, |target| drawing_bytes((w, h), target));
        Plan {
            bytes: channels.saturating_add(rest).max(drawing),
            drawing,
            channel_bytes: MAX_FLOAT_DECODE_BYTES.saturating_sub(rest),
        }
    }

    /// Whether decoding takes more than its budget, or drawing more than
    /// a drawing may.
    fn too_large(&self) -> bool {
        self.bytes > MAX_FLOAT_DECODE_BYTES
            || self.drawing > MAX_DRAWING_BYTES
    }
}

/// Something to run first on the drawing thread: tests make drawing slow or
/// fail with it.
#[cfg(feature = "test-support")]
type Hook = Arc<dyn Fn() + Send + Sync>;

/// A JPEG XL file, read and decoded each time it is rendered.
pub struct JxlImage {
    bytes: Bytes,
    /// The size as shown, turned as the header says; (1, 1) when it is more
    /// than may be decoded, so a huge claim never reaches the layout.
    size_px: (u32, u32),
    too_large: bool,
    /// The size its header claims, turned.
    claimed: (u32, u32),
    /// What its header says, and how long its file was, when it opened:
    /// what its plan for a drawing is made of.
    header: Header,
    file_bytes: u64,
    /// Whether a drawing took too long: decoded whole whatever the size
    /// drawn, it is not tried again at any size.
    late: Late,
    deadline: Duration,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
    /// What the decoder's own count allows, instead of what the budget
    /// leaves.
    #[cfg(feature = "test-support")]
    tracker_limit: Option<u64>,
}

impl std::fmt::Debug for JxlImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JxlImage")
            .field("bytes", &self.bytes)
            .field("size_px", &self.size_px)
            .finish_non_exhaustive()
    }
}

impl JxlImage {
    /// Reads the image header of the JPEG XL file at `path`.
    ///
    /// # Errors
    /// When the file cannot be read, is cut short in its header, or its
    /// header is not one of a JPEG XL picture.
    pub fn open(path: &Path) -> Result<JxlImage, ImageError> {
        JxlImage::from_bytes(Bytes::Path(path.to_path_buf()))
    }

    /// Reads the image header of the JPEG XL file in `bytes`.
    pub(crate) fn from_bytes(bytes: Bytes) -> Result<JxlImage, ImageError> {
        let (mut file, file_bytes) = opened(&bytes)?;
        let header = few_doc::catch_panic(|| read_header(&mut file))
            .unwrap_or_else(|_| Err(undecodable()))?;
        let plan = Plan::of(&header, file_bytes, None);
        Ok(JxlImage {
            bytes,
            size_px: if plan.too_large() {
                (1, 1)
            } else {
                header.size
            },
            too_large: plan.too_large(),
            claimed: header.size,
            header,
            file_bytes,
            late: Late::new(),
            deadline: deadline::DEADLINE,
            #[cfg(feature = "test-support")]
            hook: None,
            #[cfg(feature = "test-support")]
            tracker_limit: None,
        })
    }

    /// Waits `deadline` for a decode instead of the usual time, and runs
    /// `hook` first on the decoding thread.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_hook(
        mut self,
        deadline: Duration,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> JxlImage {
        self.deadline = deadline;
        self.hook = Some(Arc::new(hook));
        self
    }

    /// Lets the decoder's own count of what it allocates for pictures reach
    /// `bytes`, instead of what the budget leaves.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_tracker_limit(mut self, bytes: u64) -> JxlImage {
        self.tracker_limit = Some(bytes);
        self
    }

    /// The bytes drawing the picture at `target_px` is counted to take.
    ///
    /// # Errors
    /// When the file can no longer be read.
    #[cfg(feature = "test-support")]
    pub fn planned_bytes(
        &self,
        target_px: (u32, u32),
    ) -> Result<u64, ImageError> {
        let (mut file, file_bytes) = opened(&self.bytes)?;
        let header = read_header(&mut file)?;
        Ok(Plan::of(&header, file_bytes, Some(drawn_size(target_px))).bytes)
    }
}

/// A reader at the start of `bytes`, and how many there are.
fn opened(bytes: &Bytes) -> Result<(ByteReader, u64), ImageError> {
    let reason = |e: std::io::Error| crate::source::io_failure(&e);
    let file = bytes.open().map_err(reason)?;
    let len = file.len().map_err(reason)?;
    Ok((file, len))
}

impl ImageSource for JxlImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        "JPEG XL"
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.too_large.then_some(self.claimed)
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        source::draws_smoothly(self.size_px, drawn_size(target_px))
    }

    /// Its plan for that drawing, from what its header said when it
    /// opened, keeps within the budgets: see `Plan::of`.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        let target = Some(drawn_size(target_px));
        !self.too_large
            && !Plan::of(&self.header, self.file_bytes, target).too_large()
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        if !self.can_draw_at(target_px) {
            return Err(too_large());
        }
        // A hostile file can keep the decoder busy for long: it is waited
        // for only so long.
        let job = Job {
            bytes: self.bytes.clone(),
            #[cfg(feature = "test-support")]
            hook: self.hook.clone(),
            #[cfg(feature = "test-support")]
            tracker_limit: self.tracker_limit,
        };
        let target = drawn_size(target_px);
        // Decoded whole whatever the size drawn: a drawing that took too
        // long would take as long smaller.
        deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            deadline::area(self.size_px),
            move || job.draw(target),
        )
    }

    /// Whole, at whatever size it is drawn.
    fn decoding(&self, _target_px: (u32, u32)) -> Decoding {
        Decoding::Whole
    }

    /// Within the budget and the time its drawings get, as a drawing at its
    /// own size.
    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        if !self.can_draw_at(self.size_px) {
            return Err(too_large());
        }
        let job = Job {
            bytes: self.bytes.clone(),
            #[cfg(feature = "test-support")]
            hook: self.hook.clone(),
            #[cfg(feature = "test-support")]
            tracker_limit: self.tracker_limit,
        };
        let own = self.size_px;
        deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            deadline::area(own),
            move || {
                job.hooked();
                let (picture, opaque) = job.decode(own)?;
                Ok(source::kept(picture, opaque))
            },
        )
    }
}

/// What the decoding thread owns.
struct Job {
    bytes: Bytes,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
    #[cfg(feature = "test-support")]
    tracker_limit: Option<u64>,
}

impl Job {
    /// The picture at `target`.
    fn draw(&self, target: (u32, u32)) -> Result<RgbaImage, ImageError> {
        self.hooked();
        let (picture, opaque) = self.decode(target)?;
        source::scaled_as(picture, opaque, target)
    }

    /// Runs the test's hook, when there is one.
    fn hooked(&self) {
        #[cfg(feature = "test-support")]
        if let Some(hook) = &self.hook {
            hook();
        }
    }

    /// The picture at the size it is shown, to be drawn at `target`, and
    /// whether it is opaque (it has no alpha channel).
    fn decode(
        &self,
        target: (u32, u32),
    ) -> Result<(Pixels, bool), ImageError> {
        // The file is read again: what it says now counts, limits included.
        let (mut file, file_bytes) = opened(&self.bytes)?;
        let header = read_header(&mut file)?;
        let plan = Plan::of(&header, file_bytes, Some(target));
        if plan.too_large() {
            return Err(too_large());
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|e| crate::source::io_failure(&e))?;
        let limit = plan.channel_bytes;
        #[cfg(feature = "test-support")]
        let limit = self.tracker_limit.unwrap_or(limit);
        let tracker = AllocTracker::with_limit(
            usize::try_from(limit).unwrap_or(usize::MAX),
        );
        let (decoded, refused) =
            refusals::watching(|| decoded(&mut file, tracker));
        decoded.map_err(|failure| match failure {
            Failure::Said(reason) => reason,
            Failure::Decoder(e) if refused || out_of_memory(&*e) => {
                too_large()
            }
            Failure::Decoder(_) => undecodable(),
        })
    }
}

/// Why decoding stopped.
enum Failure {
    /// For a reason few gives.
    Said(ImageError),
    /// For the decoder's reason.
    Decoder(Box<dyn std::error::Error + Send + Sync>),
}

impl From<ImageError> for Failure {
    fn from(reason: ImageError) -> Failure {
        Failure::Said(reason)
    }
}

/// The first frame of `file` as RGBA, decoded with jxl-oxide counting what
/// it allocates for pictures with `tracker`, and whether it is opaque (it
/// has no alpha channel).
fn decoded(
    file: &mut ByteReader,
    tracker: AllocTracker,
) -> Result<(Pixels, bool), Failure> {
    let mut image = first_frame(file, tracker)?;
    if image.pixel_format().has_black() {
        return Err(
            ImageError("CMYK pictures can't be shown".to_owned()).into()
        );
    }
    if converts_to_srgb(&image) {
        let intent = RenderingIntent::Relative;
        image.request_color_encoding(
            if image.image_header().metadata.grayscale() {
                EnumColourEncoding::gray_srgb(intent)
            } else {
                EnumColourEncoding::srgb(intent)
            },
        );
    }
    let colours = if image.pixel_format().is_grayscale() {
        1
    } else {
        3
    };
    let render = image.render_frame(0).map_err(Failure::Decoder)?;
    let mut stream = render.stream();
    let (width, height) = (stream.width(), stream.height());
    let channels = stream.channels() as usize;
    if channels != colours && channels != colours + 1 {
        return Err(undecodable().into());
    }
    let pixels = width as usize * height as usize;
    let mut samples = vec![0; pixels * channels];
    stream.write_to_buffer(&mut samples);
    let mut rgba = Vec::with_capacity(pixels * 4);
    for pixel in samples.chunks_exact(channels) {
        let alpha = if channels > colours {
            pixel[colours]
        } else {
            255
        };
        if colours == 1 {
            rgba.extend_from_slice(&[pixel[0], pixel[0], pixel[0], alpha]);
        } else {
            rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], alpha]);
        }
    }
    let picture =
        Pixels::from_raw(width, height, rgba).ok_or_else(undecodable)?;
    Ok((picture, channels == colours))
}

/// The decoder, fed `file` up to the end of its first frame as shown (the
/// frames it is made of, layers and all), and no further: the rest of an
/// animation is never read.
fn first_frame(
    file: &mut ByteReader,
    tracker: AllocTracker,
) -> Result<Decoder, Failure> {
    let mut uninit = Decoder::builder().alloc_tracker(tracker).build_uninit();
    let mut buf = vec![0; CHUNK_BYTES];
    let mut held = 0;
    let mut read_more =
        |buf: &mut Vec<u8>, held: &mut usize| -> Result<(), ImageError> {
            if *held == buf.len() {
                buf.resize(buf.len() * 2, 0);
            }
            let n = file
                .read(&mut buf[*held..])
                .map_err(|e| crate::source::io_failure(&e))?;
            if n == 0 {
                return Err(cut_short());
            }
            *held += n;
            Ok(())
        };
    let mut image = loop {
        read_more(&mut buf, &mut held)?;
        let consumed =
            uninit.feed_bytes(&buf[..held]).map_err(Failure::Decoder)?;
        buf.copy_within(consumed..held, 0);
        held -= consumed;
        uninit = match uninit.try_init().map_err(Failure::Decoder)? {
            InitializeResult::NeedMoreData(uninit) => uninit,
            InitializeResult::Initialized(image) => break image,
        };
    };
    while image.num_loaded_keyframes() == 0 {
        if image.is_loading_done() {
            return Err(ImageError(
                "the file has no picture to show".to_owned(),
            )
            .into());
        }
        read_more(&mut buf, &mut held)?;
        let consumed =
            image.feed_bytes(&buf[..held]).map_err(Failure::Decoder)?;
        buf.copy_within(consumed..held, 0);
        held -= consumed;
    }
    Ok(image)
}

/// Whether the decoder can turn the picture's colours into sRGB itself: a
/// picture coded in XYB, or described by a colour space it knows, or by a
/// profile that comes down to one. Others would need a colour management
/// system, and are shown as they are, as sRGB.
fn converts_to_srgb(image: &Decoder) -> bool {
    let metadata = &image.image_header().metadata;
    if metadata.xyb_encoded {
        return true;
    }
    match &metadata.colour_encoding {
        ColourEncoding::Enum(_) => true,
        ColourEncoding::IccProfile(_) => image
            .original_icc()
            .and_then(|icc| ColorEncodingWithProfile::with_icc(icc).ok())
            .is_some_and(|known| known.icc_profile().is_empty()),
    }
}

/// Whether the decoder's error is, or comes from, an allocation its count
/// refused.
fn out_of_memory(e: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(e), |e| e.source())
        .any(|e| e.downcast_ref::<jxl_grid::OutOfMemory>().is_some())
}

fn undecodable() -> ImageError {
    ImageError("its JPEG XL data could not be decoded".to_owned())
}

fn cut_short() -> ImageError {
    ImageError("the file is cut short".to_owned())
}
