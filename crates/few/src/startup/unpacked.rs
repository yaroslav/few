//! Compressed files named on the command line, and compressed standard
//! input read in place: unpacked as they are read, shown as what they hold,
//! as a pipe that brings it would be.
//!
//! Their first bytes are unpacked first, on the opening thread: what they
//! hold decides whether they go to the `LESSOPEN` preprocessor (a tarball
//! does) before any spooler starts, so none is started for nothing, and
//! none is ever stopped on a thread its reports wait for.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use few_format::{PROBE_LEN, stream_head};
use few_stream::{
    ByteStore, FileStore, MemStore, Spool, SpoolStore, io_reason,
};
use few_unpack::{Compression, Unpacker, Unpacking, inner_name};

use super::{GivenFile, Opened, Source};
use crate::app::{GivenTo, LookError, Stamp, not_unpacked_yet};
use crate::origin::{self, Highlighting, STDIN, StdinBytes, open_stdin};
use crate::run::Spooling;

/// How far past what is asked for a compressed file is unpacked: little,
/// so that many files named, or flipped through, are never unpacked far.
pub(super) const UNPACK_AHEAD: u64 = 4 << 20;

/// The first bytes a compressed input holds, unpacked, and what unpacks the
/// rest from there.
pub(super) struct Head<R: Read> {
    unpacker: Unpacker<R>,
    bytes: Vec<u8>,
    told: Arc<Unpacking>,
}

impl<R: Read + Send + 'static> Head<R> {
    /// The first bytes `source`, compressed as `kind`, holds, unpacked here;
    /// an error that stops them is told by the spooler that reads on, as the
    /// end.
    pub(super) fn of(kind: Compression, source: R) -> Head<R> {
        let told = Arc::new(Unpacking::default());
        let mut unpacker = Unpacker::new(kind, source, Arc::clone(&told));
        let bytes = unpacker.head(PROBE_LEN);
        Head {
            unpacker,
            bytes,
            told,
        }
    }

    /// Whether what it holds, called `name` and told apart by `hint`, is
    /// something few shows only as binary (a tarball): plain, with a NUL
    /// byte among its first bytes, as `grep` and `git` tell binary. Such
    /// an input goes to the `LESSOPEN` preprocessor; text never does.
    pub(super) fn holds_binary(
        &self,
        name: &str,
        hint: Option<&Path>,
        highlighting: &Highlighting,
    ) -> bool {
        // A page is text, told by its name or how it starts: never lowered to
        // tell.
        if !self.bytes.contains(&0)
            || origin::detects_a_page(hint, &self.bytes, highlighting)
        {
            return false;
        }
        let store: Arc<dyn ByteStore> =
            Arc::new(MemStore::new(self.bytes.clone()));
        let Ok((doc, stream)) =
            origin::open_head(name, hint, Arc::clone(&store), highlighting)
        else {
            return false;
        };
        let opened = Opened {
            from: Source::Stream {
                name: name.to_owned(),
                stream: Box::new(stream),
                store,
            },
            doc,
            made_from: None,
            run: None,
            given: None,
            article: None,
        };
        opened.is_plain()
    }

    /// What it holds, the rest unpacked by the spooler `spooling` starts,
    /// only so far ahead of what is read; the first bytes taken in (no
    /// document reads the store yet). How it is compressed is told too.
    fn spooled(
        self,
        spooling: &Spooling<'_>,
    ) -> Result<(Arc<SpoolStore>, Arc<Unpacking>), String> {
        let spool = Spool::new().read_ahead(UNPACK_AHEAD).first(self.bytes);
        let spool = spooling(spool, Box::new(self.unpacker))
            .map_err(|e| io_reason(&e))?;
        spool.refresh().map_err(|e| io_reason(&e))?;
        Ok((spool, self.told))
    }
}

/// The first bytes the file at `path`, compressed as `kind`, holds (see
/// [`Head::of`]); or why it can't be opened.
pub(super) fn file_head(
    path: &Path,
    kind: Compression,
) -> Result<Head<File>, String> {
    let file = File::open(path).map_err(|e| io_reason(&e))?;
    Ok(Head::of(kind, file))
}

