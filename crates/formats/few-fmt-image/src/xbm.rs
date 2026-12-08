//! XBM files: a black and white picture written as C source, a width and a
//! height as definitions and the bits as an array of bytes, the leftmost
//! pixel of a byte in its lowest bit and each row padded to a whole byte.
//!
//! A set bit is black and a clear one transparent, so the picture shows on
//! any background.

use few_doc::ImageError;

use crate::bytes::Bytes;
use crate::raster::{
    Decoded, Header, RGBA_BYTES, cut_short, damaged, over_limits, read_text,
};
use crate::signature::xbm_size;
use crate::source::too_large;

fn size(text: &[u8]) -> Result<(u32, u32), ImageError> {
    let (width, height) = xbm_size(text)
        .ok_or_else(|| ImageError("not an XBM file".to_owned()))?;
    if width == 0 || height == 0 {
        return Err(ImageError("the image is empty".to_owned()));
    }
    Ok((width, height))
}

/// The size from the start of the file.
pub(crate) fn header(head: &[u8]) -> Result<Header, ImageError> {
    let (width, height) = size(head)?;
    Ok(Header {
        width,
        height,
        bytes_per_pixel: RGBA_BYTES,
    })
}

/// A number as C writes it: decimal, or hexadecimal after `0x`.
fn number(token: &[u8]) -> Option<u32> {
    let token = std::str::from_utf8(token).ok()?;
    match token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => token.parse().ok(),
    }
}

/// Reads the picture of the file in `bytes`.
pub(crate) fn decode(bytes: &Bytes) -> Result<Decoded, ImageError> {
    let text = read_text(bytes)?;
    let (width, height) = size(&text)?;
    if over_limits(width, height, RGBA_BYTES) {
        return Err(too_large());
    }
    let (w, h) = (width as usize, height as usize);
    let row_bytes = w.div_ceil(8);
    let wanted = row_bytes * h;
    // Each byte takes two characters at least ("1,"): refused from the
    // file's size before the picture is allocated.
    if wanted * 2 > text.len() {
        return Err(cut_short());
    }
    let open = text.iter().position(|&b| b == b'{').ok_or_else(cut_short)?;
    // The old kind declares its array `short`, a word of its own.
    let is_word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    if text[..open]
        .split(|b| !is_word(b))
        .any(|word| word == b"short")
    {
        return Err(ImageError(
            "XBM pictures of the old kind (16-bit words) can't be shown"
                .to_owned(),
        ));
    }
    let body = &text[open + 1..];
    let body =
        &body[..body.iter().position(|&b| b == b'}').unwrap_or(body.len())];
    let mut bits = Vec::with_capacity(wanted);
    for token in body
        .split(|&b| b == b',' || b.is_ascii_whitespace())
        .filter(|t| !t.is_empty())
    {
        let byte = number(token)
            .and_then(|n| u8::try_from(n).ok())
            .ok_or_else(damaged)?;
        bits.push(byte);
        if bits.len() == wanted {
            break;
        }
    }
    if bits.len() < wanted {
        return Err(cut_short());
    }
    let mut pixels = Vec::with_capacity(w * h * 4);
    for row in bits.chunks_exact(row_bytes) {
        for x in 0..w {
            let set = row[x / 8] >> (x % 8) & 1 == 1;
            pixels.extend_from_slice(&[0, 0, 0, if set { 255 } else { 0 }]);
        }
    }
    Ok(Decoded {
        width,
        height,
        pixels,
    })
}
