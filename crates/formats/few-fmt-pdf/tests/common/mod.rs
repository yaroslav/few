//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use few_doc::{ImageSource, RgbaImage};
use few_fmt_pdf::test_support::{raw_pdf, stream_object};
use few_fmt_pdf::{PageImage, PdfFile};
use few_stream::HeldBytes;
use flate2::Compression;
use flate2::write::ZlibEncoder;

pub const RED: [u8; 4] = [255, 0, 0, 255];
pub const WHITE: [u8; 4] = [255, 255, 255, 255];

/// The CPU time this thread has run for: the work it has done. Other programs
/// keeping the machine busy hold a thread back, which stretches the time on
/// the clock and never this.
pub fn cpu_time() -> std::time::Duration {
    #[cfg(unix)]
    {
        let now =
            rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        std::time::Duration::try_from(now)
            .expect("a time since the thread started")
    }
    #[cfg(not(unix))]
    {
        // No clock of the thread's own here: the time since the first look.
        static FIRST: std::sync::OnceLock<std::time::Instant> =
            std::sync::OnceLock::new();
        FIRST.get_or_init(std::time::Instant::now).elapsed()
    }
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A file held as few holds one it shows.
pub fn mapped(path: &Path) -> HeldBytes {
    HeldBytes::of_file(path, File::open(path).unwrap()).unwrap()
}

/// `bytes` held in memory.
pub fn in_memory(bytes: Vec<u8>) -> HeldBytes {
    HeldBytes::Memory(bytes.into())
}

/// The PDF in `bytes`, which must open.
pub fn opened(bytes: Vec<u8>) -> Arc<PdfFile> {
    PdfFile::open(in_memory(bytes))
        .unwrap_or_else(|e| panic!("the PDF did not open: {e}"))
}

/// Page `n` of `file`, which must have it.
pub fn page(file: &Arc<PdfFile>, n: u32) -> PageImage {
    PageImage::new(Arc::clone(file), n).expect("the file has the page")
}

/// Page `n` of `file` drawn `size` large, which must succeed.
pub fn drawn(file: &Arc<PdfFile>, n: u32, size: (u32, u32)) -> RgbaImage {
    let drawn = page(file, n)
        .render(size)
        .unwrap_or_else(|e| panic!("page {n} was not drawn: {e}"));
    assert_eq!(
        (drawn.width, drawn.height),
        size,
        "page {n} drawn at another size"
    );
    assert_eq!(drawn.pixels.len(), size.0 as usize * size.1 as usize * 4);
    drawn
}

/// The pixel at column `x`, row `y`.
pub fn pixel(image: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
    let at = (y as usize * image.width as usize + x as usize) * 4;
    image.pixels[at..at + 4].try_into().unwrap()
}

/// A PDF of one page `size` points large that draws `content` with the
/// resource dictionary entries `resources`, and holds `objects` besides,
/// numbered from 5 (1 is the catalog, 2 the page tree, 3 the page, 4 its
/// content).
pub fn one_page(
    size: (u32, u32),
    content: &[u8],
    resources: &str,
    objects: Vec<Vec<u8>>,
) -> Vec<u8> {
    let (w, h) = size;
    let mut all = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Resources \
             << {resources} >> \
             /Contents 4 0 R >>"
        )
        .into_bytes(),
        stream_object("", content),
    ];
    all.extend(objects);
    raw_pdf(&all)
}

/// `quadrants.j2k` (few-fmt-image's fixture: OpenJPEG's `opj_compress -i
/// quadrants.png -o quadrants.j2k`, 64 by 32 pixels) telling it is `width` by
/// `height`, in one tile.
pub fn jpeg2000(width: u32, height: u32) -> Vec<u8> {
    let mut file = std::fs::read(fixture("quadrants.j2k")).unwrap();
    // SIZ: its marker, its length, its capabilities, then the picture's size,
    // its offset and the tiles' size, four bytes each.
    let siz = file.windows(2).position(|w| w == [0xFF, 0x51]).unwrap() + 2;
    for at in [siz + 4, siz + 20] {
        file[at..at + 4].copy_from_slice(&width.to_be_bytes());
        file[at + 4..at + 8].copy_from_slice(&height.to_be_bytes());
    }
    file
}

/// A picture's object: the dictionary entries `entries` after its type, and
/// `data`.
pub fn picture(entries: &str, data: &[u8]) -> Vec<u8> {
    stream_object(&format!("/Type /XObject /Subtype /Image {entries}"), data)
}

/// `bytes` packed as a zlib stream, as a FlateDecode stream holds them.
pub fn deflated(bytes: &[u8]) -> Vec<u8> {
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::default());
    packed.write_all(bytes).unwrap();
    packed.finish().unwrap()
}

