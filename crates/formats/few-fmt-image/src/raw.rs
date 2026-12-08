//! Camera RAW files, shown through the JPEG preview the camera stored in
//! them. Developing the sensor's data is a photo editor's work; the preview
//! is the picture the camera itself showed.
//!
//! DNG, CR2, NEF, ARW, PEF and SRW files are TIFF files, ORF and RW2 TIFF
//! files with magic numbers of their own, and RAF has a header of its own
//! that says where its JPEG is. `ifd` walks a TIFF structure for the JPEGs
//! it points to, `jpeg` reads each one's frame header, and the largest the
//! decoder can draw is shown, decoded from its own bytes alone. A RAW file
//! with no such JPEG (some DNGs keep only a small RGB thumbnail) shows its
//! first page as the TIFF decoder draws it, when it can.

mod ifd;
mod jpeg;

pub use jpeg::{JpegFrame, jpeg_frame};

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use few_doc::{Decoded, Decoding, ImageError, ImageSource, RgbaImage};
use image::codecs::jpeg::JpegDecoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageError as DecodeError};

use crate::bytes::{ByteReader, Bytes};
use crate::raster::{RGBA_BYTES, over_limits};
use crate::source::{self, FileImage, swaps_sides, too_large};
use ifd::Flavour;

/// What a Fuji RAF file starts with.
const RAF_SIGNATURE: &[u8] = b"FUJIFILMCCD-RAW ";

/// Where a RAF's header keeps its JPEG's offset, then its length.
const RAF_JPEG: usize = 84;

/// How much of a file's start tells which RAW file it is: up to the end of
/// a RAF's JPEG length.
const HEAD_BYTES: usize = RAF_JPEG + 8;

/// Offsets below this have two zero bytes, which no text has. The RAW
/// headers whose signatures are letters say where their first part is,
/// and it comes early, so such an offset tells them from text that
/// happens to start with the same letters.
const SMALL_OFFSET: u32 = 0x1_0000;

/// The most bytes a preview may take: several times what any camera
/// writes. A preview is read whole when it is drawn.
const MAX_PREVIEW_BYTES: u64 = 64 * 1024 * 1024;

/// Whether `head` starts with the header of a RAW file that is not a plain
/// TIFF file: Fuji's, or a TIFF structure with Panasonic's or Olympus's
/// magic number.
pub(crate) fn has_own_signature(head: &[u8]) -> bool {
    is_raf(head)
        || ifd::header(head)
            .is_some_and(|(_, flavour, _)| flavour != Flavour::Tiff)
}

/// Whether `head` starts a RAF file: Fuji's signature, and a header long
/// enough to say where its JPEG is, which comes right after it.
fn is_raf(head: &[u8]) -> bool {
    head.starts_with(RAF_SIGNATURE)
        && head
            .get(RAF_JPEG..RAF_JPEG + 4)
            .is_some_and(|at| be32(at) < SMALL_OFFSET)
}

/// The big-endian number in the four bytes `bytes` starts with.
fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// The kinds of RAW file, as people call them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Camera {
    Dng,
    Cr2,
    Nef,
    Arw,
    Orf,
    Rw2,
    Raf,
    Pef,
    Srw,
    /// Another maker's TIFF-based RAW file.
    Other,
}

impl Camera {
    /// The format's name, then the name of its preview.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Camera::Dng => ("DNG", "DNG preview"),
            Camera::Cr2 => ("CR2", "CR2 preview"),
            Camera::Nef => ("NEF", "NEF preview"),
            Camera::Arw => ("ARW", "ARW preview"),
            Camera::Orf => ("ORF", "ORF preview"),
            Camera::Rw2 => ("RW2", "RW2 preview"),
            Camera::Raf => ("RAF", "RAF preview"),
            Camera::Pef => ("PEF", "PEF preview"),
            Camera::Srw => ("SRW", "SRW preview"),
            Camera::Other => ("RAW", "RAW preview"),
        }
    }

    /// The kind a file's name says, among those kept in a TIFF file.
    fn by_name(path: &Path) -> Option<Camera> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "dng" => Camera::Dng,
            "cr2" => Camera::Cr2,
            "nef" => Camera::Nef,
            "arw" => Camera::Arw,
            "orf" => Camera::Orf,
            "rw2" => Camera::Rw2,
            "pef" => Camera::Pef,
            "srw" => Camera::Srw,
            _ => return None,
        })
    }

    /// The compressions only this kind's sensor data is stored with.
    fn raw_compressions(self) -> &'static [u32] {
        match self {
            Camera::Nef => &[34713],
            Camera::Arw => &[32767],
            Camera::Pef => &[65535],
            Camera::Srw => &[32769, 32770, 32772],
            _ => &[],
        }
    }

    /// The kind a maker's cameras write in a TIFF file of their own.
    fn by_maker(make: &[u8]) -> Camera {
        let make = make.to_ascii_uppercase();
        if make.starts_with(b"NIKON") {
            Camera::Nef
        } else if make.starts_with(b"SONY") {
            Camera::Arw
        } else if make.starts_with(b"PENTAX") || make.starts_with(b"RICOH") {
            Camera::Pef
        } else if make.starts_with(b"SAMSUNG") {
            Camera::Srw
        } else {
            Camera::Other
        }
    }
}

