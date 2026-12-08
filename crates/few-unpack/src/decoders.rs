//! The five decoders, each read member after member or frame after frame.

use std::io::{self, BufRead, Read};
use std::ops::RangeInclusive;
use std::sync::Arc;

use bzip2::bufread::BzDecoder;
use flate2::bufread::GzDecoder;
use lzma_rust2::{LzmaReader, XzReader};
use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

use crate::Compression;
use crate::signature::{NEXT_LOOKED_AT, starts_another};
use crate::unpacker::{Tracked, Watch};

/// How much of the compressed source is read at a time.
const SOURCE_BUFFER: usize = 64 * 1024;

/// The most memory an xz block's or an lzma stream's dictionary may take, in
/// KiB. Real files use 8–64 MiB; a header could otherwise ask for 1.5 GiB.
const DICTIONARY_LIMIT_KIB: u32 = 512 * 1024;

/// The source as the decoders read it.
type Source<R> = Buffered<Tracked<R>>;

/// One decoder over a tracked source.
pub(crate) enum Decoder<R: Read> {
    Gzip(Box<Members<GzDecoder<Source<R>>>>),
    Bzip2(Box<Members<BzDecoder<Source<R>>>>),
    Xz(Box<Members<XzReader<Filled<Source<R>>>>>),
    Lzma(Box<LzmaReader<Source<R>>>),
    Zstd(Box<ZstdFrames<Source<R>>>),
    Lz4(Box<Lz4Frames<R>>),
}

impl<R: Read> Decoder<R> {
    /// The decoder for `kind`. gzip and lzma read their first header here.
    pub(crate) fn new(
        kind: Compression,
        source: Tracked<R>,
        watch: Arc<Watch>,
    ) -> io::Result<Decoder<R>> {
        let source = Buffered::new(source);
        Ok(match kind {
            Compression::Gzip => {
                Decoder::Gzip(Box::new(Members::new(source)))
            }
            Compression::Bzip2 => {
                Decoder::Bzip2(Box::new(Members::new(source)))
            }
            Compression::Xz => Decoder::Xz(Box::new(Members::new(source))),
            Compression::Lzma => {
                Decoder::Lzma(Box::new(LzmaReader::new_mem_limit(
                    source,
                    DICTIONARY_LIMIT_KIB,
                    None,
                )?))
            }
            Compression::Zstd => {
                Decoder::Zstd(Box::new(ZstdFrames::new(source)))
            }
            Compression::Lz4 => {
                Decoder::Lz4(Box::new(Lz4Frames::new(source, watch)))
            }
        })
    }
}

impl<R: Read> Read for Decoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Decoder::Gzip(decoder) => decoder.read(buf),
            Decoder::Bzip2(decoder) => decoder.read(buf),
            Decoder::Xz(decoder) => decoder.read(buf),
            Decoder::Lzma(decoder) => decoder.read(buf),
            Decoder::Zstd(decoder) => decoder.read(buf),
            Decoder::Lz4(decoder) => decoder.read(buf),
        }
    }
}

/// Reads of at most this many bytes are filled whole by [`Filled`].
const FILLED_READ: usize = 16;

/// The source as the xz reader reads it: a read of a few bytes is filled
/// whole unless the source ends first. The xz reader reads a block's padding
/// (one to three bytes) with one read and takes a shorter one for damage,
/// which a pipe or the buffer's edge may give.
pub(crate) struct Filled<S>(S);

impl<S: Read> Read for Filled<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.len() > FILLED_READ {
            return self.0.read(buf);
        }
        let mut filled = 0;
        while filled < buf.len() {
            match self.0.read(&mut buf[filled..])? {
                0 => break,
                n => filled += n,
            }
        }
        Ok(filled)
    }
}

/// The source as the decoders read it: buffered, and able to look a few bytes
/// ahead across the buffer's edge.
pub(crate) struct Buffered<R> {
    inner: R,
    buf: Box<[u8]>,
    /// Where the bytes not taken yet start, and where the bytes read end.
    at: usize,
    filled: usize,
}

impl<R: Read> Buffered<R> {
    fn new(inner: R) -> Buffered<R> {
        Buffered {
            inner,
            buf: vec![0; SOURCE_BUFFER].into_boxed_slice(),
            at: 0,
            filled: 0,
        }
    }
}

impl<R: Read> Read for Buffered<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at == self.filled && out.len() >= self.buf.len() {
            return self.inner.read(out);
        }
        let n = self.fill_buf()?.read(out)?;
        self.consume(n);
        Ok(n)
    }
}

