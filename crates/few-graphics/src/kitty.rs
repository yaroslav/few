//! The kitty graphics protocol: transmitting an image as virtual placements,
//! and the Unicode placeholder cells that show them.

use crate::crop::cell_edge;
use crate::diacritics::DIACRITICS;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use few_doc::{AnimationFrame, Loops, RgbaImage};
use flate2::write::ZlibEncoder;
use flate2::{Compress, Compression, FlushCompress};
use ratatui_core::style::Color;
use std::fmt;
use std::io::{self, Write};
use std::ops::Range;
use std::sync::Arc;

/// Largest base64 payload of one command, as the protocol requires.
const CHUNK: usize = 4096;
/// The character that marks a placeholder cell.
const PLACEHOLDER: char = '\u{10EEEE}';
/// Largest id: placeholder cells carry it as a 24-bit foreground colour.
const MAX_ID: u32 = 0xFF_FFFF;
/// Rows and columns one image can address with placeholders; larger images
/// are split into tiles of at most this many cells on a side.
const TILE_CELLS: u16 = DIACRITICS.len() as u16;
/// The most pixels an image may be wide or tall: kitty, Ghostty and the
/// terminals built on them refuse a larger one.
pub const MAX_SIDE_PX: u32 = 10_000;

/// Why an image cannot be encoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KittyError {
    /// An id is 0 or does not fit in 24 bits.
    BadId,
    /// The image, its cell size or its size in cells is zero.
    Empty,
    /// The pixel buffer is not `width * height * 4` bytes.
    PixelLength,
    /// The image has fewer pixels than its cells need to each get some.
    TooSmall,
    /// The image is split into tiles, each an image of its own: an
    /// animation plays in one image.
    Tiled,
}

impl fmt::Display for KittyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            KittyError::BadId => "image id must be between 1 and 2^24 - 1",
            KittyError::Empty => "image or cell size is zero",
            KittyError::PixelLength => {
                "pixel buffer does not match the image size"
            }
            KittyError::TooSmall => {
                "image is smaller than the cells it should fill"
            }
            KittyError::Tiled => {
                "an image split into tiles can't play an animation"
            }
        })
    }
}

impl std::error::Error for KittyError {}

/// Why an image cannot be sent as asked.
#[derive(Debug)]
pub enum SendError {
    /// It cannot be encoded at all.
    Kitty(KittyError),
    /// A file of its pixels could not be written, or its path is too long
    /// for one command.
    Io(io::Error),
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::Kitty(e) => e.fmt(f),
            SendError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SendError::Kitty(e) => Some(e),
            SendError::Io(e) => Some(e),
        }
    }
}

impl From<KittyError> for SendError {
    fn from(e: KittyError) -> SendError {
        SendError::Kitty(e)
    }
}

/// How a kitty image's pixels go to the terminal.
pub enum Transfer<'a> {
    /// Through the terminal: zlib-compressed RGBA, in base64, in chunks
    /// (`o=z`), its errors answered (`q=1`).
    Direct,
    /// From files the terminal reads and then deletes: `write` writes each
    /// tile's pixels to a new file and gives its path, as bytes. Each
    /// transmission is one command, `t=t,f=32` (no `o=z`, no `m=`), its
    /// errors answered (`q=1`), its payload the path in base64.
    Files(&'a mut dyn FnMut(&RawPixels<'_>) -> io::Result<Vec<u8>>),
    /// Through files written later, when it is to be sent: nothing is made
    /// of its pixels now. Its transmissions are empty until
    /// [`KittyImage::transmissions_through_files`] makes them.
    Later,
}

/// Pixels `xs` × `ys` of a picture as kitty reads them raw (`f=32`): RGBA,
/// row after row, transparent past the picture's edges.
pub struct RawPixels<'a> {
    img: &'a RgbaImage,
    xs: Range<usize>,
    ys: Range<usize>,
}

