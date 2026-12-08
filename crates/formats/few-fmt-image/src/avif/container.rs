//! What an AVIF file's container says: which item is the picture, which its
//! transparency, their properties, and where their AV1 data lies.
//!
//! The container is HEIF's use of ISO base media boxes. Only the boxes that
//! matter for showing the picture are read: the file type, then the meta box
//! (primary item, item types and locations, references, properties); the
//! pictures' data is then read from where the locations say. Everything
//! else, the image sequence track of an animated file included, is skipped:
//! the still picture such a file carries (its first frame, as encoders write
//! it) is the primary item.

use std::io::{Read, Seek, SeekFrom};

use few_doc::ImageError;

use super::boxes::{
    Header, Reader, box_header, cut_short, damaged, io_error, read_content,
};
use crate::bytes::ByteReader;
use crate::signature;

/// The most a file's meta box may take: it describes the picture, and real
/// ones are a few hundred bytes.
const MAX_META_BYTES: u64 = 16 * 1024 * 1024;

/// The most top-level boxes looked at for the meta box. Writers put it
/// second, after the file type box, or after a few boxes of their own.
const MAX_BOXES_BEFORE_META: usize = 64;

/// How much of the start of a file holds its file type box, as far as
/// telling AVIF goes.
pub(crate) const HEAD_BYTES: u64 = 4096;

/// The URNs that mark an auxiliary item as the alpha of its picture.
const ALPHA_URNS: [&[u8]; 2] = [
    b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha",
    b"urn:mpeg:hevc:2015:auxid:1",
];

/// The properties few knows: those it applies, and those that don't
/// change how the picture looks (`clap`, a crop, is known but not applied).
/// A picture marked as needing any other can't be shown.
const KNOWN_PROPERTIES: [&[u8; 4]; 13] = [
    b"ispe", b"pixi", b"av1C", b"colr", b"irot", b"imir", b"auxC", b"clap",
    b"pasp", b"clli", b"mdcv", b"cclv", b"a1lx",
];

/// An AVIF file's still picture and its transparency.
pub(crate) struct Avif {
    pub(crate) colour: Item,
    pub(crate) alpha: Option<Item>,
    /// Whether the colours are stored multiplied by the alpha.
    pub(crate) premultiplied: bool,
    file_len: u64,
}

/// One coded picture: what its properties say, and where its data is.
pub(crate) struct Item {
    pub(crate) properties: Properties,
    location: Location,
}

/// What an item's properties say, as far as showing it goes.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Properties {
    /// Its width and height (`ispe`).
    pub(crate) size: Option<(u32, u32)>,
    /// How its AV1 stream is coded (`av1C`).
    pub(crate) coding: Option<Coding>,
    /// The colour description that takes the place of the stream's (`colr`
    /// of the `nclx` kind).
    pub(crate) colour: Option<Colour>,
    /// Quarter turns anticlockwise (`irot`).
    pub(crate) turns: Option<u8>,
    /// Mirroring after turning (`imir`).
    pub(crate) mirror: Option<Mirror>,
    /// The size a clean aperture (`clap`) cuts it to: what a HEIC file
    /// shows at, before it is turned. AVIF's crop is not applied.
    #[cfg(any(not(feature = "heic"), target_os = "macos"))]
    pub(crate) crop: Option<(u32, u32)>,
    /// Whether it is an alpha plane (`auxC`).
    alpha: bool,
}

/// How an AV1 stream is coded, as its `av1C` property says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Coding {
    /// Bits per sample: 8, 10 or 12.
    pub(crate) depth: u8,
    pub(crate) monochrome: bool,
    /// Whether the colour planes are half as wide, and half as tall.
    pub(crate) subsampled: (bool, bool),
}

/// A colour description, as ITU-T H.273 numbers its matrices.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Colour {
    pub(crate) matrix: u16,
    pub(crate) full_range: bool,
}

/// How a picture is mirrored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mirror {
    /// Its top and bottom swap.
    TopBottom,
    /// Its left and right swap.
    LeftRight,
}

