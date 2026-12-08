//! A zip archive, read through the zip crate within few's bounds: the
//! entries of an archive held whole (a book's bytes, lent as slices) or read
//! in place from a store (a comic's file, never held whole), stored or
//! deflated.
//!
//! Before the crate reads the central directory, the archive's end says how
//! many entries it lists, where its directory starts and how large it is, and
//! an archive past few's bounds is refused there. The crate then reads that
//! directory and no other: it sees the archive only up to the end of that end
//! record, finds its directory exactly where the record says, may read no
//! more than the record and the directory take while it opens, and must come
//! to the same start and the same number of entries. Every entry must then
//! lie within the file, before the directory, no two sharing bytes (the
//! overlapping-files bomb). An entry is read whole: a stored one lent from
//! the archive's bytes where they are held, else read into a buffer of the
//! size it declares; a deflated one inflated by the crate into a buffer of
//! that size and never past it; its CRC checked either way.

use std::borrow::Cow;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::Crc;

use zip::read::{ArchiveOffset, Config};
use zip::{CompressionMethod, ZipArchive};

/// The most entries an archive may list.
pub const MAX_ENTRIES: u64 = 1 << 16;

/// The most bytes its central directory may take.
pub const MAX_DIRECTORY_BYTES: u64 = 16 << 20;

/// The most bytes an entry's name may take.
pub const MAX_NAME_BYTES: usize = 4096;

/// The most a deflated entry may unpack to, in times its packed size: more
/// than deflate can make.
pub const MAX_RATIO: u64 = 1032;

/// The end of central directory record: its signature and its size without
/// its comment.
const END: &[u8; 4] = b"PK\x05\x06";
const END_LEN: usize = 22;

/// The longest comment an end record may have.
const MOST_COMMENT: usize = 0xFFFF;

/// The ZIP64 end locator, right before the end record, and the ZIP64 end
/// record.
const LOCATOR: &[u8; 4] = b"PK\x06\x07";
const LOCATOR_LEN: usize = 20;
const END64: &[u8; 4] = b"PK\x06\x06";
const END64_LEN: usize = 56;

/// What the crate reads at a time while it looks for a record.
const FINDER_WINDOW: u64 = 1024;

/// What the crate's reader of an archive read in place reads at a time: a
/// local header and its name in one read, as a buffered file would.
const VIEW_BUFFER: usize = 8 << 10;

pub(crate) mod bytes;

use self::bytes::fill;
pub use self::bytes::{Held, InPlace};

/// Why an archive, or one of its entries, can't be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZipError {
    /// Its bytes make no archive few can trust: an end, a directory or a
    /// header out of place, entries sharing bytes or running past the file,
    /// an entry unpacking to more or less than it says, or a CRC that
    /// disagrees.
    Damaged,
    /// The entry is encrypted.
    Locked,
    /// The entry is packed in a way few doesn't unpack (neither stored nor
    /// deflated).
    Unsupported,
    /// The archive lists more entries, a larger directory or a longer name
    /// than few reads, or the entry unpacks to more than was asked for.
    TooLarge,
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ZipError::Damaged => "the file is damaged",
            ZipError::Locked => "it is locked with a password",
            ZipError::Unsupported => "few can't read this kind of zip entry",
            ZipError::TooLarge => "too large to show",
        })
    }
}

impl std::error::Error for ZipError {}

/// How an entry is packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Packed {
    Stored,
    Deflated,
    /// Another way, or encrypted.
    Other,
}

/// An entry of an archive, as its central directory lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    name: Box<str>,
    /// Its place among the crate's entries.
    index: usize,
    packed: Packed,
    encrypted: bool,
    crc: u32,
    /// Its bytes in the archive.
    packed_size: u64,
    /// What they unpack to, as it says.
    size: u64,
    /// Where its bytes start in the archive.
    data: u64,
}

impl Entry {
    /// Its name, its folders before it (`OEBPS/text.xhtml`).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The bytes it unpacks to, as it says.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Its bytes in the archive.
    #[must_use]
    pub fn packed_size(&self) -> u64 {
        self.packed_size
    }