impl RawPixels<'_> {
    /// Their width and height.
    pub fn size(&self) -> (u32, u32) {
        (self.xs.len() as u32, self.ys.len() as u32)
    }

    /// Writes them to `out`, row after row: the picture's from its own
    /// pixels, the transparent part from a buffer of zeros, so nothing is
    /// copied.
    pub fn write_to(&self, out: &mut dyn Write) -> io::Result<()> {
        const CLEAR: [u8; 4096] = [0; 4096];
        let clear =
            |out: &mut dyn Write, mut bytes: usize| -> io::Result<()> {
                while bytes > 0 {
                    let n = bytes.min(CLEAR.len());
                    out.write_all(&CLEAR[..n])?;
                    bytes -= n;
                }
                Ok(())
            };
        let img = self.img;
        let width = img.width as usize;
        let row = self.xs.len() * 4;
        let inside = self.xs.end.min(width).saturating_sub(self.xs.start) * 4;
        for y in self.ys.clone() {
            if y < img.height as usize && inside > 0 {
                let from = (y * width + self.xs.start) * 4;
                out.write_all(&img.pixels[from..from + inside])?;
                clear(out, row - inside)?;
            } else {
                clear(out, row)?;
            }
        }
        Ok(())
    }
}

/// The id of the file question's picture (see [`kitty_file_query`]): only
/// asked about, never stored.
pub const KITTY_FILE_QUERY_ID: u32 = 30;

/// Asks whether the terminal reads pictures from files: a 1×1 RGBA picture
/// in the file at `path` (its bytes), which the terminal reads and then
/// deletes (`t=t`), only asked about, not stored (`a=q`). A terminal that
/// read it answers `OK` about image [`KITTY_FILE_QUERY_ID`]; one that could
/// not, an error.
pub fn kitty_file_query(path: &[u8]) -> Vec<u8> {
    let mut out = b"\x1b_Ga=q,i=30,s=1,v=1,f=32,t=t;".to_vec();
    out.extend_from_slice(STANDARD.encode(path).as_bytes());
    out.extend_from_slice(b"\x1b\\");
    out
}

/// A kitty graphics reply: the image it is about, whether it says `OK`, and
/// what it says (`OK`, or an error such as `ENOENT:…`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KittyReply<'a> {
    /// The image it is about (its `i=` key).
    pub id: u32,
    /// It says `OK`.
    pub ok: bool,
    /// What follows its keys.
    pub message: &'a [u8],
}

/// Reads a kitty graphics reply's payload (the bytes after its `G`):
/// `i=7;OK`, `i=7,p=2;ENOENT:…`. `None` when it names no image.
pub fn kitty_reply(payload: &[u8]) -> Option<KittyReply<'_>> {
    let (keys, message) = match payload.iter().position(|&b| b == b';') {
        Some(at) => (&payload[..at], &payload[at + 1..]),
        None => (payload, &payload[payload.len()..]),
    };
    let id = keys
        .split(|&b| b == b',')
        .find_map(|kv| kv.strip_prefix(b"i="))?;
    if id.is_empty() || !id.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let id = std::str::from_utf8(id).ok()?.parse().ok()?;
    Some(KittyReply {
        id,
        ok: message == b"OK",
        message,
    })
}

fn check_id(id: u32) -> Result<(), KittyError> {
    if (1..=MAX_ID).contains(&id) {
        Ok(())
    } else {
        Err(KittyError::BadId)
    }
}

fn check_pixels(img: &RgbaImage) -> Result<(), KittyError> {
    if img.width == 0 || img.height == 0 {
        return Err(KittyError::Empty);
    }
    let want = u64::from(img.width) * u64::from(img.height) * 4;
    if img.pixels.len() as u64 != want {
        return Err(KittyError::PixelLength);
    }
    Ok(())
}

/// Transmits `img` and creates a virtual placement `cols` by `rows` cells
/// large, to be shown through placeholder cells coloured with the id. The
/// pixels are zlib-compressed and sent in chunks of at most 4096 base64
/// bytes.
///
/// Fails if the id is 0 or over 24 bits, if the image or the cell size is
/// empty, or if the pixel buffer has the wrong length.
pub fn kitty_transmit(
    id: u32,
    img: &RgbaImage,
    cols: u16,
    rows: u16,
) -> Result<Vec<u8>, KittyError> {
    check_id(id)?;
    check_pixels(img)?;
    if cols == 0 || rows == 0 {
        return Err(KittyError::Empty);
    }
    let width = img.width as usize;
    let height = img.height as usize;
    Ok(transmit_pixels(id, img, 0..width, 0..height, cols, rows).to_vec())
}

