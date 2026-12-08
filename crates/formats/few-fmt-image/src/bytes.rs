//! Where a picture's bytes are: a file, opened again each time it is read,
//! bytes held in memory (a picture that came through standard input), or
//! bytes fetched from where another format keeps them each time they are read
//! (a book's picture). Every format reads through [`Bytes`], so a picture
//! shows the same from any of them.

use std::fmt;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What fetches a picture's bytes from where they are kept (a book's picture,
/// from the book), each time they are read: `Some(n)` asks for at least their
/// first `n` (all of them when there are fewer), `None` for all of them. What
/// it gives is let go of once read.
pub type Fetch =
    Arc<dyn Fn(Option<u64>) -> io::Result<Arc<[u8]>> + Send + Sync>;

/// How many bytes a reading of fetched bytes asks for first: enough to tell a
/// picture's kind and size from its header.
pub(crate) const FIRST_FETCH: u64 = 64 << 10;

/// A picture's bytes.
#[derive(Clone)]
pub(crate) enum Bytes {
    /// The file at a path: what it holds when it is read counts.
    Path(PathBuf),
    /// Bytes read once and kept, and the name they would have as a file,
    /// when one is known (what a compressed file holds).
    Memory(Arc<[u8]>, Option<PathBuf>),
    /// Bytes fetched each time they are read, and let go of after: what
    /// fetches them, how many there are as where they are kept says, and the
    /// name they have there.
    Fetched(Fetch, u64, PathBuf),
}

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Bytes::Path(path) => f.debug_tuple("Path").field(path).finish(),
            Bytes::Memory(bytes, _) => {
                write!(f, "Memory({} bytes)", bytes.len())
            }
            Bytes::Fetched(_, len, _) => write!(f, "Fetched({len} bytes)"),
        }
    }
}

/// Bytes read whole, or a start of them: lent from memory, read from a file,
/// or fetched.
pub(crate) enum Whole<'a> {
    Lent(&'a [u8]),
    Read(Vec<u8>),
    /// The first `.1` bytes of what was fetched.
    Fetched(Arc<[u8]>, usize),
}

impl Deref for Whole<'_> {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Whole::Lent(bytes) => bytes,
            Whole::Read(bytes) => bytes,
            Whole::Fetched(bytes, len) => &bytes[..*len],
        }
    }
}

impl Whole<'_> {
    /// Them as bytes of their own: fetched ones as they came, others copied.
    pub(crate) fn shared(self) -> Arc<[u8]> {
        match self {
            Whole::Fetched(bytes, len) if len == bytes.len() => bytes,
            Whole::Read(bytes) => bytes.into(),
            whole => Arc::from(&*whole),
        }
    }
}

impl Bytes {
    /// A reader at their start.
    ///
    /// # Errors
    /// When the file can't be opened.
    pub(crate) fn open(&self) -> io::Result<ByteReader> {
        Ok(match self {
            Bytes::Path(path) => ByteReader::File(File::open(path)?),
            Bytes::Memory(bytes, _) => {
                ByteReader::Memory(Cursor::new(Arc::clone(bytes)))
            }
            Bytes::Fetched(fetch, len, _) => ByteReader::Fetched(Fetching {
                fetch: Arc::clone(fetch),
                len: *len,
                have: Arc::from([]),
                whole: false,
                at: 0,
            }),
        })
    }

    /// A reader of the `len` bytes from `start`, as if they were all there
    /// is: a picture kept inside another file, such as a camera RAW file's
    /// preview. Nothing before or after them is read.
    ///
    /// # Errors
    /// When the file can't be opened.
    pub(crate) fn open_part(&self, start: u64, len: u64) -> io::Result<Part> {
        let mut reader = self.open()?;
        reader.seek(SeekFrom::Start(start))?;
        Ok(Part {
            reader,
            start,
            len,
            at: 0,
        })
    }

    /// How many there are, told without reading any: a file's length as the
    /// system says it.
    ///
    /// # Errors
    /// When the file's length can't be told.
    pub(crate) fn len(&self) -> io::Result<u64> {
        match self {
            Bytes::Path(path) => Ok(std::fs::metadata(path)?.len()),
            Bytes::Memory(bytes, _) => Ok(bytes.len() as u64),
            Bytes::Fetched(_, len, _) => Ok(*len),
        }
    }

    /// The path they are read from, or the name bytes in memory or fetched
    /// have, which may help tell a format by its name; none for bytes in
    /// memory without one.
    pub(crate) fn name(&self) -> Option<&Path> {
        match self {
            Bytes::Path(path) | Bytes::Fetched(_, _, path) => Some(path),
            Bytes::Memory(_, name) => name.as_deref(),
        }
    }

