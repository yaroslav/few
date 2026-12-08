use std::fs::File;
use std::io;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use few_doc::Refresh;
use lru::LruCache;

use crate::sync::{lock, read, write};

/// Size of one cached block, in bytes.
const CACHE_BLOCK: usize = 65536;
/// Maximum number of blocks held in the cache.
const CACHE_BLOCKS: NonZeroUsize = NonZeroUsize::new(256).unwrap();

/// How many bytes before its end a store keeps a copy of when it takes its
/// length in: growth leaves them as they were, while a file written anew
/// from the start (a log written again, an editor saving in place) that
/// ended up longer almost never does.
const TAIL: u64 = 4096;

/// Random-access byte source. All reads go through `read_at`; nothing is
/// mapped.
pub trait ByteStore: Send + Sync {
    /// The length in bytes.
    #[must_use]
    fn len(&self) -> u64;

    /// Reads up to `buf.len()` bytes at `offset`; a short read means EOF.
    ///
    /// # Errors
    ///
    /// When the underlying read fails.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;

    /// Re-checks the underlying size and reports how it changed: `Grew`
    /// only when the bytes just before the old end still read as they did
    /// (its last 4 KiB or fewer, read around any cache), so bytes were only
    /// added; `Rewritten` when the store is longer but they don't.
    ///
    /// # Errors
    ///
    /// When the size can't be checked.
    fn refresh(&self) -> io::Result<Refresh>;

    /// Like `read_at`, but may bypass any cache. For bulk scans (indexing)
    /// that must not evict the viewer's hot blocks.
    ///
    /// # Errors
    ///
    /// When the underlying read fails.
    fn read_direct(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.read_at(offset, buf)
    }

    /// Whether the store holds no bytes.
    #[must_use]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the store holds every byte it ever will: false while a stream
    /// is still coming in, or before a refresh took in its last bytes. A file
    /// is always complete.
    #[must_use]
    fn is_complete(&self) -> bool {
        true
    }
}

/// Range reads over any store; crate-private, so a store cannot override
/// them.
pub(crate) trait ReadRange {
    /// Clears `out` and fills it with `range` (cut at the end of the store)
    /// through `read_at`.
    fn read_range(
        &self,
        range: Range<u64>,
        out: &mut Vec<u8>,
    ) -> io::Result<()>;

    /// The same through `read_direct`, which bypasses any cache (bulk scans).
    fn read_range_direct(
        &self,
        range: Range<u64>,
        out: &mut Vec<u8>,
    ) -> io::Result<()>;
}

impl<T: ByteStore + ?Sized> ReadRange for T {
    #[inline]
    fn read_range(
        &self,
        range: Range<u64>,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        fill(self.len(), range, out, |at, buf| self.read_at(at, buf))
    }

    #[inline]
    fn read_range_direct(
        &self,
        range: Range<u64>,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        fill(self.len(), range, out, |at, buf| self.read_direct(at, buf))
    }
}

