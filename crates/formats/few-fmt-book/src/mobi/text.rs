//! A MOBI's text records: each one's trailing entries taken off, then its
//! text unpacked (PalmDOC's LZ77 and HUFF/CDIC through few's own decoders,
//! or as it is). Where each record's text starts in the whole text is counted
//! when the book opens, so a range of the text is read later by unpacking
//! only the records it lies in.

use std::ops::Range;
use std::sync::Arc;

use super::header::{Compression, Header};
use super::huff::Huff;
use super::palmdoc;
use super::pdb::Pdb;
use crate::epub::BookError;

/// The most bytes of text a book may have, decoded.
pub const MAX_TEXT_BYTES: u64 = 128 << 20;

/// How many bytes past its size a record's text may run: a pair of PalmDOC's
/// at its end.
const PAST_SIZE: usize = 8;

/// The text records of one of a file's texts (MOBI 6, or KF8), and how they
/// are packed.
#[derive(Debug)]
pub(crate) struct TextRecords {
    /// The record of its first text, in the file.
    first: usize,
    /// How many records hold it.
    count: usize,
    compression: Compression,
    /// Which entries follow each record's text.
    extra_flags: u16,
    /// The most text a record holds, a PalmDOC pair past its size included
    /// (and never past [`MAX_TEXT_BYTES`]).
    most: usize,
    huff: Option<Arc<Huff>>,
    /// Where each record's text starts in the whole text, its end after the
    /// last: counted by [`counted`](TextRecords::counted) as the book opens.
    starts: Box<[u32]>,
}

impl TextRecords {
    /// The text records of the text whose record 0 is record `section` of
    /// `pdb`, as its `header` says; read from `held`, the file's bytes.
    ///
    /// # Errors
    /// [`BookError::TooLarge`] when its header says more than
    /// [`MAX_TEXT_BYTES`] of text; [`BookError::Damaged`] for records past
    /// the database, a kind of packing few knows nothing of, or a
    /// dictionary it can't read.
    pub(crate) fn new(
        held: &[u8],
        pdb: &Pdb,
        header: &Header,
        section: usize,
    ) -> Result<TextRecords, BookError> {
        let count = usize::from(header.text_records);
        let size = usize::from(header.record_size);
        if u64::from(header.text_length) > MAX_TEXT_BYTES
            || count as u64 * size as u64 > MAX_TEXT_BYTES
        {
            return Err(BookError::TooLarge);
        }
        let first = section + 1;
        if first + count > pdb.len() || (size == 0 && count > 0) {
            return Err(BookError::Damaged);
        }
        let compression = header.compression()?;
        let most = (size + PAST_SIZE).min(MAX_TEXT_BYTES as usize);
        let huff = match compression {
            Compression::Huff => {
                let (at, records) = header.huff.ok_or(BookError::Damaged)?;
                let at = section + at as usize;
                let records = records as usize;
                if records == 0 || records > 65 || at + records > pdb.len() {
                    return Err(BookError::Damaged);
                }
                let record =
                    |i| pdb.record(held, i).ok_or(BookError::Damaged);
                let cdics = (at + 1..at + records)
                    .map(record)
                    .collect::<Result<Vec<_>, _>>()?;
                Some(Arc::new(Huff::new(record(at)?, &cdics, most)?))
            }
            Compression::None | Compression::PalmDoc => None,
        };
        Ok(TextRecords {
            first,
            count,
            compression,
            extra_flags: header.extra_flags,
            most,
            huff,
            starts: Box::default(),
        })
    }

    /// The whole text read from its start, a record at a time.
    pub(crate) fn reading<'a>(
        &'a self,
        held: &'a [u8],
        pdb: &'a Pdb,
    ) -> Reading<'a> {
        Reading {
            records: self,
            held,
            pdb,
            next: 0,
            starts: vec![0],
            window: Vec::new(),
            from: 0,
        }
    }

    /// Where each record's text starts, as a [`Reading`] counted them.
    pub(crate) fn counted(&mut self, starts: Vec<u32>) {
        self.starts = starts.into_boxed_slice();
    }

    /// How long the whole text is, once counted.
    pub(crate) fn len(&self) -> u32 {
        self.starts.last().copied().unwrap_or(0)
    }

    /// Text record `i` unpacked onto `out`.
    fn record(
        &self,
        held: &[u8],
        pdb: &Pdb,
        i: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), BookError> {
        let damaged = || BookError::Damaged;
        let record = pdb.record(held, self.first + i).ok_or_else(damaged)?;
        let data = trimmed(record, self.extra_flags)?;
        match self.compression {
            Compression::None => {
                if data.len() > self.most {
                    return Err(damaged());
                }
                out.extend_from_slice(data);
            }
            Compression::PalmDoc => {
                palmdoc::unpack(data, out, self.most).ok_or_else(damaged)?;
            }
            Compression::Huff => {
                let huff = self.huff.as_ref().ok_or_else(damaged)?;
                huff.unpack(data, out)?;
            }
        }
        Ok(())
    }

    /// The bytes `range` of the whole text onto `out`, unpacking only the
    /// records it lies in.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for a range past the text, or a record that
    /// can't be unpacked (or unpacks to another length than it did when the
    /// book opened).
    pub(crate) fn text(
        &self,
        held: &[u8],
        pdb: &Pdb,
        range: Range<u32>,
        out: &mut Vec<u8>,
    ) -> Result<(), BookError> {
        if range.start > range.end || range.end > self.len() {
            return Err(BookError::Damaged);
        }
        let mut r = self
            .starts
            .partition_point(|&start| start <= range.start)
            .saturating_sub(1);
        let mut scratch = Vec::new();
        while r < self.count && self.starts[r] < range.end {
            scratch.clear();
            self.record(held, pdb, r, &mut scratch)?;
            let (start, end) = (self.starts[r], self.starts[r + 1]);
            if scratch.len() != (end - start) as usize {
                return Err(BookError::Damaged);
            }
            let from = range.start.max(start) - start;
            let to = range.end.min(end) - start;
            out.extend_from_slice(&scratch[from as usize..to as usize]);
            r += 1;
        }
        Ok(())
    }
}

