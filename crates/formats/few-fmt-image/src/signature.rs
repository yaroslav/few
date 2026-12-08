//! What each image file starts with.
//!
//! One table, one row per signature, so a new format is one more row.

use crate::{heic, jpeg2000, jxl, raw};

/// One way a file can start: every `(offset, bytes)` pair must be found in
/// the head, and `also` (when there is one) must agree. `also` weeds out
/// ordinary text that happens to start with a short signature.
struct Signature {
    at: &'static [(usize, &'static [u8])],
    also: Option<fn(&[u8]) -> bool>,
}

const fn bytes(at: &'static [(usize, &'static [u8])]) -> Signature {
    Signature { at, also: None }
}

const PNG: Signature = bytes(&[(0, b"\x89PNG\r\n\x1a\n")]);
const JPEG: Signature = bytes(&[(0, b"\xFF\xD8\xFF")]);
const GIF87: Signature = Signature {
    at: &[(0, b"GIF87a")],
    also: Some(has_gif_size),
};
const GIF89: Signature = Signature {
    at: &[(0, b"GIF89a")],
    also: Some(has_gif_size),
};
const WEBP: Signature = bytes(&[(0, b"RIFF"), (8, b"WEBP")]);
const BMP: Signature = Signature {
    at: &[(0, b"BM")],
    also: Some(is_bmp_header),
};

/// The formats whose size their header tells within a file's first few KiB,
/// which the image crate reads without decoding a pixel.
const TOLD_BY_HEADER: &[Signature] = &[PNG, JPEG, GIF87, GIF89, WEBP, BMP];

const SIGNATURES: &[Signature] = &[
    PNG,
    JPEG,
    // JPEG XL: a bare codestream, its image header in full...
    Signature {
        at: &[(0, jxl::CODESTREAM_SIGNATURE)],
        also: Some(jxl::header_parses),
    },
    // ... or in its container, the file type box naming JPEG XL.
    Signature {
        at: &[(0, jxl::CONTAINER_SIGNATURE)],
        also: Some(is_jxl_file_type),
    },
    // JPEG 2000: a JP2 file (or a JPX or JPM one), by its file type box...
    Signature {
        at: &[(0, jpeg2000::JP2_SIGNATURE)],
        also: Some(is_jp2_family),
    },
    // ... or a bare codestream: SOC, then a SIZ segment as long as its
    // components need.
    Signature {
        at: &[(0, jpeg2000::CODESTREAM_START)],
        also: Some(is_siz),
    },
    // GIF, both versions.
    GIF87,
    GIF89,
    // WebP: a RIFF container of the WebP kind.
    WEBP,
    BMP,
    // ICO.
    Signature {
        at: &[(0, b"\0\0\x01\0")],
        also: Some(has_icons),
    },
    // TIFF, little and big endian. Most camera RAW files are TIFF files.
    bytes(&[(0, b"II*\0")]),
    bytes(&[(0, b"MM\0*")]),
    // The camera RAW files with headers of their own: Fuji's RAF, and
    // Panasonic's RW2 and Olympus's ORF, which are TIFF structures with
    // magic numbers of their own.
    Signature {
        at: &[],
        also: Some(raw::has_own_signature),
    },
    // QOI.
    Signature {
        at: &[(0, b"qoif")],
        also: Some(is_qoi_header),
    },
    // OpenEXR.
    bytes(&[(0, b"\x76\x2f\x31\x01")]),
    // Radiance HDR, with either of its two program names.
    Signature {
        at: &[(0, b"#?RADIANCE")],
        also: Some(is_radiance_header),
    },
    Signature {
        at: &[(0, b"#?RGBE")],
        also: Some(is_radiance_header),
    },
    // PNM: PBM, PGM and PPM (plain or raw), and PAM.
    Signature {
        at: &[(0, b"P")],
        also: Some(is_pnm_header),
    },
    // DDS.
    Signature {
        at: &[(0, b"DDS ")],
        also: Some(is_dds_header),
    },
    // farbfeld.
    Signature {
        at: &[(0, b"farbfeld")],
        also: Some(has_farbfeld_size),
    },
    // AVIF: a file type box naming it among its brands.
    Signature {
        at: &[(4, b"ftyp")],
        also: Some(is_avif),
    },
    // HEIC: a file type box naming HEVC or HEIF, and an HEVC picture.
    Signature {
        at: &[(4, b"ftyp")],
        also: Some(heic::is_heic),
    },
    // PSD and PSB.
    Signature {
        at: &[(0, b"8BPS")],
        also: Some(is_psd),
    },
    // PCX: a one-byte signature, so the whole header must make sense.
    Signature {
        at: &[(0, b"\x0A")],
        also: Some(is_pcx_header),
    },
    // XPM: its first line, after any white space.
    Signature {
        at: &[],
        also: Some(is_xpm),
    },
];

