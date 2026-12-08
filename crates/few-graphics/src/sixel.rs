//! Sixel graphics (foot, xterm, Konsole, zellij and others): a picture as
//! bands six pixels tall, each pixel one of at most 256 colours, which the
//! terminal paints over the cells from the cursor on.

use std::borrow::Borrow;
use std::fmt;
use std::io::Write;
use std::ops::Range;

use color_quant::NeuQuant;
use few_doc::RgbaImage;

/// The most colours a picture is drawn in: what terminals keep in their
/// colour registers.
const MAX_COLOURS: usize = 256;

/// Pixels less opaque than this are transparent, left unpainted; the others
/// are drawn opaque.
const OPAQUE_FROM: u8 = 128;

/// Draws `img` from the cursor on as sixel:
/// `ESC P 0;1;0 q "1;1;W;H`, then its colours as registers (at most 256,
/// quantized when it has more), then its pixels in six-pixel bands, each
/// colour's run of equal columns repeated with `!n`, then `ESC \`.
/// Transparent pixels are left unpainted (`P2` = 1), and so are the rows of
/// the last band below the image.
///
/// # Panics
///
/// If its pixels are not `width * height * 4` bytes.
pub fn sixel_image(img: &RgbaImage) -> Vec<u8> {
    assert_eq!(
        img.pixels.len() as u64,
        u64::from(img.width) * u64::from(img.height) * 4,
        "width * height * 4 bytes of pixels"
    );
    let mut out = Vec::new();
    Quantized::new(img).encode(0..img.width, 0..img.height, &mut out);
    out
}

/// Why an image cannot be drawn with sixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SixelError {
    /// The image, its cell size or its size in cells is zero.
    Empty,
    /// The pixel buffer is not `width * height * 4` bytes.
    PixelLength,
}

impl fmt::Display for SixelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SixelError::Empty => "image or cell size is zero",
            SixelError::PixelLength => {
                "pixel buffer does not match the image size"
            }
        })
    }
}

impl std::error::Error for SixelError {}

/// An image to draw with sixel a part at a time: the rows of a tall one
/// that are on screen, the cells a box drawn over it leaves uncovered. Its
/// colours are quantized once, when it is made, and only a palette index
/// is kept for each pixel; each part is encoded when it is drawn.
///
/// The terminal paints sixel pixels as they are, so the image is to be
/// made at the size it is shown at.
pub struct SixelImage {
    pixels: Quantized,
    cell_px: (u16, u16),
    cols: u16,
    rows: u32,
}

impl SixelImage {
    /// `img`, shown at its own size over `cols` by `rows` cells of
    /// `cell_px` (width, height) pixels each. Its pixels are only read
    /// (owned, borrowed or shared alike), never kept.
    pub fn new(
        img: impl Borrow<RgbaImage>,
        cell_px: (u16, u16),
        cols: u16,
        rows: u32,
    ) -> Result<Self, SixelError> {
        let img = img.borrow();
        let sizes = [
            img.width,
            img.height,
            u32::from(cell_px.0),
            u32::from(cell_px.1),
            u32::from(cols),
            rows,
        ];
        if sizes.contains(&0) {
            return Err(SixelError::Empty);
        }
        let want = u64::from(img.width) * u64::from(img.height) * 4;
        if img.pixels.len() as u64 != want {
            return Err(SixelError::PixelLength);
        }
        Ok(SixelImage {
            pixels: Quantized::new(img),
            cell_px,
            cols,
            rows,
        })
    }

    /// Its width in cells.
    pub fn cols(&self) -> u16 {
        self.cols
    }

    /// Its height in cells.
    pub fn rows(&self) -> u32 {
        self.rows
    }

    /// Draws its cells `cols` × `rows` (columns and rows of its cells;
    /// those past its end are left out) from the cursor on, as many whole
    /// six-pixel bands as their height holds: less than a band at the
    /// bottom of the cells is left unpainted, so that no terminal takes the
    /// picture for taller than its cells (some count a band painted only in
    /// part as all six pixels, and move the cursor, or erase, below it).
    /// Pixels past the image are unpainted. Nothing when no cell, or no
    /// whole band, is left.
    pub fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Vec<u8> {
        let cols = cols.start..cols.end.min(self.cols);
        let rows = rows.start..rows.end.min(self.rows);
        if cols.is_empty() || rows.is_empty() {
            return Vec::new();
        }
        let (cw, ch) = (u64::from(self.cell_px.0), u64::from(self.cell_px.1));
        let height = u64::from(rows.end - rows.start) * ch / 6 * 6;
        if height == 0 {
            return Vec::new();
        }
        let clamp = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        let top = u64::from(rows.start) * ch;
        let xs = clamp(u64::from(cols.start) * cw)
            ..clamp(u64::from(cols.end) * cw);
        let ys = clamp(top)..clamp(top + height);
        let mut out = Vec::new();
        self.pixels.encode(xs, ys, &mut out);
        out
    }
}