/// Clears `out` and fills it with `range`, cut at `len`, by calling
/// `read_into` until the range is full or a read returns nothing (the data
/// ended early).
fn fill(
    len: u64,
    range: Range<u64>,
    out: &mut Vec<u8>,
    mut read_into: impl FnMut(u64, &mut [u8]) -> io::Result<usize>,
) -> io::Result<()> {
    out.clear();
    let end = range.end.min(len);
    if range.start >= end {
        return Ok(());
    }
    let want = usize::try_from(end - range.start).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "range too large")
    })?;
    out.resize(want, 0);
    let mut filled = 0;
    while filled < want {
        let n = read_into(range.start + filled as u64, &mut out[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    out.truncate(filled);
    Ok(())
}

/// Positional read that does not depend on the file cursor.
#[cfg(unix)]
fn pread(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

/// Positional read that does not depend on the file cursor.
#[cfg(windows)]
fn pread(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

/// Fills `buf` from `offset`, retrying interrupted reads, until it is full or
/// the file ends; returns the bytes read.
fn pread_full(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        match pread(file, &mut buf[done..], offset + done as u64) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

/// The bytes of `file` just before `end` (at most [`TAIL`]), read straight
/// from it; `None` when they can't all be read (it is shorter now, say).
fn tail_of(file: &File, end: u64) -> Option<Vec<u8>> {
    let start = end.saturating_sub(TAIL);
    let mut buf = vec![0; usize::try_from(end - start).ok()?];
    let read = pread_full(file, &mut buf, start).ok()?;
    (read == buf.len()).then_some(buf)
}

/// Writes all of `buf` at `offset`, whatever the file cursor (a positional
/// read moves it on Windows).
#[cfg(unix)]
fn pwrite_all(file: &File, buf: &[u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buf, offset)
}

/// Writes all of `buf` at `offset`, whatever the file cursor (a positional
/// read moves it on Windows).
#[cfg(windows)]
fn pwrite_all(
    file: &File,
    mut buf: &[u8],
    mut offset: u64,
) -> io::Result<()> {
    while !buf.is_empty() {
        match std::os::windows::fs::FileExt::seek_write(file, buf, offset) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                buf = &buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A file read with positional reads through an LRU cache of fixed-size
/// blocks; nothing is mapped.
///
/// Reads may come from any thread. Whoever changes the file says so
/// ([`grew`](Self::grew), [`changed`](Self::changed), or
/// [`append`](Self::append) for its own writes) before readers can see the
/// new length, so a block read while the file changes is never kept.
pub(crate) struct CachedFile {
    file: File,
    /// Bumped before the cache is invalidated; a block read under an older
    /// epoch is never inserted.
    epoch: AtomicU64,
    cache: Mutex<LruCache<u64, Arc<[u8]>>>,
}

impl CachedFile {
    pub(crate) fn new(file: File) -> CachedFile {
        CachedFile {
            file,
            epoch: AtomicU64::new(0),
            cache: Mutex::new(LruCache::new(CACHE_BLOCKS)),
        }
    }

    pub(crate) fn file(&self) -> &File {
        &self.file
    }

    fn cache(&self) -> MutexGuard<'_, LruCache<u64, Arc<[u8]>>> {
        lock(&self.cache)
    }

    fn block(&self, index: u64) -> io::Result<Arc<[u8]>> {
        if let Some(b) = self.cache().get(&index) {
            return Ok(Arc::clone(b));
        }
        let epoch = self.epoch.load(Ordering::SeqCst);
        let start = index * CACHE_BLOCK as u64;
        let mut data = vec![0u8; CACHE_BLOCK];
        let filled = pread_full(&self.file, &mut data, start)?;
        data.truncate(filled);
        let block: Arc<[u8]> = data.into();
        // A short block is the last one; `grew` drops it again.
        // The epoch is checked under the cache lock, so either this insert
        // precedes the invalidation (and is removed by it) or it is skipped.
        let mut cache = self.cache();
        if self.epoch.load(Ordering::SeqCst) == epoch {
            cache.put(index, Arc::clone(&block));
        }
        Ok(block)
    }

    /// Reads up to `buf.len()` bytes at `offset` through the cache; nothing
    /// when `offset` is at or past `len`. A short read means the file ended.
    pub(crate) fn read_at(
        &self,
        len: u64,
        offset: u64,
        buf: &mut [u8],
    ) -> io::Result<usize> {
        if offset >= len || buf.is_empty() {
            return Ok(0);
        }
        let mut done = 0;
        while done < buf.len() {
            let pos = offset + done as u64;
            if pos >= len {
                break;
            }
            let block = self.block(pos / CACHE_BLOCK as u64)?;
            let within = (pos % CACHE_BLOCK as u64) as usize;
            if within >= block.len() {
                break;
            }
            let n = (block.len() - within).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&block[within..within + n]);
            done += n;
        }
        Ok(done)
    }

    /// Reads up to `buf.len()` bytes at `offset`, none at or past `len`,
    /// straight from the file, leaving the cache alone (bulk scans).
    pub(crate) fn read_direct(
        &self,
        len: u64,
        offset: u64,
        buf: &mut [u8],
    ) -> io::Result<usize> {
        let end = offset.saturating_add(buf.len() as u64).min(len);
        if offset >= end {
            return Ok(0);
        }
        let want = (end - offset) as usize;
        pread_full(&self.file, &mut buf[..want], offset)
    }

    /// The file grew from `old` bytes: its old last block may have been
    /// short, so it is read again.
    pub(crate) fn grew(&self, old: u64) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        if old > 0 {
            self.cache().pop(&((old - 1) / CACHE_BLOCK as u64));
        }
    }

    /// The file changed anywhere (it shrank, say): every block is read again.
    pub(crate) fn changed(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.cache().clear();
    }

    /// Writes `bytes` at `at`, the end of what was written so far, then
    /// drops the block that ended there: a reader may have cached it short,
    /// or with these bytes half-written. One writer at a time; it lets
    /// readers see the new length only once this returns.
    pub(crate) fn append(&self, at: u64, bytes: &[u8]) -> io::Result<()> {
        pwrite_all(&self.file, bytes, at)?;
        self.grew(at);
        Ok(())
    }
}

/// File-backed store using `pread` plus an LRU cache of fixed-size blocks.
///
/// Concurrency contract: `len` and `read_at` may be called from any thread,
/// and `refresh` may run concurrently with them (the file may also change on
/// disk at any time, so a read racing a truncation can be short). `refresh`
/// itself must not be called from several threads at once.
pub struct FileStore {
    file: CachedFile,
    len: AtomicU64,
    /// The bytes just before `len` (at most [`TAIL`]) as they were when it
    /// was taken in; `None` when they couldn't be read, and then any growth
    /// counts as a rewrite.
    tail: Mutex<Option<Vec<u8>>>,
}

impl FileStore {
    /// Opens the file at `path` for reading.
    ///
    /// # Errors
    ///
    /// When the file can't be opened or its size can't be read.
    pub fn open(path: &Path) -> io::Result<FileStore> {
        FileStore::from_file(File::open(path)?)
    }

    /// Reads `file`, already open (standard input redirected from a file,
    /// say), from its first byte, whatever its position.
    ///
    /// # Errors
    ///
    /// When its size can't be read.
    pub fn from_file(file: File) -> io::Result<FileStore> {
        let len = file.metadata()?.len();
        let tail = tail_of(&file, len);
        Ok(FileStore {
            file: CachedFile::new(file),
            len: AtomicU64::new(len),
            tail: Mutex::new(tail),
        })
    }
}

impl ByteStore for FileStore {
    fn len(&self) -> u64 {
        self.len.load(Ordering::Acquire)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read_at(self.len(), offset, buf)
    }

    fn read_direct(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read_direct(self.len(), offset, buf)
    }

    fn refresh(&self) -> io::Result<Refresh> {
        let new = self.file.file().metadata()?.len();
        let old = self.len.load(Ordering::Acquire);
        if new == old {
            return Ok(Refresh::Unchanged);
        }
        let mut tail = lock(&self.tail);
        // Read past the cache, which would hand back the old bytes.
        let appended = new > old
            && match tail.as_deref() {
                Some(was) => {
                    tail_of(self.file.file(), old).as_deref() == Some(was)
                }
                None => false,
            };
        // Invalidate before publishing the new length, so a reader that sees
        // the new length can never be served the stale cached block.
        let outcome = if appended {
            self.file.grew(old);
            Refresh::Grew
        } else {
            self.file.changed();
            if new > old {
                Refresh::Rewritten
            } else {
                Refresh::Shrank
            }
        };
        *tail = tail_of(self.file.file(), new);
        self.len.store(new, Ordering::Release);
        Ok(outcome)
    }
}

/// In-memory store, mainly for tests.
pub struct MemStore {
    state: RwLock<MemState>,
}

struct MemState {
    bytes: Vec<u8>,
    /// Length at the last `refresh` (or construction).
    seen: usize,
    /// The bytes just before `seen` (at most [`TAIL`]) as they were then.
    tail: Vec<u8>,
}

/// The bytes of `bytes` just before `end` (at most [`TAIL`]).
fn mem_tail(bytes: &[u8], end: usize) -> Vec<u8> {
    let start =
        end.saturating_sub(usize::try_from(TAIL).unwrap_or(usize::MAX));
    bytes[start..end].to_vec()
}

impl MemStore {
    /// A store holding `bytes`.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> MemStore {
        let seen = bytes.len();
        let tail = mem_tail(&bytes, seen);
        MemStore {
            state: RwLock::new(MemState { bytes, seen, tail }),
        }
    }

    /// Replaces the contents; the change is reported by the next `refresh`.
    pub fn set(&self, bytes: Vec<u8>) {
        write(&self.state).bytes = bytes;
    }
}

impl ByteStore for MemStore {
    fn len(&self) -> u64 {
        read(&self.state).bytes.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let state = read(&self.state);
        let Ok(start) = usize::try_from(offset) else {
            return Ok(0);
        };
        if start >= state.bytes.len() {
            return Ok(0);
        }
        let n = (state.bytes.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&state.bytes[start..start + n]);
        Ok(n)
    }

    fn refresh(&self) -> io::Result<Refresh> {
        let mut state = write(&self.state);
        let new = state.bytes.len();
        let old = std::mem::replace(&mut state.seen, new);
        let outcome = match new.cmp(&old) {
            std::cmp::Ordering::Equal => return Ok(Refresh::Unchanged),
            std::cmp::Ordering::Greater
                if state.bytes[old - state.tail.len()..old] == state.tail =>
            {
                Refresh::Grew
            }
            std::cmp::Ordering::Greater => Refresh::Rewritten,
            std::cmp::Ordering::Less => Refresh::Shrank,
        };
        state.tail = mem_tail(&state.bytes, new);
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    struct TempFile(PathBuf);
    impl TempFile {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn temp_file(data: &[u8]) -> TempFile {
        static N: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "few-stream-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, data).unwrap();
        TempFile(path)
    }

    #[test]
    fn file_reads_stop_at_the_end_and_empty_ranges_clear_out() {
        let f = temp_file(b"hello");
        let s = FileStore::open(f.path()).unwrap();
        let unread = FileStore::open(f.path()).unwrap();
        let mut buf = [0u8; 4];
        assert_eq!(s.read_at(3, &mut buf).unwrap(), 2);
        assert_eq!(&buf[..2], b"lo");
        assert_eq!(s.read_at(500, &mut buf).unwrap(), 0);

        let mut out = b"junk".to_vec();
        s.read_range(3..100, &mut out).unwrap();
        assert_eq!(out, b"lo", "a range past the end is cut short");
        s.read_range(9..20, &mut out).unwrap();
        assert!(out.is_empty());

        // A file truncated on disk before `refresh` reads short, and the
        // read ends instead of waiting for bytes that are gone.
        std::fs::write(f.path(), b"he").unwrap();
        unread.read_range(0..5, &mut out).unwrap();
        assert_eq!(out, b"he");
    }

    /// What `refresh` says each time the bytes become the next of `steps`
    /// (after the first), in memory and in a file whose bytes were all read
    /// (and so cached) before each change; the file must read as it is now
    /// after each.
    fn refreshed(steps: &[&[u8]]) -> Vec<(Refresh, Refresh)> {
        let mem = MemStore::new(steps[0].to_vec());
        let f = temp_file(steps[0]);
        let file = FileStore::open(f.path()).unwrap();
        let mut out = Vec::new();
        let mut outcomes = Vec::new();
        for &bytes in &steps[1..] {
            file.read_range(0..u64::MAX, &mut out).unwrap();
            mem.set(bytes.to_vec());
            std::fs::write(f.path(), bytes).unwrap();
            outcomes.push((mem.refresh().unwrap(), file.refresh().unwrap()));
            file.read_range(0..u64::MAX, &mut out).unwrap();
            assert_eq!(out, bytes, "the file reads as it is now");
        }
        outcomes
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// Bytes only added at the end are growth; a store that is longer
        /// but differs within the 4 KiB before its old end was written
        /// anew, and none of its old bytes are read again (a rewrite here
        /// changes its first byte too, in an earlier cache block when it
        /// is long). Either way, the next growth is judged by the bytes
        /// before the end it left.
        #[test]
        fn growth_is_told_from_a_rewrite_by_the_bytes_before_the_old_end(
            old in proptest::prop_oneof![
                proptest::collection::vec(
                    proptest::prelude::any::<u8>(),
                    0..10_000,
                ),
                proptest::collection::vec(
                    proptest::prelude::any::<u8>(),
                    60_000..140_000,
                ),
            ],
            more in proptest::collection::vec(
                proptest::prelude::any::<u8>(),
                1..300,
            ),
            back in 1usize..=4096,
            rewrite in proptest::prelude::any::<bool>(),
        ) {
            let mut new = old.clone();
            let rewritten = rewrite && !old.is_empty();
            if rewritten {
                let at = old.len() - back.min(old.len());
                new[at] = !new[at];
                if at > 0 {
                    new[0] = !new[0];
                }
            }
            new.extend_from_slice(&more);
            let mut newer = new.clone();
            newer.extend_from_slice(&more);
            let first = if rewritten {
                Refresh::Rewritten
            } else {
                Refresh::Grew
            };
            proptest::prop_assert_eq!(
                refreshed(&[&old, &new, &newer]),
                [(first, first), (Refresh::Grew, Refresh::Grew)]
            );
        }
    }
}