/// `record` without the entries after its text: for each of bits 15 to 1 of
/// `flags` set, an entry whose size its last bytes say (a byte with its top
/// bit set starting the number afresh); then, for bit 0, the rest of a
/// character the record cuts, its size in its last byte's two lowest bits.
fn trimmed(record: &[u8], flags: u16) -> Result<&[u8], BookError> {
    let mut end = record.len();
    for bit in (1..16).rev() {
        if flags & (1 << bit) == 0 {
            continue;
        }
        let mut size = 0usize;
        for &b in &record[end.saturating_sub(4)..end] {
            if b & 0x80 != 0 {
                size = 0;
            }
            size = (size << 7) | usize::from(b & 0x7F);
        }
        end = end.checked_sub(size).ok_or(BookError::Damaged)?;
    }
    if flags & 1 != 0 && end > 0 {
        let size = usize::from(record[end - 1] & 3) + 1;
        end = end.checked_sub(size).ok_or(BookError::Damaged)?;
    }
    Ok(&record[..end])
}

/// A text read from its start, a record at a time: the bytes read and not yet
/// let go of, and where each record read starts.
pub(crate) struct Reading<'a> {
    records: &'a TextRecords,
    held: &'a [u8],
    pdb: &'a Pdb,
    /// The record read next.
    next: usize,
    /// Where each record read starts, and where the last one ends.
    starts: Vec<u32>,
    /// The bytes held, and where in the text they start.
    window: Vec<u8>,
    from: u32,
}

impl Reading<'_> {
    /// How far the text read so far reaches.
    pub(crate) fn end(&self) -> u32 {
        self.from + self.window.len() as u32
    }

    /// Reads one more record: whether there was one.
    ///
    /// # Errors
    /// [`BookError::Damaged`] for a record that can't be unpacked.
    pub(crate) fn more(&mut self) -> Result<bool, BookError> {
        if self.next >= self.records.count {
            return Ok(false);
        }
        let before = self.window.len();
        self.records.record(
            self.held,
            self.pdb,
            self.next,
            &mut self.window,
        )?;
        self.next += 1;
        let read = (self.window.len() - before) as u32;
        let last = *self.starts.last().expect("the first start");
        self.starts.push(last + read);
        Ok(true)
    }

    /// Reads on until the text read holds `range`, letting go of what comes
    /// before it: whether the text reaches its end. It may start no earlier
    /// than what is held.
    ///
    /// # Errors
    /// As [`more`](Reading::more).
    pub(crate) fn reach(
        &mut self,
        range: Range<u32>,
    ) -> Result<bool, BookError> {
        self.forget_before(range.start);
        while self.end() < range.end {
            if !self.more()? {
                return Ok(false);
            }
            self.forget_before(range.start);
        }
        Ok(self.from <= range.start)
    }

    /// The bytes `range` of the text, held now.
    pub(crate) fn bytes(&self, range: Range<u32>) -> &[u8] {
        &self.window[(range.start - self.from) as usize
            ..(range.end - self.from) as usize]
    }

    /// Lets go of the bytes before `at`.
    pub(crate) fn forget_before(&mut self, at: u32) {
        let at = at.clamp(self.from, self.end());
        self.window.drain(..(at - self.from) as usize);
        self.from = at;
    }

    /// Where each record's text starts, the rest of the records read (and let
    /// go of) first.
    ///
    /// # Errors
    /// As [`more`](Reading::more).
    pub(crate) fn finish(mut self) -> Result<Vec<u32>, BookError> {
        loop {
            let end = self.end();
            self.forget_before(end);
            if !self.more()? {
                return Ok(self.starts);
            }
        }
    }
}
