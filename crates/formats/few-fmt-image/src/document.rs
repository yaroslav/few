//! The document of one image.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Document, Flow, ImageBlock,
    ImageError, ImageKind, ImageSource, LineNumber, Match, Query, Refresh,
};
use few_format::OpenError;

use crate::avif::{self, AvifImage};
use crate::bytes::{Bytes, FIRST_FETCH, Fetch};
use crate::heic::{self, HeicImage};
use crate::jpeg2000::{self, Jpeg2000Image};
use crate::jxl::{self, JxlImage};
use crate::raster::{self, RasterImage};
use crate::raw::{self, RawImage};
use crate::signature;
use crate::source::{FileImage, io_failure};
use crate::svg::{self, SvgImage};

/// The picture in the file at `path`, read as what it is, as opening a
/// picture file reads it (its header alone): for another format showing
/// pictures it names (a page's). Only a regular file is read, so a pipe or a
/// device a page names never holds its reader.
///
/// # Errors
/// Why it can't be shown: the file can't be found or read, is no regular
/// file, or holds no picture few reads.
pub fn picture_from_file(
    path: &Path,
) -> Result<Arc<dyn ImageSource>, ImageError> {
    let meta = std::fs::metadata(path).map_err(|e| io_failure(&e))?;
    if !meta.is_file() {
        return Err(ImageError("not a regular file".to_owned()));
    }
    source_of(Bytes::Path(path.to_path_buf()))
}

/// The picture in `bytes` (a `data:` URI's, an inline SVG's), read as what it
/// is, as a picture coming through standard input is: for another format
/// showing pictures it holds.
///
/// # Errors
/// Why it can't be shown: the bytes hold no picture few reads.
pub fn picture_in_memory(
    bytes: Arc<[u8]>,
) -> Result<Arc<dyn ImageSource>, ImageError> {
    source_of(Bytes::Memory(bytes, None))
}

/// The picture whose `len` bytes `fetch` fetches from where another format
/// keeps them (a book's picture, from the book), called `name` there, read as
/// what it is from its first bytes: fetched again each time it is drawn, and
/// let go of after, so the source holds none of them.
///
/// # Errors
/// Why it can't be shown: its first bytes hold no picture few reads, or
/// can't be fetched.
pub fn picture_fetched(
    fetch: Fetch,
    len: u64,
    name: &Path,
) -> Result<Arc<dyn ImageSource>, ImageError> {
    let telling = Arc::new(Telling::default());
    let fetching: Fetch = {
        let telling = Arc::clone(&telling);
        Arc::new(move |first| telling.fetch(&fetch, first))
    };
    let source = source_of(Bytes::Fetched(fetching, len, name.to_path_buf()));
    telling.told();
    source
}

/// The size of the picture whose first bytes are `head`, upright as few
/// shows it (its Exif turn taken), as drawing it would read it (1 by 1 past
/// the limits): for JPEG, PNG, GIF, WebP and BMP whose header lies within
/// `head`; `None` for any other format, or a head cut too short. Reads
/// nothing but `head`, so a book of pictures tells its pages' sizes from a
/// few KiB of each.
#[must_use]
pub fn picture_size(head: &[u8]) -> Option<(u32, u32)> {
    if !signature::is_told_by_header(head) {
        return None;
    }
    // The header read as drawing reads it, over the head alone; a decoder's
    // panic on damaged bytes tells nothing.
    let told = few_doc::catch_panic(|| {
        FileImage::from_bytes(Bytes::Memory(head.into(), None))
    });
    told.ok()?.ok().map(|image| image.size_px())
}

/// What a picture being told what it is fetched of its bytes: every look at
/// its first bytes while it is told answered from one fetch of them; once
/// told, nothing kept, and every fetch passed on.
#[derive(Default)]
struct Telling {
    /// What was fetched, and whether it is all of them.
    kept: Mutex<Option<(Arc<[u8]>, bool)>>,
    done: AtomicBool,
}

impl Telling {
    fn fetch(
        &self,
        fetch: &Fetch,
        first: Option<u64>,
    ) -> io::Result<Arc<[u8]>> {
        if self.done.load(Ordering::Acquire) {
            return fetch(first);
        }
        let mut kept =
            self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((bytes, whole)) = &*kept {
            let covers = match first {
                Some(n) => *whole || bytes.len() as u64 >= n,
                None => *whole,
            };
            if covers {
                return Ok(Arc::clone(bytes));
            }
        }
        // Enough for every look at its first bytes.
        let asked = first.map(|n| n.max(FIRST_FETCH));
        let bytes = fetch(asked)?;
        let whole = asked.is_none_or(|n| (bytes.len() as u64) < n);
        *kept = Some((Arc::clone(&bytes), whole));
        Ok(bytes)
    }