/// Transmits `img`'s pixels `xs` × `ys` (clear past its edges) as image
/// `id`, a virtual placement `cols` by `rows` cells large.
fn transmit_pixels(
    id: u32,
    img: &RgbaImage,
    xs: Range<usize>,
    ys: Range<usize>,
    cols: u16,
    rows: u16,
) -> Arc<[u8]> {
    let (width, height) = (xs.len(), ys.len());
    let keys = format!(
        "a=T,U=1,f=32,s={width},v={height},o=z,i={id},c={cols},r={rows},q=1,"
    );
    commands(&keys, "", &compressed(img, xs, ys))
}

/// The command that transmits a tile of `size` pixels from the file at
/// `path` (its bytes) as image `id`, a virtual placement `cols` by `rows`
/// cells large: one command, its errors answered. A path whose base64
/// takes more than one command's payload is refused (`InvalidInput`).
fn transmit_file(
    id: u32,
    (width, height): (u32, u32),
    cols: u16,
    rows: u16,
    path: &[u8],
) -> io::Result<Arc<[u8]>> {
    let payload = STANDARD.encode(path);
    if payload.len() > CHUNK {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the file's path is too long for one command",
        ));
    }
    let command = format!(
        "\x1b_Ga=T,U=1,f=32,t=t,s={width},v={height},i={id},c={cols},\
         r={rows},q=1;{payload}\x1b\\"
    );
    Ok(command.into_bytes().into())
}

/// `img`'s pixels `xs` × `ys`, row after row, transparent where they reach
/// past it, zlib-compressed as they are read: no copy of them is made.
fn compressed(
    img: &RgbaImage,
    xs: Range<usize>,
    ys: Range<usize>,
) -> Vec<u8> {
    // Level 6 of zlib-rs: about as fast as level 1 of the miniz backend it
    // replaced, and a third the bytes for a page of text (images are sent
    // again whenever the view changes size, over SSH too).
    let mut z = ZlibEncoder::new(Vec::new(), Compression::new(6));
    RawPixels { img, xs, ys }
        .write_to(&mut z)
        .expect("writing to a Vec");
    z.finish().expect("writing to a Vec")
}

/// The commands that send `compressed` (zlib data) base64-encoded, in
/// chunks of at most [`CHUNK`] base64 bytes: the first chunk's command has
/// `first` keys, the others `more`, each then its `m=` (whether more
/// chunks follow). Both end in a comma, or are empty. Written in place, at
/// their exact length.
fn commands(first: &str, more: &str, compressed: &[u8]) -> Arc<[u8]> {
    /// Raw bytes that encode to exactly one chunk of base64.
    const RAW: usize = CHUNK / 4 * 3;
    // ESC _ G, the keys, `m=N;`, then ESC \ after the chunk.
    let around = |keys: &str| keys.len() + 9;
    let pieces = compressed.len().div_ceil(RAW).max(1);
    let base64 = base64::encoded_len(compressed.len(), true)
        .expect("a picture in memory");
    let len = base64 + around(first) + (pieces - 1) * around(more);
    let mut out: Arc<[u8]> = std::iter::repeat_n(0, len).collect();
    let buf = Arc::get_mut(&mut out).expect("not shared yet");
    let mut at = 0;
    let mut keys = first;
    // A zlib stream is never empty, so there is always at least one chunk.
    for (n, piece) in compressed.chunks(RAW).enumerate() {
        let more_follow = if n + 1 < pieces { "1" } else { "0" };
        let parts: [&[u8]; 5] = [
            b"\x1b_G",
            keys.as_bytes(),
            b"m=",
            more_follow.as_bytes(),
            b";",
        ];
        for part in parts {
            put(buf, &mut at, part);
        }
        at += STANDARD
            .encode_slice(piece, &mut buf[at..])
            .expect("room made for it");
        put(buf, &mut at, b"\x1b\\");
        keys = more;
    }
    debug_assert_eq!(at, len);
    out
}

/// Copies `bytes` into `buf` at `*at`, and moves `*at` past them.
fn put(buf: &mut [u8], at: &mut usize, bytes: &[u8]) {
    buf[*at..*at + bytes.len()].copy_from_slice(bytes);
    *at += bytes.len();
}

/// Asks whether the terminal holds an image of `size` (width, height)
/// pixels: transmits one that large, all zeros, as image `id`, stored and
/// not shown (`a=t`), answered either way (`q=0`). It is made without
/// holding its pixels.
pub fn kitty_store_query(id: u32, size: (u32, u32)) -> Vec<u8> {
    let (width, height) = size;
    let keys = format!("a=t,f=32,o=z,s={width},v={height},i={id},q=0,");
    let bytes = u64::from(width) * u64::from(height) * 4;
    commands(&keys, "", &zlib_zeros(bytes)).to_vec()
}

