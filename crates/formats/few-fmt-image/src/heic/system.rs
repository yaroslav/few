//! HEIC pictures decoded by the system's own decoder: ImageIO, on macOS,
//! through the apple-imageio crate. Its licence for HEVC is Apple's, it
//! adds nothing to few's size, and its fixes come with the system.
//!
//! What few checks of a file's description before heic-rs reads it is
//! checked before ImageIO reads it too: ImageIO takes over a second just to
//! describe a file of 4 MB whose one picture has 4 million property
//! associations. And as ImageIO makes room for the size a stream's parameters
//! claim (400 MB for a file of 559 bytes whose stream claims 16 384 by 16 384
//! pixels), a picture whose streams claim more than may be decoded is too
//! large, whatever its description says.
//!
//! Opening a file reads no more of it than for heic-rs: its start through
//! its description, which ImageIO describes most files from. One it can't
//! (a grid whose own description lies among the pictures' data) is shown
//! at the size its description gives, as a build without a decoder shows
//! it, and without that size doesn't open. Drawing reads the file up to
//! where the pictures' data ends, never what follows, and never more than
//! may be decoded; a picture whose data runs to the end of the file (an
//! extent of no length), which the system decodes in no file, is refused
//! without reading it.

use apple_imageio::Error;
use few_doc::{ImageError, RgbaImage};
use image::RgbaImage as Pixels;

use super::{Described, description, within_limits};
use crate::avif::boxes::cut_short;
use crate::bytes::Bytes;
use crate::source::{self, MAX_DECODE_BYTES, too_large};

/// The size the picture `described` is shown at, as ImageIO reads it
/// upright, or else as its description gives it; or the size of a stream
/// that claims more than may be decoded. Past the limits, it is never
/// decoded.
///
/// # Errors
/// When the description lists more than may be read, or neither ImageIO
/// nor the description gives a size.
pub(super) fn opened(
    described: &Described,
) -> Result<(u32, u32), ImageError> {
    if let Some(stream) = past_limits(described)? {
        return Ok(stream);
    }
    Ok(match apple_imageio::info(&described.start) {
        Ok(info) => info.upright(),
        Err(e) => match described.size()? {
            Some(size)
                if (described.start.len() as u64) < described.file_len =>
            {
                size
            }
            _ => return Err(reason(e)),
        },
    })
}

/// The size of a stream of `described` that claims more than may be
/// decoded, if one does, once its description is seen to be readable.
///
/// # Errors
/// When it lists more than may be read.
fn past_limits(
    described: &Described,
) -> Result<Option<(u32, u32)>, ImageError> {
    let meta = described.meta();
    description::readable(meta)?;
    Ok(description::stream_sizes(meta)?
        .into_iter()
        .find(|&size| !within_limits(size)))
}

/// The size ImageIO hands back for a picture `own` large drawn at
/// `target`, asked for at most the target's longer side: its own size when
/// the target's longer side is no shorter than its own, else its own
/// scaled so its longer side is that long, its shape kept, at least a
/// pixel each way.
pub(super) fn decoded_size(
    own: (u32, u32),
    target: (u32, u32),
) -> (u32, u32) {
    let (most, longer) = (target.0.max(target.1), own.0.max(own.1));
    if most >= longer {
        return own;
    }
    let side = |side: u32| {
        let scaled = (u64::from(side) * u64::from(most)
            + u64::from(longer) / 2)
            / u64::from(longer);
        u32::try_from(scaled).unwrap_or(u32::MAX).max(1)
    };
    (side(own.0), side(own.1))
}

/// The picture in `bytes` at `target`, decoded by ImageIO at about that
/// size (never larger than the picture; see [`decoded_size`]), then resized
/// to it exactly.
pub(super) fn drawn(
    bytes: &Bytes,
    target: (u32, u32),
) -> Result<RgbaImage, ImageError> {
    // The file is read again: what it says now counts, limits included.
    let described = Described::read(bytes)?;
    if past_limits(&described)?.is_some() {
        return Err(too_large());
    }
    // Up to where the pictures' data ends. The system decodes no extent
    // that runs to the end of the file, so such a file is not read for it.
    let Some(end) = description::data_end(described.meta())? else {
        return Err(ImageError("macOS could not read it".to_owned()));
    };
    let end = end.max(described.start.len() as u64);
    if end.min(described.file_len) > MAX_DECODE_BYTES {
        return Err(too_large());
    }
    // Bounded again as it is read: the file may have grown since.
    let file = bytes
        .start(end, MAX_DECODE_BYTES)
        .map_err(|e| crate::source::io_failure(&e))?;
    if !file.starts_with(&described.start) {
        return Err(ImageError(
            "the file changed while it was read".to_owned(),
        ));
    }
    let info = apple_imageio::info(&file).map_err(reason)?;
    if !within_limits(info.upright()) {
        return Err(too_large());
    }
    let picture =
        match apple_imageio::thumbnail(&file, target.0.max(target.1)) {
            Ok(picture) => picture,
            // ImageIO says no more than that it failed: a file whose data
            // lies past its end is cut short.
            Err(Error::Failed(_)) if end > file.len() as u64 => {
                return Err(cut_short());
            }
            Err(e) => return Err(reason(e)),
        };
    drop(file);
    let picture =
        Pixels::from_raw(picture.width, picture.height, picture.pixels)
            .ok_or_else(|| {
                ImageError("macOS could not read it".to_owned())
            })?;
    source::scaled(picture, target)
}

/// Why ImageIO did not read a file, said for people.
fn reason(e: Error) -> ImageError {
    ImageError(
        match e {
            Error::NotAnImage => "macOS can't read this kind of HEIC file",
            Error::Unavailable => "this build can't read HEIC",
            _ => "macOS could not read it",
        }
        .to_owned(),
    )
}
