//! Camera RAW files made in the tests: TIFF structures (or Fuji's header)
//! around small JPEG previews, laid out as each kind of camera writes them,
//! with a stand-in for the sensor's data. No real camera's file is used.
#![allow(dead_code)]

use std::io::Cursor;

use image::{DynamicImage, ImageFormat as Codec, Rgb, RgbImage};

use super::fixture;

// TIFF field types.
pub const BYTE: u16 = 1;
pub const ASCII: u16 = 2;
pub const SHORT: u16 = 3;
pub const LONG: u16 = 4;
pub const UNDEFINED: u16 = 7;
pub const IFD: u16 = 13;

// TIFF, Exif and DNG tags.
pub const NEW_SUBFILE_TYPE: u16 = 0x00FE;
pub const WIDTH: u16 = 0x0100;
pub const HEIGHT: u16 = 0x0101;
pub const BITS_PER_SAMPLE: u16 = 0x0102;
pub const COMPRESSION: u16 = 0x0103;
pub const PHOTOMETRIC: u16 = 0x0106;
pub const MAKE: u16 = 0x010F;
pub const STRIP_OFFSETS: u16 = 0x0111;
pub const ORIENTATION: u16 = 0x0112;
pub const SAMPLES_PER_PIXEL: u16 = 0x0115;
pub const ROWS_PER_STRIP: u16 = 0x0116;
pub const STRIP_BYTE_COUNTS: u16 = 0x0117;
/// TIFF/EP's colour filter array: its size, then its colours.
pub const CFA_REPEAT_PATTERN_DIM: u16 = 0x828D;
pub const CFA_PATTERN: u16 = 0x828E;
pub const SUB_IFDS: u16 = 0x014A;
pub const JPEG_START: u16 = 0x0201;
pub const JPEG_LENGTH: u16 = 0x0202;
pub const EXIF_IFD: u16 = 0x8769;
pub const MAKER_NOTE: u16 = 0x927C;
pub const DNG_VERSION: u16 = 0xC612;
/// Panasonic's full-size JPEG, in the first directory of an RW2 file.
pub const PANASONIC_JPEG: u16 = 0x002E;
/// Olympus: the camera settings in the maker's note, and the preview in
/// them.
pub const OLYMPUS_SETTINGS: u16 = 0x2020;
pub const OLYMPUS_PREVIEW_VALID: u16 = 0x0100;
pub const OLYMPUS_PREVIEW_START: u16 = 0x0101;
pub const OLYMPUS_PREVIEW_LENGTH: u16 = 0x0102;

/// Photometric interpretation of a sensor's colour filter array.
pub const CFA: u16 = 32803;

/// One directory entry.
#[derive(Clone, Debug)]
pub struct Entry {
    pub tag: u16,
    pub kind: u16,
    pub count: u32,
    value: Value,
}

#[derive(Clone, Debug)]
enum Value {
    /// One number, written in the entry as its type says.
    Number(u32),
    /// Bytes in the entry itself (at most four).
    Inline(Vec<u8>),
    /// Where the value is, as an offset.
    At(u32),
}

pub fn short(tag: u16, value: u16) -> Entry {
    Entry {
        tag,
        kind: SHORT,
        count: 1,
        value: Value::Number(u32::from(value)),
    }
}

pub fn long(tag: u16, value: u32) -> Entry {
    Entry {
        tag,
        kind: LONG,
        count: 1,
        value: Value::Number(value),
    }
}

/// An entry of `count` values of type `kind` kept at `offset`.
pub fn at(tag: u16, kind: u16, count: u32, offset: u32) -> Entry {
    Entry {
        tag,
        kind,
        count,
        value: Value::At(offset),
    }
}

/// Up to four BYTE values, kept in the entry.
pub fn bytes(tag: u16, values: &[u8]) -> Entry {
    Entry {
        tag,
        kind: BYTE,
        count: values.len() as u32,
        value: Value::Inline(values.to_vec()),
    }
}

