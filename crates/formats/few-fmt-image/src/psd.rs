//! Photoshop files (PSD, and the large PSB): the merged picture, the last
//! section of the file, which Photoshop keeps when it saves with "maximize
//! compatibility". Layers are not composited: a file without a merged
//! picture says so.
//!
//! Supported: greyscale, indexed, RGB and CMYK at 8 and 16 bits (indexed at
//! 8), raw or run-length coded, with transparency when the file says its
//! merged picture has it. The picture is read a row at a time and kept as
//! one 8-bit plane per channel shown, so a file is never held whole.

use std::io::{BufReader, Read, Seek, SeekFrom};

use few_doc::ImageError;

use crate::bytes::{ByteReader, Bytes};
use crate::raster::{
    Decoded, Header, RGBA_BYTES, cut_short, damaged, over_limits, read_failed,
};
use crate::source::too_large;

const HEADER_BYTES: usize = 26;

/// The fields of the file header that decoding needs.
struct Fields {
    big: bool,
    channels: u16,
    width: u32,
    height: u32,
    depth: u16,
    mode: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Grey,
    Indexed,
    Rgb,
    Cmyk,
}

impl Mode {
    /// The colour channels of the mode.
    fn channels(self) -> usize {
        match self {
            Mode::Grey | Mode::Indexed => 1,
            Mode::Rgb => 3,
            Mode::Cmyk => 4,
        }
    }
}

fn parse(bytes: &[u8]) -> Result<Fields, ImageError> {
    let b = bytes
        .get(..HEADER_BYTES)
        .filter(|b| b.starts_with(b"8BPS"))
        .ok_or_else(|| ImageError("not a PSD file".to_owned()))?;
    let big = match u16::from_be_bytes([b[4], b[5]]) {
        1 => false,
        2 => true,
        _ => return Err(ImageError("not a PSD file".to_owned())),
    };
    let be16 = |at: usize| u16::from_be_bytes([b[at], b[at + 1]]);
    let be32 = |at: usize| {
        u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
    };
    let fields = Fields {
        big,
        channels: be16(12),
        height: be32(14),
        width: be32(18),
        depth: be16(22),
        mode: be16(24),
    };
    if fields.width == 0 || fields.height == 0 {
        return Err(ImageError("the image is empty".to_owned()));
    }
    if !(1..=56).contains(&fields.channels) {
        return Err(ImageError("the file is damaged".to_owned()));
    }
    Ok(fields)
}

/// The size from the start of the file.
pub(crate) fn header(head: &[u8]) -> Result<Header, ImageError> {
    let f = parse(head)?;
    Ok(Header {
        width: f.width,
        height: f.height,
        bytes_per_pixel: bytes_per_pixel(&f),
    })
}

/// What decoding takes for each pixel: the RGBA pixel, a plane for each
/// colour channel and one more for transparency, whether the file has one
/// or not. The header and the decoder both use it.
fn bytes_per_pixel(f: &Fields) -> u64 {
    RGBA_BYTES + mode_of(f).map_or(1, Mode::channels) as u64 + 1
}

/// The most of the image resources that is read, to find the version info.
const RESOURCES_PARSED: u64 = 16 * 1024 * 1024;

/// What the image resources say about the merged picture: whether it is a
/// real one. Photoshop saved without "maximize compatibility" leaves a white
/// one and says so in its version info (resource 1057: a version, then a
/// byte that is 1 when the merged data is real). None when there is no such
/// resource.
fn has_real_merged(mut resources: &[u8]) -> Option<bool> {
    // Each resource is "8BIM", an id, a name (a length byte and its text,
    // padded to an even size), a size and its data, padded to an even size.
    while resources.len() >= 12 && resources.starts_with(b"8BIM") {
        let id = u16::from_be_bytes([resources[4], resources[5]]);
        let name = (1 + usize::from(resources[6])).next_multiple_of(2);
        let size_at = 6 + name;
        let size = u32::from_be_bytes(
            resources.get(size_at..size_at + 4)?.try_into().ok()?,
        );
        let data_at = size_at + 4;
        let data =
            resources.get(data_at..data_at.checked_add(size as usize)?)?;
        if id == 1057 {
            return data.get(4).map(|&real| real != 0);
        }
        resources = resources
            .get(data_at + (size as usize).next_multiple_of(2)..)
            .unwrap_or(&[]);
    }
    None
}

