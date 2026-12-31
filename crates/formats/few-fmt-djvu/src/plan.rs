//! What drawing a page takes, from what its layers' headers say, before
//! djvu-rs decodes any of it: what it holds, and how much work it is.
//!
//! The plan copies choices djvu-rs 1.0.0 makes (it is pinned for them, and
//! they are audited on any upgrade): the subsample at which it decodes a
//! background for a drawing's scale and the page's pixels to each of the
//! background's (its `best_iw44_subsample` and `background_subsample`),
//! that at a subsample of 4 and above only a background's first chunk is
//! decoded, the most a block of 32 by 32 coefficients holds, what a mask
//! holds for the page its JB2 stream says (a bit a pixel, a foreground
//! palette's map five bytes a pixel while it is made), and the caps it keeps
//! on a picture, a mask, its shapes and a dictionary of them.

use std::collections::HashSet;

use djvu_rs::DjVuPage;
use few_doc::ImageError;
use few_fmt_image::{MAX_DRAWING_BYTES, MAX_SIDE_PX, jpeg_frame};

use crate::jb2;

/// The most drawing a page may hold besides the drawing: a gibibyte.
pub const MAX_LAYER_BYTES: u64 = 1 << 30;

/// The most work drawing a page may take, in units of about 14 ns (measured
/// on photographs coded at full size, drawn at their size and at half): a
/// page past it would take more than five seconds. A slower machine meets the
/// deadline instead.
pub const WORK_BUDGET: u64 = 400_000_000;

/// How many shared dictionaries of shapes a parse may keep decoded before the
/// file is parsed again.
pub const DICTS_HELD: usize = 2;

/// Why a drawing `size` large isn't made, from its size alone: a side past
/// [`MAX_SIDE_PX`], or the drawing and as much again (djvu-rs turns a turned
/// page into a second picture) past [`MAX_DRAWING_BYTES`].
pub(crate) fn size_refusal(
    (width, height): (u32, u32),
) -> Option<ImageError> {
    let drawing = u64::from(width) * u64::from(height) * 4 * 2;
    (width > MAX_SIDE_PX
        || height > MAX_SIDE_PX
        || drawing > MAX_DRAWING_BYTES)
        .then(too_large)
}

/// The reason a page isn't drawn when it would take too much.
pub(crate) fn too_large() -> ImageError {
    ImageError("too large to show".to_owned())
}

/// The reason a page isn't drawn when it would take too long.
pub(crate) fn too_slow() -> ImageError {
    ImageError("the page would take too long to draw".to_owned())
}

/// The most a block of 32 by 32 coefficients of an IW44 plane holds: its
/// record and every band's coefficients, the vector doubling as it grows.
const BLOCK_BYTES: u64 = 4_088;

/// The most pixels an IW44 picture may have in colour and in grey: djvu-rs
/// decodes none larger.
const COLOUR_PIXELS: u64 = 144 << 20;
const GREY_PIXELS: u64 = 192 << 20;

/// The most pixels djvu-rs makes a JB2 mask's page of, and the most of one
/// whose every pixel it notes the shape of, for a foreground palette.
const JB2_PIXELS: u64 = 256 << 20;
const INDEXED_PIXELS: u64 = 144 << 20;

/// djvu-rs's cap on the work of decoding a page's own shapes: the page's
/// pixels, and at least 64 megapixels. A shape holds a row of bits a byte at
/// least, so its bytes are no more than its pixels.
const SHAPE_WORK: u64 = 64 << 20;

/// What the buffer a shape is decoded into may hold besides the shapes kept:
/// djvu-rs's cap of 16 megapixels on a shape.
const SHAPE_BUFFER_BYTES: u64 = 16 << 20;

/// How many records djvu-rs reads of a JB2 stream: of a page's, 65,536 and
/// one for every four of its pixels, a million or so at most; of a
/// dictionary's, 65,536.
const RECORDS: u64 = 65_536;
const MOST_RECORDS: u64 = 1 << 20;

/// What a record may keep besides its shape's bytes: the shape's entry (32
/// bytes) in a vector that doubles as it grows, and the rounding of its
/// bytes' allocation.
const RECORD_BYTES: u64 = 80;

/// What a dictionary of shapes may come to decoded: djvu-rs's cap of 256
/// megapixels, each row of a shape a byte at least, and its records.
const DICTIONARY_BYTES: u64 = (256 << 20) + RECORDS * RECORD_BYTES;

/// What a palette's indices may come to unpacked (djvu-rs unpacks up to 256
/// MiB), and the unpacking's own.
const INDICES_BYTES: u64 = 260 << 20;

