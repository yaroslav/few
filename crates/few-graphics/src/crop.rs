//! Cutting the pixels of a box of cells out of an image.

use std::ops::Range;

use few_doc::RgbaImage;

/// Where the edge of cell `n` falls on an image `own` pixels long that is
/// shown `shown` pixels long, in cells `cell` pixels long: in proportion
/// when it is shown larger than its own size, and past its last pixel for
/// cells it ends inside. `shown` must not be zero.
pub(crate) fn cell_edge(n: u32, cell: u16, shown: u32, own: u32) -> usize {
    (u64::from(n) * u64::from(cell) * u64::from(own) / u64::from(shown))
        as usize
}

/// Pixels `xs` × `ys` of `img`, RGBA, row after row; transparent where they
/// reach past it.
pub(crate) fn crop(
    img: &RgbaImage,
    xs: Range<usize>,
    ys: Range<usize>,
) -> Vec<u8> {
    let row = xs.len() * 4;
    let mut out = vec![0; row * ys.len()];
    let width = img.width as usize;
    let inside = xs.end.min(width).saturating_sub(xs.start) * 4;
    if inside > 0 {
        for y in ys.start..ys.end.min(img.height as usize) {
            let to = (y - ys.start) * row;
            let from = (y * width + xs.start) * 4;
            out[to..to + inside]
                .copy_from_slice(&img.pixels[from..from + inside]);
        }
    }
    out
}