    /// Whether it is encrypted.
    #[must_use]
    pub fn is_encrypted(&self) -> bool {
        self.encrypted
    }

    /// Whether few unpacks it: stored or deflated, encrypted or not.
    pub(crate) fn is_unpacked(&self) -> bool {
        self.packed != Packed::Other
    }
}

/// An archive's bytes, shared between the archive and the crate's reader.
struct Shared<B>(Arc<B>);

impl<B> Clone for Shared<B> {
    fn clone(&self) -> Shared<B> {
        Shared(Arc::clone(&self.0))
    }
}

/// What the crate's reader sees of an archive's bytes: those before the end
/// of the end record few checked, so the crate finds no record after it;
/// and, while the crate opens the archive, no more bytes read than `left`, so
/// a hunt for another record, or a directory longer than its record says,
/// ends at once. Bytes read in place come through a buffer of its own.
struct View<B> {
    bytes: Shared<B>,
    len: u64,
    at: u64,
    /// The bytes it may still read (`u64::MAX` once the archive is open),
    /// shared by its clones.
    left: Arc<AtomicU64>,
    /// Bytes read in place ahead of what was asked, and where they start.
    buffer: Vec<u8>,
    buffered_at: u64,
}

impl<B> Clone for View<B> {
    fn clone(&self) -> View<B> {
        View {
            bytes: self.bytes.clone(),
            len: self.len,
            at: self.at,
            left: Arc::clone(&self.left),
            buffer: Vec::new(),
            buffered_at: 0,
        }
    }
}

impl<B: bytes::ArchiveBytes> View<B> {
    /// Reads `buf.len()` bytes at `start` (all within what it sees) read in
    /// place: from its buffer, straight into `buf` when they are as many as
    /// it holds, else through it.
    fn read_in_place(
        &mut self,
        start: u64,
        buf: &mut [u8],
    ) -> io::Result<usize> {
        let end = start + buf.len() as u64;
        let held =
            self.buffered_at..self.buffered_at + self.buffer.len() as u64;
        if !(held.start <= start && end <= held.end) {
            if buf.len() >= VIEW_BUFFER {
                return self.bytes.0.read_at(start, buf);
            }
            let room = (self.len - start).min(VIEW_BUFFER as u64) as usize;
            self.buffer.resize(room, 0);
            let n = self.bytes.0.read_at(start, &mut self.buffer)?;
            self.buffer.truncate(n);
            self.buffered_at = start;
        }
        let from = (start - self.buffered_at) as usize;
        let n = buf.len().min(self.buffer.len() - from);
        buf[..n].copy_from_slice(&self.buffer[from..from + n]);
        Ok(n)
    }
}

impl<B: bytes::ArchiveBytes> Read for View<B> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = self.at.min(self.len);
        let n = (self.len - start).min(buf.len() as u64);
        let taken = self.left.try_update(
            Ordering::Relaxed,
            Ordering::Relaxed,
            |left| left.checked_sub(n),
        );
        if taken.is_err() {
            return Err(io::Error::other("past the directory few checked"));
        }
        let buf = &mut buf[..n as usize];
        let n = match self.bytes.0.lend(start..start + n) {
            Some(lent) => {
                buf.copy_from_slice(lent);
                buf.len()
            }
            None => self.read_in_place(start, buf)?,
        };
        self.at += n as u64;
        Ok(n)
    }
}

impl<B> Seek for View<B> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.len.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at =
            at.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.at)
    }
}

/// An archive read from bytes held whole or in place (`B`: a book's [`Held`]
/// bytes, a comic's store [`InPlace`], or any bytes): its entries, each read
/// when asked for.
pub struct Archive<B> {
    bytes: Shared<B>,
    zip: ZipArchive<View<B>>,
    /// Its entries with a UTF-8 name, as the crate lists them.
    entries: Vec<Entry>,
    /// Where each of the crate's entries is among `entries` (`u32::MAX`:
    /// passed over).
    places: Vec<u32>,
}

