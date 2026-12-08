//! A book's zip archive, read through the zip crate within few's bounds:
//! what it reads, and what it refuses before holding much or working long.
//! Its own binary, with an allocator that counts.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::cpu_time;
use common::zip::{Item, Zip};
use std::sync::Arc;

use few_fmt_book::{Archive, ArchiveBytes, InPlace, ZipError};
use few_stream::{ByteStore, MemStore};

/// The system's allocator, counting the bytes held and the most held since
/// the last [`reset`].
struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract is passed on unchanged.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let held = HELD.fetch_add(layout.size(), Ordering::Relaxed)
                + layout.size();
            PEAK.fetch_max(held, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) };
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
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
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The bytes held now, and the most held from now on.
fn reset() -> usize {
    let held = HELD.load(Ordering::Relaxed);
    PEAK.store(held, Ordering::Relaxed);
    held
}

/// What an archive and one of its entries come to.
struct Outcome {
    /// The entry's bytes, or why the archive or the entry can't be read.
    read: Result<Vec<u8>, ZipError>,
    /// Whether a stored entry was lent from the archive's bytes, not copied.
    lent: bool,
    /// The most held while it was opened and read.
    held: usize,
    /// The work it took.
    took: Duration,
}

/// `archive` opened, and its entry `name` read, at most `most` bytes of it:
/// from bytes held whole, or read in place from a store (`in_place`).
fn outcome(archive: &[u8], name: &str, most: u64, in_place: bool) -> Outcome {
    // The store holds its own copy, made before anything is counted.
    let store: Arc<dyn ByteStore> = Arc::new(MemStore::new(archive.to_vec()));
    let before = reset();
    let started = cpu_time();
    let (read, lent) = if in_place {
        entry_of(Archive::open(InPlace(store)), name, most)
    } else {
        entry_of(Archive::open(archive), name, most)
    };
    let took = cpu_time() - started;
    let held = PEAK.load(Ordering::Relaxed) - before;
    Outcome {
        read,
        lent,
        held,
        took,
    }
}

/// The entry `name` of the archive `zip` opened as, read: its bytes, and
/// whether they were lent from the archive's bytes rather than copied.
fn entry_of<B: ArchiveBytes>(
    zip: Result<Archive<B>, ZipError>,
    name: &str,
    most: u64,
) -> (Result<Vec<u8>, ZipError>, bool) {
    let zip = match zip {
        Ok(zip) => zip,
        Err(e) => return (Err(e), false),
    };
    let entry = zip.find(name).expect("the entry is in the archive");
    match zip.read(entry, most) {
        Ok(read) => {
            let lent = matches!(read, Cow::Borrowed(_));
            (Ok(read.into_owned()), lent)
        }
        Err(e) => (Err(e), false),
    }
}

/// How much a reading may hold besides the bytes it gives: the inflater's
/// state and buffers, and the directory of a small archive.
const SLACK: usize = 256 << 10;

/// A row of the table: what it is, the archive, the entry read, the most
/// asked for, and what comes of it.
type Row<'a> = (&'a str, Vec<u8>, &'a str, u64, Result<&'a [u8], ZipError>);

