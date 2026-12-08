//! JPEG XL pictures: found by their signature, bare or in their container,
//! decoded to sRGB at 8 bits with their transparency, turned once as the
//! header says, refused with a reason when broken or too large, and given up
//! on when a decode never ends.
//!
//! The fixtures were made with libjxl's `cjxl` 0.12.0 from `quadrants.png`
//! (64 by 32: red and green above, blue and yellow below) and from small
//! pictures drawn with ImageMagick 7.1:
//!
//! - `quadrants.jxl`: `cjxl quadrants.png quadrants.jxl -d 0`, a bare
//!   codestream, lossless
//! - `quadrants-container.jxl`: `-d 0 --container=1`, the codestream in a
//!   `jxlc` box
//! - `quadrants-lossy.jxl`: `-d 1`, in XYB; its image header is all defaults
//! - `progressive.jxl`: `-d 1 -p`
//! - `grey.jxl`: `-d 0` of a 16 by 8 grey picture, 64 on the left half and
//!   192 on the right (`magick -size 16x8 xc:'rgb(64,64,64)' \( -size 8x8
//!   xc:'rgb(192,192,192)' \) -geometry +8+0 -composite -colorspace Gray
//!   -type Grayscale grey.png`)
//! - `alpha.jxl`: `-d 0` of a 32 by 16 picture, opaque red on the left half
//!   and green at alpha 128 on the right (`magick -size 32x16 xc:red -alpha
//!   set \( -size 16x16 xc:'rgba(0,255,0,0.50196)' \) -geometry +16+0
//!   -compose copy -composite PNG32:alpha.png`)
//! - `animated.jxl`: `-d 0` of a GIF of two 8 by 8 frames, green then blue
//!   (`magick -size 8x8 xc:'#00ff00' xc:'#0000ff' -set delay 50 -loop 0
//!   anim.gif`)
//! - `rotated.jxl`: `cjxl rotated.jpg rotated.jxl`, the JPEG recompressed
//!   without loss: orientation 6 in the codestream, the JPEG's Exif (also
//!   orientation 6) in a Brotli-compressed box, the codestream in `jxlp`
//!   boxes
//! - `icc-profile.jxl`: `-d 0` of `magick quadrants.png -profile
//!   rgb-curve.icc`, where `rgb-curve.icc` is a 508-byte ICC 2.1 display
//!   profile written for this test: sRGB's primaries adapted to D50, and
//!   for each channel a tone curve of 16 points (x^1.6 x 0.9 + x x 0.1)
//!   that no transfer function JPEG XL names matches
//! - `tall.jxl`: `-d 1` of a 1170 by 16000 grey shading, the shape of a
//!   long phone screenshot (`magick -size 1170x16000
//!   gradient:white-gray80 tall.png`)

mod common;

use common::by_content::*;
use common::*;
use few_doc::ImageSource;
use few_fmt_image::{ImageFormat, JxlImage};
use few_format::{Confidence, Format, Probe};
use std::path::Path;

fn jxl(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

fn detect(path: Option<&str>, head: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: path.map(Path::new),
        head,
    })
}

#[test]
fn jpeg_xl_is_found_by_its_signature_and_each_kind_shows_its_colours() {
    let scratch = Scratch::new();
    for name in [
        "quadrants.jxl",
        "quadrants-container.jxl",
        // Its codestream in pieces (jxlp boxes), after other boxes.
        "rotated.jxl",
    ] {
        let file = jxl(name);
        for path in [Some("notes.txt"), None] {
            assert_eq!(
                detect(path, &file),
                Some(Confidence::Magic),
                "{name} as {path:?}"
            );
        }
        // Under another format's name it opens as what it is.
        let doc = open(&scratch.file("photo.png", &file)).unwrap();
        assert_eq!(image_of(&*doc).source.format(), "JPEG XL", "{name}");
    }
    // And another format's file under a JPEG XL name opens as that format.
    let png = std::fs::read(fixture("quadrants.png")).unwrap();
    assert_eq!(detect(Some("a.jxl"), &png), Some(Confidence::Magic));
    let doc = open(&scratch.file("a.jxl", &png)).unwrap();
    assert_eq!(image_of(&*doc).source.format(), "PNG");

    {
        let (dark, light) = ([64, 64, 64, 255], [192, 192, 192, 255]);
        let (red, half_green) = (OPAQUE_RED, [0, 255, 0, 128]);
        // The file, its size, its corners and how far lossy coding may move
        // them.
        let table = [
            ("quadrants.jxl", (64, 32), QUADRANTS, 0),
            ("quadrants-lossy.jxl", (64, 32), QUADRANTS, 16),
            // Coded in passes, each adding detail: the last pass is the
            // picture.
            ("progressive.jxl", (64, 32), QUADRANTS, 16),
            // Grey, shown in its own shades.
            ("grey.jxl", (16, 8), [dark, light, dark, light], 0),
            // With an alpha channel.
            ("alpha.jxl", (32, 16), [red, half_green, red, half_green], 0),
        ];
        for (name, size, want, tolerance) in table {
            let doc = open(&fixture(name))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            let image = image_of(&*doc);
            assert_eq!(image.source.format(), "JPEG XL", "{name}");
            assert_eq!(image.source.size_px(), size, "{name}");
            let shown = image.source.render(size).unwrap();
            assert_eq!((shown.width, shown.height), size, "{name}");
            assert_corners(&shown, want, tolerance, name);
        }
    }
}

