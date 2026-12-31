//! HEIC pictures: found by their brand and their HEVC primary item, in
//! every build. On macOS the system's own decoder (ImageIO) draws them;
//! elsewhere a build with the `heic` feature decodes them with heic-rs.
//! Either shows them at their bit depth, with the colours, transparency,
//! cropping, rotation and mirroring their file gives, and refuses broken or
//! too large ones with a reason; a build with neither opens them as
//! pictures it can't read, never as text. What both decoders do is tested
//! through each one the build has (both on macOS with the `heic` feature,
//! the system's chosen first).
//!
//! The fixtures were made on macOS 27.0 with `sips`, with ImageMagick
//! 7.1.2-32 (libheif 1.23.5) and with libheif 1.23.6's `heif-enc`, from
//! `quadrants.png` (64 by 32: red and green above, blue and yellow below)
//! and `rotated.jpg` (the same, stored 32 by 16 with Exif orientation 6):
//!
//! - `quadrants.heic`: `sips -s format heic quadrants.png --out
//!   quadrants.heic`
//! - `quadrants-grid.heic`: `magick quadrants.png -filter point -resize
//!   1100x600! PNG24:grid.png`, then `sips -s format heic grid.png --out
//!   quadrants-grid.heic`: three by two tiles of 512 by 512, cut to 1100
//!   by 600
//! - `rotated.heic`: `sips -s format heic rotated.jpg --out rotated.heic`:
//!   turned by its `irot` property, and its Exif data still says to turn
//!   it, as an iPhone's photos do
//! - `quadrants-10bit.heic`: `magick quadrants.png -depth 10
//!   quadrants-10bit.heic`: coded 64 by 64 and cut to 64 by 32 (`clap`),
//!   with no colour box; its stream says BT.601 at full range
//! - `transformed.heic`: `magick quadrants.png -orient LeftTop
//!   transformed.heic`: cut, turned (`irot` 3) and mirrored (`imir` 1)
//! - `quadrants-limited.heic`: `heif-enc -q 90 --matrix_coefficients 1
//!   --full_range_flag 0 quadrants.png -o quadrants-limited.heic`: BT.709
//!   at limited range, in its colour box and in its stream
//! - `quadrants-12bit.heic`: `magick quadrants.png -depth 12
//!   quadrants-12bit.heic`: the same at 12 bits
//! - `alpha.heic`: `magick -size 32x16 xc:none -fill "rgba(255,0,0,1)"
//!   -draw "rectangle 0,0 15,15" -fill "rgba(0,255,0,0.5)" -draw
//!   "rectangle 16,0 31,15" -depth 8 PNG32:alpha.png`, then `magick
//!   alpha.png -quality 90 alpha.heic`: opaque red on the left half, green
//!   at alpha 128 on the right
//! - `muted.heic`: `magick -size 32x16 xc:"rgb(128,128,128)"
//!   xc:"rgb(200,100,50)" +append \( -size 32x16 xc:"rgb(50,100,200)"
//!   xc:"rgb(30,60,30)" +append \) -append +repage -depth 8
//!   PNG24:muted.png`, then `magick muted.png muted.heic`: quadrants of
//!   colours that full and limited range show apart, with no colour box;
//!   its stream says BT.601 at full range
//! - `thin.heic`: `magick -size 1500x2 xc:'#ff0000' xc:'#00ff00' +append
//!   PNG24:thin.png`, then `sips -s format heic thin.png --out thin.heic`:
//!   3000 by 2, red on the left half and green on the right
//! - `textured-422.heic` and `textured-444.heic`: `magick quadrants.png
//!   -filter point -resize 128x64! \( -size 96x32 xc: -seed 7 +noise
//!   Random \) -geometry +16+16 -composite -depth 8 PNG24:textured.png`,
//!   then `heif-enc -q 95 -p chroma=422 textured.png -o
//!   textured-422.heic` (libheif 1.23.7), and the same with `chroma=444`:
//!   the quadrants at 128 by 64 with noise across the middle, where they
//!   meet, so the coding takes small blocks, in 4:2:2 and in 4:4:4
//!
//! The colours and turns these tests expect are libheif's (`heif-dec`
//! 1.23.6 and 1.23.7).
//!
//! ImageIO decodes on its own and turns the colours each file describes
//! into sRGB, so its colours differ a little: on macOS 27.0 they came within
//! 3 levels of libheif's at every corner, and within 2 of heic-rs's. The
//! tests allow 4 (`SYSTEM_TOLERANCE`), as for heic-rs, for what a macOS
//! update may move.

