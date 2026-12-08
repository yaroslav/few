//! few's own reading of a 7z file's start and headers, before the 7z crate
//! reads them, as the zip end is read before the zip crate: bounds around the
//! crate.
//!
//! The crate decodes an encoded header to whatever size it declares before
//! reading it, and allocates for every count a header declares up to the
//! header's own length (a few KiB of LZMA can unpack to a header of millions
//! of files). So few reads the start header and checks its CRC; reads the
//! next header (at most [`MAX_HEADER_BYTES`]) and checks its CRC; decodes an
//! encoded one itself (copy, LZMA or LZMA2, one coder, at most
//! [`MAX_HEADER_BYTES`], its dictionary no larger than what it unpacks to);
//! and walks the header as the crate will, refusing past its bounds: more
//! files than a comic may have, folders of more than four coders, a
//! dictionary past [`MAX_DICTIONARY`], an encrypted folder.

use std::borrow::Cow;
use std::io::Read;

use few_stream::ByteStore;
use flate2::Crc;

use super::super::ComicError;
use super::super::archives::fill;

/// The most bytes a 7z's next header, or its encoded header unpacked, may
/// take.
pub(crate) const MAX_HEADER_BYTES: u64 = 16 << 20;

/// The largest LZMA or LZMA2 dictionary few decodes with: few-unpack's
/// bound.
pub(crate) const MAX_DICTIONARY: u64 = 512 << 20;

/// The most files a 7z may list: a comic's pages and what lies beside them.
pub(crate) const MAX_FILES: u64 = 1 << 16;

/// The most folders (blocks) it may have: one a file at most.
const MAX_FOLDERS: u64 = MAX_FILES;

/// The most packed streams it may have: four a folder at most (BCJ2's).
const MAX_PACK_STREAMS: u64 = 4 * MAX_FILES;

/// The most coders a folder may chain, and streams a coder may take or give:
/// BCJ2 and its three LZMA coders, BCJ2's four streams in.
const MAX_CODERS: u64 = 4;
const MAX_CODER_STREAMS: u64 = 4;

/// A 7z file's first bytes.
pub(crate) const SIGNATURE: &[u8; 6] = b"7z\xBC\xAF\x27\x1C";

/// The start of the bytes after the start header, where packed streams'
/// places count from.
pub(crate) const START: u64 = 32;

/// The methods few knows by their ids.
const COPY: &[u8] = &[0x00];
const LZMA: &[u8] = &[0x03, 0x01, 0x01];
const LZMA2: &[u8] = &[0x21];
const AES: &[u8] = &[0x06, 0xF1, 0x07, 0x01];

/// The property ids of a 7z header.
const END: u8 = 0x00;
const HEADER: u8 = 0x01;
const ARCHIVE_PROPERTIES: u8 = 0x02;
const ADDITIONAL_STREAMS: u8 = 0x03;
const MAIN_STREAMS: u8 = 0x04;
const FILES: u8 = 0x05;
const PACK_INFO: u8 = 0x06;
const UNPACK_INFO: u8 = 0x07;
const SUB_STREAMS: u8 = 0x08;
const SIZE: u8 = 0x09;
const CRC: u8 = 0x0A;
const FOLDER: u8 = 0x0B;
const UNPACK_SIZES: u8 = 0x0C;
const UNPACK_STREAMS: u8 = 0x0D;
const ENCODED_HEADER: u8 = 0x17;

/// What a header's streams description says: where its packed streams are,
/// how large, and its folders.
#[derive(Default)]
struct Streams {
    pack_pos: u64,
    pack_sizes: Vec<u64>,
    folders: Vec<Folder>,
}

/// A folder: its coders, how many streams come out of them, what each unpacks
/// to, and its CRC when it has one.
struct Folder {
    coders: Vec<Coder>,
    outs: u64,
    unpack_sizes: Vec<u64>,
    crc: Option<u32>,
}

struct Coder {
    id: Vec<u8>,
    props: Vec<u8>,
    ins: u64,
    outs: u64,
}

