//! A MOBI's indexes (its contents, and a KF8 text's skeletons and fragments):
//! a header record naming its tags (TAGX), records of entries (each a name
//! and its tags' values, placed by an IDXT), and records of the strings
//! entries name (CNCX).

use std::ops::Range;

use super::pdb::{Pdb, be16, be32};
use crate::epub::BookError;

/// The most records of entries, and of strings, an index may have.
const MAX_RECORDS: usize = 4096;

/// The most tags an index may name, and the most control bytes before an
/// entry's values.
const MAX_TAGS: usize = 64;
const MAX_CONTROL: usize = 8;

/// The most bytes a number of an entry may take.
const MAX_NUMBER: usize = 5;

/// The most entries an index may have.
pub(crate) const MAX_ENTRIES: usize = 1 << 20;

/// The most bytes an index read may hold: its entries, their tags and their
/// values. Past it the index is damaged; the largest a book may need (65,534
/// parts, or contents of 65,536 entries) holds less than 5 MiB.
const MAX_INDEX_BYTES: usize = 8 << 20;

/// An entry of an index: its name, and its tags among the index's.
#[derive(Debug)]
struct Entry<'a> {
    name: &'a [u8],
    tags: Range<u32>,
}

/// A tag of an entry that has values: which tag, and its values among the
/// index's.
#[derive(Debug)]
struct Tag {
    tag: u8,
    values: Range<u32>,
}

/// An index read: its entries in order (only the tags that have values kept),
/// and the records of the strings they name.
#[derive(Debug)]
pub(crate) struct Index<'a> {
    entries: Vec<Entry<'a>>,
    tags: Vec<Tag>,
    values: Vec<u32>,
    strings: Vec<&'a [u8]>,
}

/// What reading an index does past the most entries it may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Past {
    /// The index is damaged (a table of parts, which all count).
    Damaged,
    /// It stops: its first entries are kept (the contents).
    Stop,
}

