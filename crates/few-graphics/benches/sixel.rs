//! Sixel: a 1920×1080 picture made ready for a sixel terminal (its colours
//! quantized to 256 and dithered, as the decode worker does once per
//! picture) and its first screen encoded (192×54 cells of 10×20 px, the
//! whole picture), as the first frame draws it. The pixels are generated
//! from a fixed seed, smooth like a photograph with a little grain.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::RgbaImage;
use few_graphics::SixelImage;

const CELL_PX: (u16, u16) = (10, 20);
const COLS: u16 = 192;
const ROWS: u32 = 54;

/// `width` × `height` px of gradients and grain.
fn photo(width: u32, height: u32) -> RgbaImage {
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

fn quantize_and_encode(c: &mut Criterion) {
    let mut group = c.benchmark_group("graphics");
    let img = photo(1920, 1080);
    group.bench_function("sixel_1920x1080", |b| {
        b.iter(|| {
            let image =
                SixelImage::new(black_box(img.clone()), CELL_PX, COLS, ROWS)
                    .expect("an image");
            black_box(image.slice(0..COLS, 0..ROWS).len())
        });
    });
    // Each step through a picture draws its screen again: the encoding
    // alone.
    let image = SixelImage::new(img, CELL_PX, COLS, ROWS).expect("an image");
    group.bench_function("sixel_1920x1080_screen", |b| {
        b.iter(|| black_box(image.slice(0..COLS, black_box(0..ROWS)).len()));
    });
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10);
    targets = quantize_and_encode
}
criterion_main!(benches);
