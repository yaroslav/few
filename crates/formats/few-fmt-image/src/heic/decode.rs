//! Decoding a HEIC picture with heic-rs, a step at a time, so that few
//! decides what heic-rs would otherwise decide for it:
//!
//! - what decoding takes, worked out from the file's description and its
//!   pictures' sequence parameter sets before anything is decoded (heic-rs
//!   makes room for the pictures their parameter sets describe, whatever
//!   the description says);
//! - what reading an item's data takes, from its extents, before heic-rs
//!   reads it: heic-rs puts every extent of an item together, and an extent
//!   of length 0 is all of what it lies in, so a small file could ask for
//!   gigabytes. The extents the description lists are counted before
//!   heic-rs reads the description at all (it keeps 24 bytes for each, and
//!   an extent may take no room in the file);
//! - the colours: the file's colour description (a grid's own, else its
//!   tiles'), else the one its stream carries, else BT.601 at limited
//!   range (H.265's reading of a stream that says nothing), an unspecified
//!   matrix being BT.601. That is how libheif and macOS read them, and how
//!   an iPhone's photos (which describe their colours with an ICC profile
//!   only, their stream saying BT.601 at full range) are read; heic-rs's
//!   own decoding reads them so too, but where neither the file nor its
//!   stream says, it takes BT.709 at limited range;
//! - `imir` as libheif and libavif read it, and as few reads AVIF's: 0
//!   swaps top and bottom, 1 left and right. heic-rs reads it the other way
//!   round.
//!
//! The picture is cut, turned and mirrored as its `clap`, `irot` and `imir`
//! properties say, in their order. Its Exif orientation, which in an
//! iPhone's photos says the same turn again, is never applied.

use std::io::{Read, Seek, SeekFrom};

use few_doc::ImageError;
use heic_rs::context::Context;
use heic_rs::hevc::{self, Frame};
use heic_rs::meta::iloc::Construction;
use heic_rs::meta::iref::{RefKind, targets};
use heic_rs::props::colr::{MatrixCoefficients, Nclx, Range};
use heic_rs::props::simple::Mirror;
use heic_rs::props::{ItemProps, Transform};
use heic_rs::{Error, Image, PixelLayout, color, grid, transform};

use super::description;
use super::sps::{self, Signal, Sps};
use crate::avif::boxes::{cut_short, damaged};
use crate::avif::container;
use crate::bytes::Bytes;
use crate::source::{
    MAX_DECODE_BYTES, MAX_SIDE_PX, drawing_bytes, too_large,
};

/// The most tiles a grid may have: a picture as large as few shows, in
/// tiles of 256 by 256 pixels. (heic-rs looks each tile's properties up
/// among every item's, so many more would take long.)
const MAX_TILES: usize = 4096;

/// How much of a grid's own description says its picture's size: its
/// version and flags, rows and columns, and the size in 16 or 32 bits each
/// way.
const GRID_BYTES: usize = 12;

/// What decoding or drawing takes besides the pictures, the file and the
/// copies of an item's data: the decoder's tables and the like.
const WORKING_BYTES: u64 = 1024 * 1024;

/// The most pixels heic-rs may make a picture of: no side is longer than
/// few shows.
const MAX_PIXELS: u64 = MAX_SIDE_PX as u64 * MAX_SIDE_PX as u64;

/// Why a file's plan or picture could not be had.
pub(super) enum Failure {
    /// What was to be read lies past the bytes there were.
    CutShort,
    /// For this reason.
    Said(ImageError),
}

impl Failure {
    pub(super) fn reason(self) -> ImageError {
        match self {
            Failure::CutShort => cut_short(),
            Failure::Said(reason) => reason,
        }
    }
}

impl From<ImageError> for Failure {
    fn from(reason: ImageError) -> Failure {
        Failure::Said(reason)
    }
}

/// A failure of the file's description: cut short, something heic-rs
/// doesn't do (an overlay, say), or else damaged.
fn described(e: Error) -> Failure {
    match e {
        Error::Truncated(_) => Failure::CutShort,
        Error::PixelLimit { .. } => Failure::Said(too_large()),
        Error::Unsupported(_) => Failure::Said(another_kind()),
        _ => Failure::Said(damaged()),
    }
}

/// A failure while decoding the pictures (a stream that ends early
/// included: its item's data was all there).
fn undecoded(e: Error) -> ImageError {
    match e {
        Error::PixelLimit { .. } => too_large(),
        Error::Unsupported(_) => another_kind(),
        _ => undecodable(),
    }
}

