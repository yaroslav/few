//! Compressed streams unpacked: the tools' own output, damaged and cut-short
//! streams, and any bytes after a signature.
//!
//! The fixtures are `notes.txt` (made-up notes) compressed by the tools
//! themselves (Apple gzip 487, bzip2 1.0.8, xz 5.8.4, zstd and pzstd 1.5.7,
//! lz4 1.10.0), in `tests/fixtures`:
//!
//! ```sh
//! gzip -n -c notes.txt > notes.txt.gz
//! bzip2 -c notes.txt > notes.txt.bz2
//! xz -c notes.txt > notes.txt.xz
//! xz --format=lzma -c notes.txt > notes.txt.lzma
//! zstd -q -c notes.txt > notes.txt.zst
//! lz4 -q -c notes.txt > notes.txt.lz4
//! for e in gz bz2 xz zst lz4; do
//!   cat notes.txt.$e notes.txt.$e > twice.txt.$e
//! done
//! pzstd -q -p 2 -c notes.txt > pzstd.txt.zst   # a skippable frame first
//! lz4 -q -l -c notes.txt > legacy.txt.lz4      # the legacy frame format
//! ```

use std::io::{self, Read, Write};
use std::num::NonZeroU64;
use std::panic;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once, mpsc};
use std::thread;
use std::time::Duration;

use few_unpack::{Compression, Sniff, Sniffing, Unpacker, Unpacking};
use proptest::prelude::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Each format's fixture of `notes.txt`.
const FORMATS: [(&str, Compression); 6] = [
    ("notes.txt.gz", Compression::Gzip),
    ("notes.txt.bz2", Compression::Bzip2),
    ("notes.txt.xz", Compression::Xz),
    ("notes.txt.lzma", Compression::Lzma),
    ("notes.txt.zst", Compression::Zstd),
    ("notes.txt.lz4", Compression::Lz4),
];

/// Bytes given at most `most` a read, as a pipe may give them, then `then`.
struct Pieces {
    bytes: Vec<u8>,
    at: usize,
    most: usize,
    then: Option<io::Error>,
}

fn pieces(bytes: &[u8], most: usize) -> Pieces {
    Pieces {
        bytes: bytes.to_vec(),
        at: 0,
        most,
        then: None,
    }
}

impl Read for Pieces {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.bytes.len() {
            return self.then.take().map_or(Ok(0), Err);
        }
        let n = buf.len().min(self.most).min(self.bytes.len() - self.at);
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Everything `reader` gives, and the error it stopped at, if any.
fn read_all(mut reader: impl Read) -> (Vec<u8>, Option<io::Error>) {
    let mut out = Vec::new();
    let mut buf = vec![0; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return (out, None),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) => return (out, Some(e)),
        }
    }
}

#[test]
fn every_fixture_unpacks_to_its_text_and_is_named_by_its_first_bytes() {
    let text = fixture("notes.txt");
    let fixtures = [
        ("notes.txt.gz", Compression::Gzip, 1),
        ("notes.txt.bz2", Compression::Bzip2, 1),
        ("notes.txt.xz", Compression::Xz, 1),
        ("notes.txt.lzma", Compression::Lzma, 1),
        ("notes.txt.zst", Compression::Zstd, 1),
        ("notes.txt.lz4", Compression::Lz4, 1),
        ("twice.txt.gz", Compression::Gzip, 2),
        ("twice.txt.bz2", Compression::Bzip2, 2),
        ("twice.txt.xz", Compression::Xz, 2),
        ("twice.txt.zst", Compression::Zstd, 2),
        ("twice.txt.lz4", Compression::Lz4, 2),
        ("pzstd.txt.zst", Compression::Zstd, 1),
        ("legacy.txt.lz4", Compression::Lz4, 1),
    ];
    for (name, kind, copies) in fixtures {
        let bytes = fixture(name);
        assert_eq!(
            Compression::sniff(&bytes, false),
            Sniff::Is(kind),
            "{name}"
        );
        assert_eq!(Compression::of(&bytes), Some(kind), "{name}");
        // A byte at a time, a little at a time, and all at once.
        for most in [1, 1 << 20] {
            let told = Arc::new(Unpacking::default());
            let (out, error) = read_all(Sniffing::new(
                pieces(&bytes, most),
                Arc::clone(&told),
            ));
            assert!(
                error.is_none(),
                "{name} sniffed in pieces of {most}: {error:?}"
            );
            assert!(
                out == text.repeat(copies),
                "{name} sniffed in pieces of {most} unpacked to something \
                 else"
            );
            assert_eq!(told.kind(), Some(kind), "{name} sniffed");
            assert_eq!(
                told.taken(),
                bytes.len() as u64,
                "{name} in pieces of {most}"
            );
        }
    }

    assert_eq!(Compression::sniff(&text, true), Sniff::Not);
    for most in [1, 1 << 20] {
        let told = Arc::new(Unpacking::default());
        let (out, error) =
            read_all(Sniffing::new(pieces(&text, most), Arc::clone(&told)));
        assert!(
            error.is_none() && out == text,
            "notes.txt passes through unchanged"
        );
        assert_eq!(told.kind(), None);
    }
}

