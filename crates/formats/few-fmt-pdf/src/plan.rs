//! What drawing a page takes, known before hayro draws it: a page past the
//! limits is refused with a reason, so drawing it never holds more than few
//! allows.
//!
//! Two budgets. The drawing (4 bytes a pixel, and as much again for
//! vello_cpu's buffers) keeps within [`MAX_DRAWING_BYTES`], checked from the
//! size alone. Everything else the page holds while it is drawn keeps within
//! [`MAX_PICTURE_BYTES`]: counted on the drawing thread, by walking what the
//! page paints (see `walk`), before hayro draws it.

mod pictures;
mod scan;
mod streams;
mod walk;

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use few_doc::ImageError;
use few_fmt_image::{MAX_DRAWING_BYTES, MAX_SIDE_PX};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::Affine;

use crate::text::{FontMemo, MetFont};

pub(crate) use pictures::MAX_PICTURE_BYTES;
pub(crate) use scan::Scan;
pub(crate) use streams::STREAM_CAP;
#[cfg(feature = "test-support")]
pub(crate) use streams::take_bytes_unwanted;
pub(crate) use walk::WORK_BUDGET;
use walk::Work;
pub(crate) use walk::{Halt, Unwalked};

/// The most a page's text may hold while it is read, of the streams hayro
/// decodes for it (its content, forms, fonts and their maps, colour spaces,
/// functions).
pub(crate) const MAX_READING_BYTES: u64 = 256 << 20;

/// Why a drawing `size` large isn't made, from its size alone: a side past
/// [`MAX_SIDE_PX`], or the drawing and its buffers past
/// [`MAX_DRAWING_BYTES`].
pub(crate) fn size_refusal(
    (width, height): (u32, u32),
) -> Option<ImageError> {
    let drawing = u64::from(width) * u64::from(height) * 4 * 2;
    (width > MAX_SIDE_PX
        || height > MAX_SIDE_PX
        || drawing > MAX_DRAWING_BYTES)
        .then(too_large)
}

/// The reason a page isn't drawn when it would take too much.
pub(crate) fn too_large() -> ImageError {
    ImageError("too large to show".to_owned())
}

/// The reason a page isn't drawn when it would take too long.
pub(crate) fn too_slow() -> ImageError {
    ImageError("the page would take too long to draw".to_owned())
}

/// Why a page isn't drawn when it can't be counted.
pub(crate) fn refusal(why: Unwalked) -> ImageError {
    match why {
        Unwalked::Large => too_large(),
        Unwalked::Slow | Unwalked::Late | Unwalked::Unwanted => too_slow(),
    }
}

/// What a page held while it was drawn, and the work drawing it took, counted
/// at a size; and whether it is a scan.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Counted {
    tally: Tally,
    work: Work,
    /// The pixels of the drawing it was counted for.
    pixels: u64,
    /// The size of that drawing.
    pub(crate) size: (u32, u32),
    /// Its largest picture, placed on that drawing, when the page is a scan:
    /// its drawing paints nothing that shows but pictures, and they cover at
    /// least 90% of it.
    pub(crate) scan: Option<Scan>,
}

impl Counted {
    /// What the page holds drawn with `pixels`, estimated from this count:
    /// what grows with the drawing (masks, tiles, pictures and paths drawn at
    /// its size) in proportion, the rest as it is.
    pub(crate) fn at(&self, pixels: u64) -> u64 {
        let ratio = pixels as f64 / self.pixels.max(1) as f64;
        self.tally.at(ratio)
    }

    /// Why the page drawn with `pixels` isn't drawn, as this count estimates
    /// it: what it would hold, then the work it would take.
    pub(crate) fn refusal(&self, pixels: u64) -> Option<ImageError> {
        if self.at(pixels) > MAX_PICTURE_BYTES {
            return Some(too_large());
        }
        let ratio = pixels as f64 / self.pixels.max(1) as f64;
        let scaled =
            (self.work.scaled as f64 * ratio).min(u64::MAX as f64) as u64;
        (self.work.fixed.saturating_add(scaled) > WORK_BUDGET).then(too_slow)
    }

    /// What the page holds at the size it was counted for.
    #[cfg(feature = "test-support")]
    pub(crate) fn bytes(&self) -> u64 {
        self.tally.total()
    }
}

/// Counts `page` drawn `size` large through `base` (its space onto the
/// drawing), as hayro draws it: at least [`MAX_PICTURE_BYTES`] when it would
/// hold more (the count stops there). Whatever the drawing's size, the page
/// isn't counted when what it paints lies past what is looked through (forms
/// nested too deep, too many names, a stream decoding to too much), when
/// drawing it would take more work than a page may, or when counting runs
/// past `halt`.
pub(crate) fn count(
    page: &Page<'_>,
    base: Affine,
    size: (u32, u32),
    halt: Halt<'_>,
) -> Result<Counted, Unwalked> {
    let mut walk = walk::Walk::new(walk::Purpose::Drawing, size, halt);
    let (tally, work) = walk.page(page, base)?;
    Ok(Counted {
        tally,
        work,
        pixels: u64::from(size.0) * u64::from(size.1),
        size,
        scan: walk.scan(),
    })
}

