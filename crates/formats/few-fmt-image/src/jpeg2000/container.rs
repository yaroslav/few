//! A JP2 file's boxes, found as hayro-jpeg2000 finds them: after the
//! signature and file type boxes, the last header box and the last
//! codestream box of the boxes it can read, one after another, to the end of
//! the file or the first box that runs past it.

use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;

use few_doc::ImageError;

/// The most a header box may take and still be read: colour profiles are
/// the largest thing in one, and real ones take far less.
const MAX_HEADER_BYTES: u64 = 16 * 1024 * 1024;

const SIGNATURE: [u8; 4] = *b"jP  ";
const FILE_TYPE: [u8; 4] = *b"ftyp";
const HEADER: [u8; 4] = *b"jp2h";
const CODESTREAM: [u8; 4] = *b"jp2c";
const PALETTE: [u8; 4] = *b"pclr";
const MAPPING: [u8; 4] = *b"cmap";

/// What the decoder reads from a JP2 file.
pub(super) struct Jp2 {
    /// Where the codestream is in the file.
    pub(super) codestream: Range<u64>,
    /// What the header box is made into: its boxes read, and the colour
    /// profile and palette copied as the decoder copies them.
    pub(super) header_bytes: u64,
    /// The components a palette makes, when there is one.
    pub(super) palette_components: u64,
    /// Whether a header box up to the codestream box has a palette box:
    /// then the decoder decodes the picture at its full size, whatever it
    /// is asked for (a palette's indices would blend at a lower resolution).
    pub(super) palette: bool,
}

/// What a header box holds that counts.
struct Header {
    /// What the decoder makes of it.
    bytes: u64,
    /// The components its palette makes.
    palette_components: u64,
    /// Whether it has a palette box.
    palette: bool,
}

/// One box: its type and where its content is, which never ends before it
/// starts.
struct Boxed {
    kind: [u8; 4],
    content: Range<u64>,
}

/// Why no box could be read where one was looked for.
enum Ended {
    /// The file (or the box the box is in) ends there.
    AtEnd,
    /// The box runs past the end of the file (or of the box it is in), or
    /// its header does.
    Cut,
    /// Its length is less than its own header.
    Invalid,
}

/// Reads the box whose header starts at `at`, in a file (or the content of
/// a box) that ends at `end`: the box, header and all, lies between them.
fn next_box(
    file: &mut (impl Read + Seek),
    at: u64,
    end: u64,
) -> Result<Boxed, Ended> {
    let room = end
        .checked_sub(at)
        .filter(|&room| room > 0)
        .ok_or(Ended::AtEnd)?;
    // The header must lie within: what follows `end` belongs to something
    // else.
    if room < 8 {
        return Err(Ended::Cut);
    }
    let mut header = [0; 8];
    read_at(file, at, &mut header)?;
    let kind = header[4..8].try_into().expect("four bytes");
    let (header_len, box_len) =
        match u32::from_be_bytes(header[..4].try_into().expect("four")) {
            // To the end.
            0 => (8, room),
            // A 64-bit length follows.
            1 => {
                if room < 16 {
                    return Err(Ended::Cut);
                }
                let mut long = [0; 8];
                read_at(file, at + 8, &mut long)?;
                (16, u64::from_be_bytes(long))
            }
            short => (8, u64::from(short)),
        };
    if box_len < header_len {
        return Err(Ended::Invalid);
    }
    if box_len > room {
        return Err(Ended::Cut);
    }
    // Both within `at..end`, by the checks above.
    Ok(Boxed {
        kind,
        content: at + header_len..at + box_len,
    })
}

fn read_at(
    file: &mut (impl Read + Seek),
    at: u64,
    buf: &mut [u8],
) -> Result<(), Ended> {
    file.seek(SeekFrom::Start(at)).map_err(|_| Ended::Cut)?;
    file.read_exact(buf).map_err(|_| Ended::Cut)
}

/// Finds the header and the codestream of the JP2 file `file`, `len` bytes
/// long, reading at most `max_boxes` boxes after the file type box.
///
/// # Errors
/// When the file has no header and codestream boxes the decoder can read,
/// or its header box is too large to read.
pub(super) fn read(
    file: &mut (impl Read + Seek),
    len: u64,
    max_boxes: usize,
) -> Result<Jp2, ImageError> {
    let cut = || ImageError("the file is cut short".to_owned());
    let first = |file: &mut _, at, kind| match next_box(file, at, len) {
        Ok(found) if found.kind == kind => Ok(found),
        Ok(_) | Err(Ended::Invalid) => Err(super::undecodable()),
        Err(Ended::AtEnd | Ended::Cut) => Err(cut()),
    };
    let signature = first(file, 0, SIGNATURE)?;
    let file_type = first(file, signature.content.end, FILE_TYPE)?;
    let mut header = None;
    let mut codestream = None;
    let mut palette = false;
    let mut at = file_type.content.end;
    let mut ended_cut = false;
    for _ in 0..max_boxes {
        match next_box(file, at, len) {
            Ok(found) => {
                match found.kind {
                    HEADER => {
                        let read = header_boxes(file, found.content.clone());
                        // The decoder decodes whole once it has seen a
                        // palette box, for the codestream boxes after it.
                        palette |= read.palette;
                        header = Some((found.content.clone(), read));
                    }
                    CODESTREAM => {
                        codestream = Some((found.content.clone(), palette))
                    }
                    _ => {}
                }
                at = found.content.end;
            }
            Err(Ended::Cut) => {
                ended_cut = true;
                break;
            }
            Err(Ended::AtEnd | Ended::Invalid) => break,
        }
    }
    let (Some((header, read)), Some((codestream, palette))) =
        (header, codestream)
    else {
        return Err(if ended_cut {
            cut()
        } else {
            ImageError("the file has no picture few can read".to_owned())
        });
    };
    if header.end.saturating_sub(header.start) > MAX_HEADER_BYTES {
        return Err(ImageError(
            "the file's description of its picture is too large".to_owned(),
        ));
    }
    Ok(Jp2 {
        codestream,
        header_bytes: read.bytes,
        palette_components: read.palette_components,
        palette,
    })
}

/// What the decoder makes of the header box whose content is `content` in
/// `file`, and the components its palette makes: each palette entry
/// becomes a row of 64-bit numbers, and the box (its colour profile with
/// it) is copied into each stage of the decode.
fn header_boxes(
    file: &mut (impl Read + Seek),
    content: Range<u64>,
) -> Header {
    let mut at = content.start;
    let mut rows = 0;
    let mut columns = 0;
    let mut mapped = None;
    let mut palette = false;
    while let Ok(found) = next_box(file, at, content.end) {
        let len = found.content.end.saturating_sub(found.content.start);
        match found.kind {
            PALETTE => {
                palette = true;
                let mut start = [0; 3];
                if len >= 3
                    && read_at(file, found.content.start, &mut start).is_ok()
                {
                    rows =
                        u64::from(u16::from_be_bytes([start[0], start[1]]));
                    columns = u64::from(start[2]);
                }
            }
            MAPPING => mapped = Some(len / 4),
            _ => {}
        }
        at = found.content.end;
    }
    let palette_components = if columns == 0 {
        0
    } else {
        mapped.unwrap_or(columns)
    };
    // A row: its vector and its numbers, with room for the allocator's own.
    let rows_bytes = rows * (40 + 8 * columns);
    Header {
        bytes: content
            .end
            .saturating_sub(content.start)
            .saturating_mul(4)
            .saturating_add(2 * rows_bytes),
        palette_components,
        palette,
    }
}