impl<R: Read> BufRead for Buffered<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.at >= self.filled {
            self.filled = self.inner.read(&mut self.buf)?;
            self.at = 0;
        }
        Ok(&self.buf[self.at..self.filled])
    }

    fn consume(&mut self, n: usize) {
        self.at = (self.at + n).min(self.filled);
    }
}

/// A source whose next bytes can be looked at before they are taken.
pub(crate) trait Peek: BufRead {
    /// The next `n` bytes, fewer only where the source ends first; none
    /// taken.
    fn peek(&mut self, n: usize) -> io::Result<&[u8]>;
}

impl<R: Read> Peek for Buffered<R> {
    fn peek(&mut self, n: usize) -> io::Result<&[u8]> {
        if self.filled - self.at < n {
            self.buf.copy_within(self.at..self.filled, 0);
            self.filled -= self.at;
            self.at = 0;
            while self.filled < n {
                match self.inner.read(&mut self.buf[self.filled..])? {
                    0 => break,
                    read => self.filled += read,
                }
            }
        }
        let end = self.filled.min(self.at + n);
        Ok(&self.buf[self.at..end])
    }
}

/// At a member's or frame's end: whether another of `kind`'s starts. Zero
/// bytes after the last are passed over (a tape's or a disk's padding), and
/// so is anything else that starts no other, as `gzip -d` ignores trailing
/// garbage: the bytes inside end there.
fn another_follows(
    source: &mut impl Peek,
    kind: Compression,
) -> io::Result<bool> {
    loop {
        let bytes = source.fill_buf()?;
        if bytes.is_empty() {
            return Ok(false);
        }
        let zeros = bytes.iter().take_while(|&&byte| byte == 0).count();
        let more = zeros < bytes.len();
        source.consume(zeros);
        if more {
            break;
        }
    }
    let next = source.peek(NEXT_LOOKED_AT)?;
    Ok(starts_another(kind, next))
}

/// Passes over `length` bytes, which must all be there.
fn skip(source: &mut impl BufRead, length: u64) -> io::Result<()> {
    let skipped = io::copy(&mut source.take(length), &mut io::sink())?;
    if skipped < length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// A decoder of one member, which gives its source back at the member's end.
pub(crate) trait Member: Read + Sized {
    type Source: Peek;
    /// What its members are compressed as.
    const KIND: Compression;
    fn start(source: Self::Source) -> Self;
    fn into_source(self) -> Self::Source;
}

impl<S: Peek> Member for GzDecoder<S> {
    type Source = S;
    const KIND: Compression = Compression::Gzip;
    fn start(source: S) -> Self {
        GzDecoder::new(source)
    }
    fn into_source(self) -> S {
        self.into_inner()
    }
}

impl<S: Peek> Member for BzDecoder<S> {
    type Source = S;
    const KIND: Compression = Compression::Bzip2;
    fn start(source: S) -> Self {
        BzDecoder::new(source)
    }
    fn into_source(self) -> S {
        self.into_inner()
    }
}

/// One xz stream: what follows it is told here, as for the others.
impl<S: Peek> Member for XzReader<Filled<S>> {
    type Source = S;
    const KIND: Compression = Compression::Xz;
    fn start(source: S) -> Self {
        XzReader::new_mem_limit(Filled(source), false, DICTIONARY_LIMIT_KIB)
    }
    fn into_source(self) -> S {
        self.into_inner().0
    }
}

/// Members one after another (gzip, bzip2, xz streams).
pub(crate) struct Members<M> {
    /// `None` once the last has ended.
    member: Option<M>,
}

impl<M: Member> Members<M> {
    fn new(source: M::Source) -> Members<M> {
        Members {
            member: Some(M::start(source)),
        }
    }
}

impl<M: Member> Read for Members<M> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(member) = &mut self.member else {
                return Ok(0);
            };
            let n = member.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            let Some(member) = self.member.take() else {
                return Ok(0);
            };
            let mut source = member.into_source();
            if another_follows(&mut source, M::KIND)? {
                self.member = Some(M::start(source));
            }
        }
    }
}

/// Where a frame reader is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// At the start of the bytes.
    First,
    /// After a frame.
    Between,
    /// In a frame.
    In,
    /// Past the last frame.
    Over,
}

/// zstd frames one after another, skippable frames passed over. ruzstd's own
/// streaming reader stops after one frame.
pub(crate) struct ZstdFrames<S> {
    source: S,
    decoder: FrameDecoder,
    place: Place,
}