/// How a stream read should end.
#[derive(Debug)]
enum Ends {
    /// With all of the text and no error.
    WithTheText,
    CutShort,
    Damaged,
    NeedingTooMuchMemory,
    /// With the source's own error.
    AsTheSourceFailed,
}

impl Ends {
    /// What the read after the text says, for `kind`.
    fn said(&self, kind: Compression) -> Option<(io::ErrorKind, String)> {
        let name = kind.name();
        match self {
            Ends::WithTheText => None,
            Ends::CutShort => Some((
                io::ErrorKind::UnexpectedEof,
                format!("the {name} data is cut short"),
            )),
            Ends::Damaged => Some((
                io::ErrorKind::InvalidData,
                format!("the {name} data is damaged"),
            )),
            Ends::NeedingTooMuchMemory => Some((
                io::ErrorKind::OutOfMemory,
                format!("the {name} data needs too much memory"),
            )),
            Ends::AsTheSourceFailed => {
                Some((io::ErrorKind::Other, "the cable came out".into()))
            }
        }
    }
}

/// `whole` with its xz block header's dictionary made 1.5 GiB, its check sum
/// made again.
fn xz_asking_for_a_large_dictionary(mut whole: Vec<u8>) -> Vec<u8> {
    // After the 12-byte stream header: the block header's size in 4-byte
    // units, less one; in it, the LZMA2 filter (0x21) with one property byte.
    let size = (usize::from(whole[12]) + 1) * 4;
    let header = 12..12 + size;
    let filter = whole[header.clone()]
        .windows(2)
        .position(|pair| pair == [0x21, 0x01])
        .expect("an LZMA2 filter");
    // (2 | 1) << (37 / 2 + 11) bytes.
    whole[12 + filter + 2] = 37;
    let mut crc = flate2::Crc::new();
    crc.update(&whole[header.start..header.end - 4]);
    whole[header.end - 4..header.end]
        .copy_from_slice(&crc.sum().to_le_bytes());
    whole
}

/// All of a source's bytes in one read.
const AT_ONCE: usize = 1 << 20;

#[test]
fn a_stream_cut_short_and_a_damaged_one_say_which() {
    let text = fixture("notes.txt");
    let mut rows = Vec::new();
    let mut row = |row: String, kind, bytes: &[u8], ends| {
        let mut source = pieces(bytes, AT_ONCE);
        if let Ends::AsTheSourceFailed = ends {
            source.then = Some(io::Error::other("the cable came out"));
        }
        rows.push((row, kind, source, ends));
    };
    for (name, kind) in FORMATS {
        let whole = fixture(name);
        let half = whole.len() / 2;
        let short = &whole[..whole.len() - 1];
        row(
            format!("{name} one byte short"),
            kind,
            short,
            Ends::CutShort,
        );
        let mut flipped = whole.clone();
        flipped[half..half + 16]
            .iter_mut()
            .for_each(|byte| *byte ^= 0x5A);
        let named = format!("{name} with 16 bytes flipped in the middle");
        row(named, kind, &flipped, Ends::Damaged);
        // Its check sum, or (bzip2) the end of it; lzma has none.
        if kind != Compression::Lzma {
            let mut last = whole.clone();
            *last.last_mut().unwrap() ^= 0xFF;
            row(
                format!("{name} with its last byte flipped"),
                kind,
                &last,
                Ends::Damaged,
            );
        }
        // Bytes that start no other member, as `gzip -d` ignores them.
        let trailed = [whole.clone(), b"GARBAGE\n".to_vec()].concat();
        row(
            format!("{name} and other bytes after it"),
            kind,
            &trailed,
            Ends::WithTheText,
        );
        let named = format!("{name} whose source fails half way");
        row(named, kind, &whole[..half], Ends::AsTheSourceFailed);
    }

    // Headers asking for more memory than few gives a decoder.
    let window = [0x28, 0xB5, 0x2F, 0xFD, 0x00, 0xA8, 0, 0, 0, 0];
    let named = "zstd asking for a 2 GiB window".into();
    row(
        named,
        Compression::Zstd,
        &window,
        Ends::NeedingTooMuchMemory,
    );
    let xz = xz_asking_for_a_large_dictionary(fixture("notes.txt.xz"));
    let named = "xz asking for a 1.5 GiB dictionary".into();
    row(named, Compression::Xz, &xz, Ends::NeedingTooMuchMemory);
    let mut lzma = fixture("notes.txt.lzma");
    lzma[1..5].copy_from_slice(&0x6000_0000u32.to_le_bytes());
    let named = "lzma asking for a 1.5 GiB dictionary".into();
    row(named, Compression::Lzma, &lzma, Ends::NeedingTooMuchMemory);
    // An lz4 block claiming 2 GiB, past the frame's own most.
    let lz4 = fixture("notes.txt.lz4");
    let mut huge = lz4.clone();
    huge[7..11].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
    row(
        "lz4 with a block claiming 2 GiB".into(),
        Compression::Lz4,
        &huge,
        Ends::Damaged,
    );
    // Cut where its last block ends, before the frame's end mark and check
    // sum: lz4 alone would take that for a whole frame.
    let block_end = &lz4[..lz4.len() - 8];
    row(
        "lz4 cut where a block ends".into(),
        Compression::Lz4,
        block_end,
        Ends::CutShort,
    );

    for (row, kind, source, ends) in rows {
        let mut unpacker = Unpacker::new(kind, source, Arc::default());
        // What came before the error, then the error, from the next read.
        let head = unpacker.head(AT_ONCE);
        let mut buf = [0; 64];
        let said = unpacker
            .read(&mut buf)
            .err()
            .map(|e| (e.kind(), e.to_string()));
        assert_eq!(said, ends.said(kind), "{row}");
        match ends {
            Ends::WithTheText => assert!(head == text, "{row}: not the text"),
            Ends::CutShort | Ends::AsTheSourceFailed => {
                assert!(
                    text.starts_with(&head),
                    "{row}: what came is not the text's start"
                );
            }
            Ends::Damaged | Ends::NeedingTooMuchMemory => {}
        }
        assert_eq!(
            unpacker.read(&mut buf).ok(),
            Some(0),
            "{row}: something after the end"
        );
    }
}

