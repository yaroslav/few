//! AV1 pictures decoded by rav1d, through its dav1d-style C interface.
//!
//! This is the only code that calls rav1d. Everything it opens (the decoder,
//! the data handed to it, the pictures it hands back) is held by a guard that
//! releases it when dropped, on every path, errors included; a picture is
//! always released before its decoder is closed.
//!
//! A panic can't unwind out of rav1d's C interface: it aborts the process.
//! So every call into it runs in [`cannot_unwind`], which lets the panic hook
//! put the terminal back first. A panic on one of rav1d's own threads leaves
//! the decode waiting for good: such panics count as caught (the hook leaves
//! the terminal alone), and the decode runs where it is given up on after a
//! while.
//!
//! What this relies on (the thread name, the two frames in flight, who owns
//! what) was checked against rav1d 1.1.0's source: check it again on any
//! upgrade.

use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::ptr::NonNull;
use std::sync::Once;

use few_doc::cannot_unwind;
use rav1d::Dav1dResult;
use rav1d::include::dav1d::data::Dav1dData;
use rav1d::include::dav1d::dav1d::{
    Dav1dContext, Dav1dLogger, Dav1dSettings,
};
use rav1d::include::dav1d::headers::{
    DAV1D_PIXEL_LAYOUT_I400, DAV1D_PIXEL_LAYOUT_I420,
    DAV1D_PIXEL_LAYOUT_I422, DAV1D_PIXEL_LAYOUT_I444, Dav1dPixelLayout,
    Dav1dSequenceHeader,
};
use rav1d::include::dav1d::picture::Dav1dPicture;
use rav1d::src::lib::{
    dav1d_close, dav1d_data_create, dav1d_data_unref, dav1d_default_settings,
    dav1d_get_picture, dav1d_open, dav1d_parse_sequence_header,
    dav1d_picture_unref, dav1d_send_data,
};

/// What rav1d's own decoding threads are called, numbered after it.
const WORKER_THREADS: &str = "rav1d-worker-";

/// Counts every panic on one of rav1d's own threads as caught: the decode
/// that waits for the thread is given up on at its deadline, so the
/// terminal must be left alone.
pub(crate) fn catch_worker_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| few_doc::catch_panics_on_threads_named(WORKER_THREADS));
}

/// The most threads rav1d decodes a picture with.
const MAX_THREADS: usize = 8;

/// How many threads rav1d decodes with: one per processor, from 2 up to
/// [`MAX_THREADS`]. Never fewer than 2, because rav1d 1.1.0 panics on a
/// frame it can't decode when it decodes one frame at a time (it takes
/// the frame's header away, then reads it to clean up), and a panic can't
/// leave its C interface: it would abort few. With two frames in flight
/// (`max_frame_delay`), such a frame comes back as an error instead.
fn threads() -> i32 {
    let processors =
        std::thread::available_parallelism().map_or(1, usize::from);
    processors.clamp(2, MAX_THREADS) as i32
}

/// Why a picture could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// Its frame has more pixels than it may have.
    TooLarge,
    /// There was no memory for it.
    NoMemory,
    /// Its data is damaged, or holds no picture.
    Undecodable,
}

/// How a frame's two colour planes are sampled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chroma {
    /// None: the frame is grey.
    Grey,
    /// Half as wide and half as tall as the frame (4:2:0).
    Quarter,
    /// Half as wide (4:2:2).
    Half,
    /// One sample a pixel (4:4:4).
    Full,
}

impl Chroma {
    /// How far a pixel's column and row shift right to find its colour
    /// sample.
    pub(crate) fn shifts(self) -> (usize, usize) {
        match self {
            Chroma::Quarter => (1, 1),
            Chroma::Half => (1, 0),
            Chroma::Grey | Chroma::Full => (0, 0),
        }
    }

    fn of(layout: Dav1dPixelLayout) -> Option<Chroma> {
        Some(match layout {
            DAV1D_PIXEL_LAYOUT_I400 => Chroma::Grey,
            DAV1D_PIXEL_LAYOUT_I420 => Chroma::Quarter,
            DAV1D_PIXEL_LAYOUT_I422 => Chroma::Half,
            DAV1D_PIXEL_LAYOUT_I444 => Chroma::Full,
            _ => return None,
        })
    }
}