mod common;

use common::avif::{claiming, content};
use common::heic::*;
use common::*;
use few_fmt_image::ImageFormat;
use few_format::{Confidence, Format, Probe};
use std::path::Path;

/// What a file is taken for by its start, as much as telling formats apart
/// reads of it.
fn detect(path: &str, file: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: Some(Path::new(path)),
        head: &file[..file.len().min(few_format::PROBE_LEN)],
    })
}

/// Every fixture with the size it shows at.
const FIXTURES: [(&str, (u32, u32)); 12] = [
    ("muted.heic", (64, 32)),
    ("quadrants.heic", (64, 32)),
    ("quadrants-grid.heic", (1100, 600)),
    ("rotated.heic", (16, 32)),
    ("quadrants-10bit.heic", (64, 32)),
    ("quadrants-12bit.heic", (64, 32)),
    ("transformed.heic", (32, 64)),
    ("quadrants-limited.heic", (64, 32)),
    ("alpha.heic", (32, 16)),
    ("thin.heic", (3000, 2)),
    ("textured-422.heic", (128, 64)),
    ("textured-444.heic", (128, 64)),
];

/// quadrants.heic with `major` as its major brand and `compatible` as its
/// five compatible ones.
fn branded(major: &[u8; 4], compatible: [&[u8; 4]; 5]) -> Vec<u8> {
    let mut file = patched(heic("quadrants.heic"), 8, major);
    for (i, brand) in compatible.iter().enumerate() {
        file = patched(file, 16 + 4 * i, *brand);
    }
    file
}

/// `file` with every `from` turned into `to`.
fn replaced(file: &[u8], from: &[u8; 4], to: &[u8; 4]) -> Vec<u8> {
    let mut out = file.to_vec();
    let mut at = 0;
    while let Some(found) = out[at..].windows(4).position(|w| w == from) {
        out[at + found..at + found + 4].copy_from_slice(to);
        at += found + 4;
    }
    out
}