/// DNG version 1.4, which marks a DNG file.
pub fn dng_version() -> Entry {
    bytes(DNG_VERSION, &[1, 4, 0, 0])
}

/// A JPEG pointed to by the Exif thumbnail's two tags.
pub fn jpeg_at(start: u32, len: usize) -> [Entry; 2] {
    [long(JPEG_START, start), long(JPEG_LENGTH, len as u32)]
}

/// One strip of `len` bytes at `start`, compressed with `compression`.
pub fn strip(compression: u16, start: u32, len: usize) -> [Entry; 3] {
    [
        short(COMPRESSION, compression),
        long(STRIP_OFFSETS, start),
        long(STRIP_BYTE_COUNTS, len as u32),
    ]
}

/// A TIFF structure being written: values are put first, then the
/// directories that point to them.
pub struct Tiff {
    pub big: bool,
    pub out: Vec<u8>,
}

impl Tiff {
    /// A TIFF file in either byte order, its first directory set by
    /// [`Tiff::first`].
    pub fn new(big: bool) -> Tiff {
        let header: &[u8] = if big {
            b"MM\0*\0\0\0\0"
        } else {
            b"II*\0\0\0\0\0"
        };
        Tiff::with_header(header, big)
    }

    /// A structure that starts with `header`.
    pub fn with_header(header: &[u8], big: bool) -> Tiff {
        Tiff {
            big,
            out: header.to_vec(),
        }
    }

    pub fn u16(&self, value: u16) -> [u8; 2] {
        if self.big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    }

    pub fn u32(&self, value: u32) -> [u8; 4] {
        if self.big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    }

    /// Where the next value goes: TIFF keeps them at even offsets.
    fn align(&mut self) -> u32 {
        if self.out.len() % 2 == 1 {
            self.out.push(0);
        }
        self.out.len() as u32
    }

    /// `data` added; where it is.
    pub fn put(&mut self, data: &[u8]) -> u32 {
        let at = self.align();
        self.out.extend_from_slice(data);
        at
    }

    /// LONG values added; where they are.
    pub fn put_longs(&mut self, values: &[u32]) -> u32 {
        let at = self.align();
        for &value in values {
            let bytes = self.u32(value);
            self.out.extend_from_slice(&bytes);
        }
        at
    }

    /// SHORT values as an entry: two fit in the entry itself, more go
    /// after it.
    pub fn shorts(&mut self, tag: u16, values: &[u16]) -> Entry {
        let words: Vec<u8> =
            values.iter().flat_map(|&v| self.u16(v)).collect();
        let value = if words.len() <= 4 {
            Value::Inline(words)
        } else {
            Value::At(self.put(&words))
        };
        Entry {
            tag,
            kind: SHORT,
            count: values.len() as u32,
            value,
        }
    }

    /// The sub-directories at `offsets` (more than one) as an entry.
    pub fn sub_ifds(&mut self, offsets: &[u32]) -> Entry {
        at(
            SUB_IFDS,
            LONG,
            offsets.len() as u32,
            self.put_longs(offsets),
        )
    }

    /// The camera maker's name as an entry.
    pub fn make(&mut self, name: &str) -> Entry {
        let mut text = name.as_bytes().to_vec();
        text.push(0);
        let len = text.len() as u32;
        at(MAKE, ASCII, len, self.put(&text))
    }

    /// Room for a directory of `entries` entries, written later with
    /// [`Tiff::fill`]; where it is.
    pub fn reserve(&mut self, entries: usize) -> u32 {
        let at = self.align();
        self.out.resize(self.out.len() + 2 + entries * 12 + 4, 0);
        at
    }

