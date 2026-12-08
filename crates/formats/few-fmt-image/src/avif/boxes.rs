//! Reading ISO base media boxes: from a file, one top-level box at a time,
//! and from a box's content in memory, field by field and box by box. Every
//! read past the end of what there is fails, never panics.

use std::io::{self, Read, Seek, SeekFrom};

use few_doc::ImageError;

use crate::bytes::ByteReader;

pub(crate) use crate::source::{cut_short, damaged};

/// A read failed: the file ended too soon, or the system says why.
pub(crate) fn io_error(e: io::Error) -> ImageError {
    crate::source::io_failure(&e)
}

/// Where a top-level box lies in its file.
pub(crate) struct Header {
    pub(crate) kind: [u8; 4],
    /// Where its content starts.
    pub(crate) content: u64,
    /// Where it ends, which may be past the end of the file.
    pub(crate) end: u64,
}

/// The header of the box at `at` in `file`, which is `file_len` long.
pub(crate) fn box_header(
    file: &mut ByteReader,
    at: u64,
    file_len: u64,
) -> Result<Header, ImageError> {
    let mut header = [0; 16];
    file.seek(SeekFrom::Start(at)).map_err(io_error)?;
    file.read_exact(&mut header[..8]).map_err(io_error)?;
    let size =
        u32::from_be_bytes(header[..4].try_into().expect("four bytes"));
    let kind = header[4..8].try_into().expect("four bytes");
    let (size, header_len) = match size {
        // To the end of the file.
        0 => (file_len - at, 8),
        // The size follows the type, in 64 bits.
        1 => {
            file.read_exact(&mut header[8..]).map_err(io_error)?;
            let size = u64::from_be_bytes(
                header[8..].try_into().expect("eight bytes"),
            );
            (size, 16)
        }
        n => (u64::from(n), 8),
    };
    if size < header_len {
        return Err(damaged());
    }
    Ok(Header {
        kind,
        content: at + header_len,
        end: at.checked_add(size).ok_or_else(damaged)?,
    })
}

/// The bytes of `file` from `start` to `end`.
pub(crate) fn read_content(
    file: &mut ByteReader,
    start: u64,
    end: u64,
) -> Result<Vec<u8>, ImageError> {
    let mut content = Vec::with_capacity((end - start) as usize);
    file.seek(SeekFrom::Start(start)).map_err(io_error)?;
    file.by_ref()
        .take(end - start)
        .read_to_end(&mut content)
        .map_err(io_error)?;
    if content.len() as u64 != end - start {
        return Err(cut_short());
    }
    Ok(content)
}

/// Reads numbers and names from a box's content, failing past its end.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data }
    }

    /// What is left to read.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.data
    }

    /// The next `n` bytes.
    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], ImageError> {
        if n > self.data.len() {
            return Err(damaged());
        }
        let (taken, rest) = self.data.split_at(n);
        self.data = rest;
        Ok(taken)
    }

    pub(crate) fn array<const N: usize>(
        &mut self,
    ) -> Result<[u8; N], ImageError> {
        Ok(self.bytes(N)?.try_into().expect("N bytes"))
    }

    pub(crate) fn u8(&mut self) -> Result<u8, ImageError> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, ImageError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, ImageError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    /// An unsigned number of `size` bytes: 0, 4 or 8.
    pub(crate) fn number(&mut self, size: u8) -> Result<u64, ImageError> {
        match size {
            0 => Ok(0),
            4 => Ok(u64::from(self.u32()?)),
            8 => Ok(u64::from_be_bytes(self.array()?)),
            _ => Err(damaged()),
        }
    }

    /// A full box's version and flags.
    pub(crate) fn full_box(&mut self) -> Result<(u8, u32), ImageError> {
        let [version, a, b, c] = self.array()?;
        Ok((version, u32::from_be_bytes([0, a, b, c])))
    }

    /// The boxes in what is left.
    pub(crate) fn boxes(self) -> Boxes<'a> {
        Boxes { data: self.data }
    }
}

/// The boxes in a slice, one after another: each its type and content.
pub(crate) struct Boxes<'a> {
    data: &'a [u8],
}

/// A box's type and content.
pub(crate) type Found<'a> = ([u8; 4], &'a [u8]);

impl<'a> Iterator for Boxes<'a> {
    type Item = Result<Found<'a>, ImageError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.data.is_empty() {
            return None;
        }
        let next = split_box(self.data);
        self.data = match &next {
            Ok((_, rest)) => rest,
            Err(_) => &[],
        };
        Some(next.map(|(found, _)| found))
    }
}

/// The first box in `data`, and what follows it.
fn split_box(data: &[u8]) -> Result<(Found<'_>, &[u8]), ImageError> {
    let mut r = Reader::new(data);
    let size = r.u32()?;
    let kind = r.array()?;
    let size = match size {
        // To the end of what holds it.
        0 => data.len() as u64,
        1 => r.number(8)?,
        n => u64::from(n),
    };
    let header = data.len() - r.data.len();
    if size < header as u64 || size > data.len() as u64 {
        return Err(damaged());
    }
    let (whole, rest) = data.split_at(size as usize);
    Ok(((kind, &whole[header..]), rest))
}
