//! What a picture a page paints takes: its size read as hayro-interpret 0.8.0
//! reads it, and the bytes it holds while it decodes and once it is painted.

use std::borrow::Cow;

use hayro::hayro_syntax::object::dict::keys::{
    BITS_PER_COMPONENT, BPC, COLORSPACE, COLUMNS, CS, H, HEIGHT, IM,
    IMAGE_MASK, JBIG2_GLOBALS, MASK, ROWS, SMASK, W, WIDTH,
};
use hayro::hayro_syntax::object::{Array, Dict, Name, Object, Stream};
use hayro::hayro_syntax::page::Resources;
use hayro::kurbo::Affine;

use super::streams::{self, Picture, STREAM_CAP, TooLarge};

/// The most bytes the pictures of a page may hold, counted as this module
/// counts them.
pub(crate) const MAX_PICTURE_BYTES: u64 = 1 << 30;

/// What making a picture's colours RGB holds, a byte a channel of a pixel:
/// hayro makes RGB of any colour space but grey and RGB (CMYK, indexed, Lab,
/// separations), at the picture's own size.
const RGB_PER_PIXEL: u64 = 3;

/// What resizing a picture to the smaller size it is drawn at holds: a pass
/// of it, at most four channels of its own size.
const RESIZING_PER_PIXEL: u64 = 4;

/// A byte a pixel to spare. Measured with hayro 0.8.0 on pictures of 4
/// million pixels, besides the drawing: drawn smaller, a decode held 1.1 to
/// 1.6 bytes a pixel for grey, CCITT and JBIG2 pictures, 3.2 for RGB and a
/// baseline JPEG, 4 indexed, 7 CMYK; drawn at its size, RGB held 7 (its data,
/// and its RGBA, kept).
const SPARE_PER_PIXEL: u64 = 1;

/// What a painted picture holds until the page is rasterized: RGBA, at the
/// size it is drawn when that is smaller, else its own.
const HELD_PER_PIXEL: u64 = 4;

/// The longest side hayro resizes a picture to.
const MAX_RESIZED_SIDE: f64 = 32_767.0;

/// A picture, as far as it is known before it is decoded.
pub(crate) struct Coded<'a> {
    /// The size it decodes to.
    pub(crate) size: (u32, u32),
    /// What decoding it holds for a while, besides converting its pixels: its
    /// stream's stages, its samples, its decoder's own buffers, its mask's
    /// decode.
    decoding: u64,
    /// A JPEG 2000 picture's codestream: what decoding it takes depends on
    /// the size it is drawn at.
    jpx: Option<Cow<'a, [u8]>>,
    /// Whether hayro makes RGB of its colours.
    rgb: bool,
}

impl Coded<'_> {
    /// The pixels it decodes to.
    pub(crate) fn pixels(&self) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1)
    }

    /// What painting the picture through `ctm` (its unit square on the
    /// drawing) holds: for a while as it decodes, and until the page is
    /// rasterized.
    pub(crate) fn painted(&self, ctm: Affine) -> Painted {
        let (width, height) =
            (f64::from(self.size.0), f64::from(self.size.1));
        let [a, b, c, d, _, _] = ctm.as_coeffs();
        // Pixels of the drawing to a pixel of the picture, each way.
        let (xs, ys) = (a.hypot(b) / width, c.hypot(d) / height);
        let drawn = if xs < 1.0 || ys < 1.0 {
            let side = |side: f64, scale: f64| {
                (side * scale).ceil().clamp(1.0, MAX_RESIZED_SIDE)
            };
            (side(width, xs), side(height, ys))
        } else {
            (width, height)
        };
        let held = (drawn.0 * drawn.1) as u64 * HELD_PER_PIXEL;
        let resized = drawn != (width, height);
        let pixels = u64::from(self.size.0) * u64::from(self.size.1);
        let decoding = match &self.jpx {
            Some(codestream) => {
                // Asked for at the size it is drawn, the decoder may stop
                // short.
                let target =
                    (a.hypot(b).ceil() as u32, c.hypot(d).ceil() as u32);
                few_fmt_image::jpeg2000_decode(codestream, Some(target))
                    .map_or(u64::MAX, |decode| {
                        let (w, h) = decode.decoded;
                        decode
                            .bytes
                            .saturating_add(u64::from(w) * u64::from(h) * 4)
                    })
                    .saturating_add(self.decoding)
            }
            None => self.decoding,
        };
        // At its own size or larger, its RGBA is made whole: what it keeps.
        let per_pixel = SPARE_PER_PIXEL
            + if self.rgb { RGB_PER_PIXEL } else { 0 }
            + if resized { RESIZING_PER_PIXEL } else { 0 };
        Painted {
            passing: decoding
                .saturating_add(pixels.saturating_mul(per_pixel)),
            held,
        }
    }
}