/// What a JPEG few can't read the frame of may claim: zune-jpeg's largest,
/// 16,384 a side, in colour.
const JPEG_UNREAD: JpegLayer = JpegLayer {
    width: 1 << 14,
    height: 1 << 14,
    components: 3,
};

/// The work, in plan units, of a coded byte of an IW44 chunk.
const BYTE_WORK: u64 = 8;

/// An IW44 picture (a background or a foreground) as its chunks' headers say
/// it.
#[derive(Clone, Copy, Debug)]
struct Iw44 {
    width: u64,
    height: u64,
    /// One plane for grey, three for colour.
    planes: u64,
    /// The first chunk's slices and coded bytes.
    first: (u64, u64),
    /// All chunks' slices and coded bytes together.
    all: (u64, u64),
}

impl Iw44 {
    /// The picture `chunks` hold, when djvu-rs would decode one: its first
    /// chunk opens it with a size within djvu-rs's caps.
    fn of(chunks: &[&[u8]]) -> Option<Iw44> {
        let first = chunks.first()?;
        if first.len() < 9 || first[0] != 0 {
            return None;
        }
        let width = u64::from(u16::from_be_bytes([first[4], first[5]]));
        let height = u64::from(u16::from_be_bytes([first[6], first[7]]));
        let planes = if first[2] >> 7 != 0 { 1 } else { 3 };
        let most = if planes == 1 {
            GREY_PIXELS
        } else {
            COLOUR_PIXELS
        };
        if width == 0 || height == 0 || width * height > most {
            return None;
        }
        let coded = |chunk: &&[u8]| (u64::from(chunk[1]), chunk.len() as u64);
        let all = chunks
            .iter()
            .filter(|chunk| chunk.len() >= 2)
            .map(coded)
            .fold((0, 0), |(s, b), (slices, bytes)| (s + slices, b + bytes));
        Some(Iw44 {
            width,
            height,
            planes,
            first: coded(first),
            all,
        })
    }

    fn blocks(&self) -> u64 {
        self.width.div_ceil(32) * self.height.div_ceil(32)
    }

    /// What decoding it rebuilt at `subsample` holds: its coefficients, each
    /// plane rebuilt, and its colours.
    fn bytes(&self, subsample: u64) -> u64 {
        let rebuilt =
            self.width.div_ceil(subsample) * self.height.div_ceil(subsample);
        self.planes * self.blocks() * BLOCK_BYTES
            + self.planes * rebuilt * 2
            + rebuilt * 4
    }

    /// The work of decoding its chunks, the first alone or all of them.
    fn work(&self, all: bool) -> u64 {
        let (slices, bytes) = if all { self.all } else { self.first };
        slices * self.blocks() * self.planes + bytes * BYTE_WORK
    }
}

/// A JPEG picture as its frame's header says it.
#[derive(Clone, Copy, Debug)]
struct JpegLayer {
    width: u64,
    height: u64,
    components: u64,
}

impl JpegLayer {
    fn of(chunk: &[u8]) -> JpegLayer {
        jpeg_frame(chunk).map_or(JPEG_UNREAD, |frame| JpegLayer {
            width: u64::from(frame.width),
            height: u64::from(frame.height),
            components: u64::from(frame.components),
        })
    }

    /// What decoding it holds: its coefficients when progressive (two bytes a
    /// component of each pixel, its blocks padded to 16), then its colours
    /// twice (three bytes, then four).
    fn bytes(&self) -> u64 {
        let padded = self.width.next_multiple_of(16)
            * self.height.next_multiple_of(16);
        padded * (2 * self.components + 7)
    }
}

/// What a page's layers' headers say of drawing it.
#[derive(Clone, Debug)]
pub(crate) struct Layers {
    /// The page's own width, as stored.
    width: u64,
    /// The bytes of its chunks, which a drawing's copy of the page holds.
    chunks: u64,
    background: Option<Iw44>,
    /// The page's pixels to each of its background's, each way.
    reduction: u32,
    foreground: Option<Iw44>,
    jpegs: Vec<JpegLayer>,
    /// Whether it has a JB2 mask.
    jb2: bool,
    /// The size of the page its JB2 mask's stream says, when djvu-rs makes
    /// a page of it.
    jb2_page: Option<(u64, u64)>,
    /// Whether it carries a dictionary of shapes of its own.
    own_dictionary: bool,
    /// The shared dictionary of shapes it draws with.
    dictionary: Option<Box<str>>,
    /// What its G4 masks' headers say they hold.
    g4: u64,
    /// The pixels of its first G4 mask, the one djvu-rs decodes, as its
    /// header says them (0 past djvu-rs's cap).
    g4_pixels: u64,
    /// Whether it has a G4 mask.
    smmr: bool,
    /// Its foreground palette, and whether it has indices.
    palette: Option<bool>,
}