/// An image in at most 256 colours: a palette index for each pixel.
struct Quantized {
    width: u32,
    height: u32,
    /// Each pixel's index into `palette`, or `clear`, row after row.
    indices: Vec<u8>,
    /// The colours, red, green and blue.
    palette: Vec<[u8; 3]>,
    /// The index of transparent pixels, when it has any; never a colour.
    clear: Option<u8>,
}

/// The index of transparent pixels: the palette then has at most 255
/// colours.
const CLEAR: u8 = 255;

impl Quantized {
    /// `img`'s colours: its own when they are 256 at most (255 with
    /// transparent pixels); else 256 (255) found by median cut when it has
    /// a few thousand at most (a drawing, a screenshot: each of its colours
    /// kept as nearly as can be), or learned by NeuQuant when it has more
    /// (a photograph); then dithered. `img`'s pixels must be
    /// `width * height * 4` bytes.
    fn new(img: &RgbaImage) -> Quantized {
        let opaque = pixels(img).iter().filter(|px| !is_clear(px)).count();
        let any_clear = opaque < img.pixels.len() / 4;
        let room = MAX_COLOURS - usize::from(any_clear);
        let palette = match Histogram::of(img, FEW_COLOURS) {
            Some(seen) if seen.colours.len() <= room => {
                return exact(img, &seen, any_clear);
            }
            Some(seen) => median_cut(seen.colours, room),
            None => learn(img, opaque, room),
        };
        Quantized {
            width: img.width,
            height: img.height,
            indices: dither(img, &palette),
            palette,
            clear: any_clear.then_some(CLEAR),
        }
    }

    /// Appends the sixel that draws pixels `xs` × `ys` (those past the
    /// image unpainted) from the cursor on.
    fn encode(&self, xs: Range<u32>, ys: Range<u32>, out: &mut Vec<u8>) {
        let (w, h) = (xs.end - xs.start, ys.end - ys.start);
        out.extend_from_slice(b"\x1bP0;1;0q");
        write!(out, "\"1;1;{w};{h}").expect("writing to a Vec");
        let inside_x = xs.start.min(self.width)..xs.end.min(self.width);
        let inside_y = ys.start.min(self.height)..ys.end.min(self.height);
        let colour_at = |x: u32, y: u32| {
            let i = self.indices[(u64::from(y) * u64::from(self.width)
                + u64::from(x)) as usize];
            (Some(i) != self.clear).then_some(i)
        };
        let mut used = [false; MAX_COLOURS];
        for y in inside_y.clone() {
            for x in inside_x.clone() {
                if let Some(i) = colour_at(x, y) {
                    used[usize::from(i)] = true;
                }
            }
        }
        for (n, &[r, g, b]) in self.palette.iter().enumerate() {
            if used[n] {
                let [r, g, b] = [r, g, b].map(percent);
                write!(out, "#{n};2;{r};{g};{b}").expect("writing to a Vec");
            }
        }
        // Each colour's sixels in the band: its columns (from the left of
        // `xs`) and bits, left to right; and the colours in the band.
        let mut lines: Vec<Vec<(u32, u8)>> = vec![Vec::new(); MAX_COLOURS];
        let mut present: Vec<u8> = Vec::new();
        for band in 0..h.div_ceil(6) {
            if band > 0 {
                out.push(b'-');
            }
            let top = ys.start + band * 6;
            for x in inside_x.clone() {
                for bit in 0..6 {
                    let y = top + bit;
                    if y >= inside_y.end {
                        break;
                    }
                    let Some(i) = colour_at(x, y) else {
                        continue;
                    };
                    let line = &mut lines[usize::from(i)];
                    let column = x - xs.start;
                    match line.last_mut() {
                        Some((at, bits)) if *at == column => {
                            *bits |= 1 << bit
                        }
                        _ => {
                            if line.is_empty() {
                                present.push(i);
                            }
                            line.push((column, 1 << bit));
                        }
                    }
                }
            }
            for (k, &i) in present.iter().enumerate() {
                if k > 0 {
                    out.push(b'$');
                }
                write!(out, "#{i}").expect("writing to a Vec");
                let line = &mut lines[usize::from(i)];
                write_line(line, out);
                line.clear();
            }
            present.clear();
        }
        out.extend_from_slice(b"\x1b\\");
    }
}

