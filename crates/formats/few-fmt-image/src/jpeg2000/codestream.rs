//! A JPEG 2000 codestream's headers, read as hayro-jpeg2000 reads them: the
//! main header, and each tile-part's header after it.
//!
//! Only what decides the memory a decode takes is kept. The decoder's own
//! way of stepping through each segment is followed (some by the fields it
//! reads, not the length the segment gives), so no segment it reads is
//! skipped here; where it would stop with an error, so does the reading
//! here, as nothing is decoded then.

use few_doc::ImageError;

const SOT: u8 = 0x90;
const SOD: u8 = 0x93;
const EOC: u8 = 0xD9;
const SIZ: u8 = 0x51;
const COD: u8 = 0x52;
const COC: u8 = 0x53;
const TLM: u8 = 0x55;
const PLT: u8 = 0x58;
const QCD: u8 = 0x5C;
const QCC: u8 = 0x5D;
const RGN: u8 = 0x5E;
const PPM: u8 = 0x60;
const PPT: u8 = 0x61;
const CRG: u8 = 0x63;
const COM: u8 = 0x64;

/// The most layers the decoder takes.
const MAX_LAYERS: u16 = 32;

/// The most decomposition levels the decoder takes.
const MAX_LEVELS: u8 = 32;

/// How many different ways of coding are kept apart; past that, the worst
/// one possible stands for them all.
const MAX_CODINGS: usize = 64;

/// What the SIZ segment says, checked as the decoder checks it.
pub(super) struct Siz {
    /// The width and height of the picture's area of the reference grid:
    /// from where it starts to the grid's end, at least 1.
    area: (u32, u32),
    /// The width and height of the grid from where the first tile starts.
    tiled: (u32, u32),
    /// The tiles' width and height, at least 1.
    tile: (u32, u32),
    /// How far apart each component's samples are on the grid, across and
    /// down: at least 1 each, for at least one component.
    sampling: Vec<(u8, u8)>,
}

/// How far apart a component's samples are, `sampling` points of the grid
/// apart, `halvings` resolutions short of the whole (a codestream has at
/// most 32 decomposition levels).
fn apart(sampling: u8, halvings: u8) -> u64 {
    u64::from(sampling) << halvings.min(MAX_LEVELS)
}

impl Siz {
    /// The picture's size as the decoder makes it: the picture's area of
    /// the grid, taken a sample at a time when every component is sampled
    /// alike, and halved (rounding up) `halvings` times when it stops that
    /// many resolutions short of the whole.
    pub(super) fn picture(&self, halvings: u8) -> (u32, u32) {
        let (sx, sy) = self.common_sampling().unwrap_or((1, 1));
        let side = |area: u32, sampling: u8| {
            let side = u64::from(area).div_ceil(apart(sampling, halvings));
            u32::try_from(side).expect("no larger than the area")
        };
        (side(self.area.0, sx), side(self.area.1, sy))
    }

    /// The sampling every component has, when they all have the same.
    fn common_sampling(&self) -> Option<(u8, u8)> {
        let first = self.sampling[0];
        self.sampling.iter().all(|&s| s == first).then_some(first)
    }

    /// How many tiles cover the grid.
    pub(super) fn tiles(&self) -> u64 {
        let across = self.tiled.0.div_ceil(self.tile.0);
        let down = self.tiled.1.div_ceil(self.tile.1);
        u64::from(across) * u64::from(down)
    }

    /// The most samples a component has in one tile, across and down,
    /// `halvings` resolutions short of the whole: a tile is no larger than
    /// the picture's area, and the closest sampled component has the most.
    pub(super) fn largest_tile(&self, halvings: u8) -> (u64, u64) {
        let finest_x = self.sampling.iter().map(|s| s.0).min().unwrap_or(1);
        let finest_y = self.sampling.iter().map(|s| s.1).min().unwrap_or(1);
        let width = self.tile.0.min(self.area.0);
        let height = self.tile.1.min(self.area.1);
        let side = |size: u32, sampling: u8| {
            u64::from(size).div_ceil(apart(sampling, halvings)) + 1
        };
        (side(width, finest_x), side(height, finest_y))
    }

    pub(super) fn components(&self) -> u64 {
        self.sampling.len() as u64
    }
}

/// How a component's coefficients are cut into code-blocks (the
/// parameters COD and COC segments share).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Coding {
    /// Decomposition levels: the picture is halved this many times, making
    /// one more resolution.
    pub(super) levels: u8,
    /// A code-block's width and height, as powers of two.
    pub(super) block: (u8, u8),
    /// Whether a code-block's coding passes may each end a segment of their
    /// own (bypass or termination on every pass), not one a layer.
    pub(super) segments_per_pass: bool,
    /// Each resolution's precinct width and height, as powers of two.
    pub(super) precincts: [(u8, u8); MAX_LEVELS as usize + 1],
}

