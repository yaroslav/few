//! How long a stream decodes, found before hayro decodes it and without
//! holding it: each filter is run as hayro-syntax 0.8.0 runs it, counting
//! what comes out and stopping at a bound, so a stream that would decode to
//! more than a page may hold is refused first. Every megabyte or so of what
//! comes out, it asks whether the stream is still wanted, and gives up when
//! it isn't.

use std::borrow::Cow;
use std::io::{self, Read};
use std::ops::ControlFlow;

use flate2::read::{DeflateDecoder, ZlibDecoder};
use hayro::hayro_syntax::object::dict::keys::{
    ASCII_HEX_DECODE, ASCII_HEX_DECODE_ABBREVIATION, ASCII85_DECODE,
    ASCII85_DECODE_ABBREVIATION, BITS_PER_COMPONENT, CCITTFAX_DECODE,
    CCITTFAX_DECODE_ABBREVIATION, COLORS, COLUMNS, CRYPT, DCT_DECODE,
    DCT_DECODE_ABBREVIATION, DECODE_PARMS, DP, EARLY_CHANGE, F, FILTER,
    FLATE_DECODE, FLATE_DECODE_ABBREVIATION, JBIG2_DECODE, JPX_DECODE,
    LZW_DECODE, LZW_DECODE_ABBREVIATION, PREDICTOR, RUN_LENGTH_DECODE,
    RUN_LENGTH_DECODE_ABBREVIATION,
};
use hayro::hayro_syntax::object::{Array, Dict, Name, Object, Stream};

/// The most a stream drawn as a page's content (the page's own, a form's, a
/// pattern's, a glyph's) may decode to: hayro holds such a stream whole while
/// it reads it, and keeps a page's own for as long as the file's parse lives.
pub(crate) const STREAM_CAP: u64 = 64 << 20;

/// The most a stage between two filters may decode to: few holds it to run
/// the next.
const BETWEEN_CAP: u64 = 64 << 20;

/// The most bytes deflate makes of a byte: 258 for a length code and a
/// distance code of a bit each.
const INFLATE_RATIO: u64 = 1032;

/// How much a vector grown by doubling may hold for a moment, against what it
/// ends up holding: its old buffer and the one twice as large, while the old
/// is copied over.
pub(crate) const GROWTH: u64 = 3;

/// The size of the pieces counted at a time.
const PIECE: usize = 64 * 1024;

/// How many bytes a stream decodes to between two looks at whether it is
/// still wanted.
const LOOK_EVERY: u64 = 1 << 20;

#[cfg(feature = "test-support")]
thread_local! {
    /// The bytes measuring on this thread decoded once whoever asked for them
    /// no longer wanted them: asked on every piece, whether or not the
    /// measuring looks then.
    static BYTES_UNWANTED: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

/// The bytes measuring on this thread decoded once no longer wanted, since
/// this was last asked.
#[cfg(feature = "test-support")]
pub(crate) fn take_bytes_unwanted() -> u64 {
    BYTES_UNWANTED.take()
}

/// A stream that decodes to more than it may.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TooLarge;

/// What a picture filter decodes from.
pub(crate) struct PictureCoding<'a> {
    pub(crate) filter: Picture,
    pub(crate) params: Dict<'a>,
    /// The bytes it decodes, when few needs them to read the picture's
    /// size.
    pub(crate) input: Option<Cow<'a, [u8]>>,
}

/// The filters that decode a picture, not a stream of bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picture {
    Dct,
    Ccitt,
    Jbig2,
    Jpx,
}

/// What decoding a stream takes.
pub(crate) struct Decoded<'a> {
    /// The bytes it decodes to: before its picture filter, for a picture. An
    /// upper bound when a broken flate stream leaves hayro to its lenient
    /// inflater.
    pub(crate) len: u64,
    /// The most bytes held at once while it decodes.
    pub(crate) peak: u64,
    /// Its picture filter, if it has one.
    pub(crate) picture: Option<PictureCoding<'a>>,
}

/// A filter of a stream's chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Hex,
    A85,
    Lzw,
    Flate,
    RunLength,
    Picture(Picture),
    Crypt,
}

