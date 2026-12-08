//! A 7z archive's files (CB7), read through the 7z crate within few's
//! bounds.
//!
//! few reads the start and the headers first ([`header`]); the crate then
//! reads them, and decodes a block with one thread, always. A block of one
//! file is decoded each time the file is read. A block of several (solid,
//! 7-Zip's default) is unpacked once, in order, on a `few-comic-unpack`
//! thread that hands its bytes, a piece at a time, through a bounded channel
//! to a few-stream [`Spool`]: the first [`BLOCK_MEMORY`] bytes kept in
//! memory, the rest in a temporary file unlinked as it is made, and never
//! more than [`BLOCK_AHEAD`] unpacked past the furthest byte asked for. A
//! file is then a range of the block's bytes, read once they have come; one
//! asked for before is still being unpacked. At most [`KEPT_BLOCKS`] blocks
//! are kept unpacked, the one asked for longest ago let go of (its spool
//! stopped, its temporary file gone, its thread ending at its next piece).

mod header;

use std::io::{self, Read};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use few_stream::{ByteStore, Spool, SpoolStore};
use sevenz_rust2::{Archive, BlockDecoder, Password};

pub(crate) use self::header::SIGNATURE;

use self::header::{MAX_FILES, START};
use super::ComicError;
use super::archives::{
    ArchivedFile, AtOpen, News, PictureArchive, Ready, StoreReader, zeroed,
};
use crate::archive::MAX_RATIO;

/// The most of a solid block that is unpacked: its files past it are too
/// large to show.
pub(crate) const MAX_SOLID: u64 = 4 << 30;

/// How many bytes of a solid block are kept in memory; the rest goes to a
/// temporary file.
pub(crate) const BLOCK_MEMORY: u64 = 16 << 20;

/// How far past the furthest byte asked for a solid block is unpacked.
pub(crate) const BLOCK_AHEAD: u64 = 16 << 20;

/// How many solid blocks are kept unpacked.
pub(crate) const KEPT_BLOCKS: usize = 4;

/// The pieces an unpacking hands on, and how many wait in its channel.
const PIECE: usize = 1 << 20;
const PIECES: usize = 4;

/// What its spool reads ahead: [`BLOCK_AHEAD`] less what may be unpacked past
/// the spool's bytes (the pieces waiting, the one the spool reads from and
/// the one being made), so the unpacking keeps within it.
const SPOOL_AHEAD: u64 = BLOCK_AHEAD - (PIECES as u64 + 2) * PIECE as u64;

/// How often a spool tells of the bytes that came.
const TOLD_EVERY: Duration = Duration::from_millis(30);

/// A page of a solid block not yet unpacked, and asked for.
pub(crate) const STILL_UNPACKING: &str = "still being unpacked";

/// Why a block's files can't be read: packed in a way few doesn't unpack.
const UNREADABLE: &str = "few can't read this kind of 7z data";

/// A 7z archive's files, each where it lies in its block.
pub(crate) struct SevenZip {
    store: Arc<dyn ByteStore>,
    archive: Arc<Archive>,
    files: Box<[ArchivedFile]>,
    places: Box<[Place]>,
    blocks: Box<[Block]>,
    kept: Mutex<Unpacked>,
    /// Told whenever a spool's bytes come or its unpacking ends.
    news: Arc<News>,
}

/// Where a file lies: its block, and its range in the block's bytes.
#[derive(Clone, Copy, Debug)]
struct Place {
    block: usize,
    at: u64,
    size: u64,
}

impl Place {
    fn end(self) -> u64 {
        self.at + self.size
    }
}

/// What a block is to few.
#[derive(Clone, Copy, Debug)]
struct Block {
    /// It holds more than one file: unpacked once, through a spool.
    solid: bool,
    /// Why its files can't be read, when they can't.
    unreadable: Option<&'static str>,
}

