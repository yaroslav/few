//! PCX files: run-length coded scanlines of one to four planes, at 1, 2, 4
//! or 8 bits a sample.
//!
//! A pixel is a colour from a table when its samples add up to 8 bits or
//! fewer (the 16 colours of the header, or the 256 at the end of the file,
//! greys when the file has none), or else a red, green and blue plane (and
//! one of transparency, with four).

use std::io::{BufReader, Read, Seek, SeekFrom};

use few_doc::ImageError;

use crate::bytes::{ByteReader, Bytes};
use crate::raster::{
    Decoded, Header, RGBA_BYTES, cut_short, damaged, over_limits, read_failed,
};
use crate::signature::{self, PcxHeader};
use crate::source::too_large;

const HEADER_BYTES: usize = 128;
/// The marker and the 256 colours that end a file with a table.
const TABLE_BYTES: u64 = 1 + 768;

fn parse(head: &[u8]) -> Result<PcxHeader, ImageError> {
    signature::pcx_header(head)
        .ok_or_else(|| ImageError("not a PCX file".to_owned()))
}

/// The size from the start of the file.
pub(crate) fn header(head: &[u8]) -> Result<Header, ImageError> {
    let h = parse(head)?;
    Ok(Header {
        width: h.width,
        height: h.height,
        bytes_per_pixel: RGBA_BYTES,
    })
}

/// The bytes of a run-length coded stream, a byte at a time: a byte of
/// 0xC0 or more is a count (its low 6 bits) of the byte after it.
struct Runs {
    r: BufReader<ByteReader>,
    coded: bool,
    left: u8,
    value: u8,
}

impl Runs {
    fn byte(&mut self) -> Result<u8, ImageError> {
        let mut b = [0];
        self.r.read_exact(&mut b).map_err(|e| read_failed(&e))?;
        Ok(b[0])
    }

    fn fill(&mut self, out: &mut [u8]) -> Result<(), ImageError> {
        for o in out {
            while self.left == 0 {
                let b = self.byte()?;
                if self.coded && b >= 0xC0 {
                    self.left = b & 0x3F;
                    self.value = self.byte()?;
                } else {
                    self.left = 1;
                    self.value = b;
                }
            }
            self.left -= 1;
            *o = self.value;
        }
        Ok(())
    }
}

/// The 256 colours at the end of the file (after a marker byte), or else
/// greys.
fn table_palette(
    file: &mut ByteReader,
    len: u64,
) -> Result<[[u8; 3]; 256], ImageError> {
    let mut palette = [[0u8; 3]; 256];
    let mut table = Vec::new();
    if let Some(at) = len
        .checked_sub(TABLE_BYTES)
        .filter(|&at| at >= HEADER_BYTES as u64)
    {
        file.seek(SeekFrom::Start(at))
            .map_err(|e| read_failed(&e))?;
        file.by_ref()
            .take(TABLE_BYTES)
            .read_to_end(&mut table)
            .map_err(|e| read_failed(&e))?;
    }
    if table.first() == Some(&0x0C) && table.len() as u64 == TABLE_BYTES {
        for (entry, rgb) in
            palette.iter_mut().zip(table[1..].as_chunks::<3>().0)
        {
            *entry = *rgb;
        }
    } else {
        for (i, entry) in palette.iter_mut().enumerate() {
            *entry = [i as u8; 3];
        }
    }
    Ok(palette)
}

/// The 16 colours of the header. A black and white picture whose header says
/// nothing about its two colours (the same one twice, or version 3, which has
/// no palette information) has black for 0 and white for 1.
fn header_palette(
    head: &[u8; HEADER_BYTES],
    total_bits: usize,
) -> [[u8; 3]; 256] {
    let mut palette = [[0u8; 3]; 256];
    for (entry, rgb) in
        palette.iter_mut().zip(head[16..64].as_chunks::<3>().0)
    {
        *entry = *rgb;
    }
    if total_bits == 1 && (head[1] == 3 || palette[0] == palette[1]) {
        palette[0] = [0; 3];
        palette[1] = [255; 3];
    }
    palette
}

/// Reads the picture of the file in `bytes`.
pub(crate) fn decode(bytes: &Bytes) -> Result<Decoded, ImageError> {
    let mut file = bytes.open().map_err(|e| read_failed(&e))?;
    let len = file.len().map_err(|e| read_failed(&e))?;
    let mut head = [0; HEADER_BYTES];
    file.read_exact(&mut head).map_err(|e| read_failed(&e))?;
    let h = parse(&head)?;
    if !signature::makes_a_picture(h.bits, h.planes) {
        return Err(ImageError(
            "PCX pictures of this kind can't be shown".to_owned(),
        ));
    }
    let (bits, planes) = (usize::from(h.bits), usize::from(h.planes));
    let (w, rows, bpl) = (
        h.width as usize,
        h.height as usize,
        h.bytes_per_line as usize,
    );
    if (w * bits).div_ceil(8) > bpl {
        return Err(damaged());
    }
    if over_limits(h.width, h.height, RGBA_BYTES) {
        return Err(too_large());
    }
    let coded = head[2] == 1;
    // The least the picture takes, which the file must hold before the
    // picture is allocated: a run of 63 takes two bytes. Runs may cross
    // scanlines, so the whole picture is counted, not each line.
    let line_len = planes * bpl;
    let all = rows as u64 * line_len as u64;
    let least = if coded { 2 * all.div_ceil(63) } else { all };
    if least > len - HEADER_BYTES as u64 {
        return Err(cut_short());
    }

    let total_bits = bits * planes;
    let true_colour = bits == 8 && planes >= 3;
    let palette = if total_bits > 4 && !true_colour {
        table_palette(&mut file, len)?
    } else {
        header_palette(&head, total_bits)
    };

    file.seek(SeekFrom::Start(HEADER_BYTES as u64))
        .map_err(|e| read_failed(&e))?;
    let mut runs = Runs {
        r: BufReader::new(file),
        coded,
        left: 0,
        value: 0,
    };
    let mut line = vec![0u8; line_len];
    let mut pixels = vec![255u8; w * rows * 4];
    for out in pixels.chunks_exact_mut(w * 4) {
        runs.fill(&mut line)?;
        for (x, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if true_colour {
                for (c, v) in px.iter_mut().take(planes).enumerate() {
                    *v = line[c * bpl + x];
                }
            } else {
                let mask = (1usize << bits) - 1;
                let at = x * bits;
                let shift = 8 - bits - at % 8;
                let mut index = 0;
                for p in 0..planes {
                    let sample =
                        usize::from(line[p * bpl + at / 8] >> shift) & mask;
                    index |= sample << (p * bits);
                }
                px[..3].copy_from_slice(&palette[index]);
            }
        }
    }
    Ok(Decoded {
        width: h.width,
        height: h.height,
        pixels,
    })
}