impl<'a> Index<'a> {
    /// The index whose header is record `first` of `pdb` (the file `held`),
    /// at most `most` entries of it: past them, as `past` says.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for records that aren't an index's, past the
    /// database or past the bounds (4,096 records of entries and of strings,
    /// 64 tags, 8 control bytes, a number of 5 bytes, `most` entries unless
    /// it stops there, all of them holding 8 MiB), or entries that run
    /// outside their record.
    pub(crate) fn read(
        held: &'a [u8],
        pdb: &Pdb,
        first: usize,
        most: usize,
        past: Past,
    ) -> Result<Index<'a>, BookError> {
        let damaged = || BookError::Damaged;
        let record = |i: usize| pdb.record(held, i).ok_or_else(damaged);
        let header = record(first)?;
        if header.get(..4) != Some(b"INDX") {
            return Err(damaged());
        }
        let length = be32(header, 4).ok_or_else(damaged)? as usize;
        let count = be32(header, 0x18).ok_or_else(damaged)? as usize;
        let strings = be32(header, 0x34).ok_or_else(damaged)? as usize;
        if count > MAX_RECORDS || strings > MAX_RECORDS {
            return Err(damaged());
        }
        if first + count + strings >= pdb.len() {
            return Err(damaged());
        }
        if header.get(length..length.saturating_add(4)) != Some(b"TAGX") {
            return Err(damaged());
        }
        let tagx = be32(header, length + 4).ok_or_else(damaged)? as usize;
        let control = be32(header, length + 8).ok_or_else(damaged)? as usize;
        let table = (header.get(length + 12..length.saturating_add(tagx)))
            .ok_or_else(damaged)?;
        if table.len() / 4 > MAX_TAGS || control > MAX_CONTROL {
            return Err(damaged());
        }
        let tags = table.as_chunks::<4>().0;
        let mut index = Index {
            entries: Vec::new(),
            tags: Vec::new(),
            values: Vec::new(),
            strings: Vec::new(),
        };
        let mut present = Vec::with_capacity(tags.len());
        for r in first + 1..=first + count {
            let data = record(r)?;
            if data.get(..4) != Some(b"INDX") {
                return Err(damaged());
            }
            let idxt = be32(data, 0x14).ok_or_else(damaged)? as usize;
            let said = be32(data, 0x18).ok_or_else(damaged)? as usize;
            let left = most - index.entries.len();
            let n = match past {
                Past::Stop => said.min(left),
                Past::Damaged => said,
            };
            if data.get(idxt..idxt.saturating_add(4)) != Some(b"IDXT")
                || n > left
                || index.held() + n * size_of::<Entry<'_>>() > MAX_INDEX_BYTES
            {
                return Err(damaged());
            }
            index.entries.reserve_exact(n);
            let offset = |i: usize| {
                be16(data, idxt + 4 + 2 * i)
                    .map(usize::from)
                    .ok_or_else(damaged)
            };
            for i in 0..n {
                let start = offset(i)?;
                let end = if i + 1 < said { offset(i + 1)? } else { idxt };
                let entry = data.get(start..end).ok_or_else(damaged)?;
                index.read_entry(entry, tags, control, &mut present)?;
                if index.held() > MAX_INDEX_BYTES {
                    return Err(damaged());
                }
            }
        }
        index.strings = (first + count + 1..=first + count + strings)
            .map(record)
            .collect::<Result<_, _>>()?;
        Ok(index)
    }

    /// How many bytes its entries, tags and values hold.
    fn held(&self) -> usize {
        self.entries.len() * size_of::<Entry<'_>>()
            + self.tags.len() * size_of::<Tag>()
            + self.values.len() * size_of::<u32>()
    }

    /// How many entries it has.
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Entry `n`'s name.
    pub(crate) fn name(&self, n: usize) -> &'a [u8] {
        self.entries[n].name
    }

    /// The values entry `n` has for tag `tag`, when it has any.
    pub(crate) fn tag(&self, n: usize, tag: u8) -> Option<&[u32]> {
        let tags = &self.entries[n].tags;
        (self.tags[tags.start as usize..tags.end as usize].iter())
            .find(|t| t.tag == tag)
            .map(|t| {
                &self.values[t.values.start as usize..t.values.end as usize]
            })
    }

    /// The string at `offset` among its records of strings (the record in its
    /// high 16 bits, the byte in its low ones): its bytes, its length before
    /// them.
    pub(crate) fn text(&self, offset: u32) -> Option<&'a [u8]> {
        let record = self.strings.get((offset >> 16) as usize)?;
        let mut at = (offset & 0xFFFF) as usize;
        let len = number(record, &mut at).ok()? as usize;
        record.get(at..at.checked_add(len)?)
    }

    /// An entry's bytes read through the index's `tags` and `control` bytes:
    /// its name (its length first), its control bytes, then its tags' values;
    /// the tags that have values kept. `present` is room the reading of each
    /// entry uses.
    fn read_entry(
        &mut self,
        bytes: &'a [u8],
        tags: &[[u8; 4]],
        control: usize,
        present: &mut Vec<(u8, u8, Option<usize>, Option<usize>)>,
    ) -> Result<(), BookError> {
        let damaged = || BookError::Damaged;
        let len = usize::from(*bytes.first().ok_or_else(damaged)?);
        let name = bytes.get(1..1 + len).ok_or_else(damaged)?;
        let rest = &bytes[1 + len..];
        let controls = rest.get(..control).ok_or_else(damaged)?;
        let mut at = control;
        // Each tag present: how many groups of values it has, or how many
        // bytes they take.
        present.clear();
        let mut c = 0;
        for &[tag, per, mask, end] in tags {
            if end == 1 {
                c += 1;
                continue;
            }
            let Some(&byte) = controls.get(c) else {
                break;
            };
            let value = byte & mask;
            if value == 0 || mask == 0 {
                continue;
            }
            if value == mask && mask.count_ones() > 1 {
                let bytes = number(rest, &mut at)? as usize;
                present.push((tag, per, None, Some(bytes)));
            } else {
                let groups = usize::from(value >> mask.trailing_zeros());
                present.push((tag, per, Some(groups), None));
            }
        }
        let first_tag = self.tags.len() as u32;
        for &(tag, per, groups, bytes) in present.iter() {
            let first = self.values.len() as u32;
            match (groups, bytes) {
                (Some(groups), _) => {
                    for _ in 0..groups * usize::from(per) {
                        self.values.push(number(rest, &mut at)?);
                    }
                }
                (None, Some(bytes)) => {
                    let end = at.checked_add(bytes).ok_or_else(damaged)?;
                    if end > rest.len() {
                        return Err(damaged());
                    }
                    while at < end {
                        self.values.push(number(rest, &mut at)?);
                    }
                }
                (None, None) => {}
            }
            let values = first..self.values.len() as u32;
            if !values.is_empty() {
                self.tags.push(Tag { tag, values });
            }
        }
        self.entries.push(Entry {
            name,
            tags: first_tag..self.tags.len() as u32,
        });
        Ok(())
    }
}

/// The number at `*at` in `bytes`, `*at` moved past it: seven bits a byte,
/// most significant first, the last byte's top bit set; five bytes at most.
fn number(bytes: &[u8], at: &mut usize) -> Result<u32, BookError> {
    let mut n: u64 = 0;
    for _ in 0..MAX_NUMBER {
        let &b = bytes.get(*at).ok_or(BookError::Damaged)?;
        *at += 1;
        n = (n << 7) | u64::from(b & 0x7F);
        if b & 0x80 != 0 {
            return u32::try_from(n).map_err(|_| BookError::Damaged);
        }
    }
    Err(BookError::Damaged)
}