/// What painting a picture holds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Painted {
    /// For a while, as it decodes: its data and samples, its colours made
    /// RGB, its resize.
    pub(crate) passing: u64,
    /// Until the page is rasterized: at the size it is drawn, up to its own.
    /// Counted as growing with the drawing, it is exact for a drawing smaller
    /// than the one counted, and never too little for a larger one.
    pub(crate) held: u64,
}

/// The picture `stream` (an image XObject, or an inline image read from a
/// content stream), as hayro-interpret reads it: `/W` before `/Width`, `/H`
/// before `/Height`, a CCITT picture at its decoding parameters' `Columns`
/// and `Rows` (or its height, if more), a JBIG2 picture at its page's size, a
/// DCT picture no larger than its dictionary says. `None` for one hayro
/// doesn't paint (no size, or one its decoder refuses at once). Refused when
/// its stream decodes to more than a page's pictures may hold, or once
/// `unwanted` says it is no longer wanted as the stream is measured.
pub(crate) fn coded<'a>(
    stream: &Stream<'a>,
    resources: &Resources<'a>,
    is_mask: bool,
    unwanted: &dyn Fn() -> bool,
) -> Result<Option<Coded<'a>>, TooLarge> {
    let dict = stream.dict();
    let side = |short: &[u8], long: &[u8]| {
        dict.get::<u32>(short).or_else(|| dict.get::<u32>(long))
    };
    let (Some(width), Some(height)) = (side(W, WIDTH), side(H, HEIGHT))
    else {
        return Ok(None);
    };
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let stencil = is_mask
        || dict
            .get::<bool>(IM)
            .or_else(|| dict.get::<bool>(IMAGE_MASK))
            .unwrap_or(false);
    let (components, rgb) = if stencil {
        (1, false)
    } else {
        dict.get::<Object<'_>>(CS)
            .or_else(|| dict.get::<Object<'_>>(COLORSPACE))
            .map_or((4, true), |space| channels_of(&space, resources, 0))
    };
    let bits = dict
        .get::<u8>(BPC)
        .or_else(|| dict.get::<u8>(BITS_PER_COMPONENT))
        .unwrap_or(if stencil { 1 } else { 8 });
    let run = streams::decoded(stream, MAX_PICTURE_BYTES, unwanted)?;
    let picture_filter = run.picture.as_ref().map(|coding| coding.filter);
    let own = u64::from(width) * u64::from(height);
    let (size, samples, jpx) = match run.picture {
        None => {
            // The samples, unpacked to a byte each when they aren't bytes
            // already.
            let unpacked = if bits == 8 { 0 } else { own * components };
            (
                (width, height),
                run.len.max(own * components) + unpacked,
                None,
            )
        }
        Some(coding) => match coding.filter {
            Picture::Dct => {
                if width > u32::from(u16::MAX) || height > u32::from(u16::MAX)
                {
                    return Ok(None);
                }
                // Cut to the dictionary's area when its own is larger: at
                // most four channels, and the decoder's own planes (a
                // progressive picture keeps every coefficient, two bytes a
                // sample) besides.
                ((width, height), own * (4 + 8), None)
            }
            Picture::Ccitt => {
                // As hayro-syntax reads them, cutting the columns to 32 bits.
                let columns =
                    coding.params.get::<usize>(COLUMNS).unwrap_or(1728)
                        as u32;
                let rows =
                    coding.params.get::<u32>(ROWS).unwrap_or(0).max(height);
                let pixels = u64::from(columns) * u64::from(rows);
                ((columns, rows), pixels, None)
            }
            Picture::Jbig2 => {
                let globals =
                    match coding.params.get::<Stream<'_>>(JBIG2_GLOBALS) {
                        Some(globals) => {
                            streams::decoded(&globals, STREAM_CAP, unwanted)?;
                            globals.decoded().ok()
                        }
                        None => None,
                    };
                let input = coding.input.unwrap_or_default();
                let Ok(page) = hayro_jbig2::Image::new_embedded(
                    &input,
                    globals.as_deref(),
                ) else {
                    return Ok(None);
                };
                let pixels =
                    u64::from(page.width()) * u64::from(page.height());
                // Its page held a byte a pixel, and again by the decoder as
                // it decodes.
                ((page.width(), page.height()), pixels * 2, None)
            }
            Picture::Jpx => {
                // One its headers don't describe isn't decoded by hayro
                // either.
                let input = coding.input.unwrap_or_default();
                let Some(decode) =
                    few_fmt_image::jpeg2000_decode(&input, None)
                else {
                    return Ok(None);
                };
                (decode.size, 0, Some(input))
            }
        },
    };
    // A soft mask (or a stencil mask) decoded while the picture is held.
    let mask = match dict
        .get::<Stream<'_>>(SMASK)
        .or_else(|| dict.get::<Stream<'_>>(MASK))
    {
        // Decoded to a byte a pixel, then resized to the picture's size when
        // it differs.
        Some(mask) if !is_mask => coded(&mask, resources, true, unwanted)?
            .map_or(0, |mask| {
                let pixels = u64::from(mask.size.0) * u64::from(mask.size.1);
                mask.decoding
                    .saturating_add(pixels.saturating_mul(2))
                    .saturating_add(own)
            }),
        _ => 0,
    };
    let decoding = run.peak.saturating_add(samples).saturating_add(mask);
    if decoding > MAX_PICTURE_BYTES {
        return Err(TooLarge);
    }
    // A picture decoder's own pixels may be in any colour space.
    let rgb =
        rgb || jpx.is_some() || matches!(picture_filter, Some(Picture::Dct));
    Ok(Some(Coded {
        size,
        decoding,
        jpx,
        rgb,
    }))
}

