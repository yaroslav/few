//! Moving pictures: the frames of animated GIF, WebP and PNG files with
//! their delays and how many times they play, the file itself for a
//! terminal that plays it, and the limits that keep a hostile file to its
//! first frame.
//!
//! The fixtures were made with ImageMagick 7.1, three frames of 8 by 4
//! pixels, red, green and blue:
//!
//! - `animated.gif`: `magick -delay 5 -size 8x4 xc:red -delay 0 xc:lime
//!   -delay 15 xc:blue -loop 0 animated.gif` (50 ms, none and 150 ms, over
//!   and over)
//! - `animated.webp`: `magick -delay 50x1000 -size 8x4 xc:red -delay 15x1000
//!   xc:lime -delay 150x1000 xc:blue -loop 3 -define webp:lossless=true
//!   animated.webp` (50, 15 and 150 ms, three times)
//! - `animated.png`: `magick -delay 120x1000 -size 8x4 xc:red xc:lime
//!   xc:blue -loop 2 APNG:animated.png` (ImageMagick gives every frame of an
//!   APNG the first one's delay: 120 ms each, twice)
//!
//! Single frames, frame bombs, loop counts and damaged files are made here.

mod common;

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::moving::*;
use common::*;
use few_doc::{AnimationFrame, ImageSource, Loops};
use few_fmt_image::FileImage;
use proptest::prelude::*;

fn times(n: u32) -> Loops {
    Loops::Times(NonZeroU32::new(n).unwrap())
}

/// The picture of the file `bytes`, named `name`.
fn source_of(
    scratch: &Scratch,
    name: &str,
    bytes: &[u8],
) -> Arc<dyn ImageSource> {
    let doc = open(&scratch.file(name, bytes)).unwrap();
    image_of(&*doc).source
}

/// The colour of each frame's middle pixel.
fn colours(frames: &[AnimationFrame]) -> Vec<[u8; 4]> {
    frames
        .iter()
        .map(|f| pixel(&f.image, f.image.width / 2, f.image.height / 2))
        .collect()
}

fn delays(frames: &[AnimationFrame]) -> Vec<u32> {
    frames.iter().map(|f| f.delay_ms).collect()
}

#[test]
fn each_format_gives_frames_their_delays_and_plays_as_often_as_browsers() {
    // Delays under 20 ms (none at all too) show for 100 ms, as in a browser.
    let cases = [
        ("animated.gif", "GIF", [50, 100, 150], Loops::Forever),
        ("animated.webp", "WebP", [50, 100, 150], times(3)),
        ("animated.png", "PNG", [120, 120, 120], times(2)),
    ];
    for (name, format, want_delays, loops) in cases {
        let doc = open(&fixture(name)).unwrap();
        let source = image_of(&*doc).source;
        assert_eq!((source.format(), source.size_px()), (format, (8, 4)));
        // At its own size, and drawn smaller, as the still picture is.
        for target in [(8, 4), (4, 2)] {
            let (frames, animation) =
                read_frames(&*source, target, &running(), 0);
            let animation =
                animation.unwrap_or_else(|| panic!("{name} moves"));
            assert_eq!(animation.frames, 3, "{name}");
            // The encoders and WebP's blending round colours a little.
            let colours = colours(&frames);
            assert!(
                colours.len() == 3
                    && [RED, GREEN, BLUE]
                        .iter()
                        .zip(&colours)
                        .all(|(want, got)| near(*got, *want, 4)),
                "{name} at {target:?}: {colours:?}"
            );
            assert!(
                frames
                    .iter()
                    .all(|f| (f.image.width, f.image.height) == target),
                "{name} at {target:?}"
            );
            assert_eq!(delays(&frames), want_delays, "{name}");
            assert_eq!(animation.loops, loops, "{name}");
        }
        // The still picture is its first frame.
        let still = source.render((8, 4)).unwrap();
        assert!(near(pixel(&still, 4, 2), RED, 4), "{name}");
    }

    {
        // Its loop count is how many times it plays again after the first:
        // none at all plays once, and 0 for ever.
        let scratch = Scratch::new();
        for (repeats, loops) in [
            (None, times(1)),
            (Some(2), times(3)),
            (Some(0), Loops::Forever),
        ] {
            let gif = gif_looping((1, 1), &[10, 10], repeats);
            let source = source_of(&scratch, "loops.gif", &gif);
            let (_, animation) = read_frames(&*source, (1, 1), &running(), 0);
            assert_eq!(
                animation.map(|a| a.loops),
                Some(loops),
                "{repeats:?}"
            );
        }
    }
}

/// 1000 frames on a canvas of 1448 by 1448 pixels: decoding them all
/// takes many seconds.
fn long_on_a_large_canvas(scratch: &Scratch) -> Arc<dyn ImageSource> {
    source_of(scratch, "long.gif", &gif_of((1448, 1448), &[10; 1000]))
}