    /// The directory at `at` written with `entries`, sorted by tag as TIFF
    /// asks, and the next directory's offset (0: none).
    pub fn fill(&mut self, at: u32, entries: &[Entry], next: u32) {
        let mut entries = entries.to_vec();
        entries.sort_by_key(|e| e.tag);
        let mut dir = self.u16(entries.len() as u16).to_vec();
        for e in &entries {
            dir.extend_from_slice(&self.u16(e.tag));
            dir.extend_from_slice(&self.u16(e.kind));
            dir.extend_from_slice(&self.u32(e.count));
            let field = match &e.value {
                Value::Number(n) if e.kind == SHORT => {
                    let mut field = self.u16(*n as u16).to_vec();
                    field.extend_from_slice(&[0, 0]);
                    field
                }
                Value::Number(n) | Value::At(n) => self.u32(*n).to_vec(),
                Value::Inline(bytes) => {
                    let mut field = bytes.clone();
                    field.resize(4, 0);
                    field
                }
            };
            dir.extend_from_slice(&field);
        }
        dir.extend_from_slice(&self.u32(next));
        let at = at as usize;
        self.out[at..at + dir.len()].copy_from_slice(&dir);
    }

    /// A directory of `entries` added, with the next directory's offset (0:
    /// none); where it is.
    pub fn ifd(&mut self, entries: &[Entry], next: u32) -> u32 {
        let at = self.reserve(entries.len());
        self.fill(at, entries, next);
        at
    }

    /// The 32-bit number at `at` replaced.
    pub fn patch(&mut self, at: u32, value: u32) {
        let bytes = self.u32(value);
        let at = at as usize;
        self.out[at..at + 4].copy_from_slice(&bytes);
    }

    /// The file, its first directory at `ifd`.
    pub fn first(mut self, ifd: u32) -> Vec<u8> {
        self.patch(4, ifd);
        self.out
    }

    /// The bytes as they are.
    pub fn bytes(self) -> Vec<u8> {
        self.out
    }
}

/// The quadrants fixture: 48 by 32, red, green, blue and yellow.
pub fn quadrants() -> Vec<u8> {
    std::fs::read(fixture("quadrants.jpg")).unwrap()
}

/// A JPEG of `w` by `h` pixels of one colour.
pub fn plain_jpeg(w: u32, h: u32, colour: [u8; 3]) -> Vec<u8> {
    let picture = RgbImage::from_pixel(w, h, Rgb(colour));
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(picture)
        .write_to(&mut out, Codec::Jpeg)
        .unwrap();
    out.into_inner()
}

/// `jpeg` with an Exif block saying `orientation`, before its other
/// segments.
pub fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let mut exif =
        b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    exif.extend(orientation.to_be_bytes());
    exif.extend([0, 0, 0, 0, 0, 0]);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend(((exif.len() + 2) as u16).to_be_bytes());
    out.extend(exif);
    out.extend(&jpeg[2..]);
    out
}

/// The start of a lossless JPEG of 16 bits a sample, 600 by 400, as sensor
/// data is kept: what a file holds that is not a picture to show.
pub fn lossless_frame() -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xC3, 0, 17, 16];
    out.extend(400u16.to_be_bytes());
    out.extend(600u16.to_be_bytes());
    out.extend([3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0]);
    out.extend([0xFF, 0xD9]);
    out
}

/// Stand-in sensor data: a directory of a 4 by 4 colour filter array,
/// stored with `compression`.
pub fn sensor(t: &mut Tiff, compression: u16) -> u32 {
    let data = t.put(&[0x40; 32]);
    let mut entries = vec![
        long(NEW_SUBFILE_TYPE, 0),
        short(WIDTH, 4),
        short(HEIGHT, 4),
        short(PHOTOMETRIC, CFA),
    ];
    entries.extend(strip(compression, data, 32));
    t.ifd(&entries, 0)
}

/// The colour of [`rgb_thumbnail`].
pub const THUMBNAIL: [u8; 3] = [0, 255, 255];

/// A 4 by 4 RGB thumbnail of one colour, [`THUMBNAIL`], kept uncompressed,
/// as several cameras put first.
pub fn rgb_thumbnail(t: &mut Tiff) -> Vec<Entry> {
    let pixels: Vec<u8> = (0..16).flat_map(|_| THUMBNAIL).collect();
    let data = t.put(&pixels);
    let mut entries = vec![
        long(NEW_SUBFILE_TYPE, 1),
        short(WIDTH, 4),
        short(HEIGHT, 4),
        t.shorts(BITS_PER_SAMPLE, &[8, 8, 8]),
        short(PHOTOMETRIC, 2),
        short(SAMPLES_PER_PIXEL, 3),
        short(ROWS_PER_STRIP, 4),
    ];
    entries.extend(strip(1, data, pixels.len()));
    entries
}

