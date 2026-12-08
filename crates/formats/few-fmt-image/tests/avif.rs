//! AVIF pictures: found by their brand, decoded at their bit depth with the
//! colours, transparency, rotation and mirroring their file gives, refused
//! with a reason when broken or too large, and given up on when a decode
//! never ends.
//!
//! The fixtures were made with libavif's `avifenc` 1.4.2 (libaom 3.15.1),
//! from `quadrants.png` (64 by 32: red and green above, blue and yellow
//! below) and from small pictures drawn with ImageMagick:
//!
//! - `quadrants.avif`: `-q 90 -d 8 -y 420 -r full --cicp 1/13/6` (BT.601)
//! - `quadrants-limited.avif`: `-q 90 -d 8 -y 420 -r limited --cicp 1/13/6`
//! - `quadrants-10bit.avif`: `-q 90 -d 10 -y 422 -r limited --cicp 1/13/1`
//!   (BT.709)
//! - `quadrants-12bit.avif`: `-q 90 -d 12 -y 444 -r full --cicp 1/13/9`
//!   (BT.2020)
//! - `quadrants-12bit-limited.avif`: `-q 90 -d 12 -y 444 -r limited --cicp
//!   1/13/1`
//! - `quadrants-lossless.avif`: `-l` (4:4:4 with the identity matrix)
//! - `progressive.avif`: `--progressive -q 60`, a picture in two layers, its
//!   data in two pieces
//! - `transformed.avif`: `-q 90 --irot 1 --imir 1`
//! - `grey.avif`: `-q 90 -y 400` of a 16 by 8 grey picture, 64 on the left
//!   half and 192 on the right
//! - `alpha.avif`: `-q 90 --qalpha 100` of a 32 by 16 picture, opaque red on
//!   the left half and green at alpha 128 on the right; `premultiplied.avif`
//!   the same with `--premultiply`
//! - `premultiplied-clear.avif`: `-q 90 --qalpha 100 --premultiply` of a 32
//!   by 16 picture, green at alpha 128 on the left half and clear (alpha 0)
//!   on the right
//! - `grain.avif`: `-d 8 -y 420 -q 70 -a denoise-noise-level=50` of a 64 by
//!   32 picture of noise: its stream carries film grain
//! - `noise.avif`: `-d 8 -y 420 -q 90` of a 128 by 128 picture of noise:
//!   10 392 bytes of AV1 data
//! - `sequence.avif`: `-q 90 green.png blue.png`, an image sequence of two
//!   8 by 8 frames, green then blue
//!
//! and with ffmpeg and SVT-AV1 4.2 from `quadrants.png` (`-c:v libsvtav1
//! -svtav1-params forced-max-frame-width=W:forced-max-frame-height=H`), a 64
//! by 32 frame in a stream that allows larger ones: `large-max.avif` up to
//! 16 384 by 8 704, `small-max.avif` up to 128 by 64.

mod common;

use common::avif::*;
use common::by_content::*;
use common::*;
use few_doc::ImageSource;
use few_fmt_image::{AvifImage, ImageFormat};
use few_format::{Confidence, Format, Probe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

fn detect(path: &str, head: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: Some(Path::new(path)),
        head,
    })
}

/// sequence.avif with only `avis` among its brands: its file type box says
/// `avis`, then the minor version, then `avif avis msf1 …`; the first
/// compatible brand becomes `msf1` too.
fn avis_only() -> Vec<u8> {
    let file = avif("sequence.avif");
    let compatible = content(&file, b"ftyp") + 8;
    assert_eq!(&file[compatible..compatible + 4], b"avif");
    patched(file, compatible, b"msf1")
}