impl<S: Peek> ZstdFrames<S> {
    fn new(source: S) -> ZstdFrames<S> {
        ZstdFrames {
            source,
            decoder: FrameDecoder::new(),
            place: Place::First,
        }
    }

    /// Starts the next frame; false past the last.
    fn start_frame(&mut self) -> io::Result<bool> {
        loop {
            if self.place == Place::Between
                && !another_follows(&mut self.source, Compression::Zstd)?
            {
                return Ok(false);
            }
            match self.decoder.init(&mut self.source) {
                Ok(()) => return Ok(true),
                Err(FrameDecoderError::ReadFrameHeaderError(
                    ReadFrameHeaderError::SkipFrame { length, .. },
                )) => {
                    skip(&mut self.source, u64::from(length))?;
                    self.place = Place::Between;
                }
                Err(FrameDecoderError::WindowSizeTooBig { .. }) => {
                    return Err(io::ErrorKind::OutOfMemory.into());
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
    }

    /// At a frame's end, all of it handed out: its checksum, when it has one.
    fn check(&self) -> io::Result<()> {
        match self.decoder.get_checksum_from_data() {
            Some(said)
                if self.decoder.get_calculated_checksum() != Some(said) =>
            {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the frame's checksum differs",
                ))
            }
            _ => Ok(()),
        }
    }
}

impl<S: Peek> Read for ZstdFrames<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.place {
                Place::Over => return Ok(0),
                Place::First | Place::Between => {
                    if !self.start_frame()? {
                        self.place = Place::Over;
                        return Ok(0);
                    }
                    self.place = Place::In;
                }
                Place::In => {
                    if self.decoder.can_collect() > 0 {
                        return self.decoder.read(buf);
                    }
                    if self.decoder.is_finished() {
                        self.check()?;
                        self.place = Place::Between;
                        continue;
                    }
                    self.decoder
                        .decode_blocks(
                            &mut self.source,
                            BlockDecodingStrategy::UptoBlocks(1),
                        )
                        .map_err(io::Error::other)?;
                }
            }
        }
    }
}

/// lz4 frames one after another, skippable frames passed over. lz4_flex reads
/// a stream that ends at a block's end as a whole frame: the source's end in
/// a frame (other than a legacy one) is told here.
pub(crate) struct Lz4Frames<R: Read> {
    decoder: lz4_flex::frame::FrameDecoder<Source<R>>,
    watch: Arc<Watch>,
    place: Place,
    /// Whether the frame is a legacy one, which ends where the bytes do.
    legacy: bool,
}

/// A skippable frame's magic: its first byte, then the rest.
const SKIPPABLE_FIRST: RangeInclusive<u8> = 0x50..=0x5F;
const SKIPPABLE_REST: [u8; 3] = [0x2A, 0x4D, 0x18];
/// The first byte of an lz4 legacy frame's magic.
const LEGACY_FIRST: u8 = 0x02;

impl<R: Read> Lz4Frames<R> {
    fn new(source: Source<R>, watch: Arc<Watch>) -> Lz4Frames<R> {
        let decoder = lz4_flex::frame::FrameDecoder::new(source);
        Lz4Frames {
            decoder,
            watch,
            place: Place::First,
            legacy: false,
        }
    }
}

impl<R: Read> Read for Lz4Frames<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.place {
                Place::Over => return Ok(0),
                Place::First | Place::Between => {
                    let source = self.decoder.get_mut();
                    if self.place == Place::Between
                        && !another_follows(source, Compression::Lz4)?
                    {
                        self.place = Place::Over;
                        return Ok(0);
                    }
                    let Some(&first) = source.fill_buf()?.first() else {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    };
                    if SKIPPABLE_FIRST.contains(&first) {
                        let mut header = [0; 8];
                        source.read_exact(&mut header)?;
                        if header[1..4] != SKIPPABLE_REST {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "no lz4 frame",
                            ));
                        }
                        let length = u32::from_le_bytes([
                            header[4], header[5], header[6], header[7],
                        ]);
                        skip(source, u64::from(length))?;
                        self.place = Place::Between;
                    } else {
                        self.legacy = first == LEGACY_FIRST;
                        self.place = Place::In;
                    }
                }
                Place::In => {
                    let n = self.decoder.read(buf)?;
                    if n > 0 {
                        return Ok(n);
                    }
                    if !self.watch.ended() {
                        self.place = Place::Between;
                    } else if self.legacy {
                        self.place = Place::Over;
                        return Ok(0);
                    } else {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
            }
        }
    }
}