/// Whether `head` starts like one of the image formats recognised by their
/// first bytes.
pub(crate) fn is_known(head: &[u8]) -> bool {
    SIGNATURES.iter().any(|s| s.starts(head))
}

/// Whether `head` starts like a picture of a format whose header tells its
/// size within the file's first bytes: JPEG, PNG, GIF, WebP or BMP.
pub(crate) fn is_told_by_header(head: &[u8]) -> bool {
    TOLD_BY_HEADER.iter().any(|s| s.starts(head))
}

impl Signature {
    /// Whether `head` starts this way.
    fn starts(&self, head: &[u8]) -> bool {
        self.at.iter().all(|(offset, bytes)| {
            head.get(*offset..*offset + bytes.len()) == Some(*bytes)
        }) && self.also.is_none_or(|check| check(head))
    }
}

/// Whether more bytes after `head` could make it start like one of the
/// formats recognised by their first bytes: it holds some of a signature's
/// bytes, each as it should be, and not yet all of them (a PNG's first three
/// bytes, a WebP's `RIFF`); or all of them and nothing more, where the
/// header after them decides (a JPEG 2000 codestream's first four bytes).
/// A one-byte signature alone (PNM's `P`, PCX's new line) starts too much
/// text to count.
pub(crate) fn may_grow_into_one(head: &[u8]) -> bool {
    SIGNATURES.iter().any(|s| {
        // How many of a pair's bytes the head holds.
        let held = |&(offset, bytes): &(usize, &[u8])| {
            head.len().saturating_sub(offset).min(bytes.len())
        };
        let agrees = s.at.iter().all(|pair| {
            let n = held(pair);
            n == 0 || head[pair.0..pair.0 + n] == pair.1[..n]
        });
        let begun = s.at.iter().any(|pair| held(pair) > 0);
        let end =
            s.at.iter()
                .map(|(offset, bytes)| offset + bytes.len())
                .max();
        let unfinished = s.at.iter().any(|pair| held(pair) < pair.1.len())
            || (s.also.is_some()
                && end == Some(head.len())
                && head.len() > 1);
        agrees && begun && unfinished
    })
}

