//! Helpers for the AVIF tests: fixtures and patching their boxes.

use super::{fixture, patched};

pub fn avif(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

/// Where the content of the first box of type `kind` starts (just past its
/// type; a full box's version comes first).
pub fn content(file: &[u8], kind: &[u8; 4]) -> usize {
    file.windows(4)
        .position(|w| w == kind)
        .unwrap_or_else(|| panic!("no {} box", String::from_utf8_lossy(kind)))
        + 4
}

/// The fixture with the size its `ispe` property gives replaced.
pub fn claiming(name: &str, w: u32, h: u32) -> Vec<u8> {
    let file = avif(name);
    let at = content(&file, b"ispe") + 4;
    let file = patched(file, at, &w.to_be_bytes());
    patched(file, at + 4, &h.to_be_bytes())
}
