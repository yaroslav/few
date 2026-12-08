//! What a JPEG's headers say before its picture: its size, its own Exif
//! orientation, and whether the decoder can draw it at all. A RAW file
//! keeps more than previews in JPEG's wrapping (sensor data as lossless
//! JPEG, 12-bit pictures), so each is looked at before one is chosen.

use image::metadata::Orientation;

use super::{Span, Within};

/// Where a JPEG's headers are read from: a file, or bytes in memory.
pub(super) trait Reads {
    /// `buf` filled from `at`, when all of it is there.
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Option<()>;

    /// The `N` bytes at `at`, when they are there.
    fn array<const N: usize>(&mut self, at: u64) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        self.read(at, &mut bytes)?;
        Some(bytes)
    }
}

impl Reads for Within<'_> {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Option<()> {
        Within::read(self, at, buf)
    }
}

/// Bytes in memory, read at offsets.
struct Slice<'a>(&'a [u8]);

impl Reads for Slice<'_> {
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Option<()> {
        let at = usize::try_from(at).ok()?;
        buf.copy_from_slice(self.0.get(at..at.checked_add(buf.len())?)?);
        Some(())
    }
}

/// A JPEG's frame as its header says it, read before the picture is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JpegFrame {
    /// Its width in pixels.
    pub width: u32,
    /// Its height in pixels.
    pub height: u32,
    /// How many components each pixel has: 1 (grey), 3 (colour) or 4.
    pub components: u8,
}

/// The frame of the JPEG `bytes` hold, when it is a picture a decoder draws:
/// baseline, extended or progressive, with Huffman coding, 8 bits a sample,
/// one, three or four components, and a size in its header. Read from at most
/// 128 markers' headers, never the picture: another format reads it to know
/// what decoding a JPEG it holds takes (a DjVu page's background).
#[must_use]
pub fn jpeg_frame(bytes: &[u8]) -> Option<JpegFrame> {
    let span = Span {
        start: 0,
        len: bytes.len() as u64,
    };
    let found = frame(&mut Slice(bytes), span)?;
    Some(JpegFrame {
        width: found.width,
        height: found.height,
        components: found.components,
    })
}

/// The most markers read before the frame header. A preview has a dozen.
const MAX_MARKERS: usize = 128;

/// A JPEG's frame, as stored.
pub(super) struct Frame {
    pub(super) width: u32,
    pub(super) height: u32,
    /// How many components each pixel has.
    pub(super) components: u8,
    /// How its Exif data says to turn it: the first Exif APP1 before the
    /// frame that gives an orientation (each is read until one does).
    pub(super) orientation: Option<Orientation>,
}

/// The frame of the JPEG at `span`, when it is a picture the decoder draws:
/// baseline, extended or progressive, with Huffman coding, 8 bits a sample,
/// one, three or four components, and a size in its header.
pub(super) fn frame(within: &mut impl Reads, span: Span) -> Option<Frame> {
    let end = span.start + span.len;
    if read::<2>(within, span.start, end)? != [0xFF, 0xD8] {
        return None;
    }
    let mut at = span.start + 2;
    let mut orientation = None;
    for _ in 0..MAX_MARKERS {
        let [mark, code] = read::<2>(within, at, end)?;
        if mark != 0xFF {
            return None;
        }
        if code == 0xFF {
            // Fill before a marker.
            at += 1;
            continue;
        }
        at += 2;
        match code {
            0xC0..=0xC2 => {
                let [l0, l1, bits, h0, h1, w0, w1, components] =
                    read::<8>(within, at, end)?;
                let length = u64::from(u16::from_be_bytes([l0, l1]));
                let height = u16::from_be_bytes([h0, h1]);
                let width = u16::from_be_bytes([w0, w1]);
                let drawn = bits == 8
                    && height > 0
                    && width > 0
                    && matches!(components, 1 | 3 | 4)
                    && length >= 8 + 3 * u64::from(components)
                    && at + length <= end;
                return drawn.then_some(Frame {
                    width: u32::from(width),
                    height: u32::from(height),
                    components,
                    orientation,
                });
            }
            // Markers without a segment.
            0x01 | 0xD0..=0xD7 => {}
            // Other frames (lossless, hierarchical, arithmetic coding), or a
            // start, an end or picture data before any frame.
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xD8..=0xDA => {
                return None;
            }
            _ => {
                let length = u16::from_be_bytes(read::<2>(within, at, end)?);
                let next = at + u64::from(length);
                if length < 2 || next > end {
                    return None;
                }
                if code == 0xE1 && orientation.is_none() {
                    orientation = exif_orientation(within, at + 2, next);
                }
                at = next;
            }
        }
    }
    None
}

/// The `N` bytes at `at`, when they come before `end`.
fn read<const N: usize>(
    within: &mut impl Reads,
    at: u64,
    end: u64,
) -> Option<[u8; N]> {
    if at.checked_add(N as u64)? > end {
        return None;
    }
    within.array(at)
}

/// The orientation an APP1 segment's content, from `at` to `end`, gives
/// when it is Exif data.
fn exif_orientation(
    within: &mut impl Reads,
    at: u64,
    end: u64,
) -> Option<Orientation> {
    if read::<6>(within, at, end)? != *b"Exif\0\0" {
        return None;
    }
    let mut tiff = vec![0; usize::try_from(end - at - 6).ok()?];
    within.read(at + 6, &mut tiff)?;
    Orientation::from_exif_chunk(&tiff)
}
