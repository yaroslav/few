//! Pictures drawn at any size a zoom asks for: what each kind can be drawn
//! at, how an enlarged picture's pixels look, an SVG's filters drawn
//! larger, and a drawing that took too long tried again smaller.

mod common;

use common::raw::*;
use common::svg::{covered, layered, patterned, pictured};
use common::*;
use few_doc::{ImageSource, RgbaImage};
use few_fmt_image::{Jpeg2000Image, SvgImage};
use proptest::prelude::*;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// Red, green, blue and yellow quarters, as the fixtures are, 64 by 32.
const QUADRANTS_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                             width=\"64\" \
    height=\"32\"><rect width=\"32\" height=\"16\" fill=\"#f00\"/><rect \
                             x=\"32\" width=\"32\" \
    height=\"16\" fill=\"#0f0\"/><rect y=\"16\" width=\"32\" height=\"16\" \
                             fill=\"#00f\"/>\
    <rect x=\"32\" y=\"16\" width=\"32\" height=\"16\" fill=\"#ff0\"/></svg>";

/// A picture's source, as few opens its file.
fn source(path: &std::path::Path) -> Arc<dyn ImageSource> {
    image_of(
        &*open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())),
    )
    .source
}

/// Pictures by name.
type Named = Vec<(String, Arc<dyn ImageSource>)>;

/// One picture of every kind few draws, by name; the files made here live
/// as long as the first value. HEIC pictures come once for each decoder
/// this build has.
fn every_kind() -> (Scratch, Named) {
    let scratch = Scratch::new();
    let mut kinds: Named = [
        "quadrants.png",
        "quadrants.jpg",
        "quadrants.avif",
        "quadrants.jxl",
        "quadrants.jp2",
        "quadrants.j2k",
        "quadrants-raw.psd",
        "quadrants-24bit.pcx",
    ]
    .into_iter()
    .map(|name| (name.to_owned(), source(&fixture(name))))
    .collect();
    kinds.push((
        "an SVG".to_owned(),
        source(&scratch.file("a.svg", QUADRANTS_SVG.as_bytes())),
    ));
    kinds.push((
        "a DNG's preview".to_owned(),
        source(&scratch.file("preview.dng", &dng(&quadrants(), None))),
    ));
    // Its only JPEG the sensor's data, lossless: its thumbnail shows.
    kinds.push((
        "a DNG's thumbnail".to_owned(),
        source(&scratch.file("thumbnail.dng", &dng(&lossless_frame(), None))),
    ));
    // The system's decoder, then heic-rs.
    let systems: &[bool] = &[
        #[cfg(target_os = "macos")]
        true,
        #[cfg(feature = "heic")]
        false,
    ];
    for &system in systems {
        few_fmt_image::heic_system_decoder_on_this_thread(system);
        kinds.push((
            format!("HEIC, the system's decoder allowed: {system}"),
            source(&fixture("quadrants.heic")),
        ));
    }
    few_fmt_image::heic_system_decoder_on_this_thread(true);
    (scratch, kinds)
}

/// Sizes no picture is drawn at: a side past 16 384 pixels, or a drawing
/// of 1 GiB as RGBA.
const PAST_THE_LIMITS: [(u32, u32); 3] =
    [(16_385, 1), (1, 16_385), (16_384, 16_384)];

#[test]
fn every_format_draws_up_to_the_limits_and_no_further() {
    let (_files, kinds) = every_kind();
    for (name, source) in &kinds {
        let own = source.size_px();
        assert!(own.0 > 1 && own.1 > 1, "{name}: {own:?}");
        for target in [own, (4096, 4096), (16_384, 1), (1, 16_384)] {
            assert!(source.can_draw_at(target), "{name} at {target:?}");
        }
        for target in PAST_THE_LIMITS {
            assert!(!source.can_draw_at(target), "{name} at {target:?}");
        }
    }
    // A picture past the limits when it opens is drawn at no size.
    let huge = source(&fixture("huge.png"));
    assert!(!huge.can_draw_at((1, 1)));
    // Nor is a RAW file without a preview, a lone Panasonic tag in a file
    // that isn't Panasonic's being no preview.
    let mut t = Tiff::new(false);
    let q = quadrants();
    let jpeg = t.put(&q);
    let first =
        t.ifd(&[at(PANASONIC_JPEG, UNDEFINED, q.len() as u32, jpeg)], 0);
    let scratch = Scratch::new();
    let nothing = source(&scratch.file("a.pef", &t.first(first)));
    assert_eq!(nothing.size_px(), (1, 1));
    assert!(!nothing.can_draw_at((1, 1)));
}

