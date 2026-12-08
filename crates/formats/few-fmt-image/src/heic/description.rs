//! Whether a decoder may read a file's description (its meta box), told
//! before it does, and what the description says that few needs before
//! the system's decoder reads a file.
//!
//! The limits are heic-rs's, and they hold for the system's decoder too:
//! ImageIO takes over a second just to describe a file whose one picture
//! has 4 million property associations, and two to decode it.
//!
//! heic-rs 0.1.4 reads every item location, information, reference and
//! property box in the meta box and keeps the last of each kind, so one
//! that came earlier is never counted. It makes room for every item,
//! extent, property, association and reference listed, for an extent 24
//! bytes even when it takes none in the file. It finds each property
//! association among all those before it, and for each association of an
//! item it is asked about keeps a turn, mirroring or crop, or parses a
//! stream's configuration (`hvcC`) again, keeping 16 bytes for each unit it
//! lists. So a description is read only
//! when it has at most one box of each of those kinds (the property
//! container once, an association box once for each version and flags),
//! and lists few enough of each thing that reading it takes little memory
//! and time.

use few_doc::ImageError;

use crate::avif::boxes::{Reader, damaged};

/// The most items the description may locate, describe or associate
/// properties with, and the most properties it may have: far more than
/// files have (an iPhone photo has a few hundred items, a picture as large
/// as few shows at most 4096 tiles), and few enough that heic-rs's search
/// through the associations stays quick.
const MAX_ITEMS: u64 = 16_384;

/// The most extents the item locations may list, items together: 1.5 MiB
/// as heic-rs keeps them.
const MAX_EXTENTS: u64 = 65_536;

/// The most items the references may name, references together.
const MAX_REFERENCES: u64 = 65_536;

/// The most property associations an item may have, its entries together:
/// heic-rs keeps a turn, mirroring or crop for each, and reads a stream's
/// configuration again for each. Files have a few (an iPhone photo's items
/// at most 6).
const MAX_ASSOCIATIONS_PER_ITEM: u64 = 64;

/// The most property associations there may be, items together.
const MAX_ASSOCIATIONS: u64 = 65_536;

/// The most auxiliary pictures (alpha, depth, gain maps) that may refer to
/// one item: heic-rs reads the properties of each in turn to find an item's
/// transparency. An iPhone photo has 6.
const MAX_AUXILIARIES: u64 = 16;

/// The most bytes a stream configuration (`hvcC`) may take, header
/// included: heic-rs parses it again for each association with it and each
/// time a tile is looked at. Files' take a few hundred.
const MAX_CONFIGURATION_BYTES: usize = 4096;

/// The most parameter set units a stream configuration may list, its
/// arrays together. Files' list 3.
const MAX_CONFIGURATION_UNITS: u64 = 32;

/// Whether a box's content lists few enough for heic-rs to keep.
type Fits = fn(&[u8]) -> Result<bool, ImageError>;

/// Whether heic-rs may read the description whose content is `meta` (all
/// of the meta box after its header).
///
/// # Errors
/// The file is damaged when a box heic-rs keeps one of is there twice, it
/// lists more than heic-rs may keep, or it can't be read.
pub(super) fn readable(meta: &[u8]) -> Result<(), ImageError> {
    let mut r = Reader::new(meta);
    r.full_box()?;
    // Item locations, information, references and properties.
    let mut seen = [false; 4];
    for found in r.boxes() {
        let (kind, content) = found?;
        let (slot, fits): (usize, Fits) = match &kind {
            b"iloc" => (0, locations_fit),
            b"iinf" => (1, information_fits),
            b"iref" => (2, references_fit),
            b"iprp" => (3, properties_fit),
            _ => continue,
        };
        if std::mem::replace(&mut seen[slot], true) || !fits(content)? {
            return Err(damaged());
        }
    }
    Ok(())
}

/// Whether the item location box `iloc` lists at most [`MAX_ITEMS`] items
/// and [`MAX_EXTENTS`] extents. Extents that take no room in the box are
/// counted without being stepped through.
fn locations_fit(iloc: &[u8]) -> Result<bool, ImageError> {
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
    let items = if version < 2 {
        u32::from(r.u16()?)
    } else {
        r.u32()?
    };
    if u64::from(items) > MAX_ITEMS {
        return Ok(false);
    }
    let mut extents = 0u64;
    for _ in 0..items {
        // The item's ID, and from version 1 its construction method.
        if version < 2 {
            r.u16()?;
        } else {
            r.u32()?;
        }
        if version != 0 {
            r.u16()?;
        }
        // The data reference, then the base offset.
        r.u16()?;
        r.number(base_size)?;
        let listed = r.u16()?;
        extents += u64::from(listed);
        if extents > MAX_EXTENTS {
            return Ok(false);
        }
        if offset_size + length_size + index_size > 0 {
            for _ in 0..listed {
                r.number(index_size)?;
                r.number(offset_size)?;
                r.number(length_size)?;
            }
        }
    }
    Ok(true)
}

