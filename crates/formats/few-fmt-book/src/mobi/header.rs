//! A MOBI's headers: the PalmDOC header and the MOBI header of a text's
//! record 0, and the EXTH metadata after them.

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};
use few_doc::book::titled;

use super::pdb::{be16, be32};
use crate::epub::BookError;

/// What says there is no such record or field.
const NULL: u32 = u32::MAX;

/// Where the MOBI header starts in record 0, after the PalmDOC header.
const MOBI: usize = 16;

/// The EXTH entries a book's facts and texts come from.
pub(crate) mod exth {
    /// Each author.
    pub(crate) const AUTHOR: u32 = 100;
    /// The publisher.
    pub(crate) const PUBLISHER: u32 = 101;
    /// The record of the KF8 text's record 0, in a file holding both texts.
    pub(crate) const KF8: u32 = 121;
    /// The cover, as KF8 names it (`kindle:embed:XXXX`).
    pub(crate) const KF8_COVER: u32 = 129;
    /// `true` when its pages are laid out fixed.
    pub(crate) const FIXED_LAYOUT: u32 = 122;
    /// The cover: a picture, counted from the first picture's record.
    pub(crate) const COVER: u32 = 201;
    /// The title.
    pub(crate) const TITLE: u32 = 503;
    /// The language.
    pub(crate) const LANGUAGE: u32 = 524;
    /// Which way its pages follow one another: `rtl` when right to left.
    pub(crate) const PAGE_PROGRESSION: u32 = 527;

    /// The entries few reads: the others are not kept.
    pub(crate) const READ: [u32; 9] = [
        AUTHOR,
        PUBLISHER,
        KF8,
        FIXED_LAYOUT,
        KF8_COVER,
        COVER,
        TITLE,
        LANGUAGE,
        PAGE_PROGRESSION,
    ];
}

/// The most bytes of EXTH entries kept, the room each takes counted.
const MOST_EXTH: usize = 64 << 10;

/// The most bytes of a text (an EXTH entry's, a contents entry's) read: more
/// than a title keeps.
const MOST_TEXT: usize = 4 << 10;

/// The start of `text`, in `encoding`, that is read: its first [`MOST_TEXT`]
/// bytes, a UTF-8 character they cut left out.
pub(crate) fn begun<'a>(
    text: &'a [u8],
    encoding: &'static Encoding,
) -> &'a [u8] {
    if text.len() <= MOST_TEXT {
        return text;
    }
    let mut end = MOST_TEXT;
    if encoding == UTF_8 {
        while end > 0 && text[end] & 0xC0 == 0x80 {
            end -= 1;
        }
    }
    &text[..end]
}

/// How a text's records are packed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Compression {
    /// Not at all (1).
    None,
    /// PalmDOC's LZ77 (2).
    PalmDoc,
    /// Huffman codes into a dictionary of phrases (17480, `DH`).
    Huff,
}

/// Where a KF8 text's tables are: records counted from its record 0.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Kf8Fields {
    /// The FDST record (its flows), when it says there is more than one flow.
    pub(crate) fdst: Option<u32>,
    /// The skeleton index: one entry for each part.
    pub(crate) skeleton: Option<u32>,
    /// The fragment index: the pieces each part's skeleton takes in.
    pub(crate) fragment: Option<u32>,
}

/// What record 0 of a text says: how its text is stored and in what, where
/// its other records are, and its EXTH metadata.
#[derive(Debug)]
pub(crate) struct Header {
    /// How its records are packed, as its header writes it.
    compression_code: u16,
    /// How long its text is, decoded.
    pub(crate) text_length: u32,
    /// How many records hold it, from the record after record 0.
    pub(crate) text_records: u16,
    /// The most text a record holds.
    pub(crate) record_size: u16,
    /// 0 when it is not locked; 1 Mobipocket's old scheme, 2 its newer one.
    pub(crate) encryption: u16,
    /// What its text is in: UTF-8 (65001), else windows-1252.
    pub(crate) encoding: &'static Encoding,
    /// The format's version: 8 for KF8.
    pub(crate) version: u32,
    /// The record of its first picture, counted from the file's first record.
    pub(crate) first_image: Option<u32>,
    /// The HUFF record and how many records it and its CDICs are, counted
    /// from record 0.
    pub(crate) huff: Option<(u32, u32)>,
    /// Which entries follow each text record's text.
    pub(crate) extra_flags: u16,
    /// The contents index, counted from record 0.
    pub(crate) ncx: Option<u32>,
    /// Where its KF8 tables are, for a KF8 text.
    pub(crate) kf8: Option<Kf8Fields>,
    /// The book's full name, as the header holds it.
    pub(crate) full_name: Box<[u8]>,
    pub(crate) exth: Exth,
}

