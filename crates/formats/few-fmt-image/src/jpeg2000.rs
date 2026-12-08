//! JPEG 2000 pictures, decoded with hayro-jpeg2000: a JP2 file (or a JPX or
//! JPM file that keeps its picture where a JP2 file does), or a bare
//! codestream.
//!
//! Grey and RGB pictures show, with their transparency, whatever their bit
//! depth (scaled to 8 bits); a palette is looked up; sYCC is turned into RGB
//! by the decoder; a colour profile is taken as sRGB. CMYK pictures and
//! other colour spaces are refused with a reason.

mod codestream;
mod container;

use std::io::{Cursor, Read, Seek};
use std::ops::Range;
use std::path::Path;
#[cfg(feature = "test-support")]
use std::sync::Arc;
use std::time::Duration;

use few_doc::{Decoded, Decoding, ImageError, ImageSource, RgbaImage};
use hayro_jpeg2000::{
    ColorSpace, ComponentData, DecodeError, DecodeSettings, DecoderContext,
    FormatError, Image, ValidationError,
};
use image::RgbaImage as Pixels;

use crate::bytes::{Bytes, Whole};
use crate::deadline::{self, Late};
use crate::source::{
    self, MAX_DRAWING_BYTES, MAX_FLOAT_DECODE_BYTES, MAX_SIDE_PX,
    drawing_bytes, drawn_size, too_large,
};
use codestream::{Coding, Headers};

/// What a JP2 file starts with: its signature box.
pub(crate) const JP2_SIGNATURE: &[u8] = b"\0\0\0\x0CjP  \r\n\x87\n";

/// What a bare codestream starts with: SOC, then SIZ.
pub(crate) const CODESTREAM_START: &[u8] = b"\xFF\x4F\xFF\x51";

/// How much of the codestream is read to open a file: its main header, up
/// to the first tile-part, fits in far less.
const MAIN_HEADER_BYTES: u64 = 1024 * 1024;

/// The most boxes of a JP2 file looked through to open it.
const MAX_BOXES_AT_OPEN: usize = 4096;

/// Whether `bytes` are a JPEG 2000 file, by its signature.
pub(crate) fn sniff(bytes: &Bytes) -> bool {
    bytes.head(12).is_ok_and(|head| {
        head.starts_with(JP2_SIGNATURE) || head.starts_with(CODESTREAM_START)
    })
}

/// What the decoder reads besides the codestream's headers.
struct Layout {
    /// Where the codestream is in the file.
    codestream: Range<u64>,
    /// What a JP2 file's header box is made into.
    header_bytes: u64,
    /// The components a palette makes.
    palette_components: u64,
    /// Whether the decoder decodes the picture at its full size whatever it
    /// is asked for, as it does with a palette.
    whole: bool,
}

/// Finds the codestream of the file `file`, `len` bytes long: all of it,
/// or a JP2 file's codestream box.
fn layout(
    file: &mut (impl Read + Seek),
    len: u64,
    max_boxes: usize,
) -> Result<Layout, ImageError> {
    let mut start = [0; 4];
    let is_codestream =
        file.read_exact(&mut start).is_ok() && start == CODESTREAM_START;
    file.rewind().map_err(|e| crate::source::io_failure(&e))?;
    if is_codestream {
        return Ok(Layout {
            codestream: 0..len,
            header_bytes: 0,
            palette_components: 0,
            whole: false,
        });
    }
    let jp2 = container::read(file, len, max_boxes)?;
    Ok(Layout {
        codestream: jp2.codestream,
        header_bytes: jp2.header_bytes,
        palette_components: jp2.palette_components,
        whole: jp2.palette,
    })
}

/// What decoding a file takes.
struct Plan {
    /// The picture's size, as the decoder makes it whole.
    size: (u32, u32),
    /// The picture's size as decoded.
    decoded: (u32, u32),
    /// The most bytes held at once, decoding or drawing.
    bytes: u64,
    /// What drawing the picture takes, once the decoder has let go.
    drawing: u64,
    /// Whether a side is too long, or there are more tiles or code-blocks
    /// than any picture has.
    refused: bool,
}

