//! Comic books: their archives (zip, tar, 7z) read in place within few's
//! bounds, their pages in reading order, what their `ComicInfo.xml` says. Its
//! own binary, with an allocator that counts.
//!
//! The fixtures in `tests/fixtures/comic/` are made up: ten pages of solid
//! colours made with ImageMagick 7.1, a `ComicInfo.xml`, a note and an
//! AppleDouble file written by hand (`pages/`), packed with Info-ZIP's `zip`
//! 3.0 and `bsdtar` 3.5.3 (libarchive 3.7.4), every file's owner neutral:
//!
//! ```sh
//! cd pages
//! magick -size 60x90 'xc:#c81e1e' -strip PNG24:page1.png
//! magick -size 60x90 'xc:#1ec81e' -strip PNG24:page2.png
//! magick -size 60x90 'xc:#1e1ec8' -strip PNG24:page3.png
//! magick -size 60x90 'xc:#c8c81e' -strip PNG24:page4.png
//! magick -size 60x90 'xc:#c81ec8' -strip PNG24:page5.png
//! magick -size 120x90 'xc:#1ec8c8' -strip PNG24:page6.png
//! magick -size 60x90 'xc:#643214' -strip PNG24:page7.png
//! magick -size 60x90 'xc:#146432' -strip PNG24:page8.png
//! magick -size 60x90 'xc:#321464' -strip PNG24:page9.png
//! magick -size 60x90 'xc:#969696' -strip PNG24:page10.png
//! printf '\000\005\026\007\000\002\000\000' > ._page2.png
//! head -c 155 /dev/zero >> ._page2.png
//! export COPYFILE_DISABLE=1
//! FILES='ComicInfo.xml notes.txt ._page2.png page1.png page10.png
//!   page2.png page3.png page4.png page5.png page6.png page7.png page8.png
//!   page9.png'
//! zip -X -0 ../small.cbz $FILES
//! bsdtar --format ustar --uid 0 --gid 0 --uname comic --gname comic \
//!   -cf ../small.cbt $FILES
//! bsdtar --format 7zip --options 7zip:compression=lzma2 \
//!   -cf ../small.cb7 $FILES
//! cp ../small.cbz ../zipped.cbr
//! printf 'Rar!\032\007\001\000' > ../real.cbr
//! head -c 56 /dev/zero >> ../real.cbr
//! ```
//!
//! Hostile archives are built here: 7z files by `common/sevenz.rs`, tar files
//! from the tar crate's headers, zip files by `common/zip.rs`.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, Instant};

use common::sevenz::{
    SevenZ, listing, with_crcs_made_right, with_encoded_header, with_header,
};
use common::zip::{Item, Zip};
use common::{colour, cpu_time, drawn, settled};
use few_doc::{
    BlockId, BookView, Document, Heading, HeadingAt, LineNumber, Notify,
    Progress, Reading, UnitPlace, Unshown,
};
use few_fmt_book::{ComicDocument, ComicError, ComicFile, ComicFormat};
use few_format::{Format, Input, OpenCx};
use few_stream::{ByteStore, FileStore, MemStore};
use proptest::prelude::*;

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

/// Where the comic fixtures are.
fn comics() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/comic")
}

/// The bytes of fixture `name`.
fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(comics().join(name)).unwrap()
}

/// The comic in `bytes`, read in place from a store.
fn opened(bytes: Vec<u8>) -> Result<ComicFile, ComicError> {
    ComicFile::open(Arc::new(MemStore::new(bytes)), None, "a comic")
}

/// Page `page` of `file` once it has come (a page of a solid 7z block is
/// unpacked after the comic opens), or why it can't be read.
fn page_of(file: &ComicFile, page: u32) -> Result<Arc<[u8]>, String> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        match file.page(page) {
            Err(why)
                if why == "still being unpacked"
                    && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            read => return read,
        }
    }
}

