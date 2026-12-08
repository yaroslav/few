//! The pictures few reads itself: PSD, PCX, XPM and XBM.
//!
//! Each has a small decoder in its own module that turns the file into RGBA
//! pixels. This module holds what they share: telling them apart, the limits
//! checked from the header before anything is allocated, and drawing at the
//! size asked for.

use std::io::Read;
use std::path::Path;

use few_doc::{Decoding, ImageError, ImageSource, RgbaImage};
use few_format::PROBE_LEN;

use crate::bytes::Bytes;
use crate::source::{
    self, MAX_DECODE_BYTES, MAX_SIDE_PX, Resize, drawn_size, too_large,
};
use crate::{pcx, psd, signature, xbm, xpm};

/// The pictures [`RasterImage`] shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Psd,
    Pcx,
    Xpm,
    Xbm,
}

/// What a file's header says about the picture.
pub(crate) struct Header {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// The memory decoding takes for each pixel, in bytes: the RGBA pixel and
    /// whatever else is held while it is made.
    pub(crate) bytes_per_pixel: u64,
}

/// A decoded picture.
pub(crate) struct Decoded {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: Vec<u8>,
}

impl Kind {
    /// Which picture `head` (the start of the file at `path`) is, if any.
    pub(crate) fn of(head: &[u8], path: Option<&Path>) -> Option<Kind> {
        let named = |name: &str| {
            path.and_then(Path::extension)
                .is_some_and(|ext| ext.eq_ignore_ascii_case(name))
        };
        if signature::is_psd(head) {
            Some(Kind::Psd)
        } else if signature::is_pcx_header(head)
            || (named("pcx") && signature::pcx_header(head).is_some())
        {
            Some(Kind::Pcx)
        } else if signature::is_xpm(head) {
            Some(Kind::Xpm)
        } else if named("xbm") && signature::xbm_size(head).is_some() {
            Some(Kind::Xbm)
        } else {
            None
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Psd => "PSD",
            Kind::Pcx => "PCX",
            Kind::Xpm => "XPM",
            Kind::Xbm => "XBM",
        }
    }
}

/// Which picture `bytes` are, from their start and the file's name.
pub(crate) fn sniff(bytes: &Bytes) -> Option<Kind> {
    let head = bytes.head(PROBE_LEN as u64).ok()?;
    Kind::of(&head, bytes.name())
}

/// A PSD, PCX, XPM or XBM file, read and decoded each time it is rendered.
#[derive(Debug)]
pub struct RasterImage {
    bytes: Bytes,
    kind: Kind,
    /// The size in the header; (1, 1) when it is more than may be decoded, so
    /// a huge claim never reaches the layout.
    size_px: (u32, u32),
    too_large: bool,
    /// The size its header claims.
    claimed: (u32, u32),
}

impl RasterImage {
    /// Reads the header of the picture in `bytes`, which is of `kind`.
    pub(crate) fn from_bytes(
        bytes: Bytes,
        kind: Kind,
    ) -> Result<RasterImage, ImageError> {
        let head =
            bytes.head(PROBE_LEN as u64).map_err(|e| read_failed(&e))?;
        let header = match kind {
            Kind::Psd => psd::header(&head),
            Kind::Pcx => pcx::header(&head),
            Kind::Xpm => xpm::header(&head),
            Kind::Xbm => xbm::header(&head),
        }?;
        let too_large =
            over_limits(header.width, header.height, header.bytes_per_pixel);
        Ok(RasterImage {
            bytes,
            kind,
            size_px: if too_large {
                (1, 1)
            } else {
                (header.width, header.height)
            },
            too_large,
            claimed: (header.width, header.height),
        })
    }

    /// The picture decoded at its own size, and whether it is opaque: no
    /// pixel of it sees through (a PSD's merged picture, an XPM's colour
    /// `None`, an XBM's clear bits do).
    fn decode(&self) -> Result<(image::RgbaImage, bool), ImageError> {
        let decoded = match self.kind {
            Kind::Psd => psd::decode(&self.bytes),
            Kind::Pcx => pcx::decode(&self.bytes),
            Kind::Xpm => xpm::decode(&self.bytes),
            Kind::Xbm => xbm::decode(&self.bytes),
        }?;
        let opaque = source::opaque(&decoded.pixels);
        let pixels = image::RgbaImage::from_raw(
            decoded.width,
            decoded.height,
            decoded.pixels,
        )
        .ok_or_else(damaged)?;
        Ok((pixels, opaque))
    }
}

impl ImageSource for RasterImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        self.kind.name()
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.too_large.then_some(self.claimed)
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        if !self.can_draw_at(target_px) {
            return Err(too_large());
        }
        let (pixels, opaque) = self.decode()?;
        source::scaled_as(pixels, opaque, target_px)
    }

    /// Whole, at whatever size it is drawn.
    fn decoding(&self, _target_px: (u32, u32)) -> Decoding {
        Decoding::Whole
    }

    fn decode_whole(&self) -> Result<few_doc::Decoded, ImageError> {
        if !self.can_draw_at(self.size_px) {
            return Err(too_large());
        }
        let (pixels, opaque) = self.decode()?;
        Ok(source::kept(pixels, opaque))
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        source::draws_smoothly(self.size_px, drawn_size(target_px))
    }

    /// Decoded at its own size, then resized as `Resize::of` chooses.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        !self.too_large
            && Resize::of(self.size_px, drawn_size(target_px)).is_some()
    }
}

/// The bytes of an RGBA pixel, which is all most pictures cost to decode.
pub(crate) const RGBA_BYTES: u64 = 4;

/// Whether a picture of this size is more than may be decoded: a side beyond
/// the limit, or more memory than the limit at `bytes_per_pixel` a pixel.
/// The header and the decoder both ask this with the same cost, so a size
/// reported is a size that renders.
pub(crate) fn over_limits(
    width: u32,
    height: u32,
    bytes_per_pixel: u64,
) -> bool {
    width > MAX_SIDE_PX
        || height > MAX_SIDE_PX
        || u64::from(width) * u64::from(height) * bytes_per_pixel
            > MAX_DECODE_BYTES
}

pub(crate) use crate::source::{
    cut_short, damaged, io_failure as read_failed,
};

/// Text formats are read whole; one past the memory limit is refused.
pub(crate) fn read_text(bytes: &Bytes) -> Result<Vec<u8>, ImageError> {
    let file = bytes.open().map_err(|e| read_failed(&e))?;
    let len = file.len().map_err(|e| read_failed(&e))?;
    if len > MAX_DECODE_BYTES {
        return Err(too_large());
    }
    let mut text = Vec::new();
    file.take(MAX_DECODE_BYTES)
        .read_to_end(&mut text)
        .map_err(|e| read_failed(&e))?;
    Ok(text)
}
