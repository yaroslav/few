//! A file's bytes mapped into memory, read only, for a reader that wants them
//! as one slice, and private copies of them that the system copies only where
//! they are written.

use std::fmt;
use std::fs::File;
use std::io;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

use memmap2::{Mmap, MmapMut, MmapOptions};

/// A file's bytes mapped read-only and never read whole: the system reads
/// the parts that are touched, as they are touched, and may drop them again
/// under memory pressure.
///
/// The bytes are the file's own, lent as a slice for as long as the mapping
/// lives: whoever maps a file promises that nothing changes it meanwhile
/// (see [`open`](MappedFile::open)).
pub struct MappedFile {
    /// The file, kept to map it again as a private copy.
    file: File,
    /// `None` for an empty file: there is nothing to map.
    map: Option<Mmap>,
}

impl MappedFile {
    /// Maps `file` from byte 0 to its length now, wherever its position is.
    /// An empty file maps nothing.
    ///
    /// # Safety
    /// While the mapping lives, nothing, this process included, writes to
    /// the file or shortens it. The slice [`bytes`](MappedFile::bytes)
    /// lends would change under its borrow, and a read past a new end
    /// faults.
    ///
    /// # Errors
    /// When the file's length can't be read or the system won't map it (a
    /// file opened for writing only, a pipe, a directory).
    pub unsafe fn open(file: File) -> io::Result<MappedFile> {
        if file.metadata()?.len() == 0 {
            return Ok(MappedFile { file, map: None });
        }
        // SAFETY: the mapping is read-only and lent only as a slice; the
        // caller promises the file is neither written nor shortened while
        // it is mapped.
        let map = unsafe { Mmap::map(&file)? };
        Ok(MappedFile {
            file,
            map: Some(map),
        })
    }

    /// The same bytes as a copy of this process's own to change: the file
    /// mapped again, privately and copy on write, so the system copies a
    /// page of it only once it is written there. What is written changes
    /// neither the file nor this mapping. It lives no longer than this
    /// mapping.
    ///
    /// # Errors
    /// When the system won't map the file again.
    pub fn private_copy(&self) -> io::Result<PrivateCopy<'_>> {
        let map = match &self.map {
            None => None,
            // SAFETY: the copy maps the bytes this mapping does, from the
            // same file, for no longer than this mapping lives (it borrows
            // it): the promise made when it was opened, that nothing writes
            // to the file or shortens it while it is mapped, holds for the
            // copy too. Its pages are the file's own until written, and
            // then this process's alone.
            Some(map) => Some(unsafe {
                MmapOptions::new().len(map.len()).map_copy(&self.file)?
            }),
        };
        Ok(PrivateCopy {
            map,
            mapped: PhantomData,
        })
    }

    /// The file's bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }

    /// How many bytes are mapped: the file's length when it was mapped.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.bytes().len() as u64
    }

    /// Whether the file was empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes().is_empty()
    }
}

impl AsRef<[u8]> for MappedFile {
    fn as_ref(&self) -> &[u8] {
        self.bytes()
    }
}

impl fmt::Debug for MappedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MappedFile")
            .field("len", &self.len())
            .finish()
    }
}

/// A mapped file's bytes as a copy of this process's own, made a page at a
/// time where they are written (see [`MappedFile::private_copy`]).
pub struct PrivateCopy<'a> {
    /// `None` for an empty file.
    map: Option<MmapMut>,
    mapped: PhantomData<&'a MappedFile>,
}

impl Deref for PrivateCopy<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }
}

impl DerefMut for PrivateCopy<'_> {
    fn deref_mut(&mut self) -> &mut [u8] {
        self.map.as_deref_mut().unwrap_or_default()
    }
}

impl fmt::Debug for PrivateCopy<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PrivateCopy")
            .field("len", &self.len())
            .finish()
    }
}