/// A channel in percent, as sixel colours are given.
fn percent(v: u8) -> u8 {
    ((u32::from(v) * 100 + 127) / 255) as u8
}

/// Writes one colour's sixels across a band: `(column, bits)` left to
/// right, columns between them blank.
fn write_line(line: &[(u32, u8)], out: &mut Vec<u8>) {
    let mut run = Run::default();
    let mut next = 0;
    for &(column, bits) in line {
        run.put(b'?', column - next, out);
        run.put(b'?' + bits, 1, out);
        next = column + 1;
    }
    run.flush(out);
}

/// A run of one sixel repeated, written as `!n` and the sixel when that is
/// shorter.
#[derive(Default)]
struct Run {
    sixel: u8,
    count: u32,
}

impl Run {
    fn put(&mut self, sixel: u8, count: u32, out: &mut Vec<u8>) {
        if count == 0 {
            return;
        }
        if sixel != self.sixel {
            self.flush(out);
            self.sixel = sixel;
        }
        self.count += count;
    }

    fn flush(&mut self, out: &mut Vec<u8>) {
        if self.count > 3 {
            write!(out, "!{}", self.count).expect("writing to a Vec");
            out.push(self.sixel);
        } else {
            out.extend(std::iter::repeat_n(self.sixel, self.count as usize));
        }
        self.count = 0;
    }
}

/// `img`'s pixels, RGBA.
fn pixels(img: &RgbaImage) -> &[[u8; 4]] {
    img.pixels.as_chunks::<4>().0
}

/// Whether a pixel, RGBA, is transparent.
fn is_clear(px: &[u8; 4]) -> bool {
    px[3] < OPAQUE_FROM
}

/// `img` in its own colours, `seen`, which fit the palette.
fn exact(img: &RgbaImage, seen: &Histogram, any_clear: bool) -> Quantized {
    let indices = pixels(img)
        .iter()
        .map(|px| {
            if is_clear(px) {
                CLEAR
            } else {
                seen.index_of([px[0], px[1], px[2]]) as u8
            }
        })
        .collect();
    Quantized {
        width: img.width,
        height: img.height,
        indices,
        palette: seen.colours.iter().map(|&(rgb, _)| rgb).collect(),
        clear: any_clear.then_some(CLEAR),
    }
}

/// How many colours an image may have for its palette to be found by
/// median cut: a drawing's or a screenshot's few, which median cut keeps
/// nearly exact where NeuQuant would merge many of them. A photograph has
/// more.
const FEW_COLOURS: usize = 1 << 14;

/// The distinct opaque colours of an image, in the order they first
/// appear, with how many pixels have each, in an open addressing table.
struct Histogram {
    /// Per slot: 0 for none, else 1 + the colour's place in `colours`.
    slots: Vec<u32>,
    /// Each colour, red, green and blue, and its count.
    colours: Vec<([u8; 3], u32)>,
}

impl Histogram {
    /// The colours of `img`; `None` when it has more than `limit`.
    fn of(img: &RgbaImage, limit: usize) -> Option<Histogram> {
        let mut seen = Histogram {
            slots: vec![0; (limit * 2).next_power_of_two()],
            colours: Vec::new(),
        };
        for px in pixels(img) {
            if is_clear(px) {
                continue;
            }
            let rgb = [px[0], px[1], px[2]];
            let slot = seen.slot_of(rgb);
            match seen.slots[slot] {
                0 if seen.colours.len() == limit => return None,
                0 => {
                    seen.colours.push((rgb, 1));
                    seen.slots[slot] = seen.colours.len() as u32;
                }
                n => seen.colours[n as usize - 1].1 += 1,
            }
        }
        Some(seen)
    }

    /// The place in `colours` of `rgb`, one of them.
    fn index_of(&self, rgb: [u8; 3]) -> usize {
        self.slots[self.slot_of(rgb)] as usize - 1
    }

    /// The slot that holds `rgb`, or the empty one where it would go.
    fn slot_of(&self, [r, g, b]: [u8; 3]) -> usize {
        let key = u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
        let mask = self.slots.len() - 1;
        let mut slot = (key.wrapping_mul(0x9E37_79B1) >> 8) as usize & mask;
        loop {
            match self.slots[slot] {
                0 => return slot,
                n if self.colours[n as usize - 1].0 == [r, g, b] => {
                    return slot;
                }
                _ => slot = (slot + 1) & mask,
            }
        }
    }
}