/// `rows` as the rows of a comic's facts.
fn rows(rows: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    rows.iter().map(|(k, v)| (*k, (*v).to_owned())).collect()
}

#[test]
fn a_comic_reads_its_pages_in_order_with_what_its_comicinfo_says() {
    let names: Vec<String> =
        (1..=10).map(|n| format!("page{n}.png")).collect();
    for (name, format) in [
        ("small.cbz", "CBZ"),
        ("small.cbt", "CBT"),
        ("small.cb7", "CB7"),
        ("zipped.cbr", "CBZ"),
    ] {
        // Read in place from the file, as a comic is opened.
        let store: Arc<dyn ByteStore> =
            Arc::new(FileStore::open(&comics().join(name)).unwrap());
        let file = ComicFile::open(store, None, name).unwrap();
        // Its pictures in reading order: `page10` last, not second; the note
        // and the AppleDouble twin named like a picture left out.
        let pages: Vec<&str> = (0..file.pages())
            .map(|p| file.page_name(p).unwrap())
            .collect();
        assert_eq!(pages, names, "{name}");
        for (p, page) in names.iter().enumerate() {
            let made =
                std::fs::read(comics().join("pages").join(page)).unwrap();
            assert_eq!(
                *page_of(&file, p as u32).unwrap(),
                *made,
                "{name}: {page}"
            );
        }
        assert_eq!(
            file.facts(),
            rows(&[
                ("Format", format),
                ("Title", "The Lighthouse Keeper"),
                ("Series", "Small Comics, 3"),
                ("Author", "A. Writer"),
                ("Language", "en"),
                ("Reading", "right to left"),
                ("Pages", "10"),
            ]),
            "{name}"
        );
        assert_eq!(file.title().as_deref(), Some("The Lighthouse Keeper"));
        assert_eq!(file.reading(), Reading::RightToLeft);
        let chapter = Heading {
            level: 1,
            at: HeadingAt::Unit(UnitPlace { unit: 7, y: 0.0 }),
            title: "Chapter 2".into(),
        };
        assert_eq!(&*file.contents().unwrap(), [chapter], "{name}");
        // The first page's size, told from its first bytes as the comic
        // opened.
        assert_eq!(file.told_size(0), Some((60, 90)), "{name}");
    }
    let rar = ComicFile::open(
        Arc::new(MemStore::new(fixture("real.cbr"))),
        None,
        "real.cbr",
    );
    assert_eq!(rar.unwrap_err().to_string(), "few can't read RAR archives");

    // As few opens them: the spreads as the book is printed, read right to
    // left. Each spread's first page's index, and its pages as they sit left
    // to right.
    let printed: [(u64, &[usize]); 6] = [
        (0, &[1]),
        (1, &[3, 2]),
        (3, &[5, 4]),
        (5, &[6]),
        (6, &[8, 7]),
        (8, &[10, 9]),
    ];
    for name in ["small.cbz", "small.cbt", "small.cb7", "zipped.cbr"] {
        let input = Input::File(comics().join(name));
        let doc = ComicFormat.open(input, &OpenCx::default()).unwrap();
        // The cover asked for, as a first frame asks for it: a solid block
        // unpacks from then on, never before, and the census tells its pages'
        // sizes as they come.
        let cover = doc.block(BlockId(0));
        let _ = cover.as_image().unwrap().source.render((60, 90));
        let census = settled(&*doc, &printed.map(|(id, _)| id));
        for (id, pages) in printed {
            let want: Vec<[u8; 3]> =
                pages.iter().map(|&p| colour(p)).collect();
            assert_eq!(drawn(&*doc, id), want, "{name} {id}");
        }
        assert_eq!(
            doc.line_number(BlockId(1)),
            LineNumber::Known(2),
            "{name}"
        );
        assert_eq!(doc.last_line_holding(BlockId(1)), LineNumber::Known(3));
        assert_eq!(doc.block_for_line(8), Some(BlockId(6)));
        assert_eq!(doc.seek_fraction(0.5), Some(BlockId(5)));
        let book = doc.book().unwrap();
        assert!(!book.has(BookView::Text) && book.has(BookView::Pages));
        assert_eq!(book.has_text(Duration::ZERO), Some(false));
        // Read the other way, the earlier page sits on the left.
        assert!(book.set_reading(Reading::LeftToRight));
        assert_eq!(drawn(&*doc, 1), [colour(2), colour(3)], "{name}");
        drop(census);
    }

    // A page of a solid 7z block past what was unpacked when it opened: it
    // says so, and when it comes its spread is told made anew.
    let filler = vec![0; 20 << 20];
    let page = |n: usize| fixture(&format!("pages/page{n}.png"));
    let solid = SevenZ::new()
        .with("page1.png", &page(1))
        .with("filler.bin", &filler)
        .with("page2.png", &page(2))
        .with("page3.png", &page(3))
        .build();
    let input = Input::Stream {
        store: Arc::new(MemStore::new(solid)),
        name: "stdin".to_owned(),
        hint: Some(PathBuf::from("solid.cb7")),
    };
    let doc = ComicFormat.open(input, &OpenCx::default()).unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    let notify: Notify = Arc::new(move |progress| {
        let _ = tell.send(progress);
    });
    let _census = doc.start_background(notify);
    let spread = doc.block(BlockId(1));
    let pair = &spread.as_image().unwrap().source;
    assert_eq!(
        pair.render(pair.size_px()).unwrap_err().0,
        "still being unpacked"
    );
    let until = Instant::now() + Duration::from_secs(20);
    let remade = loop {
        match told
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(Progress::Remade { blocks }) if blocks.contains(&1) => {
                break blocks;
            }
            Ok(_) => {}
            Err(e) => panic!("no spread was made anew: {e}"),
        }
    };
    doc.take_remade(remade);
    // It says nothing of its reading: left to right.
    assert_eq!(drawn_when_come(&*doc, &told, 1), [colour(2), colour(3)]);

    // Five solid blocks of two pages, more than few keeps unpacked: going
    // back to the first, let go of meanwhile, its page says so again, and is
    // told made anew once it comes back.
    // (The first page is long, so its block takes a moment to come back.)
    let long_cover = {
        let mut cover = page(1);
        cover.resize(3 << 20, 0);
        cover
    };
    let blocks = (2..=10)
        .fold(SevenZ::new().with("01.png", &long_cover), |z, n| {
            z.with(&format!("{n:02}.png"), &page(n))
        })
        .blocks_of(2)
        .build();
    let doc: Arc<dyn Document> =
        Arc::new(ComicDocument::new(Arc::new(opened(blocks).unwrap())));
    let (tell, told) = std::sync::mpsc::channel();
    let notify: Notify = Arc::new(move |progress| {
        let _ = tell.send(progress);
    });
    let _census = doc.start_background(notify);
    for page in 0..10 {
        drawn_when_come(&*doc, &told, page);
    }
    // Every pairing told so far taken in.
    while let Ok(progress) = told.try_recv() {
        if let Progress::Remade { blocks } = progress {
            doc.take_remade(blocks);
        }
    }
    let cover = doc.block(doc.block_holding(BlockId(0)).unwrap());
    let cover = &cover.as_image().unwrap().source;
    assert_eq!(
        cover.render(cover.size_px()).unwrap_err().0,
        "still being unpacked"
    );
    let until = Instant::now() + Duration::from_secs(20);
    let remade = loop {
        match told
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(Progress::Remade { blocks }) if blocks.contains(&0) => {
                break blocks;
            }
            Ok(Progress::Remade { blocks }) => doc.take_remade(blocks),
            Ok(_) => {}
            Err(e) => panic!("the cover was never told made anew: {e}"),
        }
    };
    doc.take_remade(remade);
    assert_eq!(drawn(&*doc, 0), [colour(1)]);

    // A page that can't be drawn fails alone: its partner draws, and its half
    // says why.
    let pages: Vec<Vec<u8>> = (1..=5).map(page).collect();
    let cut = pages
        .iter()
        .enumerate()
        .fold(Zip::new(), |zip, (n, bytes)| {
            let bytes = if n == 2 { &bytes[..40] } else { &bytes[..] };
            zip.with(Item::stored(&format!("page{}.png", n + 1), bytes))
        });
    let doc = ComicFormat
        .open(stream_of(cut.build(), "cut.cbz"), &OpenCx::default())
        .unwrap();
    let _census = settled(&*doc, &[0, 1, 3]);
    let spread = doc.block(BlockId(1));
    let pair = &spread.as_image().unwrap().source;
    assert_eq!(drawn(&*doc, 1)[0], colour(2));
    let why = Unshown {
        from: 0.5,
        to: 1.0,
        why: "the file is cut short".to_owned(),
    };
    assert_eq!(pair.unshown(), [why]);

    // A spread is drawn only as large as both its pages' decoding and its own
    // drawing keep within what a drawing may hold: two pages of 8,000 by
    // 12,000 pixels (384 MB decoded each) side by side, drawn 8,000 by 6,000
    // (192 MB), are too large.
    let large = (0..3).fold(Zip::new(), |zip, n| {
        zip.with(Item::stored(&format!("{n}.png"), &png_header(8000, 12_000)))
    });
    let doc = ComicFormat
        .open(stream_of(large.build(), "large.cbz"), &OpenCx::default())
        .unwrap();
    let _census = settled(&*doc, &[0, 1]);
    let spread = doc.block(BlockId(1));
    let pair = &spread.as_image().unwrap().source;
    assert_eq!(pair.size_px(), (16_000, 12_000));
    assert!(pair.can_draw_at((1600, 1200)));
    assert!(!pair.can_draw_at((8000, 6000)));
    assert_eq!(
        pair.render((8000, 6000)).unwrap_err().0,
        "too large to show"
    );

    // Folders in the contents, cleaned of what names no folder: `..`, a
    // leading `/`, and controls of the writing's direction.
    let folders = Zip::new()
        .with(Item::stored("../Part One/1.png", &page(1)))
        .with(Item::stored("/Part \u{202e}Two/2.png", &page(2)));
    let contents = opened(folders.build()).unwrap().contents().unwrap();
    let titles: Vec<(u8, u32, &str)> = contents
        .iter()
        .map(|h| match h.at {
            HeadingAt::Unit(at) => (h.level, at.unit, &*h.title),
            HeadingAt::Text(_) => panic!("a comic's heading is on its page"),
        })
        .collect();
    assert_eq!(titles, [(1, 0, "Part One"), (1, 1, "Part Two")]);
}

