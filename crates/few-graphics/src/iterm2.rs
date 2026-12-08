//! iTerm2's inline images (iTerm2, WezTerm): a PNG the terminal draws over
//! a box of cells from the cursor on, outside the cell grid.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use few_doc::RgbaImage;

use crate::crop::{cell_edge, crop};

/// Draws `img` over `cols` by `rows` cells from the cursor on, stretched to
/// fill them exactly, so pixels in the proportions of the box keep the
/// picture's shape: `ESC ] 1337 ;
/// File=inline=1;size=N;width=COLS;height=ROWS;preserveAspectRatio=0 : BASE64
/// BEL`, where `BASE64` is the image as a PNG and `N` its length in bytes.
///
/// # Panics
///
/// If the image is empty or its pixels are not `width * height * 4` bytes.
pub fn iterm2_image(img: &RgbaImage, cols: u16, rows: u16) -> Vec<u8> {
    inline(&encode_png(img), cols, rows)
}

/// How large a file is drawn with iTerm2's protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSize {
    /// Over `cols` by `rows` cells: stretched to fill them, or with
    /// `keep_shape` as large as fits inside them, from their top left
    /// corner (iTerm2; WezTerm keeps the width and lets the height run
    /// past the box).
    Cells {
        cols: u16,
        rows: u16,
        keep_shape: bool,
    },
    /// Exactly `width` by `height` of the terminal's pixels, stretched to
    /// them (WezTerm counts them in the pixels its cell size is told in).
    Pixels { width: u32, height: u32 },
}

/// Draws a picture's `file` (one the terminal decodes itself: a GIF, a PNG, a
/// WebP) from the cursor on, as large as `size` says. A moving picture plays
/// there, in a terminal that plays them: `ESC ] 1337 ;
/// File=inline=1;size=N;width=W;height=H;preserveAspectRatio=K : BASE64 BEL`.
///
/// Written in place, at its exact length ([`iterm2_file_len`]).
pub fn iterm2_file(file: &[u8], size: FileSize) -> Arc<[u8]> {
    let keys = keys(file.len() as u64, size);
    let len = keys.len()
        + base64::encoded_len(file.len(), true).expect("a file in memory")
        + 1;
    let mut out: Arc<[u8]> = std::iter::repeat_n(0, len).collect();
    let buf = Arc::get_mut(&mut out).expect("not shared yet");
    buf[..keys.len()].copy_from_slice(keys.as_bytes());
    let written = STANDARD
        .encode_slice(file, &mut buf[keys.len()..])
        .expect("room made for it");
    buf[keys.len() + written] = 0x07;
    out
}

/// How many bytes [`iterm2_file`] writes for a file of `len` bytes, known
/// before the file is read.
pub fn iterm2_file_len(len: u64, size: FileSize) -> u64 {
    keys(len, size).len() as u64 + len.div_ceil(3).saturating_mul(4) + 1
}

/// What comes before the data of the inline image of a file of `len`
/// bytes, as large as `size` says.
fn keys(len: u64, size: FileSize) -> String {
    let size = match size {
        FileSize::Cells {
            cols,
            rows,
            keep_shape,
        } => format!(
            "width={cols};height={rows};preserveAspectRatio={}",
            u8::from(keep_shape)
        ),
        FileSize::Pixels { width, height } => {
            format!("width={width}px;height={height}px;preserveAspectRatio=0")
        }
    };
    format!("\x1b]1337;File=inline=1;size={len};{size}:")
}

/// The inline image of `file` over `cols` by `rows` cells, stretched to
/// fill them.
fn inline(file: &[u8], cols: u16, rows: u16) -> Vec<u8> {
    let size = FileSize::Cells {
        cols,
        rows,
        keep_shape: false,
    };
    let keys = keys(file.len() as u64, size);
    let b64_len =
        base64::encoded_len(file.len(), true).expect("a file in memory");
    let mut out = Vec::with_capacity(keys.len() + b64_len + 1);
    out.extend_from_slice(keys.as_bytes());
    let start = out.len();
    out.resize(start + b64_len, 0);
    let written = STANDARD
        .encode_slice(file, &mut out[start..])
        .expect("room made for it");
    out.truncate(start + written);
    out.push(0x07);
    out
}