fn another_kind() -> ImageError {
    ImageError("few can't read this kind of HEIC file".to_owned())
}

fn undecodable() -> ImageError {
    ImageError("its HEVC data could not be decoded".to_owned())
}

/// What decoding a file takes, and the picture it makes.
pub(super) struct Plan {
    /// The size as shown: as described, cut and turned.
    pub(super) shown: (u32, u32),
    /// The size it claims: as shown, or that of a picture it is made of
    /// that is longer than few shows.
    pub(super) claimed: (u32, u32),
    /// Whether a side of the picture, or of a picture it is made of, is
    /// longer than few shows.
    too_wide: bool,
    /// The most bytes held at once while decoding.
    decode_bytes: u64,
    /// The colours the stream of its first picture describes.
    signal: Option<Signal>,
}

impl Plan {
    /// The plan for the file `file_len` long, from all of it (`file`, with
    /// `rest` none), or (when it opens) from its start up to the end of its
    /// description (`file`) and, when a grid gives its size nowhere else,
    /// the first bytes of the grid's own description, read from `rest`.
    ///
    /// # Errors
    /// When the description or a picture's parameter sets are damaged or
    /// lie past `file`, or the picture is in too many tiles.
    pub(super) fn of(
        file: &[u8],
        file_len: u64,
        rest: Option<&Bytes>,
    ) -> Result<Plan, Failure> {
        let ctx = opened(file)?;
        let id = ctx.meta.primary;
        let p = ctx.props(id).map_err(described)?;
        // The pictures first: they count the data of a grid's description
        // before it is read.
        let colour = Pictures::of(&ctx, file_len, id, &p, rest)?;
        let alpha = match ctx.alpha_item(id).map_err(described)? {
            Some(alpha) => Some(Pictures::of(
                &ctx,
                file_len,
                alpha,
                &ctx.props(alpha).map_err(described)?,
                rest,
            )?),
            None => None,
        };
        // The size as coded, as heic-rs works it out: `ispe`, else a grid's
        // own size, else what the picture's stream says.
        let (w, h) = match (p.ispe, colour.canvas > 0) {
            (Some(ispe), _) => (ispe.width, ispe.height),
            (None, true) => colour.output,
            (None, false) => ctx.coded_size(id, &p).map_err(described)?,
        };
        let shown = transform::transformed_size(w, h, &p.transforms)
            .map_err(described)?;
        let sizes = [shown, colour.output, colour.largest]
            .into_iter()
            .chain(alpha.iter().flat_map(|a| [a.output, a.largest]));
        let too_wide = sizes
            .clone()
            .find(|&(w, h)| w > MAX_SIDE_PX || h > MAX_SIDE_PX);
        // What is said of a picture too large to show: a side too long, or
        // else the first picture with more pixels than may be decoded.
        let claimed = too_wide
            .or_else(|| {
                sizes
                    .clone()
                    .find(|&size| area(size) * 4 > MAX_DECODE_BYTES)
            })
            .unwrap_or(shown);
        // Decoding holds the file, what reading items' data takes, and
        // then, one after another: the colour pictures as they are decoded
        // (a grid's tiles put together after), the transparency's the same
        // way, the RGBA picture made of them, and a copy of it when it is
        // cut or turned. The RGBA picture is counted at least as large as
        // the description says, so a claim never gets past the plan.
        let held = file_len
            .saturating_add(colour.reading)
            .saturating_add(alpha.as_ref().map_or(0, |a| a.reading))
            .saturating_add(WORKING_BYTES);
        let rgba = area(colour.output).max(area((w, h))).saturating_mul(4);
        let alpha_kept = alpha.as_ref().map_or(0, Pictures::kept);
        let steps = [
            colour.decoding(),
            colour
                .kept()
                .saturating_add(alpha.as_ref().map_or(0, Pictures::decoding)),
            colour
                .kept()
                .saturating_add(alpha_kept)
                .saturating_add(rgba),
            rgba.saturating_mul(2),
        ];
        let pictures = with_margin(steps.into_iter().max().unwrap_or(0));
        Ok(Plan {
            shown,
            claimed,
            too_wide: too_wide.is_some(),
            decode_bytes: held.saturating_add(pictures),
            signal: colour.signal,
        })
    }

    /// The most bytes held at once while decoding the picture and, when a
    /// size is given, drawing it at that size.
    pub(super) fn bytes(&self, target: Option<(u32, u32)>) -> u64 {
        let drawing = target.map_or(0, |target| {
            with_margin(drawing_bytes(self.shown, target))
                .saturating_add(WORKING_BYTES)
        });
        self.decode_bytes.max(drawing)
    }