/// Where an item's data is.
struct Location {
    /// 0: at offsets in the file; 1 (in the meta box) and 2 (in another
    /// item) are not used for AV1 pictures.
    method: u8,
    /// 0: in this file.
    data_reference: u16,
    base: u64,
    /// Offset and length of each piece; a length of 0 runs to the end.
    extents: Vec<(u64, u64)>,
}

fn no_picture() -> ImageError {
    ImageError("the file has no picture to show".to_owned())
}

impl Avif {
    /// Reads the description of the AVIF file `file`.
    ///
    /// # Errors
    /// When the file is not AVIF, is damaged or cut short, or has no AV1
    /// still picture few can show.
    pub(crate) fn read(file: &mut ByteReader) -> Result<Avif, ImageError> {
        let file_len = file.len().map_err(io_error)?;
        let meta = read_meta(file, file_len)?;
        let boxes = MetaBoxes::new(&meta)?;
        let primary = primary_id(boxes.pitm.ok_or_else(no_picture)?)?;
        match item_type(boxes.iinf, primary)? {
            Some(kind) if &kind == b"av01" => {}
            Some(kind) if &kind == b"grid" => {
                return Err(ImageError(
                    "AVIF pictures in tiles can't be shown".to_owned(),
                ));
            }
            Some(_) => {
                return Err(ImageError("the picture is not AV1".to_owned()));
            }
            None => return Err(no_picture()),
        }
        let colour = Item {
            properties: properties(boxes.iprp, primary)?,
            location: location(boxes.iloc, primary)?
                .ok_or_else(no_picture)?,
        };
        let alpha = alpha_item(&boxes, primary)?;
        let premultiplied = match &alpha {
            Some((id, _)) => find_reference(boxes.iref, |kind, from, to| {
                Ok(&kind == b"prem" && from == primary && to == *id)
            })?,
            None => false,
        };
        Ok(Avif {
            colour,
            alpha: alpha.map(|(_, item)| item),
            premultiplied,
            file_len,
        })
    }

    /// How many bytes of AV1 data `item` says it has, whether or not the
    /// file holds them all.
    ///
    /// # Errors
    /// When its data is somewhere few doesn't read from.
    pub(crate) fn coded_len(&self, item: &Item) -> Result<u64, ImageError> {
        Ok(self
            .pieces(item)?
            .iter()
            .fold(0u64, |total, &(_, length)| total.saturating_add(length)))
    }

    /// The first `max` bytes (or fewer) of the AV1 data of `item`, as far as
    /// the file holds it.
    ///
    /// # Errors
    /// When its data is somewhere few doesn't read from, or the file can't
    /// be read.
    pub(crate) fn prefix(
        &self,
        item: &Item,
        file: &mut ByteReader,
        max: u64,
    ) -> Result<Vec<u8>, ImageError> {
        let mut data = Vec::new();
        for (start, length) in self.pieces(item)? {
            let wanted = length.min(max - data.len() as u64);
            if wanted == 0 || start >= self.file_len {
                break;
            }
            file.seek(SeekFrom::Start(start)).map_err(io_error)?;
            let before = data.len();
            file.by_ref()
                .take(wanted)
                .read_to_end(&mut data)
                .map_err(io_error)?;
            if (data.len() - before) as u64 != wanted {
                break;
            }
        }
        Ok(data)
    }

    /// The AV1 data of `item`, read from `file`.
    ///
    /// # Errors
    /// When the data lies past the end of the file, more of it is claimed
    /// than the file holds, or it is somewhere few doesn't read from.
    pub(crate) fn data(
        &self,
        item: &Item,
        file: &mut ByteReader,
    ) -> Result<Vec<u8>, ImageError> {
        let pieces = self.pieces(item)?;
        // Each piece within the file, and together never more than all of
        // it: pieces that overlap can't add up to more than there is.
        let mut total = 0u64;
        for &(start, length) in &pieces {
            if start.saturating_add(length) > self.file_len {
                return Err(cut_short());
            }
            total += length;
            if total > self.file_len {
                return Err(damaged());
            }
        }
        let mut data = Vec::with_capacity(total as usize);
        for (start, length) in pieces {
            file.seek(SeekFrom::Start(start)).map_err(io_error)?;
            let before = data.len();
            file.by_ref()
                .take(length)
                .read_to_end(&mut data)
                .map_err(io_error)?;
            if (data.len() - before) as u64 != length {
                return Err(cut_short());
            }
        }
        Ok(data)
    }

