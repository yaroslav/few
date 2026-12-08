//! What opening a comic and telling its pages' sizes cost: a CBZ of 300
//! stored pages, read in place from a file written once for the run.

use std::hint::black_box;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use few_doc::{Document, Notify};
use few_fmt_book::{ComicDocument, ComicFile};
use few_stream::{ByteStore, FileStore};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// How many pages, and how long each is: about as long as a scanned page.
const PAGES: usize = 300;
const PAGE_BYTES: usize = 700 << 10;

/// A comic of [`PAGES`] stored pages written to a file of its own in the
/// temporary folder, removed when dropped: each page a fixture's picture,
/// then bytes its reader never reaches.
struct Comic(PathBuf);

impl Comic {
    fn written() -> Comic {
        let path = std::env::temp_dir()
            .join(format!("few-comic-{}.cbz", std::process::id()));
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/comic");
        let mut page =
            std::fs::read(fixture.join("pages/page1.png")).unwrap();
        page.resize(PAGE_BYTES, 0);
        let info =
            std::fs::read(fixture.join("pages/ComicInfo.xml")).unwrap();
        let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored);
        zip.start_file("ComicInfo.xml", stored).unwrap();
        zip.write_all(&info).unwrap();
        for n in 0..PAGES {
            zip.start_file(format!("pages/{n:03}.png"), stored).unwrap();
            zip.write_all(&page).unwrap();
        }
        zip.finish().unwrap();
        Comic(path)
    }

    fn open(&self) -> ComicFile {
        let store: Arc<dyn ByteStore> =
            Arc::new(FileStore::open(&self.0).unwrap());
        ComicFile::open(store, None, "comic.cbz").unwrap()
    }
}

impl Drop for Comic {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn comic(c: &mut Criterion) {
    let comic = Comic::written();
    let mut group = c.benchmark_group("comic");

    // Its directory, every local header, ComicInfo.xml and its first page's
    // first bytes.
    group.bench_function("open_cbz_300_pages", |b| {
        b.iter(|| black_box(comic.open().pages()));
    });

    // Every other page's size from its first bytes, on the census's thread,
    // to its end.
    group.bench_function("census_cbz_300_pages", |b| {
        b.iter_batched(
            || ComicDocument::new(Arc::new(comic.open())),
            |doc| {
                let notify: Notify = Arc::new(|_| {});
                let census = doc.start_background(notify).unwrap();
                while !census.is_finished() {
                    std::thread::sleep(Duration::from_micros(50));
                }
                black_box(doc.last())
            },
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(benches, comic);
criterion_main!(benches);