impl Plan {
    /// The plan for decoding the codestream `headers` describe, in a file
    /// `file_bytes` long laid out as `layout`, to draw it at `target`; at
    /// open, with no target yet, as small as it can be drawn.
    fn of(
        headers: &Headers,
        layout: &Layout,
        file_bytes: u64,
        target: Option<(u32, u32)>,
    ) -> Plan {
        let size = headers.siz.picture(0);
        let halvings =
            halvings(headers, layout, size, target.map(decode_target));
        let (decode, blocks) =
            decode_bytes(headers, layout, file_bytes, halvings);
        let decoded = headers.siz.picture(halvings);
        // The drawing comes after: by then the decoder is gone.
        let drawing =
            target.map_or(0, |target| drawing_bytes(decoded, target));
        Plan {
            size,
            decoded,
            bytes: decode.max(drawing),
            drawing,
            refused: size.0 > MAX_SIDE_PX
                || size.1 > MAX_SIDE_PX
                || beyond_any_picture(headers, blocks),
        }
    }

    /// Whether it is too large: any decode may take up to the budget for
    /// decoders that keep floats, however many resolutions it skips, so
    /// drawing a picture smaller never counts against it.
    fn too_large(&self) -> bool {
        self.refused
            || self.bytes > MAX_FLOAT_DECODE_BYTES
            || self.drawing > MAX_DRAWING_BYTES
    }
}

/// The size the decoder is asked to decode to draw at `target`: four fifths
/// of it. The decoder stops at the smallest resolution at least that large,
/// so a picture at least 1.6 times as large as its drawing both ways is
/// decoded a resolution lower and enlarged to it, by at most a quarter: a
/// quarter of the memory, and far faster.
fn decode_target(target: (u32, u32)) -> (u32, u32) {
    let side = |side: u32| {
        u32::try_from((u64::from(side) * 4).div_ceil(5)).expect("smaller")
    };
    (side(target.0), side(target.1))
}

/// How many resolutions short of the whole the decoder stops to decode a
/// picture `size` large at no less than `target`, as hayro-jpeg2000 works it
/// out: as many halvings as keep it at least as large as `target` both
/// ways, but no more than the codestream holds; none when it decodes whole.
/// At open, with no target, as many as the codestream holds.
fn halvings(
    headers: &Headers,
    layout: &Layout,
    size: (u32, u32),
    target: Option<(u32, u32)>,
) -> u8 {
    let Some(resolutions) = headers.resolutions().filter(|_| !layout.whole)
    else {
        return 0;
    };
    let most = resolutions - 1;
    let Some(target) = target else {
        return most;
    };
    let fits = |side: u32, target: u32| {
        side.checked_div(target)
            .and_then(u32::checked_ilog2)
            .unwrap_or(0)
    };
    let halvings = fits(size.0, target.0).min(fits(size.1, target.1));
    u8::try_from(halvings).map_or(most, |halvings| halvings.min(most))
}

/// The most tiles times components a codestream may have: a picture
/// addresses at most 65 535 tiles, and real pictures have a few
/// components (a 16 384-pixel square in tiles of 128 by 128, RGBA, makes
/// 65 536).
const MAX_TILE_COMPONENTS: u64 = 1 << 20;

/// The most code-blocks a component of a tile may have: a 16 384-pixel
/// square tile in code-blocks of 32 by 32, the smallest encoders use for
/// such pictures, has 262 144 (64 by 64 is their usual size).
const MAX_BLOCKS: u64 = 1 << 19;

/// Whether the codestream has more tiles or code-blocks than any real
/// picture: a count few makes without knowing how the decoder keeps them,
/// against what it may get wrong about that. `blocks` is the most
/// code-blocks a component of a tile has.
fn beyond_any_picture(headers: &Headers, blocks: u64) -> bool {
    headers.siz.tiles().saturating_mul(headers.siz.components())
        > MAX_TILE_COMPONENTS
        || blocks > MAX_BLOCKS
}