    /// Where in the file each piece of `item`'s data lies, as the file says:
    /// start and length, which may run past its end.
    fn pieces(&self, item: &Item) -> Result<Vec<(u64, u64)>, ImageError> {
        let location = &item.location;
        if location.data_reference != 0 {
            return Err(ImageError(
                "the picture's data is in another file".to_owned(),
            ));
        }
        if location.method != 0 {
            return Err(ImageError(
                "the picture's data is somewhere few can't read".to_owned(),
            ));
        }
        location
            .extents
            .iter()
            .map(|&(offset, length)| {
                let start =
                    location.base.checked_add(offset).ok_or_else(damaged)?;
                let length = match length {
                    // To the end of the file.
                    0 => self.file_len.saturating_sub(start),
                    n => n,
                };
                Ok((start, length))
            })
            .collect()
    }
}

/// How many items that refer to the picture as auxiliary are looked at for
/// its alpha: real files have one or two (alpha, depth).
const MAX_AUXILIARIES: usize = 8;

/// The alpha item of `primary`, with its ID: an AV1 item that refers to it
/// as auxiliary and says it is alpha.
fn alpha_item(
    boxes: &MetaBoxes<'_>,
    primary: u32,
) -> Result<Option<(u32, Item)>, ImageError> {
    let mut auxiliaries = Vec::new();
    find_reference(boxes.iref, |kind, from, to| {
        if &kind == b"auxl" && to == primary && from != primary {
            auxiliaries.push(from);
        }
        Ok(auxiliaries.len() == MAX_AUXILIARIES)
    })?;
    for id in auxiliaries {
        if item_type(boxes.iinf, id)?.is_none_or(|kind| &kind != b"av01") {
            continue;
        }
        let properties = properties(boxes.iprp, id)?;
        if !properties.alpha {
            continue;
        }
        if let Some(location) = location(boxes.iloc, id)? {
            let item = Item {
                properties,
                location,
            };
            return Ok(Some((id, item)));
        }
    }
    Ok(None)
}

/// Finds the meta box after the file type box, and reads it.
fn read_meta(
    file: &mut ByteReader,
    file_len: u64,
) -> Result<Vec<u8>, ImageError> {
    let head = read_content(file, 0, file_len.min(HEAD_BYTES))?;
    if !signature::is_avif(&head) {
        return Err(ImageError("not an AVIF file".to_owned()));
    }
    let meta = find_meta(file, file_len)?;
    read_content(file, meta.content, meta.end)
}

/// Where the meta box of a HEIF file `file_len` long lies: among the
/// first boxes, whole, and not larger than a description of pictures is.
pub(crate) fn find_meta(
    file: &mut ByteReader,
    file_len: u64,
) -> Result<Header, ImageError> {
    let mut at = 0;
    for _ in 0..MAX_BOXES_BEFORE_META {
        if at >= file_len {
            return Err(no_picture());
        }
        let header = box_header(file, at, file_len)?;
        if header.end > file_len {
            return Err(cut_short());
        }
        if &header.kind == b"meta" {
            if header.end - header.content > MAX_META_BYTES {
                return Err(ImageError(
                    "the file's description of its picture is too large"
                        .to_owned(),
                ));
            }
            return Ok(header);
        }
        at = header.end;
    }
    Err(ImageError(
        "the file describes no picture near its start".to_owned(),
    ))
}

/// The content of the meta box among the first boxes of `head`, the start
/// of a file: all of it, or as much as `head` holds.
pub(crate) fn meta_in(head: &[u8]) -> Option<&[u8]> {
    let mut at = 0usize;
    for _ in 0..MAX_BOXES_BEFORE_META {
        let mut r = Reader::new(head.get(at..)?);
        let size = r.u32().ok()?;
        let kind = r.array::<4>().ok()?;
        let size = match size {
            // To the end of the file.
            0 => (head.len() - at) as u64,
            1 => r.number(8).ok()?,
            n => u64::from(n),
        };
        let content = head.len() - r.rest().len();
        if size < (content - at) as u64 {
            return None;
        }
        let end = usize::try_from(size).ok()?.checked_add(at)?;
        if &kind == b"meta" {
            return head.get(content..end.min(head.len()));
        }
        at = end;
    }
    None
}

