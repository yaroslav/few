mod common;

use common::*;
use few_doc::ImageSource;
use few_fmt_image::{Fonts, ImageFormat, JxlImage, SvgImage};
use few_format::{Confidence, Format, Probe};
use flate2::Compression;
use flate2::write::GzEncoder;
use proptest::prelude::*;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn detect(path: &str, head: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: Some(Path::new(path)),
        head,
    })
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    gzip_at(bytes, Compression::fast())
}

fn gzip_at(bytes: &[u8], level: Compression) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), level);
    gz.write_all(bytes).unwrap();
    gz.finish().unwrap()
}

/// The size an SVG with this opening tag is shown at.
fn size_of(root: &str) -> (u32, u32) {
    let scratch = Scratch::new();
    let svg =
        format!("<svg xmlns=\"http://www.w3.org/2000/svg\" {root}></svg>");
    let path = scratch.file("a.svg", svg.as_bytes());
    image_of(&*open(&path).unwrap()).source.size_px()
}

/// The picture of `svg`; the directory holding its file goes away with the
/// first value.
fn source_of(svg: &str) -> (Scratch, std::sync::Arc<dyn ImageSource>) {
    let scratch = Scratch::new();
    let path = scratch.file("a.svg", svg.as_bytes());
    let source = image_of(&*open(&path).unwrap()).source;
    (scratch, source)
}

const HALF_BLACK: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                          width=\"10\" height=\"10\">\
    <rect width=\"5\" height=\"10\"/></svg>";

#[test]
fn svg_is_found_by_its_root_element_and_sized_by_width_height_or_viewbox() {
    let found = [
        "<svg/>",
        "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        "\u{feff}<svg>",
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg>",
        "<!-- a comment with <html> and <svg in it -->\n<svg>",
        "<?xml version=\"1.0\"?><!-- c --><!DOCTYPE svg PUBLIC \"-//W3C//DTD \
         SVG 1.1//EN\" \
         \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\"><!-- d \
         --><svg>",
        "<!DOCTYPE svg [ <!ENTITY a \"<b>\"> <!-- ] --> ]>\n<svg>",
        "<?xml-stylesheet href=\"a.css\"?><svg\n width=\"3\">",
    ];
    for head in found {
        let found = detect("x", head.as_bytes());
        assert_eq!(found, Some(Confidence::Magic), "{head:?}");
    }
    let not = [
        "",
        "<svg",
        "just some text\n",
        "<?xml version=\"1.0\"?>\n<html><svg></svg></html>",
        "<svg-icon>",
        "<!-- <svg> -->",
        "<!DOCTYPE html><svg>",
        "a <svg> in a sentence",
    ];
    for head in not {
        assert_eq!(detect("x.svg", head.as_bytes()), None, "{head:?}");
    }

    {
        let table: &[(&str, (u32, u32))] = &[
            ("width=\"64\" height=\"32\"", (64, 32)),
            ("width=\"64px\" height=\"32px\"", (64, 32)),
            ("width=\"64\" height=\"32\" viewBox=\"0 0 10 10\"", (64, 32)),
            ("viewBox=\"0 0 100 50\"", (100, 50)),
            ("viewBox=\"10, 20, 40, 30\"", (40, 30)),
            ("", (300, 150)),
            ("viewBox=\"0 0 0 0\"", (300, 150)),
            // One side given: the other follows the viewBox, or is the
            // default.
            ("height=\"20\" viewBox=\"0 0 100 50\"", (40, 20)),
            ("width=\"200\"", (200, 150)),
            // Absolute units count, at 96 pixels to the inch.
            ("width=\"1in\" height=\"0.5in\"", (96, 48)),
            ("width=\"2.54cm\" height=\"25.4mm\"", (96, 96)),
            ("width=\" 10 \" height=\"7.6\"", (10, 8)),
            // Relative units fall back to the viewBox, or to 300 by 150.
            (
                "width=\"50%\" height=\"50%\" viewBox=\"0 0 80 40\"",
                (80, 40),
            ),
            ("width=\"10em\" height=\"4em\"", (300, 150)),
            ("width=\"auto\" height=\"-5\"", (300, 150)),
            // Thin and tiny.
            ("width=\"0.2\" height=\"0.2\"", (1, 1)),
        ];
        for (root, want) in table {
            assert_eq!(size_of(root), *want, "{root}");
        }
    }
}

