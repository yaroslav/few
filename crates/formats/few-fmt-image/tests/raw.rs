//! Camera RAW files: shown through the JPEG preview the camera stored in
//! them, the largest one, turned as the camera recorded.

mod common;

use common::raster::detect;
use common::raw::*;
use common::*;
use few_doc::RgbaImage;
use few_format::Confidence;
use proptest::prelude::*;

/// What a RAW file named `name` shows: its format, its size and the
/// picture drawn at that size.
fn shown(name: &str, bytes: &[u8]) -> (&'static str, (u32, u32), RgbaImage) {
    let scratch = Scratch::new();
    let doc = open(&scratch.file(name, bytes))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let image = image_of(&*doc);
    let size = image.source.size_px();
    let drawn = image
        .source
        .render(size)
        .unwrap_or_else(|e| panic!("{name}: {}", e.0));
    (image.source.format(), size, drawn)
}

/// What a RAW file named `name` that can't be shown gives: its format, its
/// size and the reason drawing it fails.
fn refused(name: &str, bytes: &[u8]) -> (&'static str, (u32, u32), String) {
    let scratch = Scratch::new();
    let doc = open(&scratch.file(name, bytes))
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let image = image_of(&*doc);
    let reason = match image.source.render((8, 8)) {
        Err(e) => e.0,
        Ok(_) => panic!("{name} drawn"),
    };
    (image.source.format(), image.source.size_px(), reason)
}

/// The colours near the corners of `img` (a pixel in, as JPEG blurs the
/// edges): top-left, top-right, bottom-left, bottom-right.
fn inner_corners(img: &RgbaImage) -> [[u8; 4]; 4] {
    let (r, b) = (img.width - 2, img.height - 2);
    [
        pixel(img, 1, 1),
        pixel(img, r, 1),
        pixel(img, 1, b),
        pixel(img, r, b),
    ]
}

fn assert_shows(img: &RgbaImage, want: [[u8; 3]; 4], what: &str) {
    let got = inner_corners(img);
    let close = got.iter().zip(want).all(|(got, want)| near(*got, want, 40));
    assert!(close, "{what}: corners {got:?}, wanted {want:?}");
}

/// Upright quadrants: red, green, then blue, yellow.
const UPRIGHT: [[u8; 3]; 4] = [RED, GREEN, BLUE, YELLOW];

const NO_PREVIEW: &str = "no preview in this RAW file";

#[test]
fn each_camera_format_is_found_and_shows_its_preview_or_its_thumbnail() {
    let q = quadrants();
    // The name the status row gives, the file's name, the file. Files
    // named "picture" are found by what they hold alone, as from a pipe.
    let cases: Vec<(&str, &str, Vec<u8>)> = vec![
        ("DNG preview", "picture", dng(&q, None)),
        ("CR2 preview", "picture", cr2(&q, None)),
        ("NEF preview", "a.nef", nef(&q, None)),
        ("ARW preview", "A.ARW", arw(&q)),
        ("PEF preview", "picture", pef(&q, None)),
        ("SRW preview", "picture", srw(&q)),
        (
            "ORF preview",
            "picture",
            orf(Olympus::Olympus, false, &q, None),
        ),
        (
            "ORF preview",
            "picture",
            orf(Olympus::OmSystem, false, &q, None),
        ),
        ("RW2 preview", "picture", rw2(&q, None)),
        ("RAF preview", "picture", raf(&q)),
    ];
    for (format, name, bytes) in cases {
        assert_eq!(
            detect(name, &bytes),
            Some(Confidence::Magic),
            "{format} {name}"
        );
        let (got, size, drawn) = shown(name, &bytes);
        assert_eq!((got, size), (format, (48, 32)), "{name}");
        assert_shows(&drawn, UPRIGHT, format);
    }

    {
        // A DNG whose only JPEG is its sensor data, lossless: the thumbnail
        // first is what there is to show.
        let (got, size, drawn) =
            shown("picture", &dng(&lossless_frame(), None));
        assert_eq!((got, size), ("DNG preview", (4, 4)));
        assert!(near(pixel(&drawn, 2, 2), THUMBNAIL, 0));
        // A reduced grey picture first, as a monochrome camera keeps its
        // thumbnail.
        let mut t = Tiff::new(false);
        let raw = sensor(&mut t, 1);
        let mut first = grey_page(&mut t);
        first.extend([long(SUB_IFDS, raw), dng_version()]);
        let first = t.ifd(&first, 0);
        let (got, size, drawn) = shown("picture", &t.first(first));
        assert_eq!((got, size), ("DNG preview", (4, 4)));
        assert!(near(pixel(&drawn, 2, 2), [GREY; 3], 0));
    }
}

