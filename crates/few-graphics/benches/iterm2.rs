//! iTerm2's inline images: drawing the part of an image a screen of 200×57
//! cells shows, as each step through a tall image does: cut out of the
//! image's pixels, encoded as a PNG and in base64. Its pixels are the
//! image's shown at its own size (a 1920 px wide picture on a screen of
//! 17×34 px cells it is enlarged to fill) and a picture that fills such a
//! screen at the display's full resolution. The pixels are generated from
//! a fixed seed, smooth like a photograph with a little grain.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::RgbaImage;
use few_graphics::Iterm2Image;

const COLS: u16 = 200;
const ROWS: u16 = 57;
const CELL_PX: (u16, u16) = (17, 34);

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

fn screen_slice(c: &mut Criterion) {
    let mut group = c.benchmark_group("iterm2");
    // Ten screens tall, the screen's rows from its middle.
    for (id, width) in [
        ("slice_200x57_cells_1920px", 1920u32),
        ("slice_200x57_cells_3400px", 3400),
    ] {
        let shown = (
            u32::from(COLS) * u32::from(CELL_PX.0),
            10 * u32::from(ROWS) * u32::from(CELL_PX.1),
        );
        let height = shown.1 * width / shown.0;
        let image = Iterm2Image::new(
            photo(width, height),
            shown,
            CELL_PX,
            COLS,
            10 * u32::from(ROWS),
        )
        .expect("an image");
        let rows = 5 * u32::from(ROWS)..6 * u32::from(ROWS);
        group.bench_function(id, |b| {
            b.iter(|| {
                black_box(image.slice(0..COLS, black_box(rows.clone())).len())
            });
        });
    }
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20);
    targets = screen_slice
}
criterion_main!(benches);
