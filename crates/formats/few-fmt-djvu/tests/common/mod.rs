//! Helpers shared by the integration tests.
#![allow(dead_code)]

pub mod iff;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use few_doc::{Block, BlockId, Document, ImageSource, RgbaImage};
use few_fmt_djvu::{DjvuFile, DjvuFormat};
use few_format::{Format, Input, OpenCx, OpenError};
use few_stream::HeldBytes;

/// The CPU time this thread has run for: the work it has done. Other programs
/// keeping the machine busy hold a thread back, which stretches the time on
/// the clock and never this.
pub fn cpu_time() -> Duration {
    #[cfg(unix)]
    {
        let now =
            rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Duration::try_from(now).expect("a time since the thread started")
    }
    #[cfg(not(unix))]
    {
        // No clock of the thread's own here: the time since the first look.
        static FIRST: std::sync::OnceLock<std::time::Instant> =
            std::sync::OnceLock::new();
        FIRST.get_or_init(std::time::Instant::now).elapsed()
    }
}

/// The CPU time every thread of this process has run for: a page is drawn on
/// a thread of its own, whose work counts too. Each test runs in a process of
/// its own (nextest), so this is the test's work.
pub fn process_cpu_time() -> Duration {
    #[cfg(unix)]
    {
        let now = rustix::time::clock_gettime(
            rustix::time::ClockId::ProcessCPUTime,
        );
        Duration::try_from(now).expect("a time since the process started")
    }
    #[cfg(not(unix))]
    {
        cpu_time()
    }
}

/// A page whose hidden text is 1 MiB of one letter and 60,000 lines each
/// claiming all of it: 2.1 MB, the lines laid out as djvu-rs's own reading of
/// them would copy the text for each.
pub fn zone_bomb() -> Vec<u8> {
    let text = vec![b'a'; 1 << 20];
    let mut zones = vec![iff::zone(1, [0, 0, 100, 100], 0, 1 << 20, 60_000)];
    zones.extend(
        (0..60_000).map(|_| iff::zone(5, [0, 0, 100, 100], 0, 1 << 20, 0)),
    );
    iff::page(&[
        iff::info(100, 100, 300, 1),
        iff::chunk(b"TXTa", &iff::hidden_text(&text, &zones)),
    ])
}

/// A page 100 pixels square whose hidden text is `zones` over `text`, not
/// packed.
fn text_page(text: &[u8], zones: &[Vec<u8>]) -> Vec<u8> {
    iff::page(&[
        iff::info(100, 100, 300, 1),
        iff::chunk(b"TXTa", &iff::hidden_text(text, zones)),
    ])
}

/// A page whose hidden text is `n` paragraphs of one letter each.
pub fn paragraphs_page(n: u32) -> Vec<u8> {
    let mut zones = vec![iff::zone(1, [0, 0, 100, 100], 0, 2 * n, n)];
    zones.extend((0..n).map(|_| iff::zone(4, [0, 0, 1, 1], 0, 2, 0)));
    text_page(&b"a\x1f".repeat(n as usize), &zones)
}

/// A page whose hidden text is one paragraph of `n` lines of a letter each.
pub fn lines_page(n: u32) -> Vec<u8> {
    let mut zones = vec![
        iff::zone(1, [0, 0, 100, 100], 0, 2 * n, 1),
        iff::zone(4, [0, 0, 100, 100], 0, 2 * n, n),
    ];
    zones.extend((0..n).map(|_| iff::zone(5, [0, 0, 1, 1], 0, 2, 0)));
    text_page(&b"w\n".repeat(n as usize), &zones)
}

/// A page whose hidden text is `n` lines each holding a word of a letter, in
/// no paragraph.
pub fn words_page(n: u32) -> Vec<u8> {
    let mut zones = vec![iff::zone(1, [0, 0, 100, 100], 0, 2 * n, n)];
    for _ in 0..n {
        zones.push(iff::zone(5, [0, 0, 1, 1], 0, 2, 1));
        zones.push(iff::zone(6, [0, 0, 1, 1], 0, 2, 0));
    }
    text_page(&b"w\n".repeat(n as usize), &zones)
}

/// Two pages bundled with an outline whose payload is `outline` (packed): its
/// first page's hidden text `paragraphs` paragraphs of one word each.
pub fn outlined(outline: &[u8], paragraphs: u32) -> Vec<u8> {
    let first = paragraphs_page(paragraphs);
    let second = iff::page(&[iff::info(100, 100, 300, 1)]);
    iff::with_chunk(iff::bundled(&[first, second]), b"NAVM", outline)
}

/// The path of fixture `name`.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The bytes of fixture `name`.
pub fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

/// The file at `path` held as few holds a file it shows.
pub fn held(path: &Path) -> HeldBytes {
    HeldBytes::of_file(path, File::open(path).unwrap()).unwrap()
}

/// The DjVu file at `path`, which must open; indirect pages read beside it.
pub fn opened(path: &Path) -> Arc<DjvuFile> {
    DjvuFile::open(held(path), path.parent())
        .unwrap_or_else(|e| panic!("{} did not open: {e}", path.display()))
}

/// The DjVu in `bytes`, which must open.
pub fn opened_bytes(bytes: Vec<u8>) -> Arc<DjvuFile> {
    DjvuFile::open(HeldBytes::Memory(bytes.into()), None)
        .unwrap_or_else(|e| panic!("the DjVu did not open: {e}"))
}

/// The file at `path` opened as few opens a file it shows: through the
/// format.
pub fn open_shown(path: &Path) -> Result<Arc<dyn Document>, OpenError> {
    DjvuFormat::new()
        .open(Input::File(path.to_path_buf()), &OpenCx::default())
}

/// What `doc` shows as page `n` (from 0), a picture.
pub fn page_of(doc: &dyn Document, n: u64) -> Arc<dyn ImageSource> {
    match &*doc.block(BlockId(n)) {
        Block::Image(image) => Arc::clone(&image.source),
        _ => panic!("block {n} is no page"),
    }
}

/// `page` drawn `size` large, which must succeed.
pub fn drawn(page: &dyn ImageSource, size: (u32, u32)) -> RgbaImage {
    let drawn = page
        .render(size)
        .unwrap_or_else(|e| panic!("the page was not drawn {size:?}: {e}"));
    assert_eq!((drawn.width, drawn.height), size, "drawn at another size");
    assert_eq!(drawn.pixels.len(), size.0 as usize * size.1 as usize * 4);
    drawn
}

/// Why `page` is not drawn `size` large; it must not be.
pub fn refused(page: &dyn ImageSource, size: (u32, u32)) -> String {
    match page.render(size) {
        Ok(_) => panic!("the page was drawn {size:?}"),
        Err(why) => why.0,
    }
}