/// Bytes for a decoder: a stream garbled after a valid start, or one cut
/// short.
#[derive(Debug, Clone)]
enum Case {
    /// The first `kept` bytes of a format's fixture (its signature at least),
    /// then `tail`, read through [`Sniffing`].
    Garbled {
        format: usize,
        kept: usize,
        tail: Vec<u8>,
        most: usize,
    },
    /// `text` packed by the format's encoder, then cut as `at` says.
    Cut {
        format: usize,
        text: Vec<u8>,
        at: At,
        most: usize,
    },
}

/// Where a packed stream is cut.
#[derive(Debug, Clone)]
enum At {
    /// Nowhere.
    Whole,
    /// At a share of its length.
    Share(f64),
    /// This many bytes before its end, where the end marks and check sums
    /// are.
    Back(usize),
}

impl At {
    fn of(&self, length: usize) -> usize {
        match *self {
            At::Whole => length,
            At::Share(share) => (length as f64 * share) as usize,
            At::Back(back) => length.saturating_sub(back),
        }
    }
}

/// Each format's signature length: what [`Case::Garbled`] keeps at least.
const SIGNATURES: [usize; 6] = [3, 10, 6, 13, 4, 4];

fn packed(kind: Compression, text: &[u8]) -> Vec<u8> {
    match kind {
        Compression::Gzip => {
            let mut encoder = flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            );
            encoder.write_all(text).unwrap();
            encoder.finish().unwrap()
        }
        Compression::Bzip2 => {
            let mut encoder = bzip2::write::BzEncoder::new(
                Vec::new(),
                bzip2::Compression::fast(),
            );
            encoder.write_all(text).unwrap();
            encoder.finish().unwrap()
        }
        Compression::Xz => {
            // Small blocks, so a stream of a few KiB has several.
            let mut options = lzma_rust2::XzOptions::with_preset(1);
            options.lzma_options.dict_size = lzma_rust2::DICT_SIZE_MIN;
            options.set_block_size(NonZeroU64::new(4096));
            let mut encoder =
                lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
            encoder.write_all(text).unwrap();
            encoder.finish().unwrap()
        }
        Compression::Lzma => {
            let options = lzma_rust2::LzmaOptions::with_preset(1);
            let mut encoder = lzma_rust2::LzmaWriter::new_use_header(
                Vec::new(),
                &options,
                None,
            )
            .unwrap();
            encoder.write_all(text).unwrap();
            encoder.finish().unwrap()
        }
        Compression::Zstd => ruzstd::encoding::compress_to_vec(
            text,
            ruzstd::encoding::CompressionLevel::Fastest,
        ),
        Compression::Lz4 => {
            let info = lz4_flex::frame::FrameInfo::new()
                .block_size(lz4_flex::frame::BlockSize::Max64KB)
                .content_checksum(true);
            let mut encoder = lz4_flex::frame::FrameEncoder::with_frame_info(
                info,
                Vec::new(),
            );
            encoder.write_all(text).unwrap();
            encoder.finish().unwrap()
        }
    }
}