impl Layers {
    /// What `page`'s chunks say, its shared dictionary the first of those it
    /// includes that `dictionaries` names.
    pub(crate) fn of(
        page: &DjVuPage,
        dictionaries: &HashSet<Box<str>>,
    ) -> Layers {
        // Each kind once: its chunks are all its kind's.
        let mut kinds = page.chunk_ids();
        kinds.sort_unstable();
        kinds.dedup();
        let chunks: u64 = kinds
            .iter()
            .flat_map(|id| page.all_chunks(id))
            .map(|data| data.len() as u64 + 32)
            .sum();
        let background = page.bg44_chunks();
        let foreground = page.fg44_chunks();
        let mut jpegs = Vec::new();
        if background.is_empty()
            && let Some(jpeg) = page.raw_chunk(b"BGjp")
        {
            jpegs.push(JpegLayer::of(jpeg));
        }
        if foreground.is_empty()
            && let Some(jpeg) = page.raw_chunk(b"FGjp")
        {
            jpegs.push(JpegLayer::of(jpeg));
        }
        let dictionary = page
            .all_chunks(b"INCL")
            .into_iter()
            .filter_map(included)
            .find(|name| dictionaries.contains(*name))
            .map(Box::from);
        let g4 = page.all_chunks(b"Smmr").into_iter().map(g4_bytes).sum();
        let sjbz = page.raw_chunk(b"Sjbz");
        let smmr = page.raw_chunk(b"Smmr");
        Layers {
            width: u64::from(page.width()),
            chunks,
            reduction: reduction(&background, page.width(), page.height()),
            background: Iw44::of(&background),
            foreground: Iw44::of(&foreground),
            jpegs,
            jb2: sjbz.is_some(),
            jb2_page: sjbz.and_then(jb2::page_size),
            own_dictionary: page.raw_chunk(b"Djbz").is_some(),
            dictionary,
            g4,
            g4_pixels: smmr.and_then(g4_size).map_or(0, |(w, h)| w * h),
            smmr: smmr.is_some(),
            palette: page.raw_chunk(b"FGbz").map(|fgbz| {
                fgbz.first().is_some_and(|version| version & 0x80 != 0)
            }),
        }
    }

    /// A page whose chunks couldn't be read: no drawing of it decodes
    /// anything.
    pub(crate) fn unreadable() -> Layers {
        Layers {
            width: 1,
            chunks: 0,
            background: None,
            reduction: 1,
            foreground: None,
            jpegs: Vec::new(),
            jb2: false,
            jb2_page: None,
            own_dictionary: false,
            dictionary: None,
            g4: 0,
            g4_pixels: 0,
            smmr: false,
            palette: None,
        }
    }

    /// Whether it has a bilevel mask (JB2 or G4): a scan's letters.
    pub(crate) fn bilevel(&self) -> bool {
        self.jb2 || self.smmr
    }

    /// The shared dictionary of shapes it draws with, by its id.
    pub(crate) fn dictionary(&self) -> Option<&str> {
        self.dictionary.as_deref()
    }

    /// The subsample djvu-rs decodes its background at for a drawing `width`
    /// wide as stored (its `background_subsample`): for the scale the
    /// background is drawn at, the drawing's times the page's pixels to each
    /// of the background's, the largest power of two up to 1.5 over it,
    /// rounded, at most 8; 1 from full size up.
    fn subsample(&self, width: u32) -> u64 {
        let scale =
            width as f32 / self.width.max(1) as f32 * self.reduction as f32;
        if scale <= 0.0 || !scale.is_finite() || scale >= 1.0 {
            return 1;
        }
        let most = (1.5_f32 / scale).round() as u64;
        let mut subsample = 1;
        while subsample * 2 <= most {
            subsample *= 2;
        }
        subsample.min(8)
    }