impl<B> fmt::Debug for Archive<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Archive")
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl<B: bytes::ArchiveBytes> Archive<B> {
    /// The archive in `bytes`: its end and its central directory read, and
    /// every entry's place checked.
    ///
    /// # Errors
    /// [`ZipError::TooLarge`] past [`MAX_ENTRIES`], [`MAX_DIRECTORY_BYTES`]
    /// or a name of [`MAX_NAME_BYTES`]; [`ZipError::Damaged`] when its end,
    /// its directory or an entry's header is not where it says, the directory
    /// lists other entries than its end says (two of one name among them), an
    /// entry runs past the file or into the directory, or two entries share
    /// bytes (a panic in the crate counts as damage), or its bytes can't be
    /// read. An entry whose name is no UTF-8 is passed over.
    pub fn open(bytes: B) -> Result<Archive<B>, ZipError> {
        let bytes = Shared(Arc::new(bytes));
        let end = bounded(&*bytes.0)?;
        few_doc::catch_panic(move || read(bytes, &end))
            .unwrap_or(Err(ZipError::Damaged))
    }

    /// Its entries with a UTF-8 name, in the order the crate lists them.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Its entry named `name`, exactly.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.get(self.position(name)?)
    }

    /// Where its entry named `name`, exactly, is among its
    /// [`entries`](Archive::entries).
    pub(crate) fn position(&self, name: &str) -> Option<usize> {
        let index = self.zip.index_for_name(name)?;
        let place = *self.places.get(index)?;
        ((place as usize) < self.entries.len()).then_some(place as usize)
    }

    /// The bytes of `entry` (one of its own), when they come to at most
    /// `most`: a stored entry lent from the archive's bytes where they are
    /// held, else read into a buffer of the size it says; a deflated one
    /// inflated by the crate into such a buffer, never past it.
    ///
    /// # Errors
    /// [`ZipError::Locked`] for an encrypted entry, [`ZipError::Unsupported`]
    /// for one packed another way, [`ZipError::TooLarge`] for one saying it
    /// unpacks to more than `most`; [`ZipError::Damaged`] for one saying it
    /// unpacks to more than [`MAX_RATIO`] times its packed bytes, unpacking
    /// to more or less than it says, whose CRC disagrees, or whose bytes
    /// can't be read.
    pub fn read(
        &self,
        entry: &Entry,
        most: u64,
    ) -> Result<Cow<'_, [u8]>, ZipError> {
        let size = self.readable(entry, most)?;
        if entry.packed == Packed::Stored {
            let start = entry.data;
            if let Some(lent) = self.bytes.0.lend(start..start + entry.size) {
                checked(lent, entry)?;
                return Ok(Cow::Borrowed(lent));
            }
        }
        let mut out = Vec::new();
        out.try_reserve_exact(size)
            .map_err(|_| ZipError::TooLarge)?;
        out.resize(size, 0);
        self.unpack_into(entry, &mut out)?;
        Ok(Cow::Owned(out))
    }

    /// The bytes of `entry`, as [`read`](Archive::read) gives them, made into
    /// one shared buffer at once: a picture fetched to be drawn, held once.
    pub(crate) fn read_shared(
        &self,
        entry: &Entry,
        most: u64,
    ) -> Result<Arc<[u8]>, ZipError> {
        let size = self.readable(entry, most)?;
        if entry.packed == Packed::Stored
            && let Some(lent) =
                self.bytes.0.lend(entry.data..entry.data + entry.size)
        {
            checked(lent, entry)?;
            return Ok(Arc::from(lent));
        }
        // One allocation of its size (an iterator of known length), filled
        // where it is.
        let mut out: Arc<[u8]> = std::iter::repeat_n(0, size).collect();
        let filled =
            Arc::get_mut(&mut out).expect("made just now, so held once");
        self.unpack_into(entry, filled)?;
        Ok(out)
    }

    /// The size of `entry` when it may be read whole within `most`: neither
    /// encrypted, packed another way, larger than `most` nor larger than this
    /// system's memory counts.
    fn readable(&self, entry: &Entry, most: u64) -> Result<usize, ZipError> {
        if entry.encrypted {
            return Err(ZipError::Locked);
        }
        if entry.packed == Packed::Other {
            return Err(ZipError::Unsupported);
        }
        if entry.size > most {
            return Err(ZipError::TooLarge);
        }
        if entry.packed == Packed::Stored && entry.packed_size != entry.size {
            return Err(ZipError::Damaged);
        }
        if entry.packed == Packed::Deflated
            && entry.size > entry.packed_size.saturating_mul(MAX_RATIO)
        {
            return Err(ZipError::Damaged);
        }
        usize::try_from(entry.size).map_err(|_| ZipError::TooLarge)
    }

    /// `entry`'s bytes into `out`, exactly as many as it says: a stored one
    /// read where it lies, a deflated one inflated by the crate (one byte
    /// past what it says asked for, to tell when it unpacks to more); its CRC
    /// checked.
    fn unpack_into(
        &self,
        entry: &Entry,
        out: &mut [u8],
    ) -> Result<(), ZipError> {
        if entry.packed == Packed::Stored {
            // Within the file: checked when it was opened.
            if !fill(&*self.bytes.0, entry.data, out)
                .map_err(|_| ZipError::Damaged)?
            {
                return Err(ZipError::Damaged);
            }
        } else {
            let mut zip = self.zip.clone();
            few_doc::catch_panic(|| {
                let file = zip
                    .by_index(entry.index)
                    .map_err(|_| ZipError::Damaged)?;
                let mut file = file.take(entry.size + 1);
                let mut done = 0;
                while done < out.len() {
                    match file.read(&mut out[done..]) {
                        Ok(0) => return Err(ZipError::Damaged),
                        Ok(n) => done += n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => return Err(ZipError::Damaged),
                    }
                }
                // Nothing past what it says.
                match file.read(&mut [0; 1]) {
                    Ok(0) => Ok(()),
                    _ => Err(ZipError::Damaged),
                }
            })
            .unwrap_or(Err(ZipError::Damaged))?;
        }
        checked(out, entry)
    }

    /// The first `n` bytes of `entry` (one of its own; all of them when it
    /// holds fewer), a deflated one inflated no further than that: enough to
    /// tell what it holds. Its CRC is checked when it is read whole
    /// ([`read`](Archive::read)).
    ///
    /// # Errors
    /// [`ZipError::Locked`] for an encrypted entry, [`ZipError::Unsupported`]
    /// for one packed another way; [`ZipError::Damaged`] for one saying it
    /// unpacks to more than [`MAX_RATIO`] times its packed bytes, unpacking
    /// to fewer than it says, or whose bytes can't be read.
    pub fn read_start(
        &self,
        entry: &Entry,
        n: u64,
    ) -> Result<Vec<u8>, ZipError> {
        if entry.encrypted {
            return Err(ZipError::Locked);
        }
        if entry.packed == Packed::Other {
            return Err(ZipError::Unsupported);
        }
        let len = usize::try_from(entry.size.min(n))
            .map_err(|_| ZipError::TooLarge)?;
        if entry.packed == Packed::Stored {
            if entry.packed_size != entry.size {
                return Err(ZipError::Damaged);
            }
            // Within the file: checked when it was opened.
            let start = entry.data;
            if let Some(lent) = self.bytes.0.lend(start..start + len as u64) {
                return Ok(lent.to_vec());
            }
            let mut out = Vec::new();
            out.try_reserve_exact(len).map_err(|_| ZipError::TooLarge)?;
            out.resize(len, 0);
            if !fill(&*self.bytes.0, start, &mut out)
                .map_err(|_| ZipError::Damaged)?
            {
                return Err(ZipError::Damaged);
            }
            return Ok(out);
        }
        if entry.size > entry.packed_size.saturating_mul(MAX_RATIO) {
            return Err(ZipError::Damaged);
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| ZipError::TooLarge)?;
        let mut zip = self.zip.clone();
        few_doc::catch_panic(|| {
            let file =
                zip.by_index(entry.index).map_err(|_| ZipError::Damaged)?;
            file.take(len as u64)
                .read_to_end(&mut out)
                .map_err(|_| ZipError::Damaged)
        })
        .unwrap_or(Err(ZipError::Damaged))?;
        if out.len() != len {
            return Err(ZipError::Damaged);
        }
        Ok(out)
    }
}