#[test]
fn frames_past_the_budget_are_counted_not_decoded_a_bomb_shows_its_first() {
    // A terminal that plays a file holds every frame of it decoded: past
    // the budget, its frames are counted and nothing more, as for a file
    // too long; a thousand frames of 1448 by 1448 pixels would take 8 GB.
    let scratch = Scratch::new();
    let source = long_on_a_large_canvas(&scratch);
    let started = Instant::now();
    let file = source.animated_file(&running(), &any_length).unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!((file.frames, file.bytes), (1000, None));
    // At the least budget all three frames of the fixture fit in, it is
    // read; a byte under, it is counted only.
    let with = |budget: u64| {
        let image = FileImage::open(&fixture("animated.gif"))
            .unwrap()
            .with_frames_budget(budget);
        image.animated_file(&running(), &any_length).unwrap()
    };
    let (mut under, mut fits) = (0, 64 << 20);
    while fits - under > 1 {
        let mid = (under + fits) / 2;
        if with(mid).bytes.is_some() {
            fits = mid;
        } else {
            under = mid;
        }
    }
    let file = with(fits - 1);
    assert_eq!((file.frames, file.bytes), (3, None));
    assert!(with(fits).bytes.is_some());

    {
        // A thousand frames play; one more, or ten thousand, do not, and none
        // of theirs is decoded.
        let scratch = Scratch::new();
        for (count, plays) in [(1000, true), (1001, false)] {
            let source = source_of(
                &scratch,
                "bomb.gif",
                &gif_of((1, 1), &vec![10; count]),
            );
            let started = Instant::now();
            let (frames, animation) =
                read_frames(&*source, (1, 1), &running(), 0);
            assert_eq!(
                animation.map(|a| a.frames),
                plays.then_some(count as u32)
            );
            assert_eq!(frames.len(), if plays { count } else { 0 });
            let file = source.animated_file(&running(), &any_length);
            assert_eq!(file.map(|f| f.frames), plays.then_some(count as u32));
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{count} frames"
            );
        }
        // A thousand and one frames of WebP are refused before any is decoded
        // as well.
        let dot =
            image::RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        let webp = webp_of((1, 1), &vec![dot; 1001]);
        let source = source_of(&scratch, "bomb.webp", &webp);
        let (frames, animation) =
            read_frames(&*source, (1, 1), &running(), 0);
        assert!(animation.is_none() && frames.is_empty());
        // Two frames of 9000 by 9000 pixels can't be read within 512 MiB:
        // refused before either is decoded.
        let huge =
            source_of(&scratch, "huge.gif", &gif_of((9000, 9000), &[10, 10]));
        assert_eq!(huge.size_px(), (9000, 9000));
        let (frames, animation) =
            read_frames(&*huge, (90, 90), &running(), 0);
        assert!(animation.is_none() && frames.is_empty());
        // Nor is the file taken: its frames are counted, nothing more.
        let file = huge.animated_file(&running(), &any_length).unwrap();
        assert_eq!((file.frames, file.bytes), (2, None));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// However an animated file is damaged, it moves soundly or not at all.
    #[test]
    fn damaged_animations_move_soundly_or_not_at_all(
        name in prop::sample::select(vec![
            "animated.gif",
            "animated.webp",
            "animated.png",
        ]),
        spots in prop::collection::vec(
            (any::<prop::sample::Index>(), any::<u8>()),
            1..6,
        ),
    ) {
        let mut bytes = std::fs::read(fixture(name)).unwrap();
        for (at, value) in spots {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        let scratch = Scratch::new();
        let Ok(doc) = open(&scratch.file(name, &bytes)) else {
            return Ok(());
        };
        let source = image_of(&*doc).source;
        let (w, h) = source.size_px();
        // A header damaged into a large picture only costs time here.
        if u64::from(w) * u64::from(h) > 1 << 20 {
            return Ok(());
        }
        let target = (w.min(16), h.min(16));
        let (frames, animation) =
            read_frames(&*source, target, &running(), 0);
        if let Some(animation) = animation {
            prop_assert!(animation.frames >= 2);
            prop_assert_eq!(frames.len() as u32, animation.frames);
            for frame in &frames {
                prop_assert_eq!(
                    (frame.image.width, frame.image.height),
                    target
                );
                prop_assert_eq!(
                    frame.image.pixels.len() as u32,
                    target.0 * target.1 * 4
                );
                prop_assert!(frame.delay_ms >= 20);
            }
        }
        if let Some(file) = source.animated_file(&running(), &any_length) {
            prop_assert!(file.frames >= 2);
            prop_assert_eq!(file.bytes.as_deref(), Some(&bytes[..]));
        }
    }
}