/// The shade of [`grey_page`]'s 8-bit pictures.
pub const GREY: u8 = 0x60;

/// A reduced (a thumbnail) 4 by 4 grey picture of 8 bits, kept
/// uncompressed.
pub fn grey_page(t: &mut Tiff) -> Vec<Entry> {
    let pixels = [GREY; 16];
    let data = t.put(&pixels);
    let mut entries = vec![
        long(NEW_SUBFILE_TYPE, 1),
        short(WIDTH, 4),
        short(HEIGHT, 4),
        short(BITS_PER_SAMPLE, 8),
        short(PHOTOMETRIC, 1),
        short(SAMPLES_PER_PIXEL, 1),
        short(ROWS_PER_STRIP, 4),
    ];
    entries.extend(strip(1, data, pixels.len()));
    entries
}

fn oriented(entries: &mut Vec<Entry>, orientation: Option<u16>) {
    if let Some(o) = orientation {
        entries.push(short(ORIENTATION, o));
    }
}

/// A DNG as converters write it: a small RGB thumbnail first, then the
/// sensor data and the JPEG preview (one strip, new-style JPEG) in
/// sub-directories.
pub fn dng(preview: &[u8], orientation: Option<u16>) -> Vec<u8> {
    let mut t = Tiff::new(false);
    let raw = sensor(&mut t, 1);
    let jpeg = t.put(preview);
    let mut shown = vec![long(NEW_SUBFILE_TYPE, 1), short(PHOTOMETRIC, 6)];
    shown.extend(strip(7, jpeg, preview.len()));
    let shown = t.ifd(&shown, 0);
    let subs = t.sub_ifds(&[raw, shown]);
    let mut first = rgb_thumbnail(&mut t);
    first.extend([subs, dng_version()]);
    first.push(t.make("Leica Camera AG"));
    oriented(&mut first, orientation);
    let first = t.ifd(&first, 0);
    t.first(first)
}

/// A CR2: the full-size JPEG in the first directory's strip (old-style
/// JPEG), a thumbnail in the second, an RGB picture in the third and the
/// sensor data, as lossless JPEG, in the fourth.
pub fn cr2(preview: &[u8], orientation: Option<u16>) -> Vec<u8> {
    let mut t = Tiff::with_header(b"II*\0\0\0\0\0CR\x02\0\0\0\0\0", false);
    let lossless = lossless_frame();
    let raw_data = t.put(&lossless);
    let raw = t.ifd(&strip(6, raw_data, lossless.len()), 0);
    t.patch(12, raw);
    let rgb = rgb_thumbnail(&mut t);
    let rgb = t.ifd(&rgb, raw);
    let thumbnail = plain_jpeg(16, 8, [0, 0, 255]);
    let small = t.put(&thumbnail);
    let small = t.ifd(&jpeg_at(small, thumbnail.len()), rgb);
    let jpeg = t.put(preview);
    let mut first = strip(6, jpeg, preview.len()).to_vec();
    first.push(t.make("Canon"));
    oriented(&mut first, orientation);
    let first = t.ifd(&first, small);
    t.first(first)
}

/// A NEF (big-endian, as Nikon writes): an RGB thumbnail first, and in
/// sub-directories the full-size JPEG and the sensor data.
pub fn nef(preview: &[u8], orientation: Option<u16>) -> Vec<u8> {
    let mut t = Tiff::new(true);
    let jpeg = t.put(preview);
    let mut shown = vec![long(NEW_SUBFILE_TYPE, 1), short(COMPRESSION, 6)];
    shown.extend(jpeg_at(jpeg, preview.len()));
    let shown = t.ifd(&shown, 0);
    let raw = sensor(&mut t, 34713);
    let subs = t.sub_ifds(&[shown, raw]);
    let exif = t.ifd(&[short(0x9209, 0)], 0);
    let mut first = rgb_thumbnail(&mut t);
    first.extend([subs, long(EXIF_IFD, exif)]);
    first.push(t.make("NIKON CORPORATION"));
    oriented(&mut first, orientation);
    let first = t.ifd(&first, 0);
    t.first(first)
}