/// The keys of the additional layer information whose lengths are 8 bytes in
/// a PSB.
const WIDE_KEYS: [&[u8; 4]; 13] = [
    b"LMsk", b"Lr16", b"Lr32", b"Layr", b"Mt16", b"Mt32", b"Mtrn", b"Alph",
    b"FMsk", b"lnk2", b"FEid", b"FXid", b"PxSD",
];

fn mode_of(f: &Fields) -> Result<Mode, ImageError> {
    let unsupported =
        || ImageError("PSD pictures of this kind can't be shown".to_owned());
    match (f.mode, f.depth) {
        (1, 8 | 16) => Ok(Mode::Grey),
        (2, 8) => Ok(Mode::Indexed),
        (3, 8 | 16) => Ok(Mode::Rgb),
        (4, 8 | 16) => Ok(Mode::Cmyk),
        _ => Err(unsupported()),
    }
}

/// What the rest of the reading needs: the stream and the file's length.
struct Stream {
    r: BufReader<ByteReader>,
    len: u64,
}

impl Stream {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], ImageError> {
        let mut b = [0; N];
        self.r.read_exact(&mut b).map_err(|e| read_failed(&e))?;
        Ok(b)
    }

    fn position(&mut self) -> Result<u64, ImageError> {
        self.r.stream_position().map_err(|e| read_failed(&e))
    }

    /// The length of a section, which must lie within the file; the stream
    /// is then at its start.
    fn section(&mut self, wide: bool) -> Result<u64, ImageError> {
        let n = if wide {
            u64::from_be_bytes(self.bytes()?)
        } else {
            u64::from(u32::from_be_bytes(self.bytes()?))
        };
        let start = self.position()?;
        match start.checked_add(n) {
            Some(end) if end <= self.len => Ok(n),
            _ => Err(cut_short()),
        }
    }

    /// Whether the layer and mask section (of `length` bytes, starting here)
    /// says the merged picture's first extra channel is transparency: it
    /// does when the layer count is negative. Photoshop keeps the layers of a
    /// 16 or 32-bit file under the `Lr16` or `Lr32` key of the additional
    /// layer information, after the layer info (which it leaves empty) and
    /// the global layer mask info.
    fn merged_has_alpha(
        &mut self,
        big: bool,
        length: u64,
    ) -> Result<bool, ImageError> {
        let start = self.position()?;
        let end = start + length;
        let size_bytes: u64 = if big { 8 } else { 4 };
        if length < size_bytes {
            return Ok(false);
        }
        let info = self.section(big)?;
        let info_end = start + size_bytes + info;
        if info_end > end {
            return Ok(false);
        }
        if info >= 2 {
            let count = i16::from_be_bytes(self.bytes()?);
            if count != 0 {
                return Ok(count < 0);
            }
        }
        // The global layer mask info, then blocks of "8BIM" or "8B64", a
        // key, a length and data padded to a multiple of 4.
        self.skip_to(info_end)?;
        if info_end + 4 > end {
            return Ok(false);
        }
        let mask = u64::from(u32::from_be_bytes(self.bytes()?));
        let mut at = info_end + 4 + mask;
        for _ in 0..4096 {
            // A block starts with its signature and key (8 bytes), then a
            // length of 4 bytes, or 8 for the wide keys of a PSB.
            if end.saturating_sub(at) < 12 {
                break;
            }
            self.skip_to(at)?;
            let signature: [u8; 4] = self.bytes()?;
            let key: [u8; 4] = self.bytes()?;
            if signature != *b"8BIM" && signature != *b"8B64" {
                break;
            }
            let wide = big && WIDE_KEYS.contains(&&key);
            let header = if wide { 16 } else { 12 };
            if end - at < header {
                break;
            }
            let n = if wide {
                u64::from_be_bytes(self.bytes()?)
            } else {
                u64::from(u32::from_be_bytes(self.bytes()?))
            };
            let data = at + header;
            if matches!(&key, b"Lr16" | b"Lr32") {
                return Ok(n >= 2
                    && end - data >= 2
                    && i16::from_be_bytes(self.bytes()?) < 0);
            }
            // The next block, which must lie further on and within the
            // section.
            match n
                .checked_next_multiple_of(4)
                .and_then(|padded| data.checked_add(padded))
            {
                Some(next) if next > at && next <= end => at = next,
                _ => break,
            }
        }
        Ok(false)
    }

    fn skip_to(&mut self, at: u64) -> Result<(), ImageError> {
        self.r
            .seek(SeekFrom::Start(at))
            .map(drop)
            .map_err(|e| read_failed(&e))
    }
}

