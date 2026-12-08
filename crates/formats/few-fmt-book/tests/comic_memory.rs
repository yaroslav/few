//! What a comic reads and holds: a solid 7z block unpacked only as far as its
//! pages are read, a CBZ opened and its pages' sizes told from their first
//! bytes alone. Its own binary, with an allocator that counts what the whole
//! process holds, and what each thread has allocated and not let go of.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::sevenz::SevenZ;
use common::zip::{Item, Zip};
use few_doc::{Document, Notify, Refresh};
use few_fmt_book::{ComicDocument, ComicFile};
use few_stream::{ByteStore, MemStore};

/// The system's allocator, counting the bytes held by the process (and the
/// most held since the last [`reset`]), and by each thread what it allocated
/// and has not freed itself.
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static HERE: Cell<isize> = const { Cell::new(0) };
}

fn here(by: isize) {
    let _ = HERE.try_with(|here| here.set(here.get() + by));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is passed on unchanged.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let held = HELD.fetch_add(layout.size(), Ordering::Relaxed)
                + layout.size();
            PEAK.fetch_max(held, Ordering::Relaxed);
            here(layout.size() as isize);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) };
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        here(-(layout.size() as isize));
    }

    unsafe fn realloc(
        &self,
        ptr: *mut u8,
        layout: Layout,
        new_size: usize,
    ) -> *mut u8 {
        // SAFETY: the caller's contract is passed on unchanged.
        let moved = unsafe { System.realloc(ptr, layout, new_size) };
        if !moved.is_null() {
            HELD.fetch_sub(layout.size(), Ordering::Relaxed);
            let held = HELD.fetch_add(new_size, Ordering::Relaxed) + new_size;
            PEAK.fetch_max(held, Ordering::Relaxed);
            here(new_size as isize - layout.size() as isize);
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The bytes the process holds now, and the most it holds from now on.
fn reset() -> usize {
    let held = HELD.load(Ordering::Relaxed);
    PEAK.store(held, Ordering::Relaxed);
    held
}

/// What this thread has allocated and not freed.
fn held_here() -> isize {
    HERE.with(Cell::get)
}

/// A store in memory that counts the bytes read from it.
struct Counted {
    bytes: MemStore,
    read: AtomicU64,
}

impl Counted {
    fn new(bytes: Vec<u8>) -> Arc<Counted> {
        Arc::new(Counted {
            bytes: MemStore::new(bytes),
            read: AtomicU64::new(0),
        })
    }

    fn counted(&self, n: io::Result<usize>) -> io::Result<usize> {
        if let Ok(n) = n {
            self.read.fetch_add(n as u64, Ordering::Relaxed);
        }
        n
    }

    fn read(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }
}

impl ByteStore for Counted {
    fn len(&self) -> u64 {
        self.bytes.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.counted(self.bytes.read_at(offset, buf))
    }

    fn read_direct(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.counted(self.bytes.read_direct(offset, buf))
    }

    fn refresh(&self) -> io::Result<Refresh> {
        self.bytes.refresh()
    }
}

/// A page `size` bytes long: a small PNG, then bytes its reader never
/// reaches.
fn page(size: usize) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/comic/pages/page1.png");
    let mut page = std::fs::read(path).unwrap();
    page.resize(size, 0);
    page
}

/// Page `page` of `file` once it has come.
fn page_of(file: &ComicFile, page: u32) -> Arc<[u8]> {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        match file.page(page) {
            Ok(bytes) => return bytes,
            Err(why)
                if why == "still being unpacked"
                    && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(why) => panic!("page {page}: {why}"),
        }
    }
}

/// The bytes read from `store` once its reading has stopped: no more read
/// over 200 ms (20 s at most).
fn settled_reads(store: &Counted) -> u64 {
    let until = Instant::now() + Duration::from_secs(20);
    let mut read = store.read();
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
        let now = store.read();
        if now == read {
            break;
        }
        read = now;
    }
    read
}

/// The most a solid block is unpacked past the furthest byte asked for, and
/// what a block may hold in memory beside its dictionary.
const BLOCK_AHEAD: u64 = 16 << 20;
const BLOCK_MEMORY: usize = 16 << 20;

/// What a reader of the archive buffers past what it unpacks, at most.
const SLACK: u64 = 64 << 10;