    /// What drawing it `width` wide as stored holds besides the drawing, the
    /// shared dictionary counted unless `decoded` (its parse holds it
    /// already).
    pub(crate) fn bytes(&self, width: u32, decoded: bool) -> u64 {
        let subsample = self.subsample(width);
        let mut bytes = self.chunks;
        bytes += self.background.map_or(0, |iw44| iw44.bytes(subsample));
        bytes += self.foreground.map_or(0, |iw44| iw44.bytes(1));
        bytes += self.jpegs.iter().map(JpegLayer::bytes).sum::<u64>();
        if self.jb2 {
            bytes += self.jb2_bytes();
            if self.own_dictionary {
                bytes += DICTIONARY_BYTES;
            }
            if self.dictionary.is_some() && !decoded {
                bytes += DICTIONARY_BYTES;
            }
        } else if self.palette.is_some() {
            // A G4 mask's map: an index of four bytes a pixel.
            bytes += 4 * self.g4_pixels;
        }
        bytes += self.g4;
        match self.palette {
            Some(true) => bytes + INDICES_BYTES,
            _ => bytes,
        }
    }

    /// What decoding its JB2 mask holds, for the page its stream says
    /// (djvu-rs makes none past its cap): the mask, a bit a pixel; the
    /// page's own shapes within djvu-rs's cap on their work, and the buffer
    /// one is decoded into; what its records keep; and with a foreground
    /// palette, while the map of which shape each pixel came from is made
    /// (djvu-rs makes none past its smaller cap), a byte and an index of four
    /// bytes a pixel.
    fn jb2_bytes(&self) -> u64 {
        let Some((width, height)) = self.jb2_page else {
            return 0;
        };
        let pixels = width * height;
        if pixels > JB2_PIXELS {
            return 0;
        }
        let mask = width.div_ceil(8) * height;
        let shapes = pixels.max(SHAPE_WORK) + SHAPE_BUFFER_BYTES;
        let records = (RECORDS + pixels / 4).min(MOST_RECORDS) * RECORD_BYTES;
        let map = if self.palette.is_some() && pixels <= INDEXED_PIXELS {
            5 * pixels
        } else {
            0
        };
        mask + shapes + records + map
    }

    /// The work of drawing it `width` wide as stored: each IW44 chunk
    /// decoded, its slices over every block of every plane and its coded
    /// bytes (a background's first chunk alone at a subsample of 4 and
    /// above).
    pub(crate) fn work(&self, width: u32) -> u64 {
        let all = self.subsample(width) < 4;
        self.background.map_or(0, |iw44| iw44.work(all))
            + self.foreground.map_or(0, |iw44| iw44.work(true))
    }
}

/// The most pixels djvu-rs decodes a G4 mask of.
const G4_PIXELS: u64 = 256 << 20;

/// What decoding the G4 mask `chunk` holds, as its header says its size
/// (`MMR`, a flags byte, then its width and height; or, written by older
/// djvu-rs, the two sizes alone): its rows of bits, and a row being decoded a
/// few times over. None past djvu-rs's cap, which it refuses.
fn g4_bytes(chunk: &[u8]) -> u64 {
    g4_size(chunk)
        .map_or(0, |(width, height)| width.div_ceil(8) * height + 32 * width)
}

/// The width and height the G4 mask `chunk`'s header says, none past
/// djvu-rs's cap.
fn g4_size(chunk: &[u8]) -> Option<(u64, u64)> {
    let size = if chunk.starts_with(b"MMR") {
        chunk.get(4..8)
    } else {
        chunk.get(..4)
    }?;
    let width = u64::from(u16::from_be_bytes([size[0], size[1]]));
    let height = u64::from(u16::from_be_bytes([size[2], size[3]]));
    (width * height <= G4_PIXELS).then_some((width, height))
}

/// The page's pixels to each of its background's, each way, as djvu-rs works
/// it out from the size its first chunk `chunks` says: the least of 1 to 12
/// the page's sides `width` and `height` divided by, rounded up, give; 1
/// when none does.
fn reduction(chunks: &[&[u8]], width: u16, height: u16) -> u32 {
    let Some(&[w0, w1, h0, h1]) = chunks.first().and_then(|c| c.get(4..8))
    else {
        return 1;
    };
    let plane = (
        u32::from(u16::from_be_bytes([w0, w1])),
        u32::from(u16::from_be_bytes([h0, h1])),
    );
    let page = (u32::from(width), u32::from(height));
    (1..=12)
        .find(|by| (page.0.div_ceil(*by), page.1.div_ceil(*by)) == plane)
        .unwrap_or(1)
}

/// The name an `INCL` chunk includes, as djvu-rs reads it: its bytes but the
/// NULs and white space at their end, as UTF-8.
fn included(data: &[u8]) -> Option<&str> {
    let end = data
        .iter()
        .rposition(|byte| *byte != 0 && !byte.is_ascii_whitespace())
        .map_or(0, |at| at + 1);
    std::str::from_utf8(&data[..end]).ok()
}