/// What the compressed file at `path` holds, from `head` (see
/// [`file_head`]): the rest unpacked by the spooler `spooling` starts, only
/// so far ahead of what is read; shown as `highlighting` says, as what
/// those bytes are, told apart by the name they would have unpacked
/// (`notes.md` for `notes.md.gz`). Says why it can't be opened.
pub(super) fn open_unpacked(
    path: &Path,
    head: Head<File>,
    highlighting: &Highlighting,
    spooling: &Spooling<'_>,
) -> Result<Opened, String> {
    let (spool, told) = head.spooled(spooling)?;
    let name = path.display().to_string();
    let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
    let (doc, stream) =
        origin::open_unpacked(&name, &inner_name(path), spool, highlighting)?;
    Ok(Opened {
        from: Source::Stream {
            name,
            stream: Box::new(
                stream.unpacking(told, Some(path.to_path_buf())),
            ),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    })
}

/// Whether what the file at `path`, compressed as `kind`, holds is
/// something few shows only as binary (cat mode: the file then goes to
/// the `LESSOPEN` preprocessor). Says why when it can't be read.
pub(super) fn file_holds_binary(
    path: &Path,
    kind: Compression,
    highlighting: &Highlighting,
) -> Result<bool, String> {
    let name = path.display().to_string();
    let head = file_head(path, kind)?;
    Ok(head.holds_binary(&name, Some(&inner_name(path)), highlighting))
}

/// Standard input read in place, `store`, when its first bytes say it is
/// compressed: the first bytes it holds (see [`Head::of`]). It is read at
/// positions of its own, never moving the offset standard input shares,
/// from which a preprocessor may read it whole.
pub(super) fn stdin_head(store: &Arc<FileStore>) -> Option<Head<Positioned>> {
    let kind = stream_head(&**store)
        .ok()
        .and_then(|head| Compression::of(&head))?;
    let source = Positioned {
        store: Arc::clone(store),
        at: 0,
    };
    Some(Head::of(kind, source))
}

/// When standard input read in place, `file`, is compressed: whether what
/// it holds is something few shows only as binary.
pub(super) fn stdin_holds_binary(
    file: File,
    highlighting: &Highlighting,
) -> Option<bool> {
    let store = Arc::new(FileStore::from_file(file).ok()?);
    Some(stdin_head(&store)?.holds_binary(STDIN, None, highlighting))
}

/// The compressed file at `path` before it is first shown: an empty text
/// in its place, given to few's unpacking when it shows (`stamp` what the
/// file was before anything was read).
pub(super) fn unpacked_later(
    path: PathBuf,
    stamp: Result<Stamp, LookError>,
) -> Opened {
    let (store, doc, stream) = not_unpacked_yet(&path);
    Opened {
        from: Source::Stream {
            name: path.display().to_string(),
            stream: Box::new(stream),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: Some(GivenFile {
            path,
            stamp,
            ran: false,
            if_unreadable: false,
            by: GivenTo::Unpacking,
        }),
        article: None,
    }
}

/// What standard input read in place holds, from `head` (see
/// [`stdin_head`]), as a compressed file's is (see [`open_unpacked`]),
/// with no name to tell it apart by.
pub(super) fn open_unpacked_stdin(
    head: Head<Positioned>,
    highlighting: &Highlighting,
    spooling: &Spooling<'_>,
) -> Result<Opened, String> {
    let (spool, told) = head.spooled(spooling)?;
    let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
    let (doc, stream) =
        open_stdin(StdinBytes::Arriving(spool), highlighting)?;
    Ok(Opened {
        from: Source::Stream {
            name: STDIN.to_owned(),
            stream: Box::new(stream.unpacking(told, None)),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    })
}

/// A file's bytes read from its start at positions of its own.
pub(super) struct Positioned {
    store: Arc<FileStore>,
    at: u64,
}

impl Read for Positioned {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.store.read_direct(self.at, buf)?;
        self.at += n as u64;
        Ok(n)
    }
}
