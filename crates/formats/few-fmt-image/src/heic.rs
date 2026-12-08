//! HEIC pictures: HEVC pictures in a HEIF container, as iPhones take them.
//!
//! A file is one when its file type box names a brand of HEVC pictures, or
//! only HEIF's own (`mif1`, `msf1`, which AVIF files name too) and its
//! description shows a primary item that is an HEVC picture (`hvc1`) or
//! made of them (a grid, an overlay); never when it names AVIF, or its
//! description shows a primary item coded otherwise. That holds in every
//! build.
//!
//! What decodes one is chosen when it opens. On macOS it is the system's
//! own decoder, ImageIO (see `system.rs`), whose licence for HEVC is
//! Apple's. Elsewhere only a build with the `heic` feature decodes them,
//! with heic-rs (see `decode.rs`), as HEVC is covered by patents and the
//! decoder is young. Either way, what the file's description lists is
//! checked before the decoder reads it (see `description.rs`). With
//! neither, a HEIC file opens as a picture of the size its description
//! gives (`ispe`, cut by `clap`, turned by `irot`), as a build that reads
//! it shows it, that says this build can't read it.

#[cfg(feature = "heic")]
mod decode;
#[cfg(any(feature = "heic", target_os = "macos"))]
mod description;
#[cfg(any(feature = "heic", target_os = "macos"))]
mod sps;
#[cfg(target_os = "macos")]
mod system;

use std::path::Path;
#[cfg(all(
    any(feature = "heic", target_os = "macos"),
    feature = "test-support"
))]
use std::sync::Arc;
#[cfg(any(feature = "heic", target_os = "macos"))]
use std::time::Duration;

use few_doc::{ImageError, ImageSource, RgbaImage};
#[cfg(feature = "heic")]
use image::RgbaImage as Pixels;

use crate::avif::boxes::{damaged, read_content};
use crate::avif::container::{self, Description};
use crate::bytes::Bytes;
#[cfg(any(feature = "heic", target_os = "macos"))]
use crate::deadline::Late;
use crate::signature;
#[cfg(feature = "heic")]
use crate::source;
use crate::source::MAX_DECODE_BYTES;
#[cfg(any(not(feature = "heic"), target_os = "macos"))]
use crate::source::MAX_SIDE_PX;
#[cfg(any(feature = "heic", target_os = "macos"))]
use crate::source::{drawn_size, too_large};

/// The brands of HEVC pictures: still, extended, multiview and scalable
/// ones, and their sequences.
const HEVC_BRANDS: [&[u8; 4]; 8] = [
    b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx", b"hevm", b"hevs",
];

/// HEIF's own brands, for pictures and for sequences: they say nothing of
/// the coding.
const HEIF_BRANDS: [&[u8; 4]; 2] = [b"mif1", b"msf1"];

/// How far into a file its description may end: 16 MiB of it, after up to
/// 64 KiB of boxes before it.
const DESCRIPTION_END: u64 = 16 * 1024 * 1024 + 64 * 1024;

/// Whether `head`, the start of a file, is a HEIC file's: its file type box
/// names one of [`HEVC_BRANDS`], or one of [`HEIF_BRANDS`] and its
/// description (as much as `head` holds) shows its primary item's pictures
/// are HEVC. Never when it names AVIF (such a file is AVIF's, whatever its
/// picture), or the description shows another coding.
pub(crate) fn is_heic(head: &[u8]) -> bool {
    if signature::is_avif(head) {
        return false;
    }
    let hevc =
        signature::names_brand(head, |brand| HEVC_BRANDS.contains(&brand));
    if !hevc
        && !signature::names_brand(head, |brand| HEIF_BRANDS.contains(&brand))
    {
        return false;
    }
    let coding = container::meta_in(head)
        .and_then(|meta| Description::new(meta).ok()?.coding().ok()?);
    match coding {
        Some(coding) => &coding == b"hvc1",
        None => hevc,
    }
}

/// Whether `bytes` are a HEIC file, by as much of their start as telling
/// formats apart reads.
pub(crate) fn sniff(bytes: &Bytes) -> bool {
    bytes
        .head(few_format::PROBE_LEN as u64)
        .is_ok_and(|head| is_heic(&head))
}

