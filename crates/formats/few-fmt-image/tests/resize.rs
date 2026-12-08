//! Drawing a picture from its decoded pixels: smoothly resized as the image
//! crate's Catmull-Rom resizes it, within a few levels; a transparent edge
//! without the dark fringe a resize of straight alpha leaves; at its own
//! size the pixels themselves; enlarged three times or more, square.

mod common;

use std::sync::Arc;

use few_doc::{Decoded, RgbaImage};
use few_fmt_image::draw_from;

/// `width` × `height` px shaded like a photograph, smooth gradients with
/// grain, no edge anywhere: opaque.
fn photo(width: u32, height: u32) -> RgbaImage {
    let mut seed = 0x2545_F491_u32;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let grain = (seed >> 28) as i32 - 8;
            let shade = |v: u32, of: u32| {
                ((v * 255 / of) as i32 + grain).clamp(0, 255) as u8
            };
            pixels.extend_from_slice(&[
                shade(x, width),
                shade(y, height),
                shade(x + y, width + height),
                255,
            ]);
        }
    }
    RgbaImage {
        width,
        height,
        pixels,
    }
}

fn decoded(image: RgbaImage, opaque: bool) -> Decoded {
    Decoded {
        image: Arc::new(image),
        opaque,
    }
}

#[test]
fn the_smooth_resize_matches_the_reference_and_leaves_no_dark_fringe() {
    // The most two drawings may differ by in a channel of a pixel, and on
    // average over every channel of every pixel.
    const MOST: u8 = 4;
    const AVERAGE: f64 = 1.0;
    let picture = photo(1200, 800);
    let reference_of = |target: (u32, u32)| {
        let own =
            image::RgbaImage::from_raw(1200, 800, picture.pixels.clone())
                .unwrap();
        image::imageops::resize(
            &own,
            target.0,
            target.1,
            image::imageops::FilterType::CatmullRom,
        )
        .into_raw()
    };
    let kept = decoded(picture.clone(), true);
    for target in [(517, 345), (1700, 1133)] {
        let drawn = draw_from(&kept, target).unwrap();
        assert_eq!((drawn.width, drawn.height), target);
        let reference = reference_of(target);
        let apart = drawn
            .pixels
            .iter()
            .zip(&reference)
            .map(|(a, b)| a.abs_diff(*b));
        let (most, sum) = apart.fold((0, 0u64), |(most, sum), d| {
            (most.max(d), sum + u64::from(d))
        });
        let average = sum as f64 / reference.len() as f64;
        eprintln!(
            "{target:?}: at most {most} apart, {average:.3} on average"
        );
        assert!(most <= MOST, "{target:?}: {most} apart");
        assert!(average <= AVERAGE, "{target:?}: {average} on average");
    }

    {
        // White, opaque, beside clear black: resized as straight colour, the
        // clear pixels' black would darken the white near their edge.
        let (w, h) = (200u32, 100u32);
        let pixels = (0..w * h)
            .flat_map(|i| {
                if i % w < w / 2 {
                    [255, 255, 255, 255]
                } else {
                    [0, 0, 0, 0]
                }
            })
            .collect();
        let picture = decoded(
            RgbaImage {
                width: w,
                height: h,
                pixels,
            },
            false,
        );
        let drawn = draw_from(&picture, (74, 37)).unwrap();
        let seen = drawn.pixels.chunks(4).filter(|p| p[3] > 0);
        let mut edge = 0;
        for p in seen {
            assert!(p[..3].iter().all(|&c| c >= 250), "{p:?}");
            edge += usize::from(p[3] < 255);
        }
        assert!(edge > 0, "some pixels see through at the edge");
    }
}