/// What a stream's sequence header says about the frames it holds.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sequence {
    /// The largest a frame may be.
    pub(crate) max_size: (u32, u32),
    /// Bits per sample: 8, 10 or 12.
    pub(crate) depth: u8,
    pub(crate) chroma: Chroma,
    /// Whether frames carry film grain, which rav1d puts on a copy of the
    /// frame.
    pub(crate) film_grain: bool,
}

/// A decoded frame, its samples borrowed from the decoder.
pub(crate) struct Frame<'a> {
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Bits per sample: 8, 10 or 12.
    pub(crate) depth: u8,
    pub(crate) chroma: Chroma,
    /// The matrix coefficients the stream gives, as ITU-T H.273 numbers them.
    pub(crate) matrix: u16,
    /// Whether samples use their whole range rather than the video range.
    pub(crate) full_range: bool,
    /// The luma plane and the two colour planes (empty for a grey frame).
    pub(crate) planes: Planes<'a>,
}

/// A frame's three planes, 8-bit or (for 10 and 12 bits) 16-bit.
pub(crate) enum Planes<'a> {
    Eight([Plane<'a, u8>; 3]),
    Sixteen([Plane<'a, u16>; 3]),
}

/// One plane of samples, row after row.
pub(crate) struct Plane<'a, T> {
    samples: &'a [T],
    /// Samples from the start of one row to the start of the next.
    stride: usize,
    /// Samples in a row.
    width: usize,
}

impl<'a, T> Plane<'a, T> {
    const EMPTY: Plane<'a, T> = Plane {
        samples: &[],
        stride: 0,
        width: 0,
    };

    /// Row `y`.
    pub(crate) fn row(&self, y: usize) -> &'a [T] {
        let start = y * self.stride;
        &self.samples[start..start + self.width]
    }
}

/// What the sequence header at the start of the stream in `data` says, when
/// `data` holds it whole. `data` may be the start of an item's data, cut
/// anywhere: rav1d is given only the OBUs it holds whole, because it refuses
/// all of them when one runs past the end. A sequence header comes first.
pub(crate) fn sequence(data: &[u8]) -> Option<Sequence> {
    let data = whole_obus(data);
    // rav1d checks its arguments, and says what is wrong on stderr (over
    // the screen); in debug builds it aborts. No data is one such wrong.
    if data.is_empty() {
        return None;
    }
    let start = NonNull::new(data.as_ptr().cast_mut())?;
    let mut header = MaybeUninit::<Dav1dSequenceHeader>::uninit();
    let result = cannot_unwind(|| {
        // SAFETY: `start` and `data.len()` describe `data`, which rav1d only
        // reads; `header` is room for one sequence header, which rav1d
        // writes whole when it returns 0 and leaves alone otherwise.
        unsafe {
            dav1d_parse_sequence_header(
                Some(NonNull::from(&mut header).cast()),
                Some(start),
                data.len(),
            )
        }
    });
    if result.0 != 0 {
        return None;
    }
    // SAFETY: written in full, as rav1d returned 0.
    let header = unsafe { header.assume_init() };
    Some(Sequence {
        max_size: (
            u32::try_from(header.max_width).ok()?,
            u32::try_from(header.max_height).ok()?,
        ),
        depth: match header.hbd {
            0 => 8,
            1 => 10,
            _ => 12,
        },
        chroma: Chroma::of(header.layout)?,
        film_grain: header.film_grain_present != 0,
    })
}

/// The OBUs at the start of `data` that it holds whole: each a header byte,
/// an extension byte when the header says so, its size (a leb128), and that
/// many bytes. The walk stops at the first OBU that runs past the end, has
/// a malformed size, or has none (AVIF's OBUs all have one).
fn whole_obus(data: &[u8]) -> &[u8] {
    let mut end = 0;
    while let Some(next) = obu_end(data, end) {
        end = next;
    }
    &data[..end]
}

