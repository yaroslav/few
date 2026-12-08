use few_doc::RgbaImage;
use few_graphics::{SixelImage, sixel_image};
use proptest::prelude::*;
use std::collections::HashMap;
use std::ops::Range;

const CLEAR: [u8; 4] = [0, 0, 0, 0];

fn image(width: u32, height: u32, pixels: Vec<u8>) -> RgbaImage {
    assert_eq!(pixels.len(), (width * height * 4) as usize);
    RgbaImage {
        width,
        height,
        pixels,
    }
}

/// An image of `width` × `height` whose pixel at `x`, `y` is `at(x, y)`.
fn drawn(
    width: u32,
    height: u32,
    at: impl Fn(u32, u32) -> [u8; 4],
) -> RgbaImage {
    let pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| at(x, y))
        .collect();
    image(width, height, pixels)
}

/// A colour as sixel defines it: each channel in percent.
type Percent = [u8; 3];

fn percent([r, g, b, _]: [u8; 4]) -> Percent {
    [r, g, b].map(|v| ((u32::from(v) * 100 + 127) / 255) as u8)
}

/// A sixel image read back.
#[derive(Debug)]
struct Decoded {
    /// `ESC P` parameters.
    params: String,
    /// Raster attributes: pixel aspect (vertical, horizontal), width,
    /// height.
    raster: (u32, u32, u32, u32),
    /// How many colour registers it defines.
    registers: usize,
    /// Each pixel of the raster, row after row: the colour painted there,
    /// `None` where nothing was.
    pixels: Vec<Option<Percent>>,
}

impl Decoded {
    fn at(&self, x: u32, y: u32) -> Option<Percent> {
        self.pixels[(y * self.raster.2 + x) as usize]
    }
}

/// Reads the numbers of `bytes` from `*i` on: `n;n;…`.
fn numbers(bytes: &[u8], i: &mut usize) -> Vec<u32> {
    let mut out = vec![0];
    while let Some(&b) = bytes.get(*i) {
        match b {
            b'0'..=b'9' => {
                let last = out.last_mut().unwrap();
                *last = *last * 10 + u32::from(b - b'0');
            }
            b';' => out.push(0),
            _ => break,
        }
        *i += 1;
    }
    out
}

/// Paints the sixel `c` at column `x` of `band` in `colour`, and panics
/// on a pixel outside the raster.
fn paint(
    out: &mut Decoded,
    x: u32,
    band: u32,
    colour: Option<Percent>,
    c: u8,
) {
    assert!((63..=126).contains(&c), "data {c}");
    let (w, h) = (out.raster.2, out.raster.3);
    for bit in 0..6 {
        if (c - 63) & (1 << bit) != 0 {
            let y = band * 6 + bit;
            assert!(x < w && y < h, "painted at {x},{y} outside {w}×{h}");
            out.pixels[(y * w + x) as usize] =
                Some(colour.expect("a colour chosen"));
        }
    }
}

/// Reads a sixel image as a terminal does, and panics on anything else
/// in it, or on a pixel painted outside its raster.
fn decode(bytes: &[u8]) -> Decoded {
    let body = bytes
        .strip_prefix(b"\x1bP")
        .and_then(|b| b.strip_suffix(b"\x1b\\"))
        .unwrap_or_else(|| {
            panic!("not one sixel image: {:?}", bytes.escape_ascii())
        });
    let q = body.iter().position(|&b| b == b'q').expect("q");
    let params = String::from_utf8(body[..q].to_vec()).unwrap();
    let data = &body[q + 1..];
    assert_eq!(data[0], b'"', "raster attributes first");
    let mut i = 1;
    let r = numbers(data, &mut i);
    assert_eq!(r.len(), 4, "pan;pad;width;height");
    let mut out = Decoded {
        params,
        raster: (r[0], r[1], r[2], r[3]),
        registers: 0,
        pixels: vec![None; (r[2] * r[3]) as usize],
    };
    let mut colours = HashMap::new();
    let (mut x, mut band, mut colour) = (0u32, 0u32, None::<Percent>);
    while i < data.len() {
        let b = data[i];
        i += 1;
        match b {
            b'#' => {
                let n = numbers(data, &mut i);
                if n.len() == 5 {
                    assert_eq!(n[1], 2, "RGB");
                    let c = [n[2], n[3], n[4]].map(|v| {
                        assert!(v <= 100);
                        v as u8
                    });
                    assert!(
                        colours.insert(n[0], c).is_none(),
                        "register {} again",
                        n[0]
                    );
                    out.registers += 1;
                } else {
                    assert_eq!(n.len(), 1);
                    colour = Some(
                        *colours.get(&n[0]).expect("a defined register"),
                    );
                }
            }
            b'!' => {
                let n = numbers(data, &mut i)[0];
                let c = data[i];
                i += 1;
                for _ in 0..n {
                    paint(&mut out, x, band, colour, c);
                    x += 1;
                }
            }
            b'$' => x = 0,
            b'-' => {
                x = 0;
                band += 1;
            }
            c => {
                paint(&mut out, x, band, colour, c);
                x += 1;
            }
        }
    }
    out
}