/// `bytes` as a stream of all of them, called `hint` were it a file.
fn stream_of(bytes: Vec<u8>, hint: &str) -> Input {
    Input::Stream {
        store: Arc::new(MemStore::new(bytes)),
        name: "stdin".to_owned(),
        hint: Some(PathBuf::from(hint)),
    }
}

/// A PNG saying it is `width` by `height` pixels and holding none: its
/// signature, its header, an empty data chunk and its end.
fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut header = width.to_be_bytes().to_vec();
    header.extend(height.to_be_bytes());
    // 8 bits, RGBA, the one compression, filter and no interlace.
    header.extend([8, 6, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in
        [(&b"IHDR"[..], &header[..]), (b"IDAT", b""), (b"IEND", b"")]
    {
        let mut chunk = kind.to_vec();
        chunk.extend(data);
        let mut crc = flate2::Crc::new();
        crc.update(&chunk);
        png.extend((data.len() as u32).to_be_bytes());
        png.extend(chunk);
        png.extend(crc.sum().to_be_bytes());
    }
    png
}

/// The spread holding page `page` of `doc`, drawn whole once its pages have
/// come (taking in each pairing told made anew meanwhile): the colour of each
/// page in it.
fn drawn_when_come(
    doc: &dyn Document,
    told: &std::sync::mpsc::Receiver<Progress>,
    page: u64,
) -> Vec<[u8; 3]> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let id = doc.block_holding(BlockId(page)).unwrap();
        let block = doc.block(id);
        let source = &block.as_image().unwrap().source;
        if source.render(source.size_px()).is_ok()
            && source.unshown().is_empty()
        {
            return drawn(doc, id.0);
        }
        assert!(Instant::now() < until, "page {page} never came");
        if let Ok(Progress::Remade { blocks }) =
            told.recv_timeout(Duration::from_millis(10))
        {
            doc.take_remade(blocks);
        }
    }
}