#[test]
fn avif_is_found_by_its_brands_and_each_kind_shows_its_colours() {
    let scratch = Scratch::new();
    let still = avif("quadrants.avif");
    let sequence = avif("sequence.avif");
    let cases = [
        ("still", still.clone()),
        ("sequence", sequence),
        ("only avis", avis_only()),
        // Another main brand, with AVIF among the compatible ones.
        ("compatible", patched(still.clone(), 8, b"mif1")),
    ];
    for (what, file) in &cases {
        assert_eq!(
            detect("notes.txt", file),
            Some(Confidence::Magic),
            "{what}"
        );
        let doc = open(&scratch.file("photo.png", file)).unwrap();
        assert_eq!(image_of(&*doc).source.format(), "AVIF", "{what}");
    }

    /// A file type box of `major` and `compatible` brands, then a free box
    /// whose type is `next`.
    fn ftyp(
        major: &[u8; 4],
        compatible: &[&[u8; 4]],
        next: &[u8; 4],
    ) -> Vec<u8> {
        let size = 16 + 4 * compatible.len() as u32;
        let mut out = size.to_be_bytes().to_vec();
        out.extend_from_slice(b"ftyp");
        out.extend_from_slice(major);
        out.extend_from_slice(&[0; 4]);
        for brand in compatible {
            out.extend_from_slice(*brand);
        }
        out.extend_from_slice(&8u32.to_be_bytes());
        out.extend_from_slice(next);
        out
    }
    // (A HEIC file type box is a picture's too, HEIC's: `tests/heic.rs`.)
    let not_avif = [
        ("MP4", ftyp(b"isom", &[b"isom", b"iso2", b"mp41"], b"free")),
        // "avif" just past the end of the box is not one of its brands.
        ("a brand past the box", ftyp(b"mif1", &[b"miaf"], b"avif")),
    ];
    for (what, head) in not_avif {
        assert_eq!(detect("x.avif", &head), None, "{what}");
    }
    assert_eq!(detect("x.avif", &still[..11]), None, "cut in the brand");
    assert_eq!(detect("x.avif", b"Notes on ftypavif\n"), None, "text");

    {
        let (dark, light) = ([64, 64, 64, 255], [192, 192, 192, 255]);
        // The file, its size, its corners and how far lossy coding may move
        // them.
        let table = [
            // 8-bit 4:2:0, BT.601, full range.
            ("quadrants.avif", (64, 32), QUADRANTS, 8),
            // 10-bit 4:2:2, BT.709, limited range.
            ("quadrants-10bit.avif", (64, 32), QUADRANTS, 8),
            // 12-bit 4:4:4, BT.2020 at full range.
            ("quadrants-12bit.avif", (64, 32), QUADRANTS, 8),
            // The identity matrix: green, blue and red stored as they are,
            // and lossless, so exact.
            ("quadrants-lossless.avif", (64, 32), QUADRANTS, 0),
            // In two layers, its data in two pieces: the last layer is the
            // picture.
            ("progressive.avif", (64, 32), QUADRANTS, 8),
            // Grey only.
            ("grey.avif", (16, 8), [dark, light, dark, light], 2),
        ];
        for (name, size, want, tolerance) in table {
            let doc = open(&fixture(name))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            let image = image_of(&*doc);
            assert_eq!(image.source.format(), "AVIF", "{name}");
            assert_eq!(image.source.size_px(), size, "{name}");
            let shown = image.source.render(size).unwrap();
            assert_eq!((shown.width, shown.height), size, "{name}");
            assert_corners(&shown, want, tolerance, name);
        }
    }
}

#[test]
fn transparency_rotation_and_mirroring_come_from_the_file() {
    let half_green = [0, 255, 0, 128];
    let clear = [0, 0, 0, 0];
    // alpha.avif with the URN of its auxiliary item saying depth, not alpha:
    // that item is not its transparency, which it then has none of.
    let file = avif("alpha.avif");
    let urn = content(&file, b"auxC") + 4;
    let depth_urn = b"urn:mpeg:mpegB:cicp:systems:auxiliary:depth";
    let depth = patched(file, urn, depth_urn);
    let cases = [
        // Opaque red on the left, green at alpha 128 on the right.
        ("alpha", avif("alpha.avif"), [OPAQUE_RED, half_green]),
        // The same premultiplied: stored as half-bright green, shown as
        // green.
        (
            "premultiplied",
            avif("premultiplied.avif"),
            [OPAQUE_RED, half_green],
        ),
        // Premultiplied green at alpha 128 on the left, clear on the right:
        // nothing to divide by there.
        (
            "clear",
            avif("premultiplied-clear.avif"),
            [half_green, clear],
        ),
        ("depth", depth, [OPAQUE_RED, OPAQUE_GREEN]),
    ];
    for (what, file, [left, right]) in cases {
        let shown = shown(&file);
        assert_eq!((shown.width, shown.height), (32, 16), "{what}");
        assert_corners(&shown, [left, right, left, right], 4, what);
    }

    {
        // transformed.avif is `quadrants.avif` turned a quarter anticlockwise
        // (irot 1) and then mirrored left to right (imir 1). With its angle
        // and axis changed, and the mirroring left out, each way shows as
        // libavif shows it: the corners are top-left, top-right, bottom-left,
        // bottom-right; `None` is no mirroring, 0 swaps top and bottom, 1
        // left and right.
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
        let base = avif("transformed.avif");
        let irot = content(&base, b"irot");
        let imir = content(&base, b"imir");
        // The mirroring is the last property the primary item is associated
        // with, in the last byte of the association box; association 0 is
        // none.
        let ipma = content(&base, b"ipma") - 8;
        let mirroring = ipma + be32(&base, ipma) as usize - 1;
        for (angle, axis, want) in table {
            let file = patched(base.clone(), irot, &[angle]);
            let file = match axis {
                Some(axis) => patched(file, imir, &[axis]),
                None => patched(file, mirroring, &[0]),
            };
            let what = format!("angle {angle}, axis {axis:?}");
            let doc = open(&scratch.file("t.avif", &file)).unwrap();
            let image = image_of(&*doc);
            let size = if angle % 2 == 1 { (32, 64) } else { (64, 32) };
            assert_eq!(image.source.size_px(), size, "{what}");
            let shown = image.source.render(size).unwrap();
            assert_corners(&shown, want, 8, &what);
        }
    }
}