/// `len` zero bytes as zlib data, made from one short run of zeros
/// compressed once and repeated.
fn zlib_zeros(len: u64) -> Vec<u8> {
    /// The zeros compressed once and repeated.
    const PIECE: usize = 1_000_000;
    let zeros = vec![0; PIECE.min(usize::try_from(len).unwrap_or(PIECE))];
    let whole = len / PIECE as u64;
    let rest = (len % PIECE as u64) as usize;
    // The zlib header: deflate, a 32 KiB window, the default level.
    let mut out = vec![0x78, 0x9c];
    if whole > 0 {
        let piece = deflated(&zeros);
        for _ in 0..whole {
            out.extend_from_slice(&piece);
        }
    }
    if rest > 0 {
        out.extend_from_slice(&deflated(&zeros[..rest]));
    }
    // An empty last block ends the deflate data.
    out.extend_from_slice(&[0x03, 0x00]);
    // The Adler-32 of zeros: its first sum stays 1, so its second counts
    // the bytes, modulo 65,521.
    let adler = ((len % 65_521) as u32) << 16 | 1;
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

/// `bytes` as raw deflate blocks, none marked last, ending on a whole byte
/// and referring to nothing before them, so they can follow any others.
fn deflated(bytes: &[u8]) -> Vec<u8> {
    let mut z = Compress::new(Compression::new(6), false);
    let mut out = Vec::with_capacity(4096);
    loop {
        let read = z.total_in() as usize;
        z.compress_vec(&bytes[read..], &mut out, FlushCompress::Full)
            .expect("compressing into memory");
        // Room left over says the flush is complete.
        if z.total_in() as usize == bytes.len() && out.len() < out.capacity()
        {
            return out;
        }
        out.reserve(out.capacity());
    }
}

/// Deletes the image with this id and frees its data.
pub fn kitty_delete(id: u32) -> Vec<u8> {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\").into_bytes()
}

/// A query for graphics support: a 1x1 RGB image with id 31 that is only
/// asked about, never shown. A supporting terminal answers with an `OK`
/// reply.
pub fn kitty_query() -> &'static [u8] {
    b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\"
}

/// Whether a kitty graphics reply (its payload, the bytes after the `G`)
/// says yes to [`kitty_query`]: an `OK` about image 31. An error, or a
/// reply about another image, is no.
pub fn kitty_query_ok(payload: &[u8]) -> bool {
    kitty_reply(payload).is_some_and(|reply| reply.id == 31 && reply.ok)
}

/// Whether a cell's text is a placeholder: its foreground colour names an
/// image, so nothing may change that cell's colours.
pub fn is_placeholder(symbol: &str) -> bool {
    symbol.starts_with(PLACEHOLDER)
}

/// The placeholder cells of one placement, built once and read per cell.
///
/// Each cell holds U+10EEEE followed by a diacritic naming its row and one
/// naming its column. Drawn in the colour from [`KittyCells::colour`], the
/// terminal shows the matching part of the image there. Only 297 rows and
/// 297 columns can be named; [`KittyImage`] tiles larger images.
pub struct KittyCells {
    id: u32,
    cols: u16,
    rows: u16,
    text: String,
    /// Start of each cell's text in `text`, row-major, plus a final end.
    starts: Vec<u32>,
}

impl KittyCells {
    /// Cells for a placement `cols` by `rows` cells large, tied to image
    /// `id`. Rows and columns beyond the 297th are left blank.
    pub fn new(id: u32, cols: u16, rows: u16) -> Self {
        let cols = cols.min(TILE_CELLS);
        let rows = rows.min(TILE_CELLS);
        let mut text = String::new();
        let mut starts =
            Vec::with_capacity(usize::from(cols) * usize::from(rows) + 1);
        for row in 0..rows {
            for col in 0..cols {
                starts.push(
                    u32::try_from(text.len())
                        .expect("a few hundred KiB at most"),
                );
                text.push(PLACEHOLDER);
                text.push(DIACRITICS[usize::from(row)]);
                text.push(DIACRITICS[usize::from(col)]);
            }
        }
        starts.push(
            u32::try_from(text.len()).expect("a few hundred KiB at most"),
        );
        KittyCells {
            id,
            cols,
            rows,
            text,
            starts,
        }
    }

