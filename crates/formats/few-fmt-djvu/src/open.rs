//! A DjVu's bytes parsed by djvu-rs: within few's bound, the pages of an
//! index read from beside it as few reads them, the outline never read by
//! djvu-rs; and what few reads of the bytes itself: their chunks, and
//! payloads unpacked within a bound of few's own.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::path::Path;

use djvu_rs::{ComponentDirectoryEntry, DjVuDocument, DocError};
use few_stream::HeldBytes;

use crate::file::DjvuError;

/// The most bytes a DjVu may take, the files an index names counted with it
/// (and, for bytes held in memory with an outline, the copy its renaming
/// takes): djvu-rs copies the pages' chunks as it parses them, so few holds
/// them twice.
pub const MAX_FILE_BYTES: u64 = 512 << 20;

/// A DjVu's bytes parsed, and the files an index names that hold a dictionary
/// of shapes.
pub(crate) struct Parsed {
    pub(crate) doc: DjVuDocument,
    pub(crate) dictionaries: HashSet<Box<str>>,
}

/// What `held` says as djvu-rs reads it, the pages an index names read from
/// `folder` (none for a stream's bytes, whose pages can't be read), within
/// [`MAX_FILE_BYTES`]. djvu-rs never reads the outline: it keeps all of an
/// outline's bookmarks however many there are, so the bytes are parsed with
/// the outline's chunk named otherwise, and few reads the outline itself.
/// The renaming is done in a private copy of a mapping, which the system
/// copies a page of; bytes held in memory are copied whole for it (and let go
/// of once parsed), a copy counted against the bound.
///
/// # Errors
/// Why the bytes make no DjVu few shows.
pub(crate) fn parse(
    held: &HeldBytes,
    folder: Option<&Path>,
) -> Result<Parsed, DjvuError> {
    let bytes = held.bytes();
    let len = bytes.len() as u64;
    if len > MAX_FILE_BYTES {
        return Err(DjvuError::TooLarge);
    }
    let Some(at) = outline_at(bytes) else {
        return parsed(bytes, folder, len);
    };
    if let Some(Ok(mut renamed)) = held.private_copy() {
        renamed[at..at + 4].copy_from_slice(b"NAVx");
        return parsed(&renamed, folder, len);
    }
    if len.saturating_mul(2) > MAX_FILE_BYTES {
        return Err(DjvuError::TooLarge);
    }
    let mut renamed = bytes.to_vec();
    renamed[at..at + 4].copy_from_slice(b"NAVx");
    parsed(&renamed, folder, 2 * len)
}

/// What `bytes` say, as [`parse`] reads them but for the outline, when what
/// few holds of them takes `held` of [`MAX_FILE_BYTES`].
fn parsed(
    bytes: &[u8],
    folder: Option<&Path>,
    held: u64,
) -> Result<Parsed, DjvuError> {
    let resolver = Resolver {
        folder,
        left: Cell::new(MAX_FILE_BYTES.saturating_sub(held)),
        too_large: Cell::new(false),
        dictionaries: RefCell::new(HashSet::new()),
    };
    let read = few_doc::catch_panic(|| {
        DjVuDocument::parse_with_resolver(
            bytes,
            Some(|name: &str| resolver.read(name)),
        )
    });
    if resolver.too_large.get() {
        return Err(DjvuError::TooLarge);
    }
    match read {
        Ok(Ok(doc)) => Ok(Parsed {
            doc,
            dictionaries: resolver.dictionaries.into_inner(),
        }),
        Ok(Err(DocError::IndirectResolve { name, .. })) => {
            Err(match folder {
                Some(_) => DjvuError::Missing(name),
                None => DjvuError::Elsewhere,
            })
        }
        Ok(Err(DocError::NoResolver)) => Err(DjvuError::Elsewhere),
        Ok(Err(_)) | Err(_) => Err(DjvuError::Damaged),
    }
}

/// How few reads the files an index names: plain names in the index's
/// folder (a plain name may be a link to a file elsewhere, followed as any
/// program opening it would), regular files alone, all of them within what is
/// left of [`MAX_FILE_BYTES`].
struct Resolver<'a> {
    folder: Option<&'a Path>,
    /// What the files read may still take.
    left: Cell<u64>,
    /// Whether a file was refused for being past it.
    too_large: Cell<bool>,
    /// The files read that hold a dictionary of shapes.
    dictionaries: RefCell<HashSet<Box<str>>>,
}

