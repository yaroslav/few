//! HUFF/CDIC: a text packed as Huffman codes, each naming a phrase of a
//! dictionary (the CDIC records), the codes' tables in the HUFF record. A
//! phrase may itself be packed, and unpacks through other phrases; every
//! phrase is unpacked when the book opens, so reading a record afterwards
//! changes nothing and needs no lock.

use super::pdb::{be16, be32};
use crate::epub::BookError;

/// The most bytes every phrase together may unpack to.
pub(crate) const HUFF_EXPANDED: usize = 8 << 20;

/// The most CDIC records a dictionary may have.
const MAX_CDICS: usize = 64;

/// The most phrases a dictionary may have.
const MAX_PHRASES: usize = 1 << 20;

/// How deep a packed phrase may unpack through others.
const DEEPEST: u32 = 32;

/// The most bits of a phrase's number a CDIC record may say.
const MOST_BITS: u32 = 16;

/// A phrase as the dictionary holds it, while the phrases are unpacked.
enum Held<'a> {
    /// Packed, as it is stored.
    Packed(&'a [u8]),
    /// Being unpacked: met again before it is, it names itself.
    Unpacking,
    /// Unpacked: where it is among the phrases' bytes.
    Done(u32, u32),
}

/// A HUFF/CDIC dictionary, every phrase unpacked.
pub(crate) struct Huff {
    /// For each first byte of a code: its length, whether that length is
    /// final, and the greatest code of it.
    first: [(u32, bool, u64); 256],
    /// For each length: the least and the greatest code of it.
    least: [u64; 33],
    greatest: [u64; 33],
    /// Every phrase's bytes, one after another, and where each one's are.
    bytes: Vec<u8>,
    phrases: Vec<(u32, u32)>,
    /// The most bytes a record (and so a phrase) unpacks to.
    most: usize,
}

impl std::fmt::Debug for Huff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Huff")
            .field("phrases", &self.phrases.len())
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