#[test]
fn sixel_bytes_are_exact() {
    // 4×6 px, one band: red over the top three rows, blue at both ends of
    // the bottom three, nothing between them.
    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    let img = drawn(4, 6, |x, y| match (x, y) {
        (_, 0..3) => RED,
        (0 | 3, _) => BLUE,
        _ => CLEAR,
    });
    insta::assert_snapshot!(sixel_image(&img).escape_ascii().to_string());
}

proptest! {
    /// An image of at most 256 colours comes back exactly: each pixel its
    /// own colour (as sixel defines colours, in percent), each transparent
    /// one unpainted, and one register for each colour.
    #[test]
    fn sixel_round_trips(
        (w, h) in (1u32..24, 1u32..20),
        colours in proptest::collection::vec(any::<[u8; 3]>(), 1..40),
        picks in proptest::collection::vec(any::<u16>(), 24 * 20),
    ) {
        let colours: Vec<[u8; 4]> =
            colours.iter().map(|&[r, g, b]| [r, g, b, 255]).collect();
        // One pick in eight is transparent.
        let at = |x: u32, y: u32| {
            let pick = usize::from(picks[(y * w + x) as usize]);
            if pick % 8 == 0 {
                CLEAR
            } else {
                colours[pick % colours.len()]
            }
        };
        let img = drawn(w, h, at);
        let back = decode(&sixel_image(&img));
        prop_assert_eq!(back.params.as_str(), "0;1;0");
        prop_assert_eq!(back.raster, (1, 1, w, h));
        let mut used: Vec<[u8; 4]> = (0..h)
            .flat_map(|y| (0..w).map(move |x| at(x, y)))
            .filter(|&c| c != CLEAR)
            .collect();
        used.sort_unstable();
        used.dedup();
        prop_assert_eq!(back.registers, used.len());
        for y in 0..h {
            for x in 0..w {
                let want =
                    Some(at(x, y)).filter(|&c| c != CLEAR).map(percent);
                prop_assert_eq!(back.at(x, y), want, "at {},{}", x, y);
            }
        }
    }
}

/// `width` × `height` px of smooth gradients, each pixel a colour of its
/// own.
fn gradients(width: u32, height: u32) -> RgbaImage {
    drawn(width, height, |x, y| {
        [
            (x * 255 / width) as u8,
            (y * 255 / height) as u8,
            ((x + y) * 255 / (width + height)) as u8,
            255,
        ]
    })
}

/// How far the picture read back is from `img`, in percent per channel:
/// the largest difference of one pixel, and the mean difference of the
/// average colours of each 4×4 square (what the eye sees of a dithered
/// picture). Panics on a pixel left unpainted that was not transparent.
fn errors(img: &RgbaImage, back: &Decoded) -> (u8, f64) {
    let mut most = 0u8;
    let (mut total, mut squares) = (0.0, 0.0);
    for sy in (0..img.height).step_by(4) {
        for sx in (0..img.width).step_by(4) {
            let (mut want, mut got, mut n) = ([0.0f64; 3], [0.0f64; 3], 0.0);
            for y in sy..(sy + 4).min(img.height) {
                for x in sx..(sx + 4).min(img.width) {
                    let at = ((y * img.width + x) * 4) as usize;
                    let px: [u8; 4] =
                        img.pixels[at..at + 4].try_into().unwrap();
                    if px[3] < 128 {
                        continue;
                    }
                    let painted = back
                        .at(x, y)
                        .unwrap_or_else(|| panic!("{x},{y} unpainted"));
                    for (c, (a, b)) in
                        percent(px).into_iter().zip(painted).enumerate()
                    {
                        most = most.max(a.abs_diff(b));
                        want[c] += f64::from(a);
                        got[c] += f64::from(b);
                    }
                    n += 1.0;
                }
            }
            if n > 0.0 {
                total +=
                    (0..3).map(|c| (want[c] - got[c]).abs() / n).sum::<f64>()
                        / 3.0;
                squares += 1.0;
            }
        }
    }
    (most, total / squares)
}