#[cfg(all(target_os = "macos", feature = "test-support"))]
thread_local! {
    /// Whether HEIC pictures opened on this thread may decode with the
    /// system's own decoder.
    static SYSTEM_DECODER: std::cell::Cell<bool> =
        const { std::cell::Cell::new(true) };
}

/// Whether HEIC pictures this thread opens from now on may decode with the
/// system's own decoder, as they may at first. Without it they decode as on
/// a system that has none: with heic-rs in a build with the `heic` feature,
/// else not at all. Tests use it to cover those builds on macOS too;
/// elsewhere it changes nothing.
#[cfg(feature = "test-support")]
pub fn heic_system_decoder_on_this_thread(allowed: bool) {
    #[cfg(target_os = "macos")]
    SYSTEM_DECODER.with(|system| system.set(allowed));
    #[cfg(not(target_os = "macos"))]
    let _ = allowed;
}

/// Whether the system's own decoder decodes the HEIC pictures opened now:
/// whenever its frameworks load.
#[cfg(target_os = "macos")]
fn system_decodes() -> bool {
    #[cfg(feature = "test-support")]
    if !SYSTEM_DECODER.with(std::cell::Cell::get) {
        return false;
    }
    apple_imageio::is_available()
}

/// What decodes the HEVC in HEIC pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HevcDecoder {
    /// The system's own decoder (macOS).
    System,
    /// heic-rs, built into a build with the `heic` feature.
    Own,
    /// Nothing: HEIC pictures are found but can't be shown.
    None,
}

/// What would decode a HEIC picture opened now.
pub fn hevc_decoder() -> HevcDecoder {
    #[cfg(target_os = "macos")]
    if system_decodes() {
        return HevcDecoder::System;
    }
    if cfg!(feature = "heic") {
        HevcDecoder::Own
    } else {
        HevcDecoder::None
    }
}

/// Something to run first on the drawing thread: tests make drawing slow or
/// fail with it.
#[cfg(all(
    any(feature = "heic", target_os = "macos"),
    feature = "test-support"
))]
type Hook = Arc<dyn Fn() + Send + Sync>;

/// A HEIC file, read and decoded each time it is rendered (by a decoder the
/// build has).
pub struct HeicImage {
    bytes: Bytes,
    /// The size as shown; (1, 1) when it is more than may be decoded, so a
    /// huge claim never reaches the layout.
    size_px: (u32, u32),
    /// The size past the limits it claims, when it does.
    claimed: Option<(u32, u32)>,
    decoder: Decoder,
}

impl std::fmt::Debug for HeicImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeicImage")
            .field("bytes", &self.bytes)
            .field("size_px", &self.size_px)
            .finish_non_exhaustive()
    }
}

/// What draws a HEIC picture, chosen when it opens.
enum Decoder {
    /// The system's own decoder.
    #[cfg(target_os = "macos")]
    System(Drawing),
    /// heic-rs, and what decoding the picture takes, as its file said when
    /// it opened.
    #[cfg(feature = "heic")]
    HeicRs(Drawing, decode::Plan),
    /// None: drawing says this build can't read HEIC.
    #[cfg(not(feature = "heic"))]
    Neither,
}

/// A decoder's drawing of a picture, on a thread of its own and waited for
/// only so long: neither decoder is few's own, and heic-rs is young.
#[cfg(any(feature = "heic", target_os = "macos"))]
struct Drawing {
    /// The smallest drawing, by the area its work goes with, that took too
    /// long: one at least as large is not tried again.
    late: Late,
    deadline: Duration,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

/// How a decoder draws the picture in its file's bytes at a size.
#[cfg(any(feature = "heic", target_os = "macos"))]
type Draw = fn(&Bytes, (u32, u32)) -> Result<RgbaImage, ImageError>;

#[cfg(any(feature = "heic", target_os = "macos"))]
impl Drawing {
    fn new() -> Drawing {
        Drawing {
            late: Late::new(),
            deadline: crate::deadline::DEADLINE,
            #[cfg(feature = "test-support")]
            hook: None,
        }
    }

