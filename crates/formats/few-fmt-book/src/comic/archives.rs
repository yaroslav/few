//! What a book of pictures reads its pictures through, whatever keeps them:
//! the entries of a zip, a tar or a 7z, or an EPUB's files.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use few_stream::ByteStore;

use super::ComicError;
use crate::archive::{Archive, ZipError};

/// A file an archive holds, as it lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArchivedFile {
    /// Its name, its folders before it.
    pub name: Box<str>,
    /// The bytes it holds, as the archive says.
    pub size: u64,
}

/// Whether a file of an archive can be read now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ready {
    /// Yes.
    Now,
    /// Not yet: it is still being unpacked, and has been asked for.
    Unpacking,
    /// Never, for this reason (for people).
    Never(&'static str),
}

/// Where a book of pictures keeps them: the entries of a zip, a tar, a 7z, or
/// an EPUB's files.
pub(crate) trait PictureArchive: Send + Sync {
    /// Its files, in the order the archive lists them.
    fn files(&self) -> &[ArchivedFile];
    /// The first `n` bytes of file `i` (all of it when it holds fewer), read
    /// no further: enough to tell a picture's size. Asked of a file
    /// [`ready`](PictureArchive::ready) says can be read now.
    fn head(&self, i: usize, n: u64) -> Result<Vec<u8>, ComicError>;
    /// File `i` whole, at most `most` bytes. Asked of a file that can be read
    /// now.
    fn read(&self, i: usize, most: u64) -> Result<Arc<[u8]>, ComicError>;
    /// Whether file `i` can be read now, or is still being unpacked (asking
    /// for it), or never.
    fn ready(&self, i: usize) -> Ready;
    /// The first `n` bytes of file `i` (all of it when it holds fewer) as the
    /// book opens, when they can be read now without unpacking past them (a
    /// solid 7z block's file near its start is decoded alone, the block not
    /// kept); `None` otherwise. The default reads them when the file has
    /// come.
    fn head_at_open(&self, i: usize, n: u64) -> Option<Vec<u8>> {
        (self.arrived(i) == Ready::Now)
            .then(|| self.head(i, n).ok())
            .flatten()
    }

    /// File `i`, at most `most` bytes, read while the book opens: now, when
    /// it can be read without unpacking past it (a solid 7z block's file near
    /// its start is decoded alone, the block not kept); later, when it comes
    /// as its block is unpacked; or never. The default reads what can be read
    /// now.
    fn read_at_open(&self, i: usize, most: u64) -> AtOpen {
        match self.ready(i) {
            Ready::Now => {
                self.read(i, most).map_or(AtOpen::Never, AtOpen::Read)
            }
            Ready::Unpacking => AtOpen::Later,
            Ready::Never(_) => AtOpen::Never,
        }
    }
    /// Whether file `i` is locked with a password. No by default.
    fn locked(&self, i: usize) -> bool {
        let _ = i;
        false
    }
    /// Whether file `i` has come, as [`ready`](PictureArchive::ready) says,
    /// but asking for nothing (a census looking on beside the reader). By
    /// default, `ready`'s answer.
    fn arrived(&self, i: usize) -> Ready {
        self.ready(i)
    }
    /// Whether it unpacks files beside the reader, which may come later, be
    /// let go of and come again (a solid 7z block's). No by default.
    fn unpacks(&self) -> bool {
        false
    }
}

/// What became of a file read as a book opens.
pub(crate) enum AtOpen {
    /// Its bytes.
    Read(Arc<[u8]>),
    /// Not come yet: it comes as its block is unpacked.
    Later,
    /// It can't be read.
    Never,
}

/// What tells whoever waits that something came: a solid 7z block's bytes, a
/// page's size told by its drawing. A count, so a look made before a wait
/// never misses what comes between them.
#[derive(Default)]
pub(crate) struct News {
    count: Mutex<u64>,
    came: Condvar,
}

impl News {
    /// How much has been told so far.
    pub(crate) fn seen(&self) -> u64 {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells whoever waits.
    pub(crate) fn tell(&self) {
        *self.count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.came.notify_all();
    }

    /// Waits until more than `seen` has been told, however long that takes.
    pub(crate) fn wait_for_more(&self, seen: u64) {
        let count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.came.wait_while(count, |count| *count == seen));
    }
}

