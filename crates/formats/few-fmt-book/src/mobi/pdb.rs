//! The Palm database a MOBI is: its name, and where each of its records is.

use std::ops::Range;

use crate::epub::BookError;

use super::detect::is_mobi;

/// Where the count of records is, and where the list of their places starts.
const COUNT: usize = 76;
const LIST: usize = 78;

/// The records of a Palm database whose type and creator are `BOOKMOBI`:
/// where each starts, the file's end after the last.
#[derive(Debug)]
pub(crate) struct Pdb {
    starts: Box<[u32]>,
}

impl Pdb {
    /// The records of the database `bytes` are.
    ///
    /// # Errors
    /// [`BookError::Damaged`] when it is no `BOOKMOBI` database, holds no
    /// record, or says a record starts past the file or before the one before
    /// it.
    pub(crate) fn open(bytes: &[u8]) -> Result<Pdb, BookError> {
        if !is_mobi(bytes) {
            return Err(BookError::Damaged);
        }
        let count =
            usize::from(be16(bytes, COUNT).ok_or(BookError::Damaged)?);
        let list = bytes
            .get(LIST..LIST + 8 * count)
            .ok_or(BookError::Damaged)?;
        if count == 0 || bytes.len() > u32::MAX as usize {
            return Err(BookError::Damaged);
        }
        let mut starts = Vec::with_capacity(count + 1);
        for entry in list.as_chunks::<8>().0 {
            let start =
                u32::from_be_bytes([entry[0], entry[1], entry[2], entry[3]]);
            if start as usize > bytes.len()
                || starts.last().is_some_and(|&last| start < last)
            {
                return Err(BookError::Damaged);
            }
            starts.push(start);
        }
        starts.push(bytes.len() as u32);
        Ok(Pdb {
            starts: starts.into_boxed_slice(),
        })
    }

    /// How many records it holds.
    pub(crate) fn len(&self) -> usize {
        self.starts.len() - 1
    }

    /// Where record `i` is in the file.
    pub(crate) fn range(&self, i: usize) -> Option<Range<usize>> {
        let start = *self.starts.get(i)? as usize;
        let end = *self.starts.get(i.checked_add(1)?)? as usize;
        Some(start..end)
    }

    /// Record `i` of `bytes`, the database's bytes.
    pub(crate) fn record<'a>(
        &self,
        bytes: &'a [u8],
        i: usize,
    ) -> Option<&'a [u8]> {
        bytes.get(self.range(i)?)
    }
}

/// The database's own name, as it says it: up to its first NUL.
pub(crate) fn name(bytes: &[u8]) -> &[u8] {
    let name = &bytes[..bytes.len().min(32)];
    name.split(|&b| b == 0).next().unwrap_or_default()
}

/// The big-endian 16-bit number at `at` in `bytes`.
pub(crate) fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// The big-endian 32-bit number at `at` in `bytes`.
pub(crate) fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