/// The first `n` bytes of a raw LZMA stream of zeros as long as it unpacks
/// to, with its properties as 7z writes them (the properties byte, the
/// dictionary's size).
fn lzma_zeros(n: usize) -> (Vec<u8>, Vec<u8>) {
    let options = lzma_rust2::LzmaOptions::with_preset(0);
    let mut packer =
        lzma_rust2::LzmaWriter::new_no_header(Vec::new(), &options, false)
            .unwrap();
    packer.write_all(&vec![0; n]).unwrap();
    let packed = packer.finish().unwrap();
    let mut props = vec![options.get_props()];
    props.extend(options.dict_size.to_le_bytes());
    (packed, props)
}

/// A tar entry: a header for `name` of `kind` saying it holds `size` bytes,
/// then `data`, padded to the next block.
fn tar_entry(
    name: &str,
    kind: tar::EntryType,
    size: u64,
    data: &[u8],
) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_path(name).unwrap();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(0o644);
    header.set_cksum();
    let mut out = header.as_bytes().to_vec();
    out.extend(data);
    out.resize(out.len().next_multiple_of(512), 0);
    out
}

/// A tar archive of `entries`, with its two blocks of zeros at the end.
fn tar_of(entries: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let mut out: Vec<u8> = entries.into_iter().flatten().collect();
    out.extend([0; 1024]);
    out
}

