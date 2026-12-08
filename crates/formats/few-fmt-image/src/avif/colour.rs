//! Decoded AV1 frames as RGBA pixels: YUV turned into RGB with the matrix
//! and range the file gives, every bit depth brought to 8 bits, alpha from a
//! frame of its own, and each pixel put where the picture's rotation and
//! mirroring take it.

use super::av1::{Chroma, Frame, Plane, Planes};
use super::container::Mirror;

/// Where each stored pixel goes in the picture as shown.
pub(crate) struct Placement {
    /// The picture's width as shown.
    pub(crate) width: u32,
    /// The picture's height as shown.
    pub(crate) height: u32,
    /// The pixel index of the stored top-left pixel.
    origin: isize,
    /// How far the index moves for one stored pixel to the right.
    step_x: isize,
    /// How far the index moves for one stored row down.
    step_y: isize,
}

impl Placement {
    /// For a picture stored `size` large, turned a quarter anticlockwise
    /// `turns` times and then mirrored.
    pub(crate) fn new(
        size: (u32, u32),
        turns: u8,
        mirror: Option<Mirror>,
    ) -> Placement {
        let (w, h) = (size.0 as isize, size.1 as isize);
        let turns = turns % 4;
        let (shown_w, shown_h) = if turns % 2 == 1 { (h, w) } else { (w, h) };
        let shown = |x: isize, y: isize| {
            let (x, y) = match turns {
                0 => (x, y),
                1 => (y, w - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (h - 1 - y, x),
            };
            match mirror {
                None => (x, y),
                Some(Mirror::LeftRight) => (shown_w - 1 - x, y),
                Some(Mirror::TopBottom) => (x, shown_h - 1 - y),
            }
        };
        // Every move is a fixed step, so three points tell them all.
        let index = |(x, y): (isize, isize)| y * shown_w + x;
        let origin = index(shown(0, 0));
        Placement {
            width: shown_w as u32,
            height: shown_h as u32,
            origin,
            step_x: index(shown(1, 0)) - origin,
            step_y: index(shown(0, 1)) - origin,
        }
    }

    /// The index of the shown pixel that stored pixel (`x`, `y`) becomes.
    fn at(&self, x: usize, y: usize) -> usize {
        (self.origin + x as isize * self.step_x + y as isize * self.step_y)
            as usize
    }
}

/// The matrix coefficients few converts with, as ITU-T H.273 numbers them.
mod matrix {
    pub(super) const IDENTITY: u16 = 0;
    pub(super) const BT709: u16 = 1;
    pub(super) const FCC: u16 = 4;
    pub(super) const BT470BG: u16 = 5;
    pub(super) const BT601: u16 = 6;
    pub(super) const SMPTE240: u16 = 7;
    pub(super) const BT2020_NCL: u16 = 9;
    pub(super) const BT2020_CL: u16 = 10;
}

/// How samples of one depth and range become values from 0 to 1.
struct Range {
    luma_offset: f32,
    luma_scale: f32,
    chroma_offset: f32,
    chroma_scale: f32,
}

impl Range {
    fn new(depth: u8, full: bool) -> Range {
        let max = ((1u32 << depth) - 1) as f32;
        let unit = (1u32 << (depth - 8)) as f32;
        if full {
            Range {
                luma_offset: 0.0,
                luma_scale: 1.0 / max,
                chroma_offset: (1u32 << (depth - 1)) as f32,
                chroma_scale: 1.0 / max,
            }
        } else {
            // Black at 16 and white at 235, colours from 16 to 240, in 8-bit
            // steps.
            Range {
                luma_offset: 16.0 * unit,
                luma_scale: 1.0 / (219.0 * unit),
                chroma_offset: 128.0 * unit,
                chroma_scale: 1.0 / (224.0 * unit),
            }
        }
    }

    fn luma(&self, sample: f32) -> f32 {
        (sample - self.luma_offset) * self.luma_scale
    }