/// Each solid block's unpacking, if it is kept, and the clock that tells
/// which was asked for longest ago.
struct Unpacked {
    blocks: Vec<Option<Unpacking>>,
    clock: u64,
}

/// A solid block being unpacked.
struct Unpacking {
    spool: Arc<SpoolStore>,
    /// When it was last asked for, on the clock.
    asked: u64,
}

impl SevenZip {
    /// The 7z archive in `store`: its start and headers checked by few,
    /// then read by the crate; its files listed, each in its block. `news` is
    /// told whenever a solid block's bytes come, or its unpacking ends.
    ///
    /// # Errors
    /// As few's check of its headers refuses it (see [`header::checked`]);
    /// [`ComicError::Damaged`] when the crate can't read it (a panic in the
    /// crate counts as damage), or a packed stream lies past the end of the
    /// file.
    pub(crate) fn open(
        store: Arc<dyn ByteStore>,
        news: Arc<News>,
    ) -> Result<SevenZip, ComicError> {
        header::checked(&*store)?;
        let reading = Arc::clone(&store);
        let archive = few_doc::catch_panic(move || {
            Archive::read(&mut StoreReader::new(reading), &Password::empty())
        })
        .map_err(|_| ComicError::Damaged)?
        .map_err(|_| ComicError::Damaged)?;
        if archive.files.len() as u64 > MAX_FILES {
            return Err(ComicError::TooLarge);
        }
        let base = START
            .checked_add(archive.pack_pos())
            .ok_or(ComicError::Damaged)?;
        let offsets = archive.stream_map.pack_stream_offsets();
        for (offset, size) in offsets.iter().zip(archive.pack_sizes()) {
            let end = base
                .checked_add(*offset)
                .and_then(|at| at.checked_add(*size));
            if end.is_none_or(|end| end > store.len()) {
                return Err(ComicError::Damaged);
            }
        }
        packed_within_bounds(&archive)?;
        let Listed {
            files,
            places,
            blocks,
        } = listed(&archive)?;
        let kept = Mutex::new(Unpacked {
            blocks: (0..blocks.len()).map(|_| None).collect(),
            clock: 0,
        });
        Ok(SevenZip {
            store,
            archive: Arc::new(archive),
            files: files.into(),
            places: places.into(),
            blocks: blocks.into(),
            kept,
            news,
        })
    }

    /// File `i` decoded from its block's start, the files before it in the
    /// block passed over and nothing kept of them: its first `n` bytes (all
    /// of them when it holds fewer), or all of it with its CRC checked (`n`
    /// its size). A block of one file is read so each time; a solid block's
    /// file only near the block's start, as the comic opens.
    fn decoded(&self, i: usize, n: u64) -> Result<Arc<[u8]>, ComicError> {
        let place = self.places[i];
        let whole = n >= place.size;
        let n = usize::try_from(place.size.min(n))
            .map_err(|_| ComicError::TooLarge)?;
        let mut out = zeroed(n);
        let filled =
            Arc::get_mut(&mut out).expect("made just now, so held once");
        let decoded = few_doc::catch_panic(|| {
            let mut source = StoreReader::new(Arc::clone(&self.store));
            let password = Password::empty();
            let decoder = BlockDecoder::new(
                1,
                place.block,
                &self.archive,
                &password,
                &mut source,
            );
            let mut got = false;
            // Where each file holding bytes starts in the block, as `listed`
            // places them.
            let mut at = 0u64;
            decoder.for_each_entries(&mut |entry, reader| {
                if !entry.has_stream || entry.size == 0 {
                    return Ok(true);
                }
                if at < place.at {
                    at = at.saturating_add(entry.size);
                    io::copy(reader, &mut io::sink())?;
                    return Ok(true);
                }
                got = read_fully(reader, filled)?
                    && (!whole || reader.read(&mut [0])? == 0);
                Ok(false)
            })?;
            Ok::<_, sevenz_rust2::Error>(got)
        });
        match decoded {
            Ok(Ok(true)) => Ok(out),
            _ => Err(ComicError::Damaged),
        }
    }