#[test]
fn the_turn_its_header_gives_is_applied_once() {
    // rotated.jpg is 32 by 16 as stored, and its Exif says to turn it a
    // quarter clockwise. Recompressed, the codestream says the same turn,
    // and the Exif, kept in a box beside it, still does too. It shows as
    // few shows the JPEG: upright, 16 by 32, turned once.
    let jpeg = open(&fixture("rotated.jpg")).unwrap();
    let jpeg = image_of(&*jpeg);
    let doc = open(&fixture("rotated.jxl")).unwrap();
    let image = image_of(&*doc);
    assert_eq!(image.source.size_px(), (16, 32));
    assert_eq!(jpeg.source.size_px(), (16, 32));
    let shown = image.source.render((16, 32)).unwrap();
    let want = corners(&jpeg.source.render((16, 32)).unwrap());
    assert_corners(&shown, want, 2, "rotated.jxl");
    let (r, g, b, y) = (OPAQUE_RED, OPAQUE_GREEN, OPAQUE_BLUE, OPAQUE_YELLOW);
    assert_corners(&shown, [b, r, y, g], 4, "rotated.jxl");
}

#[test]
fn the_decoders_own_count_refusing_more_is_too_large_as_its_trace_says() {
    // jxl-oxide counts what it allocates for pictures and refuses to go
    // past a limit: few sets it to what its budget leaves. However the
    // refusal comes back (as the allocation that failed, or, in a lossy
    // picture, as an error of a later part of the frame, the decoder having
    // stopped at the refused one), the picture is too large to show.
    for name in ["quadrants.jxl", "quadrants-lossy.jxl"] {
        for limit in [0, 4000] {
            let image = JxlImage::open(&fixture(name))
                .unwrap()
                .with_tracker_limit(limit);
            assert_eq!(
                image.render((8, 8)).unwrap_err().0,
                "too large to show",
                "{name} with {limit} bytes"
            );
        }
    }

    {
        // The decoder's count says each refusal in an event at the trace
        // level, which few listens to: no feature of the tracing crate may
        // leave those events out.
        assert_eq!(
            tracing::level_filters::STATIC_MAX_LEVEL,
            tracing::level_filters::LevelFilter::TRACE
        );
    }
}

#[test]
fn boxes_before_the_codestream_are_read_through_up_to_16_mib() {
    // quadrants-container.jxl is its signature box and file type box (32
    // bytes), then its codestream box. Another box between them, as Exif
    // and XMP may be, is read past to find the image header: up to 16 MiB of
    // the file.
    let file = jxl("quadrants-container.jxl");
    let after = |bytes: usize| {
        let mut out = file[..32].to_vec();
        out.extend_from_slice(&(bytes as u32 + 8).to_be_bytes());
        out.extend_from_slice(b"free");
        out.resize(out.len() + bytes, 0);
        out.extend_from_slice(&file[32..]);
        out
    };
    assert_corners(&shown(&after(1 << 20)), QUADRANTS, 0, "after 1 MiB");
    assert_eq!(
        opened_size(&after(16 << 20)),
        Err("the file describes no picture near its start".into())
    );
}

#[test]
fn a_tall_picture_draws_at_the_sizes_whose_drawing_fits() {
    // Three and two times its size (sixel's), 3200 and 2340 pixels wide,
    // its drawing takes more than a drawing may; at its own size it fits,
    // and its decode keeps within its own budget.
    let image = JxlImage::open(&fixture("tall.jxl")).unwrap();
    assert_eq!(image.size_px(), (1170, 16000));
    assert!(!image.draws_smoothly((2340, 32000)));
    assert!(image.draws_smoothly((1170, 16000)));
    assert!(image.planned_bytes((1170, 16000)).unwrap() <= 1 << 30);
    // Asked to draw it three times its size anyway, it says it is too
    // large, before decoding it.
    assert_eq!(
        image.render((3200, 43761)).unwrap_err().0,
        "too large to show"
    );
}