/// `count` colours for `colours` (each with how many pixels have it), by
/// median cut: the box of colours spanning the widest range of a channel
/// is cut in two at the median pixel along it, until there are `count`
/// boxes or none of more than one colour; each box gives its pixels' mean.
fn median_cut(
    mut colours: Vec<([u8; 3], u32)>,
    count: usize,
) -> Vec<[u8; 3]> {
    // A box: its colours (a range of `colours`), and its widest range of a
    // channel and which.
    let span = |part: &[([u8; 3], u32)]| -> (u8, usize) {
        (0..3)
            .map(|c| {
                let (lo, hi) =
                    part.iter().fold((u8::MAX, 0), |(lo, hi), (rgb, _)| {
                        (lo.min(rgb[c]), hi.max(rgb[c]))
                    });
                (hi.saturating_sub(lo), c)
            })
            .max()
            .expect("three channels")
    };
    let mut boxes = vec![(0..colours.len(), span(&colours))];
    while boxes.len() < count {
        let Some((at, _)) = boxes
            .iter()
            .enumerate()
            .filter(|(_, (part, _))| part.len() > 1)
            .max_by_key(|(at, (_, (width, _)))| {
                (*width, std::cmp::Reverse(*at))
            })
        else {
            break;
        };
        let (part, (_, channel)) = boxes[at].clone();
        let colours_in = &mut colours[part.clone()];
        colours_in.sort_unstable_by_key(|&(rgb, _)| (rgb[channel], rgb));
        let total: u64 = colours_in.iter().map(|&(_, n)| u64::from(n)).sum();
        let mut below = 0;
        let half = colours_in
            .iter()
            .position(|&(_, n)| {
                below += u64::from(n);
                below * 2 >= total
            })
            .map_or(1, |k| k + 1)
            .clamp(1, colours_in.len() - 1);
        let (low, high) =
            (part.start..part.start + half, part.start + half..part.end);
        boxes[at] = (low.clone(), span(&colours[low]));
        boxes.push((high.clone(), span(&colours[high])));
    }
    boxes
        .into_iter()
        .map(|(part, _)| {
            let part = &colours[part];
            let pixels: u64 = part.iter().map(|&(_, n)| u64::from(n)).sum();
            [0, 1, 2].map(|c| {
                let sum: u64 = part
                    .iter()
                    .map(|&(rgb, n)| u64::from(rgb[c]) * u64::from(n))
                    .sum();
                ((sum + pixels / 2) / pixels) as u8
            })
        })
        .collect()
}

/// How many pixels NeuQuant learns from at most: about this many, taken
/// evenly from all over a larger image, are as good as all of them.
const LEARN_FROM: u64 = 1 << 16;

/// The `colours` NeuQuant learns from `img`'s `opaque` pixels: about
/// `LEARN_FROM` of them, picked by a hash of their place so that no row
/// or column pattern is favoured.
fn learn(img: &RgbaImage, opaque: usize, colours: usize) -> Vec<[u8; 3]> {
    // Kept with a chance of `keep` in 2^32.
    let keep = (LEARN_FROM << 32) / (opaque as u64).max(1);
    let sample: Vec<u8> = pixels(img)
        .iter()
        .enumerate()
        .filter(|&(i, px)| !is_clear(px) && (spread(i as u64) >> 32) < keep)
        .flat_map(|(_, px)| [px[0], px[1], px[2], 255])
        .collect();
    let quant = NeuQuant::new(1, colours, &sample);
    quant.color_map_rgb().as_chunks::<3>().0.to_vec()
}

/// `n` mixed up, evenly over all 64 bits.
fn spread(n: u64) -> u64 {
    let mut h = n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^= h >> 29;
    h.wrapping_mul(0xBF58_476D_1CE4_E5B9)
}