/// Whether the 7z file in `store` keeps to few's bounds before the crate
/// reads it.
///
/// # Errors
/// [`ComicError::NoPictures`] for an empty archive; [`ComicError::TooLarge`]
/// for more files, folders or packed streams than a comic may have;
/// [`ComicError::TooMuchMemory`] for a dictionary past [`MAX_DICTIONARY`];
/// [`ComicError::Locked`] for a folder encrypted with a password;
/// [`ComicError::Damaged`] for a start or a header out of place, too large,
/// or whose CRC disagrees, and for an encoded header few can't decode.
pub(crate) fn checked(store: &dyn ByteStore) -> Result<(), ComicError> {
    let len = store.len();
    let mut start = [0; START as usize];
    if !fill(store, 0, &mut start).map_err(|_| ComicError::Damaged)? {
        return Err(ComicError::Damaged);
    }
    if &start[..6] != SIGNATURE
        || start[6] != 0
        || crc32(&start[12..]) != u32_at(&start, 8)
    {
        return Err(ComicError::Damaged);
    }
    let (offset, size, crc) =
        (u64_at(&start, 12), u64_at(&start, 20), u32_at(&start, 28));
    if size == 0 {
        return Err(ComicError::NoPictures);
    }
    let at = START.checked_add(offset).ok_or(ComicError::Damaged)?;
    if size > MAX_HEADER_BYTES
        || at.checked_add(size).is_none_or(|end| end > len)
    {
        return Err(ComicError::Damaged);
    }
    let next = read(store, at, size)?;
    if crc32(&next) != crc {
        return Err(ComicError::Damaged);
    }
    let header = match next.first() {
        Some(&HEADER) => Cow::Borrowed(&next[..]),
        Some(&ENCODED_HEADER) => Cow::Owned(decoded(store, &next[1..])?),
        _ => return Err(ComicError::Damaged),
    };
    walk(&header)
}

/// The header an encoded header's streams description (`described`) gives,
/// decoded by few: one folder of one coder (copy, LZMA or LZMA2), unpacking
/// to at most [`MAX_HEADER_BYTES`] from a packed stream within the file, its
/// CRC checked.
fn decoded(
    store: &dyn ByteStore,
    described: &[u8],
) -> Result<Vec<u8>, ComicError> {
    let streams = streams(&mut Cursor::new(described))?;
    let (Some(folder), Some(&packed)) =
        (streams.folders.first(), streams.pack_sizes.first())
    else {
        return Err(ComicError::Damaged);
    };
    let [coder] = &folder.coders[..] else {
        return Err(ComicError::Damaged);
    };
    let unpacked = folder.unpack_sizes.first().copied().unwrap_or(0);
    if (coder.ins, coder.outs) != (1, 1)
        || unpacked > MAX_HEADER_BYTES
        || packed > MAX_HEADER_BYTES
    {
        return Err(ComicError::Damaged);
    }
    let at = START
        .checked_add(streams.pack_pos)
        .ok_or(ComicError::Damaged)?;
    if at.checked_add(packed).is_none_or(|end| end > store.len()) {
        return Err(ComicError::Damaged);
    }
    let bytes = read(store, at, packed)?;
    let header = match &coder.id[..] {
        COPY if packed == unpacked => Some(bytes),
        LZMA | LZMA2 => {
            few_doc::catch_panic(|| unpacked_lzma(coder, &bytes, unpacked))
                .unwrap_or(None)
        }
        _ => None,
    };
    let header = header.ok_or(ComicError::Damaged)?;
    if folder.crc.is_some_and(|crc| crc32(&header) != crc) {
        return Err(ComicError::Damaged);
    }
    Ok(header)
}

/// `packed`, LZMA or LZMA2 data as `coder` says, unpacked to exactly
/// `unpacked` bytes, with a dictionary no larger than that: none when they
/// don't unpack so.
fn unpacked_lzma(
    coder: &Coder,
    packed: &[u8],
    unpacked: u64,
) -> Option<Vec<u8>> {
    // Nothing reaches back further than what was unpacked so far.
    let dictionary = dictionary(coder)?.min(unpacked.max(4096)) as u32;
    let mut out = Vec::new();
    out.try_reserve_exact(unpacked as usize).ok()?;
    let read = if coder.id == LZMA {
        let props = *coder.props.first()?;
        let reader = lzma_rust2::LzmaReader::new_with_props(
            packed, unpacked, props, dictionary, None,
        )
        .ok()?;
        reader.take(unpacked + 1).read_to_end(&mut out)
    } else {
        let reader = lzma_rust2::Lzma2Reader::new(packed, dictionary, None);
        reader.take(unpacked + 1).read_to_end(&mut out)
    };
    (read.is_ok() && out.len() as u64 == unpacked).then_some(out)
}