/// What a hostile comic should come to: its pages' names, or why it can't be
/// read.
type Comes = Result<&'static [&'static str], &'static str>;

/// A row of the table: what it is, the comic's bytes, what it comes to, what
/// one of its pages says when read (`Ok` for its bytes), and the most the
/// reading may hold.
struct Hostile {
    what: &'static str,
    bytes: Vec<u8>,
    comes: Comes,
    page: Option<(u32, Result<(), &'static str>)>,
    held: Option<usize>,
}

#[test]
fn hostile_comics_are_refused_or_read_within_their_bounds() {
    let page = || fixture("pages/page1.png");
    let png = page();
    let lzma = [0x03, 0x01, 0x01];
    let (zeros, zeros_props) = lzma_zeros(8 << 20);
    let mut one_giga = vec![0x5D];
    one_giga.extend((1u32 << 30).to_le_bytes());
    let regular = tar::EntryType::Regular;
    let rows = vec![
        Hostile {
            what: "a 7z whose encoded header claims 2 GiB of LZMA zeros",
            bytes: with_encoded_header(&zeros, &lzma, &zeros_props, 2 << 30),
            comes: Err("the file is damaged"),
            page: None,
            held: Some(1 << 20),
        },
        Hostile {
            what: "a 7z header listing a million files",
            bytes: with_header(&listing(1_000_000)),
            comes: Err("this comic is too large to show"),
            page: None,
            held: Some(4 << 20),
        },
        Hostile {
            what: "a 7z block with an LZMA dictionary of 1 GiB",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .coded(&lzma, &one_giga)
                .build(),
            comes: Err("the 7z data needs too much memory"),
            page: None,
            held: None,
        },
        Hostile {
            what: "a 7z block encrypted with AES",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .coded(&[0x06, 0xF1, 0x07, 0x01], &[0xD0, 0x00])
                .build(),
            comes: Err("this comic is locked with a password"),
            page: None,
            held: None,
        },
        Hostile {
            // LZMA2 as it says, 5.3 MB of bytes that may unpack to 5 GiB: no
            // more than 1,032 times as many.
            what: "a solid 7z block claiming 5 GiB",
            bytes: SevenZ::new()
                .with("page1.png", &vec![7; 5_300_000])
                .with("page2.png", &png)
                .coded(&[0x21], &[0x16])
                .claiming(5 << 30)
                .build(),
            comes: Ok(&["page1.png", "page2.png"]),
            page: Some((1, Err("too large to show"))),
            held: None,
        },
        Hostile {
            what: "a stored 7z block saying it unpacks to more than it holds",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .with("page2.png", &png)
                .claiming(1 << 20)
                .build(),
            comes: Err("the file is damaged"),
            page: None,
            held: None,
        },
        Hostile {
            what: "a 7z block unpacking to more than 1,032 times its bytes",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .with("page2.png", &png)
                .coded(&[0x21], &[0x16])
                .claiming(1 << 20)
                .build(),
            comes: Err("the file is damaged"),
            page: None,
            held: None,
        },
        Hostile {
            what: "a 7z of a block a file",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .with("page2.png", &png)
                .block_a_file()
                .build(),
            comes: Ok(&["page1.png", "page2.png"]),
            page: Some((1, Ok(()))),
            held: None,
        },
        Hostile {
            what: "a 7z of a block a file, a page's bytes changed",
            bytes: {
                let mut bytes = SevenZ::new()
                    .with("page1.png", &png)
                    .with("page2.png", &png)
                    .block_a_file()
                    .build();
                bytes[32 + 20] ^= 0xFF;
                bytes
            },
            comes: Ok(&["page1.png", "page2.png"]),
            page: Some((0, Err("the file is damaged"))),
            held: None,
        },
        Hostile {
            what: "a 7z block packed with Deflate",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .with("page2.png", &png)
                .packed(&[0x04, 0x01, 0x08], &[], deflated)
                .build(),
            comes: Ok(&["page1.png", "page2.png"]),
            page: Some((1, Ok(()))),
            held: None,
        },
        Hostile {
            what: "a 7z block packed with BZip2",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .with("page2.png", &png)
                .packed(&[0x04, 0x02, 0x02], &[], bzipped)
                .build(),
            comes: Ok(&["page1.png", "page2.png"]),
            page: Some((1, Ok(()))),
            held: None,
        },
        Hostile {
            what: "a 7z block packed in a way few doesn't read (PPMd)",
            bytes: SevenZ::new()
                .with("page1.png", &png)
                .with("page2.png", &png)
                .coded(&[0x03, 0x04, 0x01], &[0x06, 0x00, 0x00, 0x00, 0x01])
                .build(),
            comes: Ok(&["page1.png", "page2.png"]),
            page: Some((0, Err("few can't read this kind of 7z data"))),
            held: None,
        },
        Hostile {
            what: "70,000 tar entries",
            bytes: tar_of(
                (0..70_000)
                    .map(|n| tar_entry(&format!("{n}.png"), regular, 0, b"")),
            ),
            comes: Err("this comic is too large to show"),
            page: None,
            held: None,
        },
        Hostile {
            what: "a GNU long name of 100 MiB, whose file is passed over",
            bytes: tar_of([
                tar_entry(
                    "././@LongLink",
                    tar::EntryType::GNULongName,
                    100 << 20,
                    &vec![b'a'; 100 << 20],
                ),
                tar_entry("page0.png", regular, png.len() as u64, &png),
                tar_entry("page1.png", regular, png.len() as u64, &png),
            ]),
            comes: Ok(&["page1.png"]),
            page: Some((0, Ok(()))),
            held: Some(1 << 20),
        },
        Hostile {
            what: "a tar entry running past the end",
            bytes: tar_of([tar_entry("page1.png", regular, 1 << 20, &png)]),
            comes: Err("the file is damaged"),
            page: None,
            held: None,
        },
        Hostile {
            what: "a zip with no pictures",
            bytes: Zip::new()
                .with(Item::stored("notes.txt", b"no pictures here"))
                .build(),
            comes: Err("this comic holds no pictures"),
            page: None,
            held: None,
        },
        Hostile {
            what: "a zip with an encrypted page",
            bytes: Zip::new()
                .with(Item::stored("page1.png", &png).with_flags(1))
                .build(),
            comes: Err("this comic is locked with a password"),
            page: None,
            held: None,
        },
    ];
    for row in rows {
        let what = row.what;
        let store: Arc<dyn ByteStore> = Arc::new(MemStore::new(row.bytes));
        let before = reset();
        let started = cpu_time();
        let file = ComicFile::open(store, None, "hostile");
        let took = cpu_time() - started;
        let held = PEAK.load(Ordering::Relaxed) - before;
        assert!(took < Duration::from_secs(1), "{what}: {took:?}");
        if let Some(most) = row.held {
            assert!(held < most, "{what}: held {held} bytes");
        }
        let file = match (file, row.comes) {
            (Err(why), Err(want)) => {
                assert_eq!(why.to_string(), want, "{what}");
                continue;
            }
            (Ok(file), Ok(_)) => file,
            (got, want) => panic!("{what}: {got:?}, not {want:?}"),
        };
        let pages: Vec<&str> = (0..file.pages())
            .map(|p| file.page_name(p).unwrap())
            .collect();
        assert_eq!(pages, row.comes.unwrap(), "{what}");
        if let Some((page, want)) = row.page {
            let got = page_of(&file, page);
            assert_eq!(
                got.as_ref().map(|_| ()).map_err(String::as_str),
                want,
                "{what}"
            );
            // A page read is the picture every row's pages are.
            if let Ok(bytes) = got {
                assert_eq!(*bytes, *png, "{what}");
            }
        }
    }
}

/// `bytes` packed as 7z's Deflate packs them: a raw deflate stream.
fn deflated(bytes: &[u8]) -> Vec<u8> {
    let mut packer = flate2::write::DeflateEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    );
    packer.write_all(bytes).unwrap();
    packer.finish().unwrap()
}