#[test]
fn heic_is_found_by_its_brand_and_its_hevc_picture() {
    let scratch = Scratch::new();
    for (name, _) in FIXTURES {
        let file = heic(name);
        let nameless = ImageFormat.detect(&Probe {
            path: None,
            head: &file,
        });
        assert_eq!(
            nameless,
            Some(Confidence::Magic),
            "{name} without a name"
        );
        let doc = open(&scratch.file("photo.png", &file)).unwrap();
        assert_eq!(image_of(&*doc).source.format(), "HEIC", "{name}");
    }
    // Each brand of HEVC pictures, and HEIF's own (`mif1`, `msf1`), whose
    // picture could be of any coding: as the major brand, or among the
    // compatible ones.
    let other = b"miaf";
    for brand in [b"heix", b"msf1"] {
        let what = String::from_utf8_lossy(brand);
        let major = branded(brand, [other; 5]);
        assert_eq!(detect("x", &major), Some(Confidence::Magic), "{what}");
        let compatible = branded(other, [other, other, brand, other, other]);
        assert_eq!(
            detect("x", &compatible),
            Some(Confidence::Magic),
            "{what}"
        );
    }
    // A brand of HEVC pictures says so on its own, however far the
    // description lies; HEIF's own needs the description to say its
    // picture is HEVC.
    let far = |file: &[u8]| with_box_before_meta(file, b"free", 70_000);
    let file = far(&branded(b"hevs", [other; 5]));
    assert_eq!(detect("x", &file), Some(Confidence::Magic), "far");
    let file = heic("quadrants.heic");
    let grid = heic("quadrants-grid.heic");
    let not_heic = [
        ("no brand of ours", branded(other, [other; 5])),
        ("HEIF's, far", far(&branded(b"mif1", [other; 5]))),
        // A picture coded otherwise, alone or in the tiles of a grid,
        // whatever the brand says.
        ("AV1", replaced(&file, b"hvc1", b"av01")),
        ("AV1 tiles", replaced(&grid, b"hvc1", b"av01")),
        ("text", b"A note on ftypheic files\n".to_vec()),
    ];
    for (what, head) in not_heic {
        assert_eq!(detect("x.heic", &head), None, "{what}");
    }
    // What tells the picture's coding comes early in the description: a
    // file cut later is still known by it, a file cut sooner by its brand.
    for keep in [12, content(&file, b"ipco")] {
        let cut = &file[..keep];
        assert_eq!(
            detect("x", cut),
            Some(Confidence::Magic),
            "cut to {keep}"
        );
    }
    // A picture made of HEVC pictures otherwise than as a grid.
    let overlay = replaced(&grid, b"grid", b"iovl");
    assert_eq!(detect("x", &overlay), Some(Confidence::Magic), "overlay");
}

#[cfg(not(feature = "heic"))]
#[test]
fn without_a_decoder_a_heic_file_is_a_picture_this_build_cant_read() {
    // Without the `heic` feature and without the system's decoder (as on
    // every system but macOS): its size as its description gives it, cut
    // and turned as it says, the size a build that reads HEIC shows it at;
    // drawn, it says why it isn't, from a file and from memory alike.
    few_fmt_image::heic_system_decoder_on_this_thread(false);
    let cant = "this build can't read HEIC";
    let far = with_box_before_meta(&heic("quadrants.heic"), b"free", 70_000);
    for (name, bytes) in FIXTURES
        .iter()
        .map(|(name, _)| (*name, heic(name)))
        .chain([("described past the first 64 KiB", far)])
    {
        let size = FIXTURES
            .iter()
            .find(|(fixture, _)| *fixture == name)
            .map_or((64, 32), |(_, size)| *size);
        let scratch = Scratch::new();
        for doc in [
            open(&scratch.file("photo.heic", &bytes)),
            open_from_memory(&bytes),
        ] {
            let image = image_of(&*doc.unwrap());
            assert_eq!(image.source.format(), "HEIC", "{name}");
            assert_eq!(image.source.size_px(), size, "{name}");
            assert_eq!(
                image.source.render(size).unwrap_err().0,
                cant,
                "{name}"
            );
        }
    }
    // A size past the limits never reaches the layout.
    let scratch = Scratch::new();
    let big = claiming("quadrants.heic", 16_385, 32);
    let doc = open(&scratch.file("big.heic", &big)).unwrap();
    let image = image_of(&*doc);
    assert_eq!(image.source.size_px(), (1, 1));
    assert_eq!(image.source.render((8, 8)).unwrap_err().0, cant);
}

/// How far the system's colours may stray from libheif's (see the header).
#[cfg(target_os = "macos")]
const SYSTEM_TOLERANCE: u8 = 4;

#[cfg(any(feature = "heic", target_os = "macos"))]
mod decoded {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use few_doc::ImageSource;
    use few_fmt_image::HeicImage;

    use super::common::by_content::ends_well;

    use super::*;

    fn rgba([r, g, b]: [u8; 3]) -> [u8; 4] {
        [r, g, b, 255]
    }