impl Coding {
    /// The way of coding that makes the most of everything: every
    /// code-block and precinct as small as can be, and a segment a pass.
    const WORST: Coding = Coding {
        levels: MAX_LEVELS,
        block: (2, 2),
        segments_per_pass: true,
        precincts: [(0, 0); MAX_LEVELS as usize + 1],
    };
}

/// What a codestream's headers say about the memory decoding it takes.
pub(super) struct Headers {
    pub(super) siz: Siz,
    /// Each way of coding a component that some header gives.
    pub(super) codings: Vec<Coding>,
    /// The most layers any COD segment gives.
    pub(super) layers: u16,
    /// The most step sizes a quantization segment gives a component.
    pub(super) step_sizes: u64,
    /// The bytes of packet headers kept apart from the packets (PPM and PPT
    /// segments).
    pub(super) packet_headers: u64,
    /// How many tile-parts follow the main header.
    pub(super) tile_parts: u64,
    /// The decomposition levels the main header's COD segment gives.
    main_levels: Option<u8>,
    /// Those each of the main header's COC segments gives its component.
    component_levels: Vec<Option<u8>>,
}

impl Headers {
    /// The fewest resolutions a component has by the main header, which
    /// the decoder stops short of the whole by at most one less; `None`
    /// when the main header doesn't give every component its levels.
    pub(super) fn resolutions(&self) -> Option<u8> {
        self.component_levels
            .iter()
            .map(|levels| {
                levels.or(self.main_levels).map(|levels| levels + 1)
            })
            .min()?
    }

    fn coding(&mut self, coding: Coding) {
        if self.codings.contains(&coding)
            || self.codings.contains(&Coding::WORST)
        {
            return;
        }
        if self.codings.len() == MAX_CODINGS {
            self.codings = vec![Coding::WORST];
        } else {
            self.codings.push(coding);
        }
    }
}

/// Reads the SIZ segment and the rest of the main header of `codestream`,
/// and, when `tile_parts`, every tile-part's header after it. A header cut
/// where `codestream` ends (all of the codestream, or the start of it read
/// to open the file) is read as far as it goes.
///
/// # Errors
/// When the codestream doesn't start with a SIZ segment the decoder takes:
/// "the file is cut short" when it ends in it.
pub(super) fn read(
    codestream: &[u8],
    tile_parts: bool,
) -> Result<Headers, ImageError> {
    const START: [u8; 4] = [0xFF, 0x4F, 0xFF, SIZ];
    if !codestream.starts_with(&START) {
        return Err(if START.starts_with(codestream) {
            cut_short()
        } else {
            super::undecodable()
        });
    }
    let mut at = Reader {
        bytes: codestream,
        at: START.len(),
    };
    let siz = match siz(&mut at) {
        Ok(siz) => siz,
        Err(Short::Cut) => return Err(cut_short()),
        Err(Short::Invalid) => return Err(super::undecodable()),
    };
    let components = siz.sampling.len();
    let mut headers = Headers {
        siz,
        codings: Vec::new(),
        layers: 1,
        step_sizes: 0,
        packet_headers: 0,
        tile_parts: 0,
        main_levels: None,
        component_levels: vec![None; components],
    };
    if main_header(&mut at, &mut headers, components).is_some() && tile_parts
    {
        let _ = tile_part_headers(&mut at, &mut headers, components);
    }
    Ok(headers)
}

fn cut_short() -> ImageError {
    ImageError("the file is cut short".to_owned())
}

/// Why a segment couldn't be read.
enum Short {
    /// The bytes end in it.
    Cut,
    /// It says what the decoder doesn't take.
    Invalid,
}