/// "BM", two reserved words, then the size of the info header that follows,
/// one of the sizes Windows and OS/2 have used.
fn is_bmp_header(head: &[u8]) -> bool {
    let Some(header) = head.get(..18) else {
        return false;
    };
    let info_size =
        u32::from_le_bytes([header[14], header[15], header[16], header[17]]);
    header[6..10] == [0; 4]
        && matches!(info_size, 12 | 40 | 52 | 56 | 64 | 108 | 124)
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The box after a JPEG XL container's signature: a file type box whose
/// brand is `jxl `.
fn is_jxl_file_type(head: &[u8]) -> bool {
    head.get(16..24) == Some(b"ftypjxl ")
}

/// The box after a JP2 signature box: a file type box naming JP2, JPX or
/// JPM as its brand or among the compatible ones (Motion JPEG 2000 names
/// none of them).
fn is_jp2_family(head: &[u8]) -> bool {
    let Some(size) = be_u32(head, 12) else {
        return false;
    };
    if head.get(16..20) != Some(b"ftyp") || size < 20 {
        return false;
    }
    let end = usize::try_from(size)
        .map_or(head.len(), |size| size.saturating_add(12).min(head.len()));
    let Some(content) = head.get(20..end) else {
        return false;
    };
    let ours = |brand: &[u8; 4]| matches!(brand, b"jp2 " | b"jpx " | b"jpm ");
    content.first_chunk().is_some_and(ours)
        || content.get(8..).is_some_and(|compatible| {
            compatible.as_chunks().0.iter().any(ours)
        })
}

/// A codestream's SIZ segment, after the codestream's first four bytes: its
/// length, which counts 38 bytes and 3 for each component, then the
/// capabilities and eight sizes and offsets, then at least one component.
fn is_siz(head: &[u8]) -> bool {
    let length = head.get(4..6).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let components =
        head.get(40..42).map(|b| u16::from_be_bytes([b[0], b[1]]));
    match (length, components) {
        (Some(length), Some(components)) => {
            components > 0
                && u32::from(length) == 38 + 3 * u32::from(components)
        }
        _ => false,
    }
}

/// A GIF's screen is at least one pixel in each direction, and what follows
/// its colour table (when the head reaches that far) is a block, an image or
/// the end.
fn has_gif_size(start: &[u8]) -> bool {
    let Some(screen) = start.get(6..13) else {
        return false;
    };
    if screen[..2] == [0, 0] || screen[2..4] == [0, 0] {
        return false;
    }
    let table = if screen[4] & 0x80 != 0 {
        3 << ((screen[4] & 7) + 1)
    } else {
        0
    };
    start
        .get(13 + table)
        .is_none_or(|next| matches!(next, 0x21 | 0x2C | 0x3B))
}

/// A QOI header: a size, then 3 or 4 channels.
fn is_qoi_header(start: &[u8]) -> bool {
    be_u32(start, 4).is_some_and(|w| w > 0)
        && be_u32(start, 8).is_some_and(|h| h > 0)
        && matches!(start.get(12), Some(3 | 4))
}

/// A farbfeld picture is at least one pixel in each direction, and no side
/// is beyond what any picture has (16 million pixels; text, read as numbers,
/// is far above).
fn has_farbfeld_size(start: &[u8]) -> bool {
    let side =
        |at| be_u32(start, at).is_some_and(|n| (1..1 << 24).contains(&n));
    side(8) && side(12)
}

/// A DDS header says it is 124 bytes, and its pixel format 32.
fn is_dds_header(start: &[u8]) -> bool {
    le_u32(start, 4) == Some(124) && le_u32(start, 76) == Some(32)
}

/// A Radiance picture: the program line, header lines, an empty line, then
/// the resolution line ("-Y 480 +X 640" and the like).
fn is_radiance_header(start: &[u8]) -> bool {
    start
        .windows(2)
        .position(|w| w == b"\n\n")
        .is_some_and(|end| {
            matches!(start.get(end + 2..end + 5), Some(b"-Y " | b"+Y "))
        })
}

/// Whether `head` starts with a file type box that names AVIF, a still
/// picture (`avif`) or a sequence of them (`avis`), as its major brand or
/// among the compatible brands after its minor version. HEIC files and MP4
/// videos have file type boxes too, with other brands.
pub(crate) fn is_avif(head: &[u8]) -> bool {
    names_brand(head, |brand| brand == b"avif" || brand == b"avis")
}

/// Whether `head` starts with a file type box that names a brand `ours`
/// says yes to, as its major brand or among the compatible brands after
/// its minor version.
pub(crate) fn names_brand(
    head: &[u8],
    ours: impl Fn(&[u8; 4]) -> bool,
) -> bool {
    // A size of 1 says a 64-bit size follows the type.
    let (size, header): (u64, usize) = match be_u32(head, 0) {
        Some(1) => match be_u32(head, 8).zip(be_u32(head, 12)) {
            Some((high, low)) => {
                ((u64::from(high) << 32) | u64::from(low), 16)
            }
            None => return false,
        },
        Some(size) => (u64::from(size), 8),
        None => return false,
    };
    // The major brand and the minor version at least.
    if head.get(4..8) != Some(b"ftyp") || size < header as u64 + 8 {
        return false;
    }
    let end =
        usize::try_from(size).map_or(head.len(), |size| size.min(head.len()));
    let Some(content) = head.get(header..end) else {
        return false;
    };
    content.first_chunk().is_some_and(&ours)
        || content.get(8..).is_some_and(|compatible| {
            compatible.as_chunks().0.iter().any(ours)
        })
}

/// An icon file holds at least one icon.
fn has_icons(head: &[u8]) -> bool {
    head.get(4..6).is_some_and(|count| count != [0, 0])
}

/// "P1" to "P6" followed by the width (after any white space and comments),
/// or "P7" and a new line (a PAM file).
fn is_pnm_header(head: &[u8]) -> bool {
    match head {
        [b'P', b'7', b'\n', ..] => true,
        [b'P', b'1'..=b'6', white, rest @ ..]
            if white.is_ascii_whitespace() =>
        {
            let mut rest = rest;
            loop {
                match rest {
                    [b'#', tail @ ..] => {
                        let end = tail
                            .iter()
                            .position(|&b| b == b'\n')
                            .map_or(tail.len(), |n| n + 1);
                        rest = &tail[end..];
                    }
                    [b, tail @ ..] if b.is_ascii_whitespace() => rest = tail,
                    [b, ..] => return b.is_ascii_digit(),
                    [] => return false,
                }
            }
        }
        _ => false,
    }
}

/// Whether `head` could start a TGA file: a TGA has no signature, so this
/// checks that its 18-byte header makes sense.
pub(crate) fn is_tga_header(head: &[u8]) -> bool {
    let Some(header) = head.get(..18) else {
        return false;
    };
    let color_map_type = header[1];
    let image_type = header[2];
    let width = u16::from_le_bytes([header[12], header[13]]);
    let height = u16::from_le_bytes([header[14], header[15]]);
    let depth = header[16];
    color_map_type <= 1
        && matches!(image_type, 1 | 2 | 3 | 9 | 10 | 11)
        && width > 0
        && height > 0
        && matches!(depth, 8 | 15 | 16 | 24 | 32)
}

/// "8BPS" and a version: 1 for PSD, 2 for the large PSB.
pub(crate) fn is_psd(head: &[u8]) -> bool {
    head.starts_with(b"8BPS") && matches!(head.get(4..6), Some([0, 1 | 2]))
}

/// What a PCX header says about the picture.
pub(crate) struct PcxHeader {
    pub(crate) bits: u8,
    pub(crate) planes: u8,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) bytes_per_line: u32,
}