/// Whether `bytes`, all of `entry`, agree with its CRC.
fn checked(bytes: &[u8], entry: &Entry) -> Result<(), ZipError> {
    let mut crc = Crc::new();
    crc.update(bytes);
    if crc.sum() == entry.crc {
        Ok(())
    } else {
        Err(ZipError::Damaged)
    }
}

/// The archive in `bytes` whose end few checked (`end`), read by the crate,
/// its entries' places checked.
fn read<B: bytes::ArchiveBytes>(
    bytes: Shared<B>,
    end: &End,
) -> Result<Archive<B>, ZipError> {
    let left = Arc::new(AtomicU64::new(end.reads));
    let view = View {
        bytes: bytes.clone(),
        len: end.len,
        at: 0,
        left: Arc::clone(&left),
        buffer: Vec::new(),
        buffered_at: 0,
    };
    // At the place its end says, never looked for elsewhere.
    let config = Config {
        archive_offset: ArchiveOffset::Known(0),
    };
    let mut zip = ZipArchive::with_config(config, view)
        .map_err(|_| ZipError::Damaged)?;
    left.store(u64::MAX, Ordering::Relaxed);
    let directory = zip.central_directory_start();
    if directory != end.directory || zip.len() as u64 != end.count {
        return Err(ZipError::Damaged);
    }
    let len = bytes.0.len();
    let mut spans = Vec::with_capacity(zip.len());
    let mut entries = Vec::with_capacity(zip.len());
    let mut places = vec![u32::MAX; zip.len()];
    for (index, place) in places.iter_mut().enumerate() {
        let file = zip.by_index_raw(index).map_err(|_| ZipError::Damaged)?;
        if file.name_raw().len() > MAX_NAME_BYTES {
            return Err(ZipError::TooLarge);
        }
        let data = file.data_start().ok_or(ZipError::Damaged)?;
        let end = data
            .checked_add(file.compressed_size())
            .ok_or(ZipError::Damaged)?;
        // Within the file, before the directory.
        if end > len.min(directory) {
            return Err(ZipError::Damaged);
        }
        spans.push((file.header_start(), end));
        let Ok(name) = std::str::from_utf8(file.name_raw()) else {
            continue;
        };
        *place = entries.len() as u32;
        entries.push(Entry {
            name: name.into(),
            index,
            packed: match file.compression() {
                CompressionMethod::Stored => Packed::Stored,
                CompressionMethod::Deflated => Packed::Deflated,
                _ => Packed::Other,
            },
            encrypted: file.encrypted(),
            crc: file.crc32(),
            packed_size: file.compressed_size(),
            size: file.size(),
            data,
        });
    }
    // No two entries sharing bytes: each read alone would hold no more than
    // it says, while entries overlapping make a few bytes unpack to many.
    spans.sort_unstable();
    if spans.windows(2).any(|pair| pair[1].0 < pair[0].1) {
        return Err(ZipError::Damaged);
    }
    Ok(Archive {
        bytes,
        zip,
        entries,
        places,
    })
}

