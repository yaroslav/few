//! Helpers shared by the tests of PSD, PCX, XPM and XBM pictures.
#![allow(dead_code)]

use std::path::Path;

use few_doc::RgbaImage;
use few_fmt_image::ImageFormat;
use few_format::{Confidence, Format, OpenError, Probe};

use super::{QUADRANTS, Scratch, fixture, image_of, open};

/// What opening and drawing `bytes` (named `name`, whose extension picks the
/// format) ends with must be a picture or a reason, never a size beyond the
/// limits.
pub fn ends_well(name: &str, bytes: &[u8]) {
    let scratch = Scratch::new();
    if let Ok(doc) = open(&scratch.file(&format!("d{}", ext(name)), bytes)) {
        let image = image_of(&*doc);
        let (w, h) = image.source.size_px();
        assert!(w <= 16_384 && h <= 16_384);
        match image.source.render((8, 8)) {
            Ok(shown) => assert_eq!(shown.pixels.len(), 8 * 8 * 4),
            Err(e) => assert!(!e.0.is_empty()),
        }
    }
}

/// The size a file claims past the limits, which it reports as one pixel,
/// and the reason it fails to draw.
pub fn claim(name: &str, bytes: &[u8]) -> (Option<(u32, u32)>, String) {
    let scratch = Scratch::new();
    let doc =
        open(&scratch.file(&format!("big{}", ext(name)), bytes)).unwrap();
    let source = image_of(&*doc).source;
    assert_eq!(source.size_px(), (1, 1), "{name}: never the claim");
    (source.claimed_px(), source.render((8, 8)).unwrap_err().0)
}

pub fn detect(path: &str, head: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: Some(Path::new(path)),
        head,
    })
}

pub fn file(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

/// The extension of `name`, with its dot.
pub fn ext(name: &str) -> &str {
    &name[name.rfind('.').unwrap()..]
}

/// The picture a file shows at its size.
pub fn shown(name: &str, bytes: &[u8]) -> RgbaImage {
    let scratch = Scratch::new();
    let doc = open(&scratch.file(&format!("s{}", ext(name)), bytes))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let image = image_of(&*doc);
    image
        .source
        .render(image.source.size_px())
        .unwrap_or_else(|e| panic!("{name}: {}", e.0))
}

/// Why a file can't be shown: the reason it fails to open, or else the
/// reason it fails to render.
pub fn reason(name: &str, bytes: &[u8]) -> String {
    let scratch = Scratch::new();
    match open(&scratch.file(&format!("x{}", ext(name)), bytes)) {
        Err(OpenError::Io { source, .. }) => source.to_string(),
        Err(other) => panic!("not a reason: {other}"),
        Ok(doc) => match image_of(&*doc).source.render((8, 8)) {
            Err(e) => e.0,
            Ok(_) => panic!("{name} rendered"),
        },
    }
}

pub const CLEAR: [u8; 4] = [0, 0, 0, 0];
pub const OPAQUE_BLACK: [u8; 4] = [0, 0, 0, 255];

/// The colour of the picture of `w` by `h` pixels that has the quadrants at
/// (`x`, `y`).
pub fn quadrant(x: u32, y: u32, w: u32, h: u32) -> [u8; 3] {
    let c = QUADRANTS[usize::from(y >= h / 2) * 2 + usize::from(x >= w / 2)];
    [c[0], c[1], c[2]]
}