    /// quadrants-grid.heic with the colour box its grid and its tiles
    /// share saying BT.709 (the tiles' streams say BT.601), and the grid's
    /// own association with it taken away, so its tiles alone say it.
    fn colour_on_the_tiles_alone() -> Vec<u8> {
        let file = heic("quadrants-grid.heic");
        // `nclx`, the primaries and the transfer, then the matrix.
        let matrix = content(&file, b"colr") + 8;
        let mut file = patched(file, matrix, &[0, 1]);
        let colr = property_index(&file, b"colr");
        let be16 = |file: &[u8], at: usize| {
            u16::from_be_bytes([file[at], file[at + 1]])
        };
        // The grid is the primary item.
        let grid = be16(&file, content(&file, b"pitm") + 4);
        // Past the version and flags (0: an item in 16 bits, an
        // association in 8), the entries: an item, how many associations,
        // and each, its top bit saying whether it is essential.
        let ipma = content(&file, b"ipma");
        assert_eq!(be32(&file, ipma), 0, "version 0, no flags");
        let (mut at, mut taken) = (ipma + 8, 0);
        for _ in 0..be32(&file, ipma + 4) {
            let item = be16(&file, at);
            let listed = at + 3..at + 3 + usize::from(file[at + 2]);
            for a in listed.clone() {
                if item == grid && file[a] & 0x7F == colr {
                    // Association 0 is none.
                    file[a] = 0;
                    taken += 1;
                }
            }
            at = listed.end;
        }
        assert_eq!(taken, 1);
        file
    }