/// What hayro-jpeg2000 0.4.1 keeps while it decodes, in bytes: each piece
/// of its bookkeeping, as it lays it out on a 64-bit machine.
const CODE_BLOCK: u64 = 48;
const LAYER: u64 = 24;
const SEGMENT: u64 = 24;
const PRECINCT: u64 = 48;
const TAG_NODE: u64 = 48;
/// A tile's record, before its copy of each component's coding.
const TILE: u64 = 96;
/// A tile's copy of a component's coding and quantization, before the step
/// sizes, four bytes each.
const TILE_COMPONENT: u64 = 256;
const TILE_PART: u64 = 128;
/// What a byte of packet headers kept apart (PPM, PPT) is read into.
const PACKET_HEADER_BYTE: u64 = 48;
/// The most coding passes a code-block has.
const MAX_PASSES: u64 = 94;
/// Its lists grow by doubling, copying over as they do: for a moment, three
/// times what they hold.
const GROWTH: u64 = 3;
/// What it takes besides, whatever the picture: its tables and the buffers
/// for a code-block.
const DECODER_BYTES: u64 = 1024 * 1024;

/// The bytes decoding takes, stopping `halvings` resolutions short of the
/// whole, and the most code-blocks a component of a tile has: the file;
/// each component's samples for the picture decoded as 32-bit floats (and
/// a palette's components made from them); for the largest tile, its
/// coefficients and the wavelet transform's two buffers; the RGBA picture;
/// and the decoder's bookkeeping for the tiles, their parts, and the
/// code-blocks and precincts of the largest tile, at every resolution
/// (stopping short doesn't spare them), each component coded the costliest
/// way any header gives.
fn decode_bytes(
    headers: &Headers,
    layout: &Layout,
    file_bytes: u64,
    halvings: u8,
) -> (u64, u64) {
    let siz = &headers.siz;
    let (w, h) = siz.picture(halvings);
    let pixels = u64::from(w) * u64::from(h);
    let components = siz.components();
    let tile = siz.largest_tile(halvings);
    let samples = (components + layout.palette_components)
        .saturating_mul(pixels)
        .saturating_mul(4);
    let tile_buffers = tile.0.saturating_mul(tile.1).saturating_mul(12);
    let picture = pixels.saturating_mul(4);
    let tiles = siz.tiles().saturating_mul(
        components
            .saturating_mul(TILE_COMPONENT + 4 * headers.step_sizes)
            .saturating_add(TILE),
    );
    let tile_parts = headers.tile_parts.saturating_mul(TILE_PART * GROWTH);
    let packet_headers =
        headers.packet_headers.saturating_mul(PACKET_HEADER_BYTE);
    let whole_tile = siz.largest_tile(0);
    let (blocks, bookkeeping) = headers
        .codings
        .iter()
        .map(|coding| tile_bookkeeping(coding, whole_tile, headers.layers))
        .fold((0, 0), |(blocks, bytes), (b, by)| {
            (blocks.max(b), bytes.max(by))
        });
    let bytes = [
        DECODER_BYTES,
        file_bytes,
        layout.header_bytes,
        samples,
        tile_buffers,
        picture,
        tiles,
        tile_parts,
        packet_headers,
        bookkeeping.saturating_mul(components),
    ]
    .into_iter()
    .fold(0, u64::saturating_add);
    (bytes, blocks)
}