/// Bytes of the file: where they start and how many there are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: u64,
    len: u64,
}

/// A file read at offsets, never past its end.
struct Within<'a> {
    file: &'a mut ByteReader,
    len: u64,
}

impl Within<'_> {
    /// `buf` filled from `at`, when all of it is in the file.
    fn read(&mut self, at: u64, buf: &mut [u8]) -> Option<()> {
        let end = at.checked_add(buf.len() as u64)?;
        if end > self.len {
            return None;
        }
        self.file.seek(SeekFrom::Start(at)).ok()?;
        self.file.read_exact(buf).ok()
    }

    /// The `N` bytes at `at`, when they are in the file.
    fn array<const N: usize>(&mut self, at: u64) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        self.read(at, &mut bytes)?;
        Some(bytes)
    }

    /// Whether the `len` bytes from `start` are all in the file.
    fn holds(&self, start: u64, len: u64) -> bool {
        start.checked_add(len).is_some_and(|end| end <= self.len)
    }

    /// The `len` bytes from `start`, as where a preview may be: all of them
    /// in the file, and no more than a preview takes.
    fn preview(&self, start: u64, len: u64) -> Option<Span> {
        (len > 0 && len <= MAX_PREVIEW_BYTES && self.holds(start, len))
            .then_some(Span { start, len })
    }
}

/// A preview the decoder can draw.
#[derive(Clone, Copy, Debug)]
struct Preview {
    span: Span,
    /// Its size as stored.
    width: u32,
    height: u32,
    /// How it is turned to show upright.
    orientation: Orientation,
}

