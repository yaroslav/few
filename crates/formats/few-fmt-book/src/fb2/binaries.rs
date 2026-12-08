//! A book's binaries: its pictures, held in it as base64. A part names a
//! picture by what fetches it: its bytes are decoded from the book's text
//! each time they are fetched (a start of them to tell what it is, all of
//! them to draw it), never past [`MAX_BINARY_BYTES`], and let go of after, so
//! a part holds none of them.

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use base64::Engine;
use base64::engine::general_purpose::GeneralPurpose;
use base64::engine::{DecodePaddingMode, GeneralPurposeConfig};
use few_fmt_image::Fetch;

use super::Held;
use super::outline::Binary;
use super::rendered::Opened;

/// The most bytes a picture of a book may decode to: past them, it is too
/// large to show.
pub const MAX_BINARY_BYTES: u64 = 64 << 20;

/// Why a picture a book names can't be shown.
pub(crate) const NO_SUCH_PICTURE: &str = "no such picture in the book";
pub(crate) const DAMAGED_PICTURE: &str = "the picture is damaged";
pub(crate) const TOO_LARGE: &str = "too large to show";

/// How many characters of base64 are decoded at a time: four to every three
/// bytes.
const PIECE: usize = 64 << 10;

/// Base64 as books write it: padded or not, its last bits taken as they come.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// A book's binaries, by id.
pub(crate) struct Binaries {
    /// Each binary's base64, where it is in the book's text.
    data: Vec<Range<usize>>,
    /// Each id's binary: the first of an id.
    by_id: HashMap<Box<str>, u32>,
    /// What each binary decodes to, once counted (counted only, never
    /// decoded): how many bytes, or why it can't be shown.
    lens: Box<[OnceLock<Result<u64, &'static str>>]>,
}

impl Binaries {
    /// The binaries an outline found.
    pub(crate) fn new(binaries: &[Binary]) -> Binaries {
        let mut by_id = HashMap::with_capacity(binaries.len());
        for (i, binary) in binaries.iter().enumerate() {
            by_id.entry(binary.id.clone()).or_insert(i as u32);
        }
        Binaries {
            data: binaries.iter().map(|b| b.data.clone()).collect(),
            by_id,
            lens: binaries.iter().map(|_| OnceLock::new()).collect(),
        }
    }

    /// Whether the book holds none.
    pub(crate) fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The binary `href` names (`#id`), or why none.
    pub(crate) fn index(&self, href: &str) -> Result<u32, &'static str> {
        let id = href.trim().strip_prefix('#').ok_or(NO_SUCH_PICTURE)?;
        self.by_id.get(id).copied().ok_or(NO_SUCH_PICTURE)
    }

    /// The picture `href` names (`#id`), from the book's text in `held` (from
    /// `start`): told what it is from its first bytes, decoded from the text
    /// each time it is drawn. Why it can't be shown, otherwise: too large to
    /// show past [`MAX_BINARY_BYTES`], told before anything of it is decoded.
    pub(crate) fn picture(
        &self,
        held: &Arc<Held>,
        start: usize,
        href: &str,
    ) -> Opened {
        let i = self.index(href)?;
        let (fetch, len) = self.fetched(held, start, i)?;
        let name = href.trim().trim_start_matches('#');
        few_fmt_image::picture_fetched(fetch, len, Path::new(name))
            .map_err(|e| e.0)
    }

    /// What fetches binary `i`'s bytes, decoding them from the book's text in
    /// `held` (from `start`) each time, and how many there are; why not,
    /// otherwise.
    fn fetched(
        &self,
        held: &Arc<Held>,
        start: usize,
        i: u32,
    ) -> Result<(Fetch, u64), String> {
        let range = self.data.get(i as usize).ok_or(NO_SUCH_PICTURE)?;
        let range = start + range.start..start + range.end;
        let base64 =
            held.bytes().get(range.clone()).ok_or(DAMAGED_PICTURE)?;
        let len = *self.lens[i as usize]
            .get_or_init(|| decoded_len(base64, MAX_BINARY_BYTES));
        let len = len?;
        let held = Arc::clone(held);
        let fetch: Fetch = Arc::new(move |first: Option<u64>| {
            let base64 = held.bytes().get(range.clone()).unwrap_or_default();
            let bytes =
                decode(base64, len, first).map_err(io::Error::other)?;
            Ok(bytes.into())
        });
        Ok((fetch, len))
    }
}

/// How many bytes `base64` (white space anywhere in it) decodes to, counted
/// without decoding: too large to show past `limit`, told no further into it
/// than that.
fn decoded_len(base64: &[u8], limit: u64) -> Result<u64, &'static str> {
    let most = limit / 3 * 4 + 4;
    let mut chars = 0u64;
    for &b in base64 {
        chars += u64::from(!b.is_ascii_whitespace() && b != b'=');
        if chars > most {
            return Err(TOO_LARGE);
        }
    }
    let len = chars * 3 / 4;
    if len > limit {
        return Err(TOO_LARGE);
    }
    Ok(len)
}

/// `base64` (white space anywhere in it), which decodes to `len` bytes,
/// decoded: its first `first` bytes (all of them for `None`), a piece at a
/// time into the bytes it makes, no copy of it held, no further into it than
/// the groups of four those bytes take.
fn decode(
    base64: &[u8],
    len: u64,
    first: Option<u64>,
) -> Result<Vec<u8>, &'static str> {
    let want = first.map_or(len, |n| n.min(len));
    // The characters of the groups of four that make those bytes.
    let take = want.div_ceil(3).saturating_mul(4);
    let mut out = vec![0; (want.div_ceil(3) * 3 + 3) as usize];
    let mut written = 0;
    let mut taken = 0u64;
    let mut piece = Vec::with_capacity(PIECE.min(take as usize));
    for &b in base64 {
        if taken == take {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        piece.push(b);
        taken += 1;
        if piece.len() == PIECE {
            written += BASE64
                .decode_slice(&piece, &mut out[written..])
                .map_err(|_| DAMAGED_PICTURE)?;
            piece.clear();
        }
    }
    if !piece.is_empty() {
        written += BASE64
            .decode_slice(&piece, &mut out[written..])
            .map_err(|_| DAMAGED_PICTURE)?;
    }
    out.truncate(written.min(want as usize));
    Ok(out)
}