/// The decoder's bookkeeping for one component of a tile `tile` samples
/// large, coded `coding` in `layers` layers: its code-blocks (each with a
/// record for every layer and a segment for every layer, or for every
/// pass), its precincts, and their tag trees. Gives the code-blocks and
/// the bytes.
fn tile_bookkeeping(
    coding: &Coding,
    tile: (u64, u64),
    layers: u16,
) -> (u64, u64) {
    let layers = u64::from(layers);
    let segments = if coding.segments_per_pass {
        MAX_PASSES
    } else {
        layers
    };
    let per_block = CODE_BLOCK + layers * LAYER + segments * SEGMENT;
    let (mut blocks, mut precincts, mut nodes) = (0u64, 0u64, 0u64);
    for resolution in 0..=coding.levels {
        let halvings = coding.levels - resolution;
        // The resolution's size, rounded up, and one more for where it
        // starts.
        let size = ((tile.0 >> halvings) + 2, (tile.1 >> halvings) + 2);
        let (px, py) = coding.precincts[usize::from(resolution)];
        let across = size.0.div_ceil(1 << px) + 1;
        let down = size.1.div_ceil(1 << py) + 1;
        // The lowest resolution is one band; each other one three, each
        // half its size, where a precinct takes half as much.
        let (bands, band, part) = if resolution == 0 {
            (1, size, (px, py))
        } else {
            (
                3,
                (size.0 / 2 + 1, size.1 / 2 + 1),
                (px.saturating_sub(1), py.saturating_sub(1)),
            )
        };
        // Code-blocks are no larger than a precinct's part of a band.
        let bx = coding.block.0.min(part.0);
        let by = coding.block.1.min(part.1);
        let band_across = band.0.div_ceil(1 << bx) + 1;
        let band_down = band.1.div_ceil(1 << by) + 1;
        let band_blocks =
            band_across.saturating_mul(band_down).saturating_mul(bands);
        blocks = blocks.saturating_add(band_blocks);
        let band_precincts =
            across.saturating_mul(down).saturating_mul(bands);
        precincts = precincts.saturating_add(band_precincts);
        // Two tag trees a precinct over its code-blocks: a node for each,
        // then for each two by two of the level below, up to one. No more
        // than every precinct full would make, nor than a third more than
        // the blocks and, for each precinct, what rounding up adds at each
        // level.
        let full = (
            (1 << (part.0 - bx)).min(band_across),
            (1 << (part.1 - by)).min(band_down),
        );
        let levels =
            u64::from(full.0.max(full.1).next_power_of_two().ilog2()) + 1;
        let every_full =
            band_precincts.saturating_mul(tree_nodes(full.0, full.1));
        let by_blocks = (band_blocks.saturating_mul(4) / 3).saturating_add(
            band_precincts.saturating_mul(full.0 + full.1 + levels),
        );
        nodes =
            nodes.saturating_add(every_full.min(by_blocks).saturating_mul(2));
    }
    let bytes = blocks
        .saturating_mul(per_block)
        .saturating_add(precincts.saturating_mul(PRECINCT))
        .saturating_add(nodes.saturating_mul(TAG_NODE))
        .saturating_mul(GROWTH);
    (blocks, bytes)
}

/// The nodes of a tag tree over `w` by `h` code-blocks: one for each, then
/// one for each two by two of the level below, up to the one at the top.
fn tree_nodes(w: u64, h: u64) -> u64 {
    let (mut w, mut h, mut nodes) = (w.max(1), h.max(1), 0u64);
    loop {
        nodes = nodes.saturating_add(w.saturating_mul(h));
        if w == 1 && h == 1 {
            return nodes;
        }
        w = w.div_ceil(2);
        h = h.div_ceil(2);
    }
}

/// What decoding a JPEG 2000 picture takes, as [`jpeg2000_decode`] counts
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Jpeg2000Decode {
    /// The picture's size, as its codestream says.
    pub size: (u32, u32),
    /// The size it is decoded at.
    pub decoded: (u32, u32),
    /// The most bytes the decoder holds meanwhile: the picture's bytes, its
    /// samples as floats, its tiles' buffers and bookkeeping, and its RGBA.
    pub bytes: u64,
}

/// What hayro-jpeg2000 takes to decode the JPEG 2000 picture in `data` (a
/// JP2 file or a bare codestream), held by another format (a PDF page),
/// when it is asked for it at `target`: it stops at the smallest resolution
/// at least that large both ways, and decodes whole without a target. Every
/// tile-part's header is counted, and a codestream with more tiles or
/// code-blocks than any picture is counted as taking all there is
/// (`u64::MAX`). `None` when its headers can't be read.
#[must_use]
pub fn jpeg2000_decode(
    data: &[u8],
    target: Option<(u32, u32)>,
) -> Option<Jpeg2000Decode> {
    let len = data.len() as u64;
    let layout = layout(&mut Cursor::new(data), len, usize::MAX).ok()?;
    let codestream = data.get(
        layout.codestream.start as usize..layout.codestream.end as usize,
    )?;
    let headers = codestream::read(codestream, true).ok()?;
    let size = headers.siz.picture(0);
    let halvings =
        halvings(&headers, &layout, size, Some(target.unwrap_or(size)));
    let (bytes, blocks) = decode_bytes(&headers, &layout, len, halvings);
    Some(Jpeg2000Decode {
        size,
        decoded: headers.siz.picture(halvings),
        bytes: if beyond_any_picture(&headers, blocks) {
            u64::MAX
        } else {
            bytes
        },
    })
}