    /// The text of the cell at `row`, `col`; empty outside the placement.
    // Inlined into the loop that draws a picture's cells, which reaches it
    // two ways (an image's cells and those of one placed anew):
    // `frame/pages_scroll_120x40` ran a third slower with it called.
    #[inline]
    pub fn symbol(&self, row: u16, col: u16) -> &str {
        if row >= self.rows || col >= self.cols {
            return "";
        }
        let n = usize::from(row) * usize::from(self.cols) + usize::from(col);
        &self.text[self.starts[n] as usize..self.starts[n + 1] as usize]
    }

    /// The foreground colour that ties the cells to the image: its id as RGB.
    pub fn colour(&self) -> Color {
        Color::Rgb((self.id >> 16) as u8, (self.id >> 8) as u8, self.id as u8)
    }
}

struct Tile {
    transmit: Arc<[u8]>,
    cells: KittyCells,
    /// The pixels of the picture it holds: past the picture's edges, the
    /// transparent padding.
    xs: Range<usize>,
    ys: Range<usize>,
}

/// An image prepared for kitty: split into tiles of at most
/// [`KittyImage::tile_cells`] cells (297 by 297 at most, the most one id can
/// address, and fewer where that many would pass [`MAX_SIDE_PX`]), each
/// transmitted under its own id, with the placeholder cells to draw any
/// cell of the whole image.
pub struct KittyImage {
    first_id: u32,
    /// The size of the picture it was made from.
    own: (u32, u32),
    cols: u16,
    rows: u32,
    /// The cells of a whole tile: columns and rows.
    tile: (u16, u16),
    tiles_across: usize,
    /// Row-major: left to right, then top to bottom.
    tiles: Vec<Tile>,
    /// Its commands go through tmux to the terminal outside.
    through_tmux: bool,
    /// For an image of one tile, which its frames can be added to: the
    /// size of the picture it was made from, and the pixels of it the tile
    /// holds.
    whole: Option<Whole>,
}

/// The one tile of an image: where it lies on the picture.
struct Whole {
    /// The picture's own size, which every frame has too.
    size: (u32, u32),
    xs: Range<usize>,
    ys: Range<usize>,
}

impl KittyImage {
    /// Prepares `img`, which covers `cols` by `rows` cells of `cell_px`
    /// (width, height) pixels each. Tiles take ids `first_id`, `first_id +
    /// 1`, and so on, in row-major order; all must be between 1 and 2^24 - 1.
    /// Each tile is cropped from the pixels at exact cell boundaries and has
    /// exactly the pixels of its cells: where the image ends inside its last
    /// cells, the last tiles are padded with transparent pixels (a terminal
    /// fits a tile into its cells keeping its proportions, so a shorter one
    /// would leave a gap).
    pub fn new(
        first_id: u32,
        img: &RgbaImage,
        cell_px: (u16, u16),
        cols: u16,
        rows: u32,
    ) -> Result<Self, KittyError> {
        Self::scaled(
            first_id,
            img,
            (img.width, img.height),
            cell_px,
            cols,
            rows,
        )
    }

    /// Like [`KittyImage::new`] for an image the terminal shows at
    /// `shown_px` pixels, larger than its own: each tile is cropped from the
    /// pixels in proportion, where its cells fall on the image as shown
    /// (padded past its edge the same way), and the terminal enlarges it.
    /// Fails with `Empty` when `shown_px` is zero.
    pub fn scaled(
        first_id: u32,
        img: &RgbaImage,
        shown_px: (u32, u32),
        cell_px: (u16, u16),
        cols: u16,
        rows: u32,
    ) -> Result<Self, KittyError> {
        let sent = Self::scaled_by(
            first_id,
            img,
            shown_px,
            cell_px,
            cols,
            rows,
            Transfer::Direct,
        );
        sent.map_err(|e| match e {
            SendError::Kitty(e) => e,
            SendError::Io(_) => {
                unreachable!("sent directly, nothing is written")
            }
        })
    }