impl Resolver<'_> {
    /// The bytes of the file `name` names; refused (djvu-rs then says it
    /// couldn't resolve it, by its name) for a name that isn't a plain file
    /// name, or one that isn't a regular file in the index's folder, or one
    /// past the bound.
    fn read(&self, name: &str) -> Result<Vec<u8>, DocError> {
        let refused = || DocError::Io(io::ErrorKind::NotFound.into());
        let folder = self.folder.ok_or_else(refused)?;
        let left = self.left.get();
        match read_beside(folder, name, left) {
            Beside::Read(bytes) => {
                self.left.set(left - bytes.len() as u64);
                if form(&bytes)
                    .is_some_and(|(_, body)| holds_dictionary(body))
                {
                    self.dictionaries.borrow_mut().insert(name.into());
                }
                Ok(bytes)
            }
            Beside::TooLarge => {
                self.too_large.set(true);
                Err(refused())
            }
            Beside::Refused => Err(refused()),
        }
    }
}

/// What reading a file beside an index came to.
pub(crate) enum Beside {
    Read(Vec<u8>),
    /// Larger than may be read.
    TooLarge,
    /// Not a plain name, not a regular file, or unreadable.
    Refused,
}

/// The file `name` names in `folder`, read whole when it is a plain name of a
/// regular file (a pipe or a device could block for ever, so each is refused
/// by its metadata before it is opened, and by the opened file's own after)
/// of at most `most` bytes.
pub(crate) fn read_beside(folder: &Path, name: &str, most: u64) -> Beside {
    if !is_plain(name) {
        return Beside::Refused;
    }
    let path = folder.join(name);
    let Ok(meta) = std::fs::metadata(&path) else {
        return Beside::Refused;
    };
    if !meta.is_file() {
        return Beside::Refused;
    }
    if meta.len() > most {
        return Beside::TooLarge;
    }
    let Ok(file) = File::open(&path) else {
        return Beside::Refused;
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Beside::Refused;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    // No more than may be taken, should the file have grown since.
    if file.take(most + 1).read_to_end(&mut bytes).is_err() {
        return Beside::Refused;
    }
    if bytes.len() as u64 > most {
        return Beside::TooLarge;
    }
    Beside::Read(bytes)
}

/// Whether `name` is a file's own name, never a way elsewhere: no folder in
/// it, not `.` or `..`, no NUL, nothing a system reads as a drive.
fn is_plain(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !(cfg!(windows) && name.contains(':'))
        && !Path::new(name).is_absolute()
}

/// The components of the bundled document `bytes`, with what its `directory`
/// says of each: the forms after the directory, one a component, in its
/// order.
pub(crate) fn components<'a>(
    bytes: &'a [u8],
    directory: &'a [ComponentDirectoryEntry],
) -> impl Iterator<Item = (&'a ComponentDirectoryEntry, &'a [u8])> {
    let body = form(bytes).map_or(&[][..], |(_, body)| body);
    let forms = Chunks::of(body)
        .filter(|chunk| &chunk.id == b"FORM")
        .map(move |chunk| &body[chunk.data]);
    directory.iter().zip(forms)
}

/// The shared components of the bundled document `bytes` that hold a
/// dictionary of shapes, by their ids in its `directory`.
pub(crate) fn bundled_dictionaries(
    bytes: &[u8],
    directory: &[ComponentDirectoryEntry],
) -> HashSet<Box<str>> {
    components(bytes, directory)
        .filter(|(entry, _)| matches!(entry.kind, 'I' | 'A'))
        .filter(|(_, component)| {
            component.get(4..).is_some_and(holds_dictionary)
        })
        .map(|(entry, _)| entry.id.as_str().into())
        .collect()
}

/// Whether the chunks `body` holds include a dictionary of shapes.
fn holds_dictionary(body: &[u8]) -> bool {
    Chunks::of(body).any(|chunk| &chunk.id == b"Djbz")
}

