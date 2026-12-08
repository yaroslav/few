//! A page's pictures: where each comes from, and the picture shown at the
//! size the page gives it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use base64::Engine;
use few_doc::look::{DocLooks, Nesting, Part, render};
use few_doc::{
    Block, Decoded, Decoding, ImageError, ImageKind, ImageSource, Lead,
    LinePicture, RgbaImage, StyledLine,
};

use crate::document::BookFile;
use crate::lower::{push_marked, shown_alt};

/// Where a picture's bytes are.
#[derive(Clone, Debug)]
pub(crate) enum Src {
    /// A file beside the page.
    File(PathBuf),
    /// A `data:` URI, as the page writes it: decoded when first shown.
    Data(Box<str>),
    /// An inline SVG written back as a file of its own.
    Svg(Arc<[u8]>),
    /// A file of a book, by its name there: fetched from the book each time
    /// it is drawn.
    Book(BookFile, Box<str>),
}

/// A picture block of a page: where it comes from, and what the page says of
/// it.
pub(crate) struct PictureSlot {
    pub src: Src,
    /// Its alternative text.
    pub alt: Box<str>,
    /// The width and height the page gives it, in CSS pixels.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// How many of its pixels make a CSS pixel (a `2x` candidate's 2).
    pub density: f32,
    /// The link it sits in.
    pub link: Option<Box<str>>,
    /// What holds it: its indent, and its line's lead.
    pub nesting: Nesting,
    /// The columns of that indent.
    pub indent: u16,
    /// What goes before each of its rows: its line's lead.
    pub lead: Arc<Lead>,
    /// The book's cover: a picture of its own, whole on the first screen and
    /// zoomed ([`ImageKind::Cover`](few_doc::ImageKind::Cover)), not among
    /// the lines.
    pub cover: bool,
    /// Its source, read as what it is, or why it can't be: set when the page
    /// is lowered.
    pub opened: OnceLock<Result<Arc<dyn ImageSource>, ImageError>>,
}

impl LinePicture for PictureSlot {
    /// The picture's source, read as what it is (its header alone), at the
    /// size the page gives it: as read when the page was lowered.
    fn source(&self) -> Result<&Arc<dyn ImageSource>, &str> {
        match self.opened.get_or_init(|| self.read()) {
            Ok(source) => Ok(source),
            Err(e) => Err(&e.0),
        }
    }

    fn kind(&self) -> ImageKind {
        if self.cover {
            ImageKind::Cover
        } else {
            ImageKind::Inline {
                indent: self.indent,
            }
        }
    }

    fn lead(&self) -> &Arc<Lead> {
        &self.lead
    }

    fn line_saying(&self, reason: &str, looks: &DocLooks) -> Block {
        let mut line = StyledLine::default();
        let text = shown_alt(&self.alt, Some(reason));
        push_marked(&mut line, &text, looks.dim, self.link.as_deref());
        render(&Part::Paragraph, line, &self.nesting, looks)
            .into_iter()
            .next()
            .unwrap_or_else(|| Block::Line(StyledLine::default()))
    }
}

impl PictureSlot {
    /// The picture's source, read now.
    fn read(&self) -> Result<Arc<dyn ImageSource>, ImageError> {
        let inner = match &self.src {
            Src::File(path) => few_fmt_image::picture_from_file(path)?,
            Src::Data(uri) => {
                let bytes = data_bytes(uri).ok_or_else(|| {
                    ImageError("its data can't be read".to_owned())
                })?;
                few_fmt_image::picture_in_memory(bytes.into())?
            }
            Src::Svg(bytes) => {
                few_fmt_image::picture_in_memory(Arc::clone(bytes))?
            }
            Src::Book(file, name) => few_fmt_image::picture_fetched(
                Arc::clone(&file.fetch),
                file.len,
                Path::new(&**name),
            )?,
        };
        Ok(self.shown(inner))
    }

    /// `inner` as this picture shows it.
    fn shown(&self, inner: Arc<dyn ImageSource>) -> Arc<dyn ImageSource> {
        Arc::new(ShownPicture::new(
            inner,
            self.width,
            self.height,
            self.density,
        ))
    }
}