impl Preview {
    /// Its size as shown, turned.
    fn shown_size(&self) -> (u32, u32) {
        if swaps_sides(self.orientation) {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }

    fn too_large(&self) -> bool {
        over_limits(self.width, self.height, RGBA_BYTES)
    }
}

/// What a camera RAW file shows: its kind, and the preview drawn, when it
/// has one.
pub(crate) struct Raw {
    camera: Camera,
    preview: Option<Preview>,
    /// Whether its first page is a thumbnail, which may stand in for a
    /// preview: see [`is_thumbnail`].
    thumbnail_first: bool,
}

/// Whether a RAW file's first page, as its directory describes it, is a
/// thumbnail the TIFF decoder may draw in a preview's place: a picture in
/// colour (RGB or YCbCr, three samples or more), or a reduced one in grey,
/// with none of a sensor's marks (a colour filter array's tags, a maker's
/// raw compression; the photometric interpretations allowed are never a
/// sensor's). A full-size grey page is a monochrome sensor's data, and a
/// grey one with filter tags a colour sensor's, undeveloped.
fn is_thumbnail(page: &ifd::Page) -> bool {
    let colour = matches!(page.photometric, Some(2 | 6))
        && page.samples_per_pixel.is_some_and(|n| n >= 3);
    let grey = page.photometric == Some(1) && page.reduced;
    let raw_compression = page.compression.is_some_and(|c| {
        [Camera::Nef, Camera::Arw, Camera::Pef, Camera::Srw]
            .iter()
            .any(|camera| camera.raw_compressions().contains(&c))
    });
    (colour || grey) && !page.cfa && !raw_compression
}

/// Whether `bytes` are a camera RAW file, and if so what it shows. A TIFF
/// file is one when it bears a CR2's or a DNG's mark, when its name says
/// so, or when it holds a sensor's data, which no other TIFF file does: a
/// colour filter array, or data compressed in a way only one maker's
/// sensor data is, in a file that maker made. The maker then tells which
/// kind it is.
pub(crate) fn sniff(bytes: &Bytes) -> Option<Raw> {
    let mut file = bytes.open().ok()?;
    let len = file.len().ok()?;
    let mut within = Within {
        file: &mut file,
        len,
    };
    let mut head = [0; HEAD_BYTES];
    let head = &mut head[..len.min(HEAD_BYTES as u64) as usize];
    within.read(0, head)?;
    if is_raf(head) {
        let jpeg = head.get(RAF_JPEG..HEAD_BYTES).and_then(|at| {
            within.preview(be32(at).into(), be32(&at[4..]).into())
        });
        return Some(Raw::of(
            &mut within,
            Camera::Raf,
            jpeg.into_iter().collect(),
            None,
        ));
    }
    let (order, flavour, first) = ifd::header(head)?;
    let survey = ifd::survey(&mut within, order, flavour, first);
    let camera = match flavour {
        Flavour::Panasonic => Camera::Rw2,
        Flavour::Olympus => Camera::Orf,
        Flavour::Tiff
            if head.get(8..11) == Some(b"CR\x02")
                && head.starts_with(b"II") =>
        {
            Camera::Cr2
        }
        Flavour::Tiff if survey.dng => Camera::Dng,
        Flavour::Tiff => match bytes.name().and_then(Camera::by_name) {
            Some(camera) => camera,
            None => {
                let maker = Camera::by_maker(&survey.make);
                let compressed = maker
                    .raw_compressions()
                    .iter()
                    .any(|c| survey.compressions.contains(c));
                if !survey.sensor_data && !compressed {
                    return None;
                }
                maker
            }
        },
    };
    let thumbnail_first = is_thumbnail(&survey.first_page);
    Some(Raw {
        thumbnail_first,
        ..Raw::of(&mut within, camera, survey.jpegs, survey.orientation)
    })
}

impl Raw {
    /// The RAW file of kind `camera` whose JPEGs may be at `jpegs`, turned
    /// as `orientation` says when the file says.
    ///
    /// Of the JPEGs the decoder can draw, the one with the most pixels is
    /// shown: one within the limits if there is any. Its orientation is the
    /// RAW file's, as cameras store their previews unturned and say how to
    /// turn them in the RAW file; one only the preview's own Exif data
    /// gives (a RAF has no other) counts when the RAW file says nothing. So
    /// it is turned once, never twice.
    fn of(
        within: &mut Within<'_>,
        camera: Camera,
        jpegs: Vec<Span>,
        orientation: Option<Orientation>,
    ) -> Raw {
        let previews: Vec<Preview> = jpegs
            .into_iter()
            .filter_map(|span| {
                let frame = jpeg::frame(within, span)?;
                Some(Preview {
                    span,
                    width: frame.width,
                    height: frame.height,
                    orientation: orientation
                        .or(frame.orientation)
                        .unwrap_or(Orientation::NoTransforms),
                })
            })
            .collect();
        let size = |p: &&Preview| {
            (u64::from(p.width) * u64::from(p.height), p.span.len)
        };
        let preview = previews
            .iter()
            .filter(|p| !p.too_large())
            .max_by_key(size)
            .or_else(|| previews.iter().max_by_key(size))
            .copied();
        Raw {
            camera,
            preview,
            thumbnail_first: false,
        }
    }
}

/// A camera RAW file, shown through its preview, which is read and decoded
/// each time it is rendered.
#[derive(Debug)]
pub struct RawImage {
    bytes: Bytes,
    camera: Camera,
    shown: Shown,
}

/// What a RAW file shows.
#[derive(Debug)]
enum Shown {
    /// A JPEG preview.
    Jpeg(Preview),
    /// Its first page as the TIFF decoder draws it: the RGB thumbnail some
    /// RAW files keep instead of a JPEG.
    FirstPage(FileImage),
    /// Nothing that can be drawn.
    Nothing,
}

impl RawImage {
    /// The RAW file in `bytes`, which [`sniff`] read as `raw`. Without a
    /// JPEG that can be drawn (none, or one beyond the limits), its first
    /// page is shown when it is a thumbnail and the TIFF decoder opens it.
    pub(crate) fn new(bytes: Bytes, raw: Raw) -> RawImage {
        let page = || {
            raw.thumbnail_first
                .then(|| FileImage::from_bytes(bytes.clone()).ok())
                .flatten()
        };
        let shown = match raw.preview {
            Some(preview) if !preview.too_large() => Shown::Jpeg(preview),
            preview => match page() {
                Some(page) => Shown::FirstPage(page),
                None => preview.map_or(Shown::Nothing, Shown::Jpeg),
            },
        };
        RawImage {
            bytes,
            camera: raw.camera,
            shown,
        }
    }
}

impl ImageSource for RawImage {
    /// The preview's size, turned (or the first page's); one pixel when
    /// there is none, or it is more than may be decoded, so a huge claim
    /// never reaches the layout.
    fn size_px(&self) -> (u32, u32) {
        match &self.shown {
            Shown::Jpeg(preview) if !preview.too_large() => {
                preview.shown_size()
            }
            Shown::FirstPage(page) => page.size_px(),
            _ => (1, 1),
        }
    }