    fn chroma(&self, sample: f32) -> f32 {
        (sample - self.chroma_offset) * self.chroma_scale
    }
}

/// How luma and the two colour differences make red, green and blue.
enum Matrix {
    /// Green, blue and red stored as they are.
    Identity,
    /// What each colour difference adds to a colour.
    Weights {
        cr_r: f32,
        cb_g: f32,
        cr_g: f32,
        cb_b: f32,
    },
}

impl Matrix {
    fn new(coefficients: u16) -> Matrix {
        let (kr, kb) = match coefficients {
            matrix::IDENTITY => return Matrix::Identity,
            matrix::BT709 => (0.2126, 0.0722),
            matrix::FCC => (0.30, 0.11),
            matrix::BT470BG | matrix::BT601 => (0.299, 0.114),
            matrix::SMPTE240 => (0.212, 0.087),
            // The constant-luminance kind is close enough to this for a
            // preview.
            matrix::BT2020_NCL | matrix::BT2020_CL => (0.2627, 0.0593),
            // Unspecified, and the rarer matrices (YCgCo, ICtCp, those
            // derived from the colour primaries): taken as BT.601, as most
            // decoders do for unspecified.
            _ => (0.299, 0.114),
        };
        let kg = 1.0 - kr - kb;
        Matrix::Weights {
            cr_r: 2.0 * (1.0 - kr),
            cb_g: -2.0 * kb * (1.0 - kb) / kg,
            cr_g: -2.0 * kr * (1.0 - kr) / kg,
            cb_b: 2.0 * (1.0 - kb),
        }
    }
}

/// A value from 0 to 1 as an 8-bit one, rounded; anything outside is
/// clamped.
fn to_8_bits(value: f32) -> u8 {
    // `as` saturates (and makes NaN 0).
    (value * 255.0 + 0.5) as u8
}

/// Writes the colours of `frame` into `rgba`, opaque, decoding with
/// `matrix` and `full_range`.
///
/// `frame` is the picture's stored size, and `rgba` holds the picture as
/// `place` shows it.
pub(crate) fn write_colour(
    frame: &Frame<'_>,
    matrix: u16,
    full_range: bool,
    rgba: &mut [u8],
    place: &Placement,
) {
    let range = Range::new(frame.depth, full_range);
    let matrix = Matrix::new(matrix);
    match &frame.planes {
        Planes::Eight(planes) => {
            colour_rows(frame, planes, &range, &matrix, rgba, place)
        }
        Planes::Sixteen(planes) => {
            colour_rows(frame, planes, &range, &matrix, rgba, place)
        }
    }
}

fn colour_rows<T: Copy + Into<f32>>(
    frame: &Frame<'_>,
    [luma, u, v]: &[Plane<'_, T>; 3],
    range: &Range,
    matrix: &Matrix,
    rgba: &mut [u8],
    place: &Placement,
) {
    let (sx, sy) = frame.chroma.shifts();
    for y in 0..frame.height as usize {
        let luma = luma.row(y);
        let put = |rgba: &mut [u8], x: usize, rgb: [f32; 3]| {
            let at = place.at(x, y) * 4;
            let [r, g, b] = rgb.map(to_8_bits);
            rgba[at..at + 4].copy_from_slice(&[r, g, b, 255]);
        };
        if frame.chroma == Chroma::Grey {
            for (x, &sample) in luma.iter().enumerate() {
                let value = range.luma(sample.into());
                put(rgba, x, [value; 3]);
            }
            continue;
        }
        let (u, v) = (u.row(y >> sy), v.row(y >> sy));
        for (x, &sample) in luma.iter().enumerate() {
            let (cb, cr) = (u[x >> sx].into(), v[x >> sx].into());
            let rgb = match matrix {
                // Each plane holds a colour at the full range of luma.
                Matrix::Identity => [
                    range.luma(cr),
                    range.luma(sample.into()),
                    range.luma(cb),
                ],
                Matrix::Weights {
                    cr_r,
                    cb_g,
                    cr_g,
                    cb_b,
                } => {
                    let luma = range.luma(sample.into());
                    let (cb, cr) = (range.chroma(cb), range.chroma(cr));
                    [
                        luma + cr_r * cr,
                        luma + cb_g * cb + cr_g * cr,
                        luma + cb_b * cb,
                    ]
                }
            };
            put(rgba, x, rgb);
        }
    }
}

/// Writes the alpha in `frame`'s luma into `rgba`, whose colours are first
/// divided by it when `premultiplied`.
pub(crate) fn write_alpha(
    frame: &Frame<'_>,
    premultiplied: bool,
    rgba: &mut [u8],
    place: &Placement,
) {
    let range = Range::new(frame.depth, frame.full_range);
    match &frame.planes {
        Planes::Eight([luma, ..]) => {
            alpha_rows(frame, luma, &range, premultiplied, rgba, place)
        }
        Planes::Sixteen([luma, ..]) => {
            alpha_rows(frame, luma, &range, premultiplied, rgba, place)
        }
    }
}

fn alpha_rows<T: Copy + Into<f32>>(
    frame: &Frame<'_>,
    luma: &Plane<'_, T>,
    range: &Range,
    premultiplied: bool,
    rgba: &mut [u8],
    place: &Placement,
) {
    for y in 0..frame.height as usize {
        for (x, &sample) in luma.row(y).iter().enumerate() {
            let at = place.at(x, y) * 4;
            let alpha = to_8_bits(range.luma(sample.into()));
            rgba[at + 3] = alpha;
            if premultiplied && alpha != 0 {
                let a = u32::from(alpha);
                for c in &mut rgba[at..at + 3] {
                    *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }
}