/// Panics on the reading threads, caught or not.
static PANICS: AtomicUsize = AtomicUsize::new(0);
const READER: &str = "unpacking";

/// What `read` gives, read on a thread of its own, unless it panicked or took
/// longer than a while.
fn within_a_while(
    read: impl FnOnce() -> (Vec<u8>, Option<io::Error>) + Send + 'static,
) -> Result<(Vec<u8>, Option<io::Error>), &'static str> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if thread::current().name() == Some(READER) {
                PANICS.fetch_add(1, Ordering::Relaxed);
            }
            previous(info);
        }));
    });
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name(READER.into())
        .spawn(move || {
            let _ = sender.send(read());
        })
        .unwrap();
    receiver
        .recv_timeout(Duration::from_secs(20))
        .map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => "took more than a while",
            mpsc::RecvTimeoutError::Disconnected => "panicked",
        })
}

fn case() -> impl Strategy<Value = Case> {
    let most = prop_oneof![1usize..=9, 1usize..=70_000];
    let garbled = (
        0..FORMATS.len(),
        any::<prop::sample::Index>(),
        prop::collection::vec(any::<u8>(), 0..4096),
        most.clone(),
    )
        .prop_map(|(format, kept, tail, most)| {
            let length = fixture(FORMATS[format].0).len();
            let kept = SIGNATURES[format]
                + kept.index(length - SIGNATURES[format] + 1);
            Case::Garbled {
                format,
                kept,
                tail,
                most,
            }
        });
    // Runs of a few letters, which pack well, or any bytes, which don't.
    let runs = prop::collection::vec((b'a'..b'h', 1usize..40), 0..400)
        .prop_map(|runs| {
            runs.into_iter()
                .flat_map(|(letter, n)| std::iter::repeat_n(letter, n))
                .collect()
        });
    let text = prop_oneof![runs, prop::collection::vec(any::<u8>(), 0..3000)];
    let at = prop_oneof![
        Just(At::Whole),
        (0.0..1.0).prop_map(At::Share),
        (1usize..=24).prop_map(At::Back)
    ];
    let cut = (0..FORMATS.len(), text, at, most).prop_map(
        |(format, text, at, most)| Case::Cut {
            format,
            text,
            at,
            most,
        },
    );
    prop_oneof![garbled, cut]
}

proptest! {
    #[test]
    fn any_bytes_after_a_signature_end_without_a_panic(case in case()) {
        PANICS.store(0, Ordering::Relaxed);
        match case {
            Case::Garbled {
                format,
                kept,
                tail,
                most,
            } => {
                let (name, kind) = FORMATS[format];
                let bytes = [&fixture(name)[..kept], &tail].concat();
                let told = Arc::new(Unpacking::default());
                let read = within_a_while({
                    let told = Arc::clone(&told);
                    move || {
                        read_all(Sniffing::new(pieces(&bytes, most), told))
                    }
                });
                let failed = |why| {
                    TestCaseError::fail(format!("{name} garbled: {why}"))
                };
                let (_, error) = read.map_err(failed)?;
                prop_assert_eq!(told.kind(), Some(kind));
                if let Some(error) = error {
                    let name = kind.name();
                    let worded = [
                        format!("the {name} data is cut short"),
                        format!("the {name} data is damaged"),
                        format!("the {name} data needs too much memory"),
                    ];
                    prop_assert!(
                        worded.contains(&error.to_string()),
                        "{error}"
                    );
                }
            }
            Case::Cut {
                format,
                text,
                at,
                most,
            } => {
                let kind = FORMATS[format].1;
                let whole = packed(kind, &text);
                let cut = at.of(whole.len());
                let bytes = whole[..cut].to_vec();
                let read = within_a_while(move || {
                    read_all(Unpacker::new(
                        kind,
                        pieces(&bytes, most),
                        Arc::default(),
                    ))
                });
                let place =
                    format!("{kind:?} cut at {cut} of {}", whole.len());
                let failed =
                    |why| TestCaseError::fail(format!("{place}: {why}"));
                let (out, error) = read.map_err(failed)?;
                prop_assert!(
                    text.starts_with(&out),
                    "{place}: not the text's start"
                );
                if cut == whole.len() {
                    prop_assert!(
                        error.is_none() && out == text,
                        "{place}: {error:?}"
                    );
                } else {
                    let said = error.map(|e| e.to_string());
                    let cut_short =
                        format!("the {} data is cut short", kind.name());
                    prop_assert_eq!(said, Some(cut_short), "{}", place);
                }
            }
        }
        prop_assert_eq!(
            PANICS.load(Ordering::Relaxed),
            0,
            "a decoder panicked"
        );
    }
}