/// Walks a header as the crate will read it, refusing past few's bounds.
fn walk(header: &[u8]) -> Result<(), ComicError> {
    let mut c = Cursor::new(header);
    if c.byte()? != HEADER {
        return Err(ComicError::Damaged);
    }
    let mut id = c.byte()?;
    if id == ARCHIVE_PROPERTIES {
        loop {
            if c.byte()? == END {
                break;
            }
            let size = c.number()?;
            c.bytes(size)?;
        }
        id = c.byte()?;
    }
    if id == ADDITIONAL_STREAMS {
        return Err(ComicError::Damaged);
    }
    if id == MAIN_STREAMS {
        streams(&mut c)?;
        id = c.byte()?;
    }
    match id {
        FILES if c.number()? > MAX_FILES => Err(ComicError::TooLarge),
        // The rest the crate reads within the header's length and the files'
        // count.
        FILES | END => Ok(()),
        _ => Err(ComicError::Damaged),
    }
}

/// A streams description: its packed streams, its folders and their
/// substreams, in the order the crate reads them.
fn streams(c: &mut Cursor<'_>) -> Result<Streams, ComicError> {
    let mut streams = Streams::default();
    let mut id = c.byte()?;
    if id == PACK_INFO {
        streams.pack_pos = c.number()?;
        let count = c.number()?;
        if count > MAX_PACK_STREAMS {
            return Err(ComicError::TooLarge);
        }
        id = c.byte()?;
        if id == SIZE {
            for _ in 0..count {
                streams.pack_sizes.push(c.number()?);
            }
            id = c.byte()?;
        }
        if id == CRC {
            digests(c, count)?;
            id = c.byte()?;
        }
        if id != END {
            return Err(ComicError::Damaged);
        }
        id = c.byte()?;
    }
    if id == UNPACK_INFO {
        if c.byte()? != FOLDER {
            return Err(ComicError::Damaged);
        }
        let count = c.number()?;
        if count > MAX_FOLDERS {
            return Err(ComicError::TooLarge);
        }
        if c.byte()? != 0 {
            return Err(ComicError::Damaged);
        }
        for _ in 0..count {
            streams.folders.push(folder(c)?);
        }
        if c.byte()? != UNPACK_SIZES {
            return Err(ComicError::Damaged);
        }
        for folder in &mut streams.folders {
            for _ in 0..folder.outs {
                folder.unpack_sizes.push(c.number()?);
            }
        }
        id = c.byte()?;
        if id == CRC {
            for (folder, defined) in
                streams.folders.iter_mut().zip(defined(c, count)?)
            {
                if defined {
                    folder.crc = Some(c.u32()?);
                }
            }
            id = c.byte()?;
        }
        if id != END {
            return Err(ComicError::Damaged);
        }
        id = c.byte()?;
    }
    if id == SUB_STREAMS {
        sub_streams(c, &streams.folders)?;
        id = c.byte()?;
    }
    if id != END {
        return Err(ComicError::Damaged);
    }
    Ok(streams)
}

/// A folder's coders and how their streams bind, each coder checked.
fn folder(c: &mut Cursor<'_>) -> Result<Folder, ComicError> {
    let count = c.number()?;
    if count == 0 || count > MAX_CODERS {
        return Err(ComicError::Damaged);
    }
    let mut coders = Vec::new();
    let (mut ins, mut outs) = (0, 0);
    for _ in 0..count {
        let flags = c.byte()?;
        // Reserved, and the alternative methods nothing writes.
        if flags & 0xC0 != 0 {
            return Err(ComicError::Damaged);
        }
        let id = c.bytes(u64::from(flags & 0x0F))?.to_vec();
        let (coder_ins, coder_outs) = if flags & 0x10 != 0 {
            (c.number()?, c.number()?)
        } else {
            (1, 1)
        };
        if !(1..=MAX_CODER_STREAMS).contains(&coder_ins)
            || !(1..=MAX_CODER_STREAMS).contains(&coder_outs)
        {
            return Err(ComicError::Damaged);
        }
        let props = if flags & 0x20 != 0 {
            let size = c.number()?;
            c.bytes(size)?.to_vec()
        } else {
            Vec::new()
        };
        let coder = Coder {
            id,
            props,
            ins: coder_ins,
            outs: coder_outs,
        };
        if coder.id == AES {
            return Err(ComicError::Locked);
        }
        if (coder.id == LZMA || coder.id == LZMA2)
            && dictionary(&coder).ok_or(ComicError::Damaged)? > MAX_DICTIONARY
        {
            return Err(ComicError::TooMuchMemory);
        }
        (ins, outs) = (ins + coder_ins, outs + coder_outs);
        coders.push(coder);
    }
    let binds = outs - 1;
    for _ in 0..binds {
        if c.number()? >= ins || c.number()? >= outs {
            return Err(ComicError::Damaged);
        }
    }
    let packed = ins.checked_sub(binds).filter(|&p| p > 0);
    let packed = packed.ok_or(ComicError::Damaged)?;
    if packed > 1 {
        for _ in 0..packed {
            if c.number()? >= ins {
                return Err(ComicError::Damaged);
            }
        }
    }
    Ok(Folder {
        coders,
        outs,
        unpack_sizes: Vec::new(),
        crc: None,
    })
}