    /// It is told: what was kept goes, and nothing more is kept.
    fn told(&self) {
        self.done.store(true, Ordering::Release);
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// The picture in `bytes`, read as what it is: its format told by its first
/// bytes (and a path's name where a format has no signature of its own), its
/// header read.
fn source_of(bytes: Bytes) -> Result<Arc<dyn ImageSource>, ImageError> {
    Ok(if svg::sniff(&bytes) {
        Arc::new(SvgImage::from_bytes(bytes)?)
    } else if avif::sniff(&bytes) {
        Arc::new(AvifImage::from_bytes(bytes)?)
    } else if heic::sniff(&bytes) {
        Arc::new(HeicImage::from_bytes(bytes)?)
    } else if jxl::sniff(&bytes) {
        Arc::new(JxlImage::from_bytes(bytes)?)
    } else if jpeg2000::sniff(&bytes) {
        Arc::new(Jpeg2000Image::from_bytes(bytes)?)
    } else if let Some(kind) = raster::sniff(&bytes) {
        Arc::new(RasterImage::from_bytes(bytes, kind)?)
    } else if let Some(raw) = raw::sniff(&bytes) {
        Arc::new(RawImage::new(bytes, raw))
    } else {
        Arc::new(FileImage::from_bytes(bytes)?)
    })
}

/// A document of a single block: the image.
pub struct ImageDocument {
    block: Arc<Block>,
    len_bytes: u64,
}

impl ImageDocument {
    /// Opens the image file at `path`.
    ///
    /// # Errors
    /// [`OpenError::Io`] when the file cannot be read or its header is not
    /// valid.
    pub fn open(path: PathBuf) -> Result<ImageDocument, OpenError> {
        let io = |source| OpenError::Io {
            path: path.clone(),
            source,
        };
        let len_bytes = std::fs::metadata(&path).map_err(io)?.len();
        ImageDocument::of(Bytes::Path(path.clone()), len_bytes)
            .map_err(|e| io(invalid(e)))
    }

    /// The picture whose bytes are `bytes`, all of what came through the
    /// stream called `name`, whose bytes would be called `hint` as a file
    /// (what a compressed file holds), which may help tell its format.
    ///
    /// # Errors
    /// [`OpenError::Io`], named `name`, when its header is not valid.
    pub(crate) fn from_memory(
        bytes: Arc<[u8]>,
        name: &str,
        hint: Option<PathBuf>,
    ) -> Result<ImageDocument, OpenError> {
        let len_bytes = bytes.len() as u64;
        ImageDocument::of(Bytes::Memory(bytes, hint), len_bytes)
            .map_err(|e| OpenError::from_stream(name, invalid(e)))
    }

    /// The picture in `bytes`, `len_bytes` of them, read as what it is.
    fn of(bytes: Bytes, len_bytes: u64) -> Result<ImageDocument, ImageError> {
        Ok(ImageDocument {
            block: Arc::new(Block::Image(ImageBlock {
                source: source_of(bytes)?,
                kind: ImageKind::Picture,
            })),
            len_bytes,
        })
    }
}

/// A picture that can't be read, as an error of the bytes.
fn invalid(e: ImageError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.0)
}

impl Document for ImageDocument {
    fn first(&self) -> Option<BlockId> {
        Some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        Some(BlockId(0))
    }
    fn next(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    fn prev(&self, _: BlockId) -> Option<BlockId> {
        None
    }
    fn block(&self, _: BlockId) -> Arc<Block> {
        Arc::clone(&self.block)
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        Some(BlockId(0))
    }
    fn fraction(&self, _: BlockId) -> f64 {
        1.0
    }
    fn line_number(&self, _: BlockId) -> LineNumber {
        LineNumber::NotApplicable
    }
    fn block_for_line(&self, _: u64) -> Option<BlockId> {
        None
    }
    fn total_lines(&self) -> Option<u64> {
        None
    }
    fn len_bytes(&self) -> u64 {
        self.len_bytes
    }
    fn is_complete(&self) -> bool {
        true
    }
    /// A changed file is noticed by the file's origin, which opens it again.
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
}