#[test]
fn many_colours_are_quantized_to_256() {
    // 4096 colours (a drawing's few) and 32 768 (a photograph's many): at
    // most 256 registers, every pixel painted with one near its own, and
    // each small square of them as a whole close to it.
    for (w, h) in [(64, 64), (256, 128)] {
        let img = gradients(w, h);
        let back = decode(&sixel_image(&img));
        assert!(
            (128..=256).contains(&back.registers),
            "{w}×{h}: {}",
            back.registers
        );
        let (most, mean) = errors(&img, &back);
        assert!(
            most <= 25 && mean < 1.0,
            "{w}×{h}: at most {most}%, squares {mean:.2}%"
        );

        // With transparent pixels, at most 255 colours, and the transparent
        // ones unpainted.
        let mut img = img;
        let last = w * h - 1;
        for at in [0, 100, last] {
            let at = at as usize * 4;
            img.pixels[at..at + 4].copy_from_slice(&CLEAR);
        }
        let back = decode(&sixel_image(&img));
        assert!(back.registers <= 255, "{w}×{h}: {}", back.registers);
        for (x, y) in [(0, 0), (100 % w, 100 / w), (w - 1, h - 1)] {
            assert_eq!(back.at(x, y), None, "{w}×{h}: at {x},{y}");
        }
    }
}

/// A slice of `image` read back.
fn slice_of(
    image: &SixelImage,
    cols: Range<u16>,
    rows: Range<u32>,
) -> Option<Decoded> {
    let bytes = image.slice(cols, rows);
    (!bytes.is_empty()).then(|| decode(&bytes))
}

#[test]
fn a_slice_is_its_cells_in_whole_bands() {
    // 30×75 px in cells of 10×20 px: 3 columns by 4 rows, the last row only
    // partly covered. Red says the row, green the column of cells.
    let colour =
        |x: u32, y: u32| [(y * 3) as u8, (x / 10 * 100) as u8, 80, 255];
    let image =
        SixelImage::new(drawn(30, 75, colour), (10, 20), 3, 4).unwrap();
    let at = |x, y| Some(percent(colour(x, y)));
    // Rows 1 and 2: pixel rows 20..60, the whole width, as six whole bands
    // (36 px): what is left of the cells' 40 px is not painted.
    let s = slice_of(&image, 0..3, 1..3).unwrap();
    assert_eq!(s.raster, (1, 1, 30, 36));
    for (x, y) in [(0, 0), (29, 35)] {
        assert_eq!(s.at(x, y), at(x, 20 + y), "at {x},{y}");
    }
    // The last row reaches past the image: unpainted there.
    let s = slice_of(&image, 0..3, 3..4).unwrap();
    assert_eq!(s.raster, (1, 1, 30, 18));
    assert_eq!(s.at(7, 14), at(7, 74));
    assert_eq!(s.at(7, 15), None);
    // A column of cells: pixel columns 10..20.
    let s = slice_of(&image, 1..2, 2..3).unwrap();
    assert_eq!(s.raster, (1, 1, 10, 18));
    assert_eq!(s.at(9, 17), at(19, 57));
    // Nothing for no cells, or cells it does not have.
    assert!(image.slice(1..1, 0..4).is_empty());
    assert!(image.slice(0..3, 4..7).is_empty());
    // Cells past its end are left out.
    let s = slice_of(&image, 0..9, 2..9).unwrap();
    assert_eq!(s.raster, (1, 1, 30, 36));
}