/// Where the OBU at `at` in `data` ends, when `data` holds it whole.
fn obu_end(data: &[u8], at: usize) -> Option<usize> {
    let header = *data.get(at)?;
    let has_extension = header & 0b100 != 0;
    let has_size = header & 0b10 != 0;
    if !has_size {
        return None;
    }
    let size_at = at + 1 + usize::from(has_extension);
    let (size, size_len) = leb128(data.get(size_at..)?)?;
    let end =
        (size_at + size_len).checked_add(usize::try_from(size).ok()?)?;
    (end <= data.len()).then_some(end)
}

/// The leb128 number `bytes` starts with, and how many bytes it takes: at
/// most 8, and no more than 32 bits of value, as AV1 allows.
fn leb128(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for (n, &byte) in bytes.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7F) << (7 * n);
        if byte & 0x80 == 0 {
            return (value <= u64::from(u32::MAX)).then_some((value, n + 1));
        }
    }
    None
}

/// Decodes the AV1 picture in `data` (one temporal unit, as an AVIF item
/// holds) and hands its frame to `with`. `data` is let go as soon as the
/// decoder has its own copy. A frame of more than `max_pixels` pixels is
/// refused at its header, before any room is made for it. When the data
/// holds several frames (layers of one picture, each refining the one
/// before), the last is the picture.
pub(crate) fn decode<R>(
    data: Vec<u8>,
    max_pixels: u32,
    with: impl FnOnce(&Frame<'_>) -> R,
) -> Result<R, Failure> {
    // As for `sequence`: rav1d would complain about no data on stderr.
    if data.is_empty() {
        return Err(Failure::Undecodable);
    }
    let decoder = Decoder::open(max_pixels)?;
    let context = decoder.0.ok_or(Failure::Undecodable)?;
    let mut input = Data::copy_of(&data)?;
    drop(data);
    let result = cannot_unwind(|| {
        // SAFETY: `context` is open until `decoder` drops at the end of this
        // function, and `input.0` is a live `Dav1dData` that rav1d may read
        // and write (it takes its own reference to the buffer).
        unsafe {
            dav1d_send_data(Some(context), Some(NonNull::from(&mut input.0)))
        }
    });
    check(result)?;
    let mut last = None;
    // With frames in flight, the first ask after the data only tells the
    // decoder no more is coming; from the second on, it waits for each frame
    // until none is left.
    let mut draining = false;
    loop {
        let mut picture = Picture(Dav1dPicture::default());
        let result = cannot_unwind(|| {
            // SAFETY: `context` is open, and `picture.0` is a live
            // `Dav1dPicture` that rav1d overwrites (with an empty one when it
            // has no picture).
            unsafe {
                dav1d_get_picture(
                    Some(context),
                    Some(NonNull::from(&mut picture.0)),
                )
            }
        });
        match check(result) {
            // The picture before this one, if any, is released here.
            Ok(()) => last = Some(picture),
            Err(Again) if !draining => draining = true,
            Err(Again) => break,
            Err(Failed(failure)) => return Err(failure),
        }
    }
    let picture = last.ok_or(Failure::Undecodable)?;
    let frame = picture.frame()?;
    Ok(with(&frame))
}

/// What a call into rav1d came to, besides success.
enum Outcome {
    /// It needs something else done first; for pictures: it has no more.
    Again,
    Failed(Failure),
}
use Outcome::{Again, Failed};

/// The `errno` numbers rav1d reports failures with.
#[cfg(unix)]
mod errno {
    use rustix::io::Errno;

    pub(super) const EAGAIN: i32 = Errno::AGAIN.raw_os_error();
    pub(super) const ERANGE: i32 = Errno::RANGE.raw_os_error();
    pub(super) const ENOMEM: i32 = Errno::NOMEM.raw_os_error();
}

/// The same numbers on Windows: the C runtime's `errno.h` values, which
/// are what rav1d is built with there (rustix has no C runtime errnos).
#[cfg(windows)]
mod errno {
    pub(super) const EAGAIN: i32 = 11;
    pub(super) const ENOMEM: i32 = 12;
    pub(super) const ERANGE: i32 = 34;
}

/// rav1d reports success as 0 and failure as a negated `errno` value.
fn check(result: Dav1dResult) -> Result<(), Outcome> {
    match -result.0 {
        0 => Ok(()),
        errno::EAGAIN => Err(Again),
        errno::ERANGE => Err(Failed(Failure::TooLarge)),
        errno::ENOMEM => Err(Failed(Failure::NoMemory)),
        _ => Err(Failed(Failure::Undecodable)),
    }
}

impl From<Outcome> for Failure {
    fn from(outcome: Outcome) -> Failure {
        match outcome {
            Again => Failure::Undecodable,
            Failed(failure) => failure,
        }
    }
}

/// An open decoder, closed when dropped.
struct Decoder(Option<Dav1dContext>);

impl Decoder {
    fn open(max_pixels: u32) -> Result<Decoder, Failure> {
        let mut settings = MaybeUninit::<Dav1dSettings>::uninit();
        cannot_unwind(|| {
            // SAFETY: rav1d writes a whole `Dav1dSettings` to the room it is
            // given, which `settings` is.
            unsafe {
                dav1d_default_settings(NonNull::from(&mut settings).cast())
            }
        });
        // SAFETY: written in full just above.
        let mut settings = unsafe { settings.assume_init() };
        settings.n_threads = threads();
        // Two frames in flight, not one: see `threads`.
        settings.max_frame_delay = 2;
        // Film grain is part of how the picture looks.
        settings.apply_grain = 1;
        // Of a picture in spatial layers, only the largest.
        settings.all_layers = 0;
        settings.frame_size_limit = max_pixels;
        // SAFETY: with no callback, the logger calls nothing. Without it,
        // rav1d would write its complaints over the screen.
        settings.logger = unsafe { Dav1dLogger::new(None, None) };
        let mut decoder = Decoder(None);
        let result = cannot_unwind(|| {
            // SAFETY: both pointers point to live values of the types rav1d
            // expects: it reads `settings` and writes the context it opens
            // (or `None`) to `decoder.0`.
            unsafe {
                dav1d_open(
                    Some(NonNull::from(&mut decoder.0)),
                    Some(NonNull::from(&mut settings)),
                )
            }
        });
        check(result)?;
        Ok(decoder)
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        cannot_unwind(|| {
            // SAFETY: `self.0` is `None` or a context from `dav1d_open` that
            // nothing has closed; rav1d closes it and sets `self.0` to
            // `None`. Every picture from it was released before: pictures
            // are guarded by values made after the decoder, which drop
            // first.
            unsafe { dav1d_close(Some(NonNull::from(&mut self.0))) }
        });
    }
}

/// Data for the decoder in a buffer of rav1d's, released when dropped.
struct Data(Dav1dData);

impl Data {
    fn copy_of(bytes: &[u8]) -> Result<Data, Failure> {
        let mut data = Data(Dav1dData::default());
        let buffer = cannot_unwind(|| {
            // SAFETY: `data.0` is a live, empty `Dav1dData`; rav1d replaces
            // it with a new buffer of `bytes.len()` bytes and returns the
            // buffer's start, or null when it could not make one.
            unsafe {
                dav1d_data_create(
                    Some(NonNull::from(&mut data.0)),
                    bytes.len(),
                )
            }
        });
        let buffer = NonNull::new(buffer).ok_or(Failure::NoMemory)?;
        // SAFETY: the buffer is `bytes.len()` bytes long, writable, and new,
        // so it doesn't overlap `bytes`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                buffer.as_ptr(),
                bytes.len(),
            )
        };
        Ok(data)
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        cannot_unwind(|| {
            // SAFETY: `self.0` is empty or holds a buffer from
            // `dav1d_data_create`; this releases our reference to it (the
            // decoder keeps its own while it needs the data).
            unsafe { dav1d_data_unref(Some(NonNull::from(&mut self.0))) }
        });
    }
}

