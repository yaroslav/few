//! Moving pictures: the frames of animated GIF, WebP and PNG files, read
//! with the image crate's animation decoders, within limits.

use std::io::{BufReader, Read, Seek};
use std::num::NonZeroU32;
use std::ops::ControlFlow;

use few_doc::Loops;
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::metadata::Orientation;
use image::{
    AnimationDecoder, Delay, DynamicImage, ImageDecoder, ImageFormat,
};

use crate::bytes::Bytes;
use crate::source::{Resize, limits};

/// The most frames a moving picture may have and still play.
pub(crate) const MAX_FRAMES: u32 = 1000;

/// Delays shorter than this (none at all too) are taken as
/// [`STAND_IN_DELAY_MS`], as browsers take a GIF's: files meant to play as
/// fast as they can would otherwise race.
const SHORTEST_DELAY_MS: u32 = 20;
const STAND_IN_DELAY_MS: u32 = 100;

/// What reading one frame takes besides the picture's frames themselves,
/// whatever its size: the decoders' and the compressor's own tables.
const FIXED_BYTES: u64 = 4 << 20;

/// What walking a moving picture's frames found.
pub(crate) struct Walked {
    /// How many frames it has.
    pub(crate) frames: u32,
    /// How many times they play.
    pub(crate) loops: Loops,
}

/// Whether pictures of `format` can move.
pub(crate) fn can_move(format: ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Gif | ImageFormat::WebP | ImageFormat::Png
    )
}

/// Walks the frames of the moving picture in `bytes`, a file of `format`,
/// handing each, turned upright, to `each` with its delay in milliseconds;
/// `each` says how many bytes it keeps of it, or that it wants no more,
/// which ends the walk there. Its frames are counted first, without
/// decoding them, and the walk gives that count (also when `each` ended
/// it).
///
/// Before each frame is decoded, what reading it takes (see
/// [`reading_bytes`]; drawn `target` large, when it is to be drawn) and
/// what was kept of the frames before it must fit in `budget`.
///
/// `None` (and only some frames handed over) when it is not a moving
/// picture of at least two frames, when it has more than [`MAX_FRAMES`]
/// (then none is decoded), when the budget would be crossed, when a frame
/// can't be read, or once `stop` says so before a frame.
pub(crate) fn walk(
    bytes: &Bytes,
    format: ImageFormat,
    budget: u64,
    target: Option<(u32, u32)>,
    stop: &dyn Fn() -> bool,
    each: &mut dyn FnMut(DynamicImage, u32) -> ControlFlow<(), u64>,
) -> Option<Walked> {
    let counted = count(bytes, format, stop)
        .filter(|c| (2..=MAX_FRAMES).contains(&c.frames))?;
    let reader = BufReader::new(bytes.open().ok()?);
    let (size, upright, frames) = match format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(reader).ok()?;
            decoder.set_limits(limits()).ok()?;
            let size = decoder.dimensions();
            (size, Orientation::NoTransforms, decoder.into_frames())
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(reader).ok()?;
            decoder.set_limits(limits()).ok()?;
            let (size, upright) =
                (decoder.dimensions(), decoder.orientation().ok()?);
            (size, upright, decoder.into_frames())
        }
        ImageFormat::Png => {
            let mut decoder =
                PngDecoder::with_limits(reader, limits()).ok()?;
            let (size, upright) =
                (decoder.dimensions(), decoder.orientation().ok()?);
            (size, upright, decoder.apng().ok()?.into_frames())
        }
        _ => return None,
    };
    let reading = reading_bytes(format, size, target);
    let mut frames = frames;
    let mut kept = 0u64;
    let mut read = 0;
    while read < counted.frames {
        if stop() || reading.saturating_add(kept) > budget {
            return None;
        }
        let frame = frames.next()?.ok()?;
        read += 1;
        let delay = delay_ms(frame.delay());
        let mut image = DynamicImage::ImageRgba8(frame.into_buffer());
        image.apply_orientation(upright);
        match each(image, delay) {
            ControlFlow::Continue(more) => kept = kept.saturating_add(more),
            ControlFlow::Break(()) => break,
        }
    }
    Some(Walked {
        frames: counted.frames,
        loops: counted.loops,
    })
}

