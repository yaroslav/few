//! A document's bytes held whole for a reader that wants them as one slice (a
//! PDF's parser), held so that nothing another program does to the file
//! changes them where that can be had.

use std::cmp::Ordering;
use std::fmt;
use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use few_doc::Refresh;
use few_doc::book::Freshness;

use crate::mapped::{MappedFile, PrivateCopy};
use crate::snapshot;
use crate::store::ByteStore;

/// A document's bytes, held whole.
pub enum HeldBytes {
    /// A file of few's own, mapped: a copy-on-write clone of the file (or a
    /// stream's bytes written out) that no other program can reach.
    Snapshot(MappedFile),
    /// Read into memory.
    Memory(Arc<[u8]>),
    /// The file itself, mapped: one too large to read into memory where no
    /// clone can be made. Another program writing to it or cutting it short
    /// meanwhile changes what is read, or ends few (outside Windows, which
    /// never lets a mapped file be cut short).
    Mapped(MappedFile),
}

/// Where a file's snapshot may be made, and what is read into memory when
/// none can be.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct Snapshots {
    /// The temporary folder: a snapshot goes there when it is on the file's
    /// filesystem.
    pub temp_dir: PathBuf,
    /// The device the temporary folder is on, when told rather than read.
    pub temp_device: Option<u64>,
    /// Whether clones are tried.
    pub clone: bool,
    /// The most bytes a file is read into memory when no clone can be made.
    pub memory_limit: u64,
}

impl Snapshots {
    /// The system's: its temporary folder, clones tried,
    /// [`HeldBytes::MEMORY_LIMIT`].
    #[must_use]
    pub fn system() -> Snapshots {
        Snapshots {
            temp_dir: std::env::temp_dir(),
            temp_device: None,
            clone: true,
            memory_limit: HeldBytes::MEMORY_LIMIT,
        }
    }
}

impl HeldBytes {
    /// The most bytes of a file read into memory when no snapshot of it can
    /// be made, and of a stream before it is written to a file: 256 MiB.
    pub const MEMORY_LIMIT: u64 = 256 << 20;

    /// The bytes of `file` (opened from `path`), from byte 0 to its length
    /// now. A snapshot where the filesystem makes copy-on-write clones (APFS,
    /// btrfs, XFS), made in the temporary folder when that is on the file's
    /// filesystem, else beside the file, its name removed at once. Where none
    /// can be made (another filesystem, ext4, a network drive, a folder few
    /// can't write to, Windows), read into memory up to
    /// [`MEMORY_LIMIT`](HeldBytes::MEMORY_LIMIT), and mapped as it is past
    /// it.
    ///
    /// # Errors
    /// When the file can't be read or mapped, or isn't a regular file.
    pub fn of_file(path: &Path, file: File) -> io::Result<HeldBytes> {
        HeldBytes::of_file_with(path, file, &Snapshots::system())
    }

    /// [`of_file`](HeldBytes::of_file), with `snapshots` in place of the
    /// system's.
    ///
    /// # Errors
    /// As [`of_file`](HeldBytes::of_file).
    #[doc(hidden)]
    pub fn of_file_with(
        path: &Path,
        file: File,
        snapshots: &Snapshots,
    ) -> io::Result<HeldBytes> {
        // Only a regular file is held: a folder would be cloned whole, and a
        // device or a pipe has no length to read.
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        if let Some(clone) = snapshot::clone(path, &file, snapshots) {
            // SAFETY: the clone is few's alone: few never writes to it or
            // cuts it, and no other program can reach it once its name is
            // gone. On Linux it never has one. On macOS it has one between
            // being made and few opening it, and takes the original's
            // permissions: a program of another user allowed to write the
            // original could open it in that moment, a known and narrow
            // window. As a copy-on-write clone, writing to the original or
            // cutting it short changes only the original.
            return Ok(HeldBytes::Snapshot(unsafe {
                MappedFile::open(clone)
            }?));
        }
        let len = file.metadata()?.len();
        if len <= snapshots.memory_limit {
            return Ok(HeldBytes::Memory(read_file(file, len)?));
        }
        // SAFETY: not kept, and accepted: a file too large to read into
        // memory, where no clone of it can be made, is mapped as it is.
        // Another program writing to it while it is shown changes the bytes
        // under the slice, and one cutting it short makes a read past its new
        // end fault (the process ends). Windows keeps a mapped file from
        // being cut short.
        Ok(HeldBytes::Mapped(unsafe { MappedFile::open(file) }?))
    }

    /// The bytes of `store` as it is now: read into memory up to
    /// `memory_limit`, else written to a file of few's own in `temp_dir`
    /// (the system's temporary folder by default) that never keeps a name,
    /// and mapped.
    ///
    /// # Errors
    /// When the store can't be read, or the file can't be written or mapped.
    pub fn of_store(
        store: &dyn ByteStore,
        memory_limit: u64,
        temp_dir: Option<&Path>,
    ) -> io::Result<HeldBytes> {
        let len = store.len();
        if len <= memory_limit {
            let mut bytes = zeroed(len)?;
            let buf = Arc::get_mut(&mut bytes).expect("not shared yet");
            let read =
                fill(buf, |at, piece| store.read_direct(at as u64, piece))?;
            if read < buf.len() {
                return Ok(HeldBytes::Memory(Arc::from(&buf[..read])));
            }
            return Ok(HeldBytes::Memory(bytes));
        }
        let mut out = match temp_dir {
            Some(dir) => tempfile::tempfile_in(dir)?,
            None => tempfile::tempfile()?,
        };
        let mut piece = vec![0; 1 << 20];
        let mut at = 0;
        while at < len {
            let want = piece.len().min((len - at) as usize);
            match store.read_direct(at, &mut piece[..want])? {
                0 => break,
                n => {
                    out.write_all(&piece[..n])?;
                    at += n as u64;
                }
            }
        }
        out.flush()?;
        // SAFETY: the file is few's alone: it never has a name another
        // program could open, and few wrote all of it before mapping it and
        // never writes to it again.
        Ok(HeldBytes::Snapshot(unsafe { MappedFile::open(out) }?))
    }