    /// Whether the picture, drawn at `target` when given, takes more than
    /// few allows.
    pub(super) fn too_large(&self, target: Option<(u32, u32)>) -> bool {
        self.too_wide || self.bytes(target) > MAX_DECODE_BYTES
    }
}

/// The coded pictures one item is made of: itself, or a grid's tiles.
struct Pictures {
    /// The picture they make: the grid's, or the item's as coded.
    output: (u32, u32),
    /// The largest of them.
    largest: (u32, u32),
    /// All of them, decoded.
    frames: u64,
    /// The most one takes while it is decoded.
    working: u64,
    /// The grid's picture, put together; none for a single picture.
    canvas: u64,
    /// What reading their data takes at most at once: the grid's
    /// description, and for a coded picture what [`reading`] counts.
    reading: u64,
    /// The colours the first one's stream describes.
    signal: Option<Signal>,
}

impl Pictures {
    /// The coded pictures of item `id` (whose properties are `p`) in the
    /// file `file_len` long, their data counted before any of it is read.
    ///
    /// # Errors
    /// The file is damaged when an item's data is put together from more
    /// than what it lies in (see [`item_bytes`]), the pictures' data
    /// together is more than the file holds, or a grid names a tile twice.
    fn of(
        ctx: &Context<'_>,
        file_len: u64,
        id: u32,
        p: &ItemProps<'_>,
        rest: Option<&Bytes>,
    ) -> Result<Pictures, Failure> {
        // A single picture's data, or the grid's description.
        let own = item_bytes(ctx, file_len, id)?;
        let Some(Grid { output, tiles }) = grid_of(ctx, id, p, rest)? else {
            let sps = stream(p)?;
            return Ok(Pictures {
                output: sps.size,
                largest: sps.size,
                frames: sps.planes(),
                working: sps.working(),
                canvas: 0,
                reading: reading(own, sps.size),
                signal: sps.signal,
            });
        };
        if tiles.len() > MAX_TILES {
            return Err(ImageError(
                "the picture is in too many tiles".to_owned(),
            )
            .into());
        }
        let mut named = std::collections::HashSet::with_capacity(tiles.len());
        if !tiles.iter().all(|&tile| named.insert(tile)) {
            return Err(damaged().into());
        }
        let mut pictures = Pictures {
            output,
            largest: (0, 0),
            frames: 0,
            working: 0,
            canvas: 0,
            reading: 0,
            signal: None,
        };
        let (mut data, mut most_reading) = (own, 0);
        for (i, &tile) in tiles.iter().enumerate() {
            let bytes = item_bytes(ctx, file_len, tile)?;
            data = data.saturating_add(bytes);
            if data > file_len {
                return Err(damaged().into());
            }
            let sps = stream(&ctx.props(tile).map_err(described)?)?;
            most_reading = most_reading.max(reading(bytes, sps.size));
            if i == 0 {
                pictures.signal = sps.signal;
                pictures.canvas = Sps {
                    size: pictures.output,
                    ..sps
                }
                .planes();
            }
            if area(sps.size) > area(pictures.largest) {
                pictures.largest = sps.size;
            }
            pictures.frames = pictures.frames.saturating_add(sps.planes());
            pictures.working = pictures.working.max(sps.working());
        }
        pictures.reading = own.saturating_add(most_reading);
        Ok(pictures)
    }

    /// The most held while they are decoded and put together.
    fn decoding(&self) -> u64 {
        self.frames.saturating_add(self.working.max(self.canvas))
    }

    /// What is held once they are: the grid's picture, or the one picture.
    fn kept(&self) -> u64 {
        if self.canvas > 0 {
            self.canvas
        } else {
            self.frames
        }
    }
}

/// The largest picture the sequence parameter sets of an item's stream
/// describe, with the first one's colours.
fn stream(p: &ItemProps<'_>) -> Result<Sps, Failure> {
    let hvcc = p.hvcc.as_ref().ok_or_else(undecodable)?;
    let mut largest: Option<Sps> = None;
    for nal in hvcc.parameter_sets() {
        if !sps::is_sps(nal) {
            continue;
        }
        let sps = sps::read(nal).ok_or_else(undecodable)?;
        largest = Some(match largest {
            Some(first) if area(first.size) >= area(sps.size) => first,
            Some(first) => Sps {
                signal: first.signal,
                ..sps
            },
            None => sps,
        });
    }
    Ok(largest.ok_or_else(undecodable)?)
}