/// Whether the item information box `iinf` describes at most
/// [`MAX_ITEMS`] items, as it says and as it holds.
fn information_fits(iinf: &[u8]) -> Result<bool, ImageError> {
    let mut r = Reader::new(iinf);
    let said = if r.full_box()?.0 == 0 {
        u32::from(r.u16()?)
    } else {
        r.u32()?
    };
    let mut held = 0u64;
    for found in r.boxes() {
        found?;
        held += 1;
    }
    Ok(u64::from(said) <= MAX_ITEMS && held <= MAX_ITEMS)
}

/// Whether the item reference box `iref` names at most
/// [`MAX_REFERENCES`] items, its references together, holds at most that
/// many references, and has at most [`MAX_AUXILIARIES`] auxiliary
/// references (`auxl`) naming any one item.
fn references_fit(iref: &[u8]) -> Result<bool, ImageError> {
    let mut r = Reader::new(iref);
    let wide = r.full_box()?.0 != 0;
    let id = |r: &mut Reader<'_>| {
        if wide {
            r.u32()
        } else {
            r.u16().map(u32::from)
        }
    };
    let (mut references, mut named) = (0u64, 0u64);
    let mut auxiliaries = std::collections::HashMap::new();
    for found in r.boxes() {
        let (kind, content) = found?;
        let mut r = Reader::new(content);
        id(&mut r)?;
        references += 1;
        let listed = r.u16()?;
        named += u64::from(listed);
        if references > MAX_REFERENCES || named > MAX_REFERENCES {
            return Ok(false);
        }
        if &kind == b"auxl" {
            // Each item it names once, as heic-rs looks them up.
            let mut to = Vec::with_capacity(usize::from(listed));
            for _ in 0..listed {
                to.push(id(&mut r)?);
            }
            to.sort_unstable();
            to.dedup();
            for item in to {
                let count = auxiliaries.entry(item).or_insert(0u64);
                *count += 1;
                if *count > MAX_AUXILIARIES {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Whether the stream configuration `hvcC` (its content) takes at most
/// [`MAX_CONFIGURATION_BYTES`] and lists at most
/// [`MAX_CONFIGURATION_UNITS`] units: after 22 bytes about the stream, the
/// number of arrays, then each array's unit type, how many units, and each
/// unit's length and bytes.
fn configuration_fits(hvcc: &[u8]) -> Result<bool, ImageError> {
    if hvcc.len() + 8 > MAX_CONFIGURATION_BYTES {
        return Ok(false);
    }
    let mut r = Reader::new(hvcc);
    r.bytes(22)?;
    let mut units = 0u64;
    for _ in 0..r.u8()? {
        r.u8()?;
        let listed = r.u16()?;
        units += u64::from(listed);
        if units > MAX_CONFIGURATION_UNITS {
            return Ok(false);
        }
        for _ in 0..listed {
            let length = r.u16()?;
            r.bytes(usize::from(length))?;
        }
    }
    Ok(true)
}

/// Whether the item properties box `iprp` holds one property container, of
/// at most [`MAX_ITEMS`] properties, and at most one association box for
/// each version and flags, listing at most [`MAX_ITEMS`] entries together,
/// at most [`MAX_ASSOCIATIONS`] associations, and for an item (whose
/// entries heic-rs puts together) at most [`MAX_ASSOCIATIONS_PER_ITEM`].
fn properties_fit(iprp: &[u8]) -> Result<bool, ImageError> {
    let (mut containers, mut properties) = (0, 0u64);
    // Versions 0 and 1, each with flags 0 or 1 (the association's width).
    let mut kinds_seen = [false; 4];
    let (mut entries, mut associations) = (0u64, 0u64);
    let mut per_item = std::collections::HashMap::new();
    for found in Reader::new(iprp).boxes() {
        let (kind, content) = found?;
        match &kind {
            b"ipco" => {
                containers += 1;
                for property in Reader::new(content).boxes() {
                    let (kind, content) = property?;
                    properties += 1;
                    if &kind == b"hvcC" && !configuration_fits(content)? {
                        return Ok(false);
                    }
                }
            }
            b"ipma" => {
                let mut r = Reader::new(content);
                let (version, flags) = r.full_box()?;
                let kind = usize::from(version.min(1)) * 2
                    + usize::from(flags & 1 != 0);
                if version > 1
                    || flags > 1
                    || std::mem::replace(&mut kinds_seen[kind], true)
                {
                    return Ok(false);
                }
                let listed = r.u32()?;
                entries += u64::from(listed);
                if entries > MAX_ITEMS {
                    return Ok(false);
                }
                for _ in 0..listed {
                    let item = if version == 0 {
                        u32::from(r.u16()?)
                    } else {
                        r.u32()?
                    };
                    let count = u64::from(r.u8()?);
                    for _ in 0..count {
                        if flags & 1 == 0 {
                            r.u8()?;
                        } else {
                            r.u16()?;
                        }
                    }
                    associations += count;
                    let on_item = per_item.entry(item).or_insert(0u64);
                    *on_item += count;
                    if *on_item > MAX_ASSOCIATIONS_PER_ITEM
                        || associations > MAX_ASSOCIATIONS
                    {
                        return Ok(false);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(containers <= 1 && properties <= MAX_ITEMS)
}

/// The boxes of `kind` among the children of the box whose content is
/// `parent`, after `skip` bytes (a full box's version and flags).
#[cfg(target_os = "macos")]
fn children<'a>(
    parent: &'a [u8],
    skip: usize,
    kind: &'a [u8; 4],
) -> Result<impl Iterator<Item = Result<&'a [u8], ImageError>>, ImageError> {
    let mut r = Reader::new(parent);
    r.bytes(skip)?;
    Ok(r.boxes().filter_map(move |found| match found {
        Ok((found, content)) => (&found == kind).then_some(Ok(content)),
        Err(e) => Some(Err(e)),
    }))
}

/// The coded size of each picture stream the description `meta` (its meta
/// box's content) configures: what the base layer's sequence parameter
/// sets in its stream configurations (`hvcC`) say, which is what a decoder
/// makes room for, whatever the description says the picture's size is. A
/// set that can't be read gives none.
///
/// # Errors
/// When a box can't be read. [`readable`] first keeps the work small.
#[cfg(target_os = "macos")]
pub(super) fn stream_sizes(
    meta: &[u8],
) -> Result<Vec<(u32, u32)>, ImageError> {
    let mut sizes = Vec::new();
    for iprp in children(meta, 4, b"iprp")? {
        for ipco in children(iprp?, 0, b"ipco")? {
            for hvcc in children(ipco?, 0, b"hvcC")? {
                // As `configuration_fits` steps through it.
                let mut r = Reader::new(hvcc?);
                r.bytes(22)?;
                for _ in 0..r.u8()? {
                    r.u8()?;
                    for _ in 0..r.u16()? {
                        let length = r.u16()?;
                        let unit = r.bytes(usize::from(length))?;
                        if super::sps::is_sps(unit) {
                            sizes.extend(
                                super::sps::read(unit).map(|sps| sps.size),
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(sizes)
}

/// Where the data of the items the description `meta` locates in the file
/// ends (data in the description, or made of other items', lies in none);
/// none when an extent runs to the end of the file (a length of 0).
///
/// # Errors
/// When the item locations can't be read. [`readable`] first keeps the work
/// small.
#[cfg(target_os = "macos")]
pub(super) fn data_end(meta: &[u8]) -> Result<Option<u64>, ImageError> {
    let mut end = 0u64;
    for iloc in children(meta, 4, b"iloc")? {
        // As `locations_fit` steps through it.
        let mut r = Reader::new(iloc?);
        let version = r.full_box()?.0;
        if version > 2 {
            return Err(damaged());
        }
        let sizes = r.u8()?;
        let (offset_size, length_size) = (sizes >> 4, sizes & 15);
        let sizes = r.u8()?;
        let base_size = sizes >> 4;
        let index_size = if version == 0 { 0 } else { sizes & 15 };
        let items = if version < 2 {
            u32::from(r.u16()?)
        } else {
            r.u32()?
        };
        for _ in 0..items {
            if version < 2 {
                r.u16()?;
            } else {
                r.u32()?;
            }
            let method = if version == 0 { 0 } else { r.u16()? & 15 };
            // The data reference, then the base offset.
            r.u16()?;
            let base = r.number(base_size)?;
            let listed = r.u16()?;
            if offset_size + length_size + index_size == 0 {
                // Extents of no length, each running to the end.
                if method == 0 && listed > 0 {
                    return Ok(None);
                }
                continue;
            }
            for _ in 0..listed {
                r.number(index_size)?;
                let (offset, length) =
                    (r.number(offset_size)?, r.number(length_size)?);
                if method == 0 {
                    if length == 0 {
                        return Ok(None);
                    }
                    end = end.max(
                        base.saturating_add(offset).saturating_add(length),
                    );
                }
            }
        }
    }
    Ok(Some(end))
}