/// Reads the merged picture of the file in `bytes`.
pub(crate) fn decode(bytes: &Bytes) -> Result<Decoded, ImageError> {
    let file = bytes.open().map_err(|e| read_failed(&e))?;
    let len = file.len().map_err(|e| read_failed(&e))?;
    let mut s = Stream {
        r: BufReader::new(file),
        len,
    };
    let f = parse(&s.bytes::<HEADER_BYTES>()?)?;
    let mode = mode_of(&f)?;
    let wanted = mode.channels();
    if usize::from(f.channels) < wanted {
        return Err(damaged());
    }
    let (w, h) = (f.width as usize, f.height as usize);
    if over_limits(f.width, f.height, bytes_per_pixel(&f)) {
        return Err(too_large());
    }

    // The colour table, then the image resources, which hold nothing shown.
    let table_len = s.section(false)?;
    let mut table = [0u8; 768];
    if mode == Mode::Indexed {
        if table_len != 768 {
            return Err(damaged());
        }
        s.r.read_exact(&mut table).map_err(|e| read_failed(&e))?;
    } else {
        let at = s.position()? + table_len;
        s.skip_to(at)?;
    }
    let resources = s.section(false)?;
    let at = s.position()? + resources;
    let no_picture =
        || ImageError("the file has no merged picture".to_owned());
    if resources <= RESOURCES_PARSED {
        let mut bytes = vec![0; resources as usize];
        s.r.read_exact(&mut bytes).map_err(|e| read_failed(&e))?;
        if has_real_merged(&bytes) == Some(false) {
            return Err(no_picture());
        }
    }
    s.skip_to(at)?;

    // The layer and mask section.
    let layers = s.section(f.big)?;
    let end = s.position()? + layers;
    let transparency = s.merged_has_alpha(f.big, layers)?;
    s.skip_to(end)?;
    let has_alpha = transparency && usize::from(f.channels) > wanted;
    let planes = wanted + usize::from(has_alpha);

    // The image data: how it is coded, then the rows of every channel.
    let after = s.position()?;
    let remaining = s.len - after.min(s.len);
    if remaining <= 2 {
        return Err(no_picture());
    }
    let compression = u16::from_be_bytes(s.bytes()?);
    let data = remaining - 2;
    let row_bytes = w * usize::from(f.depth / 8);
    let rows = planes * h;
    // What the file must hold at least, checked before the planes are
    // allocated, so a header claiming a big picture over a small file costs
    // nothing.
    let count_bytes: u64 = if f.big { 4 } else { 2 };
    // Run-length coded files give the length of every row of every channel,
    // shown or not, then the rows themselves.
    let all_rows = usize::from(f.channels) as u64 * h as u64;
    let least = match compression {
        0 => rows as u64 * row_bytes as u64,
        // Every row takes at least two bytes for each 128 it holds.
        1 => {
            all_rows * count_bytes
                + rows as u64 * 2 * row_bytes.div_ceil(128) as u64
        }
        _ => {
            return Err(ImageError(
                "PSD pictures stored with this compression can't be shown"
                    .to_owned(),
            ));
        }
    };
    if least > data {
        return Err(cut_short());
    }
    let mut samples = vec![0u8; planes * w * h];
    let mut row = vec![0u8; row_bytes];
    match compression {
        0 => {
            for out in samples.chunks_exact_mut(w) {
                s.r.read_exact(&mut row).map_err(|e| read_failed(&e))?;
                to_8_bit(&row, f.depth, out);
            }
        }
        _ => {
            let mut counts = Vec::with_capacity(rows);
            for i in 0..all_rows {
                let count = if f.big {
                    u32::from_be_bytes(s.bytes()?) as usize
                } else {
                    usize::from(u16::from_be_bytes(s.bytes()?))
                };
                if i < rows as u64 {
                    counts.push(count);
                }
            }
            let mut packed = Vec::new();
            for (out, &count) in samples.chunks_exact_mut(w).zip(&counts) {
                // No row packs to more than a byte of count for each two
                // bytes of it, and the length of the file bounds the rest.
                if count > 2 * row_bytes + 2 {
                    return Err(damaged());
                }
                packed.resize(count, 0);
                s.r.read_exact(&mut packed).map_err(|e| read_failed(&e))?;
                unpack(&packed, &mut row)?;
                to_8_bit(&row, f.depth, out);
            }
        }
    }

    let plane = |c: usize| &samples[c * w * h..(c + 1) * w * h];
    let mut pixels = vec![255u8; w * h * 4];
    for (i, px) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let rgb = match mode {
            Mode::Grey => [plane(0)[i]; 3],
            Mode::Indexed => {
                let n = usize::from(plane(0)[i]);
                [table[n], table[256 + n], table[512 + n]]
            }
            Mode::Rgb => [plane(0)[i], plane(1)[i], plane(2)[i]],
            // Photoshop stores 255 for no ink.
            Mode::Cmyk => {
                let k = u32::from(plane(3)[i]);
                [0, 1, 2]
                    .map(|c| ((u32::from(plane(c)[i]) * k + 127) / 255) as u8)
            }
        };
        px[..3].copy_from_slice(&rgb);
        if has_alpha {
            px[3] = plane(wanted)[i];
        }
    }
    Ok(Decoded {
        width: f.width,
        height: f.height,
        pixels,
    })
}