#[test]
fn svg_renders_crisply_at_the_target_and_text_with_the_system_fonts() {
    let (_dir, source) = source_of(HALF_BLACK);
    // A bitmap scaled up would blur the edge between x = 19 and x = 20; a
    // vector drawing keeps every pixel either black or untouched.
    for factor in [1, 7] {
        let side = 10 * factor;
        let img = source.render((side, side)).unwrap();
        assert_eq!((img.width, img.height), (side, side));
        for y in 0..side {
            for x in 0..side {
                let want: [u8; 4] = if x < side / 2 {
                    [0, 0, 0, 255]
                } else {
                    [0, 0, 0, 0]
                };
                assert_eq!(pixel(&img, x, y), want, "{x},{y} at {factor}x");
            }
        }
    }
    // Not just a bigger copy: a detail too fine for the natural size shows.
    let (_fine_dir, fine) = source_of(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2\" height=\"2\">\
         <rect x=\"0.5\" width=\"0.5\" height=\"2\" fill=\"#f00\"/></svg>",
    );
    let img = fine.render((40, 40)).unwrap();
    assert_eq!(pixel(&img, 5, 5), [0, 0, 0, 0]);
    assert_eq!(pixel(&img, 15, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&img, 25, 5), [0, 0, 0, 0]);

    {
        // The system's fonts are loaded when text first needs one: never for
        // a picture without text, once for any number with it.
        static FONTS: Fonts = Fonts::new();
        let (_plain_dir, plain) = svg_with(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" \
             height=\"20\"><!-- <text> --><rect width=\"10\" \
             height=\"20\" fill=\"#00f\"/></svg>",
            &FONTS,
        );
        plain.render((80, 40)).unwrap();
        assert_eq!(FONTS.loads(), 0);
        let (_dir, source) = svg_with(WITH_TEXT, &FONTS);
        let img = source.render((80, 40)).unwrap();
        assert!(near(pixel(&img, 5, 5), BLUE, 2));
        source.render((40, 20)).unwrap();
        assert_eq!(FONTS.loads(), 1);
        if !FONTS.any() {
            eprintln!(
                "skipped: this system has no fonts, so there is no text to \
                 see"
            );
            return;
        }
        // Right of the rectangle nothing but the text can be.
        let ink = (24..80)
            .flat_map(|x| (0..40).map(move |y| (x, y)))
            .filter(|&(x, y)| pixel(&img, x, y)[3] > 0)
            .count();
        assert!(ink > 20, "only {ink} pixels of text");
    }
}

fn png(width: u32, height: u32, colour: [u8; 4]) -> Vec<u8> {
    let img =
        image::RgbaImage::from_pixel(width, height, image::Rgba(colour));
    let mut out = Vec::new();
    img.write_to(
        &mut std::io::Cursor::new(&mut out),
        image::ImageFormat::Png,
    )
    .unwrap();
    out
}

fn with_image(href: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" \
         xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         width=\"8\" height=\"8\"><image width=\"8\" height=\"8\" \
         xlink:href=\"{href}\"/>\
         <image width=\"8\" height=\"8\" href=\"{href}\"/></svg>"
    )
}

