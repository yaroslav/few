//! Pictures that come as a stream of bytes (standard input) rather than as
//! a file: once all of them are in, they show exactly as the same bytes in
//! a file do. So does a picture fetched from where another format keeps it
//! (a book's), holding nothing of it between drawings. A picture another
//! format names (a page's) is read only from a regular file.

mod common;

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use common::*;
use few_doc::{Document, Refresh};
use few_fmt_image::{Fetch, ImageFormat, picture_fetched, picture_from_file};
use few_format::{Format, Input, OpenCx, OpenError};
use few_stream::ByteStore;
use flate2::Compression;
use flate2::write::GzEncoder;

/// The most a stream may bring for a picture.
const MOST: u64 = 256 * 1024 * 1024;

fn stream(store: Arc<dyn ByteStore>) -> Input {
    Input::Stream {
        store,
        name: "stdin".to_owned(),
        hint: None,
    }
}

/// `bytes` opened from a file in `scratch`. The file has no extension:
/// standard input has no name to tell a format by either.
fn from_file(
    scratch: &Scratch,
    bytes: &[u8],
) -> Result<Arc<dyn Document>, OpenError> {
    open(&scratch.file("picture", bytes))
}

/// What a document shows: the picture's format, size and length, and its
/// pixels drawn at its own size and at a quarter of it.
type Shown = (&'static str, (u32, u32), u64, Vec<u8>, Vec<u8>);

fn shown(doc: &dyn Document) -> Shown {
    let image = image_of(doc);
    let (w, h) = image.source.size_px();
    let draw = |size| image.source.render(size).map(|p| p.pixels);
    (
        image.source.format(),
        (w, h),
        doc.len_bytes(),
        draw((w, h)).unwrap_or_else(|e| panic!("{e}")),
        draw((w.div_ceil(2), h.div_ceil(2)))
            .unwrap_or_else(|e| panic!("{e}")),
    )
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(bytes).unwrap();
    gz.finish().unwrap()
}

/// Red, green, blue and yellow quadrants, 40×20, drawn as vectors.
const SVG_QUADRANTS: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                             width=\"40\" height=\"20\">\
    <rect width=\"20\" height=\"10\" fill=\"#f00\"/>\
    <rect x=\"20\" width=\"20\" height=\"10\" fill=\"#0f0\"/>\
    <rect y=\"10\" width=\"20\" height=\"10\" fill=\"#00f\"/>\
    <rect x=\"20\" y=\"10\" width=\"20\" height=\"10\" fill=\"#ff0\"/></svg>";

/// Two by two pixels: red and green, then green and red.
const XPM: &str = "/* XPM */\nstatic char *x[] = {\n\"2 2 2 1\",\n\
                   \"r c #FF0000\",\n\
    \"g c #00FF00\",\n\"rg\",\n\"gr\"\n};\n";

/// A picture of each kind few reads, by its format name.
fn pictures() -> Vec<(&'static str, Vec<u8>)> {
    let fixture = |name| std::fs::read(fixture(name)).unwrap();
    vec![
        ("PNG", fixture("quadrants.png")),
        ("JPEG", fixture("quadrants.jpg")),
        // Turned as its EXIF data says.
        ("JPEG", fixture("rotated.jpg")),
        ("SVG", SVG_QUADRANTS.as_bytes().to_vec()),
        ("SVG", gzip(SVG_QUADRANTS.as_bytes())),
        ("AVIF", fixture("alpha.avif")),
        ("PSD", fixture("quadrants-rle.psd")),
        ("PCX", fixture("quadrants-256.pcx")),
        ("XPM", XPM.as_bytes().to_vec()),
        ("JPEG XL", fixture("quadrants-container.jxl")),
        ("JPEG 2000", fixture("quadrants.jp2")),
        // Camera RAW files, shown through their previews: found by their
        // DNG tag, or their own header.
        ("DNG preview", raw::dng(&raw::quadrants(), Some(6))),
        (
            "RAF preview",
            raw::raf(&raw::with_orientation(&raw::quadrants(), 3)),
        ),
        // HEIC where a decoder for it is built: the system's (macOS), or
        // heic-rs (the `heic` feature).
        #[cfg(any(feature = "heic", target_os = "macos"))]
        ("HEIC", fixture("quadrants-grid.heic")),
    ]
}

#[test]
fn a_picture_from_memory_shows_as_the_same_file_does() {
    for (format, bytes) in pictures() {
        let scratch = Scratch::new();
        let file = shown(&*from_file(&scratch, &bytes).unwrap());
        let doc = open_from_memory(&bytes)
            .unwrap_or_else(|e| panic!("{format}: {e}"));
        let memory = shown(&*doc);
        let about = |s: &Shown| (s.0, s.1, s.2);
        assert_eq!(about(&memory), (format, file.1, bytes.len() as u64));
        assert!(memory == file, "{format}: other pixels from memory");
        // Drawn again, it reads its bytes again, as a file is read again.
        assert!(shown(&*doc) == file, "{format}: drawn twice");

        // Fetched where it is kept each time it is read: told from its first
        // bytes, drawn the same, and nothing fetched held once a drawing is
        // done.
        let kept: Arc<[u8]> = bytes.clone().into();
        let whole = Arc::new(AtomicUsize::new(0));
        let fetch: Fetch = {
            let (kept, whole) = (Arc::clone(&kept), Arc::clone(&whole));
            Arc::new(move |first: Option<u64>| match first {
                Some(n) => Ok(kept[..kept.len().min(n as usize)].into()),
                None => {
                    whole.fetch_add(1, Ordering::Relaxed);
                    Ok(Arc::clone(&kept))
                }
            })
        };
        let source =
            picture_fetched(fetch, bytes.len() as u64, "picture".as_ref())
                .unwrap_or_else(|e| panic!("{format}: {e}"));
        assert_eq!(
            whole.load(Ordering::Relaxed),
            0,
            "{format}: fetched whole"
        );
        let (w, h) = source.size_px();
        assert_eq!((source.format(), (w, h)), (format, file.1));
        let draw = |size| source.render(size).map(|p| p.pixels).unwrap();
        assert!(draw((w, h)) == file.3, "{format}: other pixels fetched");
        assert!(draw((w.div_ceil(2), h.div_ceil(2))) == file.4, "{format}");
        assert_eq!(Arc::strong_count(&kept), 2, "{format}: a fetch held");
    }
}

#[test]
fn a_stream_another_format_names_or_larger_than_a_picture_may_be_is_refused()
{
    let scratch = Scratch::new();
    let present = scratch.file(
        "present.png",
        &std::fs::read(fixture("quadrants.png")).unwrap(),
    );
    let folder = present.parent().unwrap().to_path_buf();
    let reason = |path: PathBuf| {
        // On a thread, so that a file whose reading never ends fails the
        // test instead of holding it.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(picture_from_file(&path).err().map(|e| e.0));
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("refused at once")
    };
    assert_eq!(reason(present), None);
    let missing = folder.join("missing.png");
    let gone =
        few_stream::io_reason(&std::fs::metadata(&missing).unwrap_err());
    assert_eq!(reason(missing), Some(gone));
    assert_eq!(
        reason(folder.clone()),
        Some("not a regular file".to_owned())
    );
    // A pipe nothing writes to would never end.
    #[cfg(unix)]
    {
        let pipe = folder.join("pipe.png");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success());
        assert_eq!(reason(pipe), Some("not a regular file".to_owned()));
    }

    {
        let png = std::fs::read(fixture("quadrants.png")).unwrap();
        // Claims that could never be held: nothing is read, let alone kept.
        for len in [MOST + 1, u64::MAX] {
            let (opened, reads) = opened(Claiming::new(len, png.clone()));
            assert_eq!(refusal(opened), "too large to show", "{len} bytes");
            assert_eq!(reads, 0, "{len} bytes");
        }
        // At the limit it is read, and the picture at its start shows.
        let (opened, _) = opened(Claiming::new(MOST, png));
        let doc = opened.unwrap();
        assert_eq!(image_of(&*doc).source.size_px(), (64, 32));
        assert_eq!(doc.len_bytes(), MOST);
    }
}