/// The end of an archive, as few read it.
struct End {
    /// Where its end record's comment ends: what the crate sees of the
    /// archive.
    len: u64,
    /// Where its directory starts.
    directory: u64,
    /// How many entries it lists.
    count: u64,
    /// The most bytes the crate may read while it opens the archive: what it
    /// takes to find the end record and read it, the ZIP64 end, and the
    /// directory.
    reads: u64,
}

/// The end of the archive in `file`, refused past few's bounds before the
/// crate reads its directory: [`TooLarge`] past them, [`Damaged`] without an
/// end, or with a ZIP64 end record out of place. Only its last bytes are
/// read: the end record and the comment it may have, the locator before it,
/// and a ZIP64 end record where that says.
///
/// [`TooLarge`]: ZipError::TooLarge
/// [`Damaged`]: ZipError::Damaged
fn bounded<B: bytes::ArchiveBytes + ?Sized>(
    file: &B,
) -> Result<End, ZipError> {
    let file_len = file.len();
    let tail_len =
        file_len.min((LOCATOR_LEN + MOST_COMMENT + END_LEN) as u64);
    let tail_start = file_len - tail_len;
    let tail: Cow<'_, [u8]> = match file.lend(tail_start..file_len) {
        Some(lent) => Cow::Borrowed(lent),
        None => {
            let mut read = vec![0; tail_len as usize];
            if !fill(file, tail_start, &mut read)
                .map_err(|_| ZipError::Damaged)?
            {
                return Err(ZipError::Damaged);
            }
            Cow::Owned(read)
        }
    };
    let found = find_end(&tail).ok_or(ZipError::Damaged)?;
    let record = &tail[found..];
    let field16 =
        |at: usize| u16::from_le_bytes([record[at], record[at + 1]]);
    let field32 = |at: usize| {
        u32::from_le_bytes([
            record[at],
            record[at + 1],
            record[at + 2],
            record[at + 3],
        ])
    };
    let end = tail_start + found as u64;
    let len = end + (END_LEN + usize::from(field16(20))) as u64;
    // As the crate reads it: a ZIP64 end only where a field of this one is
    // full.
    let zip64 = field16(10) == u16::MAX
        || field32(12) == u32::MAX
        || field32(16) == u32::MAX;
    let (count, size, directory, zip64_end) = match found
        .checked_sub(LOCATOR_LEN)
    {
        Some(locator) if zip64 && &tail[locator..locator + 4] == LOCATOR => {
            let at = u64::from_le_bytes(
                tail[locator + 8..locator + 16].try_into().expect("8"),
            );
            let locator = tail_start + locator as u64;
            let fits = at
                .checked_add(END64_LEN as u64)
                .is_some_and(|past| past <= locator);
            let mut record = [0; END64_LEN];
            if !fits
                || !fill(file, at, &mut record)
                    .map_err(|_| ZipError::Damaged)?
            {
                return Err(ZipError::Damaged);
            }
            if &record[..4] != END64 {
                return Err(ZipError::Damaged);
            }
            (
                u64_at(&record, 32),
                u64_at(&record, 40),
                u64_at(&record, 48),
                end - at,
            )
        }
        _ => (
            u64::from(field16(10)),
            u64::from(field32(12)),
            u64::from(field32(16)),
            0,
        ),
    };
    if count > MAX_ENTRIES
        || size > MAX_DIRECTORY_BYTES
        || zip64_end > MAX_DIRECTORY_BYTES
    {
        return Err(ZipError::TooLarge);
    }
    // The crate looks for the end record a window at a time back from the end
    // of what it sees, then reads it whole.
    let found = 2 * (len - end) + 3 * FINDER_WINDOW;
    Ok(End {
        len,
        directory,
        count,
        reads: found + zip64_end + size,
    })
}

/// Where the end of central directory record starts in `tail`, the archive's
/// last bytes: the last one whose comment ends with the file, else the last
/// whose comment fits in it.
fn find_end(tail: &[u8]) -> Option<usize> {
    let last = tail.len().checked_sub(END_LEN)?;
    let first = last.saturating_sub(MOST_COMMENT);
    let mut fitting = None;
    for at in (first..=last).rev().filter(|&at| &tail[at..at + 4] == END) {
        let past = at
            + END_LEN
            + usize::from(u16::from_le_bytes([tail[at + 20], tail[at + 21]]));
        if past == tail.len() {
            return Some(at);
        }
        if past < tail.len() && fitting.is_none() {
            fitting = Some(at);
        }
    }
    fitting
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}