#[test]
fn svg_never_reads_other_files_or_the_network() {
    let scratch = Scratch::new();
    let secret = scratch.file("secret.png", &png(8, 8, [255, 0, 0, 255]));
    let secret_svg = scratch.file(
        "secret.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">\
          <rect width=\"8\" height=\"8\" fill=\"#f00\"/></svg>",
    );
    let hrefs = [
        "secret.png".to_owned(),
        "./secret.png".to_owned(),
        "secret.svg".to_owned(),
        secret.to_string_lossy().into_owned(),
        format!("file://{}", secret.display()),
        "file:///etc/passwd".to_owned(),
        "http://127.0.0.1:9/secret.png".to_owned(),
        "https://example.com/a.png".to_owned(),
    ];
    for href in hrefs {
        let path = scratch.file("a.svg", with_image(&href).as_bytes());
        let doc = open(&path).unwrap();
        let img = image_of(&*doc).source.render((8, 8)).unwrap();
        assert!(
            img.pixels.chunks(4).all(|p| p[3] == 0),
            "{href} drew something"
        );
    }
    drop(secret_svg);
}

#[test]
fn huge_deep_or_explosive_svgs_are_refused() {
    let table = [
        "width=\"10\" height=\"16385\"",
        "viewBox=\"0 0 100000000 100000000\"",
        "width=\"1e30\" height=\"1e30\"",
        // Within a side, over the memory limit.
        "width=\"16384\" height=\"16384\"",
    ];
    for root in table {
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" {root}><rect \
             width=\"9\" height=\"9\"/></svg>"
        );
        let (_dir, source) = source_of(&svg);
        assert_eq!(source.size_px(), (1, 1), "{root}");
        let claimed = source.claimed_px().unwrap_or((1, 1));
        let area = u64::from(claimed.0) * u64::from(claimed.1);
        assert!(
            claimed.0 > 16_384 || claimed.1 > 16_384 || area > 1 << 27,
            "{root}"
        );
        let err = source.render((20, 10)).unwrap_err();
        assert_eq!(err.0, "too large to show", "{root}");
    }
    let (_dir, source) = source_of(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"100000000\" \
         height=\"10\"/>",
    );
    assert_eq!(source.claimed_px(), Some((100_000_000, 10)));

    {
        // Each level draws the next one twice.
        let mut svg = String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" \
             xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         width=\"8\" height=\"8\"><defs><rect id=\"l0\" width=\"1\" \
             height=\"1\"/>",
        );
        for level in 1..40 {
            svg.push_str(&format!(
                "<g id=\"l{level}\"><use xlink:href=\"#l{}\"/><use \
                 xlink:href=\"#l{}\"/></g>",
                level - 1,
                level - 1
            ));
        }
        svg.push_str("</defs><use xlink:href=\"#l39\"/></svg>");
        let (result, took) = drawn(&svg);
        assert!(result.is_err());
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    {
        let nested = |depth: usize| {
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" \
                 height=\"8\">{}\
             <rect width=\"8\" height=\"8\"/>{}</svg>",
                "<g a=\"> \">".repeat(depth),
                "</g>".repeat(depth)
            )
        };
        let (result, took) = drawn(&nested(400));
        assert_eq!(pixel(&result.unwrap(), 4, 4), [0, 0, 0, 255]);
        assert!(took < Duration::from_secs(10), "{took:?}");
        for depth in [600, 2_000_000] {
            let (result, took) = drawn(&nested(depth));
            assert_eq!(
                result.unwrap_err().0,
                "the picture is nested too deeply"
            );
            assert!(took < Duration::from_secs(10), "{took:?}");
        }
    }
}