    /// The bytes held.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        match self {
            HeldBytes::Snapshot(mapped) | HeldBytes::Mapped(mapped) => {
                mapped.bytes()
            }
            HeldBytes::Memory(bytes) => bytes,
        }
    }

    /// The bytes held as a copy of this process's own to change, made a page
    /// at a time where they are written (see [`MappedFile::private_copy`]),
    /// for bytes held as a mapping; `None` for bytes held in memory, which
    /// have no file to map again (a copy of them is a copy of all of them).
    #[must_use]
    pub fn private_copy(&self) -> Option<io::Result<PrivateCopy<'_>>> {
        match self {
            HeldBytes::Snapshot(mapped) | HeldBytes::Mapped(mapped) => {
                Some(mapped.private_copy())
            }
            HeldBytes::Memory(_) => None,
        }
    }

    /// How many bytes are held.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.bytes().len() as u64
    }

    /// Whether no bytes are held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes().is_empty()
    }

    /// Whether nothing another program does to the file can end few: false
    /// only for a file mapped as it is, outside Windows (Windows never lets a
    /// mapped file be cut short; another program may still write to it there,
    /// changing what is read).
    #[must_use]
    pub fn protected(&self) -> bool {
        !matches!(self, HeldBytes::Mapped(_)) || cfg!(windows)
    }
}

impl AsRef<[u8]> for HeldBytes {
    fn as_ref(&self) -> &[u8] {
        self.bytes()
    }
}

/// The file a document held whole was read from, as it was when it was read:
/// its size and time written, to tell when it changed.
#[derive(Debug)]
pub struct FileStamp {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    /// The file at `path` as `meta` found it.
    #[must_use]
    pub fn of(path: &Path, meta: &Metadata) -> FileStamp {
        FileStamp {
            path: path.to_owned(),
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }

    /// How the file at its path differs from it now. A document held whole is
    /// never added to (a PDF's later revision appends a cross-reference
    /// section that may change any page), so a longer file is
    /// [`Rewritten`](Refresh::Rewritten), never [`Grew`](Refresh::Grew); and
    /// one of the same length written at another time is rewritten too. A
    /// path that leads to nothing tells nothing:
    /// [`Unchanged`](Refresh::Unchanged).
    #[must_use]
    pub fn refresh(&self) -> Refresh {
        let Ok(now) = std::fs::metadata(&self.path) else {
            return Refresh::Unchanged;
        };
        match now.len().cmp(&self.len) {
            Ordering::Less => Refresh::Shrank,
            Ordering::Greater => Refresh::Rewritten,
            Ordering::Equal if now.modified().ok() != self.modified => {
                Refresh::Rewritten
            }
            Ordering::Equal => Refresh::Unchanged,
        }
    }
}

impl Freshness for FileStamp {
    fn refresh(&self) -> Refresh {
        FileStamp::refresh(self)
    }
}

impl fmt::Debug for HeldBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            HeldBytes::Snapshot(_) => "Snapshot",
            HeldBytes::Memory(_) => "Memory",
            HeldBytes::Mapped(_) => "Mapped",
        };
        write!(f, "{kind}({} bytes)", self.len())
    }
}

/// `len` zero bytes, made at their full size at once (zeroed by the
/// allocator, with no pass over them first).
fn zeroed(len: u64) -> io::Result<Arc<[u8]>> {
    let len = usize::try_from(len)
        .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
    // SAFETY: `new_zeroed_slice` set every byte to 0, an initialised `u8`.
    Ok(unsafe { Arc::new_zeroed_slice(len).assume_init() })
}

/// Fills `buf` from byte 0 with `read(at, piece)`, until it is full or a read
/// gives nothing: how many bytes were read.
fn fill(
    buf: &mut [u8],
    mut read: impl FnMut(usize, &mut [u8]) -> io::Result<usize>,
) -> io::Result<usize> {
    let mut at = 0;
    while at < buf.len() {
        match read(at, &mut buf[at..]) {
            Ok(0) => break,
            Ok(n) => at += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(at)
}

/// The first `len` bytes of `file` (fewer if it is shorter by the time they
/// are read).
fn read_file(mut file: File, len: u64) -> io::Result<Arc<[u8]>> {
    file.rewind()?;
    let mut bytes = zeroed(len)?;
    let buf = Arc::get_mut(&mut bytes).expect("not shared yet");
    let read = fill(buf, |_, piece| file.read(piece))?;
    if read < buf.len() {
        return Ok(Arc::from(&buf[..read]));
    }
    Ok(bytes)
}
