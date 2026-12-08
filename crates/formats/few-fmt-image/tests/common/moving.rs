//! Moving pictures built in the tests, and reading their frames.

use std::io::Cursor;
use std::ops::ControlFlow;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use few_doc::{Animation, AnimationFrame, Cancel, ImageSource};
use image::ExtendedColorType;
use image::codecs::webp::WebPEncoder;

/// A cancel token that never trips.
pub fn running() -> Cancel {
    Cancel::new(Arc::new(AtomicU64::new(0)))
}

/// Takes a file of any length.
pub fn any_length(_: u64) -> bool {
    true
}

/// A GIF `screen` pixels large whose frames are each one red pixel at its
/// top left corner (the rest left clear), shown for `delays` hundredths of
/// a second each, played over and over.
pub fn gif_of(screen: (u16, u16), delays: &[u16]) -> Vec<u8> {
    gif_looping(screen, delays, Some(0))
}

/// [`gif_of`] with a NETSCAPE loop count of `repeats` (0: for ever), or
/// none at all.
pub fn gif_looping(
    screen: (u16, u16),
    delays: &[u16],
    repeats: Option<u16>,
) -> Vec<u8> {
    let mut out = b"GIF89a".to_vec();
    out.extend(screen.0.to_le_bytes());
    out.extend(screen.1.to_le_bytes());
    // A global colour table of two colours: red, then green.
    out.extend([0x80, 0, 0, 255, 0, 0, 0, 255, 0]);
    if let Some(repeats) = repeats {
        out.extend(b"\x21\xFF\x0BNETSCAPE2.0\x03\x01");
        out.extend(repeats.to_le_bytes());
        out.push(0);
    }
    for &delay in delays {
        // Graphic control: no disposal, the delay, no transparency.
        out.extend([0x21, 0xF9, 4, 0]);
        out.extend(delay.to_le_bytes());
        out.extend([0, 0]);
        // One pixel at (0, 0), colour 0, coded as LZW of two-bit codes.
        out.extend([0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
        out.extend([2, 2, 0x44, 0x01, 0]);
    }
    out.push(0x3B);
    out
}

/// An animated WebP `canvas` pixels large of `frames` (lossless, each at
/// the top left corner, replacing what was there), 100 ms each, played
/// over and over.
pub fn webp_of(canvas: (u32, u32), frames: &[image::RgbaImage]) -> Vec<u8> {
    let le24 = |n: u32| n.to_le_bytes()[..3].to_vec();
    let chunk = |fourcc: &[u8], data: &[u8]| {
        let mut out = fourcc.to_vec();
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
        out
    };
    let mut body = b"WEBP".to_vec();
    // VP8X: animation and alpha, then the canvas less one each way.
    let mut vp8x = vec![0x12, 0, 0, 0];
    vp8x.extend(le24(canvas.0 - 1));
    vp8x.extend(le24(canvas.1 - 1));
    body.extend(chunk(b"VP8X", &vp8x));
    // ANIM: a clear background, played for ever.
    body.extend(chunk(b"ANIM", &[0, 0, 0, 0, 0, 0]));
    for frame in frames {
        let mut still = Vec::new();
        WebPEncoder::new_lossless(Cursor::new(&mut still))
            .encode(
                frame.as_raw(),
                frame.width(),
                frame.height(),
                ExtendedColorType::Rgba8,
            )
            .expect("encodes");
        // The still's own chunk, after RIFF, its size and WEBP.
        let mut anmf = [0; 6].to_vec();
        anmf.extend(le24(frame.width() - 1));
        anmf.extend(le24(frame.height() - 1));
        anmf.extend(le24(100));
        // No blending, no disposal.
        anmf.push(0x02);
        anmf.extend(&still[12..]);
        body.extend(chunk(b"ANMF", &anmf));
    }
    let mut out = b"RIFF".to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

/// What reading a picture's frames gave: the frames handed over, and the
/// result. `keep` is what the reader says it keeps of each.
pub fn read_frames(
    source: &dyn ImageSource,
    target: (u32, u32),
    cancel: &Cancel,
    keep: u64,
) -> (Vec<AnimationFrame>, Option<Animation>) {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let into = Arc::clone(&frames);
    let animation = source.frames(
        target,
        cancel,
        Box::new(move |frame| {
            into.lock().unwrap().push(frame);
            ControlFlow::Continue(keep)
        }),
    );
    let frames = std::mem::take(&mut *frames.lock().unwrap());
    (frames, animation)
}