/// An ARW: the preview JPEG pointed to by the first directory, the sensor
/// data in its sub-directory, and a thumbnail in the second directory.
pub fn arw(preview: &[u8]) -> Vec<u8> {
    let mut t = Tiff::new(false);
    let thumbnail = plain_jpeg(16, 12, [0, 0, 255]);
    let small = t.put(&thumbnail);
    let small = t.ifd(&jpeg_at(small, thumbnail.len()), 0);
    let raw = sensor(&mut t, 32767);
    let jpeg = t.put(preview);
    let mut first = vec![
        long(NEW_SUBFILE_TYPE, 1),
        short(COMPRESSION, 6),
        long(SUB_IFDS, raw),
    ];
    first.extend(jpeg_at(jpeg, preview.len()));
    first.push(t.make("SONY"));
    let first = t.ifd(&first, small);
    t.first(first)
}

/// A PEF (big-endian): the sensor data in the first directory, a
/// thumbnail in the second and the full-size JPEG in the third.
pub fn pef(preview: &[u8], orientation: Option<u16>) -> Vec<u8> {
    let mut t = Tiff::new(true);
    let jpeg = t.put(preview);
    let full = t.ifd(&jpeg_at(jpeg, preview.len()), 0);
    let thumbnail = plain_jpeg(16, 12, [0, 0, 255]);
    let small = t.put(&thumbnail);
    let small = t.ifd(&jpeg_at(small, thumbnail.len()), full);
    let data = t.put(&[0x40; 32]);
    let mut first =
        vec![short(WIDTH, 4), short(HEIGHT, 4), short(PHOTOMETRIC, CFA)];
    first.extend(strip(65535, data, 32));
    first.push(t.make("PENTAX"));
    oriented(&mut first, orientation);
    let first = t.ifd(&first, small);
    t.first(first)
}

/// An SRW (big-endian): the full-size JPEG and the sensor data in the
/// first directory's sub-directories, and the thumbnail in a
/// sub-directory of the second.
pub fn srw(preview: &[u8]) -> Vec<u8> {
    let mut t = Tiff::new(true);
    let thumbnail = plain_jpeg(16, 12, [0, 0, 255]);
    let small = t.put(&thumbnail);
    let small = t.ifd(&jpeg_at(small, thumbnail.len()), 0);
    let second = t.ifd(&[long(SUB_IFDS, small)], 0);
    let jpeg = t.put(preview);
    let shown = t.ifd(&jpeg_at(jpeg, preview.len()), 0);
    // The sensor data as an NX100 keeps it: Samsung's compression and the
    // colour filter array's tags, but no photometric interpretation.
    let data = t.put(&[0x40; 32]);
    let mut raw = vec![
        long(NEW_SUBFILE_TYPE, 0),
        short(WIDTH, 4),
        short(HEIGHT, 4),
        t.shorts(CFA_REPEAT_PATTERN_DIM, &[2, 2]),
        bytes(CFA_PATTERN, &[0, 1, 1, 2]),
    ];
    raw.extend(strip(32770, data, 32));
    let raw = t.ifd(&raw, 0);
    let mut first = vec![t.sub_ifds(&[shown, raw])];
    first.push(t.make("SAMSUNG"));
    let first = t.ifd(&first, second);
    t.first(first)
}

/// The header of an Olympus maker's note, and the size of it.
#[derive(Clone, Copy, Debug)]
pub enum Olympus {
    /// "OLYMPUS", the byte order, version 3: Olympus's cameras.
    Olympus,
    /// "OM SYSTEM", the byte order, version 4: OM System's.
    OmSystem,
}