/// A row of samples as 8 bits each: 16 bits (big endian) are scaled, so
/// 0xFFFF is 255.
fn to_8_bit(row: &[u8], depth: u16, out: &mut [u8]) {
    if depth == 8 {
        out.copy_from_slice(row);
    } else {
        for (o, pair) in out.iter_mut().zip(row.as_chunks::<2>().0) {
            let v = u32::from(u16::from_be_bytes(*pair));
            *o = ((v * 255 + 32767) / 65535) as u8;
        }
    }
}

/// PackBits: a count byte `n` is followed by `n + 1` literal bytes (0 to
/// 127), or by one byte to repeat `1 - n` times (-127 to -1); -128 does
/// nothing. The row is filled exactly, or the file is damaged.
fn unpack(packed: &[u8], row: &mut [u8]) -> Result<(), ImageError> {
    let (mut i, mut o) = (0, 0);
    while o < row.len() {
        let n = *packed.get(i).ok_or_else(damaged)? as i8;
        i += 1;
        match n {
            0..=127 => {
                let count = n as usize + 1;
                let literal = packed.get(i..i + count).ok_or_else(damaged)?;
                row.get_mut(o..o + count)
                    .ok_or_else(damaged)?
                    .copy_from_slice(literal);
                i += count;
                o += count;
            }
            -127..=-1 => {
                let count = (1 - isize::from(n)) as usize;
                let value = *packed.get(i).ok_or_else(damaged)?;
                row.get_mut(o..o + count).ok_or_else(damaged)?.fill(value);
                i += 1;
                o += count;
            }
            -128 => {}
        }
    }
    Ok(())
}