#[test]
fn a_decoder_thread_that_dies_leaves_a_reason_and_few_going_on() {
    static WORKER_CAUGHT: AtomicBool = AtomicBool::new(false);
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    static LET_GO: AtomicBool = AtomicBool::new(false);
    static ENDED: AtomicBool = AtomicBool::new(false);
    // As when one of rav1d's own threads panics: the decode waits for it for
    // good (here until the test lets it go). The panic counts as caught (the
    // app's hook leaves the terminal alone), and the picture is given up on
    // at its deadline, once.
    let image = AvifImage::open(&fixture("quadrants.avif"))
        .unwrap()
        .with_hook(Duration::from_millis(100), || {
            STARTED.fetch_add(1, Ordering::Relaxed);
            let worker = std::thread::Builder::new()
                .name("rav1d-worker-0".to_owned())
                .spawn(|| {
                    WORKER_CAUGHT
                        .store(few_doc::panic_is_caught(), Ordering::Relaxed);
                    panic!("a decoder thread failed");
                })
                .unwrap();
            assert!(worker.join().is_err());
            while !LET_GO.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
            ENDED.store(true, Ordering::Relaxed);
        });
    assert_eq!(
        image.render((8, 8)).unwrap_err().0,
        "the picture took too long to draw"
    );
    // Given up on while the decode still waits: told by the decode, not by
    // the clock, which a busy machine stretches.
    assert!(
        !ENDED.load(Ordering::Relaxed),
        "the drawing waited for the decode"
    );
    assert!(WORKER_CAUGHT.load(Ordering::Relaxed));
    // Decoded whole whatever the size, it isn't tried again at any size.
    for target in [(8, 8), (16, 16)] {
        assert_eq!(
            image.render(target).unwrap_err().0,
            "the picture took too long to draw"
        );
    }
    assert_eq!(STARTED.load(Ordering::Relaxed), 1);
    LET_GO.store(true, Ordering::Relaxed);
    // Other threads' panics are not caught for it.
    let other = std::thread::Builder::new()
        .name("few-image".to_owned())
        .spawn(few_doc::panic_is_caught)
        .unwrap();
    assert!(!other.join().unwrap());
}