/// The SIZ segment, checked as the decoder checks it.
fn siz(at: &mut Reader<'_>) -> Result<Siz, Short> {
    // The length and capabilities, then four pairs of numbers.
    let mut fields = [0; 9];
    for field in &mut fields {
        *field = at.u32().ok_or(Short::Cut)?;
    }
    let [
        _,
        grid_x,
        grid_y,
        x,
        y,
        tile_x,
        tile_y,
        tile_offset_x,
        tile_offset_y,
    ] = fields;
    let (grid, offset) = ((grid_x, grid_y), (x, y));
    let (tile, tile_offset) =
        ((tile_x, tile_y), (tile_offset_x, tile_offset_y));
    let count = at.u16().ok_or(Short::Cut)?;
    let mut sampling = Vec::with_capacity(usize::from(count));
    for _ in 0..count {
        let depth = at.byte().ok_or(Short::Cut)?;
        let across = at.byte().ok_or(Short::Cut)?;
        let down = at.byte().ok_or(Short::Cut)?;
        // At most 31 bits a sample, and samples at least a point of the
        // grid apart.
        if depth & 0x7F > 30 || across == 0 || down == 0 {
            return Err(Short::Invalid);
        }
        sampling.push((across, down));
    }
    let valid = count > 0
        && offset.0 < grid.0
        && offset.1 < grid.1
        && tile.0 > 0
        && tile.1 > 0
        && tile_offset.0 <= offset.0
        && tile_offset.1 <= offset.1
        && u64::from(tile_offset.0) + u64::from(tile.0) > u64::from(offset.0)
        && u64::from(tile_offset.1) + u64::from(tile.1) > u64::from(offset.1);
    if !valid {
        return Err(Short::Invalid);
    }
    let from =
        |start: u32, end: u32| end.checked_sub(start).ok_or(Short::Invalid);
    Ok(Siz {
        area: (from(offset.0, grid.0)?, from(offset.1, grid.1)?),
        tiled: (from(tile_offset.0, grid.0)?, from(tile_offset.1, grid.1)?),
        tile,
        sampling,
    })
}

/// The main header's segments after SIZ, up to the first tile-part. `None`
/// where the decoder would stop with an error, or the bytes end.
fn main_header(
    at: &mut Reader<'_>,
    headers: &mut Headers,
    components: usize,
) -> Option<()> {
    loop {
        let before = at.at;
        match at.marker()? {
            // Left for the tile-parts to read.
            SOT => {
                at.at = before;
                return Some(());
            }
            COD => headers.main_levels = Some(cod(at, headers)?),
            COC => {
                let (component, levels) = coc(at, headers, components)?;
                headers.component_levels[component] = Some(levels);
            }
            QCD => quantization(at, headers, None)?,
            QCC => quantization(at, headers, Some(components))?,
            RGN | TLM | COM | CRG => at.skip_segment()?,
            PPM => {
                let length = at.skip_segment_counted()?;
                headers.packet_headers =
                    headers.packet_headers.saturating_add(length);
            }
            // Markers without a segment.
            0x30..=0x3F => {}
            _ => return None,
        }
    }
}

/// Every tile-part's header, from its SOT segment to its SOD marker, and
/// on to the next tile-part as the decoder goes.
fn tile_part_headers(
    at: &mut Reader<'_>,
    headers: &mut Headers,
    components: usize,
) -> Option<()> {
    let tiles = headers.siz.tiles();
    loop {
        if at.marker()? != SOT {
            return Some(());
        }
        let _length = at.u16()?;
        let tile = at.u16()?;
        let length = at.u32()?;
        let _part_and_parts = at.u16()?;
        if u64::from(tile) >= tiles {
            return None;
        }
        // The data after the SOT segment: to the end, or as long as it
        // says less those 12 bytes.
        let data = if length == 0 {
            at.left()
        } else {
            usize::try_from(length).ok()?.checked_sub(12)?
        };
        let data_start = at.at;
        loop {
            let before = at.at;
            match at.marker()? {
                SOD => break,
                // Left where it is, as the decoder leaves it.
                EOC => {
                    at.at = before;
                    break;
                }
                COD => {
                    cod(at, headers)?;
                }
                COC => {
                    coc(at, headers, components)?;
                }
                QCD => quantization(at, headers, None)?,
                QCC => quantization(at, headers, Some(components))?,
                PPT => {
                    let length = at.skip_segment_counted()?;
                    headers.packet_headers =
                        headers.packet_headers.saturating_add(length);
                }
                PLT | COM => at.skip_segment()?,
                0x30..=0x3F => {}
                _ => return None,
            }
        }
        headers.tile_parts = headers.tile_parts.saturating_add(1);
        // A header longer than the tile-part says leaves the decoder where
        // the header ends; otherwise it reads the data and goes on after it.
        let header_bytes = at.at.saturating_sub(data_start);
        if let Some(rest) = data.checked_sub(header_bytes) {
            at.skip(rest)?;
        }
        if length == 0 {
            return Some(());
        }
    }
}