    /// Like [`KittyImage::scaled`], each tile's pixels going to the
    /// terminal as `transfer` says. Through files, each tile is written
    /// in turn, in tile order; the first that can't be (or whose path is
    /// too long for one command) fails it with its error, and the files
    /// written before it are the caller's to delete.
    ///
    /// No tile is wider or taller than [`MAX_SIDE_PX`] as long as `img` is
    /// no larger either way than `shown_px`: a tile holds its share of
    /// `img`, at most as many pixels as its cells show.
    pub fn scaled_by(
        first_id: u32,
        img: &RgbaImage,
        shown_px: (u32, u32),
        cell_px: (u16, u16),
        cols: u16,
        rows: u32,
        mut transfer: Transfer<'_>,
    ) -> Result<Self, SendError> {
        check_id(first_id)?;
        check_pixels(img)?;
        if cols == 0 || rows == 0 || cell_px.0 == 0 || cell_px.1 == 0 {
            return Err(KittyError::Empty.into());
        }
        if shown_px.0 == 0 || shown_px.1 == 0 {
            return Err(KittyError::Empty.into());
        }
        let tile = Self::tile_cells(cell_px);
        let (wide, tall) = (u32::from(tile.0), u32::from(tile.1));
        let across = u32::from(cols).div_ceil(wide);
        let down = rows.div_ceil(tall);
        let count = u64::from(across) * u64::from(down);
        if u64::from(first_id) + count - 1 > u64::from(MAX_ID) {
            return Err(KittyError::BadId.into());
        }
        let at_x = |n: u32| cell_edge(n, cell_px.0, shown_px.0, img.width);
        let at_y = |n: u32| cell_edge(n, cell_px.1, shown_px.1, img.height);
        // Every tile must start on the picture: the last ones start
        // furthest along. Checked before any tile is written.
        if at_x((across - 1) * wide) >= img.width as usize
            || at_y((down - 1) * tall) >= img.height as usize
        {
            return Err(KittyError::TooSmall.into());
        }

        let mut tiles = Vec::with_capacity(count as usize);
        let whole = (count == 1).then(|| Whole {
            size: (img.width, img.height),
            xs: 0..at_x(u32::from(cols)),
            ys: 0..at_y(rows),
        });
        for tr in 0..down {
            for tc in 0..across {
                let (c0, r0) = (tc * wide, tr * tall);
                let c1 = (c0 + wide).min(u32::from(cols));
                let r1 = (r0 + tall).min(rows);
                // Transparent where the tile reaches past the image.
                let xs = at_x(c0)..at_x(c1);
                let ys = at_y(r0)..at_y(r1);
                let id = first_id + tr * across + tc;
                let (tile_cols, tile_rows) =
                    ((c1 - c0) as u16, (r1 - r0) as u16);
                let transmit = match &mut transfer {
                    Transfer::Direct => transmit_pixels(
                        id,
                        img,
                        xs.clone(),
                        ys.clone(),
                        tile_cols,
                        tile_rows,
                    ),
                    Transfer::Files(write) => {
                        let pixels = RawPixels {
                            img,
                            xs: xs.clone(),
                            ys: ys.clone(),
                        };
                        let path = write(&pixels).map_err(SendError::Io)?;
                        transmit_file(
                            id,
                            pixels.size(),
                            tile_cols,
                            tile_rows,
                            &path,
                        )
                        .map_err(SendError::Io)?
                    }
                    Transfer::Later => Arc::from([]),
                };
                tiles.push(Tile {
                    transmit,
                    cells: KittyCells::new(id, tile_cols, tile_rows),
                    xs,
                    ys,
                });
            }
        }
        Ok(KittyImage {
            first_id,
            own: (img.width, img.height),
            cols,
            rows,
            tile,
            tiles_across: across as usize,
            tiles,
            through_tmux: false,
            whole,
        })
    }