/// `img` as a PNG, quickly made: a tall image is cut and encoded again at
/// every step through it.
fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, img.width, img.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().expect("an image of some pixels");
    writer
        .write_image_data(&img.pixels)
        .expect("width * height * 4 bytes of pixels");
    writer.finish().expect("writing to a Vec");
    png
}

/// Why an image cannot be drawn with iTerm2's protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Iterm2Error {
    /// The image, the size it is shown at, its cell size or its size in
    /// cells is zero.
    Empty,
    /// The pixel buffer is not `width * height * 4` bytes.
    PixelLength,
}

impl fmt::Display for Iterm2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Iterm2Error::Empty => "image or cell size is zero",
            Iterm2Error::PixelLength => {
                "pixel buffer does not match the image size"
            }
        })
    }
}

impl std::error::Error for Iterm2Error {}

/// An image to draw with iTerm2's protocol a part at a time: the rows of a
/// tall one that are on screen, the cells a box drawn over it leaves
/// uncovered. It keeps its pixels (shared, never copied); each part is cut
/// out and encoded when it is drawn.
pub struct Iterm2Image {
    img: Arc<RgbaImage>,
    shown: (u32, u32),
    cell_px: (u16, u16),
    cols: u16,
    rows: u32,
}

impl Iterm2Image {
    /// `img`, shown at `shown_px` pixels (more than its own when the
    /// terminal enlarges it) over `cols` by `rows` cells of `cell_px`
    /// (width, height) pixels each. Pixels held elsewhere too (an `Arc`)
    /// are shared, not copied.
    pub fn new(
        img: impl Into<Arc<RgbaImage>>,
        shown_px: (u32, u32),
        cell_px: (u16, u16),
        cols: u16,
        rows: u32,
    ) -> Result<Self, Iterm2Error> {
        let img = img.into();
        let sizes = [
            img.width,
            img.height,
            shown_px.0,
            shown_px.1,
            u32::from(cell_px.0),
            u32::from(cell_px.1),
            u32::from(cols),
            rows,
        ];
        if sizes.contains(&0) {
            return Err(Iterm2Error::Empty);
        }
        let want = u64::from(img.width) * u64::from(img.height) * 4;
        if img.pixels.len() as u64 != want {
            return Err(Iterm2Error::PixelLength);
        }
        Ok(Iterm2Image {
            img,
            shown: shown_px,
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

    /// Draws its cells `cols` × `rows` (columns and rows of its cells; those
    /// past its end are left out, and at most 65 535 rows are drawn at a
    /// time) over a box exactly that many cells large from the cursor on:
    /// cut out of its pixels at the cells' edges, in proportion when it is
    /// shown larger than its own size, transparent where the cells reach
    /// past it. Nothing when no cell, or no pixel, is left.
    pub fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Vec<u8> {
        let cols = cols.start..cols.end.min(self.cols);
        let rows = rows.start..rows.end.min(self.rows);
        let rows = rows.start
            ..rows.end.min(rows.start.saturating_add(u32::from(u16::MAX)));
        if cols.is_empty() || rows.is_empty() {
            return Vec::new();
        }
        let (cw, ch) = self.cell_px;
        let x = |n: u16| {
            cell_edge(u32::from(n), cw, self.shown.0, self.img.width)
        };
        let y = |n: u32| cell_edge(n, ch, self.shown.1, self.img.height);
        let (xs, ys) =
            (x(cols.start)..x(cols.end), y(rows.start)..y(rows.end));
        if xs.is_empty() || ys.is_empty() {
            return Vec::new();
        }
        let part = RgbaImage {
            width: xs.len() as u32,
            height: ys.len() as u32,
            pixels: crop(&self.img, xs, ys),
        };
        iterm2_image(
            &part,
            cols.end - cols.start,
            (rows.end - rows.start) as u16,
        )
    }
}