/// A COD segment: the coding style, the progression order, the layers, the
/// colour transform, then a coding. Gives its decomposition levels.
fn cod(at: &mut Reader<'_>, headers: &mut Headers) -> Option<u8> {
    let _length = at.u16()?;
    let style = at.byte()?;
    let _progression = at.byte()?;
    let layers = at.u16()?;
    if layers == 0 || layers > MAX_LAYERS {
        return None;
    }
    let _transform = at.byte()?;
    let coding = coding(at, style)?;
    headers.layers = headers.layers.max(layers);
    headers.coding(coding);
    Some(coding.levels)
}

/// A COC segment: the component (one byte, or two for more than 256
/// components), the coding style, then a coding. Gives the component and
/// its decomposition levels.
fn coc(
    at: &mut Reader<'_>,
    headers: &mut Headers,
    components: usize,
) -> Option<(usize, u8)> {
    let _length = at.u16()?;
    let component = if components < 257 {
        usize::from(at.byte()?)
    } else {
        usize::from(at.u16()?)
    };
    if component >= components {
        return None;
    }
    let style = at.byte()?;
    let coding = coding(at, style)?;
    headers.coding(coding);
    Some((component, coding.levels))
}

/// The parameters COD and COC segments share: decomposition levels,
/// code-block size and style, the wavelet, then precinct sizes when the
/// coding style says so.
fn coding(at: &mut Reader<'_>, style: u8) -> Option<Coding> {
    let levels = at.byte()?;
    if levels > MAX_LEVELS {
        return None;
    }
    let width = at.byte()?.checked_add(2)?;
    let height = at.byte()?.checked_add(2)?;
    if width > 10 || height > 10 || width + height > 12 {
        return None;
    }
    let block_style = at.byte()?;
    if at.byte()? > 1 {
        return None;
    }
    let mut precincts = [(15, 15); MAX_LEVELS as usize + 1];
    if style & 1 != 0 {
        for precinct in &mut precincts[..=usize::from(levels)] {
            let size = at.byte()?;
            *precinct = (size & 0xF, size >> 4);
        }
    }
    Some(Coding {
        levels,
        block: (width, height),
        // Selective arithmetic coding bypass, or termination on each pass.
        segments_per_pass: block_style & 0x05 != 0,
        precincts,
    })
}

/// A QCD segment, or a QCC segment for one of `components`: read as the
/// decoder reads it, by its quantization style.
fn quantization(
    at: &mut Reader<'_>,
    headers: &mut Headers,
    components: Option<usize>,
) -> Option<()> {
    let length = usize::from(at.u16()?);
    let mut taken = 2;
    if let Some(components) = components {
        let wide = components >= 257;
        let component = if wide {
            usize::from(at.u16()?)
        } else {
            usize::from(at.byte()?)
        };
        if component >= components {
            return None;
        }
        taken += if wide { 2 } else { 1 };
    }
    let style = at.byte()? & 0x1F;
    taken += 1;
    let rest = length.checked_sub(taken)?;
    let steps = match style {
        // No quantization: a byte a band.
        0 => {
            at.skip(rest)?;
            rest
        }
        // Derived: one step size, whatever the length says.
        1 => {
            at.skip(2)?;
            1
        }
        // Expounded: two bytes a band.
        2 => {
            at.skip(rest / 2 * 2)?;
            rest / 2
        }
        _ => return None,
    };
    headers.step_sizes = headers.step_sizes.max(steps as u64);
    Some(())
}

/// A cursor over a codestream's bytes.
struct Reader<'a> {
    bytes: &'a [u8],
    /// Where it is: never past the end, as it only moves over bytes there
    /// are, or back to where it was.
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes([self.byte()?, self.byte()?]))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes([
            self.byte()?,
            self.byte()?,
            self.byte()?,
            self.byte()?,
        ]))
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        let to = self.at.checked_add(n)?;
        if to > self.bytes.len() {
            return None;
        }
        self.at = to;
        Some(())
    }

    /// How many bytes are left after where it is.
    fn left(&self) -> usize {
        self.bytes.len().saturating_sub(self.at)
    }

    /// A marker's code, after its 0xFF.
    fn marker(&mut self) -> Option<u8> {
        if self.byte()? != 0xFF {
            return None;
        }
        self.byte()
    }

    /// Skips a segment by the length it gives (which counts itself).
    fn skip_segment(&mut self) -> Option<()> {
        self.skip_segment_counted().map(|_| ())
    }

    /// Skips a segment by the length it gives, and says the length.
    fn skip_segment_counted(&mut self) -> Option<u64> {
        let length = self.u16()?;
        self.skip(usize::from(length.checked_sub(2)?))?;
        Some(u64::from(length))
    }
}