    /// The command that sends frame `n` of the image's animation (0 is the
    /// first, which takes the place of the image's own pixels): `frame`'s
    /// pixels, cut and padded as the image's were, to show for its delay.
    /// Each frame is a command of its own, sent after the image, then
    /// [`KittyImage::play`]. A terminal without kitty's animations keeps
    /// showing the image; the command is quiet, so it says nothing back.
    ///
    /// Fails with `Tiled` for an image of more than one tile (more cells a
    /// side than [`KittyImage::tile_cells`] gives), and `PixelLength` for a
    /// frame that is not the size of the picture the image was made from.
    pub fn frame(
        &self,
        n: u32,
        frame: &AnimationFrame,
    ) -> Result<Arc<[u8]>, KittyError> {
        let whole = self.whole.as_ref().ok_or(KittyError::Tiled)?;
        check_pixels(&frame.image)?;
        if (frame.image.width, frame.image.height) != whole.size {
            return Err(KittyError::PixelLength);
        }
        let id = self.first_id;
        let (w, h) = (whole.xs.len(), whole.ys.len());
        let delay = frame.delay_ms.max(1);
        let edit = if n == 0 { "r=1," } else { "" };
        let keys = format!(
            "a=f,{edit}i={id},f=32,s={w},v={h},o=z,X=1,z={delay},q=2,"
        );
        let pixels =
            compressed(&frame.image, whole.xs.clone(), whole.ys.clone());
        let command = commands(&keys, "a=f,q=2,", &pixels);
        Ok(if self.through_tmux {
            crate::tmux_wrap(&command).into()
        } else {
            command
        })
    }

    /// The command that plays the frames sent, as many times as `loops`
    /// says (kitty counts one more: 1 is for ever, n + 1 is n times).
    pub fn play(&self, loops: Loops) -> Vec<u8> {
        let id = self.first_id;
        let plays = match loops {
            Loops::Forever => 1,
            Loops::Times(n) => n.get().saturating_add(1),
        };
        self.passed_on(
            format!("\x1b_Ga=a,i={id},s=3,v={plays},q=2\x1b\\").into_bytes(),
        )
    }

    /// Stops the image's animation on `frame` (1 is the first), which it
    /// shows from then on.
    pub fn stop_at(&self, frame: u32) -> Vec<u8> {
        let id = self.first_id;
        self.passed_on(
            format!("\x1b_Ga=a,i={id},s=1,c={frame},q=2\x1b\\").into_bytes(),
        )
    }

    /// `commands` as they go to the terminal: through tmux when the image
    /// does.
    fn passed_on(&self, commands: Vec<u8>) -> Vec<u8> {
        if self.through_tmux {
            crate::tmux_wrap(&commands)
        } else {
            commands
        }
    }

    /// The image as it goes through tmux to the terminal outside: each
    /// tile's transmission wrapped by [`tmux_wrap`](crate::tmux_wrap) once,
    /// here, and held that way, so sending it again copies nothing; its
    /// deletion is wrapped too. The cells stay as they are: tmux shows them
    /// as text.
    #[must_use]
    pub fn through_tmux(mut self) -> KittyImage {
        if !self.through_tmux {
            for tile in &mut self.tiles {
                tile.transmit = crate::tmux_wrap(&tile.transmit).into();
            }
            self.through_tmux = true;
        }
        self
    }

    /// Its size in cells: columns and rows.
    pub fn cells(&self) -> (u16, u32) {
        (self.cols, self.rows)
    }

    /// The commands that place the image anew over `cols` by `rows`
    /// cells, its pixels kept: its placements are deleted (`a=d,d=i`, which
    /// keeps its data), and a virtual placement that large is made, which
    /// the terminal fits the pixels into, keeping their shape. Through
    /// tmux after [`KittyImage::through_tmux`]. `None` for an image of
    /// more than one tile: a placement shows a whole image, so a tile
    /// placed anew would show over cells meant for the whole picture.
    pub fn replaced(&self, cols: u16, rows: u32) -> Option<Arc<[u8]>> {
        let [tile] = &self.tiles[..] else {
            return None;
        };
        let id = tile.cells.id;
        let commands = format!(
            "\x1b_Ga=d,d=i,i={id},q=2\x1b\\\x1b_Ga=p,U=1,i={id},c={cols},\
             r={rows},q=2\x1b\\"
        );
        Some(self.passed_on(commands.into_bytes()).into())
    }

    /// The most cells a tile holds in cells of `cell_px` (width, height)
    /// pixels, columns and rows: as many as one id can address, 297, or as
    /// fit within [`MAX_SIDE_PX`] pixels, and one at least.
    pub fn tile_cells(cell_px: (u16, u16)) -> (u16, u16) {
        let side = |cell: u16| {
            let fit = MAX_SIDE_PX / u32::from(cell.max(1));
            fit.clamp(1, u32::from(TILE_CELLS)) as u16
        };
        (side(cell_px.0), side(cell_px.1))
    }