#[test]
fn svgz_is_read_and_one_that_unpacks_to_a_bomb_is_refused() {
    let scratch = Scratch::new();
    let gz = gzip(HALF_BLACK.as_bytes());
    assert_eq!(detect("A.SVGZ", &gz), Some(Confidence::Magic));
    // Any other gzip file is not a picture, nor is a lying name.
    assert_eq!(detect("a.gz", &gz), None);
    assert_eq!(detect("a.svgz", &gzip(b"just some text\n")), None);
    assert_eq!(detect("a.svgz", &gz[..6]), None);

    let path = scratch.file("a.svgz", &gz);
    let source = image_of(&*open(&path).unwrap()).source;
    assert_eq!(source.format(), "SVG");
    assert_eq!(source.size_px(), (10, 10));
    let img = source.render((20, 20)).unwrap();
    assert_eq!(pixel(&img, 9, 5), [0, 0, 0, 255]);
    assert_eq!(pixel(&img, 10, 5), [0, 0, 0, 0]);

    // A long head: the file is bigger than what detection reads.
    let mut long = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"6\" height=\"6\">",
    );
    long.push_str(&"<!-- padding -->".repeat(20_000));
    long.push_str("<rect width=\"6\" height=\"6\"/></svg>");
    let path = scratch.file("long.svgz", &gzip(long.as_bytes()));
    let img = image_of(&*open(&path).unwrap())
        .source
        .render((6, 6))
        .unwrap();
    assert_eq!(pixel(&img, 3, 3), [0, 0, 0, 255]);

    {
        let scratch = Scratch::new();
        let mut bomb = String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" \
             height=\"4\">",
        );
        bomb.push_str(&" ".repeat(200 * 1024 * 1024));
        bomb.push_str("</svg>");
        // Packed tightly, as a bomb is: the fastest level packs long runs
        // less tightly with some compressors (zlib-rs, which flate2 uses in
        // builds with PDF support).
        let gz = gzip_at(bomb.as_bytes(), Compression::default());
        assert!(gz.len() < 1024 * 1024, "the bomb is small: {}", gz.len());
        let path = scratch.file("bomb.svgz", &gz);
        let started = Instant::now();
        let err = open(&path).err().expect("refused").to_string();
        assert!(err.contains("too large"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}

const WITH_TEXT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                         width=\"40\" height=\"20\">\
     <rect width=\"10\" height=\"20\" fill=\"#00f\"/>\
     <text x=\"12\" y=\"15\" font-size=\"14\">Hello</text></svg>";

/// An SVG with its own font set and hook, written to a file that lives as
/// long as the first value.
fn svg_with(svg: &str, fonts: &'static Fonts) -> (Scratch, SvgImage) {
    let scratch = Scratch::new();
    let path = scratch.file("a.svg", svg.as_bytes());
    let image = SvgImage::open(&path).unwrap().with_fonts(fonts);
    (scratch, image)
}

#[test]
fn drawings_past_their_deadline_hold_others_back_only_while_they_run() {
    // Counts what is running in the whole process: only meaningful when
    // nothing else shares it.
    if std::env::var("NEXTEST_EXECUTION_MODE").as_deref()
        != Ok("process-per-test")
    {
        eprintln!(
            "skipped: needs a process of its own (run it with nextest)"
        );
        return;
    }
    let scratch = Scratch::new();
    let path = scratch.file("a.svg", HALF_BLACK.as_bytes());
    // Drawings that run on until the test lets each go, so that what runs
    // when is up to the test and never to how busy the machine is.
    let let_go = [
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    ];
    let slow = |go: &Arc<AtomicBool>| {
        let go = Arc::clone(go);
        SvgImage::open(&path).unwrap().with_hook(
            Duration::from_millis(50),
            move || {
                while !go.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            },
        )
    };
    // Each reload is a new image: two give up on their drawing.
    for go in &let_go {
        assert_eq!(
            slow(go).render((10, 10)).unwrap_err().0,
            "the picture took too long to draw"
        );
    }
    // With both still running, another picture waits for one of them to
    // end, as long as it would wait for its own drawing (a busy machine
    // waits longer, never shorter); when none does, it says so, without
    // claiming it was tried.
    let ordinary = SvgImage::open(&path)
        .unwrap()
        .with_hook(Duration::from_secs(1), || {});
    let waited = Instant::now();
    assert_eq!(
        ordinary.render((10, 10)).unwrap_err().0,
        "busy drawing other pictures, try again"
    );
    assert!(waited.elapsed() >= Duration::from_secs(1));
    // A picture of another format, which waits longer, draws as soon as
    // one of them ends: the first is let go while it waits.
    let first = Arc::clone(&let_go[0]);
    let letting_go = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        first.store(true, Ordering::Relaxed);
    });
    let jxl = JxlImage::open(&fixture("quadrants-lossy.jxl"))
        .unwrap()
        .with_hook(Duration::from_secs(3600), || {});
    assert!(jxl.render((8, 8)).is_ok());
    assert!(
        let_go[0].load(Ordering::Relaxed),
        "drawn while both still ran"
    );
    letting_go.join().unwrap();
    // Nothing was refused for good: the picture told it was busy draws now.
    assert!(ordinary.render((10, 10)).is_ok());
    let_go[1].store(true, Ordering::Relaxed);
}