/// A store that says it holds `len` bytes: `head`, then zeros. Counts the
/// reads made of it.
struct Claiming {
    len: u64,
    head: Vec<u8>,
    complete: bool,
    reads: AtomicUsize,
}

impl Claiming {
    fn new(len: u64, head: Vec<u8>) -> Claiming {
        Claiming {
            len,
            head,
            complete: true,
            reads: AtomicUsize::new(0),
        }
    }
}

impl ByteStore for Claiming {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let n = buf.len().min(self.len.saturating_sub(offset) as usize);
        let head = self.head.get(offset as usize..).unwrap_or_default();
        let from_head = head.len().min(n);
        buf[..from_head].copy_from_slice(&head[..from_head]);
        buf[from_head..n].fill(0);
        Ok(n)
    }

    fn refresh(&self) -> io::Result<Refresh> {
        Ok(Refresh::Unchanged)
    }

    fn is_complete(&self) -> bool {
        self.complete
    }
}

/// What opening the stream `store` holds gives, and how many reads it took.
fn opened(store: Claiming) -> (Result<Arc<dyn Document>, OpenError>, usize) {
    let store = Arc::new(store);
    let opened =
        ImageFormat.open(stream(Arc::clone(&store) as _), &OpenCx::default());
    (opened, store.reads.load(Ordering::Relaxed))
}

/// Why `opened` did not open, named as standard input.
fn refusal(opened: Result<Arc<dyn Document>, OpenError>) -> String {
    match opened {
        Err(OpenError::Io { path, source }) => {
            assert_eq!(path.to_str(), Some("stdin"));
            source.to_string()
        }
        Err(other) => panic!("not refused with a reason: {other}"),
        Ok(_) => panic!("opened"),
    }
}

#[test]
fn a_stream_still_arriving_is_not_a_picture_yet() {
    let png = std::fs::read(fixture("quadrants.png")).unwrap();
    let len = png.len() as u64;
    let arriving = Claiming {
        complete: false,
        ..Claiming::new(len, png)
    };
    let (opened, reads) = opened(arriving);
    assert!(matches!(opened, Err(OpenError::NoFormat)));
    assert_eq!(reads, 0);
}