/// What reading a page's text holds, and the fonts it is set in.
pub(crate) struct Reading {
    /// What the streams reading it keeps hold.
    pub(crate) held: u64,
    /// The fonts its text may be set in, each once, their looks from `memo`.
    pub(crate) fonts: Vec<MetFont>,
}

/// Walks what reading `page`'s text decodes, before hayro's interpreter reads
/// it: every stream measured, the work counted, every font it is set in met
/// (its look from `memo`, worked out there the first time). What the streams
/// it keeps hold, and the fonts, when reading it keeps within
/// [`MAX_READING_BYTES`] and the work a page may take, by `halt`.
pub(crate) fn reading(
    page: &Page<'_>,
    halt: Halt<'_>,
    memo: &Mutex<FontMemo>,
) -> Result<Reading, Unwalked> {
    let mut walk = walk::Walk::new(walk::Purpose::Reading, (1, 1), halt);
    let (tally, _) = walk.page(page, Affine::IDENTITY)?;
    let held = tally.total();
    if held > MAX_READING_BYTES {
        return Err(Unwalked::Large);
    }
    let mut memo = memo.lock().unwrap_or_else(PoisonError::into_inner);
    let mut seen = HashSet::new();
    let fonts = walk
        .fonts()
        .into_iter()
        .filter(|(key, ..)| seen.insert(*key))
        .map(|(key, type3, font)| MetFont {
            key,
            look: memo.look(key, &font),
            type3,
        })
        .collect();
    Ok(Reading { held, fonts })
}

/// Whether what is counted stays as it is whatever the drawing's size, or
/// grows with its area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Fixed = 0,
    Scaled = 1,
}

/// What drawing something holds, in bytes: what it keeps until the page is
/// rasterized, and the most it holds for a while on top of that.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Tally {
    held: [u64; 2],
    passing: [u64; 2],
    /// Held now for a while by what is being drawn (a form's content as it is
    /// read).
    live: u64,
}

impl Tally {
    /// `bytes` kept until the page is rasterized.
    pub(crate) fn keep(&mut self, part: Part, bytes: u64) {
        let held = &mut self.held[part as usize];
        *held = held.saturating_add(bytes);
    }

    /// `bytes` held for a while, on top of what is held now.
    pub(crate) fn pass(&mut self, part: Part, bytes: u64) {
        let passing = &mut self.passing[part as usize];
        *passing = (*passing).max(bytes.saturating_add(self.live));
    }

    /// `bytes` held from now until [`release`](Tally::release) is given what
    /// this gives.
    pub(crate) fn hold(&mut self, bytes: u64) -> u64 {
        let before = self.live;
        self.live = self.live.saturating_add(bytes);
        before
    }

    pub(crate) fn release(&mut self, before: u64) {
        self.live = before;
    }

    /// The most held at once.
    pub(crate) fn total(&self) -> u64 {
        self.held[0]
            .saturating_add(self.held[1])
            .saturating_add(self.passing[0].max(self.passing[1]))
    }

    /// The most held at once, for a drawing `ratio` times as large in area.
    fn at(&self, ratio: f64) -> u64 {
        let scaled =
            |bytes: u64| (bytes as f64 * ratio).min(u64::MAX as f64) as u64;
        self.held[0]
            .saturating_add(scaled(self.held[1]))
            .saturating_add(self.passing[0].max(scaled(self.passing[1])))
    }

    /// `inner` drawn here once more: what it keeps is kept, what it holds for
    /// a while passes.
    pub(crate) fn absorb(&mut self, inner: &Tally) {
        for part in [Part::Fixed, Part::Scaled] {
            self.keep(part, inner.held[part as usize]);
            self.pass(part, inner.passing[part as usize]);
        }
    }

    /// The costlier of two drawings, part by part.
    pub(crate) fn costlier(self, other: Tally) -> Tally {
        Tally {
            held: [
                self.held[0].max(other.held[0]),
                self.held[1].max(other.held[1]),
            ],
            passing: [
                self.passing[0].max(other.passing[0]),
                self.passing[1].max(other.passing[1]),
            ],
            live: self.live,
        }
    }
}

/// `stream` decoded, when it decodes to no more than `cap` bytes (measured
/// first, holding nothing).
pub(crate) fn decoded_within(
    stream: &hayro::hayro_syntax::object::Stream<'_>,
    cap: u64,
) -> Option<Vec<u8>> {
    streams::decoded(stream, cap, &|| false).ok()?;
    Some(stream.decoded().ok()?.into_owned())
}
