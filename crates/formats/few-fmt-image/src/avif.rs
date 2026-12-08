//! AVIF pictures: AV1 frames in a HEIF container, decoded with rav1d.
//!
//! A still picture is the file's primary item; an animated file (an image
//! sequence) shows the still picture it carries, which encoders make its
//! first frame. Transparency comes from the alpha item that goes with it.

mod av1;
/// Also HEIC's: the same container.
pub(crate) mod boxes;
mod colour;
pub(crate) mod container;

use std::path::Path;
#[cfg(feature = "test-support")]
use std::sync::Arc;
use std::time::Duration;

use few_doc::{Decoded, Decoding, ImageError, ImageSource, RgbaImage};
use image::RgbaImage as Pixels;

use crate::bytes::{ByteReader, Bytes};
use crate::deadline::{self, Late};
use crate::signature;
use crate::source::{
    self, MAX_DECODE_BYTES, MAX_SIDE_PX, Resize, drawn_size, too_large,
};
use av1::{Chroma, Failure, Frame, Sequence};
use colour::Placement;
use container::{Avif, Coding, Item};

/// Whether `bytes` are an AVIF file, by its file type box.
pub(crate) fn sniff(bytes: &Bytes) -> bool {
    bytes
        .head(container::HEAD_BYTES)
        .is_ok_and(|head| signature::is_avif(&head))
}

/// How much of an item's AV1 data is read for its sequence header, which
/// comes first.
const SEQUENCE_BYTES: u64 = 4096;

/// Something to run first on the drawing thread: tests make drawing slow or
/// fail with it.
#[cfg(feature = "test-support")]
type Hook = Arc<dyn Fn() + Send + Sync>;

/// An AVIF file, read and decoded each time it is rendered.
pub struct AvifImage {
    bytes: Bytes,
    /// The size as shown, turned as the file says; (1, 1) when it is more
    /// than may be decoded, so a huge claim never reaches the layout.
    size_px: (u32, u32),
    too_large: bool,
    /// The size its description claims, as shown.
    claimed: (u32, u32),
    /// Whether a drawing took too long: decoded whole whatever the size
    /// drawn, it is not tried again at any size.
    late: Late,
    deadline: Duration,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

impl std::fmt::Debug for AvifImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AvifImage")
            .field("bytes", &self.bytes)
            .field("size_px", &self.size_px)
            .finish_non_exhaustive()
    }
}

impl AvifImage {
    /// Reads the description of the AVIF file at `path`.
    ///
    /// # Errors
    /// When the file cannot be read, is damaged, or holds no AV1 picture
    /// few can show.
    pub fn open(path: &Path) -> Result<AvifImage, ImageError> {
        AvifImage::from_bytes(Bytes::Path(path.to_path_buf()))
    }

    /// Reads the description of the AVIF file in `bytes`.
    pub(crate) fn from_bytes(bytes: Bytes) -> Result<AvifImage, ImageError> {
        av1::catch_worker_panics();
        let mut file =
            bytes.open().map_err(|e| crate::source::io_failure(&e))?;
        let avif = Avif::read(&mut file)?;
        let plan = Plan::of(&avif, &mut file)?;
        let place = placement(&avif, plan.size);
        Ok(AvifImage {
            bytes,
            size_px: if plan.too_large {
                (1, 1)
            } else {
                (place.width, place.height)
            },
            too_large: plan.too_large,
            claimed: (place.width, place.height),
            late: Late::new(),
            deadline: deadline::DEADLINE,
            #[cfg(feature = "test-support")]
            hook: None,
        })
    }

    /// Waits `deadline` for a decode instead of the usual time, and runs
    /// `hook` first on the decoding thread.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_hook(
        mut self,
        deadline: Duration,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> AvifImage {
        self.deadline = deadline;
        self.hook = Some(Arc::new(hook));
        self
    }
}

impl ImageSource for AvifImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        "AVIF"
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.too_large.then_some(self.claimed)
    }

    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        source::draws_smoothly(self.size_px, drawn_size(target_px))
    }

    /// Decoded at its own size, then resized as `Resize::of` chooses.
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        !self.too_large
            && Resize::of(self.size_px, drawn_size(target_px)).is_some()
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        if !self.can_draw_at(target_px) {
            return Err(too_large());
        }
        // A decode can wait for good on a decoder thread that died: it is
        // waited for only so long.
        let job = Job {
            bytes: self.bytes.clone(),
            #[cfg(feature = "test-support")]
            hook: self.hook.clone(),
        };
        // Decoded whole whatever the size drawn: a drawing that took too
        // long would take as long smaller.
        let area = deadline::area(self.size_px);
        deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            area,
            move || job.draw(target_px),
        )
    }

    /// Whole, at whatever size it is drawn.
    fn decoding(&self, _target_px: (u32, u32)) -> Decoding {
        Decoding::Whole
    }

    /// Within the time its drawings get, as a drawing at its own size.
    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        if !self.can_draw_at(self.size_px) {
            return Err(too_large());
        }
        let job = Job {
            bytes: self.bytes.clone(),
            #[cfg(feature = "test-support")]
            hook: self.hook.clone(),
        };
        let area = deadline::area(self.size_px);
        deadline::draw_within(
            self.deadline,
            None,
            &self.late,
            area,
            move || job.decode_whole(),
        )
    }
}

