//! kitty: preparing a 24-megapixel photograph (6000×4000 px) for the
//! terminal, shown at its own size in cells of 10×20 px (600 columns by
//! 200 rows, three tiles): its tiles compressed and in base64 through the
//! terminal, or written raw to files the terminal reads, each file deleted
//! again within the iteration. The pixels are generated from a fixed seed,
//! smooth like a photograph with a little grain.

use std::fs::{self, File};
use std::hint::black_box;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::RgbaImage;
use few_graphics::{KittyImage, RawPixels, Transfer};

const SIZE: (u32, u32) = (6000, 4000);
const CELL_PX: (u16, u16) = (10, 20);
const COLS: u16 = 600;
const ROWS: u32 = 200;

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

fn prepare(c: &mut Criterion) {
    let img = photo(SIZE);
    let mut group = c.benchmark_group("kitty");
    group.bench_function("prepare_24mp_photo_direct", |b| {
        b.iter(|| {
            let kitty =
                KittyImage::scaled(1, &img, SIZE, CELL_PX, COLS, ROWS)
                    .expect("an image");
            black_box(kitty.transmit().map(<[u8]>::len).sum::<usize>())
        });
    });
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let mut n = 0u64;
    group.bench_function("prepare_24mp_photo_file", |b| {
        b.iter(|| {
            let mut written: Vec<PathBuf> = Vec::new();
            let mut write = |px: &RawPixels<'_>| -> io::Result<Vec<u8>> {
                n += 1;
                let path =
                    dir.join(format!("few-bench-kitty-{pid}-{n}.rgba"));
                let mut out = BufWriter::with_capacity(
                    1 << 20,
                    File::create_new(&path)?,
                );
                written.push(path.clone());
                px.write_to(&mut out)?;
                out.flush()?;
                Ok(path.into_os_string().into_encoded_bytes())
            };
            let transfer = Transfer::Files(&mut write);
            let kitty = KittyImage::scaled_by(
                1, &img, SIZE, CELL_PX, COLS, ROWS, transfer,
            )
            .expect("an image");
            black_box(kitty.transmit().map(<[u8]>::len).sum::<usize>());
            for path in written {
                fs::remove_file(path).expect("the file written");
            }
        });
    });
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(10);
    targets = prepare
}
criterion_main!(benches);