    /// The unpacking of solid block `block`, started when it isn't kept:
    /// asked for now. A spool is never stopped, nor started, while the state
    /// is locked: its reports lock it.
    fn unpacking(&self, block: usize) -> Option<Arc<SpoolStore>> {
        if let Some(spool) = self.asked(block) {
            return Some(spool);
        }
        let started = self.start(block).ok()?;
        let mut let_go = Vec::new();
        let mut state = lock(&self.kept);
        state.clock += 1;
        let now = state.clock;
        let spool = if let Some(unpacking) = &mut state.blocks[block] {
            // Another reader started it meanwhile.
            unpacking.asked = now;
            let_go.push(started);
            Arc::clone(&unpacking.spool)
        } else {
            // Room for it: the one asked for longest ago goes.
            while state.blocks.iter().flatten().count() >= KEPT_BLOCKS {
                let oldest = (0..state.blocks.len())
                    .filter_map(|b| {
                        Some((state.blocks[b].as_ref()?.asked, b))
                    })
                    .min()
                    .map(|(_, b)| b);
                let_go.extend(
                    oldest
                        .and_then(|b| state.blocks[b].take())
                        .map(|u| u.spool),
                );
            }
            state.blocks[block] = Some(Unpacking {
                spool: Arc::clone(&started),
                asked: now,
            });
            started
        };
        drop(state);
        for spool in let_go {
            spool.stop();
        }
        Some(spool)
    }

    /// The unpacking of solid block `block` when it is kept, asked for now.
    fn asked(&self, block: usize) -> Option<Arc<SpoolStore>> {
        let mut state = lock(&self.kept);
        state.clock += 1;
        let now = state.clock;
        let unpacking = state.blocks[block].as_mut()?;
        unpacking.asked = now;
        Some(Arc::clone(&unpacking.spool))
    }

    /// The unpacking of solid block `block` when it is kept, not asked for.
    fn kept(&self, block: usize) -> Option<Arc<SpoolStore>> {
        let state = lock(&self.kept);
        state.blocks[block].as_ref().map(|u| Arc::clone(&u.spool))
    }

    /// Starts unpacking solid block `block` into a spool, whose reports tell
    /// the news.
    fn start(&self, block: usize) -> io::Result<Arc<SpoolStore>> {
        let (pieces, taken) = sync_channel(PIECES);
        let spool = Spool::new()
            .memory_limit(BLOCK_MEMORY)
            .read_ahead(SPOOL_AHEAD)
            .report_every(TOLD_EVERY);
        let news = Arc::clone(&self.news);
        let spool = spool.start(Pieces::new(taken), move |_| news.tell())?;
        let (store, archive) =
            (Arc::clone(&self.store), Arc::clone(&self.archive));
        let unpacking = thread::Builder::new()
            .name("few-comic-unpack".into())
            .spawn(move || unpack(store, &archive, block, &pieces));
        if let Err(e) = unpacking {
            spool.stop();
            return Err(e);
        }
        Ok(spool)
    }

    /// Whether file `i` of a solid block has come: asks for it (unpacking its
    /// block when it isn't kept), waiting for nothing.
    fn came(&self, i: usize) -> Ready {
        let place = self.places[i];
        let Some(spool) = self.unpacking(place.block) else {
            return Ready::Never("the file is damaged");
        };
        spool.want(place.end());
        got(&spool, place)
    }

    /// File `i` of a solid block, its first `n` bytes, from its spool: read
    /// around the spool's cache of its temporary file, so a page read holds
    /// no more than itself.
    fn spooled(&self, i: usize, n: u64) -> Result<Arc<[u8]>, ComicError> {
        let place = self.places[i];
        let spool = self.kept(place.block).ok_or(ComicError::Damaged)?;
        let n = usize::try_from(place.size.min(n))
            .map_err(|_| ComicError::TooLarge)?;
        let mut out = zeroed(n);
        let filled =
            Arc::get_mut(&mut out).expect("made just now, so held once");
        let mut done = 0;
        while done < n {
            match spool
                .read_direct(place.at + done as u64, &mut filled[done..])
            {
                Ok(0) | Err(_) => return Err(ComicError::Damaged),
                Ok(read) => done += read,
            }
        }
        Ok(out)
    }

