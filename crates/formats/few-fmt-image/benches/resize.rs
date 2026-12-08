//! Resizing: a 24-megapixel photograph (6000×4000 px, opaque, kept decoded)
//! drawn at the size it fits a screen at, 1920×1280, as a zoom draws it from
//! the pixels kept. The pixels are generated from a fixed seed, smooth like
//! a photograph with a little grain.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::{Decoded, RgbaImage};
use few_fmt_image::draw_from;

/// `width` × `height` px of gradients and grain.
fn photo((width, height): (u32, u32)) -> RgbaImage {
    let mut seed = 0x2545_F491_u32;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let grain = (seed >> 29) as i32 - 4;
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

fn resize(c: &mut Criterion) {
    let kept = Decoded {
        image: Arc::new(photo((6000, 4000))),
        opaque: true,
    };
    let mut group = c.benchmark_group("resize");
    group.bench_function("24mp_photo_to_fit", |b| {
        b.iter(|| {
            let drawn =
                draw_from(&kept, black_box((1920, 1280))).expect("a drawing");
            black_box(drawn.pixels.len())
        });
    });
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10);
    targets = resize
}
criterion_main!(benches);