/// Each pixel of `img` as an index into `palette` (`CLEAR` for a
/// transparent one), the colour closest to it plus what its neighbours
/// above and to the left were off by, so smooth gradients (a sky) show no
/// bands: each pixel's error is spread over the pixels right of and below
/// it, Floyd–Steinberg's way: 7/16 right, 3/16 below left, 5/16 below,
/// 1/16 below right. Transparent pixels take none.
fn dither(img: &RgbaImage, palette: &[[u8; 3]]) -> Vec<u8> {
    let width = img.width as usize;
    let mut nearest = Nearest::new(palette);
    let mut indices = Vec::with_capacity(img.pixels.len() / 4);
    // Errors, in sixteenths, for this row and the next: one more column
    // each side.
    let mut here = vec![[0i32; 3]; width + 2];
    let mut below = vec![[0i32; 3]; width + 2];
    for row in pixels(img).chunks_exact(width) {
        for (x, px) in row.iter().enumerate() {
            if is_clear(px) {
                indices.push(CLEAR);
                continue;
            }
            let wanted = [0, 1, 2].map(|c| {
                (i32::from(px[c]) + here[x + 1][c] / 16).clamp(0, 255)
            });
            let index = nearest.to(wanted);
            indices.push(index);
            let got = palette[usize::from(index)];
            for c in 0..3 {
                let error = wanted[c] - i32::from(got[c]);
                here[x + 2][c] += error * 7;
                below[x][c] += error * 3;
                below[x + 1][c] += error * 5;
                below[x + 2][c] += error;
            }
        }
        std::mem::swap(&mut here, &mut below);
        below.fill([0; 3]);
    }
    indices
}

/// The palette colour closest to a colour, remembered for each cube of
/// 4×4×4 colours (the closest to its middle): a photograph's millions of
/// pixels take only tens of thousands of searches, and each search looks
/// only at the colours whose green is close enough to beat the best so
/// far.
struct Nearest<'a> {
    palette: &'a [[u8; 3]],
    /// The palette's colours by green: green, then index.
    by_green: Vec<(u8, u8)>,
    /// Per cube: the index, or `UNKNOWN`.
    cubes: Vec<u16>,
}

const UNKNOWN: u16 = u16::MAX;

impl<'a> Nearest<'a> {
    /// For a palette of 1 to 256 colours.
    fn new(palette: &'a [[u8; 3]]) -> Self {
        let mut by_green: Vec<(u8, u8)> = (0..=255u8)
            .zip(palette)
            .map(|(index, &[_, g, _])| (g, index))
            .collect();
        by_green.sort_unstable();
        Nearest {
            palette,
            by_green,
            cubes: vec![UNKNOWN; 1 << 18],
        }
    }

    /// The index of the colour closest to `rgb` (each channel 0 to 255).
    fn to(&mut self, rgb: [i32; 3]) -> u8 {
        let [r, g, b] = rgb.map(|c| (c >> 2) as usize);
        let cube = r << 12 | g << 6 | b;
        if self.cubes[cube] == UNKNOWN {
            let middle = [r, g, b].map(|c| (c << 2) as i32 + 2);
            self.cubes[cube] = u16::from(self.closest(middle));
        }
        self.cubes[cube] as u8
    }

    /// The index of the palette's colour closest to `rgb`: outwards from
    /// the colours of its green, each way until green alone is farther off
    /// than the best found.
    fn closest(&self, rgb: [i32; 3]) -> u8 {
        let distance = |index: u8| -> i32 {
            let c = self.palette[usize::from(index)];
            (0..3).map(|k| (i32::from(c[k]) - rgb[k]).pow(2)).sum()
        };
        let green_off =
            |at: usize| (i32::from(self.by_green[at].0) - rgb[1]).pow(2);
        let mut up = self
            .by_green
            .partition_point(|&(g, _)| i32::from(g) < rgb[1]);
        let mut down = up;
        let mut best = (i32::MAX, 0);
        loop {
            let mut looked = false;
            if up < self.by_green.len() && green_off(up) < best.0 {
                let index = self.by_green[up].1;
                best = best.min((distance(index), index));
                up += 1;
                looked = true;
            }
            if down > 0 && green_off(down - 1) < best.0 {
                let index = self.by_green[down - 1].1;
                best = best.min((distance(index), index));
                down -= 1;
                looked = true;
            }
            if !looked {
                return best.1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// The colour found is as close as any of the palette's.
        #[test]
        fn the_closest_colour_is_as_close_as_any(
            palette in proptest::collection::vec(any::<[u8; 3]>(), 1..=256),
            rgb in any::<[u8; 3]>(),
        ) {
            let rgb = rgb.map(i32::from);
            let distance = |c: [u8; 3]| -> i32 {
                (0..3).map(|k| (i32::from(c[k]) - rgb[k]).pow(2)).sum()
            };
            let found = Nearest::new(&palette).closest(rgb);
            let best = palette.iter().map(|&c| distance(c)).min().unwrap();
            prop_assert_eq!(distance(palette[usize::from(found)]), best);
        }
    }
}