/// `bytes` packed as 7z's BZip2 packs them: a bzip2 stream.
fn bzipped(bytes: &[u8]) -> Vec<u8> {
    let mut packer = bzip2::write::BzEncoder::new(
        Vec::new(),
        bzip2::Compression::default(),
    );
    packer.write_all(bytes).unwrap();
    packer.finish().unwrap()
}

/// What is done to a comic's bytes.
#[derive(Clone, Debug)]
enum Harm {
    /// Cut short there.
    Cut(prop::sample::Index),
    /// A byte flipped there.
    Flip(prop::sample::Index, u8),
    /// Bytes spliced in there.
    Splice(prop::sample::Index, &'static [u8]),
}

/// What means something to one reader or another, spliced into an archive.
const SPLICED: &[&[u8]] = &[
    b"PK\x03\x04",
    b"PK\x05\x06",
    b"PK\x01\x02",
    b"7z\xBC\xAF\x27\x1C",
    b"ustar\x0000",
    b"\x00",
    b"\xFF\xFF\xFF\xFF",
    b"\x17\x06",
    b"<Page Image=\"0\" Type=\"Deleted\"/>",
    b"<Manga>YesAndRightToLeft</Manga>",
];

fn harm() -> impl Strategy<Value = Harm> {
    prop_oneof![
        any::<prop::sample::Index>().prop_map(Harm::Cut),
        (any::<prop::sample::Index>(), 1..=u8::MAX)
            .prop_map(|(at, bits)| Harm::Flip(at, bits)),
        (any::<prop::sample::Index>(), prop::sample::select(SPLICED))
            .prop_map(|(at, piece)| Harm::Splice(at, piece)),
    ]
}

/// `bytes` with `harms` done to them, one after another.
fn harmed(mut bytes: Vec<u8>, harms: &[Harm]) -> Vec<u8> {
    for harm in harms {
        match harm {
            Harm::Cut(index) => bytes.truncate(index.index(bytes.len() + 1)),
            Harm::Flip(index, bits) => {
                if !bytes.is_empty() {
                    let at = index.index(bytes.len());
                    bytes[at] ^= bits;
                }
            }
            Harm::Splice(index, piece) => {
                let at = index.index(bytes.len() + 1);
                bytes.splice(at..at, piece.iter().copied());
            }
        }
    }
    bytes
}

/// Why a comic can't be read.
const COMIC_REASONS: &[&str] = &[
    "few can't read RAR archives",
    "this comic holds no pictures",
    "this comic is locked with a password",
    "this comic is too large to show",
    "the 7z data needs too much memory",
    "the file is damaged",
];

/// Why one of its pages can't be read.
const PAGE_REASONS: &[&str] = &[
    "still being unpacked",
    "too large to show",
    "the file is damaged",
    "few can't read this kind of 7z data",
    "few can't read this kind of zip entry",
    "this comic is locked with a password",
    "this comic is too large to show",
];

/// Panics anywhere in the process so far, whether caught or not.
static PANICS: AtomicUsize = AtomicUsize::new(0);

/// How many panics there have been so far, counted from the first call.
fn panics() -> usize {
    static COUNTING: Once = Once::new();
    COUNTING.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            PANICS.fetch_add(1, Ordering::SeqCst);
            before(info);
        }));
    });
    PANICS.load(Ordering::SeqCst)
}