#[test]
fn a_solid_comic_unpacks_as_far_as_it_is_read_and_holds_within_its_bounds() {
    const MIB: usize = 1 << 20;
    // 200 pages of 1 MiB stored in one solid block, one after another, its
    // ComicInfo.xml last (as 7-Zip stores it after pages named by digits):
    // the block's bytes are read once, in order, as far as it is unpacked
    // (its header, at the end of the file, is a few KiB).
    let info =
        b"<?xml version=\"1.0\"?><ComicInfo><Title>Two Hundred</Title>\
                 </ComicInfo>";
    let solid = (0..200)
        .fold(SevenZ::new(), |z, n| {
            z.with(&format!("{n:03}.png"), &page(MIB))
        })
        .with("ComicInfo.xml", info);
    let store = Counted::new(solid.build());
    let to = |page: u64| (page + 1) * MIB as u64;
    let before = reset();
    let opened_here = held_here();
    let file = Arc::new(
        ComicFile::open(
            Arc::clone(&store) as Arc<dyn ByteStore>,
            None,
            "solid.cb7",
        )
        .unwrap(),
    );
    // Opening unpacks nothing and holds no page: what it made and keeps is
    // its directory; its ComicInfo.xml, far from the block's start, is not
    // read yet.
    let kept = held_here() - opened_here;
    assert!(kept < MIB as isize, "opening keeps {kept} bytes");
    let opened = store.read();
    assert!(opened < MIB as u64, "opening read {opened} bytes");
    assert_eq!(file.title(), None);
    // The census looks on, asking for nothing.
    let doc = ComicDocument::new(Arc::clone(&file));
    let notify: Notify = Arc::new(|_| {});
    let census = doc.start_background(notify).unwrap();
    // The first page comes before the rest is unpacked, and no more than the
    // block's read-ahead past it is unpacked, however long the census runs.
    assert_eq!(page_of(&file, 0).len(), MIB);
    let read = settled_reads(&store) - opened;
    assert!(read <= to(0) + BLOCK_AHEAD + SLACK, "read {read} bytes");
    // A page half way unpacks to it, and no further than the read-ahead past
    // it.
    assert_eq!(page_of(&file, 100).len(), MIB);
    let read = settled_reads(&store) - opened;
    assert!(read >= to(100), "read {read} bytes");
    assert!(read <= to(100) + BLOCK_AHEAD + SLACK, "read {read} bytes");
    // The last page comes too, and with it the ComicInfo.xml after it, which
    // the census reads: the comic's title comes late.
    assert_eq!(page_of(&file, 199).len(), MIB);
    let until = Instant::now() + Duration::from_secs(20);
    while file.title().is_none() {
        assert!(Instant::now() < until, "ComicInfo.xml was never read");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(file.title().as_deref(), Some("Two Hundred"));
    // The heap never held more than the block's memory (no dictionary: the
    // pages are stored) and one page.
    let held = PEAK.load(Ordering::Relaxed) - before;
    assert!(held < BLOCK_MEMORY + MIB, "held {held} bytes");
    drop((census, doc, file));

    // The same pages with the ComicInfo.xml first: it is read as the comic
    // opens, the title known at once, and nothing more of the block is
    // unpacked until a page is asked for, however long the census looks on,
    // so a comic named among many holds what one with its ComicInfo.xml last
    // does.
    let solid = (0..200)
        .fold(SevenZ::new().with("ComicInfo.xml", info), |z, n| {
            z.with(&format!("{n:03}.png"), &page(MIB))
        });
    let store = Counted::new(solid.build());
    let file = Arc::new(
        ComicFile::open(
            Arc::clone(&store) as Arc<dyn ByteStore>,
            None,
            "solid.cb7",
        )
        .unwrap(),
    );
    assert_eq!(file.title().as_deref(), Some("Two Hundred"));
    let opened = store.read();
    assert!(opened < MIB as u64, "opening read {opened} bytes");
    let doc = ComicDocument::new(Arc::clone(&file));
    let notify: Notify = Arc::new(|_| {});
    let census = doc.start_background(notify).unwrap();
    let read = settled_reads(&store) - opened;
    assert_eq!(read, 0, "read {read} bytes with nothing asked");
    // A page asked for unpacks the block from its start, as far as the
    // read-ahead past it.
    assert_eq!(page_of(&file, 1).len(), MIB);
    let read = settled_reads(&store) - opened;
    assert!(read <= to(2) + BLOCK_AHEAD + SLACK, "read {read} bytes");
    drop((census, doc, file));

    // A CBZ of 300 pages opens reading its directory, each local header, its
    // ComicInfo.xml and its first page's first bytes; its census reads the
    // other pages' first bytes.
    const PAGE: usize = 64 << 10;
    let info = b"<?xml version=\"1.0\"?><ComicInfo><Title>Many Pages</Title>\
                 </ComicInfo>";
    let cbz = (0..300)
        .fold(
            Zip::new().with(Item::stored("ComicInfo.xml", info)),
            |zip, n| {
                zip.with(Item::stored(&format!("{n:03}.png"), &page(PAGE)))
            },
        )
        .build();
    let store = Counted::new(cbz);
    let file = ComicFile::open(
        Arc::clone(&store) as Arc<dyn ByteStore>,
        None,
        "many.cbz",
    )
    .unwrap();
    assert_eq!(file.title().as_deref(), Some("Many Pages"));
    // The directory's end and the directory, each entry's local header (with
    // what the reader buffers around it), ComicInfo.xml and the first page's
    // first bytes: far less than any page is long, for each page.
    let opened = store.read();
    assert!(
        opened < 300 * (PAGE as u64) / 4,
        "opening read {opened} bytes"
    );
    let doc = ComicDocument::new(Arc::new(file));
    let (tell, _told) = std::sync::mpsc::channel();
    let notify: Notify = Arc::new(move |progress| {
        let _ = tell.send(progress);
    });
    let census = doc.start_background(notify).unwrap();
    let until = Instant::now() + Duration::from_secs(20);
    while !census.is_finished() {
        assert!(Instant::now() < until, "the census never ended");
        std::thread::sleep(Duration::from_millis(1));
    }
    // Every other page's first few KiB, and nothing more.
    let census_read = store.read() - opened;
    assert!(
        census_read <= 299 * (4 << 10),
        "the census read {census_read} bytes"
    );
}
