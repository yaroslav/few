//! The bytes inside a compressed source, and why reading them stopped.

use std::io::{self, Read};
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use few_doc::catch_panic;

use crate::Compression;
use crate::decoders::Decoder;

/// What a reader shared with whoever shows its bytes knows: the compression
/// it found (set once, by [`crate::Sniffing`] or [`Unpacker::new`]) and the
/// compressed bytes it took so far.
#[derive(Debug, Default)]
pub struct Unpacking {
    kind: OnceLock<Compression>,
    taken: AtomicU64,
}

impl Unpacking {
    /// The compression found, once found.
    #[must_use]
    pub fn kind(&self) -> Option<Compression> {
        self.kind.get().copied()
    }

    /// The compressed bytes taken from the source so far.
    #[must_use]
    pub fn taken(&self) -> u64 {
        self.taken.load(Ordering::Relaxed)
    }
}

/// What the reader of a decoder's source saw: whether the source ended, and
/// its own error, kept apart from the decoder's.
#[derive(Debug)]
pub(crate) struct Watch {
    told: Arc<Unpacking>,
    ended: AtomicBool,
    failed: Mutex<Option<io::Error>>,
}

impl Watch {
    /// Whether a read of the source gave 0: it has no more bytes.
    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }

    /// The source's own error, once.
    fn take_failure(&self) -> Option<io::Error> {
        self.failed.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

/// The source as a decoder reads it: what it takes is counted, its end noted,
/// an interrupted read tried again, and its own error kept apart (the decoder
/// gets a stand-in, which it may wrap or drop).
pub(crate) struct Tracked<R> {
    source: R,
    watch: Arc<Watch>,
}

impl<R: Read> Read for Tracked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.source.read(buf) {
                Ok(n) => {
                    if n == 0 && !buf.is_empty() {
                        self.watch.ended.store(true, Ordering::Relaxed);
                    }
                    self.watch
                        .told
                        .taken
                        .fetch_add(n as u64, Ordering::Relaxed);
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    let mut failed = self
                        .watch
                        .failed
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    failed.get_or_insert(e);
                    return Err(io::Error::other("the source failed"));
                }
            }
        }
    }
}

/// The bytes inside `source`, compressed as `kind`: members and frames one
/// after another; bytes after the last that start no other are passed over.
///
/// Errors are worded for people (`the gzip data is cut short`, `the gzip data
/// is damaged`, `the zstd data needs too much memory`); the source's own
/// errors pass through as they are; a decoder's panic is caught
/// ([`few_doc::catch_panic`]) and said as damage. Nothing is read before
/// the first read (or [`Unpacker::head`]); after an error or the end, every
/// read gives 0.
pub struct Unpacker<R: Read> {
    kind: Compression,
    watch: Arc<Watch>,
    state: State<R>,
}

enum State<R: Read> {
    /// Nothing read yet: the decoder is made at the first read.
    Unread(R),
    Reading(Decoder<R>),
    /// Stopped by an error [`Unpacker::head`] kept, which the next read
    /// gives.
    Stopped(io::Error),
    Over,
}

impl<R: Read> Unpacker<R> {
    /// Unpacks `source` as `kind`, telling `told` the compression and the
    /// bytes taken.
    pub fn new(
        kind: Compression,
        source: R,
        told: Arc<Unpacking>,
    ) -> Unpacker<R> {
        let _ = told.kind.set(kind);
        Unpacker {
            kind,
            watch: Arc::new(Watch {
                told,
                ended: AtomicBool::new(false),
                failed: Mutex::new(None),
            }),
            state: State::Unread(source),
        }
    }

    /// Up to `most` bytes from the start, read on the calling thread; an
    /// error that stops it is kept and given by the next read, so whoever
    /// reads on (the spool) tells it as the end.
    pub fn head(&mut self, most: usize) -> Vec<u8> {
        let mut head = Vec::new();
        if let Err(e) = self.by_ref().take(most as u64).read_to_end(&mut head)
        {
            self.state = State::Stopped(e);
        }
        head
    }

    /// Why reading stopped, worded for people, from what the decoder said.
    fn stopped(&self, decoder_said: &io::Error) -> io::Error {
        if let Some(own) = self.watch.take_failure() {
            return own;
        }
        let name = self.kind.name();
        if decoder_said.kind() == io::ErrorKind::OutOfMemory {
            io::Error::new(
                io::ErrorKind::OutOfMemory,
                format!("the {name} data needs too much memory"),
            )
        } else if decoder_said.kind() == io::ErrorKind::UnexpectedEof
            || self.watch.ended()
        {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("the {name} data is cut short"),
            )
        } else {
            self.damaged()
        }
    }

    fn damaged(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("the {} data is damaged", self.kind.name()),
        )
    }
}

impl<R: Read> Read for Unpacker<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match &mut self.state {
                State::Over => return Ok(0),
                State::Stopped(_) => {
                    let State::Stopped(e) =
                        mem::replace(&mut self.state, State::Over)
                    else {
                        unreachable!("the state was just matched");
                    };
                    return Err(e);
                }
                State::Unread(_) => {
                    let State::Unread(source) =
                        mem::replace(&mut self.state, State::Over)
                    else {
                        unreachable!("the state was just matched");
                    };
                    let source = Tracked {
                        source,
                        watch: Arc::clone(&self.watch),
                    };
                    let (kind, watch) = (self.kind, Arc::clone(&self.watch));
                    match catch_panic(|| Decoder::new(kind, source, watch)) {
                        Ok(Ok(decoder)) => {
                            self.state = State::Reading(decoder)
                        }
                        Ok(Err(e)) => return Err(self.stopped(&e)),
                        Err(_) => return Err(self.damaged()),
                    }
                }
                State::Reading(decoder) => {
                    let read = catch_panic(|| decoder.read(buf));
                    if !matches!(read, Ok(Ok(n)) if n > 0) {
                        self.state = State::Over;
                    }
                    return match read {
                        // A source's error a decoder took for the end is
                        // still the source's.
                        Ok(Ok(0)) => {
                            self.watch.take_failure().map_or(Ok(0), Err)
                        }
                        Ok(Ok(n)) => Ok(n),
                        Ok(Err(e)) => Err(self.stopped(&e)),
                        Err(_) => Err(self.damaged()),
                    };
                }
            }
        }
    }
}
