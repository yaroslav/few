//! A spread: one page of a comic, or two side by side, drawn as one picture.

use std::path::Path;
use std::sync::Arc;

use few_doc::{ImageError, ImageSource, Reading, RgbaImage, Unshown};
use few_fmt_image::{MAX_DRAWING_BYTES, MAX_SIDE_PX};

use super::arrangement::Paired;
use super::{ComicFile, Size};

/// One page, or two side by side, as one picture: the pages scaled to one
/// height, their widths added, the earlier page on the left or on the right
/// as the comic reads when it is drawn. Its size is the one its pages were
/// taken to be when they were paired; a page whose own size differs is drawn
/// within its share keeping its shape (never stretched), and its size is
/// told. A page that can't be drawn leaves its share blank and says why
/// ([`ImageSource::unshown`]), the other drawn all the same.
pub(crate) struct Spread {
    file: Arc<ComicFile>,
    /// Its first page and the size it was taken to be; its second, when it
    /// has one.
    first: (u32, Size),
    second: Option<(u32, Size)>,
    size: Size,
}

/// A page of a spread and its share of the spread's width, from the left:
/// where it starts and how wide it is, in pixels of a drawing `width` wide.
struct Share {
    page: u32,
    own: Size,
    x: u32,
    width: u32,
}

impl Spread {
    /// The spread `paired` of `file`, its pages taken to be `sizes`.
    pub(crate) fn new(
        file: Arc<ComicFile>,
        paired: Paired,
        sizes: impl Fn(u32) -> Size,
    ) -> Spread {
        Spread {
            file,
            first: (paired.first, sizes(paired.first)),
            second: paired.second.map(|p| (p, sizes(p))),
            size: paired.size,
        }
    }

    /// Its pages as they sit, left to right (the earlier on the right when
    /// the comic reads right to left), each with its share of a drawing
    /// `width` wide: its width as taken when paired, scaled to the spread's
    /// height.
    fn shares(&self, width: u32) -> Vec<Share> {
        let pages: Vec<(u32, Size)> = match self.second {
            None => vec![self.first],
            Some(second) if self.file.reading() == Reading::RightToLeft => {
                vec![second, self.first]
            }
            Some(second) => vec![self.first, second],
        };
        let tall = pages
            .iter()
            .map(|(_, (_, h))| (*h).max(1))
            .max()
            .unwrap_or(1);
        let scaled: Vec<u64> = pages
            .iter()
            .map(|(_, (w, h))| {
                u64::from(*w) * u64::from(tall) / u64::from((*h).max(1))
            })
            .collect();
        let total = scaled.iter().sum::<u64>().max(1);
        let mut x = 0;
        let mut shares = Vec::new();
        for (k, (page, own)) in pages.into_iter().enumerate() {
            let share = if k + 1 == scaled.len() {
                width - x
            } else {
                (u64::from(width) * scaled[k] / total) as u32
            };
            shares.push(Share {
                page,
                own,
                x,
                width: share,
            });
            x += share;
        }
        shares
    }

    /// Draws page `page` into `out`, within the `width` columns from `x`: as
    /// large as it fits keeping its own shape, centred; its own size told.
    fn draw_page(
        &self,
        out: &mut RgbaImage,
        page: u32,
        x: u32,
        width: u32,
    ) -> Result<(), ImageError> {
        let source = self.file.picture(page)?;
        let own = source.size_px();
        self.file.tell(page, own, false);
        let (w, h) = fitted(own, (width, out.height));
        let drawn = source.render((w, h))?;
        let (left, top) = (x + (width - w) / 2, (out.height - h) / 2);
        let row = (w * 4) as usize;
        for y in 0..h as usize {
            let from = y * row;
            let to =
                ((top as usize + y) * out.width as usize + left as usize) * 4;
            out.pixels[to..to + row]
                .copy_from_slice(&drawn.pixels[from..from + row]);
        }
        Ok(())
    }