/// The three fixtures' bytes, and the 7z fixture's pages again behind a plain
/// header (the fixture's is encoded).
fn samples() -> &'static [Vec<u8>; 4] {
    static SAMPLES: OnceLock<[Vec<u8>; 4]> = OnceLock::new();
    SAMPLES.get_or_init(|| {
        let names = [
            "ComicInfo.xml",
            "page1.png",
            "page2.png",
            "page3.png",
            "page6.png",
        ];
        let plain = names
            .iter()
            .fold(SevenZ::new(), |z, name| {
                z.with(name, &fixture(&format!("pages/{name}")))
            })
            .build();
        [
            fixture("small.cbz"),
            fixture("small.cbt"),
            fixture("small.cb7"),
            plain,
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn any_bytes_open_as_a_comic_or_say_why(
        sample in 0..4usize,
        harms in prop::collection::vec(harm(), 1..6),
    ) {
        let bytes = harmed(samples()[sample].clone(), &harms);
        // A 7z's CRCs made right again, so the harm reaches the reading of
        // its headers.
        let bytes = if sample >= 2 {
            with_crcs_made_right(bytes)
        } else {
            bytes
        };
        let before = panics();
        let outcome = std::thread::spawn(move || {
            let started = cpu_time();
            let said = match opened(bytes) {
                Ok(file) => {
                    let _ = (file.facts(), file.title(), file.contents());
                    let pages =
                        (0..file.pages()).map(|p| page_of(&file, p).err());
                    Ok(pages.collect::<Vec<_>>())
                }
                Err(e) => Err(e.to_string()),
            };
            (said, cpu_time() - started)
        })
        .join();
        let (said, took) = outcome.expect("no panic reaches the reader");
        match said {
            Ok(pages) => {
                for why in pages.iter().flatten() {
                    prop_assert!(
                        PAGE_REASONS.contains(&why.as_str()),
                        "{why}"
                    );
                }
            }
            Err(why) => {
                prop_assert!(COMIC_REASONS.contains(&why.as_str()), "{why}")
            }
        }
        prop_assert_eq!(panics(), before, "a panic, caught or not");
        prop_assert!(took < Duration::from_secs(2), "{took:?}");
    }
}