impl Stage {
    fn of(name: &[u8]) -> Option<Stage> {
        Some(match name {
            ASCII_HEX_DECODE | ASCII_HEX_DECODE_ABBREVIATION => Stage::Hex,
            ASCII85_DECODE | ASCII85_DECODE_ABBREVIATION => Stage::A85,
            LZW_DECODE | LZW_DECODE_ABBREVIATION => Stage::Lzw,
            FLATE_DECODE | FLATE_DECODE_ABBREVIATION => Stage::Flate,
            RUN_LENGTH_DECODE | RUN_LENGTH_DECODE_ABBREVIATION => {
                Stage::RunLength
            }
            CCITTFAX_DECODE | CCITTFAX_DECODE_ABBREVIATION => {
                Stage::Picture(Picture::Ccitt)
            }
            JBIG2_DECODE => Stage::Picture(Picture::Jbig2),
            DCT_DECODE | DCT_DECODE_ABBREVIATION => {
                Stage::Picture(Picture::Dct)
            }
            JPX_DECODE => Stage::Picture(Picture::Jpx),
            CRYPT => Stage::Crypt,
            _ => return None,
        })
    }
}

/// A stream's filters with their parameters, read as hayro-syntax reads them:
/// `/F` or `/Filter`, a name or an array, unknown names left out with their
/// parameters.
fn chain<'a>(dict: &Dict<'a>) -> Vec<(Stage, Dict<'a>)> {
    if let Some(name) = dict
        .get::<Name<'_>>(F)
        .or_else(|| dict.get::<Name<'_>>(FILTER))
    {
        let params = dict
            .get::<Dict<'_>>(DP)
            .or_else(|| dict.get::<Dict<'_>>(DECODE_PARMS))
            .unwrap_or_default();
        return Stage::of(&name)
            .map(|stage| (stage, params))
            .into_iter()
            .collect();
    }
    let Some(names) = dict
        .get::<Array<'_>>(F)
        .or_else(|| dict.get::<Array<'_>>(FILTER))
    else {
        return Vec::new();
    };
    let mut params = dict
        .get::<Array<'_>>(DP)
        .or_else(|| dict.get::<Array<'_>>(DECODE_PARMS))
        .map(|a| a.iter::<Object<'_>>());
    let mut stages = Vec::new();
    for name in names.iter::<Name<'_>>() {
        let params = params
            .as_mut()
            .and_then(Iterator::next)
            .and_then(Object::into_dict)
            .unwrap_or_default();
        if let Some(stage) = Stage::of(&name) {
            stages.push((stage, params));
        }
    }
    stages
}

/// What decoding `stream` takes, its filters run as hayro runs them up to a
/// picture filter, if it has one; refused when it decodes to more than `cap`,
/// or a stage between two filters to more than few holds to run the next. A
/// filter hayro fails on ends the stream there: what came before counts,
/// nothing after. Refused too, part way, once `unwanted` says the stream is
/// no longer wanted.
pub(crate) fn decoded<'a>(
    stream: &Stream<'a>,
    cap: u64,
    unwanted: &dyn Fn() -> bool,
) -> Result<Decoded<'a>, TooLarge> {
    let raw = stream.raw_data();
    let chain = chain(stream.dict());
    // A decrypted stream is a copy; one read in place costs nothing more.
    let mut peak = match raw {
        Cow::Owned(ref bytes) => bytes.len() as u64,
        Cow::Borrowed(_) => 0,
    };
    let mut input = raw;
    for (at, (stage, params)) in chain.iter().enumerate() {
        let held = match input {
            Cow::Owned(ref bytes) => bytes.len() as u64,
            Cow::Borrowed(_) => 0,
        };
        let next = chain.get(at + 1).map(|(stage, _)| *stage);
        match *stage {
            Stage::Picture(filter) => {
                if next.is_some() {
                    // A picture filter's pixels decoded again by another
                    // filter: nothing a real file does, and nothing few can
                    // count.
                    return Err(TooLarge);
                }
                let input = matches!(filter, Picture::Jbig2 | Picture::Jpx)
                    .then_some(input);
                return Ok(Decoded {
                    len: held,
                    peak,
                    picture: Some(PictureCoding {
                        filter,
                        params: params.clone(),
                        input,
                    }),
                });
            }
            // hayro decodes no stream through a crypt filter.
            Stage::Crypt => {
                return Ok(Decoded {
                    len: 0,
                    peak,
                    picture: None,
                });
            }
            _ => {}
        }
        // The bytes are needed past this stage when another filter decodes
        // them, unless that is a picture filter whose size its dictionary
        // tells.
        let needed = matches!(
            next,
            Some(
                Stage::Hex
                    | Stage::A85
                    | Stage::Lzw
                    | Stage::Flate
                    | Stage::RunLength
            ) | Some(Stage::Picture(Picture::Jbig2 | Picture::Jpx))
        );
        if needed {
            if predicts(*stage, params) {
                // Predicted rows decoded by yet another filter: nothing a
                // real file does.
                return Err(TooLarge);
            }
            let mut out = Out::keeping(BETWEEN_CAP, unwanted);
            let made = run(*stage, &input, params, &mut out)?;
            let kept = out.kept.unwrap_or_default();
            let Some(len) = made else {
                // hayro fails here: nothing goes on.
                return Ok(Decoded {
                    len: 0,
                    peak: peak.max(held + kept.len() as u64 * GROWTH),
                    picture: None,
                });
            };
            peak = peak.max(held + len * GROWTH);
            input = Cow::Owned(kept);
        } else {
            let made = run(
                *stage,
                &input,
                params,
                &mut Out::counting(cap, unwanted),
            )?;
            let len = made.unwrap_or(0);
            peak = peak.max(
                held + len * GROWTH + predictor_bytes(*stage, params, len)?,
            );
            return Ok(Decoded {
                len,
                peak,
                picture: None,
            });
        }
    }
    let len = input.len() as u64;
    Ok(Decoded {
        len,
        peak: peak.max(len),
        picture: None,
    })
}

/// Whether hayro runs a predictor over what `stage` makes.
fn predicts(stage: Stage, params: &Dict<'_>) -> bool {
    matches!(stage, Stage::Flate | Stage::Lzw)
        && params.get::<u8>(PREDICTOR).unwrap_or(1) >= 2
}

/// What a predictor after `stage` holds besides its input: a row of zeros and
/// the rows it makes, no more than its input. Refused when its row is longer
/// than a stream may be.
fn predictor_bytes(
    stage: Stage,
    params: &Dict<'_>,
    len: u64,
) -> Result<u64, TooLarge> {
    if !predicts(stage, params) {
        return Ok(0);
    }
    let columns = params.get::<usize>(COLUMNS).unwrap_or(1) as u64;
    let colors = u64::from(params.get::<u8>(COLORS).unwrap_or(1));
    let bits = u64::from(params.get::<u8>(BITS_PER_COMPONENT).unwrap_or(8));
    let row = columns
        .saturating_mul(colors)
        .saturating_mul(bits)
        .div_ceil(8);
    if row > STREAM_CAP {
        return Err(TooLarge);
    }
    Ok(row + len)
}

/// Where a stage's bytes go: counted against a bound, and kept when the next
/// stage needs them.
struct Out<'h> {
    cap: u64,
    made: u64,
    kept: Option<Vec<u8>>,
    /// Whether whoever wants the stream measured no longer does.
    unwanted: &'h dyn Fn() -> bool,
    /// The bytes that came since that was last asked, restarts included.
    since: u64,
}

impl<'h> Out<'h> {
    fn counting(cap: u64, unwanted: &'h dyn Fn() -> bool) -> Out<'h> {
        Out {
            cap,
            made: 0,
            kept: None,
            unwanted,
            since: 0,
        }
    }

    fn keeping(cap: u64, unwanted: &'h dyn Fn() -> bool) -> Out<'h> {
        Out {
            cap,
            made: 0,
            kept: Some(Vec::new()),
            unwanted,
            since: 0,
        }
    }

    /// Takes `bytes`; `Break` once more than the bound have come, or when the
    /// stream, asked every [`LOOK_EVERY`] bytes, is no longer wanted.
    fn take(&mut self, bytes: &[u8]) -> ControlFlow<()> {
        let len = bytes.len() as u64;
        #[cfg(feature = "test-support")]
        if (self.unwanted)() {
            BYTES_UNWANTED.set(BYTES_UNWANTED.get() + len);
        }
        self.made += len;
        if self.made > self.cap {
            return ControlFlow::Break(());
        }
        self.since += len;
        if self.since >= LOOK_EVERY {
            self.since = 0;
            if (self.unwanted)() {
                return ControlFlow::Break(());
            }
        }
        if let Some(kept) = &mut self.kept {
            kept.extend_from_slice(bytes);
        }
        ControlFlow::Continue(())
    }

    /// Forgets what came: a decoder tried again from the start.
    fn restart(&mut self) {
        self.made = 0;
        if let Some(kept) = &mut self.kept {
            kept.clear();
        }
    }
}

/// Runs `stage` over `input` into `out`: how many bytes it makes, or `None`
/// when hayro's decoder fails on it (what it made before is counted all the
/// same). Refused past the bound.
fn run(
    stage: Stage,
    input: &[u8],
    params: &Dict<'_>,
    out: &mut Out,
) -> Result<Option<u64>, TooLarge> {
    let ended = match stage {
        Stage::Hex => hex(input, out),
        Stage::A85 => a85(input, out),
        Stage::RunLength => run_length(input, out),
        Stage::Lzw => lzw(
            input,
            params.get::<u8>(EARLY_CHANGE).is_none_or(|e| e != 0),
            out,
        ),
        Stage::Flate => flate(input, out),
        Stage::Picture(_) | Stage::Crypt => {
            unreachable!("not a stage of bytes")
        }
    };
    match ended {
        Ended::Past => Err(TooLarge),
        Ended::Done => Ok(Some(out.made)),
        Ended::Bounded(bound) => Ok(Some(bound)),
        Ended::Failed => Ok(None),
    }
}

/// How a decoder stopped.
enum Ended {
    /// At the end of its data.
    Done,
    /// Done, making no more than this many bytes (an inflater that goes on
    /// past an error).
    Bounded(u64),
    /// Where hayro's decoder gives up, returning nothing.
    Failed,
    /// Past the bound.
    Past,
}

/// Hands `bytes` to `out`; past the bound, stops the decoder.
macro_rules! take {
    ($out:expr, $bytes:expr) => {
        if $out.take($bytes).is_break() {
            return Ended::Past;
        }
    };
}

/// Whether hayro-syntax counts `byte` as white space.
fn is_white_space(byte: u8) -> bool {
    matches!(byte, 0x00 | 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'A'..=b'F' => Some(c - b'A' + 10),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

/// ASCIIHexDecode as hayro-syntax 0.8.0 runs it: up to `>`, white space left
/// out, a last lone digit followed by a zero, any other byte a failure.
fn hex(input: &[u8], out: &mut Out) -> Ended {
    let end = input.iter().position(|&b| b == b'>').unwrap_or(input.len());
    let mut digits =
        input[..end].iter().copied().filter(|&b| !is_white_space(b));
    loop {
        match (digits.next(), digits.next()) {
            (Some(hi), Some(lo)) => {
                let (Some(hi), Some(lo)) = (hex_digit(hi), hex_digit(lo))
                else {
                    return Ended::Failed;
                };
                take!(out, &[hi << 4 | lo]);
            }
            (Some(hi), None) => {
                let Some(hi) = hex_digit(hi) else {
                    return Ended::Failed;
                };
                take!(out, &[hi << 4]);
                return Ended::Done;
            }
            (None, _) => return Ended::Done,
        }
    }
}

/// ASCII85Decode as hayro-syntax 0.8.0 runs it: white space left out, `z`
/// four zeros, `~` or the end closing the last group, a group of one
/// character or any other byte a failure.
fn a85(input: &[u8], out: &mut Out) -> Ended {
    const POW_85: [u32; 5] = [52_200_625, 614_125, 7225, 85, 1];
    let mut group = [0u8; 5];
    let mut filled = 0;
    // Gives the group's bytes; `None` when it can't be one.
    let flush =
        |group: &[u8; 5], filled: usize| -> Option<([u8; 4], usize)> {
            if filled == 0 {
                return Some(([0; 4], 0));
            }
            if filled == 1 {
                return None;
            }
            let mut digits = [u32::from(b'u' - b'!'); 5];
            for (digit, &c) in digits.iter_mut().zip(&group[..filled]) {
                *digit = u32::from(c - b'!');
            }
            let mut value: u32 = 0;
            for (digit, pow) in digits.iter().zip(POW_85) {
                value = value.checked_add(digit.checked_mul(pow)?)?;
            }
            Some((value.to_be_bytes(), filled - 1))
        };
    for &b in input.iter().filter(|&&b| !is_white_space(b)) {
        match b {
            b'!'..=b'u' => {
                group[filled] = b;
                filled += 1;
                if filled == 5 {
                    let Some((bytes, n)) = flush(&group, filled) else {
                        return Ended::Failed;
                    };
                    take!(out, &bytes[..n]);
                    filled = 0;
                }
            }
            b'z' => {
                let Some((bytes, n)) = flush(&group, filled) else {
                    return Ended::Failed;
                };
                take!(out, &bytes[..n]);
                filled = 0;
                take!(out, &[0; 4]);
            }
            b'~' => {
                let Some((bytes, n)) = flush(&group, filled) else {
                    return Ended::Failed;
                };
                take!(out, &bytes[..n]);
                return Ended::Done;
            }
            _ => return Ended::Failed,
        }
    }
    match flush(&group, filled) {
        Some((bytes, n)) => {
            take!(out, &bytes[..n]);
            Ended::Done
        }
        None => Ended::Failed,
    }
}

/// RunLengthDecode as hayro-syntax 0.8.0 runs it: a literal run cut short
/// ends the data, and so does 128; a repeat with no byte to repeat, or data
/// ending without 128, is a failure.
fn run_length(input: &[u8], out: &mut Out) -> Ended {
    let mut at = 0;
    loop {
        let Some(&length) = input.get(at) else {
            return Ended::Failed;
        };
        at += 1;
        match length {
            128 => return Ended::Done,
            0..=127 => {
                let Some(bytes) = input.get(at..at + usize::from(length) + 1)
                else {
                    return Ended::Done;
                };
                take!(out, bytes);
                at += bytes.len();
            }
            _ => {
                let Some(&byte) = input.get(at) else {
                    return Ended::Failed;
                };
                at += 1;
                take!(out, &[byte; 128][..257 - usize::from(length)]);
            }
        }
    }
}

/// LZWDecode as hayro-syntax 0.8.0 runs it: codes of 9 to 12 bits, read most
/// significant bit first; 256 clears the table, 257 ends; the table grows to
/// 4096 entries, a code longer one early unless `EarlyChange` is 0; a code
/// past the table is a failure, and data ending without 257 ends there.
fn lzw(input: &[u8], early: bool, out: &mut Out) -> Ended {
    const CLEAR: usize = 256;
    const END: usize = 257;
    const MAX_ENTRIES: usize = 4096;
    // Each entry: the entry it extends (none for a single byte), its last
    // byte, its length.
    let mut entries: Vec<(u16, u8, u16)> =
        (0..=255u8).map(|b| (u16::MAX, b, 1)).collect();
    entries.push((u16::MAX, 0, 0));
    entries.push((u16::MAX, 0, 0));
    let mut word = Vec::with_capacity(MAX_ENTRIES);
    let code_bits = |entries: usize| -> u32 {
        match entries + usize::from(early) {
            2048.. => 12,
            1024.. => 11,
            512.. => 10,
            _ => 9,
        }
    };
    // Spells out entry `code` into `word`.
    let spell =
        |entries: &[(u16, u8, u16)], code: usize, word: &mut Vec<u8>| {
            word.clear();
            let mut at = code;
            loop {
                let (before, byte, _) = entries[at];
                word.push(byte);
                if before == u16::MAX {
                    break;
                }
                at = usize::from(before);
            }
            word.reverse();
        };
    let mut bit = 0usize;
    let mut previous: Option<usize> = None;
    loop {
        let width = code_bits(entries.len());
        if bit / 8 >= input.len() {
            return Ended::Done;
        }
        let mut code = 0usize;
        for _ in 0..width {
            let Some(&byte) = input.get(bit / 8) else {
                return Ended::Done;
            };
            code = code << 1 | usize::from(byte >> (7 - bit % 8) & 1);
            bit += 1;
        }
        match code {
            CLEAR => {
                entries.truncate(258);
                previous = None;
            }
            END => return Ended::Done,
            _ if code > entries.len() => return Ended::Failed,
            _ if code < entries.len() => {
                spell(&entries, code, &mut word);
                take!(out, &word);
                if let Some(previous) = previous
                    && entries.len() < MAX_ENTRIES
                {
                    let length = entries[previous].2 + 1;
                    entries.push((previous as u16, word[0], length));
                }
                previous = Some(code);
            }
            _ => {
                // The entry being made: the previous one and its own first
                // byte.
                let Some(before) = previous else {
                    return Ended::Failed;
                };
                if entries.len() >= MAX_ENTRIES {
                    return Ended::Failed;
                }
                spell(&entries, before, &mut word);
                let first = word[0];
                entries.push((before as u16, first, entries[before].2 + 1));
                word.push(first);
                take!(out, &word);
                previous = Some(code);
            }
        }
    }
}

/// FlateDecode as hayro-syntax 0.8.0 runs it: as zlib, then as raw deflate,
/// and when both fail, through a lenient inflater that agrees with them on
/// what they read and goes on past their error. That one's bytes are bounded,
/// not run: what zlib (or, without a zlib header, raw deflate) made before
/// its error, and at most 1032 bytes a byte for the rest; they can't be kept
/// for a next stage, which is refused.
fn flate(input: &[u8], out: &mut Out) -> Ended {
    let mut zlib = ZlibDecoder::new(input);
    let at_zlib = match drain(&mut zlib, out) {
        Some(ended) => return ended,
        None => (zlib.total_in(), zlib.total_out()),
    };
    out.restart();
    let mut deflate = DeflateDecoder::new(input);
    let at_deflate = match drain(&mut deflate, out) {
        Some(ended) => return ended,
        None => (deflate.total_in(), deflate.total_out()),
    };
    if out.kept.is_some() {
        return Ended::Past;
    }
    let has_header = input.len() >= 2 && {
        let (cmf, flg) = (input[0], input[1]);
        cmf & 0x0f == 0x08
            && (u16::from(cmf) << 8 | u16::from(flg)) % 31 == 0
            && flg & 0x20 == 0
    };
    let (read, made) = if has_header { at_zlib } else { at_deflate };
    let rest = (input.len() as u64).saturating_sub(read) + 1;
    let bound = made.saturating_add(rest.saturating_mul(INFLATE_RATIO));
    if bound > out.cap {
        Ended::Past
    } else {
        Ended::Bounded(bound)
    }
}

/// Reads `decoder` to its end into `out`; `None` on a decoding error, what it
/// made before taken all the same.
fn drain(decoder: &mut dyn Read, out: &mut Out) -> Option<Ended> {
    let mut piece = vec![0u8; PIECE];
    loop {
        match decoder.read(&mut piece) {
            Ok(0) => return Some(Ended::Done),
            Ok(n) => {
                if out.take(&piece[..n]).is_break() {
                    return Some(Ended::Past);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use hayro::hayro_syntax::Pdf;
    use hayro::hayro_syntax::object::ObjectIdentifier;
    use proptest::prelude::*;

    use super::*;
    use crate::test_support::{raw_pdf, stream_object};

    /// The length of the stream of dictionary entries `dict` and bytes
    /// `data`, as few reckons it and as hayro decodes it (when it does).
    fn lengths(
        dict: &str,
        data: &[u8],
    ) -> (Result<u64, TooLarge>, Option<u64>) {
        let pdf = raw_pdf(&[
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [] /Count 0 >>".to_vec(),
            stream_object(dict, data),
        ]);
        let pdf = Pdf::new(pdf).unwrap();
        let stream = pdf
            .xref()
            .get::<Stream<'_>>(ObjectIdentifier::new(3, 0))
            .unwrap();
        let ours = decoded(&stream, STREAM_CAP, &|| false)
            .map(|decoded| decoded.len);
        let theirs = stream.decoded().ok().map(|bytes| bytes.len() as u64);
        (ours, theirs)
    }

    /// A filter, and how a writer codes bytes with it.
    #[derive(Clone, Copy, Debug)]
    enum Coding {
        Flate,
        Hex,
        A85,
        RunLength,
        Lzw,
    }

    impl Coding {
        fn name(self) -> &'static str {
            match self {
                Coding::Flate => "/FlateDecode",
                Coding::Hex => "/ASCIIHexDecode",
                Coding::A85 => "/ASCII85Decode",
                Coding::RunLength => "/RunLengthDecode",
                Coding::Lzw => "/LZWDecode",
            }
        }

        /// `bytes` coded as a writer codes them.
        fn code(self, bytes: &[u8]) -> Option<Vec<u8>> {
            Some(match self {
                Coding::Flate => {
                    let mut packed =
                        ZlibEncoder::new(Vec::new(), Compression::default());
                    packed.write_all(bytes).unwrap();
                    packed.finish().unwrap()
                }
                Coding::Hex => {
                    let mut hex: Vec<u8> = bytes
                        .iter()
                        .flat_map(|b| format!("{b:02X}").into_bytes())
                        .collect();
                    hex.push(b'>');
                    hex
                }
                Coding::A85 => {
                    let mut out = Vec::new();
                    for group in bytes.chunks(4) {
                        let mut word = [0u8; 4];
                        word[..group.len()].copy_from_slice(group);
                        let mut value = u32::from_be_bytes(word);
                        if group.len() == 4 && value == 0 {
                            out.push(b'z');
                            continue;
                        }
                        let mut digits = [0u8; 5];
                        for digit in digits.iter_mut().rev() {
                            *digit = (value % 85) as u8 + b'!';
                            value /= 85;
                        }
                        out.extend_from_slice(&digits[..group.len() + 1]);
                    }
                    out.extend_from_slice(b"~>");
                    out
                }
                Coding::RunLength => {
                    let mut out = Vec::new();
                    for run in bytes.chunks(128) {
                        out.push(run.len() as u8 - 1);
                        out.extend_from_slice(run);
                    }
                    out.push(128);
                    out
                }
                Coding::Lzw => lzw_coded(bytes),
            })
        }
    }

    /// `bytes` coded with LZW as PDF writers code it: codes of 9 to 12 bits,
    /// a code longer one code early, the table cleared (256) when full,
    /// ending with 257.
    fn lzw_coded(bytes: &[u8]) -> Vec<u8> {
        let mut table: std::collections::HashMap<Vec<u8>, u16> =
            (0..=255u8).map(|b| (vec![b], u16::from(b))).collect();
        let mut next = 258u16;
        let (mut out, mut bits, mut filled) = (Vec::new(), 0u64, 0u32);
        let mut emit = |code: u16, next: u16| {
            let width = match next {
                2048.. => 12,
                1024.. => 11,
                512.. => 10,
                _ => 9,
            };
            bits = bits << width | u64::from(code);
            filled += width;
            while filled >= 8 {
                out.push((bits >> (filled - 8)) as u8);
                filled -= 8;
            }
        };
        let mut word = Vec::new();
        for &byte in bytes {
            let mut longer = word.clone();
            longer.push(byte);
            if table.contains_key(&longer) {
                word = longer;
            } else {
                emit(table[&word], next);
                table.insert(longer, next);
                next += 1;
                word = vec![byte];
                if next == 4096 {
                    // Full: cleared, as the reader's table holds no more.
                    emit(256, next);
                    table.retain(|word, _| word.len() == 1);
                    next = 258;
                }
            }
        }
        if !word.is_empty() {
            emit(table[&word], next);
            // The reader makes an entry of the last code too.
            next += 1;
        }
        emit(257, next);
        if filled > 0 {
            out.push((bits << (8 - filled)) as u8);
        }
        out
    }

    fn coding() -> impl Strategy<Value = Coding> {
        prop_oneof![
            Just(Coding::Flate),
            Just(Coding::Hex),
            Just(Coding::A85),
            Just(Coding::RunLength),
            Just(Coding::Lzw),
        ]
    }

    fn chain_of(codings: &[Coding]) -> String {
        let names: Vec<&str> = codings.iter().map(|c| c.name()).collect();
        format!("/Filter [{}]", names.join(" "))
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 512,
            ..ProptestConfig::default()
        })]

        #[test]
        fn a_stream_is_never_found_shorter_than_hayro_decodes_it(
            codings in prop::collection::vec(coding(), 1..4),
            data in prop::collection::vec(any::<u8>(), 0..3000),
        ) {
            let (ours, theirs) = lengths(&chain_of(&codings), &data);
            if let (Ok(ours), Some(theirs)) = (ours, theirs) {
                prop_assert!(ours >= theirs, "few {ours}, hayro {theirs}");
            }
        }

        #[test]
        fn a_stream_coded_as_writers_code_it_is_found_as_long_as_it_decodes(
            codings in prop::collection::vec(coding(), 1..4),
            content in prop::collection::vec(any::<u8>(), 0..3000),
        ) {
            // Coded by the last filter first, as the first decodes first.
            let mut data = content.clone();
            for coding in codings.iter().rev() {
                let Some(coded) = coding.code(&data) else {
                    return Ok(());
                };
                data = coded;
            }
            let (ours, theirs) = lengths(&chain_of(&codings), &data);
            prop_assert_eq!(theirs, Some(content.len() as u64));
            prop_assert_eq!(ours, Ok(content.len() as u64));
        }
    }
}