    /// Whether a drawing `target` large keeps within the memory a drawing may
    /// take: the drawing itself, and beside it the most one page holds while
    /// it is drawn into its share (its picture decoded at its own size, the
    /// copy a smooth resize makes of it, a pixel column of its own width for
    /// each row drawn, and its drawing), the pages being drawn one after the
    /// other.
    fn fits(&self, target: (u32, u32)) -> bool {
        let (w, h) = target;
        if w == 0 || h == 0 || w > MAX_SIDE_PX || h > MAX_SIDE_PX {
            return false;
        }
        let bytes = |w: u32, h: u32| u64::from(w) * u64::from(h) * 4;
        let page = self
            .shares(w)
            .into_iter()
            .map(|share| {
                let (fw, fh) = fitted(share.own, (share.width.max(1), h));
                bytes(share.own.0, share.own.1)
                    + bytes(share.own.0, fh)
                    + bytes(fw, fh)
            })
            .max()
            .unwrap_or(0);
        bytes(w, h).saturating_add(page) <= MAX_DRAWING_BYTES
    }
}

impl ImageSource for Spread {
    fn size_px(&self) -> (u32, u32) {
        self.size
    }

    /// Its first page's, by its name.
    fn format(&self) -> &'static str {
        let name = self.file.page_name(self.first.0).unwrap_or_default();
        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match ext.as_str() {
            "jpg" | "jpeg" | "jpe" | "jfif" => "JPEG",
            "png" => "PNG",
            "gif" => "GIF",
            "webp" => "WebP",
            "avif" => "AVIF",
            "heic" | "heif" => "HEIC",
            "jxl" => "JPEG XL",
            "jp2" | "j2k" => "JPEG 2000",
            "bmp" => "BMP",
            "tif" | "tiff" => "TIFF",
            "tga" => "TGA",
            "qoi" => "QOI",
            "psd" => "PSD",
            "pcx" => "PCX",
            "svg" => "SVG",
            _ => "picture",
        }
    }

    /// Its pages drawn one after the other into one picture, each into its
    /// share. A page that can't be drawn now (still being unpacked, damaged)
    /// leaves its share blank, its reason kept for
    /// [`unshown`](ImageSource::unshown); when no page can be, the drawing
    /// fails with the first one's reason. Too large a drawing is refused
    /// before anything is read.
    fn render(&self, target: (u32, u32)) -> Result<RgbaImage, ImageError> {
        if !self.fits(target) {
            return Err(ImageError("too large to show".to_owned()));
        }
        let (width, height) = target;
        let mut out = RgbaImage {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        };
        let mut drew = false;
        let mut first_failure = None;
        for share in self.shares(width) {
            if share.width == 0 {
                continue;
            }
            match self.draw_page(&mut out, share.page, share.x, share.width) {
                Ok(()) => {
                    self.file.drawn(share.page, None);
                    drew = true;
                }
                Err(e) => {
                    self.file.drawn(share.page, Some(&e.0));
                    first_failure.get_or_insert(e);
                }
            }
        }
        match first_failure {
            Some(failure) if !drew => Err(failure),
            _ => Ok(out),
        }
    }

    fn can_draw_at(&self, target: (u32, u32)) -> bool {
        self.fits(target)
    }

    fn draws_smoothly(&self, target: (u32, u32)) -> bool {
        self.fits(target)
    }

    /// The shares of its pages whose last drawing failed, each with why.
    /// Asked of every spread on screen each frame: nothing is made while
    /// every page drew.
    fn unshown(&self) -> Vec<Unshown> {
        let pages = [Some(self.first.0), self.second.map(|(page, _)| page)];
        if !pages
            .into_iter()
            .flatten()
            .any(|page| self.file.failed(page))
        {
            return Vec::new();
        }
        let (width, _) = self.size;
        let width = width.max(1);
        self.shares(width)
            .into_iter()
            .filter_map(|share| {
                let why = self.file.failure(share.page)?;
                Some(Unshown {
                    from: share.x as f32 / width as f32,
                    to: (share.x + share.width) as f32 / width as f32,
                    why,
                })
            })
            .collect()
    }
}

/// The largest size keeping `own`'s shape within `room`, at least a pixel
/// each way.
fn fitted(own: Size, room: (u32, u32)) -> Size {
    let (w, h) = (u64::from(own.0.max(1)), u64::from(own.1.max(1)));
    let (rw, rh) = (u64::from(room.0.max(1)), u64::from(room.1.max(1)));
    if w * rh <= h * rw {
        (((w * rh / h).max(1)) as u32, rh as u32)
    } else {
        (rw as u32, ((h * rw / w).max(1)) as u32)
    }
}