#[test]
fn entries_are_read_within_their_bounds_and_bombs_are_refused() {
    let text = b"All work and no play makes a dull book. ".repeat(250);
    let picture: Vec<u8> = (0..=255).cycle().take(1024).collect();
    let small = || {
        Zip::new()
            .with(Item::stored("mimetype", b"application/epub+zip"))
            .with(Item::deflated("OEBPS/text.xhtml", &text))
            .with(Item::stored("OEBPS/picture.png", &picture))
    };
    let many = (0..65_537).fold(Zip::new(), |zip, n| {
        zip.with(Item::stored(&format!("n{n}"), b""))
    });
    let long_name = "a".repeat(4_097);
    let rows: Vec<Row<'_>> = vec![
        (
            "a deflated entry, read whole",
            small().build(),
            "OEBPS/text.xhtml",
            u64::MAX,
            Ok(text.as_slice()),
        ),
        (
            "a stored entry, read whole",
            small().build(),
            "OEBPS/picture.png",
            u64::MAX,
            Ok(picture.as_slice()),
        ),
        (
            "a deflated entry of an archive in ZIP64's layout",
            small().zip64().build(),
            "OEBPS/text.xhtml",
            u64::MAX,
            Ok(text.as_slice()),
        ),
        (
            "two names for one entry's bytes: the overlapping-files bomb",
            small().alias("OEBPS/again.xhtml", 1).build(),
            "OEBPS/text.xhtml",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "one name listed twice, for two entries' bytes",
            small()
                .with(Item::stored("OEBPS/text.xhtml", b"another text"))
                .build(),
            "OEBPS/text.xhtml",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "an entry claiming more than deflate can make of its bytes",
            Zip::new()
                .with(
                    Item::deflated("bomb", &vec![0; 1 << 20])
                        .claiming(1 << 40),
                )
                .build(),
            "bomb",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "an entry unpacking to more than it says",
            Zip::new()
                .with(Item::deflated("long", &text).claiming(100))
                .build(),
            "long",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "an entry unpacking to less than it says",
            Zip::new()
                .with(
                    Item::deflated("short", &text)
                        .claiming(text.len() as u64 + 1),
                )
                .build(),
            "short",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "a CRC that disagrees",
            Zip::new()
                .with(Item::stored("x", b"hello").with_crc(0))
                .build(),
            "x",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "data past the end of the file",
            small().running_past_the_end(1 << 20).build(),
            "OEBPS/text.xhtml",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "65,537 entries",
            many.zip64().build(),
            "n0",
            u64::MAX,
            Err(ZipError::TooLarge),
        ),
        (
            "a ZIP64 end claiming 2^32 entries",
            small().zip64().claiming_entries(1 << 32).build(),
            "mimetype",
            u64::MAX,
            Err(ZipError::TooLarge),
        ),
        (
            "a ZIP64 end record outside the file",
            small().zip64().record_at(1 << 40).build(),
            "mimetype",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "another end record in the end's comment, which the crate would \
             take",
            small().hiding_an_end().build(),
            "mimetype",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
        (
            "a name of 4,097 bytes",
            Zip::new().with(Item::stored(&long_name, b"x")).build(),
            &long_name,
            u64::MAX,
            Err(ZipError::TooLarge),
        ),
        (
            "an encrypted entry",
            Zip::new()
                .with(Item::stored("secret", b"hello").with_flags(1))
                .build(),
            "secret",
            u64::MAX,
            Err(ZipError::Locked),
        ),
        (
            "an entry packed another way (bzip2)",
            Zip::new()
                .with(Item::stored("other", b"hello").with_method(12))
                .build(),
            "other",
            u64::MAX,
            Err(ZipError::Unsupported),
        ),
        (
            "an entry larger than asked for",
            Zip::new().with(Item::stored("five", b"hello")).build(),
            "five",
            4,
            Err(ZipError::TooLarge),
        ),
        (
            "no archive at all",
            b"just some text, not a zip".to_vec(),
            "anything",
            u64::MAX,
            Err(ZipError::Damaged),
        ),
    ];
    for (what, archive, name, most, want) in rows {
        // Held whole, then read in place: the same entries and the same
        // refusals.
        for in_place in [false, true] {
            let got = outcome(&archive, name, most, in_place);
            let how = if in_place { "in place" } else { "held" };
            assert_eq!(
                got.read.as_deref().map_err(|e| *e),
                want,
                "{what}, {how}"
            );
            let wanted = want.map_or(0, <[u8]>::len);
            assert!(
                got.held <= wanted + SLACK,
                "{what}, {how}: held {} bytes",
                got.held
            );
            assert!(
                got.took < Duration::from_secs(1),
                "{what}, {how}: {:?}",
                got.took
            );
            if want.is_ok() && name.ends_with(".png") {
                assert_eq!(
                    got.lent, !in_place,
                    "{what}: a held stored entry is lent"
                );
            }
        }
    }

    // A name that isn't UTF-8 is passed over; the others are listed in their
    // order.
    let archive = Zip::new()
        .with(Item::stored("odd", b"?").named(b"\xff.txt"))
        .with(Item::stored("b.txt", b"b"))
        .with(Item::stored("c.txt", b"c"))
        .build();
    let zip = Archive::open(&archive[..]).unwrap();
    let names: Vec<&str> =
        zip.entries().iter().map(|entry| entry.name()).collect();
    assert_eq!(names, ["b.txt", "c.txt"]);
}
