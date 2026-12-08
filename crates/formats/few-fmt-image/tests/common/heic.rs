//! Helpers for the HEIC tests: fixtures, and a picture's sequence parameter
//! set rewritten to claim another size.

use super::avif::content;
use super::{be32, fixture, patched};

pub fn heic(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

/// The big-endian `u16` at `at`.
fn be16(file: &[u8], at: usize) -> usize {
    usize::from(u16::from_be_bytes([file[at], file[at + 1]]))
}

/// The bytes of a NAL unit's payload with the emulation prevention bytes
/// (a 3 after two zeros) taken out.
fn unescaped(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &b in payload {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// `rbsp` with an emulation prevention byte put in wherever two zeros are
/// followed by a byte of 3 or less.
fn escaped(rbsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rbsp.len() + 8);
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

fn bit(bytes: &[u8], at: usize) -> bool {
    bytes[at / 8] & (0x80 >> (at % 8)) != 0
}

/// An Exp-Golomb number read at bit `at`, and where it ends.
fn ue(bytes: &[u8], mut at: usize) -> (u32, usize) {
    let mut zeros = 0;
    while !bit(bytes, at) {
        zeros += 1;
        at += 1;
    }
    at += 1;
    let mut value = 1u64;
    for _ in 0..zeros {
        value = value << 1 | u64::from(bit(bytes, at));
        at += 1;
    }
    ((value - 1) as u32, at)
}

/// Bits written one after another.
#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    len: usize,
}

impl Writer {
    fn bit(&mut self, set: bool) {
        if self.len.is_multiple_of(8) {
            self.bytes.push(0);
        }
        if set {
            self.bytes[self.len / 8] |= 0x80 >> (self.len % 8);
        }
        self.len += 1;
    }

    fn ue(&mut self, value: u32) {
        let coded = u64::from(value) + 1;
        let width = 64 - coded.leading_zeros() as usize;
        for _ in 1..width {
            self.bit(false);
        }
        for i in (0..width).rev() {
            self.bit(coded >> i & 1 != 0);
        }
    }
}

/// `file` with the big-endian `u32` at `at` moved by `by`.
fn moved(file: Vec<u8>, at: usize, by: i64) -> Vec<u8> {
    let value = be32(&file, at) as i64 + by;
    patched(file, at, &(value as u32).to_be_bytes())
}

/// Where the one picture's data of a single-picture file starts is said:
/// its one extent's offset. The location box is version 0 with 4-byte
/// offsets and lengths and no base offset.
fn data_offset_at(file: &[u8]) -> usize {
    let iloc = content(file, b"iloc");
    assert_eq!(file[iloc + 4..iloc + 6], [0x44, 0], "a plain location box");
    // Past the version and flags, sizes and item count: the item's ID and
    // data reference, then the extent count and the extent.
    iloc + 14
}

/// The single-picture fixture `name` with its stream's sequence parameter
/// set rewritten by `rewrite` (its RBSP in, the new RBSP up to the stop bit
/// out), the boxes holding it grown to fit and the picture's data moved on
/// as far.
fn with_sps(name: &str, rewrite: impl FnOnce(&[u8]) -> Writer) -> Vec<u8> {
    let file = heic(name);
    // The record: 22 bytes, then the number of arrays; each array: the
    // type of its units, how many there are, then each one's length and
    // bytes.
    let hvcc = content(&file, b"hvcC");
    let mut at = hvcc + 23;
    let mut sps = None;
    for _ in 0..file[hvcc + 22] {
        let kind = file[at] & 0x3F;
        let units = be16(&file, at + 1);
        at += 3;
        for _ in 0..units {
            let len = be16(&file, at);
            if kind == 33 {
                sps = Some((at + 2, len));
            }
            at += 2 + len;
        }
    }
    let (start, len) = sps.expect("a sequence parameter set");
    let mut out = rewrite(&unescaped(&file[start + 2..start + len]));
    out.bit(true);
    let mut nal = file[start..start + 2].to_vec();
    nal.extend(escaped(&out.bytes));
    let grown = nal.len() as i64 - len as i64;
    let mut file = file;
    file.splice(start..start + len, nal.iter().copied());
    let mut file =
        patched(file, start - 2, &(nal.len() as u16).to_be_bytes());
    for kind in [b"hvcC", b"ipco", b"iprp", b"meta"] {
        let size = content(&file, kind) - 8;
        file = moved(file, size, grown);
    }
    let at = data_offset_at(&file);
    moved(file, at, grown)
}

/// The bits of `rbsp` from `from` to its stop bit (the last bit set).
fn rest(out: &mut Writer, rbsp: &[u8], from: usize) {
    let last = rbsp.len() - 1;
    let stop = last * 8 + 7 - rbsp[last].trailing_zeros() as usize;
    for i in from..stop {
        out.bit(bit(rbsp, i));
    }
}

/// The single-picture fixture `name` with its stream's sequence parameter
/// set saying its pictures are `w` by `h` as coded. (Its stream has one
/// sub-layer.)
pub fn sps_claiming(name: &str, w: u32, h: u32) -> Vec<u8> {
    with_sps(name, |rbsp| {
        // One sub-layer: the parameter set's first byte, then 96 bits of
        // profile, tier and level. Then its ID, the chroma format (and
        // with 4:4:4 a flag), the width and the height.
        assert_eq!(rbsp[0] >> 1 & 7, 0, "one sub-layer");
        let (_, after_id) = ue(rbsp, 8 + 96);
        let (chroma, mut size_at) = ue(rbsp, after_id);
        if chroma == 3 {
            size_at += 1;
        }
        let (_, after_width) = ue(rbsp, size_at);
        let (_, after_height) = ue(rbsp, after_width);
        let mut out = Writer::default();
        for i in 0..size_at {
            out.bit(bit(rbsp, i));
        }
        out.ue(w);
        out.ue(h);
        rest(&mut out, rbsp, after_height);
        out
    })
}

/// `file` with a box of `kind`, `size` bytes in all, put before its meta
/// box, and its pictures' data moved on as far. (A single-picture file.)
pub fn with_box_before_meta(
    file: &[u8],
    kind: &[u8; 4],
    size: u32,
) -> Vec<u8> {
    let meta = content(file, b"meta") - 8;
    let mut out = file[..meta].to_vec();
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(kind);
    out.resize(out.len() + size as usize - 8, 0);
    out.extend_from_slice(&file[meta..]);
    let at = data_offset_at(&out);
    moved(out, at, i64::from(size))
}

/// One item's location: where its bytes are, built how (0: in the file,
/// 1: in the meta box's `idat`, 2: from other items), and its extents.
#[derive(Clone, Debug)]
pub struct Location {
    pub id: u16,
    pub method: u16,
    pub base: u32,
    pub extents: Extents,
}

/// An item's extents.
#[derive(Clone, Debug)]
pub enum Extents {
    /// Offset and length of each; a length of 0 runs to the end.
    Listed(Vec<(u32, u32)>),
    /// That many, each the whole of what it lies in past the base.
    Whole(u16),
}

/// The item locations of `file`, whose location box is version 0 or 1
/// with 4-byte offsets and lengths, and a base offset of 0 or 4 bytes.
pub fn locations(file: &[u8]) -> Vec<Location> {
    let iloc = content(file, b"iloc");
    let version = file[iloc];
    assert!(
        version < 2 && file[iloc + 4] == 0x44,
        "a plain location box"
    );
    let base_bytes = usize::from(file[iloc + 5] >> 4);
    let mut at = iloc + 8;
    (0..be16(file, iloc + 6))
        .map(|_| {
            let id = be16(file, at) as u16;
            at += 2;
            let method = if version == 1 {
                at += 2;
                be16(file, at - 2) as u16 & 15
            } else {
                0
            };
            at += 2;
            let base = if base_bytes == 4 { be32(file, at) } else { 0 };
            at += base_bytes;
            let count = be16(file, at);
            at += 2;
            let extents = Extents::Listed(
                (0..count)
                    .map(|_| {
                        at += 8;
                        (be32(file, at - 8), be32(file, at - 4))
                    })
                    .collect(),
            );
            Location {
                id,
                method,
                base,
                extents,
            }
        })
        .collect()
}

/// `file` with its location box replaced by one of `locations` (version 1,
/// 4-byte base offsets; extents of `extent_bytes` bytes each for offset and
/// for length, 4 or 0: then every extent takes no room and is the whole of
/// what it lies in, past the base) and, when given, its `idat` box's
/// content by `idat`. The
/// meta box is rebuilt, and the data in the file after it is moved on as
/// far as it grew: the base offset of every item in the file grows by as
/// much.
pub fn relocated(
    file: &[u8],
    locations: &[Location],
    idat: Option<&[u8]>,
    extent_bytes: u8,
) -> Vec<u8> {
    let meta = content(file, b"meta") - 8;
    let meta_end = meta + be32(file, meta) as usize;
    let iloc_box = |grown: i64| {
        let mut body =
            vec![1, 0, 0, 0, extent_bytes << 4 | extent_bytes, 4 << 4];
        body.extend_from_slice(&(locations.len() as u16).to_be_bytes());
        for l in locations {
            body.extend_from_slice(&l.id.to_be_bytes());
            body.extend_from_slice(&l.method.to_be_bytes());
            body.extend_from_slice(&[0, 0]);
            let base = if l.method == 0 {
                (i64::from(l.base) + grown) as u32
            } else {
                l.base
            };
            body.extend_from_slice(&base.to_be_bytes());
            let (count, listed) = match &l.extents {
                Extents::Listed(extents) => {
                    (extents.len() as u16, &extents[..])
                }
                Extents::Whole(n) => (*n, &[][..]),
            };
            body.extend_from_slice(&count.to_be_bytes());
            if extent_bytes == 4 {
                for i in 0..usize::from(count) {
                    let (offset, length) =
                        listed.get(i).copied().unwrap_or((0, 0));
                    body.extend_from_slice(&offset.to_be_bytes());
                    body.extend_from_slice(&length.to_be_bytes());
                }
            }
        }
        boxed(b"iloc", &body)
    };
    // The meta box's children, in their order, those replaced.
    let build = |grown: i64| {
        let mut body = file[meta + 8..meta + 12].to_vec();
        let mut at = meta + 12;
        while at < meta_end {
            let size = be32(file, at) as usize;
            match (&file[at + 4..at + 8], idat) {
                (b"iloc", _) => body.extend(iloc_box(grown)),
                (b"idat", Some(idat)) => body.extend(boxed(b"idat", idat)),
                _ => body.extend_from_slice(&file[at..at + size]),
            }
            at += size;
        }
        boxed(b"meta", &body)
    };
    let grown = build(0).len() as i64 - (meta_end - meta) as i64;
    let mut out = file[..meta].to_vec();
    out.extend(build(grown));
    out.extend_from_slice(&file[meta_end..]);
    out
}

/// quadrants-grid.heic with its grid's description (in `idat`, padded to
/// 30 000 bytes) put together from `pieces` extents, each the whole of
/// `idat`: `pieces` × 30 000 bytes asked for, from a file of about
/// 8 × `pieces` + 32 000.
pub fn description_in_pieces(pieces: u16) -> Vec<u8> {
    let grid = heic("quadrants-grid.heic");
    let mut locations = locations(&grid);
    let description = locations
        .iter_mut()
        .find(|l| l.method == 1)
        .expect("the grid's description in idat");
    description.extents = Extents::Whole(pieces);
    let idat = content(&grid, b"idat");
    let mut padded = grid[idat..idat + 8].to_vec();
    padded.resize(30_000, 0);
    relocated(&grid, &locations, Some(&padded), 4)
}

/// quadrants.heic with its picture's data put together from `pieces`
/// extents that take no room in the file, each running from where its data
/// starts to the end of the file, which is padded with 60 000 bytes:
/// `pieces` × 60 000 bytes asked for.
pub fn picture_in_pieces(pieces: u16) -> Vec<u8> {
    let file = heic("quadrants.heic");
    let mut locations = locations(&file);
    locations[0].base = data_start(&locations[0]);
    locations[0].extents = Extents::Whole(pieces);
    let mut out = relocated(&file, &locations, None, 0);
    out.resize(out.len() + 60_000, 0);
    out
}

/// quadrants.heic with `items` more items listed in its location box, each
/// of 65 535 extents that take no room: about 1.5 MB of extents for each,
/// from 12 bytes. The picture's own data is one such extent, from where it
/// starts to the end of the file.
pub fn extents_without_end(items: u16) -> Vec<u8> {
    let file = heic("quadrants.heic");
    let mut locations = locations(&file);
    locations[0].base = data_start(&locations[0]);
    locations[0].extents = Extents::Whole(1);
    for id in 0..items {
        locations.push(Location {
            id: 1000 + id,
            method: 0,
            base: 0,
            extents: Extents::Whole(65_535),
        });
    }
    relocated(&file, &locations, None, 0)
}

/// Where the data of an item of one listed extent starts in the file.
fn data_start(location: &Location) -> u32 {
    match &location.extents {
        Extents::Listed(extents) if extents.len() == 1 => {
            location.base + extents[0].0
        }
        other => panic!("not one extent: {other:?}"),
    }
}

/// A box of `kind` holding `body`.
pub fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

/// Where each box along `path` lies in `file`, its start and its size:
/// the first top-level box of `path[0]`'s kind, then the first child of
/// `path[1]`'s kind in it, and so on.
fn boxes_along(file: &[u8], path: &[&[u8; 4]]) -> Vec<(usize, usize)> {
    let mut along: Vec<(usize, usize)> = Vec::new();
    let (mut at, mut end) = (0, file.len());
    for kind in path {
        let found = loop {
            assert!(
                at + 8 <= end,
                "no {} box",
                String::from_utf8_lossy(*kind)
            );
            let size = be32(file, at) as usize;
            if &file[at + 4..at + 8] == *kind {
                break (at, size);
            }
            at += size;
        };
        along.push(found);
        // Its children follow its header, and a meta box's version and
        // flags.
        at = found.0 + if *kind == b"meta" { 12 } else { 8 };
        end = found.0 + found.1;
    }
    along
}

/// The box along `path` in `file`, whole.
pub fn box_along(file: &[u8], path: &[&[u8; 4]]) -> Vec<u8> {
    let (start, size) = *boxes_along(file, path).last().unwrap();
    file[start..start + size].to_vec()
}

/// `file` with every box of `along` grown by `by`, and its one picture's
/// data moved on as far.
fn grown_by(mut file: Vec<u8>, along: &[(usize, usize)], by: i64) -> Vec<u8> {
    for &(start, _) in along {
        file = moved(file, start, by);
    }
    let at = data_offset_at(&file);
    moved(file, at, by)
}

/// The single-picture `file` with the box `child` put last in the box along
/// `path` (the meta box, or one in it), the boxes holding it grown to fit
/// and the picture's data moved on as far.
pub fn with_child(file: &[u8], path: &[&[u8; 4]], child: &[u8]) -> Vec<u8> {
    let along = boxes_along(file, path);
    let (start, size) = *along.last().unwrap();
    let mut out = file.to_vec();
    out.splice(start + size..start + size, child.iter().copied());
    grown_by(out, &along, child.len() as i64)
}

/// The single-picture `file` with what follows the header of the box along
/// `path` replaced by `body`, the boxes holding it resized and the
/// picture's data moved as far.
pub fn with_body(file: &[u8], path: &[&[u8; 4]], body: &[u8]) -> Vec<u8> {
    let along = boxes_along(file, path);
    let (start, size) = *along.last().unwrap();
    let mut out = file.to_vec();
    out.splice(start + 8..start + size, body.iter().copied());
    grown_by(out, &along, body.len() as i64 - (size - 8) as i64)
}

/// Where the first property of `kind` is in the property container of
/// `file`, counting from 1 as associations do.
pub fn property_index(file: &[u8], kind: &[u8; 4]) -> u8 {
    let (start, size) = *boxes_along(file, &[b"meta", b"iprp", b"ipco"])
        .last()
        .unwrap();
    let (mut at, mut index) = (start + 8, 1);
    while at < start + size {
        if &file[at + 4..at + 8] == kind {
            return index;
        }
        at += be32(file, at) as usize;
        index += 1;
    }
    panic!("no {} property", String::from_utf8_lossy(kind));
}

/// quadrants.heic whose property associations (version 0, 1-byte
/// associations) are its own, then `entries` more entries for its picture,
/// each associating it with its rotation 255 times more.
pub fn turned_over_and_over(entries: u32) -> Vec<u8> {
    let file = heic("quadrants.heic");
    let ipma = box_along(&file, &[b"meta", b"iprp", b"ipma"]);
    assert_eq!(ipma[8..12], [0; 4], "version 0, no flags");
    let mut body = ipma[8..12].to_vec();
    body.extend_from_slice(&(be32(&ipma, 12) + entries).to_be_bytes());
    body.extend_from_slice(&ipma[16..]);
    let rotation = property_index(&file, b"irot");
    for _ in 0..entries {
        body.extend_from_slice(&1u16.to_be_bytes());
        body.push(255);
        body.extend(std::iter::repeat_n(rotation, 255));
    }
    with_body(&file, &[b"meta", b"iprp", b"ipma"], &body)
}

/// A NAL unit that decoding passes over: supplemental information (type
/// 39) with one byte of payload.
pub const SEI: &[u8] = &[0x4E, 0x01, 0x80];

/// quadrants.heic's picture data, its NAL units with their 4-byte lengths,
/// followed by `more` units, each with its length.
pub fn picture_units(more: &[&[u8]]) -> Vec<u8> {
    let file = heic("quadrants.heic");
    let Extents::Listed(extents) = &locations(&file)[0].extents else {
        unreachable!()
    };
    let (offset, length) = (extents[0].0 as usize, extents[0].1 as usize);
    let mut data = file[offset..offset + length].to_vec();
    for unit in more {
        data.extend_from_slice(&(unit.len() as u32).to_be_bytes());
        data.extend_from_slice(unit);
    }
    data
}

/// A supplemental information unit holding `sequences` emulation prevention
/// sequences (00 00 03) and nothing else besides its header and last byte.
pub fn sei_with(sequences: usize) -> Vec<u8> {
    let mut unit = SEI[..2].to_vec();
    for _ in 0..sequences {
        unit.extend_from_slice(&[0, 0, 3]);
    }
    unit.push(0x80);
    unit
}

/// `file`, a single-picture file whose picture's data is one extent, with
/// that data in two extents, the first `first` bytes long.
pub fn in_two_extents(file: &[u8], first: u32) -> Vec<u8> {
    let mut locations = locations(file);
    let Extents::Listed(extents) = &locations[0].extents else {
        unreachable!()
    };
    let (offset, length) = extents[0];
    assert!(first < length);
    locations[0].extents = Extents::Listed(vec![
        (offset, first),
        (offset + first, length - first),
    ]);
    relocated(file, &locations, None, 4)
}

/// quadrants.heic with its picture's data, which ends the file, replaced
/// by `data`: its one extent's length and the media data box's size follow.
pub fn with_picture_data(data: &[u8]) -> Vec<u8> {
    let file = heic("quadrants.heic");
    let Extents::Listed(extents) = &locations(&file)[0].extents else {
        unreachable!()
    };
    let offset = extents[0].0 as usize;
    assert_eq!(
        offset + extents[0].1 as usize,
        file.len(),
        "data at the end"
    );
    let mut out = file[..offset].to_vec();
    out.extend_from_slice(data);
    // A version 0 location box with 4-byte offsets, no base: the extent's
    // length past its version and flags, sizes, item count, the item's ID,
    // data reference, extent count and offset.
    let iloc = content(&out, b"iloc");
    let out = patched(out, iloc + 18, &(data.len() as u32).to_be_bytes());
    // Its media data box has a 64-bit size, after its type.
    let mdat = content(&out, b"mdat");
    let size = (out.len() + 16 - offset) as u64;
    patched(out, mdat, &size.to_be_bytes())
}

/// quadrants.heic whose stream configuration (`hvcC`, 113 bytes with 3
/// units) has `arrays` more arrays of supplemental information units, each
/// `units` units of 2 bytes, and its picture associated with that
/// configuration `again` times more.
pub fn with_configuration(arrays: u8, units: u16, again: usize) -> Vec<u8> {
    let file = heic("quadrants.heic");
    let ipco = box_along(&file, &[b"meta", b"iprp", b"ipco"]);
    let hvcc_index = property_index(&file, b"hvcC");
    let mut body = Vec::new();
    let (mut at, mut index) = (8, 1);
    while at < ipco.len() {
        let child = &ipco[at..at + be32(&ipco, at) as usize];
        if index == hvcc_index {
            let mut content = child[8..].to_vec();
            content[22] += arrays;
            for _ in 0..arrays {
                content.push(0x80 | 39);
                content.extend_from_slice(&units.to_be_bytes());
                for _ in 0..units {
                    content.extend_from_slice(&2u16.to_be_bytes());
                    content.extend_from_slice(&SEI[..2]);
                }
            }
            body.extend_from_slice(&boxed(b"hvcC", &content));
        } else {
            body.extend_from_slice(child);
        }
        at += child.len();
        index += 1;
    }
    let file = with_body(&file, &[b"meta", b"iprp", b"ipco"], &body);
    // A second entry for the picture, which heic-rs puts with its first.
    let ipma = box_along(&file, &[b"meta", b"iprp", b"ipma"]);
    let mut associations = ipma[8..12].to_vec();
    associations.extend_from_slice(&(be32(&ipma, 12) + 1).to_be_bytes());
    associations.extend_from_slice(&ipma[16..]);
    associations.extend_from_slice(&1u16.to_be_bytes());
    associations.push(again as u8);
    associations.extend(std::iter::repeat_n(hvcc_index, again));
    with_body(&file, &[b"meta", b"iprp", b"ipma"], &associations)
}

/// quadrants.heic with a second item location box after its own, listing
/// `items` items of 65 535 extents that take no room: 6 bytes each, 1.5 MiB
/// as a reader keeping 24 bytes an extent holds them.
pub fn second_iloc(items: u16) -> Vec<u8> {
    let mut body = vec![0, 0, 0, 0, 0, 0];
    body.extend_from_slice(&items.to_be_bytes());
    for id in 0..items {
        body.extend_from_slice(&(1000 + id).to_be_bytes());
        body.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
    }
    with_child(&heic("quadrants.heic"), &[b"meta"], &boxed(b"iloc", &body))
}