    /// How many ids an image `cols` by `rows` cells large, in cells of
    /// `cell_px`, takes: one per tile.
    pub fn ids_for(cols: u16, rows: u32, cell_px: (u16, u16)) -> u32 {
        let (wide, tall) = Self::tile_cells(cell_px);
        u32::from(cols).div_ceil(u32::from(wide)).max(1)
            * rows.div_ceil(u32::from(tall)).max(1)
    }

    /// The bytes a terminal holds for the image of a picture `drawn`
    /// pixels large, shown `shown` pixels large over `cols` by `rows` cells
    /// of `cell_px`: four a pixel of all its tiles, their padding included.
    /// 0 when `shown` is zero either way.
    pub fn stored_bytes_for(
        drawn: (u32, u32),
        shown: (u32, u32),
        cell_px: (u16, u16),
        cols: u16,
        rows: u32,
    ) -> u64 {
        if shown.0 == 0 || shown.1 == 0 {
            return 0;
        }
        let width = cell_edge(u32::from(cols), cell_px.0, shown.0, drawn.0);
        let height = cell_edge(rows, cell_px.1, shown.1, drawn.1);
        (width as u64)
            .saturating_mul(height as u64)
            .saturating_mul(4)
    }

    /// The bytes a terminal holds for this image (see
    /// [`KittyImage::stored_bytes_for`]).
    pub fn stored_bytes(&self) -> u64 {
        let held =
            |tile: &Tile| tile.xs.len() as u64 * tile.ys.len() as u64 * 4;
        self.tiles.iter().map(held).sum()
    }

    /// One transmission per tile, in row-major tile order (empty for an
    /// image prepared to be sent later, see [`Transfer::Later`]).
    pub fn transmit(&self) -> impl Iterator<Item = &[u8]> {
        self.tiles.iter().map(|t| &*t.transmit)
    }

    /// The same transmissions, shared rather than copied.
    pub fn transmissions(&self) -> impl Iterator<Item = Arc<[u8]>> + '_ {
        self.tiles.iter().map(|t| Arc::clone(&t.transmit))
    }

    /// Every tile's transmission anew through files, `img` being the
    /// picture the image was made from: for sending it again once the
    /// terminal deleted the files it read. `write` writes each tile's
    /// pixels to a new file and gives its path, in tile order; they come
    /// as [`Transfer::Files`] sends them (through tmux when the image goes
    /// through it). Fails with `write`'s first error, or `InvalidInput`
    /// for another picture or a path too long for one command; the files
    /// written before are the caller's to delete.
    pub fn transmissions_through_files(
        &self,
        img: &RgbaImage,
        write: &mut dyn FnMut(&RawPixels<'_>) -> io::Result<Vec<u8>>,
    ) -> io::Result<Vec<Arc<[u8]>>> {
        if (img.width, img.height) != self.own || check_pixels(img).is_err() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not the picture the image was made from",
            ));
        }
        let mut sent = Vec::with_capacity(self.tiles.len());
        for tile in &self.tiles {
            let pixels = RawPixels {
                img,
                xs: tile.xs.clone(),
                ys: tile.ys.clone(),
            };
            let path = write(&pixels)?;
            let cells = &tile.cells;
            let command = transmit_file(
                cells.id,
                pixels.size(),
                cells.cols,
                cells.rows,
                &path,
            )?;
            sent.push(if self.through_tmux {
                crate::tmux_wrap(&command).into()
            } else {
                command
            });
        }
        Ok(sent)
    }

    /// Deletes every tile of the image (through tmux, after
    /// [`KittyImage::through_tmux`]).
    pub fn delete(&self) -> Vec<u8> {
        let delete: Vec<u8> = (0..self.tiles.len() as u32)
            .flat_map(|i| kitty_delete(self.first_id + i))
            .collect();
        self.passed_on(delete)
    }

    /// The placeholder text and foreground colour for the cell at `row`,
    /// `col` of the whole image; empty text outside it.
    pub fn cell(&self, row: u32, col: u16) -> (&str, Color) {
        if row >= self.rows || col >= self.cols {
            return ("", Color::Reset);
        }
        let (wide, tall) = (self.tile.0, u32::from(self.tile.1));
        let tile = &self.tiles[(row / tall) as usize * self.tiles_across
            + usize::from(col / wide)];
        (
            tile.cells.symbol((row % tall) as u16, col % wide),
            tile.cells.colour(),
        )
    }
}