    /// The picture in `bytes` at `target_px`, made by `draw` on a thread of
    /// its own, its work going with `area` pixels: a decode that runs on
    /// and on is waited for only so long, and a panic in it is a reason.
    fn draw(
        &self,
        bytes: &Bytes,
        target_px: (u32, u32),
        area: u64,
        draw: Draw,
    ) -> Result<RgbaImage, ImageError> {
        let bytes = bytes.clone();
        #[cfg(feature = "test-support")]
        let hook = self.hook.clone();
        let target = drawn_size(target_px);
        crate::deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            area,
            move || {
                #[cfg(feature = "test-support")]
                if let Some(hook) = &hook {
                    hook();
                }
                draw(&bytes, target)
            },
        )
    }
}

/// The start of a file up to the end of its description (its meta box),
/// and how long the file is.
struct Described {
    start: Vec<u8>,
    /// Where the meta box's content starts.
    #[cfg(any(not(feature = "heic"), target_os = "macos"))]
    meta: usize,
    #[cfg(any(feature = "heic", target_os = "macos"))]
    file_len: u64,
}

impl Described {
    fn read(bytes: &Bytes) -> Result<Described, ImageError> {
        let reason = |e: std::io::Error| crate::source::io_failure(&e);
        let mut file = bytes.open().map_err(reason)?;
        let file_len = file.len().map_err(reason)?;
        let meta = container::find_meta(&mut file, file_len)?;
        if meta.end > DESCRIPTION_END {
            return Err(damaged());
        }
        Ok(Described {
            start: read_content(&mut file, 0, meta.end)?,
            #[cfg(any(not(feature = "heic"), target_os = "macos"))]
            meta: meta.content as usize,
            #[cfg(any(feature = "heic", target_os = "macos"))]
            file_len,
        })
    }

    /// The description: the meta box's content.
    #[cfg(any(not(feature = "heic"), target_os = "macos"))]
    fn meta(&self) -> &[u8] {
        &self.start[self.meta..]
    }

    /// The size the description gives the picture as shown: its `ispe`, cut
    /// by `clap`, turned by `irot` (the order HEIF files give them in);
    /// none without `ispe`.
    #[cfg(any(not(feature = "heic"), target_os = "macos"))]
    fn size(&self) -> Result<Option<(u32, u32)>, ImageError> {
        let properties = Description::new(self.meta())?.properties()?;
        Ok(properties
            .size
            .map(|(w, h)| match properties.crop {
                Some((cw, ch))
                    if (1..=w).contains(&cw) && (1..=h).contains(&ch) =>
                {
                    (cw, ch)
                }
                _ => (w, h),
            })
            .map(|(w, h)| {
                if properties.turns.unwrap_or(0) % 2 == 1 {
                    (h, w)
                } else {
                    (w, h)
                }
            }))
    }
}

impl HeicImage {
    /// Reads the description of the HEIC file at `path`.
    ///
    /// # Errors
    /// When the file cannot be read, or its description is cut short or
    /// damaged.
    pub fn open(path: &Path) -> Result<HeicImage, ImageError> {
        HeicImage::from_bytes(Bytes::Path(path.to_path_buf()))
    }

    /// Reads the description of the HEIC file in `bytes`, and chooses what
    /// decodes it.
    pub(crate) fn from_bytes(bytes: Bytes) -> Result<HeicImage, ImageError> {
        let described = Described::read(&bytes)?;
        #[cfg(target_os = "macos")]
        if system_decodes() {
            let size = system::opened(&described)?;
            let too_large = !within_limits(size);
            return Ok(HeicImage::decoded(
                bytes,
                size,
                too_large,
                Decoder::System,
            ));
        }
        #[cfg(feature = "heic")]
        {
            HeicImage::planned(bytes, &described)
        }
        #[cfg(not(feature = "heic"))]
        {
            HeicImage::unread(bytes, &described)
        }
    }

    /// The picture in `bytes`, shown at `size`, decoded by `decoder`; when
    /// it is `too_large` (more than may be decoded) shown as (1, 1),
    /// claiming `size`, and never decoded.
    #[cfg(any(feature = "heic", target_os = "macos"))]
    fn decoded(
        bytes: Bytes,
        size: (u32, u32),
        too_large: bool,
        decoder: impl FnOnce(Drawing) -> Decoder,
    ) -> HeicImage {
        HeicImage {
            bytes,
            size_px: if too_large { (1, 1) } else { size },
            claimed: too_large.then_some(size),
            decoder: decoder(Drawing::new()),
        }
    }