    /// The first `max` bytes, or all of them when there are fewer.
    ///
    /// # Errors
    /// When the file can't be read.
    pub(crate) fn head(&self, max: u64) -> io::Result<Vec<u8>> {
        if let Bytes::Fetched(fetch, _, _) = self {
            let fetched = fetch(Some(max))?;
            let len = fetched
                .len()
                .min(usize::try_from(max).unwrap_or(usize::MAX));
            return Ok(fetched[..len].to_vec());
        }
        let mut head = Vec::new();
        self.open()?.take(max).read_to_end(&mut head)?;
        Ok(head)
    }

    /// The first `len`, or all of them when there are fewer, and never more
    /// than `most`, whatever a file holds by the time it is read: those in
    /// memory as they are, a file's read into a buffer made at that size.
    ///
    /// # Errors
    /// When the file can't be read.
    #[cfg(target_os = "macos")]
    pub(crate) fn start(&self, len: u64, most: u64) -> io::Result<Whole<'_>> {
        let len = len.min(most);
        let file = match self {
            Bytes::Memory(bytes, _) => {
                let len = len.min(bytes.len() as u64) as usize;
                return Ok(Whole::Lent(&bytes[..len]));
            }
            Bytes::Fetched(fetch, _, _) => {
                let fetched = fetch(Some(len))?;
                let len = len.min(fetched.len() as u64) as usize;
                return Ok(Whole::Fetched(fetched, len));
            }
            Bytes::Path(_) => self.open()?,
        };
        let mut data = Vec::with_capacity(len.min(file.len()?) as usize);
        file.take(len).read_to_end(&mut data)?;
        Ok(Whole::Read(data))
    }

    /// All of them, or `None` when there are more than `max`: those in
    /// memory as they are, a file's read, fetched ones fetched.
    ///
    /// # Errors
    /// When the file can't be read.
    pub(crate) fn all(&self, max: u64) -> io::Result<Option<Whole<'_>>> {
        let mut file = match self {
            Bytes::Memory(bytes, _) => {
                return Ok((bytes.len() as u64 <= max)
                    .then_some(Whole::Lent(&bytes[..])));
            }
            Bytes::Fetched(fetch, len, _) => {
                if *len > max {
                    return Ok(None);
                }
                let fetched = fetch(None)?;
                let len = fetched.len();
                return Ok((len as u64 <= max)
                    .then_some(Whole::Fetched(fetched, len)));
            }
            Bytes::Path(_) => self.open()?,
        };
        let len = file.len()?;
        if len > max {
            return Ok(None);
        }
        // Made at its size: grown as it is read, it could take twice that.
        let mut data = Vec::with_capacity(len as usize);
        file.read_to_end(&mut data)?;
        Ok(Some(Whole::Read(data)))
    }
}

/// Reads [`Bytes`]: a file, a cursor over the bytes in memory, or fetched
/// bytes.
pub(crate) enum ByteReader {
    File(File),
    Memory(Cursor<Arc<[u8]>>),
    Fetched(Fetching),
}

impl ByteReader {
    /// How many bytes there are in all.
    ///
    /// # Errors
    /// When the file's size can't be had.
    pub(crate) fn len(&self) -> io::Result<u64> {
        match self {
            ByteReader::File(file) => Ok(file.metadata()?.len()),
            ByteReader::Memory(cursor) => Ok(cursor.get_ref().len() as u64),
            ByteReader::Fetched(fetching) => Ok(fetching.len()),
        }
    }
}

impl Read for ByteReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            ByteReader::File(file) => file.read(buf),
            ByteReader::Memory(cursor) => cursor.read(buf),
            ByteReader::Fetched(fetching) => fetching.read(buf),
        }
    }
}

impl Seek for ByteReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            ByteReader::File(file) => file.seek(to),
            ByteReader::Memory(cursor) => cursor.seek(to),
            ByteReader::Fetched(fetching) => fetching.seek(to),
        }
    }
}

/// Reads fetched bytes: their first ones fetched at the first read, then
/// twice as many each time a read goes past them, until a start comes shorter
/// than asked: all of them. What was fetched goes with the reader.
pub(crate) struct Fetching {
    fetch: Fetch,
    /// How many there are: as where they are kept says, until all of them
    /// came.
    len: u64,
    /// Their first bytes, or all of them once `whole`.
    have: Arc<[u8]>,
    whole: bool,
    at: u64,
}

impl Fetching {
    fn len(&self) -> u64 {
        if self.whole {
            self.have.len() as u64
        } else {
            self.len
        }
    }

    /// Fetches at least their first `need` bytes, or all of them.
    fn more(&mut self, need: u64) -> io::Result<()> {
        // Asked as a start of them even past their end: a start that comes
        // shorter than asked is all of them.
        let want = need.max(2 * self.have.len() as u64).max(FIRST_FETCH);
        let fetched = (self.fetch)(Some(want))?;
        self.whole = (fetched.len() as u64) < want;
        self.have = fetched;
        Ok(())
    }
}