/// The dictionary an LZMA or LZMA2 coder's properties name; `None` for
/// properties that name none.
fn dictionary(coder: &Coder) -> Option<u64> {
    if coder.id == LZMA {
        let size = coder.props.get(1..5)?;
        Some(u64::from(u32::from_le_bytes(size.try_into().ok()?)))
    } else {
        let bits = u32::from(*coder.props.first()?);
        match bits {
            0..40 => Some(u64::from((2 | (bits & 1)) << (bits / 2 + 11))),
            40 => Some(u64::from(u32::MAX)),
            _ => None,
        }
    }
}

/// A substreams description: how many files each folder holds (all of them
/// together no more than a comic may have), their sizes and CRCs.
fn sub_streams(
    c: &mut Cursor<'_>,
    folders: &[Folder],
) -> Result<(), ComicError> {
    let mut counts = vec![1u64; folders.len()];
    let mut id = c.byte()?;
    if id == UNPACK_STREAMS {
        let mut total = 0u64;
        for count in &mut counts {
            *count = c.number()?;
            total = total.saturating_add(*count);
            if total > MAX_FILES {
                return Err(ComicError::TooLarge);
            }
        }
        id = c.byte()?;
    }
    if id == SIZE {
        for &count in &counts {
            for _ in 1..count {
                c.number()?;
            }
        }
        id = c.byte()?;
    }
    if id == CRC {
        let unknown = counts
            .iter()
            .zip(folders)
            .filter(|(count, folder)| **count != 1 || folder.crc.is_none())
            .map(|(count, _)| count)
            .sum();
        digests(c, unknown)?;
        id = c.byte()?;
    }
    if id != END {
        return Err(ComicError::Damaged);
    }
    Ok(())
}

/// `count` digests, passed over.
fn digests(c: &mut Cursor<'_>, count: u64) -> Result<(), ComicError> {
    let defined =
        defined(c, count)?.into_iter().filter(|&d| d).count() as u64;
    c.bytes(4 * defined)?;
    Ok(())
}

/// Which of `count` items (at most the packed streams a 7z may have) are
/// defined: all of them, or as the bits that follow say.
fn defined(c: &mut Cursor<'_>, count: u64) -> Result<Vec<bool>, ComicError> {
    if c.byte()? != 0 {
        return Ok(vec![true; count as usize]);
    }
    let bits = c.bytes(count.div_ceil(8))?;
    Ok((0..count)
        .map(|i| bits[(i / 8) as usize] & (0x80 >> (i % 8)) != 0)
        .collect())
}

/// A header's bytes, read one field at a time; any field running past them is
/// damage.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Cursor<'a> {
        Cursor { bytes, at: 0 }
    }

    fn bytes(&mut self, n: u64) -> Result<&'a [u8], ComicError> {
        let n = usize::try_from(n).map_err(|_| ComicError::Damaged)?;
        let end = self.at.checked_add(n).ok_or(ComicError::Damaged)?;
        let bytes =
            self.bytes.get(self.at..end).ok_or(ComicError::Damaged)?;
        self.at = end;
        Ok(bytes)
    }

    fn byte(&mut self) -> Result<u8, ComicError> {
        Ok(self.bytes(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, ComicError> {
        Ok(u32_at(self.bytes(4)?, 0))
    }

    /// A 7z number: as many bytes after the first as it has leading ones,
    /// little-endian, the first's other bits the highest.
    fn number(&mut self) -> Result<u64, ComicError> {
        let first = self.byte()?;
        let mut mask = 0x80u8;
        let mut value = 0u64;
        for i in 0..8 {
            if first & mask == 0 {
                let high = u64::from(first & mask.wrapping_sub(1));
                return Ok(value | high << (8 * i));
            }
            value |= u64::from(self.byte()?) << (8 * i);
            mask >>= 1;
        }
        Ok(value)
    }
}

/// `size` bytes of `store` at `at`, all of them there.
fn read(
    store: &dyn ByteStore,
    at: u64,
    size: u64,
) -> Result<Vec<u8>, ComicError> {
    let mut bytes = vec![0; size as usize];
    match fill(store, at, &mut bytes) {
        Ok(true) => Ok(bytes),
        _ => Err(ComicError::Damaged),
    }
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = Crc::new();
    crc.update(bytes);
    crc.sum()
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}