#[test]
fn what_an_avif_holds_that_few_cant_read_is_refused_with_a_reason() {
    let file = avif("quadrants.avif");
    // The item type, after the entry's version, flags, ID and protection.
    let item_type = content(&file, b"infe") + 8;
    let grid = patched(file.clone(), item_type, b"grid");
    assert_eq!(reason(&grid), "AVIF pictures in tiles can't be shown");
    let hevc = patched(file, item_type, b"hvc1");
    assert_eq!(reason(&hevc), "the picture is not AV1");

    {
        // quadrants.avif with `n` empty free boxes between its file type box
        // and its meta box; its data moves on by as much (the location box's
        // one extent offset, past its version and flags, sizes, item count,
        // and the item's ID, data reference and extent count).
        let with_boxes = |n: usize| {
            let file = avif("quadrants.avif");
            let meta = content(&file, b"meta") - 8;
            let mut out = file[..meta].to_vec();
            for _ in 0..n {
                out.extend_from_slice(&8u32.to_be_bytes());
                out.extend_from_slice(b"free");
            }
            out.extend_from_slice(&file[meta..]);
            let offset = content(&out, b"iloc") + 8 + 6;
            let moved = be32(&out, offset) + 8 * n as u32;
            patched(out, offset, &moved.to_be_bytes())
        };
        // The meta box is the 64th box.
        assert_corners(
            &shown(&with_boxes(62)),
            QUADRANTS,
            8,
            "62 boxes between",
        );
        assert_eq!(
            reason(&with_boxes(63)),
            "the file describes no picture near its start"
        );
    }

    {
        // quadrants.avif's file type box, then a meta box of zeros: at 16 MiB
        // it is read (and describes nothing); a byte more and it isn't.
        let file = avif("quadrants.avif");
        let ftyp = &file[..content(&file, b"meta") - 8];
        let with_meta = |content_len: u32| {
            let mut out = ftyp.to_vec();
            out.extend_from_slice(&(content_len + 8).to_be_bytes());
            out.extend_from_slice(b"meta");
            out.resize(out.len() + content_len as usize, 0);
            out
        };
        let limit = 16 * 1024 * 1024;
        assert_eq!(
            reason(&with_meta(limit)),
            "the file has no picture to show"
        );
        assert_eq!(
            reason(&with_meta(limit + 1)),
            "the file's description of its picture is too large"
        );
    }

    {
        // The alpha item of alpha.avif (32 by 16) pointed at another file's
        // picture, appended to it. The location boxes are version 0 with
        // 4-byte offsets and lengths: version and flags, the sizes, the item
        // count, then per item its ID, data reference, extent count and one
        // extent (offset, length). In alpha.avif the second item is the alpha
        // item.
        let item = |iloc: usize, n: usize| iloc + 8 + 14 * n + 6;
        let with_alpha_of = |name: &str| {
            let other = avif(name);
            let extent = item(content(&other, b"iloc"), 0);
            let (offset, length) =
                (be32(&other, extent) as usize, be32(&other, extent + 4));
            let mut file = avif("alpha.avif");
            let appended = file.len() as u32;
            file.extend_from_slice(&other[offset..offset + length as usize]);
            let alpha = item(content(&file, b"iloc"), 1);
            let file = patched(file, alpha, &appended.to_be_bytes());
            patched(file, alpha + 4, &length.to_be_bytes())
        };
        let cases = [
            (
                "grey.avif",
                "its transparency is 16×8 pixels, not 32×16 like its picture",
            ),
            // 64 by 32: refused at its frame's header.
            (
                "quadrants.avif",
                "its transparency is larger than its picture",
            ),
        ];
        for (name, want) in cases {
            assert_eq!(reason(&with_alpha_of(name)), want, "{name}");
        }
    }

    {
        let scratch = Scratch::new();
        // Too wide; each side allowed but more than 512 MiB decoded.
        for (w, h) in [(16_385, 32), (12_000, 12_000)] {
            let doc = open(
                &scratch.file("big.avif", &claiming("quadrants.avif", w, h)),
            )
            .unwrap();
            let image = image_of(&*doc);
            assert_eq!(
                image.source.size_px(),
                (1, 1),
                "{w}x{h}: never the claim"
            );
            assert_eq!(image.source.claimed_px(), Some((w, h)));
            let err = image.source.render((8, 8)).unwrap_err();
            assert_eq!(err.0, "too large to show", "{w}x{h}");
        }
        // A size the frame is not: smaller (the decoder stops at the frame's
        // header, before it takes room for its pixels), larger, or the same
        // number of pixels in another shape.
        let cases = [
            (
                (60, 32),
                "its picture is larger than the 60×32 pixels its file says",
            ),
            (
                (32, 64),
                "its picture is 64×32 pixels, not the 32×64 its file says",
            ),
        ];
        for ((w, h), want) in cases {
            let doc = open(
                &scratch.file("odd.avif", &claiming("quadrants.avif", w, h)),
            )
            .unwrap();
            let image = image_of(&*doc);
            assert_eq!(image.source.size_px(), (w, h));
            assert_eq!(image.source.render((8, 8)).unwrap_err().0, want);
        }
        // No pixels at all.
        assert_eq!(
            reason(&claiming("quadrants.avif", 0, 32)),
            "the image is empty"
        );
    }
}