impl Read for Fetching {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let end = self.at.saturating_add(buf.len() as u64);
        if !self.whole && end > self.have.len() as u64 {
            self.more(end)?;
        }
        let start = usize::try_from(self.at)
            .map_or(self.have.len(), |at| at.min(self.have.len()));
        let n = (self.have.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&self.have[start..start + n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Fetching {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.len().checked_add_signed(d),
            SeekFrom::Current(d) => self.at.checked_add_signed(d),
        };
        self.at = at.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a position before the start",
            )
        })?;
        Ok(self.at)
    }
}

/// Reads part of [`Bytes`] (see [`Bytes::open_part`]): positions count from
/// its start, and it ends where the part does.
pub(crate) struct Part {
    reader: ByteReader,
    start: u64,
    len: u64,
    /// The position in the part.
    at: u64,
}

impl Read for Part {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.len.saturating_sub(self.at);
        let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = self.reader.read(&mut buf[..want])?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Part {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.at.checked_add_signed(d),
        };
        let at = to.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a position before the start",
            )
        })?;
        let within = self.start.checked_add(at).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a position past any file",
            )
        })?;
        self.reader.seek(SeekFrom::Start(within))?;
        self.at = at;
        Ok(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file removed when dropped, so a failed test leaves none behind.
    struct Removed(PathBuf);

    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    // Only the system's own HEIC decoder reads a file's start.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_start_is_read_within_its_bounds() {
        {
            // A file that grew after its length was measured can't make a
            // read asked for more than it held then run past the most
            // allowed.
            let digits = b"0123456789";
            let file = Removed(
                std::env::temp_dir()
                    .join(format!("few-start-{}", std::process::id())),
            );
            std::fs::write(&file.0, digits).unwrap();
            for bytes in [
                Bytes::Memory(Arc::from(&digits[..]), None),
                Bytes::Path(file.0.clone()),
                fetched(digits),
            ] {
                let what = format!("{bytes:?}");
                // (asked for, the most allowed, what is read)
                for (len, most, read) in [
                    (4, 100, &b"0123"[..]),
                    (100, 100, digits),
                    (100, 6, b"012345"),
                    (u64::MAX, 3, b"012"),
                    (0, 100, b""),
                ] {
                    let start = bytes.start(len, most).unwrap();
                    assert_eq!(&*start, read, "{what} {len} {most}");
                }
            }
        }
    }

    #[test]
    fn a_part_is_read_within_its_bounds() {
        {
            let digits = b"0123456789";
            let file = Removed(
                std::env::temp_dir()
                    .join(format!("few-part-{}", std::process::id())),
            );
            std::fs::write(&file.0, digits).unwrap();
            for bytes in [
                Bytes::Memory(Arc::from(&digits[..]), None),
                Bytes::Path(file.0.clone()),
                fetched(digits),
            ] {
                let what = format!("{bytes:?}");
                let mut part = bytes.open_part(3, 4).unwrap();
                assert_eq!(
                    part.seek(SeekFrom::End(-1)).unwrap(),
                    3,
                    "{what}"
                );
                assert_eq!(rest(&mut part), b"6", "{what}");
                part.seek(SeekFrom::Start(1)).unwrap();
                assert_eq!(
                    part.seek(SeekFrom::Current(1)).unwrap(),
                    2,
                    "{what}"
                );
                assert_eq!(rest(&mut part), b"56", "{what}");
                // Past the end there is nothing, not what follows the part.
                part.seek(SeekFrom::Start(0)).unwrap();
                assert_eq!(part.seek(SeekFrom::End(2)).unwrap(), 6, "{what}");
                assert_eq!(rest(&mut part), b"", "{what}");
                part.seek(SeekFrom::Start(0)).unwrap();
                assert_eq!(rest(&mut part), b"3456", "{what}");
                // Before its start is an error, and the place is kept.
                part.seek(SeekFrom::Start(2)).unwrap();
                for to in [SeekFrom::End(-5), SeekFrom::Current(-3)] {
                    let err = part.seek(to).unwrap_err();
                    assert_eq!(
                        err.kind(),
                        io::ErrorKind::InvalidInput,
                        "{what} {to:?}"
                    );
                }
                assert_eq!(rest(&mut part), b"56", "{what}");
            }
        }
    }

    /// `bytes` fetched each time they are read, a start of them when asked
    /// for one.
    fn fetched(bytes: &'static [u8]) -> Bytes {
        let fetch: Fetch = Arc::new(move |first: Option<u64>| {
            let len =
                first.map_or(bytes.len(), |n| bytes.len().min(n as usize));
            Ok(Arc::from(&bytes[..len]))
        });
        Bytes::Fetched(fetch, bytes.len() as u64, PathBuf::from("digits"))
    }

    /// What is read from where `part` is, to its end.
    fn rest(part: &mut Part) -> Vec<u8> {
        let mut out = Vec::new();
        part.read_to_end(&mut out).unwrap();
        out
    }
}