/// Where the id of the first chunk of `bytes`'s outer form named `NAVM` (the
/// outline) is.
fn outline_at(bytes: &[u8]) -> Option<usize> {
    let (start, body) = form(bytes)?;
    let navm = Chunks::of(body).find(|chunk| &chunk.id == b"NAVM")?;
    Some(start + navm.header)
}

/// The data of the first chunk `id` of `bytes`'s outer form.
pub(crate) fn top_chunk<'a>(
    bytes: &'a [u8],
    id: &[u8; 4],
) -> Option<&'a [u8]> {
    let (_, body) = form(bytes)?;
    chunk_in(body, id)
}

/// The data of the first chunk `id` among the chunks `body` holds.
pub(crate) fn chunk_in<'a>(body: &'a [u8], id: &[u8; 4]) -> Option<&'a [u8]> {
    Chunks::of(body)
        .find(|chunk| &chunk.id == id)
        .map(|chunk| &body[chunk.data])
}

/// The kind of `bytes`'s outer form and the chunks it holds.
pub(crate) fn outer(bytes: &[u8]) -> Option<([u8; 4], &[u8])> {
    let (start, body) = form(bytes)?;
    let kind = bytes.get(start - 4..start)?.try_into().ok()?;
    Some((kind, body))
}

/// The outer form of the file `bytes`: where its chunks start and the bytes
/// they take, as far as there are bytes. Its `AT&T` magic is optional, as
/// djvu-rs reads a component.
fn form(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let start = if bytes.starts_with(b"AT&T") { 4 } else { 0 };
    let header = bytes.get(start..start + 12)?;
    if &header[..4] != b"FORM" {
        return None;
    }
    let len = u32::from_be_bytes(header[4..8].try_into().ok()?) as usize;
    // The kind takes the form's first four bytes.
    let chunks = start + 12;
    let end = (start + 8).saturating_add(len).min(bytes.len()).max(chunks);
    Some((chunks, &bytes[chunks..end]))
}

/// The packed (BZZ) `data` unpacked, when it unpacks to at most `most` bytes.
/// The size of its first block (at most 4 MiB) is read before anything is
/// unpacked, so a stream whose first block alone is larger is refused at
/// once; the rest is unpacked by djvu-rs (at most 256 MiB) and refused after
/// when larger.
pub(crate) fn unpacked_within(data: &[u8], most: usize) -> Option<Vec<u8>> {
    if first_block(data)? > most {
        return None;
    }
    let unpacked =
        few_doc::catch_panic(|| djvu_rs::bzz::bzz_decode(data).ok())
            .ok()
            .flatten()?;
    (unpacked.len() <= most).then_some(unpacked)
}

/// The size of the first block of the BZZ stream `data`: its first 24 bits,
/// coded through the ZP coder's passthrough, as djvu-rs's own decoder reads
/// them.
fn first_block(data: &[u8]) -> Option<usize> {
    let read = few_doc::catch_panic(|| {
        let mut zp = djvu_zp::ZpDecoder::new(data).ok()?;
        let limit = 1u32 << 24;
        let mut n = 1u32;
        while n < limit {
            n = n << 1 | u32::from(zp.decode_passthrough());
        }
        Some((n - limit) as usize)
    });
    read.ok().flatten()
}

/// A chunk in a run of chunks: where its header and its data are in the run.
struct Chunk {
    id: [u8; 4],
    header: usize,
    data: Range<usize>,
}

/// The whole chunks of a run of them, one after another as IFF lays them out
/// (each padded to an even length), until one runs past the end.
struct Chunks<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Chunks<'_> {
    fn of(bytes: &[u8]) -> Chunks<'_> {
        Chunks { bytes, at: 0 }
    }
}

impl Iterator for Chunks<'_> {
    type Item = Chunk;

    fn next(&mut self) -> Option<Chunk> {
        let header = self.at;
        let head = self.bytes.get(header..header.checked_add(8)?)?;
        let id: [u8; 4] = head[..4].try_into().ok()?;
        let len = u32::from_be_bytes(head[4..].try_into().ok()?) as usize;
        let start = header + 8;
        let end = start.checked_add(len)?;
        if end > self.bytes.len() {
            self.at = self.bytes.len();
            return None;
        }
        self.at = end + len % 2;
        Some(Chunk {
            id,
            header,
            data: start..end,
        })
    }
}