    /// The kind of RAW file, "preview" added when one is shown: the size
    /// beside it is the preview's, not the sensor's.
    fn format(&self) -> &'static str {
        let (name, preview) = self.camera.names();
        match self.shown {
            Shown::Nothing => name,
            _ => preview,
        }
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        match &self.shown {
            Shown::Jpeg(preview) if preview.too_large() => {
                Some(preview.shown_size())
            }
            Shown::FirstPage(page) => page.claimed_px(),
            Shown::Jpeg(_) | Shown::Nothing => None,
        }
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        match &self.shown {
            Shown::FirstPage(page) => page.draws_smoothly(target_px),
            Shown::Jpeg(_) | Shown::Nothing => source::draws_smoothly(
                self.size_px(),
                source::drawn_size(target_px),
            ),
        }
    }

    /// What it shows can be: its preview, decoded at its own size then
    /// resized as `Resize::of` chooses, or its first page. Nothing at
    /// all without either.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        match &self.shown {
            Shown::Jpeg(preview) => {
                !preview.too_large()
                    && source::Resize::of(
                        preview.shown_size(),
                        source::drawn_size(target_px),
                    )
                    .is_some()
            }
            Shown::FirstPage(page) => page.can_draw_at(target_px),
            Shown::Nothing => false,
        }
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        match &self.shown {
            Shown::Jpeg(_) if !self.can_draw_at(target_px) => {
                Err(too_large())
            }
            Shown::Jpeg(preview) => {
                let image =
                    decode(&self.bytes, *preview).map_err(source::reason)?;
                source::drawn(image, target_px)
            }
            Shown::FirstPage(page) => page.render(target_px),
            Shown::Nothing => {
                Err(ImageError("no preview in this RAW file".to_owned()))
            }
        }
    }

    /// Its preview whole, at whatever size it is drawn; its first page as
    /// that page decodes; nothing at all without either.
    fn decoding(&self, target_px: (u32, u32)) -> Decoding {
        match &self.shown {
            Shown::Jpeg(_) => Decoding::Whole,
            Shown::FirstPage(page) => page.decoding(target_px),
            Shown::Nothing => Decoding::Drawn,
        }
    }

    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        match &self.shown {
            Shown::Jpeg(_) if !self.can_draw_at(self.size_px()) => {
                Err(too_large())
            }
            Shown::Jpeg(preview) => {
                let image =
                    decode(&self.bytes, *preview).map_err(source::reason)?;
                Ok(source::whole(image))
            }
            Shown::FirstPage(page) => page.decode_whole(),
            Shown::Nothing => {
                Err(ImageError("no preview in this RAW file".to_owned()))
            }
        }
    }
}

/// The preview decoded from its own bytes, turned upright. Its own Exif
/// orientation is left alone: [`Raw::of`] chose the one to apply.
fn decode(
    bytes: &Bytes,
    preview: Preview,
) -> Result<DynamicImage, DecodeError> {
    let part = bytes.open_part(preview.span.start, preview.span.len)?;
    let mut decoder = JpegDecoder::new(BufReader::new(part))?;
    decoder.set_limits(source::limits())?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(preview.orientation);
    Ok(image)
}