/// How many frames the moving picture in `bytes` has, as its file counts
/// them, without decoding any: `None` when it is not one of 2 to
/// [`MAX_FRAMES`], and once `stop` says so.
pub(crate) fn frame_count(
    bytes: &Bytes,
    format: ImageFormat,
    stop: &dyn Fn() -> bool,
) -> Option<u32> {
    let counted = count(bytes, format, stop)?;
    (2..=MAX_FRAMES)
        .contains(&counted.frames)
        .then_some(counted.frames)
}

/// The most reading a frame of a picture `own` large takes, besides what
/// is kept of the others: the decoder's canvases and the frame it hands
/// over (three frames of the picture's size for a GIF or a WebP, four for
/// an APNG, which keeps the frame before too), and, drawn `target` large,
/// the drawing ([`crate::source::drawn`]: what resizing takes besides the
/// frame and the drawing, [`Resize::scratch_bytes`]; none past what a
/// drawing may take) with the frame drawn and three times as much again
/// for what is made of it (compressed, then sent as commands), plus
/// [`FIXED_BYTES`]. Measured peaks stay well under it (`tests/memory.rs`).
pub(crate) fn reading_bytes(
    format: ImageFormat,
    own: (u32, u32),
    target: Option<(u32, u32)>,
) -> u64 {
    let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let frames = if format == ImageFormat::Png { 4 } else { 3 };
    let decoding = area(own).saturating_mul(4 * frames);
    let drawing = target.map_or(0, |target| {
        let scratch = match Resize::of(own, target) {
            Some(resize) => resize.scratch_bytes(own, target),
            None => u64::MAX,
        };
        scratch.saturating_add(area(target).saturating_mul(4 * 4))
    });
    decoding.saturating_add(drawing).saturating_add(FIXED_BYTES)
}

/// A moving picture's frames and how many times they play, as its file
/// says, read without decoding a frame.
struct Counted {
    frames: u32,
    loops: Loops,
}

/// How many chunks (or a GIF's frames) are stepped over between two looks
/// at `stop`.
const CHUNKS_BETWEEN_LOOKS: u32 = 4096;

/// Counts the frames of the picture in `bytes`: a GIF's by walking its
/// blocks (stopping past [`MAX_FRAMES`]), a WebP's ANMF chunks, an APNG's
/// animation control. `None` for a picture that is not animated, a file
/// that can't be read so far, and once `stop` says so: it is looked at
/// every [`CHUNKS_BETWEEN_LOOKS`] chunks, so a file of millions of them
/// can be stopped. Chunks are stepped over within what is buffered.
fn count(
    bytes: &Bytes,
    format: ImageFormat,
    stop: &dyn Fn() -> bool,
) -> Option<Counted> {
    let mut reader = BufReader::new(bytes.open().ok()?);
    match format {
        ImageFormat::Gif => gif_frames(reader, stop),
        ImageFormat::WebP => webp_frames(&mut reader, stop),
        ImageFormat::Png => apng_frames(&mut reader, stop),
        _ => None,
    }
}

/// A GIF's frames, and its loop count as browsers read it: the NETSCAPE
/// block's count is how many times it plays again after the first; none
/// at all plays once, and 0 for ever. The gif crate steps over each frame's
/// data without decoding it.
fn gif_frames(reader: impl Read, stop: &dyn Fn() -> bool) -> Option<Counted> {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    let mut decoder = options.read_info(reader).ok()?;
    let mut frames = 0;
    // The loop count stands in the blocks before the first frame.
    let mut repeat = None;
    while decoder.next_frame_info().ok()?.is_some() {
        repeat.get_or_insert(decoder.repeat());
        frames += 1;
        if frames > MAX_FRAMES || stop() {
            break;
        }
    }
    if stop() {
        return None;
    }
    let loops = match repeat? {
        gif::Repeat::Infinite => Loops::Forever,
        gif::Repeat::Finite(again) => {
            Loops::Times(NonZeroU32::MIN.saturating_add(u32::from(again)))
        }
    };
    Some(Counted { frames, loops })
}