    /// Whether file `i` can be read now, as few's bounds and its block say.
    fn readable(&self, i: usize) -> Result<Place, &'static str> {
        let place = self.places[i];
        let block = self.blocks[place.block];
        if let Some(why) = block.unreadable {
            return Err(why);
        }
        if block.solid && place.end() > MAX_SOLID {
            return Err("too large to show");
        }
        Ok(place)
    }
}

impl Drop for SevenZip {
    /// Every unpacking stops: its spool lets go of its channel, and its
    /// thread ends at its next piece.
    fn drop(&mut self) {
        let spools: Vec<Arc<SpoolStore>> = lock(&self.kept)
            .blocks
            .iter_mut()
            .filter_map(|b| b.take().map(|u| u.spool))
            .collect();
        for spool in spools {
            spool.stop();
        }
    }
}

impl PictureArchive for SevenZip {
    fn files(&self) -> &[ArchivedFile] {
        &self.files
    }

    fn head(&self, i: usize, n: u64) -> Result<Vec<u8>, ComicError> {
        let place = self.readable(i).map_err(|_| ComicError::Damaged)?;
        let bytes = if self.blocks[place.block].solid {
            self.spooled(i, n)?
        } else {
            self.decoded(i, n)?
        };
        Ok(bytes.to_vec())
    }

    fn read(&self, i: usize, most: u64) -> Result<Arc<[u8]>, ComicError> {
        let place = self.readable(i).map_err(|_| ComicError::Damaged)?;
        if place.size > most {
            return Err(ComicError::TooLarge);
        }
        if self.blocks[place.block].solid {
            self.spooled(i, place.size)
        } else {
            self.decoded(i, place.size)
        }
    }

    fn ready(&self, i: usize) -> Ready {
        match self.readable(i) {
            Err(why) => Ready::Never(why),
            Ok(place) if self.blocks[place.block].solid => self.came(i),
            Ok(_) => Ready::Now,
        }
    }

    /// A file of a solid block lying within its first [`BLOCK_AHEAD`] bytes
    /// (a `ComicInfo.xml` stored first) is decoded alone from the block's
    /// start, the block neither started nor kept, so nothing of it is
    /// unpacked ahead until a page is asked for; one further in is read only
    /// when its block's unpacking has come past it.
    fn read_at_open(&self, i: usize, most: u64) -> AtOpen {
        let Ok(place) = self.readable(i) else {
            return AtOpen::Never;
        };
        if place.size > most {
            return AtOpen::Never;
        }
        let solid = self.blocks[place.block].solid;
        if solid && place.end() > BLOCK_AHEAD {
            return match self.arrived(i) {
                Ready::Now => self
                    .spooled(i, place.size)
                    .map_or(AtOpen::Never, AtOpen::Read),
                Ready::Unpacking => AtOpen::Later,
                Ready::Never(_) => AtOpen::Never,
            };
        }
        self.decoded(i, place.size)
            .map_or(AtOpen::Never, AtOpen::Read)
    }

    /// A file of a solid block whose first bytes lie within the block's first
    /// [`BLOCK_AHEAD`] bytes (the first page, mostly) has them decoded alone
    /// from the block's start, the block neither started nor kept; a file of
    /// a block of one has them decoded so each time.
    fn head_at_open(&self, i: usize, n: u64) -> Option<Vec<u8>> {
        let place = self.readable(i).ok()?;
        if self.blocks[place.block].solid
            && place.at.saturating_add(n) > BLOCK_AHEAD
        {
            return None;
        }
        self.decoded(i, n).ok().map(|bytes| bytes.to_vec())
    }