/// Reads every picture's source now, on the thread lowering the page, so the
/// one drawing it reads none: each file once however many pictures name it,
/// each `data:` URI decoded (and its text let go, the picture holding its
/// bytes), each of a book's files told from its first bytes, fetched from the
/// book once however many pictures name it.
pub(crate) fn open_all(pictures: &mut [PictureSlot]) {
    let mut files: HashMap<
        PathBuf,
        Result<Arc<dyn ImageSource>, ImageError>,
    > = HashMap::new();
    let mut book: HashMap<
        Box<str>,
        Result<Arc<dyn ImageSource>, ImageError>,
    > = HashMap::new();
    for picture in pictures {
        let opened = match &picture.src {
            Src::File(path) => files
                .entry(path.clone())
                .or_insert_with(|| few_fmt_image::picture_from_file(path))
                .clone()
                .map(|inner| picture.shown(inner)),
            Src::Book(file, name) => book
                .entry(name.clone())
                .or_insert_with(|| {
                    let fetch = Arc::clone(&file.fetch);
                    few_fmt_image::picture_fetched(
                        fetch,
                        file.len,
                        Path::new(&**name),
                    )
                })
                .clone()
                .map(|inner| picture.shown(inner)),
            Src::Data(_) | Src::Svg(_) => picture.read(),
        };
        let _ = picture.opened.set(opened);
        if let Src::Data(uri) = &mut picture.src {
            *uri = Box::from("");
        }
    }
}

/// The bytes a `data:` URI holds: base64 after `;base64,`, else
/// percent-encoded; `None` for one that isn't a `data:` URI or whose base64
/// doesn't read.
pub(crate) fn data_bytes(uri: &str) -> Option<Vec<u8>> {
    let uri = uri.trim();
    let rest = uri
        .get(..5)?
        .eq_ignore_ascii_case("data:")
        .then(|| &uri[5..])?;
    let comma = rest.find(',')?;
    let (head, payload) = (&rest[..comma], &rest[comma + 1..]);
    if head
        .rsplit(';')
        .next()
        .is_some_and(|p| p.trim().eq_ignore_ascii_case("base64"))
    {
        let clean: Vec<u8> = payload
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        let engine = base64::engine::GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            base64::engine::GeneralPurposeConfig::new()
                .with_decode_padding_mode(
                    base64::engine::DecodePaddingMode::Indifferent,
                ),
        );
        engine.decode(clean).ok()
    } else {
        Some(percent_decoded(payload))
    }
}

/// `text` with each `%XX` (two hex digits) read as its byte.
pub(crate) fn percent_decoded(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).and_then(|&b| hex(b)),
                bytes.get(i + 2).and_then(|&b| hex(b)),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// A picture as a page shows it: at the size its `width` and `height` give it
/// (one from the other by its shape), else at its own size (half of it for a
/// `2x` candidate), drawn as the picture it holds draws.
pub(crate) struct ShownPicture {
    inner: Arc<dyn ImageSource>,
    size: (u32, u32),
}

impl ShownPicture {
    pub(crate) fn new(
        inner: Arc<dyn ImageSource>,
        width: Option<u32>,
        height: Option<u32>,
        density: f32,
    ) -> ShownPicture {
        let size = shown_size(inner.size_px(), width, height, density);
        ShownPicture { inner, size }
    }
}

/// The size a picture of `own` pixels shows at, as a page gives it.
pub(crate) fn shown_size(
    own: (u32, u32),
    width: Option<u32>,
    height: Option<u32>,
    density: f32,
) -> (u32, u32) {
    let (w, h) = (u64::from(own.0.max(1)), u64::from(own.1.max(1)));
    let scaled = |n: u64, by: u64, of: u64| {
        ((n * by + of / 2) / of).clamp(1, u64::from(u32::MAX)) as u32
    };
    match (width, height) {
        (Some(width), Some(height)) => (width.max(1), height.max(1)),
        (Some(width), None) => (width.max(1), scaled(u64::from(width), h, w)),
        (None, Some(height)) => {
            (scaled(u64::from(height), w, h), height.max(1))
        }
        (None, None) => {
            let density = if density.is_finite() && density > 0.0 {
                density
            } else {
                1.0
            };
            (
                ((w as f32 / density).round() as u32).max(1),
                ((h as f32 / density).round() as u32).max(1),
            )
        }
    }
}

impl ImageSource for ShownPicture {
    fn size_px(&self) -> (u32, u32) {
        self.size
    }

    fn format(&self) -> &'static str {
        self.inner.format()
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.inner.claimed_px()
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        self.inner.render(target_px)
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        self.inner.draws_smoothly(target_px)
    }

    /// Drawn from vectors, or holding more pixels than it is shown at each
    /// way: a display of more pixels than CSS pixels draws it sharp.
    fn scalable(&self) -> bool {
        let own = self.inner.size_px();
        self.inner.scalable() || (own.0 > self.size.0 && own.1 > self.size.1)
    }

    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        self.inner.can_draw_at(target_px)
    }

    fn decoding(&self, target_px: (u32, u32)) -> Decoding {
        self.inner.decoding(target_px)
    }

    fn whole_px(&self) -> (u32, u32) {
        self.inner.whole_px()
    }

    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        self.inner.decode_whole()
    }
}