/// What the decoding thread owns.
struct Job {
    bytes: Bytes,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

impl Job {
    /// The picture at `target_px`.
    fn draw(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        self.hooked();
        let (picture, opaque) = self.decode()?;
        source::scaled_as(picture, opaque, target_px)
    }

    /// The picture decoded whole, to keep.
    fn decode_whole(&self) -> Result<Decoded, ImageError> {
        self.hooked();
        let (picture, opaque) = self.decode()?;
        Ok(source::kept(picture, opaque))
    }

    /// Runs the test's hook, when there is one.
    fn hooked(&self) {
        #[cfg(feature = "test-support")]
        if let Some(hook) = &self.hook {
            hook();
        }
    }

    /// The picture at the size it is shown, and whether it is opaque (it
    /// has no transparency).
    fn decode(&self) -> Result<(Pixels, bool), ImageError> {
        // The file is read again: what it says now counts, limits included.
        let mut file = self
            .bytes
            .open()
            .map_err(|e| crate::source::io_failure(&e))?;
        let avif = Avif::read(&mut file)?;
        let plan = Plan::of(&avif, &mut file)?;
        if plan.too_large {
            return Err(too_large());
        }
        let place = placement(&avif, plan.size);
        let mut rgba =
            vec![0; place.width as usize * place.height as usize * 4];
        let described = avif.colour.properties.colour;
        decode_item(
            &avif,
            &avif.colour,
            &mut file,
            &plan,
            Part::Picture,
            |frame| {
                // The file's own colour description, when it has one, comes
                // before the stream's.
                let (matrix, full_range) = described
                    .map_or((frame.matrix, frame.full_range), |c| {
                        (c.matrix, c.full_range)
                    });
                colour::write_colour(
                    frame, matrix, full_range, &mut rgba, &place,
                );
            },
        )?;
        if let Some(alpha) = &avif.alpha {
            decode_item(
                &avif,
                alpha,
                &mut file,
                &plan,
                Part::Transparency,
                |frame| {
                    colour::write_alpha(
                        frame,
                        avif.premultiplied,
                        &mut rgba,
                        &place,
                    );
                },
            )?;
        }
        let picture = Pixels::from_raw(place.width, place.height, rgba)
            .expect("4 bytes a pixel");
        Ok((picture, avif.alpha.is_none()))
    }
}

/// Which item is decoded, for saying what went wrong with it.
#[derive(Clone, Copy)]
enum Part {
    Picture,
    Transparency,
}

/// Decodes `item`, which must come out `plan.size` large, and hands its
/// frame to `write`.
fn decode_item(
    avif: &Avif,
    item: &Item,
    file: &mut ByteReader,
    plan: &Plan,
    part: Part,
    write: impl FnOnce(&Frame<'_>),
) -> Result<(), ImageError> {
    let data = avif.data(item, file)?;
    let (w, h) = plan.size;
    // Within the limits, so far fewer than `u32::MAX`.
    let decoded = av1::decode(data, w * h, |frame| {
        if (frame.width, frame.height) == plan.size {
            write(frame);
            return Ok(());
        }
        let (fw, fh) = (frame.width, frame.height);
        Err(ImageError(match part {
            Part::Picture => format!(
                "its picture is {fw}×{fh} pixels, not the {w}×{h} {}",
                plan.said_by()
            ),
            Part::Transparency => {
                format!(
                    "its transparency is {fw}×{fh} pixels, not {w}×{h} like \
                     its picture"
                )
            }
        }))
    });
    decoded.map_err(|failure| match (failure, part) {
        (Failure::TooLarge, Part::Picture) => ImageError(format!(
            "its picture is larger than the {w}×{h} pixels {}",
            plan.said_by()
        )),
        (Failure::TooLarge, Part::Transparency) => ImageError(
            "its transparency is larger than its picture".to_owned(),
        ),
        (Failure::NoMemory, _) => {
            ImageError("not enough memory to decode it".to_owned())
        }
        (Failure::Undecodable, _) => undecodable(),
    })?
}

fn undecodable() -> ImageError {
    ImageError("its AV1 data could not be decoded".to_owned())
}

/// What decoding a file comes to: the picture's size as stored (before it
/// is turned), where that was said, and whether decoding it takes more than
/// few allows.
struct Plan {
    size: (u32, u32),
    /// Whether the size is the largest frame the AV1 stream allows, the file
    /// giving none (`ispe`).
    from_stream: bool,
    too_large: bool,
}

impl Plan {
    /// Reads each item's sequence header (the start of its data) and works
    /// out what decoding takes.
    ///
    /// # Errors
    /// When the size can't be had or is empty, or an item's coded data is
    /// larger than its decoded frame.
    fn of(avif: &Avif, file: &mut ByteReader) -> Result<Plan, ImageError> {
        let stream = |item: &Item, file: &mut ByteReader| {
            Ok::<_, ImageError>(av1::sequence(&avif.prefix(
                item,
                file,
                SEQUENCE_BYTES,
            )?))
        };
        let colour = stream(&avif.colour, file)?;
        let (size, from_stream) = match avif.colour.properties.size {
            Some(size) => (size, false),
            None => (colour.ok_or_else(undecodable)?.max_size, true),
        };
        if size.0 == 0 || size.1 == 0 {
            return Err(ImageError("the image is empty".to_owned()));
        }
        let mut plan = Plan {
            size,
            from_stream,
            too_large: true,
        };
        if size.0 > MAX_SIDE_PX || size.1 > MAX_SIDE_PX {
            return Ok(plan);
        }
        // What decoding holds at once: each item's coded data and decoded
        // frame (rav1d's copy of the data, and its frame, film grain copy
        // and all), and the RGBA picture made from them.
        let mut bytes = u64::from(size.0) * u64::from(size.1) * 4;
        let mut items = vec![(&avif.colour, colour)];
        if let Some(alpha) = &avif.alpha {
            items.push((alpha, stream(alpha, file)?));
        }
        for (item, sequence) in items {
            let frame =
                frame_bytes(room(item.properties.coding, sequence), size);
            let coded = avif.coded_len(item)?;
            if coded > frame {
                return Err(ImageError(
                    "its AV1 data is larger than its picture".to_owned(),
                ));
            }
            bytes += frame + coded;
        }
        plan.too_large = bytes > MAX_DECODE_BYTES;
        Ok(plan)
    }

    /// Who gave the size, for saying a frame is not that size.
    fn said_by(&self) -> &'static str {
        if self.from_stream {
            "its AV1 stream gives"
        } else {
            "its file says"
        }
    }
}

/// What a decoded frame takes room for.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Room {
    depth: u8,
    chroma: Chroma,
    film_grain: bool,
}