fn area((w, h): (u32, u32)) -> u64 {
    u64::from(w) * u64::from(h)
}

/// The most NAL units a coded picture `size` large may come in: a slice for
/// each block of 16 by 16 (a coding tree block is no smaller), and 64 more.
fn most_units((w, h): (u32, u32)) -> u64 {
    u64::from(w.div_ceil(16)) * u64::from(h.div_ceil(16)) + 64
}

/// The most emulation prevention sequences (00 00 03, whose 03 a decoder
/// takes out) a picture's data of `data` bytes may hold: a 64th of its
/// bytes, or 4096 when that is more. heic-rs notes where each one was, and
/// looks through those notes again for each entry point of a slice. Files
/// hold at most 203 in a picture (flat areas code to zeros).
fn most_sequences(data: u64) -> u64 {
    (data / 64).max(4096)
}

/// What heic-rs holds reading a coded picture `size` large from `data`
/// bytes, its lists counted as large as their doubling makes them: the
/// data put together from its pieces (three times, while it grows), its
/// slices' copy, the notes of the bytes taken out (4 bytes each, three
/// times), and for each unit 88 bytes (where it lies, twice, and the slice
/// it makes).
fn reading(data: u64, size: (u32, u32)) -> u64 {
    data.saturating_mul(4)
        .saturating_add(most_sequences(data).saturating_mul(12))
        .saturating_add(most_units(size).saturating_mul(88))
}

/// Whether `data` comes in NAL units heic-rs may keep: each after a length
/// of `prefix` bytes, within the data, at least 3 bytes long (a unit's
/// header and something), no more than `most`, and together holding no
/// more emulation prevention sequences than [`most_sequences`]. Walked
/// before heic-rs keeps anything for them.
fn units_fit(data: &[u8], prefix: usize, most: u64) -> bool {
    let (mut at, mut units, mut sequences) = (0, 0, 0u64);
    while at < data.len() {
        let Some(length) = data.get(at..at + prefix) else {
            return false;
        };
        let length = length
            .iter()
            .fold(0usize, |length, &b| length << 8 | usize::from(b));
        at += prefix;
        units += 1;
        if length < 3 || length > data.len() - at || units > most {
            return false;
        }
        // Counted as heic-rs takes them out: past the unit's header, a 03
        // after two zeros, which starts the count of zeros over.
        let mut zeros = 0;
        for &b in &data[at + 2..at + length] {
            if zeros >= 2 && b == 3 {
                sequences += 1;
                zeros = 0;
            } else {
                zeros = if b == 0 { zeros + 1 } else { 0 };
            }
        }
        at += length;
    }
    sequences <= most_sequences(data.len() as u64)
}

/// What a grid says of itself: the size of its picture, and its tiles.
struct Grid {
    output: (u32, u32),
    tiles: Vec<u32>,
}

/// Item `id`'s grid, when it is one, its properties being `p`.
///
/// From the whole file (`rest` none), as heic-rs reads it, its own
/// description read and checked against its tiles. From the file's
/// description alone, when it opens (`rest` the file's bytes): the tiles
/// its references list, and the size its `ispe` gives, else the one the
/// first bytes of its own description give. Nothing else is read then:
/// drawing reads the file and checks the rest.
fn grid_of(
    ctx: &Context<'_>,
    id: u32,
    p: &ItemProps<'_>,
    rest: Option<&Bytes>,
) -> Result<Option<Grid>, Failure> {
    let whole = |ctx: &Context<'_>| {
        Ok(ctx.grid(id).map_err(described)?.map(|(grid, tiles)| Grid {
            output: (grid.output_width, grid.output_height),
            tiles,
        }))
    };
    let Some(bytes) = rest else {
        return whole(ctx);
    };
    if !ctx.meta.item(id).ok_or_else(damaged)?.is_grid() {
        // A coded picture, or a derivation heic-rs refuses (an overlay):
        // neither reads anything.
        return whole(ctx);
    }
    let output = match p.ispe {
        Some(ispe) => (ispe.width, ispe.height),
        None => {
            let head = item_head(ctx, id, bytes, GRID_BYTES)?;
            let grid = grid::parse(&head).map_err(described)?;
            (grid.output_width, grid.output_height)
        }
    };
    let tiles = targets(&ctx.meta.refs, id, RefKind::Dimg).to_vec();
    Ok(Some(Grid { output, tiles }))
}