    /// The picture `described`, to be decoded with heic-rs, once what
    /// decoding it takes is worked out.
    #[cfg(feature = "heic")]
    fn planned(
        bytes: Bytes,
        described: &Described,
    ) -> Result<HeicImage, ImageError> {
        // Only the description is read, and of the rest at most the first
        // bytes of a grid's own description: drawing reads the file.
        let whole = described.start.len() as u64 == described.file_len;
        let plan = few_doc::catch_panic(|| {
            decode::Plan::of(
                &described.start,
                described.file_len,
                (!whole).then_some(&bytes),
            )
        })
        .unwrap_or_else(|_| Err(damaged().into()))
        .map_err(decode::Failure::reason)?;
        let too_large = plan.too_large(None);
        Ok(HeicImage::decoded(
            bytes,
            plan.claimed,
            too_large,
            |drawing| Decoder::HeicRs(drawing, plan),
        ))
    }

    /// The picture `described`, which this build can't decode, at the size
    /// a build that decodes it shows it at.
    #[cfg(not(feature = "heic"))]
    fn unread(
        bytes: Bytes,
        described: &Described,
    ) -> Result<HeicImage, ImageError> {
        let size = described.size()?;
        Ok(HeicImage {
            bytes,
            size_px: size
                .filter(|&size| within_limits(size))
                .unwrap_or((1, 1)),
            claimed: size.filter(|&size| !within_limits(size)),
            decoder: Decoder::Neither,
        })
    }

    /// Waits `deadline` for a decode instead of the usual time, and runs
    /// `hook` first on the decoding thread.
    #[cfg(all(
        any(feature = "heic", target_os = "macos"),
        feature = "test-support"
    ))]
    #[must_use]
    pub fn with_hook(
        mut self,
        deadline: Duration,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> HeicImage {
        let hooked = |drawing: &mut Drawing| {
            drawing.deadline = deadline;
            drawing.hook = Some(Arc::new(hook));
        };
        match &mut self.decoder {
            #[cfg(target_os = "macos")]
            Decoder::System(drawing) => hooked(drawing),
            #[cfg(feature = "heic")]
            Decoder::HeicRs(drawing, _) => hooked(drawing),
            #[cfg(not(feature = "heic"))]
            Decoder::Neither => {}
        }
        self
    }

    /// The picture at `target_px`, drawn by `draw` within `drawing`'s time,
    /// its work going with `area` pixels, once it is one it can be drawn
    /// at.
    #[cfg(any(feature = "heic", target_os = "macos"))]
    fn drawn_with(
        &self,
        drawing: &Drawing,
        target_px: (u32, u32),
        area: u64,
        draw: Draw,
    ) -> Result<RgbaImage, ImageError> {
        if !self.can_draw_at(target_px) {
            return Err(too_large());
        }
        drawing.draw(&self.bytes, target_px, area, draw)
    }

    /// The bytes drawing the picture at `target_px` with heic-rs is counted
    /// to take.
    ///
    /// # Errors
    /// When the file can no longer be read.
    #[cfg(all(feature = "heic", feature = "test-support"))]
    pub fn planned_bytes(
        &self,
        target_px: (u32, u32),
    ) -> Result<u64, ImageError> {
        let file = self
            .bytes
            .all(MAX_DECODE_BYTES)
            .map_err(|e| crate::source::io_failure(&e))?
            .ok_or_else(too_large)?;
        let plan = decode::Plan::of(&file, file.len() as u64, None)
            .map_err(decode::Failure::reason)?;
        Ok(plan.bytes(Some(drawn_size(target_px))))
    }
}

/// Whether a picture `size` large may be decoded: at most 16 384 pixels a
/// side and 512 MiB as RGBA.
#[cfg(any(not(feature = "heic"), target_os = "macos"))]
fn within_limits((w, h): (u32, u32)) -> bool {
    (1..=MAX_SIDE_PX).contains(&w)
        && (1..=MAX_SIDE_PX).contains(&h)
        && u64::from(w) * u64::from(h) * 4 <= MAX_DECODE_BYTES
}