/// `len` bytes of `byte`, packed as a FlateDecode stream holds them, without
/// holding them unpacked: a few hundred kilobytes that claim hundreds of
/// megabytes.
pub fn bomb(len: usize, byte: u8) -> Vec<u8> {
    let mut packed = ZlibEncoder::new(Vec::new(), Compression::best());
    let piece = vec![byte; 1 << 20];
    let mut left = len;
    while left > 0 {
        let n = left.min(piece.len());
        packed.write_all(&piece[..n]).unwrap();
        left -= n;
    }
    packed.finish().unwrap()
}

/// A PDF of one page drawing form `X`, the first of `levels` forms nested in
/// one another, each drawing the next `fan` times in the same place; the last
/// says `word` in Helvetica. `fan` to the power `levels - 1` words in all.
pub fn fanned(levels: usize, fan: usize) -> Vec<u8> {
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] \
           /Resources << /XObject << /X 6 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        stream_object("", b"/X Do"),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    for level in 0..levels {
        let next = 7 + level;
        let content = if level + 1 == levels {
            b"BT /F1 12 Tf 10 50 Td (word) Tj ET".to_vec()
        } else {
            "/X Do ".repeat(fan).into_bytes()
        };
        objects.push(stream_object(
            &format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 100] \
                 /Resources << /XObject << /X {next} 0 R >> /Font << /F1 5 0 \
                 R >> >>"
            ),
            &content,
        ));
    }
    raw_pdf(&objects)
}

/// A PDF of one Letter page showing `glyphs` glyphs, in lines of 50, of a
/// Type 3 font whose one glyph (`a`) is drawn with `strokes` lines across its
/// square.
pub fn type3_heavy(strokes: usize, glyphs: usize) -> Vec<u8> {
    let mut proc = b"1000 0 0 0 1000 1000 d1 ".to_vec();
    for _ in 0..strokes {
        proc.extend_from_slice(b"0 0 m 1000 1000 l S ");
    }
    let mut content = String::from("BT /T 10 Tf 20 760 Td 12 TL ");
    let mut left = glyphs;
    while left > 0 {
        let n = left.min(50);
        content.push_str(&format!("({}) Tj T* ", "a".repeat(n)));
        left -= n;
    }
    content.push_str("ET");
    raw_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
           /Resources << /Font << /T 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        stream_object("", content.as_bytes()),
        b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] \
           /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 6 0 R >> \
           /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 \
          /Widths [1000] >>"
            .to_vec(),
        stream_object("/Filter /FlateDecode", &deflated(&proc)),
    ])
}

/// Page `n` of `file` read on a thread with a stack as deep as few reads
/// text on.
pub fn read_deep(file: &Arc<PdfFile>, n: u32) -> Arc<few_fmt_pdf::PageText> {
    let reading = Arc::clone(file);
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || reading.text().read(&reading, n, true))
        .unwrap()
        .join()
        .unwrap()
}

/// A PDF of one page whose first form `X` is the outer of `levels` forms
/// nested in one another, each drawing the next `fan` times in the same
/// place; the innermost holds `mib` mebibytes of spaces (packed, so the file
/// stays small). It draws almost nothing, so few device calls, but hayro
/// decodes the innermost form `fan^(levels-1)` times: a page cheap to measure
/// but slow to interpret, for the stop-flag tests.
pub fn fanned_heavy(levels: usize, fan: usize, mib: usize) -> Vec<u8> {
    use few_fmt_pdf::test_support::{raw_pdf, stream_object};
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] \
           /Resources << /XObject << /X 5 0 R >> >> /Contents 4 0 R >>"
            .to_vec(),
        stream_object("", b"/X Do"),
    ];
    for level in 0..levels {
        let next = 6 + level;
        if level + 1 == levels {
            objects.push(stream_object(
                "/Type /XObject /Subtype /Form /BBox [0 0 200 100] /Filter \
                 /FlateDecode",
                &{
                    // Spaces (so it decodes to `mib` MiB) then one stroke, so
                    // hayro does not short-circuit an all-whitespace form.
                    let mut data = vec![b' '; mib << 20];
                    data.extend_from_slice(b"0 0 m 1 1 l S");
                    deflated(&data)
                },
            ));
        } else {
            objects.push(stream_object(
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [0 0 200 100] \
                     /Resources << /XObject << /X {next} 0 R >> >>"
                ),
                &"/X Do ".repeat(fan).into_bytes(),
            ));
        }
    }
    raw_pdf(&objects)
}