    /// A decoder of HEIC pictures this build has.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Decoder {
        /// The system's own: ImageIO, on macOS.
        #[cfg(target_os = "macos")]
        System,
        /// heic-rs, in a build with the `heic` feature.
        #[cfg(feature = "heic")]
        HeicRs,
    }

    impl Decoder {
        /// Every decoder this build has.
        const ALL: &[Decoder] = &[
            #[cfg(target_os = "macos")]
            Decoder::System,
            #[cfg(feature = "heic")]
            Decoder::HeicRs,
        ];

        /// Makes the pictures this thread opens from now on decode with
        /// it.
        fn choose(self) {
            let system = match self {
                #[cfg(target_os = "macos")]
                Decoder::System => true,
                #[cfg(feature = "heic")]
                Decoder::HeicRs => false,
            };
            few_fmt_image::heic_system_decoder_on_this_thread(system);
        }

        /// How far its colours may stray from libheif's.
        fn tolerance(self) -> u8 {
            match self {
                #[cfg(target_os = "macos")]
                Decoder::System => SYSTEM_TOLERANCE,
                #[cfg(feature = "heic")]
                Decoder::HeicRs => 4,
            }
        }
    }

    #[test]
    fn each_kind_of_file_shows_its_colours() {
        let limited =
            [[255, 0, 0], [1, 255, 0], [1, 0, 255], [254, 255, 0]].map(rgba);
        let half_green = [0, 255, 1, 128];
        let muted = [
            [128, 128, 128],
            [200, 100, 50],
            [50, 100, 199],
            [30, 61, 30],
        ];
        // Read as BT.709 where its streams say BT.601.
        let told_by_the_tiles =
            [[255, 25, 0], [0, 215, 0], [0, 15, 255], [255, 240, 0]];
        let table = [
            // 8 bits, BT.601 at full range, as sips writes.
            ("quadrants.heic", heic("quadrants.heic"), QUADRANTS),
            // Six tiles put together and cut to the picture.
            (
                "quadrants-grid.heic",
                heic("quadrants-grid.heic"),
                QUADRANTS,
            ),
            // 10 bits, cut from 64 by 64; no colour box, so the stream's
            // description counts.
            (
                "quadrants-10bit.heic",
                heic("quadrants-10bit.heic"),
                QUADRANTS,
            ),
            // BT.709 at limited range.
            (
                "quadrants-limited.heic",
                heic("quadrants-limited.heic"),
                limited,
            ),
            // No colour box either; its stream says BT.601 at full range.
            ("muted.heic", heic("muted.heic"), muted.map(rgba)),
            // Transparency from its alpha picture.
            (
                "alpha.heic",
                heic("alpha.heic"),
                [OPAQUE_RED, half_green, OPAQUE_RED, half_green],
            ),
            // Chroma half as wide, and at every pixel, coded in small
            // blocks.
            ("textured-422.heic", heic("textured-422.heic"), QUADRANTS),
            ("textured-444.heic", heic("textured-444.heic"), QUADRANTS),
            // A grid with no colour box of its own takes its tiles'.
            (
                "tiles.heic",
                colour_on_the_tiles_alone(),
                told_by_the_tiles.map(rgba),
            ),
        ];
        let scratch = Scratch::new();
        for &decoder in Decoder::ALL {
            decoder.choose();
            for (name, bytes, want) in &table {
                let what = format!("{decoder:?}: {name}");
                let doc = open(&scratch.file(name, bytes))
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                let image = image_of(&*doc);
                let size = image.source.size_px();
                let shown = image.source.render(size).unwrap();
                assert_eq!((shown.width, shown.height), size, "{what}");
                assert_corners(&shown, *want, decoder.tolerance(), &what);
            }
        }
    }

    #[test]
    fn crops_turns_and_mirrors_are_applied_in_order_and_exif_never_again() {
        {
            // transformed.heic is cut to 64 by 32, turned a quarter
            // anticlockwise three times (irot 3) and mirrored (imir 1). With
            // its angle and axis changed, and the mirroring left out, each
            // way shows as libheif shows it: the corners are top-left,
            // top-right, bottom-left, bottom-right; `None` is no mirroring, 0
            // swaps top and bottom, 1 left and right.
            let (r, g, b, y) =
                (OPAQUE_RED, OPAQUE_GREEN, OPAQUE_BLUE, OPAQUE_YELLOW);
            let table: [(u8, Option<u8>, [[u8; 4]; 4]); 6] = [
                (0, Some(0), [b, y, r, g]),
                (0, Some(1), [g, r, y, b]),
                (1, None, [g, y, r, b]),
                (1, Some(0), [r, b, g, y]),
                (2, None, [y, b, g, r]),
                (3, None, [b, r, y, g]),
            ];
            let scratch = Scratch::new();
            let base = heic("transformed.heic");
            let irot = content(&base, b"irot");
            let imir = content(&base, b"imir");
            // The mirroring is the last property the picture is associated
            // with, in the last byte of the association box; association 0 is
            // none.
            let ipma = content(&base, b"ipma") - 8;
            let mirroring = ipma + be32(&base, ipma) as usize - 1;
            for &decoder in Decoder::ALL {
                decoder.choose();
                for (angle, axis, want) in table {
                    let file = patched(base.clone(), irot, &[angle]);
                    let file = match axis {
                        Some(axis) => patched(file, imir, &[axis]),
                        None => patched(file, mirroring, &[0]),
                    };
                    let what =
                        format!("{decoder:?}: angle {angle}, axis {axis:?}");
                    let doc = open(&scratch.file("t.heic", &file)).unwrap();
                    let image = image_of(&*doc);
                    let size =
                        if angle % 2 == 1 { (32, 64) } else { (64, 32) };
                    assert_eq!(image.source.size_px(), size, "{what}");
                    let shown = image.source.render(size).unwrap();
                    assert_corners(&shown, want, 8, &what);
                }
            }
        }

        {
            // Stored 32 by 16; irot and Exif orientation 6 both say a quarter
            // turn clockwise.
            let (r, g, b, y) =
                (OPAQUE_RED, OPAQUE_GREEN, OPAQUE_BLUE, OPAQUE_YELLOW);
            for &decoder in Decoder::ALL {
                decoder.choose();
                let doc = open(&fixture("rotated.heic")).unwrap();
                let image = image_of(&*doc);
                assert_eq!(image.source.size_px(), (16, 32), "{decoder:?}");
                let shown = image.source.render((16, 32)).unwrap();
                assert_corners(
                    &shown,
                    [b, r, y, g],
                    8,
                    &format!("{decoder:?}"),
                );
            }
        }
    }

    #[test]
    fn a_size_beyond_the_limits_is_refused_before_decoding() {
        static STARTED: AtomicUsize = AtomicUsize::new(0);
        let scratch = Scratch::new();
        let opened = |name: &str, bytes: &[u8]| {
            HeicImage::open(&scratch.file(name, bytes))
                .unwrap()
                .with_hook(Duration::from_secs(8), || {
                    STARTED.fetch_add(1, Ordering::Relaxed);
                })
        };
        let cases = [
            // What its description says: too wide; each side allowed but
            // more than 512 MiB decoded.
            ("wide", claiming("quadrants.heic", 16_385, 32), (16_385, 32)),
            (
                "many pixels",
                claiming("quadrants.heic", 12_000, 12_000),
                (12_000, 12_000),
            ),
            // What its stream says, whatever the description does: pictures
            // too wide, or too many pixels for each to be decoded. A
            // decoder makes room for them before it decodes a thing.
            (
                "a wide stream",
                sps_claiming("quadrants.heic", 16_400, 32),
                (16_400, 32),
            ),
            (
                "a large stream",
                sps_claiming("quadrants.heic", 16_384, 16_384),
                (16_384, 16_384),
            ),
        ];
        for &decoder in Decoder::ALL {
            decoder.choose();
            STARTED.store(0, Ordering::Relaxed);
            for (what, bytes, claim) in &cases {
                let what = format!("{decoder:?}: {what}");
                let image = opened("big.heic", bytes);
                assert_eq!(
                    image.size_px(),
                    (1, 1),
                    "{what}: never the claim"
                );
                assert_eq!(image.claimed_px(), Some(*claim), "{what}");
                let err = image.render((8, 8)).unwrap_err();
                assert_eq!(err.0, "too large to show", "{what}");
            }
            let started = STARTED.load(Ordering::Relaxed);
            assert_eq!(started, 0, "{decoder:?}: nothing was decoded");
            // An ordinary picture is.
            let image = opened("a.heic", &heic("quadrants.heic"));
            assert!(image.render((8, 8)).is_ok(), "{decoder:?}");
            assert_eq!(STARTED.load(Ordering::Relaxed), 1, "{decoder:?}");
        }
    }

    proptest::proptest! {
        #![proptest_config(
            proptest::prelude::ProptestConfig::with_cases(256)
        )]

        /// Whatever happens to a file's description or to its HEVC data
        /// (half the damage lands there), and wherever it is cut, if at all,
        /// opening and drawing it with either decoder ends with a picture
        /// or a reason: never a panic or a crash, and never a size beyond
        /// the limits.
        #[test]
        fn damaged_files_never_panic(
            decoder in proptest::sample::select(Decoder::ALL),
            which in 0usize..FIXTURES.len(),
            flips in proptest::collection::vec(
                (
                    proptest::prelude::any::<bool>(),
                    proptest::prelude::any::<proptest::sample::Index>(),
                    proptest::prelude::any::<u8>(),
                ),
                1..8,
            ),
            keep in proptest::option::of(
                proptest::prelude::any::<proptest::sample::Index>(),
            ),
        ) {
            decoder.choose();
            let mut bytes = heic(FIXTURES[which].0);
            let data = content(&bytes, b"mdat");
            for (in_data, at, value) in flips {
                let at = if in_data {
                    data + at.index(bytes.len() - data)
                } else {
                    at.index(bytes.len())
                };
                bytes[at] = value;
            }
            if let Some(keep) = keep {
                bytes.truncate(keep.index(bytes.len()) + 1);
            }
            proptest::prop_assert_eq!(ends_well(&bytes), Ok(()));
        }
    }
}