/// Steps `by` bytes ahead of where `reader` is: within its buffer when it
/// can, which costs nothing.
fn skip<R: Read + Seek>(reader: &mut BufReader<R>, by: u64) -> Option<()> {
    reader.seek_relative(i64::try_from(by).ok()?).ok()
}

/// An animated WebP's frames (its ANMF chunks) and loop count (its ANIM
/// chunk's: 0 for ever, else how many times it plays).
fn webp_frames<R: Read + Seek>(
    reader: &mut BufReader<R>,
    stop: &dyn Fn() -> bool,
) -> Option<Counted> {
    let mut head = [0; 12];
    reader.read_exact(&mut head).ok()?;
    if &head[..4] != b"RIFF" || &head[8..] != b"WEBP" {
        return None;
    }
    let (mut frames, mut loops) = (0u32, None);
    let mut chunk = [0; 8];
    let mut chunks = 0u32;
    while reader.read_exact(&mut chunk).is_ok() {
        chunks = chunks.wrapping_add(1);
        if chunks.is_multiple_of(CHUNKS_BETWEEN_LOOKS) && stop() {
            return None;
        }
        let size = u64::from(u32::from_le_bytes(chunk[4..].try_into().ok()?));
        let mut ahead = size + size % 2;
        match &chunk[..4] {
            b"ANIM" => {
                let mut anim = [0; 6];
                reader.read_exact(&mut anim).ok()?;
                ahead = ahead.checked_sub(6)?;
                loops = Some(match u16::from_le_bytes([anim[4], anim[5]]) {
                    0 => Loops::Forever,
                    n => Loops::Times(NonZeroU32::from(
                        std::num::NonZeroU16::new(n)?,
                    )),
                });
            }
            b"ANMF" => {
                frames += 1;
                if frames > MAX_FRAMES {
                    break;
                }
            }
            _ => {}
        }
        skip(reader, ahead)?;
    }
    Some(Counted {
        frames,
        loops: loops?,
    })
}

/// An APNG's frames and number of plays, from its animation control
/// chunk, which comes before its image data: 0 plays for ever.
fn apng_frames<R: Read + Seek>(
    reader: &mut BufReader<R>,
    stop: &dyn Fn() -> bool,
) -> Option<Counted> {
    let mut signature = [0; 8];
    reader.read_exact(&mut signature).ok()?;
    if signature != *b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut chunk = [0; 8];
    for chunks in 1u32.. {
        if chunks.is_multiple_of(CHUNKS_BETWEEN_LOOKS) && stop() {
            return None;
        }
        reader.read_exact(&mut chunk).ok()?;
        let len = u32::from_be_bytes(chunk[..4].try_into().ok()?);
        match &chunk[4..] {
            b"acTL" => {
                let mut actl = [0; 8];
                reader.read_exact(&mut actl).ok()?;
                let frames = u32::from_be_bytes(actl[..4].try_into().ok()?);
                let plays = u32::from_be_bytes(actl[4..].try_into().ok()?);
                let loops = NonZeroU32::new(plays)
                    .map_or(Loops::Forever, Loops::Times);
                return Some(Counted { frames, loops });
            }
            b"IDAT" | b"IEND" => return None,
            // The chunk's data and its CRC.
            _ => skip(reader, u64::from(len) + 4)?,
        }
    }
    None
}

/// How long a frame shows, in whole milliseconds, as a browser shows a
/// GIF's.
fn delay_ms(delay: Delay) -> u32 {
    let (numerator, denominator) = delay.numer_denom_ms();
    let ms = numerator.checked_div(denominator).unwrap_or(0);
    if ms < SHORTEST_DELAY_MS {
        STAND_IN_DELAY_MS
    } else {
        ms
    }
}