/// The most a frame could take: two bytes a sample, colour at every pixel,
/// and a film grain copy.
const MOST_ROOM: Room = Room {
    depth: 12,
    chroma: Chroma::Full,
    film_grain: true,
};

/// What an item's frame takes room for: what its stream's sequence header
/// says, unless its `av1C` property says otherwise (then the most it could
/// take), or there is no sequence header to read (the most, too).
fn room(coding: Option<Coding>, sequence: Option<Sequence>) -> Room {
    let Some(sequence) = sequence else {
        return MOST_ROOM;
    };
    let room = Room {
        depth: sequence.depth,
        chroma: sequence.chroma,
        film_grain: sequence.film_grain,
    };
    let agrees = coding.is_none_or(|c| {
        let chroma = match (c.monochrome, c.subsampled) {
            (true, _) => Some(Chroma::Grey),
            (false, (true, true)) => Some(Chroma::Quarter),
            (false, (true, false)) => Some(Chroma::Half),
            (false, (false, false)) => Some(Chroma::Full),
            (false, (false, true)) => None,
        };
        c.depth == room.depth && chroma == Some(room.chroma)
    });
    if agrees { room } else { MOST_ROOM }
}

/// The bytes rav1d takes for a frame `size` large: its planes, each padded
/// to a multiple of 128 pixels both ways and its rows spaced as rav1d spaces
/// them, twice over when film grain is put on a copy.
fn frame_bytes(room: Room, (w, h): (u32, u32)) -> u64 {
    let (w, h) = (
        u64::from(w).next_multiple_of(128),
        u64::from(h).next_multiple_of(128),
    );
    // Rows a multiple of 1024 bytes apart get 64 bytes more.
    let spaced = |stride: u64| {
        if stride.is_multiple_of(1024) {
            stride + 64
        } else {
            stride
        }
    };
    let luma_stride = w << u64::from(room.depth > 8);
    let colour = if room.chroma == Chroma::Grey {
        0
    } else {
        let (sx, sy) = room.chroma.shifts();
        2 * spaced(luma_stride >> sx) * (h >> sy)
    };
    let planes = spaced(luma_stride) * h + colour;
    if room.film_grain { planes * 2 } else { planes }
}

/// Where the stored pixels go once the picture is turned and mirrored.
fn placement(avif: &Avif, size: (u32, u32)) -> Placement {
    let properties = &avif.colour.properties;
    Placement::new(size, properties.turns.unwrap_or(0), properties.mirror)
}
