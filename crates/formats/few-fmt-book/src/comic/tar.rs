//! A tar archive's files (CBT), indexed through the tar crate in raw mode:
//! its headers read one after another, the files' bytes passed over, a GNU
//! long name or a PAX path read by few within its bounds. A file is then a
//! slice of the archive, read where it lies.

use std::sync::Arc;

use few_stream::ByteStore;
use tar::EntryType;

use super::ComicError;
use super::archives::{
    ArchivedFile, PictureArchive, Ready, StoreReader, fill, zeroed,
};

/// The most entries a tar archive may hold, every header counted.
pub(crate) const MAX_ENTRIES: u64 = 1 << 16;

/// The longest name few reads: a GNU long name, or a PAX path. A longer one
/// names nothing, and its file is passed over.
const MAX_NAME_BYTES: u64 = 4096;

/// The largest PAX record few reads: a larger one names nothing.
const MAX_PAX_BYTES: u64 = 64 << 10;

/// A tar archive's files, each where its bytes lie.
pub(crate) struct TarIndex {
    store: Arc<dyn ByteStore>,
    files: Box<[ArchivedFile]>,
    /// Where each file's bytes start.
    starts: Box<[u64]>,
}

/// What the headers before a file say its name is.
enum Named {
    /// Nothing: its own header names it.
    Own,
    /// This.
    Given(Box<str>),
    /// A name too long to read, or none few reads: the file is passed over.
    Unread,
}

impl TarIndex {
    /// The tar archive in `store`, its headers read.
    ///
    /// # Errors
    /// [`ComicError::TooLarge`] past [`MAX_ENTRIES`]; [`ComicError::Damaged`]
    /// for a header the crate can't read, a file running past the archive's
    /// end, or a panic in the crate.
    pub(crate) fn open(
        store: Arc<dyn ByteStore>,
    ) -> Result<TarIndex, ComicError> {
        few_doc::catch_panic(|| index(store))
            .unwrap_or(Err(ComicError::Damaged))
    }

    /// The bytes of file `i` from its start, `n` of them.
    fn bytes(&self, i: usize, n: usize) -> Result<Arc<[u8]>, ComicError> {
        let mut out = zeroed(n);
        let filled =
            Arc::get_mut(&mut out).expect("made just now, so held once");
        match fill(&*self.store, self.starts[i], filled) {
            Ok(true) => Ok(out),
            _ => Err(ComicError::Damaged),
        }
    }
}

fn index(store: Arc<dyn ByteStore>) -> Result<TarIndex, ComicError> {
    let len = store.len();
    let mut archive = tar::Archive::new(StoreReader::new(Arc::clone(&store)));
    let entries = archive
        .entries_with_seek()
        .map_err(|_| ComicError::Damaged)?
        .raw(true);
    let mut files = Vec::new();
    let mut starts = Vec::new();
    let (mut long_name, mut pax_path) = (Named::Own, Named::Own);
    for (count, entry) in entries.enumerate() {
        if count as u64 >= MAX_ENTRIES {
            return Err(ComicError::TooLarge);
        }
        let entry = entry.map_err(|_| ComicError::Damaged)?;
        let (start, size) = (entry.raw_file_position(), entry.size());
        if start.checked_add(size).is_none_or(|end| end > len) {
            return Err(ComicError::Damaged);
        }
        match entry.header().entry_type() {
            EntryType::GNULongName => {
                long_name = name_at(&*store, start, size)
            }
            EntryType::XHeader => {
                pax_path = pax_path_at(&*store, start, size)
            }
            EntryType::XGlobalHeader => {}
            EntryType::Regular | EntryType::Continuous => {
                let name = match (
                    std::mem::replace(&mut pax_path, Named::Own),
                    &long_name,
                ) {
                    (Named::Given(name), _) => Some(name),
                    (Named::Unread, _) | (Named::Own, Named::Unread) => None,
                    (Named::Own, Named::Given(name)) => Some(name.clone()),
                    (Named::Own, Named::Own) => Some(
                        String::from_utf8_lossy(&entry.path_bytes()).into(),
                    ),
                };
                long_name = Named::Own;
                if let Some(name) = name {
                    files.push(ArchivedFile { name, size });
                    starts.push(start);
                }
            }
            // Links, folders, devices, sparse files: passed over, with what
            // named them.
            _ => (long_name, pax_path) = (Named::Own, Named::Own),
        }
    }
    Ok(TarIndex {
        store,
        files: files.into(),
        starts: starts.into(),
    })
}

/// The name a GNU long name entry's `size` bytes at `start` hold: up to its
/// first NUL, when it is no longer than few reads.
fn name_at(store: &dyn ByteStore, start: u64, size: u64) -> Named {
    if size > MAX_NAME_BYTES {
        return Named::Unread;
    }
    let mut bytes = vec![0; size as usize];
    if !matches!(fill(store, start, &mut bytes), Ok(true)) {
        return Named::Unread;
    }
    let name = bytes.split(|&b| b == 0).next().unwrap_or_default();
    Named::Given(String::from_utf8_lossy(name).into())
}

/// The `path` a PAX record's `size` bytes at `start` give, when the record is
/// no larger than few reads; none when it gives none.
fn pax_path_at(store: &dyn ByteStore, start: u64, size: u64) -> Named {
    if size > MAX_PAX_BYTES {
        return Named::Unread;
    }
    let mut bytes = vec![0; size as usize];
    if !matches!(fill(store, start, &mut bytes), Ok(true)) {
        return Named::Unread;
    }
    for record in tar::PaxExtensions::new(&bytes) {
        let Ok(record) = record else {
            return Named::Unread;
        };
        if record.key_bytes() == b"path" {
            let path = record.value_bytes();
            if path.len() as u64 > MAX_NAME_BYTES {
                return Named::Unread;
            }
            return Named::Given(String::from_utf8_lossy(path).into());
        }
    }
    Named::Own
}

impl PictureArchive for TarIndex {
    fn files(&self) -> &[ArchivedFile] {
        &self.files
    }

    fn head(&self, i: usize, n: u64) -> Result<Vec<u8>, ComicError> {
        let n = self.files[i].size.min(n) as usize;
        Ok(self.bytes(i, n)?.to_vec())
    }

    fn read(&self, i: usize, most: u64) -> Result<Arc<[u8]>, ComicError> {
        let size = self.files[i].size;
        if size > most {
            return Err(ComicError::TooLarge);
        }
        let size = usize::try_from(size).map_err(|_| ComicError::TooLarge)?;
        self.bytes(i, size)
    }

    fn ready(&self, _: usize) -> Ready {
        Ready::Now
    }
}