/// A PCX header that passes the first checks: the signature byte, a
/// version, run-length or no encoding, a sample size and a window of at
/// least one pixel.
pub(crate) fn pcx_header(head: &[u8]) -> Option<PcxHeader> {
    let header = head.get(..128)?;
    let word = |at: usize| {
        u32::from(u16::from_le_bytes([header[at], header[at + 1]]))
    };
    let (xmin, ymin, xmax, ymax) = (word(4), word(6), word(8), word(10));
    let valid = header[0] == 0x0A
        && matches!(header[1], 0 | 2..=5)
        && matches!(header[2], 0 | 1)
        && matches!(header[3], 1 | 2 | 4 | 8)
        && xmax >= xmin
        && ymax >= ymin;
    valid.then(|| PcxHeader {
        bits: header[3],
        planes: header[65],
        width: xmax - xmin + 1,
        height: ymax - ymin + 1,
        bytes_per_line: word(66),
    })
}

/// A PCX header that passes every check: a count of planes and a sample
/// size that make a picture, and lines long enough for the window.
pub(crate) fn is_pcx_header(head: &[u8]) -> bool {
    let Some(h) = pcx_header(head) else {
        return false;
    };
    makes_a_picture(h.bits, h.planes)
        && h.bytes_per_line >= (h.width * u32::from(h.bits)).div_ceil(8)
}

/// Whether `planes` planes of `bits` bits a pixel are a kind of PCX picture:
/// up to 8 bits a pixel in all (a colour from a table), or 8 bits in three
/// planes (colours) or four (with transparency).
pub(crate) fn makes_a_picture(bits: u8, planes: u8) -> bool {
    match (bits, planes) {
        (8, 3 | 4) => true,
        (bits, planes @ 1..=4) => u32::from(bits) * u32::from(planes) <= 8,
        _ => false,
    }
}

/// The text after white space and comments (`/* ... */`).
fn after_comments(mut text: &[u8]) -> &[u8] {
    loop {
        text = text.trim_ascii_start();
        match text.strip_prefix(b"/*") {
            Some(rest) => match rest.windows(2).position(|w| w == b"*/") {
                Some(end) => text = &rest[end + 2..],
                None => return &[],
            },
            None => return text,
        }
    }
}

/// An XPM file's first line: the comment `/* XPM */` (XPM 3) or `! XPM2`,
/// after any white space.
pub(crate) fn is_xpm(head: &[u8]) -> bool {
    let text = head.trim_ascii_start();
    text.starts_with(b"/* XPM */") || text.starts_with(b"! XPM2")
}

/// The width and height an XBM file's first two definitions give
/// (`#define NAME_width 16`, in either order).
pub(crate) fn xbm_size(head: &[u8]) -> Option<(u32, u32)> {
    let mut text = after_comments(head);
    let (mut width, mut height) = (None, None);
    for _ in 0..2 {
        let rest = text.strip_prefix(b"#define")?;
        let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        let (line, after) = rest.split_at(end);
        let mut words = line
            .split(u8::is_ascii_whitespace)
            .filter(|w| !w.is_empty());
        let (name, value) = (words.next()?, words.next()?);
        let value: u32 = std::str::from_utf8(value).ok()?.parse().ok()?;
        if name.ends_with(b"_width") {
            width = Some(value);
        } else if name.ends_with(b"_height") {
            height = Some(value);
        } else {
            return None;
        }
        text = after_comments(after);
    }
    Some((width?, height?))
}