/// The first `max` bytes (or fewer) of item `id`'s data, its extents read
/// one after another from the file's `bytes` or from the description's
/// `idat`, as far as `max`.
fn item_head(
    ctx: &Context<'_>,
    id: u32,
    bytes: &Bytes,
    max: usize,
) -> Result<Vec<u8>, Failure> {
    let reason =
        |e: std::io::Error| Failure::Said(crate::source::io_failure(&e));
    let location = ctx.meta.location(id).ok_or_else(damaged)?;
    let mut head = Vec::with_capacity(max);
    let mut file = None;
    for extent in &location.extents {
        let wanted = (max - head.len()) as u64;
        if wanted == 0 {
            break;
        }
        let start = location
            .base_offset
            .checked_add(extent.offset)
            .ok_or_else(damaged)?;
        let length = match extent.length {
            0 => wanted,
            n => n.min(wanted),
        };
        match location.construction {
            Construction::Idat => {
                let idat = ctx.meta.idat.unwrap_or_default();
                let piece = usize::try_from(start)
                    .ok()
                    .and_then(|start| idat.get(start..))
                    .ok_or_else(damaged)?;
                head.extend_from_slice(
                    &piece[..piece.len().min(length as usize)],
                );
            }
            Construction::File => {
                let file = match &mut file {
                    Some(file) => file,
                    None => file.insert(bytes.open().map_err(reason)?),
                };
                file.seek(SeekFrom::Start(start)).map_err(reason)?;
                file.take(length).read_to_end(&mut head).map_err(reason)?;
            }
            Construction::Item => return Err(damaged().into()),
        }
    }
    Ok(head)
}

/// `pictures` bytes of pictures and a sixty-fourth of them more: what the
/// decoder and the resize keep besides the pictures they make grows with
/// them (measured on 24-megapixel photos at under a two-hundredth).
fn with_margin(pictures: u64) -> u64 {
    pictures.saturating_add(pictures / 64)
}

/// heic-rs's reading of the description of the file that starts with
/// `file`, once the description is known to be one heic-rs may read (see
/// `description.rs`).
fn opened(file: &[u8]) -> Result<Context<'_>, Failure> {
    let meta = container::meta_in(file).ok_or_else(damaged)?;
    description::readable(meta)?;
    Context::open(file).map_err(described)
}

/// How many bytes heic-rs puts together when it reads item `id`'s data:
/// its extents' lengths, an extent of length 0 running to the end of what
/// it lies in (the file, `file_len` long, or the description's `idat`).
/// Worked out before any of it is read. Of a file cut short, only what is
/// there counts: heic-rs refuses the rest when it gets to it.
///
/// # Errors
/// The file is damaged when the item is put together from other items, its
/// extents add up to more than what they lie in, or one lies past the end
/// of `idat`.
fn item_bytes(
    ctx: &Context<'_>,
    file_len: u64,
    id: u32,
) -> Result<u64, ImageError> {
    let location = ctx.meta.location(id).ok_or_else(damaged)?;
    let (within, in_file) = match location.construction {
        Construction::File => (file_len, true),
        Construction::Idat => {
            (ctx.meta.idat.map_or(0, |idat| idat.len() as u64), false)
        }
        Construction::Item => return Err(damaged()),
    };
    let mut total = 0u64;
    for extent in &location.extents {
        let start = location
            .base_offset
            .checked_add(extent.offset)
            .ok_or_else(damaged)?;
        let end = match extent.length {
            0 => within.max(start),
            n => start.checked_add(n).ok_or_else(damaged)?,
        };
        if end > within && !in_file {
            return Err(damaged());
        }
        total = total.saturating_add(end.min(within).saturating_sub(start));
        if total > within {
            return Err(damaged());
        }
    }
    Ok(total)
}