#[test]
fn loops_and_impossible_counts_end_and_keep_what_they_can() {
    let q = quadrants();
    // A directory with the quadrants, its next directory being `next`.
    let with_preview = |t: &mut Tiff, next: u32| {
        let jpeg = t.put(&q);
        let mut entries = jpeg_at(jpeg, q.len()).to_vec();
        entries.push(short(COMPRESSION, 6));
        t.ifd(&entries, next)
    };
    let mut files: Vec<(&str, Vec<u8>, bool)> = Vec::new();

    // The first directory comes after itself.
    let mut t = Tiff::new(false);
    let first = with_preview(&mut t, 0);
    // Past its three entries.
    t.patch(first + 2 + 3 * 12, first);
    files.push(("its own next", t.first(first), true));

    // A sub-directory leads back to the first, and two directories after
    // each other.
    let mut t = Tiff::new(true);
    let sub = t.reserve(1);
    let second = t.reserve(1);
    let first = t.ifd(&[long(SUB_IFDS, sub)], second);
    t.fill(sub, &[long(SUB_IFDS, first)], first);
    let preview = with_preview(&mut t, first);
    t.fill(second, &[long(SUB_IFDS, preview)], first);
    files.push(("cycles", t.first(first), true));

    // Counts as large as they can be: sub-directories, strips, a maker's
    // note, and a directory at the very end that claims 65535 entries.
    let mut t = Tiff::new(false);
    let preview = with_preview(&mut t, 0);
    let note = t.ifd(&[at(MAKER_NOTE, UNDEFINED, u32::MAX, 8)], 0);
    let huge = t.ifd(
        &[
            at(SUB_IFDS, LONG, u32::MAX, 8),
            at(STRIP_OFFSETS, LONG, u32::MAX, 8),
            long(EXIF_IFD, note),
        ],
        0,
    );
    let ends = t.ifd(&[long(SUB_IFDS, 0)], 0);
    let subs = t.sub_ifds(&[huge, ends]);
    let first = t.ifd(&[subs], preview);
    let mut bytes = t.first(first);
    let many = bytes.len() as u32;
    bytes.extend(u16::MAX.to_le_bytes());
    // The value of the one entry of `ends`.
    let value = ends as usize + 2 + 8;
    bytes[value..value + 4].copy_from_slice(&many.to_le_bytes());
    files.push(("huge counts", bytes, true));

    // An Olympus note whose settings are the note itself.
    let mut t = Tiff::with_header(b"IIRO\0\0\0\0", false);
    let mut note = Tiff::with_header(b"OLYMPUS\0II\x03\0", false);
    let main = note.reserve(1);
    note.fill(main, &[at(OLYMPUS_SETTINGS, IFD, 1, main)], main);
    let note = note.bytes();
    let note_at = t.put(&note);
    let exif = t.reserve(2);
    let entries = [
        at(MAKER_NOTE, UNDEFINED, note.len() as u32, note_at),
        long(EXIF_IFD, exif),
    ];
    t.fill(exif, &entries, exif);
    let first = t.ifd(&[long(EXIF_IFD, exif)], 0);
    files.push(("a note in a loop", t.first(first), false));

    // Directories a hundred thousand long, and a hundred thousand deep,
    // the quadrants at the end of each.
    for deep in [false, true] {
        let mut t = Tiff::new(false);
        let mut next = with_preview(&mut t, 0);
        for _ in 0..100_000 {
            next = if deep {
                t.ifd(&[long(SUB_IFDS, next)], 0)
            } else {
                t.ifd(&[short(COMPRESSION, 1)], next)
            };
        }
        files.push(("far away", t.first(next), false));
    }

    for (what, bytes, found) in files {
        let started = std::time::Instant::now();
        if found {
            assert_eq!(shown("a.nef", &bytes).1, (48, 32), "{what}");
        } else {
            assert_eq!(refused("a.nef", &bytes).2, NO_PREVIEW, "{what}");
        }
        assert!(started.elapsed().as_secs() < 2, "{what}: took too long");
    }
}

/// Every kind of RAW file, each with the quadrants as its preview.
fn every_kind() -> Vec<(&'static str, Vec<u8>)> {
    let q = quadrants();
    vec![
        ("a.dng", dng(&q, Some(6))),
        ("a.cr2", cr2(&q, Some(3))),
        ("a.nef", nef(&with_orientation(&q, 8), Some(8))),
        ("a.arw", arw(&q)),
        ("a.pef", pef(&q, Some(1))),
        ("a.srw", srw(&q)),
        ("a.orf", orf(Olympus::Olympus, true, &q, None)),
        ("b.orf", orf(Olympus::OmSystem, false, &q, Some(6))),
        ("a.rw2", rw2(&with_orientation(&q, 6), Some(6))),
        ("a.raf", raf(&with_orientation(&q, 3))),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Whatever bytes change in a RAW file and wherever it is cut, opening
    /// and drawing it ends in a picture or a reason, by its name and
    /// without one: never a panic, never a size beyond the limits.
    #[test]
    fn damaged_raw_files_never_panic(
        which in any::<prop::sample::Index>(),
        changes in prop::collection::vec(
            (any::<prop::sample::Index>(), any::<u8>()),
            1..8,
        ),
        words in prop::collection::vec(
            (
                any::<prop::sample::Index>(),
                prop::sample::select(vec![0, 1, 0x7FFF_FFFF, u32::MAX]),
            ),
            0..3,
        ),
        keep in prop::option::of(any::<prop::sample::Index>()),
    ) {
        let mut kinds = every_kind();
        let (name, mut bytes) = kinds.swap_remove(which.index(kinds.len()));
        for (at, value) in changes {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        // Offsets and counts set to what breaks arithmetic.
        for (at, value) in words {
            let at = at.index(bytes.len() - 3);
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        if let Some(keep) = keep {
            bytes.truncate(keep.index(bytes.len()) + 1);
        }
        common::raster::ends_well(name, &bytes);
        prop_assert_eq!(common::by_content::ends_well(&bytes), Ok(()));
    }

}