/// Something to run first on the drawing thread: tests make drawing slow or
/// fail with it.
#[cfg(feature = "test-support")]
type Hook = Arc<dyn Fn() + Send + Sync>;

/// A JPEG 2000 file, read and decoded each time it is rendered.
pub struct Jpeg2000Image {
    bytes: Bytes,
    /// The size as decoded; (1, 1) when it is more than may be decoded, so a
    /// huge claim never reaches the layout.
    size_px: (u32, u32),
    too_large: bool,
    /// The size its codestream claims.
    claimed: (u32, u32),
    /// What its file and its codestream's main header said, and how long
    /// it was, when it opened: what its plan for a drawing is made of.
    opened: Opened,
    /// The smallest decode, by the area decoded, that took too long: one
    /// at least as large is not tried again.
    late: Late,
    deadline: Duration,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

impl std::fmt::Debug for Jpeg2000Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Jpeg2000Image")
            .field("bytes", &self.bytes)
            .field("size_px", &self.size_px)
            .finish_non_exhaustive()
    }
}

impl Jpeg2000Image {
    /// Reads the boxes of the JPEG 2000 file at `path` and its codestream's
    /// main header.
    ///
    /// # Errors
    /// When the file cannot be read, is cut short in what is read, or holds
    /// no codestream the decoder would read.
    pub fn open(path: &Path) -> Result<Jpeg2000Image, ImageError> {
        Jpeg2000Image::from_bytes(Bytes::Path(path.to_path_buf()))
    }

    /// Reads the boxes of the JPEG 2000 file in `bytes` and its
    /// codestream's main header.
    pub(crate) fn from_bytes(
        bytes: Bytes,
    ) -> Result<Jpeg2000Image, ImageError> {
        let reason = |e: std::io::Error| crate::source::io_failure(&e);
        let mut file = bytes.open().map_err(reason)?;
        let len = file.len().map_err(reason)?;
        let layout = layout(&mut file, len, MAX_BOXES_AT_OPEN)?;
        let start = layout.codestream.start;
        let prefix = layout
            .codestream
            .end
            .saturating_sub(start)
            .min(MAIN_HEADER_BYTES);
        let mut main_header = Vec::new();
        file.seek(std::io::SeekFrom::Start(start))
            .and_then(|_| {
                file.by_ref().take(prefix).read_to_end(&mut main_header)
            })
            .map_err(|e| crate::source::io_failure(&e))?;
        let headers = codestream::read(&main_header, false)?;
        let plan = Plan::of(&headers, &layout, len, None);
        Ok(Jpeg2000Image {
            bytes,
            size_px: if plan.too_large() { (1, 1) } else { plan.size },
            too_large: plan.too_large(),
            claimed: plan.size,
            opened: Opened {
                headers,
                layout,
                len,
            },
            late: Late::new(),
            deadline: deadline::DEADLINE,
            #[cfg(feature = "test-support")]
            hook: None,
        })
    }

    /// Waits `deadline` for a decode instead of the usual time, and runs
    /// `hook` first on the decoding thread.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_hook(
        mut self,
        deadline: Duration,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> Jpeg2000Image {
        self.deadline = deadline;
        self.hook = Some(Arc::new(hook));
        self
    }

    /// The bytes drawing the picture at `target_px` is counted to take, and
    /// the size it is decoded at for that.
    ///
    /// # Errors
    /// When the file can no longer be read.
    #[cfg(feature = "test-support")]
    pub fn planned(
        &self,
        target_px: (u32, u32),
    ) -> Result<(u64, (u32, u32)), ImageError> {
        let (_, plan) = read_planned(&self.bytes, drawn_size(target_px))?;
        Ok((plan.bytes, plan.decoded))
    }
}

