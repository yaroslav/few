//! Text in another encoding than UTF-8, decoded a line at a time for the
//! styler that shows it: the bytes stay as they are, and only a line being
//! shown, searched or styled is decoded.
//!
//! A byte the encoding can't read goes into the decoded line as a
//! [`STAND_IN`], which every styler shows as a byte that isn't UTF-8
//! (`<FF>`); the real byte's digits are then written over the stand-in's.
//! Places in a line's bytes and in the text shown map to each other through
//! the places decoding stands clean at ([`places`]) and the styler's own walk
//! over the decoded line ([`display_places`]).

use std::cell::RefCell;
use std::sync::Arc;

use encoding_rs::{DecoderResult, Encoding};
use few_doc::{Document, Headings, StyledLine, Styler};
use few_format::TextEncoding;
use few_stream::{ByteStore, EncodedStreamDocument, StreamDocument};
use memchr::memchr_iter;

use crate::plain::invalid_marker;

/// What a byte the encoding can't read goes into a decoded line as: never a
/// byte of UTF-8, so every styler shows it as a byte that isn't, `<FF>`,
/// whatever is around it.
pub const STAND_IN: u8 = 0xFF;

/// The most decoded text a thread keeps from one line to the next; more is
/// let go of.
const KEPT: usize = 256 * 1024;

/// A styler for text in another encoding: each line is decoded to UTF-8 (into
/// a thread's own buffer, reused) and styled by `inner`, which reads UTF-8 as
/// it always does. A byte the encoding can't read shows as its marker
/// (`<98>`), as a byte that isn't UTF-8 does.
///
/// A line is decoded on its own: no decoder state goes from one line to the
/// next. The inner styler's state does, as it would over UTF-8.
#[derive(Clone, Copy, Debug)]
pub struct Decoded<S> {
    inner: S,
    encoding: &'static Encoding,
}

impl<S> Decoded<S> {
    /// `inner` over lines in `encoding` (not UTF-8: such lines go to `inner`
    /// itself).
    pub fn new(inner: S, encoding: &'static Encoding) -> Decoded<S> {
        Decoded { inner, encoding }
    }
}

/// A thread's buffers for decoding lines.
struct Scratch {
    /// The line decoded, a stand-in for each byte that is no character's.
    text: Vec<u8>,
    /// Those bytes, in order.
    bad: Vec<u8>,
    /// Where decoding stands clean: (bytes of the line, bytes of `text`).
    places: Vec<(u32, u32)>,
}

impl Scratch {
    const fn new() -> Scratch {
        Scratch {
            text: Vec::new(),
            bad: Vec::new(),
            places: Vec::new(),
        }
    }