/// How many channels a picture in the colour space `space` has, as hayro
/// reads them (a device's name, one the resources name, an array's family;
/// four when unknown), and whether hayro makes RGB of them: of all but grey
/// and RGB.
fn channels_of(
    space: &Object<'_>,
    resources: &Resources<'_>,
    depth: u8,
) -> (u64, bool) {
    match space {
        Object::Name(name) => match &**name {
            b"DeviceGray" | b"G" | b"CalGray" => (1, false),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => (3, false),
            b"Indexed" | b"I" | b"Separation" => (1, true),
            b"Lab" => (3, true),
            b"DeviceCMYK" | b"CMYK" => (4, true),
            _ if depth == 0 => resources
                .get_color_space(name)
                .map_or((4, true), |space| channels_of(&space, resources, 1)),
            _ => (4, true),
        },
        Object::Array(array) => family_channels(array, resources, depth),
        _ => (4, true),
    }
}

fn family_channels(
    array: &Array<'_>,
    resources: &Resources<'_>,
    depth: u8,
) -> (u64, bool) {
    let mut items = array.iter::<Object<'_>>();
    let Some(Object::Name(family)) = items.next() else {
        return (4, true);
    };
    match &*family {
        b"ICCBased" => match items.next() {
            Some(Object::Stream(profile)) => {
                let n =
                    u64::from(profile.dict().get::<u32>(b"N").unwrap_or(4))
                        .min(32);
                (n, !matches!(n, 1 | 3))
            }
            _ => (4, true),
        },
        b"DeviceN" => match items.next() {
            Some(Object::Array(names)) => {
                ((names.iter::<Name<'_>>().count() as u64).clamp(1, 32), true)
            }
            _ => (4, true),
        },
        _ => channels_of(&Object::Name(family.clone()), resources, depth),
    }
}

/// What a stencil mask painted with a pattern holds: hayro draws it into a
/// mask the drawing's size (RGBA, then a byte a pixel), keeping the mask
/// until the page is rasterized.
pub(crate) const PATTERNED_STENCIL_PASSING_PER_PIXEL: u64 = 5;

/// Its mask, kept: a byte a pixel of the drawing.
pub(crate) const PATTERNED_STENCIL_HELD_PER_PIXEL: u64 = 1;

/// Whether `stream` is a stencil mask, painted with the fill colour rather
/// than its own.
pub(crate) fn is_stencil(dict: &Dict<'_>) -> bool {
    dict.get::<bool>(IM)
        .or_else(|| dict.get::<bool>(IMAGE_MASK))
        .unwrap_or(false)
}