/// A zip archive's entries as pictures.
pub(crate) struct Zipped<B> {
    archive: Archive<B>,
    files: Box<[ArchivedFile]>,
}

impl<B: crate::archive::bytes::ArchiveBytes> Zipped<B> {
    pub(crate) fn new(archive: Archive<B>) -> Zipped<B> {
        let files = archive
            .entries()
            .iter()
            .map(|entry| ArchivedFile {
                name: entry.name().into(),
                size: entry.size(),
            })
            .collect();
        Zipped { archive, files }
    }
}

impl From<ZipError> for ComicError {
    fn from(e: ZipError) -> ComicError {
        match e {
            ZipError::Locked => ComicError::Locked,
            ZipError::TooLarge => ComicError::TooLarge,
            ZipError::Damaged | ZipError::Unsupported => ComicError::Damaged,
        }
    }
}

impl<B: crate::archive::bytes::ArchiveBytes> PictureArchive for Zipped<B> {
    fn files(&self) -> &[ArchivedFile] {
        &self.files
    }

    fn head(&self, i: usize, n: u64) -> Result<Vec<u8>, ComicError> {
        Ok(self.archive.read_start(&self.archive.entries()[i], n)?)
    }

    fn read(&self, i: usize, most: u64) -> Result<Arc<[u8]>, ComicError> {
        Ok(self.archive.read_shared(&self.archive.entries()[i], most)?)
    }

    fn ready(&self, i: usize) -> Ready {
        if self.archive.entries()[i].is_unpacked() {
            Ready::Now
        } else {
            Ready::Never("few can't read this kind of zip entry")
        }
    }

    fn locked(&self, i: usize) -> bool {
        self.archive.entries()[i].is_encrypted()
    }
}

/// What a reader buffers of a store read in place at a time: a tar header and
/// the next ones, a 7z's packed bytes.
const READER_BUFFER: usize = 8 << 10;

/// A store read in place as a file is read, with a buffer of its own: through
/// the store's direct reads, around its block cache.
pub(crate) struct StoreReader {
    store: Arc<dyn ByteStore>,
    at: u64,
    buffer: Vec<u8>,
    buffered_at: u64,
}

impl StoreReader {
    pub(crate) fn new(store: Arc<dyn ByteStore>) -> StoreReader {
        StoreReader {
            store,
            at: 0,
            buffer: Vec::new(),
            buffered_at: 0,
        }
    }
}

impl Read for StoreReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let held =
            self.buffered_at..self.buffered_at + self.buffer.len() as u64;
        if !held.contains(&self.at) {
            if buf.len() >= READER_BUFFER {
                let n = self.store.read_direct(self.at, buf)?;
                self.at += n as u64;
                return Ok(n);
            }
            self.buffer.resize(READER_BUFFER, 0);
            let n = self.store.read_direct(self.at, &mut self.buffer)?;
            self.buffer.truncate(n);
            self.buffered_at = self.at;
            if n == 0 {
                return Ok(0);
            }
        }
        let from = (self.at - self.buffered_at) as usize;
        let n = buf.len().min(self.buffer.len() - from);
        buf[..n].copy_from_slice(&self.buffer[from..from + n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for StoreReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.store.len().checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at =
            at.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.at)
    }
}

/// `n` zero bytes, shared, in one allocation of that size: filled where they
/// are.
pub(crate) fn zeroed(n: usize) -> Arc<[u8]> {
    std::iter::repeat_n(0, n).collect()
}

/// Fills `buf` from `store` at `offset`: `false` when the store ends first.
pub(crate) fn fill(
    store: &dyn ByteStore,
    offset: u64,
    buf: &mut [u8],
) -> io::Result<bool> {
    let mut done = 0;
    while done < buf.len() {
        let n = store.read_direct(offset + done as u64, &mut buf[done..])?;
        if n == 0 {
            return Ok(false);
        }
        done += n;
    }
    Ok(true)
}