/// A PNG `w` by `h` whose every pixel has a colour of its own.
fn distinct_png(w: u32, h: u32) -> Vec<u8> {
    let picture = image::RgbaImage::from_fn(w, h, |x, y| {
        image::Rgba([(x * 40) as u8, (y * 40) as u8, 200, 255])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    png.into_inner()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_picture_enlarged_is_smooth_below_three_times_square_blocks_at_three(
        w in 1u32..6,
        h in 1u32..6,
        across in 3.0f64..9.0,
        down in 3.0f64..9.0,
    ) {
        {
            let scratch = Scratch::new();
            let source = source(&scratch.file("a.png", &distinct_png(w, h)));
            let own = source.render((w, h)).unwrap();
            let target = (
                (f64::from(w) * across) as u32,
                (f64::from(h) * down) as u32,
            );
            let drawn = source.render(target).unwrap();
            // Along a row, then down a column: each of the picture's pixels
            // in turn, none left out, each as many times as the others or one
            // more.
            let runs = |line: Vec<[u8; 4]>| {
                let mut runs: Vec<([u8; 4], u32)> = Vec::new();
                for colour in line {
                    match runs.last_mut() {
                        Some((last, n)) if *last == colour => *n += 1,
                        _ => runs.push((colour, 1)),
                    }
                }
                runs
            };
            let row =
                runs((0..target.0).map(|x| pixel(&drawn, x, 0)).collect());
            let column =
                runs((0..target.1).map(|y| pixel(&drawn, 0, y)).collect());
            let own_row: Vec<_> = (0..w).map(|x| pixel(&own, x, 0)).collect();
            let own_column: Vec<_> =
                (0..h).map(|y| pixel(&own, 0, y)).collect();
            let lines = [
                (row, own_row, target.0, w),
                (column, own_column, target.1, h),
            ];
            for (runs, own, side, of) in lines {
                let shown: Vec<_> =
                    runs.iter().map(|(colour, _)| *colour).collect();
                prop_assert_eq!(shown, own);
                let shortest = side / of;
                let even = runs
                    .iter()
                    .all(|&(_, n)| n == shortest || n == shortest + 1);
                prop_assert!(even, "{:?}", runs);
            }
        }

        {
            let source = source(&fixture("quadrants.png"));
            let (w, h) = source.size_px();
            let own = colours(&source.render((w, h)).unwrap());
            for target in
                [(2 * w, 2 * h), (3 * w, 3 * h - 1), (3 * w - 1, 3 * h)]
            {
                let drawn = colours(&source.render(target).unwrap());
                assert!(
                    !drawn.is_subset(&own),
                    "{target:?}: blended edges between its quarters"
                );
            }
        }
    }
}

/// An SVG `side` by `side` filled by a square drawn through a filter made
/// of `primitives`.
fn filtered_at(side: u32, primitives: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{side}\" \
         height=\"{side}\"><filter \
         id=\"f\">{primitives}</filter><rect width=\"{side}\" \
         height=\"{side}\" fill=\"red\" \
         filter=\"url(#f)\"/></svg>"
    )
}

/// The same, 500 by 500.
fn filtered(primitives: &str) -> String {
    filtered_at(500, primitives)
}

#[test]
fn a_heavy_svg_or_pattern_zoomed_past_what_draws_in_time_is_refused_at_once()
{
    {
        // A convolution of 25 by 25: about 40 ms at 500 by 500 (measured
        // optimised), and ten times as large each way more work than a
        // drawing may take. Drawn that large, it is refused at once, with
        // nothing left drawing; from then on that size is known not to
        // draw, and the smaller one to draw. The reason tells it, not the
        // clock a busy machine stretches: it is what the count of the
        // drawing's work says before a pixel is drawn (a drawing would end,
        // or be given up on as one that "took" too long).
        let scratch = Scratch::new();
        let kernel = format!(
            "<feConvolveMatrix order=\"25\" kernelMatrix=\"{}\"/>",
            "1 ".repeat(25 * 25)
        );
        let svg = filtered(&kernel);
        let image =
            SvgImage::open(&scratch.file("a.svg", svg.as_bytes())).unwrap();
        assert!(image.within_cost_budget((500, 500)));
        assert_eq!(
            image.render((5000, 5000)).err().map(|e| e.0).as_deref(),
            Some("the picture would take too long to draw")
        );
        assert!(!image.can_draw_at((5000, 5000)));
        assert!(image.can_draw_at((500, 500)));
    }

    {
        // A tile of fifty half-transparent squares, drawn again for each
        // square painted with it: two thousand of them take about 40 seconds
        // at the picture's own size, refused at once. Two hundred take about
        // 4 seconds drawn 1100 by 1100 (measured optimised), and are refused
        // a little larger.
        let scratch = Scratch::new();
        let image = SvgImage::open(
            &scratch.file("a.svg", patterned(2000).as_bytes()),
        )
        .unwrap();
        assert_eq!(
            image.render((1000, 1000)).err().map(|e| e.0).as_deref(),
            Some("the picture would take too long to draw")
        );
        assert!(!image.can_draw_at((1000, 1000)));
        let image =
            SvgImage::open(&scratch.file("b.svg", patterned(200).as_bytes()))
                .unwrap()
                .with_hook(Duration::from_secs(600), || {});
        image.render((100, 100)).unwrap();
        assert!(image.can_draw_at((1100, 1100)));
        assert!(!image.can_draw_at((1200, 1200)));
    }
}

/// A hook for a picture's drawing thread that counts the drawings and
/// holds each one up while told to.
#[derive(Clone, Default)]
struct Holding {
    calls: Arc<AtomicUsize>,
    on: Arc<AtomicBool>,
}

impl Holding {
    fn hook(&self) -> impl Fn() + Send + Sync + 'static {
        let (calls, on) = (Arc::clone(&self.calls), Arc::clone(&self.on));
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            while on.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn hold(&self, on: bool) {
        self.on.store(on, Ordering::SeqCst);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// How long the drawings here are waited for: far longer than drawing a
/// small picture takes (a few milliseconds), even with every other test
/// running.
const DEADLINE: Duration = Duration::from_secs(1);

const TOOK_TOO_LONG: Option<&str> = Some("the picture took too long to draw");

/// The sizes a picture is drawn at in turn: the first drawing takes too
/// long, then the `refused` ones are refused at once and `smaller` is
/// drawn; a drawing at `second` takes too long too, after which `between`
/// is refused at once and `smaller` still drawn.
struct Turns {
    first: (u32, u32),
    refused: [(u32, u32); 3],
    smaller: (u32, u32),
    second: (u32, u32),
    between: (u32, u32),
}

/// Sizes for a picture whose drawing takes work as it is large: as large
/// or larger in area, whatever the shape, is refused.
const BY_AREA: Turns = Turns {
    first: (400, 400),
    refused: [(400, 400), (800, 200), (1600, 1600)],
    smaller: (200, 200),
    second: (300, 300),
    between: (350, 350),
};

#[test]
fn a_drawing_that_took_too_long_is_tried_again_smaller() {
    let scratch = Scratch::new();
    let svg = scratch.file("a.svg", QUADRANTS_SVG.as_bytes());
    let svg_held = Holding::default();
    let jp2_held = Holding::default();
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    #[rustfmt::skip]
    let mut pictures: Vec<(&str, Box<dyn ImageSource>, &Holding, Turns)> =
        vec![
            (
                "SVG",
                Box::new(
                    SvgImage::open(&svg)
                        .unwrap()
                        .with_hook(DEADLINE, svg_held.hook()),
                ),
                &svg_held,
                BY_AREA,
            ),
            // A JPEG 2000 picture (64 by 32, five resolutions) is decoded at
            // the resolution its drawing needs: whole when drawn at its size
            // or larger, whatever the shape, at a quarter for a quarter of
            // it.
            (
                "JPEG 2000",
                Box::new(
                    Jpeg2000Image::open(&fixture("quadrants.jp2"))
                        .unwrap()
                        .with_hook(DEADLINE, jp2_held.hook()),
                ),
                &jp2_held,
                Turns {
                    first: (400, 400),
                    refused: [(400, 400), (64, 32), (800, 200)],
                    smaller: (16, 8),
                    second: (32, 16),
                    between: (40, 20),
                },
            ),
        ];
    // The system's decoder decodes at about the size drawn.
    #[cfg(target_os = "macos")]
    let heic_held = Holding::default();
    #[cfg(target_os = "macos")]
    pictures.push((
        "HEIC by the system",
        Box::new(
            few_fmt_image::HeicImage::open(&fixture("quadrants.heic"))
                .unwrap()
                .with_hook(DEADLINE, heic_held.hook()),
        ),
        &heic_held,
        BY_AREA,
    ));
    for (name, image, held, turns) in pictures {
        let render = |target| image.render(target).err().map(|e| e.0);
        held.hold(true);
        assert_eq!(render(turns.first).as_deref(), TOOK_TOO_LONG, "{name}");
        held.hold(false);
        // Refused without a drawing started: counted by the hook, as a busy
        // machine's clock can't tell it.
        for target in turns.refused {
            assert_eq!(render(target).as_deref(), TOOK_TOO_LONG, "{name}");
        }
        assert_eq!(held.calls(), 1, "{name}");
        // Smaller, it is tried, and draws.
        assert_eq!(render(turns.smaller), None, "{name}");
        assert_eq!(held.calls(), 2, "{name}");
        // Too long smaller too, it brings the mark down to that size: one
        // between the two is refused at once, a smaller one still tried.
        held.hold(true);
        assert_eq!(render(turns.second).as_deref(), TOOK_TOO_LONG, "{name}");
        held.hold(false);
        assert_eq!(render(turns.between).as_deref(), TOOK_TOO_LONG, "{name}");
        assert_eq!(held.calls(), 3, "{name}");
        assert_eq!(render(turns.smaller), None, "{name}");
        assert_eq!(held.calls(), 4, "{name}");
    }
}

#[test]
fn drawing_counts_by_cost_a_pixel_a_filtered_svg_keeps_its_budget_larger() {
    {
        // Over 3000 by 3000 pixels, a hundred squares of a colour take about
        // 2 seconds; of a gradient or a pattern, or each a half-opaque group,
        // from two and a half times that; past what a drawing may take. A
        // stretched picture costs as much as ten squares of a colour: ten
        // fit, twenty don't.
        let gradient = "<linearGradient id=\"g\"><stop offset=\"0\" \
                        stop-color=\"#f00\"/>\
        <stop offset=\"1\" stop-color=\"#00f\"/></linearGradient>";
        let pattern = "<pattern id=\"p\" width=\"10\" height=\"10\" \
                       patternUnits=\"userSpaceOnUse\">\
        <rect width=\"5\" height=\"5\" fill=\"#0f0\"/></pattern>";
        let scratch = Scratch::new();
        for (name, svg, fits) in [
            ("colour", covered(200, 100, "", "#f00"), true),
            ("gradient", covered(200, 100, gradient, "url(#g)"), false),
            ("pattern", covered(200, 100, pattern, "url(#p)"), false),
            ("half-opaque groups", layered(200, 100), false),
            ("ten pictures", pictured(200, 10), true),
            ("twenty pictures", pictured(200, 20), false),
        ] {
            let image =
                SvgImage::open(&scratch.file("a.svg", svg.as_bytes()))
                    .unwrap();
            assert_eq!(
                image.within_cost_budget((3000, 3000)),
                fits,
                "{name}"
            );
        }
    }

    {
        // Two blurs over 4000 by 4000 pixels take about a quarter of a
        // second.
        let scratch = Scratch::new();
        let svg = filtered(&A_BLUR.repeat(2));
        let image =
            SvgImage::open(&scratch.file("a.svg", svg.as_bytes())).unwrap();
        assert!(image.within_cost_budget((500, 500)));
        assert!(image.within_cost_budget((4000, 4000)));
    }
}

/// A blur of a deviation of 4 pixels.
const A_BLUR: &str = "<feGaussianBlur stdDeviation=\"4\"/>";

/// The colours a drawing has.
fn colours(image: &RgbaImage) -> HashSet<[u8; 4]> {
    image.pixels.as_chunks::<4>().0.iter().copied().collect()
}
