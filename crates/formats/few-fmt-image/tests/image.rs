mod common;

use common::*;
use few_fmt_image::{ImageFormat, picture_in_memory, picture_size};
use few_format::{Confidence, Format, Probe};
use std::path::Path;
use std::sync::Arc;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn detect(path: &str, head: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: Some(Path::new(path)),
        head,
    })
}

#[test]
fn png_and_jpeg_are_found_by_signature_and_bad_ones_fail_with_a_reason() {
    let png = std::fs::read(fixture("quadrants.png")).unwrap();
    let jpeg = std::fs::read(fixture("quadrants.jpg")).unwrap();
    assert_eq!(ImageFormat.name(), "image");
    assert_eq!(detect("x.txt", &png), Some(Confidence::Magic));
    assert_eq!(detect("x", &jpeg), Some(Confidence::Magic));
    assert_eq!(detect("x.png", b"just some text\n"), None);
    assert_eq!(detect("x.jpg", b""), None);
    assert_eq!(
        detect("x.png", &PNG_SIGNATURE[..7]),
        None,
        "a cut signature"
    );
    assert_eq!(detect("x.jpg", b"\xFF\xD8"), None, "a cut signature");

    {
        let scratch = Scratch::new();
        let png = std::fs::read(fixture("quadrants.png")).unwrap();

        // Cut in the middle of the pixel data: the header (so the size) is
        // intact.
        let cut = scratch.file("cut.png", &png[..png.len() - 40]);
        let doc = open(&cut).unwrap();
        let image = image_of(&*doc);
        assert_eq!(image.source.size_px(), (64, 32));
        let err = image.source.render((64, 32)).unwrap_err();
        assert!(!err.0.is_empty());

        // A header that claims more than few will decode.
        let doc = open(&fixture("huge.png")).unwrap();
        let image = image_of(&*doc);
        assert_eq!(image.source.size_px(), (1, 1), "never the claimed size");
        let err = image.source.render((10, 10)).unwrap_err();
        assert_eq!(err.0, "too large to show");

        // Not an image after the signature: no document at all.
        let junk = scratch.file("junk.png", PNG_SIGNATURE);
        assert!(open(&junk).is_err());
    }
}

/// `quadrants.jpg` (red top-left, green top-right, blue bottom-left, yellow
/// bottom-right, 48 by 32) with EXIF orientation `orientation` added.
fn quadrants_oriented(orientation: u8) -> Vec<u8> {
    let jpeg = std::fs::read(fixture("quadrants.jpg")).unwrap();
    let mut exif =
        b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0"
            .to_vec();
    exif.extend([orientation, 0, 0, 0, 0, 0, 0]);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend(((exif.len() + 2) as u16).to_be_bytes());
    out.extend(exif);
    out.extend(&jpeg[2..]);
    out
}

#[test]
fn every_exif_orientation_shows_upright() {
    let scratch = Scratch::new();
    // Orientation, shown size, then the colours at the shown top-left,
    // top-right, bottom-left and bottom-right.
    type Row = (u8, (u32, u32), [[u8; 3]; 4]);
    let table: [Row; 4] = [
        (3, (48, 32), [YELLOW, BLUE, GREEN, RED]),
        (8, (32, 48), [GREEN, YELLOW, RED, BLUE]),
        (5, (32, 48), [RED, BLUE, GREEN, YELLOW]),
        (6, (32, 48), [BLUE, RED, YELLOW, GREEN]),
    ];
    for (orientation, size, corners) in table {
        let path = scratch.file("o.jpg", &quadrants_oriented(orientation));
        let doc = open(&path).unwrap();
        let image = image_of(&*doc);
        assert_eq!(image.source.size_px(), size, "orientation {orientation}");
        let shown = image.source.render(size).unwrap();
        assert_eq!((shown.width, shown.height), size);
        let (r, b) = (size.0 - 2, size.1 - 2);
        let got = [(1, 1), (r, 1), (1, b), (r, b)];
        for ((x, y), want) in got.into_iter().zip(corners) {
            assert!(
                near(pixel(&shown, x, y), want, 40),
                "orientation {orientation} at ({x}, {y})"
            );
        }
    }
}

#[test]
fn a_file_swapped_for_a_huge_one_after_opening_fails_to_render() {
    let scratch = Scratch::new();
    let path = scratch
        .file("a.png", &std::fs::read(fixture("quadrants.png")).unwrap());
    let doc = open(&path).unwrap();
    scratch.file("a.png", &png_claiming(16_384, 8_192));
    let started = std::time::Instant::now();
    assert!(image_of(&*doc).source.render((8, 8)).is_err());
    assert!(started.elapsed().as_secs() < 5, "gave up quickly");
}

#[test]
fn a_pictures_first_bytes_tell_its_size_as_drawing_it_reads_it() {
    // A BMP, which the crate keeps no fixture of: 7 by 5, written by the
    // image crate.
    let bmp = {
        let pixels = image::RgbaImage::from_pixel(
            7,
            5,
            image::Rgba([10, 20, 30, 255]),
        );
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut out, image::ImageFormat::Bmp)
            .unwrap();
        out.into_inner()
    };
    let read = |name: &str| std::fs::read(fixture(name)).unwrap();
    let rows = [
        ("JPEG", read("quadrants.jpg")),
        ("a JPEG its Exif turns", read("rotated.jpg")),
        ("PNG", read("quadrants.png")),
        ("a PNG past the limits", read("huge.png")),
        ("GIF", read("animated.gif")),
        ("WebP", read("animated.webp")),
        ("BMP", bmp),
    ];
    for (what, bytes) in rows {
        let drawn = picture_in_memory(Arc::from(bytes.as_slice()))
            .unwrap()
            .size_px();
        let head = &bytes[..bytes.len().min(64 << 10)];
        assert_eq!(picture_size(head), Some(drawn), "{what}");
    }
    // A head cut before the size says nothing, nor does a format told
    // otherwise.
    assert_eq!(picture_size(&read("quadrants.jpg")[..20]), None);
    assert_eq!(picture_size(&read("quadrants.avif")), None);
}