impl Header {
    /// What record 0 of a text, `record`, says. Fields past the MOBI header's
    /// own length read as absent; EXTH entries are read up to where the
    /// record ends.
    ///
    /// # Errors
    /// [`BookError::Damaged`] when it holds no MOBI header.
    pub(crate) fn read(record: &[u8]) -> Result<Header, BookError> {
        let damaged = || BookError::Damaged;
        if record.get(MOBI..MOBI + 4) != Some(b"MOBI") {
            return Err(damaged());
        }
        let length = be32(record, MOBI + 4).ok_or_else(damaged)? as usize;
        let end = MOBI.saturating_add(length).min(record.len());
        let field = |at: usize| {
            (at + 4 <= end)
                .then(|| be32(record, at))
                .flatten()
                .filter(|&v| v != NULL)
        };
        let version = field(0x24).unwrap_or(0);
        let encoding = match field(0x1C) {
            Some(65001) => UTF_8,
            _ => WINDOWS_1252,
        };
        let full_name = match (field(0x54), field(0x58)) {
            (Some(at), Some(len)) => (record.get(
                at as usize..(at as usize).saturating_add(len as usize),
            ))
            .unwrap_or_default()
            .into(),
            _ => Box::default(),
        };
        let huff = match (field(0x70), field(0x74)) {
            (Some(first), Some(count)) if first > 0 && count > 0 => {
                Some((first, count))
            }
            _ => None,
        };
        // Records have trailing entries from version 5 of the format on, as
        // readers have always read them.
        let extra_flags =
            if end >= 0xF4 && field(0x68).is_some_and(|least| least >= 5) {
                be16(record, 0xF2).unwrap_or(0)
            } else {
                0
            };
        // KF8's FDST field holds the first and last content records when
        // there is one flow.
        let kf8 = (version >= 8).then(|| Kf8Fields {
            fdst: field(0xC0)
                .filter(|_| field(0xC4).is_some_and(|count| count > 1)),
            skeleton: field(0xFC),
            fragment: field(0xF8),
        });
        let exth = match field(0x80) {
            Some(flags) if flags & 0x40 != 0 => {
                Exth::read(record.get(end..).unwrap_or_default(), encoding)
            }
            _ => Exth::default(),
        };
        Ok(Header {
            compression_code: be16(record, 0).ok_or_else(damaged)?,
            text_length: be32(record, 4).ok_or_else(damaged)?,
            text_records: be16(record, 8).ok_or_else(damaged)?,
            record_size: be16(record, 10).ok_or_else(damaged)?,
            encryption: be16(record, 12).ok_or_else(damaged)?,
            encoding,
            version,
            first_image: field(0x6C),
            huff,
            extra_flags,
            ncx: field(0xF4),
            kf8,
            full_name,
            exth,
        })
    }

    /// How its records are packed.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for a kind few knows nothing of.
    pub(crate) fn compression(&self) -> Result<Compression, BookError> {
        match self.compression_code {
            1 => Ok(Compression::None),
            2 => Ok(Compression::PalmDoc),
            17480 => Ok(Compression::Huff),
            _ => Err(BookError::Damaged),
        }
    }

    /// Whether its pages are laid out fixed.
    pub(crate) fn fixed_layout(&self) -> bool {
        self.exth
            .text(exth::FIXED_LAYOUT, self.encoding)
            .is_some_and(|said| said.eq_ignore_ascii_case("true"))
    }

    /// Whether its pages follow one another right to left.
    pub(crate) fn right_to_left(&self) -> bool {
        self.exth
            .text(exth::PAGE_PROGRESSION, self.encoding)
            .is_some_and(|said| said.eq_ignore_ascii_case("rtl"))
    }
}

/// A text's EXTH entries, as they come: each one's type and bytes.
#[derive(Debug, Default)]
pub(crate) struct Exth(Vec<(u32, Box<[u8]>)>);

impl Exth {
    /// The entries `bytes` start with: an EXTH header, then its entries up to
    /// where `bytes` end (an entry running past them ends the reading, never
    /// the book).
    fn read(bytes: &[u8], encoding: &'static Encoding) -> Exth {
        let mut entries = Vec::new();
        if bytes.get(..4) != Some(b"EXTH") {
            return Exth(entries);
        }
        let count = be32(bytes, 8).unwrap_or(0);
        let mut at = 12;
        let mut kept = 0;
        for _ in 0..count {
            let (Some(kind), Some(len)) =
                (be32(bytes, at), be32(bytes, at + 4))
            else {
                break;
            };
            let len = len as usize;
            let Some(value) = (len >= 8)
                .then(|| bytes.get(at + 8..at.saturating_add(len)))
                .flatten()
            else {
                break;
            };
            at += len;
            // Only the entries read are kept, each at most its first 4 KiB
            // (more than a title keeps), and 64 KiB of them in all.
            if !exth::READ.contains(&kind) {
                continue;
            }
            let value = begun(value, encoding);
            kept += value.len() + size_of::<(u32, Box<[u8]>)>();
            if kept > MOST_EXTH {
                break;
            }
            entries.push((kind, value.into()));
        }
        Exth(entries)
    }

    /// The bytes of the first entry of type `kind`.
    fn bytes(&self, kind: u32) -> Option<&[u8]> {
        (self.0.iter())
            .find(|(k, _)| *k == kind)
            .map(|(_, value)| &**value)
    }

    /// The number the first entry of type `kind` holds (four bytes,
    /// big-endian).
    pub(crate) fn number(&self, kind: u32) -> Option<u32> {
        let bytes = self.bytes(kind)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?))
    }

    /// The text of the first entry of type `kind` in `encoding`, as a title
    /// is read: its white space collapsed, its control characters left out;
    /// none when that leaves nothing.
    pub(crate) fn text(
        &self,
        kind: u32,
        encoding: &'static Encoding,
    ) -> Option<String> {
        let said = titled(
            &encoding.decode_without_bom_handling(self.bytes(kind)?).0,
        );
        (!said.is_empty()).then(|| said.into())
    }

    /// The texts of every entry of type `kind`, read as [`text`](Exth::text)
    /// reads one, those saying nothing left out.
    pub(crate) fn texts(
        &self,
        kind: u32,
        encoding: &'static Encoding,
    ) -> Vec<Box<str>> {
        (self.0.iter())
            .filter(|(k, _)| *k == kind)
            .map(|(_, value)| {
                titled(&encoding.decode_without_bom_handling(value).0)
            })
            .filter(|said| !said.is_empty())
            .collect()
    }
}
