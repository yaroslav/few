//! Image files as one-block documents, and the pictures other formats show
//! among their lines ([`picture_from_file`], [`picture_in_memory`]).

#![warn(missing_docs)]

mod animation;
mod avif;
mod bytes;
pub mod deadline;
mod document;
mod heic;
mod jpeg2000;
mod jxl;
mod pcx;
mod psd;
mod raster;
mod raw;
mod signature;
mod source;
mod svg;
mod xbm;
mod xpm;

use std::io;
use std::path::Path;
use std::sync::Arc;

use few_doc::Document;
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};
use few_stream::ByteStore;

pub use avif::AvifImage;
pub use bytes::Fetch;
pub use document::{
    ImageDocument, picture_fetched, picture_from_file, picture_in_memory,
    picture_size,
};
#[cfg(feature = "test-support")]
pub use heic::heic_system_decoder_on_this_thread;
pub use heic::{HeicImage, HevcDecoder, hevc_decoder};
pub use jpeg2000::{Jpeg2000Decode, Jpeg2000Image, jpeg2000_decode};
pub use jxl::JxlImage;
pub use raster::RasterImage;
pub use raw::{JpegFrame, RawImage, jpeg_frame};
#[cfg(feature = "test-support")]
pub use source::drawing_bytes;
pub use source::{
    FileImage, MAX_DRAWING_BYTES, MAX_SIDE_PX, MAX_SIXEL_PIXELS, draw_from,
};
#[cfg(feature = "test-support")]
pub use svg::Fonts;
pub use svg::SvgImage;

/// Shows image files: PNG, JPEG, GIF, WebP, AVIF, JPEG XL, JPEG 2000, BMP,
/// ICO, TIFF, QOI, OpenEXR, Radiance HDR, PNM, TGA, DDS, farbfeld, PSD, PCX,
/// XPM, XBM and SVG, camera RAW files (DNG, CR2, NEF, ARW, ORF, RW2, RAF,
/// PEF, SRW) through the JPEG preview the camera stored in them, and HEIC: on
/// macOS through the system's own decoder, elsewhere in a build with the
/// `heic` feature (without either, a HEIC file is a picture that says it
/// can't be read).
#[derive(Clone, Copy, Debug, Default)]
pub struct ImageFormat;

impl Format for ImageFormat {
    fn name(&self) -> &'static str {
        "image"
    }

    /// Recognised by the signature at the start of the file, whatever its
    /// name. TGA files have none: a `.tga` name and a header that makes sense
    /// do. A PCX header whose every field makes sense is enough; with a
    /// `.pcx` name the first few are. An XBM is C source: a `.xbm` name and
    /// its two size definitions first, so a `.h` file is never a picture. An
    /// SVG is a document whose root element is `<svg`, and an SVGZ a gzip
    /// file named `.svgz` that unpacks to one; any other XML, or text under
    /// an SVG name, is not an image.
    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        if signature::is_known(probe.head) || svg::is_svg(probe.head) {
            return Some(Confidence::Magic);
        }
        let named = |name: &str| {
            probe
                .path
                .and_then(Path::extension)
                .is_some_and(|ext| ext.eq_ignore_ascii_case(name))
        };
        if named("svgz") && svg::is_svgz(probe.head) {
            return Some(Confidence::Magic);
        }
        let by_name = (named("tga") && signature::is_tga_header(probe.head))
            || (named("pcx") && signature::pcx_header(probe.head).is_some())
            || (named("xbm") && signature::xbm_size(probe.head).is_some());
        by_name.then_some(Confidence::Extension)
    }

    /// A file is read again each time its picture is drawn. A stream (such
    /// as standard input) opens once all of it is in, before which there is
    /// no picture ([`OpenError::NoFormat`]); its bytes are then kept in
    /// memory, up to 256 MiB of them, and its hint, when it has one, is the
    /// name formats known by name go by.
    fn open(
        &self,
        input: Input,
        _cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        match input {
            Input::File(path) => Ok(Arc::new(ImageDocument::open(path)?)),
            Input::Stream { store, name, hint } => {
                if !store.is_complete() {
                    return Err(OpenError::NoFormat);
                }
                let bytes = read_whole(&*store)
                    .map_err(|e| OpenError::from_stream(&name, e))?;
                Ok(Arc::new(ImageDocument::from_memory(bytes, &name, hint)?))
            }
        }
    }
}

/// Whether `head`, the first bytes of a stream still arriving, may turn out
/// a picture's: it starts like one already, or it is binary data (a NUL
/// byte), or it is cut short in a signature that more bytes could complete
/// (a PNG's first three bytes). Text, however it starts, is not.
#[must_use]
pub fn may_be_a_picture(head: &[u8]) -> bool {
    head.contains(&0)
        || signature::is_known(head)
        || svg::is_svg(head)
        || signature::may_grow_into_one(head)
}

/// The most bytes a picture that comes as a stream may have: they are all
/// held in memory while it is shown.
const MAX_STREAM_BYTES: u64 = 256 * 1024 * 1024;

/// Every byte of `store`. One that says it has more than
/// [`MAX_STREAM_BYTES`] is refused before anything is read or held.
fn read_whole(store: &dyn ByteStore) -> io::Result<Arc<[u8]>> {
    let len = store.len();
    if len > MAX_STREAM_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            source::too_large().0,
        ));
    }
    // Made at its full size at once, zeroed by the allocator (no pass over
    // it first), and read into in place.
    // SAFETY: `new_zeroed_slice` set every byte to 0, an initialised `u8`.
    let mut bytes: Arc<[u8]> =
        unsafe { Arc::new_zeroed_slice(len as usize).assume_init() };
    let buf = Arc::get_mut(&mut bytes).expect("not shared yet");
    let mut at = 0;
    while at < buf.len() {
        match store.read_direct(at as u64, &mut buf[at..])? {
            0 => return Ok(Arc::from(&buf[..at])),
            n => at += n,
        }
    }
    Ok(bytes)
}