    fn unpacks(&self) -> bool {
        self.blocks.iter().any(|block| block.solid)
    }

    /// A file of a solid block has come when its block is kept and unpacked
    /// past it: its block is neither started nor asked for further.
    fn arrived(&self, i: usize) -> Ready {
        match self.readable(i) {
            Err(why) => Ready::Never(why),
            Ok(place) if self.blocks[place.block].solid => {
                match self.kept(place.block) {
                    Some(spool) => got(&spool, place),
                    None => Ready::Unpacking,
                }
            }
            Ok(_) => Ready::Now,
        }
    }
}

/// Whether the file at `place` has come in `spool`: all of it taken in;
/// never, when the unpacking ended short of it (the block came out shorter
/// than it says, or broke).
fn got(spool: &SpoolStore, place: Place) -> Ready {
    let _ = spool.refresh();
    if spool.len() >= place.end() {
        Ready::Now
    } else if spool.is_complete() {
        Ready::Never("the file is damaged")
    } else {
        Ready::Unpacking
    }
}

/// The files of `archive` that hold bytes, in the order its blocks hold them,
/// each with its place in its block; and what each block is.
fn listed(archive: &Archive) -> Result<Listed, ComicError> {
    let (mut files, mut places, mut blocks) =
        (Vec::new(), Vec::new(), Vec::new());
    let password = Password::empty();
    for (b, block) in archive.blocks.iter().enumerate() {
        let first = *archive
            .stream_map
            .block_first_file_index
            .get(b)
            .ok_or(ComicError::Damaged)?;
        let count =
            BlockDecoder::new(1, b, archive, &password, &mut io::empty())
                .entry_count();
        let end = first.checked_add(count).ok_or(ComicError::Damaged)?;
        let held =
            archive.files.get(first..end).ok_or(ComicError::Damaged)?;
        let mut at = 0u64;
        let before = files.len();
        // As the crate hands a block's files out: those holding bytes, one
        // after another.
        for file in held.iter().filter(|f| f.has_stream && f.size > 0) {
            files.push(ArchivedFile {
                name: file.name.as_str().into(),
                size: file.size,
            });
            places.push(Place {
                block: b,
                at,
                size: file.size,
            });
            at = at.saturating_add(file.size);
        }
        blocks.push(Block {
            solid: files.len() - before > 1,
            unreadable: (!block
                .coders
                .iter()
                .all(|c| known(c.encoder_method_id())))
            .then_some(UNREADABLE),
        });
    }
    Ok(Listed {
        files,
        places,
        blocks,
    })
}

/// A 7z archive's files holding bytes, where each lies, and what each block
/// is.
struct Listed {
    files: Vec<ArchivedFile>,
    places: Vec<Place>,
    blocks: Vec<Block>,
}

/// Whether every block of `archive` unpacks to what its packed bytes can
/// hold: exactly their length when they are stored, at most [`MAX_RATIO`]
/// times it otherwise (as a zip's entries), so a few bytes never say they
/// unpack to gigabytes.
///
/// # Errors
/// [`ComicError::Damaged`] for a block past that.
fn packed_within_bounds(archive: &Archive) -> Result<(), ComicError> {
    let firsts = archive.stream_map.block_first_pack_stream_index();
    let sizes = archive.pack_sizes();
    for (b, block) in archive.blocks.iter().enumerate() {
        let start = firsts.get(b).copied().unwrap_or(sizes.len());
        let end = firsts.get(b + 1).copied().unwrap_or(sizes.len());
        let packed: u64 =
            sizes.get(start..end).unwrap_or_default().iter().sum();
        let unpacks = block.get_unpack_size();
        let stored = block.coders.iter().all(|c| {
            c.encoder_method_id() == sevenz_rust2::EncoderMethod::ID_COPY
        });
        if (stored && unpacks != packed)
            || unpacks > packed.saturating_mul(MAX_RATIO)
        {
            return Err(ComicError::Damaged);
        }
    }
    Ok(())
}