/// What a HEIF file's description says of its primary item, for files
/// whose pictures are coded otherwise than in AV1 (HEIC): how its pictures
/// are coded, and the properties it has. A description cut short is read
/// as far as it goes.
pub(crate) struct Description<'a> {
    boxes: MetaBoxes<'a>,
    primary: u32,
}

impl<'a> Description<'a> {
    /// The description in `meta`, a meta box's content, all of it or its
    /// start.
    ///
    /// # Errors
    /// When it names no primary item.
    pub(crate) fn new(meta: &'a [u8]) -> Result<Description<'a>, ImageError> {
        let boxes = MetaBoxes::read(meta, false)?;
        let primary = primary_id(boxes.pitm.ok_or_else(no_picture)?)?;
        Ok(Description { boxes, primary })
    }

    /// The type of the items holding the primary item's coded pictures:
    /// its own, or for a picture derived from others (a grid, an overlay)
    /// that of the first it is made from; none when not said.
    ///
    /// # Errors
    /// When what says it is damaged.
    pub(crate) fn coding(&self) -> Result<Option<[u8; 4]>, ImageError> {
        let mut first = None;
        find_reference(self.boxes.iref, |kind, from, to| {
            if &kind == b"dimg" && from == self.primary {
                first = Some(to);
            }
            Ok(first.is_some())
        })?;
        item_type(self.boxes.iinf, first.unwrap_or(self.primary))
    }

    /// The primary item's properties, whether few knows all it needs or
    /// not.
    ///
    /// # Errors
    /// When they are damaged.
    #[cfg(any(not(feature = "heic"), target_os = "macos"))]
    pub(crate) fn properties(&self) -> Result<Properties, ImageError> {
        read_properties(self.boxes.iprp, self.primary, false)
    }
}

/// The meta box's children that matter.
struct MetaBoxes<'a> {
    pitm: Option<&'a [u8]>,
    iinf: Option<&'a [u8]>,
    iloc: Option<&'a [u8]>,
    iref: Option<&'a [u8]>,
    iprp: Option<&'a [u8]>,
}

impl<'a> MetaBoxes<'a> {
    fn new(meta: &'a [u8]) -> Result<MetaBoxes<'a>, ImageError> {
        MetaBoxes::read(meta, true)
    }

    /// The children of the meta box whose content is `meta`; unless
    /// `whole`, only those before the first that can't be read (one cut
    /// short).
    fn read(
        meta: &'a [u8],
        whole: bool,
    ) -> Result<MetaBoxes<'a>, ImageError> {
        let mut r = Reader::new(meta);
        r.full_box()?;
        let mut boxes = MetaBoxes {
            pitm: None,
            iinf: None,
            iloc: None,
            iref: None,
            iprp: None,
        };
        for found in r.boxes() {
            let (kind, content) = match found {
                Ok(found) => found,
                Err(e) if whole => return Err(e),
                Err(_) => break,
            };
            let slot = match &kind {
                b"pitm" => &mut boxes.pitm,
                b"iinf" => &mut boxes.iinf,
                b"iloc" => &mut boxes.iloc,
                b"iref" => &mut boxes.iref,
                b"iprp" => &mut boxes.iprp,
                _ => continue,
            };
            slot.get_or_insert(content);
        }
        Ok(boxes)
    }
}

fn primary_id(pitm: &[u8]) -> Result<u32, ImageError> {
    let mut r = Reader::new(pitm);
    match r.full_box()?.0 {
        0 => Ok(u32::from(r.u16()?)),
        _ => r.u32(),
    }
}

/// The type of item `id`, from the item information box.
fn item_type(
    iinf: Option<&[u8]>,
    id: u32,
) -> Result<Option<[u8; 4]>, ImageError> {
    let Some(iinf) = iinf else {
        return Ok(None);
    };
    let mut r = Reader::new(iinf);
    if r.full_box()?.0 == 0 {
        r.u16()?;
    } else {
        r.u32()?;
    }
    for found in r.boxes() {
        let (kind, content) = found?;
        if &kind != b"infe" {
            continue;
        }
        let mut entry = Reader::new(content);
        let item = match entry.full_box()?.0 {
            2 => u32::from(entry.u16()?),
            3 => entry.u32()?,
            // Older entries name no item type.
            _ => continue,
        };
        if item == id {
            entry.u16()?;
            return Ok(Some(entry.array()?));
        }
    }
    Ok(None)
}

