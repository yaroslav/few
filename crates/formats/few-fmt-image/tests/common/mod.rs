//! Helpers shared by the integration tests.
#![allow(dead_code)]

pub mod avif;
pub mod by_content;
pub mod heic;
pub mod moving;
pub mod raster;
pub mod raw;
pub mod svg;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use few_doc::{Document, ImageBlock, RgbaImage};
use few_fmt_image::ImageFormat;
use few_format::{Format, Input, OpenCx, OpenError};

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A directory removed when dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Scratch {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "few-fmt-image-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn open(path: &Path) -> Result<std::sync::Arc<dyn Document>, OpenError> {
    ImageFormat.open(Input::File(path.to_path_buf()), &OpenCx::default())
}

/// `bytes` opened as a picture that came through standard input.
pub fn open_from_memory(
    bytes: &[u8],
) -> Result<std::sync::Arc<dyn Document>, OpenError> {
    let store =
        std::sync::Arc::new(few_stream::MemStore::new(bytes.to_vec()));
    let input = Input::Stream {
        store,
        name: "stdin".to_owned(),
        hint: None,
    };
    ImageFormat.open(input, &OpenCx::default())
}

/// The CRC a PNG chunk ends with, of its type and data.
pub fn png_crc(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// The PNG fixture with its header claiming `w` by `h` pixels.
pub fn png_claiming(w: u32, h: u32) -> Vec<u8> {
    let mut png = std::fs::read(fixture("quadrants.png")).unwrap();
    png[16..20].copy_from_slice(&w.to_be_bytes());
    png[20..24].copy_from_slice(&h.to_be_bytes());
    let sum = png_crc(&png[12..29]);
    png[29..33].copy_from_slice(&sum.to_be_bytes());
    png
}

pub fn image_of(doc: &dyn Document) -> ImageBlock {
    let block = doc.block(doc.first().expect("one block"));
    block.as_image().expect("an image block").clone()
}

pub fn pixel(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * img.width + x) * 4) as usize;
    img.pixels[at..at + 4].try_into().unwrap()
}

/// Whether each channel of `got` is within `tolerance` of `want`.
pub fn near(got: [u8; 4], want: [u8; 3], tolerance: u8) -> bool {
    got[3] == 255 && (0..3).all(|c| got[c].abs_diff(want[c]) <= tolerance)
}

pub const RED: [u8; 3] = [255, 0, 0];
pub const GREEN: [u8; 3] = [0, 255, 0];
pub const BLUE: [u8; 3] = [0, 0, 255];
pub const YELLOW: [u8; 3] = [255, 255, 0];

/// The file with `at..at + bytes.len()` replaced.
pub fn patched(mut file: Vec<u8>, at: usize, bytes: &[u8]) -> Vec<u8> {
    file[at..at + bytes.len()].copy_from_slice(bytes);
    file
}

/// The big-endian `u32` at `at`.
pub fn be32(file: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(file[at..at + 4].try_into().unwrap())
}

pub const OPAQUE_RED: [u8; 4] = [255, 0, 0, 255];
pub const OPAQUE_GREEN: [u8; 4] = [0, 255, 0, 255];
pub const OPAQUE_BLUE: [u8; 4] = [0, 0, 255, 255];
pub const OPAQUE_YELLOW: [u8; 4] = [255, 255, 0, 255];
pub const QUADRANTS: [[u8; 4]; 4] =
    [OPAQUE_RED, OPAQUE_GREEN, OPAQUE_BLUE, OPAQUE_YELLOW];

/// The colours at the top-left, top-right, bottom-left and bottom-right
/// corners of `img`.
pub fn corners(img: &RgbaImage) -> [[u8; 4]; 4] {
    let (r, b) = (img.width - 1, img.height - 1);
    [
        pixel(img, 0, 0),
        pixel(img, r, 0),
        pixel(img, 0, b),
        pixel(img, r, b),
    ]
}

pub fn assert_corners(
    img: &RgbaImage,
    want: [[u8; 4]; 4],
    tolerance: u8,
    what: &str,
) {
    let got = corners(img);
    let close = got.iter().zip(want).all(|(got, want)| {
        (0..4).all(|c| got[c].abs_diff(want[c]) <= tolerance)
    });
    assert!(close, "{what}: corners {got:?}, wanted {want:?}");
}