/// Whether few reads blocks coded by method `id`: copy, LZMA, LZMA2,
/// Deflate, BZip2, BCJ (each of its processors), BCJ2 and delta.
fn known(id: &[u8]) -> bool {
    use sevenz_rust2::EncoderMethod as M;
    [
        M::ID_COPY,
        M::ID_LZMA,
        M::ID_LZMA2,
        M::ID_DEFLATE,
        M::ID_BZIP2,
        M::ID_BCJ_X86,
        M::ID_BCJ_PPC,
        M::ID_BCJ_IA64,
        M::ID_BCJ_ARM,
        M::ID_BCJ_ARM64,
        M::ID_BCJ_ARM_THUMB,
        M::ID_BCJ_SPARC,
        M::ID_BCJ_RISCV,
        M::ID_BCJ2,
        M::ID_DELTA,
    ]
    .contains(&id)
}

/// Unpacks solid block `block` of `archive` (in `store`) with one thread,
/// handing its files' bytes on in pieces through `pieces`, no more than
/// [`MAX_SOLID`] of them; a block that can't be unpacked, or a file that
/// comes out shorter than it says or with a CRC that disagrees, ends it with
/// damage. It ends early once nobody takes the pieces.
fn unpack(
    store: Arc<dyn ByteStore>,
    archive: &Archive,
    block: usize,
    pieces: &SyncSender<Piece>,
) {
    let mut sent = 0u64;
    let unpacked = few_doc::catch_panic(|| {
        let mut source = StoreReader::new(store);
        let password = Password::empty();
        let decoder =
            BlockDecoder::new(1, block, archive, &password, &mut source);
        decoder.for_each_entries(&mut |entry, reader| {
            // A file holding no bytes in the block (a folder, an empty file)
            // is handed out with nothing to read.
            let mut left = if entry.has_stream { entry.size } else { 0 };
            while left > 0 {
                let room = MAX_SOLID - sent;
                if room == 0 {
                    return Ok(false);
                }
                let mut piece = vec![0; PIECE.min(left.min(room) as usize)];
                if !read_fully(reader, &mut piece)? {
                    return Err(io::Error::from(
                        io::ErrorKind::UnexpectedEof,
                    )
                    .into());
                }
                (sent, left) =
                    (sent + piece.len() as u64, left - piece.len() as u64);
                if pieces.send(Ok(piece)).is_err() {
                    return Ok(false);
                }
            }
            // Read to its end, so its CRC is checked.
            if reader.read(&mut [0])? != 0 {
                return Err(
                    io::Error::from(io::ErrorKind::InvalidData).into()
                );
            }
            Ok(true)
        })
    });
    if !matches!(unpacked, Ok(Ok(_))) {
        let _ = pieces.send(Err(io::Error::other("the file is damaged")));
    }
}

/// Fills `buf` from `reader`: `false` when it ends first.
fn read_fully(reader: &mut dyn Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut done = 0;
    while done < buf.len() {
        match reader.read(&mut buf[done..]) {
            Ok(0) => return Ok(false),
            Ok(n) => done += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// A piece of a block's bytes, or why its unpacking stopped.
type Piece = io::Result<Vec<u8>>;

/// The pieces an unpacking hands on, read as one stream: a spool's source. It
/// ends where the unpacking ends, and fails where it failed.
struct Pieces {
    taken: Receiver<Piece>,
    piece: Vec<u8>,
    at: usize,
}

impl Pieces {
    fn new(taken: Receiver<Piece>) -> Pieces {
        Pieces {
            taken,
            piece: Vec::new(),
            at: 0,
        }
    }
}

impl Read for Pieces {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at == self.piece.len() {
            match self.taken.recv() {
                Ok(Ok(piece)) => (self.piece, self.at) = (piece, 0),
                Ok(Err(e)) => return Err(e),
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.piece.len() - self.at);
        buf[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