impl Huff {
    /// The dictionary of HUFF record `huff` and CDIC records `cdics`, its
    /// phrases unpacked; a record (or a phrase) may unpack to `most` bytes at
    /// most.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for tables that make no codes, more than 64
    /// CDIC records or 2^20 phrases, a phrase outside its record, one of
    /// nothing, one naming itself, packed more than 32 deep or unpacking past
    /// `most`, or all of them past [`HUFF_EXPANDED`]. No phrase is empty, so
    /// a record's codes, and a packed phrase's, are read no further than the
    /// most bytes they may make: the work is bounded by the text made.
    pub(crate) fn new(
        huff: &[u8],
        cdics: &[&[u8]],
        most: usize,
    ) -> Result<Huff, BookError> {
        let damaged = || BookError::Damaged;
        if huff.get(..4) != Some(b"HUFF") || cdics.len() > MAX_CDICS {
            return Err(damaged());
        }
        let firsts = be32(huff, 8).ok_or_else(damaged)? as usize;
        let lengths = be32(huff, 12).ok_or_else(damaged)? as usize;
        let mut first = [(0, false, 0); 256];
        for (b, entry) in first.iter_mut().enumerate() {
            let v = be32(huff, firsts.saturating_add(4 * b))
                .ok_or_else(damaged)?;
            let len = v & 0x1F;
            let last = v & 0x80 != 0;
            if len == 0 || (len <= 8 && !last) {
                return Err(damaged());
            }
            let greatest = ((u64::from(v >> 8) + 1) << (32 - len)) - 1;
            *entry = (len, last, greatest);
        }
        let mut least = [0; 33];
        let mut greatest = [0; 33];
        for len in 1..=32 {
            let at = lengths.saturating_add(8 * (len - 1));
            let low = u64::from(be32(huff, at).ok_or_else(damaged)?);
            let high = u64::from(
                be32(huff, at.saturating_add(4)).ok_or_else(damaged)?,
            );
            least[len] = low << (32 - len);
            greatest[len] = ((high + 1) << (32 - len)) - 1;
        }
        let mut held: Vec<(Held<'_>, bool)> = Vec::new();
        for cdic in cdics {
            if cdic.get(..4) != Some(b"CDIC") {
                return Err(damaged());
            }
            let total = be32(cdic, 8).ok_or_else(damaged)? as usize;
            let bits = be32(cdic, 12).ok_or_else(damaged)?;
            if bits > MOST_BITS || total > MAX_PHRASES {
                return Err(damaged());
            }
            let count =
                (1usize << bits).min(total.saturating_sub(held.len()));
            for i in 0..count {
                let at =
                    usize::from(be16(cdic, 16 + 2 * i).ok_or_else(damaged)?);
                let said = be16(cdic, 16 + at).ok_or_else(damaged)?;
                let len = usize::from(said & 0x7FFF);
                let phrase =
                    cdic.get(18 + at..18 + at + len).ok_or_else(damaged)?;
                held.push((Held::Packed(phrase), said & 0x8000 != 0));
            }
        }
        let mut dictionary = Huff {
            first,
            least,
            greatest,
            bytes: Vec::new(),
            phrases: Vec::new(),
            most,
        };
        let mut states: Vec<Held<'_>> = Vec::with_capacity(held.len());
        let mut literal = Vec::with_capacity(held.len());
        for (state, plain) in held {
            states.push(state);
            literal.push(plain);
        }
        for i in 0..states.len() {
            dictionary.unpacked(&mut states, &literal, i, 0)?;
        }
        dictionary.phrases = (states.iter())
            .map(|state| match state {
                Held::Done(start, end) => Ok((*start, *end)),
                Held::Packed(_) | Held::Unpacking => Err(damaged()),
            })
            .collect::<Result<_, _>>()?;
        Ok(dictionary)
    }

    /// Phrase `i` unpacked into the phrases' bytes, `depth` phrases down:
    /// where it is there.
    fn unpacked(
        &mut self,
        states: &mut [Held<'_>],
        literal: &[bool],
        i: usize,
        depth: u32,
    ) -> Result<(u32, u32), BookError> {
        let damaged = || BookError::Damaged;
        let packed = match states.get(i).ok_or_else(damaged)? {
            Held::Done(start, end) => return Ok((*start, *end)),
            Held::Unpacking => return Err(damaged()),
            Held::Packed(packed) => *packed,
        };
        if depth > DEEPEST {
            return Err(damaged());
        }
        let text = if literal[i] {
            packed.to_vec()
        } else {
            states[i] = Held::Unpacking;
            let mut text = Vec::new();
            // No phrase is empty, so one naming more phrases than it may hold
            // bytes says too much: its codes are read no further.
            let mut names = Vec::new();
            self.codes(packed, |r| {
                names.push(r);
                if names.len() > self.most {
                    return Err(BookError::Damaged);
                }
                Ok(())
            })?;
            for r in names {
                let (start, end) =
                    self.unpacked(states, literal, r, depth + 1)?;
                text.extend_from_slice(
                    &self.bytes[start as usize..end as usize],
                );
                if text.len() > self.most {
                    return Err(damaged());
                }
            }
            text
        };
        // A phrase of nothing would let codes cost work and make no text.
        if text.is_empty()
            || text.len() > self.most
            || self.bytes.len() + text.len() > HUFF_EXPANDED
        {
            return Err(damaged());
        }
        let start = self.bytes.len() as u32;
        self.bytes.extend_from_slice(&text);
        states[i] = Held::Done(start, self.bytes.len() as u32);
        Ok((start, self.bytes.len() as u32))
    }

    /// The phrases `data`'s codes name, one after another, to `each`.
    fn codes(
        &self,
        data: &[u8],
        mut each: impl FnMut(usize) -> Result<(), BookError>,
    ) -> Result<(), BookError> {
        let window = |at: usize| {
            let mut bytes = [0; 8];
            for (k, byte) in bytes.iter_mut().enumerate() {
                *byte = data.get(at + k).copied().unwrap_or(0);
            }
            u64::from_be_bytes(bytes)
        };
        let mut left = data.len() as i64 * 8;
        let mut at = 0;
        let mut x = window(at);
        // How many bits of the window are left past the code read next.
        let mut n: i32 = 32;
        loop {
            if n <= 0 {
                at += 4;
                x = window(at);
                n += 32;
            }
            let code = (x >> n) & 0xFFFF_FFFF;
            let (mut len, last, mut greatest) =
                self.first[(code >> 24) as usize];
            if !last {
                while len <= 32 && code < self.least[len as usize] {
                    len += 1;
                }
                if len > 32 {
                    return Err(BookError::Damaged);
                }
                greatest = self.greatest[len as usize];
            }
            n -= len as i32;
            left -= i64::from(len);
            if left < 0 {
                return Ok(());
            }
            let r = greatest.checked_sub(code).ok_or(BookError::Damaged)?
                >> (32 - len);
            each(usize::try_from(r).map_err(|_| BookError::Damaged)?)?;
        }
    }

    /// Record `data` unpacked onto `out`.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for a code naming no phrase, or text past the
    /// most a record holds.
    pub(crate) fn unpack(
        &self,
        data: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), BookError> {
        let start = out.len();
        self.codes(data, |r| {
            let &(from, to) =
                self.phrases.get(r).ok_or(BookError::Damaged)?;
            out.extend_from_slice(&self.bytes[from as usize..to as usize]);
            if out.len() - start > self.most {
                return Err(BookError::Damaged);
            }
            Ok(())
        })
    }
}