    /// Lets go of what a long line grew the buffers to.
    fn trim(&mut self) {
        if self.text.capacity() > KEPT {
            self.text = Vec::new();
        }
        if self.bad.capacity() > KEPT {
            self.bad = Vec::new();
        }
        if self.places.capacity() * size_of::<(u32, u32)>() > KEPT {
            self.places = Vec::new();
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = const { RefCell::new(Scratch::new()) };
}

/// Runs `f` with this thread's buffers (fresh ones if they are in use
/// already).
fn with_scratch<R>(f: impl FnOnce(&mut Scratch) -> R) -> R {
    SCRATCH.with(|cell| match cell.try_borrow_mut() {
        Ok(mut scratch) => {
            let r = f(&mut scratch);
            scratch.trim();
            r
        }
        Err(_) => f(&mut Scratch::new()),
    })
}

/// Decodes `line` from `encoding` into `text` (cleared first): a [`STAND_IN`]
/// for each byte of a sequence the encoding can't read, whose bytes go into
/// `bad` (cleared first), in order. The line is decoded on its own, as if it
/// were all there is.
pub fn decode_line(
    encoding: &'static Encoding,
    line: &[u8],
    text: &mut Vec<u8>,
    bad: &mut Vec<u8>,
) {
    decode(encoding, line, true, text, bad);
}

/// [`decode_line`] for `bytes` cut short of where they end (the first part of
/// a record too long to read whole, the first rows of a file that goes on): a
/// character the cut splits is left out, not shown as malformed.
pub fn decode_part(
    encoding: &'static Encoding,
    bytes: &[u8],
    text: &mut Vec<u8>,
    bad: &mut Vec<u8>,
) {
    decode(encoding, bytes, false, text, bad);
}

/// [`decode_line`]'s work: `last` when `line` is all there is.
fn decode(
    encoding: &'static Encoding,
    line: &[u8],
    last: bool,
    text: &mut Vec<u8>,
    bad: &mut Vec<u8>,
) {
    text.clear();
    bad.clear();
    let mut decoder = encoding.new_decoder_without_bom_handling();
    let room = decoder
        .max_utf8_buffer_length_without_replacement(line.len())
        .unwrap_or(line.len());
    text.resize(room.max(16), 0);
    let (mut read, mut written) = (0, 0);
    loop {
        let (result, r, w) = decoder.decode_to_utf8_without_replacement(
            &line[read..],
            &mut text[written..],
            last,
        );
        read += r;
        written += w;
        match result {
            DecoderResult::InputEmpty => break,
            DecoderResult::OutputFull => {
                let more = text.len() + 16;
                text.resize(text.len() + more, 0);
            }
            DecoderResult::Malformed(len, after) => {
                let len = usize::from(len);
                let start = read - usize::from(after) - len;
                bad.extend_from_slice(&line[start..start + len]);
                if text.len() < written + len + 16 {
                    text.resize(written + len + 16, 0);
                }
                text[written..written + len].fill(STAND_IN);
                written += len;
            }
        }
    }
    text.truncate(written);
}

/// Where decoding `line` from `encoding` stands clean, into `out` (cleared
/// first): `(bytes, decoded)` after each character a byte completes and after
/// each stand-in's malformed bytes, in order, ending with the whole line: the
/// line's first `bytes` bytes decode, as a line of their own, to the first
/// `decoded` bytes of what [`decode_line`] makes of the whole. Bytes that
/// show nothing (an ISO-2022-JP escape) join the character after them, and so
/// do malformed bytes that only the bytes after them told malformed, with
/// those bytes. Fed a byte at a time, so as slow as it is thorough: for one
/// line a user asks about.
pub fn places(
    encoding: &'static Encoding,
    line: &[u8],
    out: &mut Vec<(u32, u32)>,
) {
    places_in(encoding, line, true, out);
}

/// [`places`]' work: `last` when `line` is all there is, else as
/// [`decode_part`] decodes it, the bytes of a character the end cuts short
/// going with the end.
fn places_in(
    encoding: &'static Encoding,
    line: &[u8],
    last: bool,
    out: &mut Vec<(u32, u32)>,
) {
    out.clear();
    let place = |bytes: usize, decoded: usize| {
        (
            u32::try_from(bytes).unwrap_or(u32::MAX),
            u32::try_from(decoded).unwrap_or(u32::MAX),
        )
    };
    let mut decoder = encoding.new_decoder_without_bom_handling();
    // What one byte completes: a few characters at most.
    let mut scratch = [0; 64];
    let (mut read, mut decoded) = (0, 0);
    // Where the bytes end that a decoder read past a malformed sequence (with
    // the byte it was fed then): they told it malformed, and a line ending
    // among them decodes otherwise, so no place lies at the malformed
    // sequence or among them. gb18030 reads `81 30` at the end as one
    // malformed sequence, but `81` alone before `30 81 20`; ISO-2022-JP reads
    // an escape as malformed when another follows at once, but not at the
    // end, and in `ESC $ ESC` reads the first ESC as malformed and holds the
    // second as it gives the `$`.
    let mut read_again = 0;
    for (i, byte) in line.iter().enumerate() {
        let last = last && i + 1 == line.len();
        let mut src = std::slice::from_ref(byte);
        loop {
            let (result, r, w) = decoder.decode_to_utf8_without_replacement(
                src,
                &mut scratch,
                last,
            );
            read += r;
            src = &src[r..];
            decoded += w;
            match result {
                DecoderResult::InputEmpty => {
                    if w > 0 && read > read_again {
                        out.push(place(read, decoded));
                    }
                    break;
                }
                DecoderResult::OutputFull => {}
                DecoderResult::Malformed(len, after) => {
                    let len = usize::from(len);
                    let end = read - usize::from(after);
                    if after > 0 {
                        read_again = i + 1;
                    } else if w > 0 && end - len > read_again {
                        out.push(place(end - len, decoded));
                    }
                    decoded += len;
                    if end > read_again {
                        out.push(place(end, decoded));
                    }
                }
            }
        }
    }
    let whole = place(line.len(), decoded);
    if out.last() != Some(&whole) {
        out.push(whole);
    }
}

/// Walks `line`'s bytes and the text shown of it together, as
/// [`Styler::walk_display`] does, for text in `encoding`: `line` is decoded,
/// `inner_walk` walks the decoded line with the styler that shows it, and
/// each of its places that decoding stands clean at is told to `each` in the
/// line's bytes. Where bytes that show nothing end a line, its last place is
/// after them.
pub fn display_places(
    encoding: &'static Encoding,
    line: &[u8],
    inner_walk: impl FnOnce(&[u8], &mut dyn FnMut(usize, usize) -> bool),
    each: &mut dyn FnMut(usize, usize) -> bool,
) {
    display_places_in(encoding, line, true, inner_walk, each);
}

/// [`display_places`] for bytes cut short of where they end, decoded as
/// [`decode_part`] decodes them: a character the cut splits shows nothing,
/// and its bytes go with the end.
pub fn display_part_places(
    encoding: &'static Encoding,
    bytes: &[u8],
    inner_walk: impl FnOnce(&[u8], &mut dyn FnMut(usize, usize) -> bool),
    each: &mut dyn FnMut(usize, usize) -> bool,
) {
    display_places_in(encoding, bytes, false, inner_walk, each);
}

/// [`display_places`]' work: `last` when `line` is all there is.
fn display_places_in(
    encoding: &'static Encoding,
    line: &[u8],
    last: bool,
    inner_walk: impl FnOnce(&[u8], &mut dyn FnMut(usize, usize) -> bool),
    each: &mut dyn FnMut(usize, usize) -> bool,
) {
    with_scratch(|scratch| {
        decode(encoding, line, last, &mut scratch.text, &mut scratch.bad);
        places_in(encoding, line, last, &mut scratch.places);
        let raw = &scratch.places;
        let mut k = 0;
        let mut told = false;
        inner_walk(&scratch.text, &mut |decoded, shown| {
            told = true;
            let decoded = u32::try_from(decoded).unwrap_or(u32::MAX);
            while k < raw.len() && raw[k].1 < decoded {
                k += 1;
            }
            // The last place decoding reaches this text at.
            while k + 1 < raw.len() && raw[k + 1].1 == decoded {
                k += 1;
            }
            match raw.get(k) {
                Some(&(bytes, at)) if at == decoded => {
                    each(bytes as usize, shown)
                }
                _ => true,
            }
        });
        // A line that decodes to nothing (escapes alone) shows nothing up to
        // its end.
        if !told && !line.is_empty() {
            each(line.len(), 0);
        }
    });
}

/// Where in `shown`, the text `inner` shows of the decoded line `text`, each
/// stand-in shows as a marker of its own (`<FF>`): `found(offset of its
/// digits, which stand-in)`. A stand-in the styler shows as part of something
/// larger (inside an escape sequence, struck over) is left as it shows.
fn stand_in_markers<S: Styler>(
    inner: &S,
    text: &[u8],
    shown: &str,
    mut found: impl FnMut(usize, usize),
) {
    let mut stand_ins = memchr_iter(STAND_IN, text).enumerate().peekable();
    let mut from = (0, 0);
    inner.walk_display(text, &mut |decoded, at| {
        let (start, start_shown) = from;
        from = (decoded, at);
        while stand_ins.next_if(|&(_, i)| i < start).is_some() {}
        if decoded == start + 1
            && let Some(&(k, i)) = stand_ins.peek()
            && i == start
            && shown.get(start_shown..at) == Some("<FF>")
        {
            found(start_shown + 1, k);
        }
        true
    });
}

/// The two hex digits a byte that is no character's shows with.
fn digits(byte: u8) -> [u8; 2] {
    let [_, hi, lo, _] = invalid_marker(byte);
    [hi, lo]
}

impl<S: Styler> Styler for Decoded<S> {
    type State = S::State;

    const CHECKPOINT_STRIDE: Option<u64> = S::CHECKPOINT_STRIDE;

    fn initial(&self) -> S::State {
        self.inner.initial()
    }

    fn advance(&self, line: &[u8], st: &mut S::State) {
        with_scratch(|scratch| {
            decode_line(
                self.encoding,
                line,
                &mut scratch.text,
                &mut scratch.bad,
            );
            self.inner.advance(&scratch.text, st);
        });
    }

    fn style(&self, line: &[u8], st: &mut S::State, out: &mut StyledLine) {
        with_scratch(|scratch| {
            decode_line(
                self.encoding,
                line,
                &mut scratch.text,
                &mut scratch.bad,
            );
            let base = out.text().len();
            self.inner.style(&scratch.text, st, out);
            if scratch.bad.is_empty() {
                return;
            }
            let shown = out.text()[base..].to_owned();
            stand_in_markers(&self.inner, &scratch.text, &shown, |at, k| {
                let digits = digits(scratch.bad[k]);
                let digits = std::str::from_utf8(&digits)
                    .expect("hex digits are ASCII");
                out.replace_ascii(base + at, digits);
            });
        });
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        with_scratch(|scratch| {
            decode_line(
                self.encoding,
                line,
                &mut scratch.text,
                &mut scratch.bad,
            );
            let base = out.len();
            self.inner.plain_text(&scratch.text, out);
            if scratch.bad.is_empty() {
                return;
            }
            let mut patches = Vec::new();
            stand_in_markers(
                &self.inner,
                &scratch.text,
                &out[base..],
                |at, k| {
                    patches.push((base + at, digits(scratch.bad[k])));
                },
            );
            for (at, digits) in patches {
                let digits = std::str::from_utf8(&digits)
                    .expect("hex digits are ASCII");
                out.replace_range(at..at + 2, digits);
            }
        });
    }

    /// The places decoding stands clean at, where `inner`'s walk over the
    /// decoded line has one ([`display_places`]).
    fn walk_display(
        &self,
        line: &[u8],
        each: &mut dyn FnMut(usize, usize) -> bool,
    ) {
        display_places(
            self.encoding,
            line,
            |text, inner_each| self.inner.walk_display(text, inner_each),
            each,
        );
    }
}

/// A document showing `store`'s text, in `encoding`, styled by `styler`:
/// UTF-8 as [`StreamDocument::new`] makes it, any other encoding an
/// [`EncodedStreamDocument`], decoded line by line ([`Decoded`]) with its own
/// line ends. The one choice between them is made here.
pub fn open_text<S: Styler>(
    store: Arc<dyn ByteStore>,
    styler: S,
    encoding: TextEncoding,
) -> Arc<dyn Document> {
    match encoding.line_ends() {
        None => Arc::new(StreamDocument::new(store, styler)),
        Some(ends) => Arc::new(EncodedStreamDocument::new(
            store,
            Decoded::new(styler, encoding.encoding()),
            ends,
        )),
    }
}

/// [`open_text`], the document with `headings` (what a format finds in its
/// text, a manual page's sections), which it gives as [`Document::headings`]
/// and tells when it reads its text anew.
pub fn open_text_with_headings<S: Styler>(
    store: Arc<dyn ByteStore>,
    styler: S,
    encoding: TextEncoding,
    headings: Arc<dyn Headings>,
) -> Arc<dyn Document> {
    match encoding.line_ends() {
        None => Arc::new(
            StreamDocument::new(store, styler).with_headings(headings),
        ),
        Some(ends) => Arc::new(
            EncodedStreamDocument::new(
                store,
                Decoded::new(styler, encoding.encoding()),
                ends,
            )
            .with_headings(headings),
        ),
    }
}