fn drawn(
    svg: &str,
) -> (Result<few_doc::RgbaImage, few_doc::ImageError>, Duration) {
    let scratch = Scratch::new();
    let path = scratch.file("a.svg", svg.as_bytes());
    let source = image_of(&*open(&path).unwrap()).source;
    let started = Instant::now();
    let result = source.render((8, 8));
    (result, started.elapsed())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn damaged_svgs_never_panic(
        cut in 0usize..HALF_BLACK.len(),
        at in 0usize..HALF_BLACK.len(),
        byte in any::<u8>(),
    ) {
        let mut bytes = HALF_BLACK.as_bytes().to_vec();
        bytes[at] = byte;
        bytes.truncate(cut.max(1));
        let scratch = Scratch::new();
        let path = scratch.file("a.svg", &bytes);
        if let Ok(doc) = open(&path) {
            let source = image_of(&*doc).source;
            let (w, h) = source.size_px();
            prop_assert!(w >= 1 && h >= 1);
            let _ = source.render((9, 9));
        }
        let _ = detect("a.svg", &bytes);
    }

}

#[test]
fn filters_in_an_embedded_picture_are_counted_too() {
    let hostile = data_uri(&heavy_convolution());
    let as_image = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" \
         xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         width=\"1000\" height=\"1000\"><image width=\"1000\" \
         height=\"1000\" \
         xlink:href=\"{hostile}\"/></svg>"
    );
    let as_filter_image = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" \
         xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         width=\"1000\" height=\"1000\"><filter id=\"f\" x=\"0\" y=\"0\" \
         width=\"1\" height=\"1\">\
         <feImage width=\"1000\" height=\"1000\" \
         xlink:href=\"{hostile}\"/></filter>\
         <rect width=\"1000\" height=\"1000\" filter=\"url(#f)\"/></svg>"
    );
    let twice_embedded = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" \
         xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
         width=\"1000\" height=\"1000\"><image width=\"1000\" \
         height=\"1000\" \
         xlink:href=\"{}\"/></svg>",
        data_uri(&as_image)
    );
    for (name, svg) in [
        ("image", &as_image),
        ("feImage", &as_filter_image),
        ("embedded in an embedded picture", &twice_embedded),
    ] {
        // Refused by the count of its work before a pixel is drawn: a drawing
        // would end, or be given up on as one that "took" too long.
        let (_dir, source) = source_of(svg);
        let reason = source.render((2000, 2000)).err().map(|e| e.0);
        assert_eq!(
            reason.as_deref(),
            Some("the picture would take too long to draw"),
            "{name}"
        );
    }
}

/// An 8000 by 8000 picture filtered whole by a convolution of 80 by 80
/// weights: drawn 2000 by 2000, about 6 seconds of work.
fn heavy_convolution() -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8000\" \
         height=\"8000\"><defs><filter id=\"f\" x=\"0\" y=\"0\" \
         width=\"1\" height=\"1\"><feConvolveMatrix order=\"80\" \
         kernelMatrix=\"{}\"/></filter></defs><rect width=\"8000\" \
         height=\"8000\" fill=\"red\" filter=\"url(#f)\"/></svg>",
        "1 ".repeat(80 * 80)
    )
}

fn data_uri(svg: &str) -> String {
    format!(
        "data:image/svg+xml;base64,{}",
        common::svg::base64(svg.as_bytes())
    )
}