/// A picture from the decoder, released when dropped.
struct Picture(Dav1dPicture);

impl Drop for Picture {
    fn drop(&mut self) {
        cannot_unwind(|| {
            // SAFETY: `self.0` is empty or a picture from
            // `dav1d_get_picture`, not yet released.
            unsafe { dav1d_picture_unref(Some(NonNull::from(&mut self.0))) }
        });
    }
}

impl Picture {
    /// The picture's samples, borrowed for as long as the picture lives.
    fn frame(&self) -> Result<Frame<'_>, Failure> {
        let p = &self.0;
        let width =
            usize::try_from(p.p.w).map_err(|_| Failure::Undecodable)?;
        let height =
            usize::try_from(p.p.h).map_err(|_| Failure::Undecodable)?;
        if width == 0 || height == 0 {
            return Err(Failure::Undecodable);
        }
        let chroma = Chroma::of(p.p.layout).ok_or(Failure::Undecodable)?;
        let depth = match p.p.bpc {
            8 => 8,
            10 => 10,
            12 => 12,
            _ => return Err(Failure::Undecodable),
        };
        let header = p.seq_hdr.map(|header| {
            // SAFETY: a picture from `dav1d_get_picture` points to the
            // sequence header it was decoded with, which it keeps alive.
            unsafe { header.as_ref() }
        });
        let (matrix, full_range) = header.map_or((2, false), |h| {
            (u16::try_from(h.mtrx).unwrap_or(2), h.color_range != 0)
        });
        let (sx, sy) = chroma.shifts();
        let chroma_size = ((width + sx) >> sx, (height + sy) >> sy);
        let planes = if depth == 8 {
            Planes::Eight(self.planes(
                chroma,
                (width, height),
                chroma_size,
            )?)
        } else {
            Planes::Sixteen(self.planes(
                chroma,
                (width, height),
                chroma_size,
            )?)
        };
        Ok(Frame {
            width: width as u32,
            height: height as u32,
            depth,
            chroma,
            matrix,
            full_range,
            planes,
        })
    }

    fn planes<T>(
        &self,
        chroma: Chroma,
        (width, height): (usize, usize),
        (chroma_width, chroma_height): (usize, usize),
    ) -> Result<[Plane<'_, T>; 3], Failure> {
        let p = &self.0;
        // SAFETY: the luma pointer and stride are the picture's, for a plane
        // of the picture's size, with samples of `T` (one byte at 8 bits, two
        // above); the picture keeps it alive while it is borrowed.
        let luma = unsafe { plane(p.data[0], p.stride[0], width, height) }?;
        if chroma == Chroma::Grey {
            return Ok([luma, Plane::EMPTY, Plane::EMPTY]);
        }
        // SAFETY: as for luma, for the first colour plane: the picture's
        // pointer, its colour planes' shared stride, and the subsampled size.
        let u = unsafe {
            plane(p.data[1], p.stride[1], chroma_width, chroma_height)
        }?;
        // SAFETY: as for the first colour plane, for the second.
        let v = unsafe {
            plane(p.data[2], p.stride[1], chroma_width, chroma_height)
        }?;
        Ok([luma, u, v])
    }
}

/// The plane at `data` of `rows` rows of `width` samples of `T`, each row
/// `stride` bytes after the one before.
///
/// # Safety
/// `data`, when not null, must point to such a plane, aligned for `T` and
/// alive and unchanged for `'a`.
unsafe fn plane<'a, T>(
    data: Option<NonNull<c_void>>,
    stride: isize,
    width: usize,
    rows: usize,
) -> Result<Plane<'a, T>, Failure> {
    let data = data.ok_or(Failure::Undecodable)?;
    let size = size_of::<T>();
    let stride = usize::try_from(stride).map_err(|_| Failure::Undecodable)?;
    if stride % size != 0 || stride / size < width || rows == 0 {
        return Err(Failure::Undecodable);
    }
    let stride = stride / size;
    // Up to the end of the last row's samples, not of its padding.
    let len = stride * (rows - 1) + width;
    // SAFETY: the caller promises `len` samples of `T` there.
    let samples =
        unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<T>(), len) };
    Ok(Plane {
        samples,
        stride,
        width,
    })
}