/// Whether some reference in the item reference box makes `found` say
/// true, given its type and the items it goes from and to.
fn find_reference(
    iref: Option<&[u8]>,
    mut found: impl FnMut([u8; 4], u32, u32) -> Result<bool, ImageError>,
) -> Result<bool, ImageError> {
    let Some(iref) = iref else {
        return Ok(false);
    };
    let mut r = Reader::new(iref);
    let wide = r.full_box()?.0 != 0;
    let id = |r: &mut Reader<'_>| {
        if wide {
            r.u32()
        } else {
            r.u16().map(u32::from)
        }
    };
    for reference in r.boxes() {
        let (kind, content) = reference?;
        let mut r = Reader::new(content);
        let from = id(&mut r)?;
        for _ in 0..r.u16()? {
            if found(kind, from, id(&mut r)?)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The properties item `id` is associated with.
///
/// # Errors
/// When the item needs a property few doesn't know (one marked
/// essential).
fn properties(
    iprp: Option<&[u8]>,
    id: u32,
) -> Result<Properties, ImageError> {
    read_properties(iprp, id, true)
}

/// The properties item `id` is associated with, refused when `checked` and
/// it needs one that few doesn't know.
fn read_properties(
    iprp: Option<&[u8]>,
    id: u32,
    checked: bool,
) -> Result<Properties, ImageError> {
    let mut properties = Properties::default();
    let Some(iprp) = iprp else {
        return Ok(properties);
    };
    let mut ipco = None;
    let mut indices = Indices::default();
    for found in Reader::new(iprp).boxes() {
        let (kind, content) = found?;
        match &kind {
            b"ipco" => {
                ipco.get_or_insert(content);
            }
            b"ipma" => associations(content, id, &mut indices)?,
            _ => {}
        }
    }
    let Some(ipco) = ipco else {
        return Ok(properties);
    };
    // Properties are numbered from 1, in the order of the container's boxes;
    // the first of each kind counts.
    for (number, found) in (1..=indices.last).zip(Reader::new(ipco).boxes()) {
        let (kind, content) = found?;
        if !indices.has(number) {
            continue;
        }
        if checked
            && indices.essential(number)
            && !KNOWN_PROPERTIES.contains(&&kind)
        {
            return Err(ImageError(format!(
                "the picture needs its {} property, which few doesn't know",
                kind.escape_ascii()
            )));
        }
        read_property(kind, content, &mut properties)?;
    }
    Ok(properties)
}

/// A set of property indices (which have 15 bits), each marked essential or
/// not.
struct Indices {
    bits: [u64; 512],
    essential: [u64; 512],
    /// The highest in the set, 0 when it is empty.
    last: u16,
}

impl Default for Indices {
    fn default() -> Indices {
        Indices {
            bits: [0; 512],
            essential: [0; 512],
            last: 0,
        }
    }
}

impl Indices {
    fn add(&mut self, index: u16, essential: bool) {
        let (word, bit) = (usize::from(index / 64), 1 << (index % 64));
        self.bits[word] |= bit;
        if essential {
            self.essential[word] |= bit;
        }
        self.last = self.last.max(index);
    }

    fn has(&self, index: u16) -> bool {
        self.bits[usize::from(index / 64)] & 1 << (index % 64) != 0
    }

    fn essential(&self, index: u16) -> bool {
        self.essential[usize::from(index / 64)] & 1 << (index % 64) != 0
    }
}

/// Adds the property indices item `id` has in an association box to
/// `indices`.
fn associations(
    ipma: &[u8],
    id: u32,
    indices: &mut Indices,
) -> Result<(), ImageError> {
    let mut r = Reader::new(ipma);
    let (version, flags) = r.full_box()?;
    for _ in 0..r.u32()? {
        let item = if version < 1 {
            u32::from(r.u16()?)
        } else {
            r.u32()?
        };
        for _ in 0..r.u8()? {
            // The top bit says whether the property is essential; the rest
            // is its index, 0 for none.
            let (essential, index) = if flags & 1 != 0 {
                let n = r.u16()?;
                (n & 0x8000 != 0, n & 0x7FFF)
            } else {
                let n = r.u8()?;
                (n & 0x80 != 0, u16::from(n & 0x7F))
            };
            if item == id && index != 0 {
                indices.add(index, essential);
            }
        }
    }
    Ok(())
}

/// Reads a property into `properties` unless one of its kind was read
/// already. Kinds that don't matter for showing the picture are skipped.
fn read_property(
    kind: [u8; 4],
    content: &[u8],
    properties: &mut Properties,
) -> Result<(), ImageError> {
    let mut r = Reader::new(content);
    match &kind {
        b"ispe" if properties.size.is_none() => {
            r.full_box()?;
            properties.size = Some((r.u32()?, r.u32()?));
        }
        b"av1C" if properties.coding.is_none() => {
            let [_, _, bits, _] = r.array()?;
            let depth = match (bits & 0x40 != 0, bits & 0x20 != 0) {
                (false, _) => 8,
                (true, false) => 10,
                (true, true) => 12,
            };
            properties.coding = Some(Coding {
                depth,
                monochrome: bits & 0x10 != 0,
                subsampled: (bits & 0x08 != 0, bits & 0x04 != 0),
            });
        }
        // An ICC profile is passed over: the first description of the
        // `nclx` kind counts.
        b"colr" if properties.colour.is_none() => {
            if &r.array()? == b"nclx" {
                let (_primaries, _transfer) = (r.u16()?, r.u16()?);
                properties.colour = Some(Colour {
                    matrix: r.u16()?,
                    full_range: r.u8()? & 0x80 != 0,
                });
            }
        }
        b"irot" if properties.turns.is_none() => {
            properties.turns = Some(r.u8()? & 3);
        }
        // The width and height, each a fraction; the offsets don't change
        // the size.
        #[cfg(any(not(feature = "heic"), target_os = "macos"))]
        b"clap" if properties.crop.is_none() => {
            let (width, width_d, height, height_d) =
                (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
            if width_d != 0 && height_d != 0 {
                properties.crop = Some((width / width_d, height / height_d));
            }
        }
        b"imir" if properties.mirror.is_none() => {
            properties.mirror = Some(if r.u8()? & 1 == 0 {
                Mirror::TopBottom
            } else {
                Mirror::LeftRight
            });
        }
        b"auxC" => {
            r.full_box()?;
            let urn = r.rest().split(|&b| b == 0).next().unwrap_or_default();
            if ALPHA_URNS.contains(&urn) {
                properties.alpha = true;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Where item `id`'s data is, from the item location box.
fn location(
    iloc: Option<&[u8]>,
    id: u32,
) -> Result<Option<Location>, ImageError> {
    let Some(iloc) = iloc else {
        return Ok(None);
    };
    let mut r = Reader::new(iloc);
    let version = r.full_box()?.0;
    if version > 2 {
        return Err(damaged());
    }
    let sizes = r.u8()?;
    let (offset_size, length_size) = (sizes >> 4, sizes & 15);
    let sizes = r.u8()?;
    let base_size = sizes >> 4;
    let index_size = if version == 0 { 0 } else { sizes & 15 };
    let count = if version < 2 {
        u32::from(r.u16()?)
    } else {
        r.u32()?
    };
    for _ in 0..count {
        let item = if version < 2 {
            u32::from(r.u16()?)
        } else {
            r.u32()?
        };
        let method = if version == 0 {
            0
        } else {
            (r.u16()? & 15) as u8
        };
        let data_reference = r.u16()?;
        let base = r.number(base_size)?;
        let mut extents = Vec::new();
        for _ in 0..r.u16()? {
            r.number(index_size)?;
            let extent = (r.number(offset_size)?, r.number(length_size)?);
            if item == id {
                extents.push(extent);
            }
        }
        if item == id {
            return Ok(Some(Location {
                method,
                data_reference,
                base,
                extents,
            }));
        }
    }
    Ok(None)
}