/// The picture in `bytes` at `target`, decoded with heic-rs.
#[cfg(feature = "heic")]
fn drawn_by_heic_rs(
    bytes: &Bytes,
    target: (u32, u32),
) -> Result<RgbaImage, ImageError> {
    // The file is read again: what it says now counts, limits included.
    let file = bytes
        .all(MAX_DECODE_BYTES)
        .map_err(|e| crate::source::io_failure(&e))?
        .ok_or_else(too_large)?;
    let plan = decode::Plan::of(&file, file.len() as u64, None)
        .map_err(decode::Failure::reason)?;
    if plan.too_large(Some(target)) {
        return Err(too_large());
    }
    let image = decode::picture(&file, &plan)?;
    drop(file);
    let picture = Pixels::from_raw(image.width, image.height, image.data)
        .ok_or_else(damaged)?;
    source::scaled(picture, target)
}

impl ImageSource for HeicImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        "HEIC"
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.claimed
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        let target = (target_px.0.max(1), target_px.1.max(1));
        crate::source::draws_smoothly(self.size_px, target)
    }

    /// With heic-rs, by its plan. With the system's decoder, by the sides
    /// and the RGBA bytes of what it hands back (see
    /// `system::decoded_size`) and of the drawing few resizes that to,
    /// as `Resize::of` chooses. Without a decoder, at no size: it can't be
    /// drawn.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        if self.claimed.is_some() {
            return false;
        }
        match &self.decoder {
            #[cfg(target_os = "macos")]
            Decoder::System(_) => {
                let target = drawn_size(target_px);
                let decoded = system::decoded_size(self.size_px, target);
                crate::source::Resize::of(decoded, target).is_some()
            }
            #[cfg(feature = "heic")]
            Decoder::HeicRs(_, plan) => {
                !plan.too_large(Some(drawn_size(target_px)))
            }
            #[cfg(not(feature = "heic"))]
            Decoder::Neither => {
                let _ = target_px;
                false
            }
        }
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        match &self.decoder {
            // The system decodes at about the size drawn: its work goes
            // with that.
            #[cfg(target_os = "macos")]
            Decoder::System(drawing) => {
                let area = crate::deadline::area(drawn_size(target_px));
                self.drawn_with(drawing, target_px, area, system::drawn)
            }
            // heic-rs decodes the whole picture whatever the size drawn.
            #[cfg(feature = "heic")]
            Decoder::HeicRs(drawing, _) => {
                let area = crate::deadline::area(self.size_px);
                self.drawn_with(drawing, target_px, area, drawn_by_heic_rs)
            }
            #[cfg(not(feature = "heic"))]
            Decoder::Neither => {
                let _ = target_px;
                Err(ImageError("this build can't read HEIC".to_owned()))
            }
        }
    }

    /// The system decodes at about the size drawn (see
    /// `system::decoded_size`), heic-rs the whole picture; without a
    /// decoder, nothing is decoded.
    fn decoding(&self, target_px: (u32, u32)) -> few_doc::Decoding {
        use few_doc::Decoding;
        match &self.decoder {
            #[cfg(target_os = "macos")]
            Decoder::System(_) => {
                let decoded =
                    system::decoded_size(self.size_px, drawn_size(target_px));
                if decoded == self.size_px {
                    Decoding::Whole
                } else {
                    Decoding::Smaller
                }
            }
            #[cfg(feature = "heic")]
            Decoder::HeicRs(..) => {
                let _ = target_px;
                Decoding::Whole
            }
            #[cfg(not(feature = "heic"))]
            Decoder::Neither => {
                let _ = target_px;
                Decoding::Drawn
            }
        }
    }

    /// Drawn at its own size, as any drawing is, within the time it gets;
    /// opaque when no pixel of it sees through.
    fn decode_whole(&self) -> Result<few_doc::Decoded, ImageError> {
        let image = self.render(self.size_px)?;
        let opaque = crate::source::opaque(&image.pixels);
        Ok(few_doc::Decoded {
            image: std::sync::Arc::new(image),
            opaque,
        })
    }
}