/// All of `bytes` (those in memory not copied), and the plan for decoding
/// them to draw at `target`, every tile-part's header counted.
fn read_planned(
    bytes: &Bytes,
    target: (u32, u32),
) -> Result<(Whole<'_>, Plan), ImageError> {
    let data = bytes
        .all(MAX_FLOAT_DECODE_BYTES)
        .map_err(|e| crate::source::io_failure(&e))?
        .ok_or_else(too_large)?;
    let len = data.len() as u64;
    let layout = layout(&mut Cursor::new(&*data), len, usize::MAX)?;
    let codestream = &data
        [layout.codestream.start as usize..layout.codestream.end as usize];
    let headers = codestream::read(codestream, true)?;
    let plan = Plan::of(&headers, &layout, len, Some(target));
    Ok((data, plan))
}

impl ImageSource for Jpeg2000Image {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        "JPEG 2000"
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.too_large.then_some(self.claimed)
    }

    /// Counted at its full size: drawn smaller, it may be decoded smaller
    /// still.
    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        source::draws_smoothly(self.size_px, drawn_size(target_px))
    }

    /// Its plan for that drawing, from what it said when it opened, keeps
    /// within the budgets: see `Plan::of`. Drawing reads every
    /// tile-part's header, which may count more.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        !self.too_large
            && !self.opened.plan(drawn_size(target_px)).too_large()
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        let target = drawn_size(target_px);
        let plan = self.opened.plan(target);
        if self.too_large || plan.too_large() {
            return Err(too_large());
        }
        // A hostile file can keep the decoder busy for long: it is waited
        // for only so long.
        let job = Job {
            bytes: self.bytes.clone(),
            #[cfg(feature = "test-support")]
            hook: self.hook.clone(),
        };
        // Its work goes with what it decodes: the resolution its drawing
        // needs, or all of it (a palette, a single resolution).
        deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            deadline::area(plan.decoded),
            move || job.draw(target),
        )
    }

    /// Smaller where its plan for that drawing decodes a resolution down,
    /// else whole.
    fn decoding(&self, target_px: (u32, u32)) -> Decoding {
        if self.opened.plan(drawn_size(target_px)).decoded == self.size_px {
            Decoding::Whole
        } else {
            Decoding::Smaller
        }
    }

    /// Within the budget and the time its drawings get, as a drawing at its
    /// own size.
    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        let own = self.size_px;
        let plan = self.opened.plan(own);
        if self.too_large || plan.too_large() {
            return Err(too_large());
        }
        let job = Job {
            bytes: self.bytes.clone(),
            #[cfg(feature = "test-support")]
            hook: self.hook.clone(),
        };
        deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            deadline::area(plan.decoded),
            move || {
                job.hooked();
                let (picture, opaque) = job.decode(own)?;
                Ok(source::kept(picture, opaque))
            },
        )
    }
}

impl Opened {
    /// The plan for drawing the picture at `target`.
    fn plan(&self, target: (u32, u32)) -> Plan {
        Plan::of(&self.headers, &self.layout, self.len, Some(target))
    }
}

/// What a JPEG 2000 file said when it opened.
struct Opened {
    /// Its codestream's main header.
    headers: Headers,
    layout: Layout,
    /// How long the file was.
    len: u64,
}

/// What the decoding thread owns.
struct Job {
    bytes: Bytes,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

impl Job {
    /// The picture at `target`.
    fn draw(&self, target: (u32, u32)) -> Result<RgbaImage, ImageError> {
        self.hooked();
        let (picture, opaque) = self.decode(target)?;
        source::scaled_as(picture, opaque, target)
    }

    /// Runs the test's hook, when there is one.
    fn hooked(&self) {
        #[cfg(feature = "test-support")]
        if let Some(hook) = &self.hook {
            hook();
        }
    }

