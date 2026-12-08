//! A stream whose first bytes decide whether it is unpacked.

use std::io::{self, Read};
use std::mem;
use std::sync::Arc;

use crate::{Compression, MOST_SNIFFED, Sniff, Unpacker, Unpacking};

/// A stream whose first bytes decide: unpacked when they are compressed, else
/// passed on unchanged. It reads only as many bytes as deciding takes (at
/// most [`MOST_SNIFFED`], for skippable frames), and decides at once when the
/// bytes so far start no signature. Nothing is read before the first read.
pub struct Sniffing<R: Read> {
    told: Arc<Unpacking>,
    state: Sniffed<R>,
    /// Whether more bytes come soon, asked while the first ones may still
    /// start a signature; `None`: they are waited for.
    comes_soon: Option<Box<dyn FnMut() -> bool + Send>>,
}

enum Sniffed<R: Read> {
    Unsure(R),
    Plain(Replay<R>),
    Unpacked(Box<Unpacker<Replay<R>>>),
    /// Only while deciding.
    Deciding,
}

impl<R: Read> Sniffing<R> {
    /// Reads `source`, telling `told` the compression its first bytes say, if
    /// any, and the compressed bytes taken.
    pub fn new(source: R, told: Arc<Unpacking>) -> Sniffing<R> {
        Sniffing {
            told,
            state: Sniffed::Unsure(source),
            comes_soon: None,
        }
    }

    /// While the bytes so far may still start a signature, `comes_soon` says
    /// whether more of them come soon (how soon is its own); when it says
    /// not, they are passed on as they are. A producer that writes a byte and
    /// waits is shown without waiting for it.
    #[must_use]
    pub fn deciding_soon(
        mut self,
        comes_soon: impl FnMut() -> bool + Send + 'static,
    ) -> Sniffing<R> {
        self.comes_soon = Some(Box::new(comes_soon));
        self
    }

    /// Reads the first bytes until they say how the stream is compressed, if
    /// at all, and goes on as they say.
    fn decide(&mut self) {
        if !matches!(self.state, Sniffed::Unsure(_)) {
            return;
        }
        let Sniffed::Unsure(mut source) =
            mem::replace(&mut self.state, Sniffed::Deciding)
        else {
            unreachable!("the state was just matched");
        };
        let mut head = Vec::new();
        let mut failed = None;
        let kind = loop {
            match Compression::sniff(&head, false) {
                Sniff::Is(kind) => break Some(kind),
                Sniff::Not => break None,
                Sniff::NeedMore if head.len() >= MOST_SNIFFED => break None,
                Sniff::NeedMore => {
                    let comes_soon = self.comes_soon.as_mut();
                    if !head.is_empty()
                        && comes_soon.is_some_and(|comes_soon| !comes_soon())
                    {
                        break None;
                    }
                }
            }
            let start = head.len();
            head.resize(MOST_SNIFFED, 0);
            let read = source.read(&mut head[start..]);
            head.truncate(start + read.as_ref().map_or(0, |&n| n));
            match read {
                Ok(0) => break Compression::of(&head),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    failed = Some(e);
                    break Compression::of(&head);
                }
            }
        };
        let replay = Replay {
            head,
            at: 0,
            failed,
            source,
        };
        self.state = match kind {
            Some(kind) => Sniffed::Unpacked(Box::new(Unpacker::new(
                kind,
                replay,
                Arc::clone(&self.told),
            ))),
            None => Sniffed::Plain(replay),
        };
    }
}

impl<R: Read> Read for Sniffing<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.decide();
        match &mut self.state {
            Sniffed::Plain(plain) => plain.read(buf),
            Sniffed::Unpacked(unpacker) => unpacker.read(buf),
            Sniffed::Unsure(_) | Sniffed::Deciding => {
                unreachable!("decided above")
            }
        }
    }
}

/// The bytes read to decide, then an error that stopped that reading, if any,
/// then the rest of the source.
struct Replay<R> {
    head: Vec<u8>,
    at: usize,
    failed: Option<io::Error>,
    source: R,
}

impl<R: Read> Read for Replay<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at < self.head.len() {
            let n = buf.len().min(self.head.len() - self.at);
            buf[..n].copy_from_slice(&self.head[self.at..self.at + n]);
            self.at += n;
            if self.at == self.head.len() {
                self.head = Vec::new();
                self.at = 0;
            }
            return Ok(n);
        }
        if let Some(e) = self.failed.take() {
            return Err(e);
        }
        self.source.read(buf)
    }
}