/// An Olympus maker's note, which keeps the preview inside it: its offsets
/// count from the note's start.
fn olympus_note(kind: Olympus, big: bool, preview: &[u8]) -> Vec<u8> {
    let order: &[u8] = if big { b"MM" } else { b"II" };
    let mut header = match kind {
        Olympus::Olympus => b"OLYMPUS\0".to_vec(),
        Olympus::OmSystem => b"OM SYSTEM\0\0\0".to_vec(),
    };
    header.extend(order);
    header.extend(match (kind, big) {
        (Olympus::Olympus, false) => [3, 0],
        (Olympus::Olympus, true) => [0, 3],
        (Olympus::OmSystem, false) => [4, 0],
        (Olympus::OmSystem, true) => [0, 4],
    });
    let mut note = Tiff::with_header(&header, big);
    // The note's directory comes right after its header.
    let main = note.reserve(1);
    let jpeg = note.put(preview);
    let settings = note.ifd(
        &[
            long(OLYMPUS_PREVIEW_VALID, 1),
            long(OLYMPUS_PREVIEW_START, jpeg),
            long(OLYMPUS_PREVIEW_LENGTH, preview.len() as u32),
        ],
        0,
    );
    note.fill(main, &[at(OLYMPUS_SETTINGS, IFD, 1, settings)], 0);
    note.bytes()
}

/// An ORF: the sensor data in the first directory, and the preview in the
/// maker's note of its Exif directory.
pub fn orf(
    kind: Olympus,
    big: bool,
    preview: &[u8],
    orientation: Option<u16>,
) -> Vec<u8> {
    let header: &[u8] = if big {
        b"MMOR\0\0\0\0"
    } else {
        b"IIRO\0\0\0\0"
    };
    let mut t = Tiff::with_header(header, big);
    let note = olympus_note(kind, big, preview);
    let note_at = t.put(&note);
    let exif =
        t.ifd(&[at(MAKER_NOTE, UNDEFINED, note.len() as u32, note_at)], 0);
    let data = t.put(&[0x40; 32]);
    let mut first =
        vec![short(WIDTH, 4), short(HEIGHT, 4), long(EXIF_IFD, exif)];
    first.extend(strip(1, data, 32));
    first.push(t.make("OLYMPUS IMAGING CORP."));
    oriented(&mut first, orientation);
    let first = t.ifd(&first, 0);
    t.first(first)
}

/// An RW2: Panasonic's header, the sensor data and the full-size JPEG in
/// the first directory.
pub fn rw2(preview: &[u8], orientation: Option<u16>) -> Vec<u8> {
    let mut t = Tiff::with_header(b"IIU\0\0\0\0\0", false);
    let jpeg = t.put(preview);
    let data = t.put(&[0x40; 32]);
    let mut first = vec![
        short(0x0002, 4),
        short(0x0003, 4),
        long(STRIP_OFFSETS, data),
        at(PANASONIC_JPEG, UNDEFINED, preview.len() as u32, jpeg),
    ];
    first.push(t.make("Panasonic"));
    oriented(&mut first, orientation);
    let first = t.ifd(&first, 0);
    t.first(first)
}

/// Where a RAF's header says its JPEG is.
pub const RAF_JPEG_OFFSET: usize = 84;

/// A RAF: Fuji's header, which says where the JPEG is, the JPEG, then the
/// sensor data.
pub fn raf(preview: &[u8]) -> Vec<u8> {
    let mut out = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
    let mut model = b"X-T3".to_vec();
    model.resize(32, 0);
    out.extend(model);
    out.extend(b"0100");
    out.resize(RAF_JPEG_OFFSET, 0);
    let jpeg = 160u32;
    let sensor = jpeg + preview.len() as u32;
    for word in [jpeg, preview.len() as u32, sensor, 32, sensor, 32] {
        out.extend(word.to_be_bytes());
    }
    out.resize(jpeg as usize, 0);
    out.extend(preview);
    out.extend([0x40; 32]);
    out
}
