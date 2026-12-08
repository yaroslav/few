//! Decoding a picture whole, to keep it: the same pixels a drawing at its
//! own size shows, whether it sees through, how each format decodes a
//! drawing, and the limits and the time a decode keeps to.

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::raw::{dng, quadrants};
use common::*;
use few_doc::{Decoding, ImageSource};
use few_fmt_image::{AvifImage, Jpeg2000Image, JxlImage};

/// The picture `path` opens as.
fn source(path: &std::path::Path) -> Arc<dyn ImageSource> {
    image_of(&*open(path).unwrap()).source
}

/// An XPM of two by two pixels, the last clear when `clear`.
fn xpm(clear: bool) -> Vec<u8> {
    let last = if clear { "None" } else { "#0000FF" };
    format!(
        "/* XPM */\nstatic char *x[] = {{\n\"2 2 2 1\",\n\"a c #FF0000\",\n\
         \"b c {last}\",\n\"ab\",\n\"aa\"}};\n"
    )
    .into_bytes()
}

/// An XBM of eight by two pixels, half of them set.
const XBM: &[u8] =
    b"#define x_width 8\n#define x_height 2\nstatic char x_bits[] = {\n\
      0x0F, 0xF0 };\n";

/// Every fixture few shows as a picture decoded whole, and whether it is
/// opaque (`None`: the test doesn't say).
fn pictures(scratch: &Scratch) -> Vec<(String, PathBuf, Option<bool>)> {
    let mut all: Vec<(String, PathBuf, Option<bool>)> = [
        ("quadrants.png", Some(true)),
        ("quadrants.jpg", Some(true)),
        ("rotated.jpg", Some(true)),
        ("animated.png", Some(true)),
        ("animated.gif", None),
        ("quadrants.avif", Some(true)),
        ("transformed.avif", Some(true)),
        ("alpha.avif", Some(false)),
        ("premultiplied.avif", Some(false)),
        ("quadrants.jxl", Some(true)),
        ("rotated.jxl", Some(true)),
        ("alpha.jxl", Some(false)),
        ("quadrants.jp2", Some(true)),
        ("alpha.jp2", Some(false)),
        ("quadrants-16bit.psd", Some(true)),
        ("quadrants-grey.psd", Some(true)),
        ("quadrants-256.pcx", Some(true)),
    ]
    .into_iter()
    .map(|(name, opaque)| (name.to_owned(), fixture(name), opaque))
    .collect();
    if cfg!(any(feature = "heic", target_os = "macos")) {
        for (name, opaque) in
            [("quadrants.heic", true), ("alpha.heic", false)]
        {
            all.push((name.to_owned(), fixture(name), Some(opaque)));
        }
    }
    for (name, bytes, opaque) in [
        ("opaque.xpm", xpm(false), true),
        ("clear.xpm", xpm(true), false),
        ("half.xbm", XBM.to_vec(), false),
        ("a.dng", dng(&quadrants(), None), true),
    ] {
        all.push((name.to_owned(), scratch.file(name, &bytes), Some(opaque)));
    }
    all
}

#[test]
fn each_format_decodes_whole_what_it_draws_at_its_own_size() {
    let scratch = Scratch::new();
    for (name, path, opaque) in pictures(&scratch) {
        let picture = source(&path);
        let size = picture.size_px();
        assert_eq!(picture.decoding(size), Decoding::Whole, "{name}");
        let decoded = picture
            .decode_whole()
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let drawn = picture.render(size).unwrap();
        assert_eq!(*decoded.image, drawn, "{name}");
        if let Some(opaque) = opaque {
            assert_eq!(decoded.opaque, opaque, "{name}");
        }
    }
}

#[test]
fn decoding_whole_keeps_to_the_limits_and_the_deadline() {
    // A decode that runs on past its time says so, and the picture is not
    // decoded again: a drawing at its own size is refused without one.
    // Each picture's decodes are counted as they start and as they end.
    type Counts = (Arc<AtomicUsize>, Arc<AtomicUsize>);
    let slow = |(started, ended): &Counts| {
        let (started, ended) = (Arc::clone(started), Arc::clone(ended));
        move || {
            started.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(400));
            ended.fetch_add(1, Ordering::Relaxed);
        }
    };
    let short = Duration::from_millis(50);
    let counts =
        || (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (avif, jxl, jp2) = (counts(), counts(), counts());
    let pictures: Vec<(&str, Box<dyn ImageSource>, &Counts)> = vec![
        (
            "AVIF",
            Box::new(
                AvifImage::open(&fixture("quadrants.avif"))
                    .unwrap()
                    .with_hook(short, slow(&avif)),
            ),
            &avif,
        ),
        (
            "JPEG XL",
            Box::new(
                JxlImage::open(&fixture("quadrants.jxl"))
                    .unwrap()
                    .with_hook(short, slow(&jxl)),
            ),
            &jxl,
        ),
        (
            "JPEG 2000",
            Box::new(
                Jpeg2000Image::open(&fixture("quadrants.jp2"))
                    .unwrap()
                    .with_hook(short, slow(&jp2)),
            ),
            &jp2,
        ),
    ];
    for (name, picture, (started, ended)) in pictures {
        let late = picture.decode_whole().unwrap_err();
        assert_eq!(late.0, "the picture took too long to draw", "{name}");
        let again = picture.render(picture.size_px()).unwrap_err();
        assert_eq!(again.0, late.0, "{name}");
        assert_eq!(
            started.load(Ordering::Relaxed),
            1,
            "{name}: decoded again"
        );
        // The decode given up on ends before the next is asked: only so
        // many may be left running.
        while ended.load(Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    // A picture whose file claims more than may be decoded is not decoded.
    let scratch = Scratch::new();
    let huge =
        source(&scratch.file("huge.png", &png_claiming(100_000, 100_000)));
    assert_eq!(huge.claimed_px(), Some((100_000, 100_000)));
    assert_eq!(huge.decode_whole().unwrap_err().0, "too large to show");
}