    /// The picture at the size it is decoded to be drawn at `target`: the
    /// smallest resolution the codestream holds that is at least as large;
    /// and whether it is opaque (it has no alpha).
    fn decode(
        &self,
        target: (u32, u32),
    ) -> Result<(Pixels, bool), ImageError> {
        // The file is read again, all of it, as the decoder takes it: what
        // it says now counts, limits included, and every tile-part's header
        // with them.
        let (data, plan) = read_planned(&self.bytes, target)?;
        if plan.too_large() {
            return Err(too_large());
        }
        let settings = DecodeSettings {
            target_resolution: Some(decode_target(target)),
            ..DecodeSettings::default()
        };
        let image = Image::new(&data, &settings).map_err(failed)?;
        let colours = colours(image.color_space())?;
        let has_alpha = image.has_alpha();
        let (width, height) = (image.width(), image.height());
        let mut context = DecoderContext::default();
        let decoded = image.decode(&mut context).map_err(failed)?;
        let components = decoded.components();
        let pixels = width as usize * height as usize;
        if components.len() < colours
            || components.iter().any(|c| c.samples().len() < pixels)
        {
            return Err(undecodable());
        }
        let channel = |i: usize| Channel::of(&components[i]);
        let (r, g, b) = if colours == 3 {
            (channel(0), channel(1), channel(2))
        } else {
            (channel(0), channel(0), channel(0))
        };
        let alpha = (has_alpha && components.len() > colours)
            .then(|| channel(colours));
        let mut rgba = Vec::with_capacity(pixels * 4);
        for i in 0..pixels {
            rgba.extend_from_slice(&[
                r.at(i),
                g.at(i),
                b.at(i),
                alpha.as_ref().map_or(255, |a| a.at(i)),
            ]);
        }
        let picture =
            Pixels::from_raw(width, height, rgba).ok_or_else(undecodable)?;
        Ok((picture, alpha.is_none()))
    }
}

/// A component's samples, and what scales them to 8 bits.
struct Channel<'a> {
    samples: &'a [f32],
    scale: f32,
}

impl Channel<'_> {
    fn of(component: &ComponentData) -> Channel<'_> {
        let most = 2f32.powi(i32::from(component.bit_depth())) - 1.0;
        Channel {
            samples: component.samples(),
            scale: 255.0 / most,
        }
    }

    fn at(&self, i: usize) -> u8 {
        // Out of range (a lossy decode's overshoot) is clamped, and nothing
        // that isn't a number is 0.
        (self.samples[i] * self.scale).round().clamp(0.0, 255.0) as u8
    }
}

/// How many colour components a picture in `space` has: 1 for grey, 3 for
/// RGB. A colour profile is taken as sRGB, or sGrey.
fn colours(space: &ColorSpace) -> Result<usize, ImageError> {
    match space {
        ColorSpace::Gray => Ok(1),
        ColorSpace::RGB => Ok(3),
        ColorSpace::CMYK => {
            Err(ImageError("CMYK pictures can't be shown".to_owned()))
        }
        // The profile's header names its colour space.
        ColorSpace::Icc {
            profile,
            num_channels,
        } => match (profile.get(16..20), num_channels) {
            (Some(b"GRAY"), 1) => Ok(1),
            (Some(b"RGB "), 3) => Ok(3),
            (Some(b"CMYK"), _) => {
                Err(ImageError("CMYK pictures can't be shown".to_owned()))
            }
            _ => Err(colour_space()),
        },
        ColorSpace::Unknown { .. } => Err(colour_space()),
    }
}

/// Why the decoder failed, for people.
fn failed(e: DecodeError) -> ImageError {
    match e {
        DecodeError::Format(FormatError::Unsupported)
        | DecodeError::Validation(ValidationError::TooManyChannels) => {
            colour_space()
        }
        DecodeError::Validation(ValidationError::ImageTooLarge) => {
            too_large()
        }
        _ => undecodable(),
    }
}

fn colour_space() -> ImageError {
    ImageError("its colour space can't be shown".to_owned())
}

fn undecodable() -> ImageError {
    ImageError("its JPEG 2000 data could not be decoded".to_owned())
}