/// The picture in `file` (all of it), cut and turned as it says, made as
/// `plan` says.
///
/// # Errors
/// When it can't be decoded, or is not the size its description gives.
pub(super) fn picture(file: &[u8], plan: &Plan) -> Result<Image, ImageError> {
    let ctx = opened(file).map_err(Failure::reason)?;
    let id = ctx.meta.primary;
    let p = ctx.props(id).map_err(|e| described(e).reason())?;
    let declared =
        ctx.declared_nclx(id).map_err(|e| described(e).reason())?;
    let colour = composed(&ctx, id, &p)?;
    let alpha = match ctx.alpha_item(id).map_err(|e| described(e).reason())? {
        Some(alpha) => {
            let ap = ctx.props(alpha).map_err(|e| described(e).reason())?;
            let frame = composed(&ctx, alpha, &ap)?;
            let (w, h) = (colour.width, colour.height);
            if (frame.width, frame.height) != (w, h) {
                let (fw, fh) = (frame.width, frame.height);
                return Err(ImageError(format!(
                    "its transparency is {fw}×{fh} pixels, not {w}×{h} like \
                     its picture"
                )));
            }
            Some(frame)
        }
        None => None,
    };
    let nclx = colours(declared, plan.signal);
    let image = color::convert(
        &colour,
        alpha.as_ref(),
        nclx,
        PixelLayout::Rgba8,
        MAX_PIXELS,
        Some(1),
    )
    .map_err(undecoded)?;
    drop((colour, alpha));
    let image = transform::apply_all(image, &as_libheif_reads(&p.transforms))
        .map_err(|e| described(e).reason())?;
    let (w, h) = (image.width, image.height);
    let (sw, sh) = plan.shown;
    if (w, h) != (sw, sh) {
        return Err(ImageError(format!(
            "its picture is {w}×{h} pixels, not the {sw}×{sh} its file says"
        )));
    }
    Ok(image)
}

/// Item `id`'s picture, its grid's tiles decoded and put together.
fn composed(
    ctx: &Context<'_>,
    id: u32,
    p: &ItemProps<'_>,
) -> Result<Frame, ImageError> {
    let Some((grid, tiles)) =
        ctx.grid(id).map_err(|e| described(e).reason())?
    else {
        return decoded(ctx, id, p);
    };
    let mut frames = Vec::with_capacity(tiles.len());
    for tile in tiles {
        let p = ctx.props(tile).map_err(|e| described(e).reason())?;
        frames.push(decoded(ctx, tile, &p)?);
    }
    grid::compose(&grid, &frames, MAX_PIXELS).map_err(undecoded)
}

/// The one coded picture of item `id`: its data's units walked first.
///
/// # Errors
/// The file is damaged when the data comes in units heic-rs may not keep
/// (see [`units_fit`]).
fn decoded(
    ctx: &Context<'_>,
    id: u32,
    p: &ItemProps<'_>,
) -> Result<Frame, ImageError> {
    let hvcc = p.hvcc.as_ref().ok_or_else(undecodable)?;
    let size = stream(p).map_err(Failure::reason)?.size;
    let data = ctx.item_data(id).map_err(|e| described(e).reason())?;
    if !units_fit(&data, usize::from(hvcc.length_size), most_units(size)) {
        return Err(damaged());
    }
    let nals = hvcc.split_nals(&data).map_err(undecoded)?;
    let frame = hevc::decode_still(&hvcc.parameter_sets(), &nals)
        .map_err(undecoded)?;
    frame.validate().map_err(undecoded)?;
    Ok(frame)
}

/// How the samples become colours: as the file says (`declared`: the
/// item's own colour box, or a grid's tiles' when it has none), else as its
/// stream says, else as H.265 reads a stream that says nothing (an
/// unspecified matrix at limited range); an unspecified matrix is BT.601.
fn colours(declared: Option<Nclx>, stream: Option<Signal>) -> Nclx {
    let mut nclx =
        declared
            .or_else(|| stream.map(Signal::nclx))
            .unwrap_or(Nclx {
                primaries: 2,
                transfer: 2,
                matrix: MatrixCoefficients::Unspecified,
                matrix_code: 2,
                range: Range::Limited,
            });
    if nclx.matrix == MatrixCoefficients::Unspecified {
        nclx.matrix = MatrixCoefficients::Bt601;
    }
    nclx
}

impl Signal {
    fn nclx(self) -> Nclx {
        Nclx {
            primaries: u16::from(self.primaries),
            transfer: u16::from(self.transfer),
            matrix: MatrixCoefficients::from_code(u16::from(self.matrix)),
            matrix_code: u16::from(self.matrix),
            range: if self.full_range {
                Range::Full
            } else {
                Range::Limited
            },
        }
    }
}

/// `transforms` with each mirroring as libheif reads `imir`.
fn as_libheif_reads(transforms: &[Transform]) -> Vec<Transform> {
    transforms
        .iter()
        .map(|t| match *t {
            Transform::Mirror(Mirror::LeftRight) => {
                Transform::Mirror(Mirror::TopBottom)
            }
            Transform::Mirror(Mirror::TopBottom) => {
                Transform::Mirror(Mirror::LeftRight)
            }
            other => other,
        })
        .collect()
}
