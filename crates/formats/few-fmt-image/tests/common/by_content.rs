//! Helpers for formats told apart by what the file holds: the name a file
//! is given doesn't matter.

use few_doc::RgbaImage;
use few_format::OpenError;

use super::{Scratch, image_of, open};

/// The picture a file shows at its size.
pub fn shown(bytes: &[u8]) -> RgbaImage {
    let scratch = Scratch::new();
    let doc = open(&scratch.file("picture", bytes))
        .unwrap_or_else(|e| panic!("{e}"));
    let image = image_of(&*doc);
    image.source.render(image.source.size_px()).unwrap()
}

/// What a file that can't be shown gives: the reason it fails to open, or
/// else the reason it fails to render.
pub fn reason(bytes: &[u8]) -> String {
    let scratch = Scratch::new();
    match open(&scratch.file("picture", bytes)) {
        Err(OpenError::Io { source, .. }) => source.to_string(),
        Err(other) => panic!("not a reason: {other}"),
        Ok(doc) => match image_of(&*doc).source.render((8, 8)) {
            Err(e) => e.0,
            Ok(_) => panic!("rendered"),
        },
    }
}

/// What opening a file says: its size, or the reason it doesn't open.
pub fn opened_size(bytes: &[u8]) -> Result<(u32, u32), String> {
    let scratch = Scratch::new();
    match open(&scratch.file("picture", bytes)) {
        Ok(doc) => Ok(image_of(&*doc).source.size_px()),
        Err(OpenError::Io { source, .. }) => Err(source.to_string()),
        Err(other) => panic!("not a reason: {other}"),
    }
}

/// Whether opening and drawing `bytes` ends in a picture or a reason, never
/// a size beyond the limits: what damaged files must come to.
pub fn ends_well(bytes: &[u8]) -> Result<(), String> {
    let scratch = Scratch::new();
    let Ok(doc) = open(&scratch.file("picture", bytes)) else {
        return Ok(());
    };
    let image = image_of(&*doc);
    let (w, h) = image.source.size_px();
    if w > 16_384 || h > 16_384 {
        return Err(format!("opened at {w}x{h}"));
    }
    match image.source.render((8, 8)) {
        Ok(shown) if shown.pixels.len() == 8 * 8 * 4 => Ok(()),
        Ok(shown) => Err(format!("drew {} bytes", shown.pixels.len())),
        Err(e) if e.0.is_empty() => Err("an empty reason".to_owned()),
        Err(_) => Ok(()),
    }
}
