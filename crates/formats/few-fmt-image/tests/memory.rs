//! What drawing a JPEG 2000, JPEG XL or HEIC picture takes, measured: every
//! allocation of the process counted, and the most it holds at once while
//! a picture is decoded and drawn compared with what few counted before
//! decoding it, at full size and smaller. HEIC pictures are decoded with
//! heic-rs here, also on macOS: the system's decoder allocates outside
//! what Rust counts. Also what reading a camera RAW
//! file's directories takes, what reading a moving picture's frames
//! and preparing them for kitty takes, within the budget its frames are
//! read in, and what an SVG's layers and filters hold at the largest size
//! it allows.
//!
//! The costly codings were made with OpenJPEG's `opj_compress` 2.5.4 from a
//! 256 by 192 picture (`magick -seed 7 -size 256x192 plasma:fractal
//! synth.png`), lossy:
//!
//! - `fine-blocks.j2k`: `-I -b 4,4 -M 5` and 32 layers (`-r 640,572.3,…,20`,
//!   rates falling evenly on a log scale): code-blocks of 4 by 4, and a
//!   segment for each coding pass (bypass, and termination on each pass)
//! - `small-precincts.j2k`: `-I -r 20 -b 4,4 -c [8,8],[8,8],…` (six
//!   times): precincts of 8 by 8, code-blocks of 4 by 4
//! - `small-tiles.j2k`: `-I -r 20 -t 16,16 -n 3`: 192 tiles of 16 by 16
//!
//! A fourth is made from the first: its COD segment moved into its
//! tile-part's header, the main header saying code-blocks of 64 by 64 in
//! one layer instead, so only the tile-part's header tells the truth.

mod common;

use common::moving::*;
use common::svg::{
    NESTED_WIDE, PATTERN_LAYERS, PATTERN_TILE, SHADOWED, TURNED_WIDE,
    many_layers,
};
use common::*;
use few_doc::ImageSource;
use few_fmt_image::{FileImage, Jpeg2000Image, JxlImage, SvgImage};
use few_graphics::KittyImage;
use std::alloc::{GlobalAlloc, Layout, System};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Counts the bytes the process holds, and the most it held.
struct Counted;

static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

fn grown(by: usize) {
    let now = HELD.fetch_add(by, Ordering::SeqCst) + by;
    MOST.fetch_max(now, Ordering::SeqCst);
}

fn shrunk(by: usize) {
    HELD.fetch_sub(by, Ordering::SeqCst);
}

// SAFETY: every call goes to the system allocator as it is; only the
// counts are kept besides.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised for `layout`.
        let at = unsafe { System.alloc(layout) };
        if !at.is_null() {
            grown(layout.size());
        }
        at
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as the caller promised for `layout`.
        let at = unsafe { System.alloc_zeroed(layout) };
        if !at.is_null() {
            grown(layout.size());
        }
        at
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        // SAFETY: as the caller promised for `at` and `layout`.
        unsafe { System.dealloc(at, layout) };
        shrunk(layout.size());
    }

    unsafe fn realloc(
        &self,
        at: *mut u8,
        layout: Layout,
        size: usize,
    ) -> *mut u8 {
        // SAFETY: as the caller promised for `at`, `layout` and `size`.
        let moved = unsafe { System.realloc(at, layout, size) };
        if !moved.is_null() {
            // Growing, the old block and the new one are both held for a
            // moment.
            if size > layout.size() {
                grown(size);
                shrunk(layout.size());
            } else {
                shrunk(layout.size() - size);
            }
        }
        moved
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

/// Taken by each test while it measures: the counts are the whole
/// process's.
static MEASURING: Mutex<()> = Mutex::new(());

/// The most bytes held at once, besides what was held before, while `draw`
/// runs.
fn most_held_while(draw: impl FnOnce()) -> usize {
    let before = HELD.load(Ordering::SeqCst);
    MOST.store(before, Ordering::SeqCst);
    draw();
    MOST.load(Ordering::SeqCst) - before
}

/// Where the segment of the codestream's first `marker` starts: at its
/// length, just past the marker.
fn segment(file: &[u8], marker: u8) -> usize {
    file.windows(2)
        .position(|w| w == [0xFF, marker])
        .expect("the marker")
        + 2
}

/// fine-blocks.j2k with its COD segment copied into the header of its one
/// tile-part, and the main header's saying code-blocks of 64 by 64, one
/// layer, a segment a layer.
fn told_in_the_tile_part() -> Vec<u8> {
    let mut file = std::fs::read(fixture("fine-blocks.j2k")).unwrap();
    let cod = segment(&file, 0x52);
    let length = usize::from(u16::from_be_bytes([file[cod], file[cod + 1]]));
    let mut copy = vec![0xFF, 0x52];
    copy.extend_from_slice(&file[cod..cod + length]);
    // The COD segment: its length, the coding style, the progression
    // order, the layers, the colour transform, the decomposition levels,
    // then the code-blocks' width and height (as exponents less 2) and
    // their style.
    file[cod + 4..cod + 6].copy_from_slice(&1u16.to_be_bytes());
    file[cod + 8..cod + 11].copy_from_slice(&[4, 4, 0]);
    let sot = segment(&file, 0x90) - 2;
    let psot =
        u32::from_be_bytes(file[sot + 6..sot + 10].try_into().unwrap());
    if psot != 0 {
        let longer = psot + copy.len() as u32;
        file[sot + 6..sot + 10].copy_from_slice(&longer.to_be_bytes());
    }
    file.splice(sot + 12..sot + 12, copy);
    file
}

#[test]
fn drawing_never_holds_more_than_was_counted() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    let scratch = Scratch::new();
    let fixture_bytes = |name: &str| std::fs::read(fixture(name)).unwrap();
    let pictures: [(&str, Vec<u8>); 5] = [
        ("fine-blocks.j2k", fixture_bytes("fine-blocks.j2k")),
        ("small-precincts.j2k", fixture_bytes("small-precincts.j2k")),
        ("small-tiles.j2k", fixture_bytes("small-tiles.j2k")),
        ("told-in-the-tile-part.j2k", told_in_the_tile_part()),
        ("alpha.jp2", fixture_bytes("alpha.jp2")),
    ];
    for (name, bytes) in &pictures {
        let path = scratch.file(name, bytes);
        let image = Jpeg2000Image::open(&path).unwrap();
        let (w, h) = image.size_px();
        // At its size, and at a quarter of it, two resolutions down: drawn
        // smaller, it is decoded smaller.
        for target in [(w, h), (w / 4, h / 4)] {
            let (planned, decoded) = image.planned(target).unwrap();
            assert_eq!(decoded, target, "{name}");
            let held = most_held_while(|| {
                image
                    .render(target)
                    .unwrap_or_else(|e| panic!("{name}: {}", e.0));
            });
            eprintln!("{name} at {target:?}: {held} held, {planned} counted");
            assert!(
                held as u64 <= planned,
                "{name} at {target:?}: held {held}, counted {planned}"
            );
        }
    }
    // A picture whose data heic-rs puts together from two extents (the
    // first 8 KiB), with 4096 emulation prevention sequences and 103 more
    // units, all it allows.
    #[cfg(feature = "heic")]
    let pieces = {
        use common::heic::{
            SEI, in_two_extents, picture_units, sei_with, with_picture_data,
        };
        let mut units = vec![sei_with(4096)];
        units.extend(std::iter::repeat_n(SEI.to_vec(), 102));
        let units: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
        let file = with_picture_data(&picture_units(&units));
        scratch.file("pieces.heic", &in_two_extents(&file, 8192))
    };
    #[cfg(feature = "heic")]
    few_fmt_image::heic_system_decoder_on_this_thread(false);
    #[cfg(feature = "heic")]
    for (name, path) in [
        ("quadrants-grid.heic", fixture("quadrants-grid.heic")),
        ("alpha.heic", fixture("alpha.heic")),
        ("pieces.heic", pieces),
    ] {
        let image = few_fmt_image::HeicImage::open(&path).unwrap();
        let (w, h) = image.size_px();
        for target in [(w, h), (w * 2, h * 2), (w / 4, h / 4)] {
            let planned = image.planned_bytes(target).unwrap();
            let held = most_held_while(|| {
                image
                    .render(target)
                    .unwrap_or_else(|e| panic!("{name}: {}", e.0));
            });
            eprintln!("{name} at {target:?}: {held} held, {planned} counted");
            assert!(
                held as u64 <= planned,
                "{name} at {target:?}: held {held}, counted {planned}"
            );
        }
    }
    for name in ["quadrants-lossy.jxl", "alpha.jxl"] {
        let image = JxlImage::open(&fixture(name)).unwrap();
        let (w, h) = image.size_px();
        for target in [(w, h), (w * 2, h * 2)] {
            let planned = image.planned_bytes(target).unwrap();
            let held = most_held_while(|| {
                image
                    .render(target)
                    .unwrap_or_else(|e| panic!("{name}: {}", e.0));
            });
            eprintln!("{name} at {target:?}: {held} held, {planned} counted");
            assert!(
                held as u64 <= planned,
                "{name} at {target:?}: held {held}, counted {planned}"
            );
        }
    }
}

#[test]
fn decoding_whole_holds_no_more_than_drawing_at_its_own_size_was_counted() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    let decoded = |name: &str, image: &dyn ImageSource| {
        most_held_while(|| {
            image
                .decode_whole()
                .unwrap_or_else(|e| panic!("{name}: {}", e.0));
        })
    };
    for name in ["small-tiles.j2k", "alpha.jp2"] {
        let image = Jpeg2000Image::open(&fixture(name)).unwrap();
        let (planned, _) = image.planned(image.size_px()).unwrap();
        let held = decoded(name, &image);
        eprintln!("{name}: {held} held, {planned} counted");
        assert!(held as u64 <= planned, "{name}: held {held}");
    }
    let name = "alpha.jxl";
    let image = JxlImage::open(&fixture(name)).unwrap();
    let planned = image.planned_bytes(image.size_px()).unwrap();
    let held = decoded(name, &image);
    eprintln!("{name}: {held} held, {planned} counted");
    assert!(held as u64 <= planned, "{name}: held {held}");
    #[cfg(feature = "heic")]
    {
        few_fmt_image::heic_system_decoder_on_this_thread(false);
        let name = "quadrants-grid.heic";
        let image = few_fmt_image::HeicImage::open(&fixture(name)).unwrap();
        let planned = image.planned_bytes(image.size_px()).unwrap();
        let held = decoded(name, &image);
        eprintln!("{name}: {held} held, {planned} counted");
        assert!(held as u64 <= planned, "{name}: held {held}");
    }
}

#[test]
fn a_raw_file_that_repeats_its_sub_directories_is_read_in_little_memory() {
    use common::raw::{LONG, SUB_IFDS, Tiff, at};
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    // 64 directories one after another, each naming 16 sub-directories 512
    // times over.
    let mut t = Tiff::new(false);
    let dirs: Vec<u32> = (0..64).map(|_| t.reserve(512)).collect();
    let list = t.put_longs(&[dirs[0]; 16]);
    let entries = vec![at(SUB_IFDS, LONG, 16, list); 512];
    for (n, &dir) in dirs.iter().enumerate() {
        t.fill(dir, &entries, dirs.get(n + 1).copied().unwrap_or(0));
    }
    let bytes = t.first(dirs[0]);
    let scratch = Scratch::new();
    let path = scratch.file("a.nef", &bytes);
    let held = most_held_while(|| {
        let doc = open(&path).unwrap();
        assert_eq!(image_of(&*doc).source.format(), "NEF");
    });
    assert!(
        held < 1024 * 1024,
        "{held} bytes held reading {} bytes",
        bytes.len()
    );
}

#[cfg(feature = "heic")]
#[test]
fn a_heic_file_asking_for_data_it_does_not_have_is_refused_holding_little() {
    use common::heic::{
        SEI, description_in_pieces, extents_without_end, heic,
        picture_in_pieces, picture_units, second_iloc, turned_over_and_over,
        with_configuration, with_picture_data,
    };
    use few_fmt_image::HeicImage;

    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    few_fmt_image::heic_system_decoder_on_this_thread(false);
    let scratch = Scratch::new();
    // What reading a refused file may hold: little more than its bytes.
    let little = |bytes: &[u8]| 2 * bytes.len() + 512 * 1024;
    // Refused when the file opens: 4000 × 30 000 bytes of a grid's
    // description, 13 million extents listed, a second location box of 200
    // × 65 535 extents, 4 million rotations of one picture, a stream
    // configuration of a million units read for 59 associations, 4000 ×
    // 60 000 bytes of a picture's data.
    for (name, bytes) in [
        ("description", description_in_pieces(4000)),
        ("extents", extents_without_end(200)),
        ("second location box", second_iloc(200)),
        ("associations", turned_over_and_over(16_000)),
        ("configuration", with_configuration(16, 62_500, 58)),
        ("picture", picture_in_pieces(4000)),
    ] {
        let path = scratch.file(name, &bytes);
        let held = most_held_while(|| {
            HeicImage::open(&path).unwrap_err();
        });
        eprintln!("{name}: {held} held opening {} bytes", bytes.len());
        assert!(held <= little(&bytes), "{name}: held {held}");
    }
    // Refused when drawn: the file swapped after it opened, and a picture's
    // data in 400 000 units of 2 bytes.
    let path = scratch.file("swapped", &heic("quadrants.heic"));
    let image = HeicImage::open(&path).unwrap();
    let bytes = picture_in_pieces(4000);
    scratch.file("swapped", &bytes);
    let held = most_held_while(|| {
        image.render((8, 8)).unwrap_err();
    });
    eprintln!("swapped: {held} held drawing {} bytes", bytes.len());
    assert!(held <= little(&bytes), "swapped: held {held}");
    let bytes = with_picture_data(&picture_units(&vec![&SEI[..2]; 400_000]));
    let image = HeicImage::open(&scratch.file("units", &bytes)).unwrap();
    let held = most_held_while(|| {
        image.render((8, 8)).unwrap_err();
    });
    eprintln!("units: {held} held drawing {} bytes", bytes.len());
    assert!(held <= little(&bytes), "units: held {held}");
}

/// Reads `image`'s frames `target` large and prepares each for kitty as
/// few does (its command kept, its pixels dropped), in cells of 8 by 16
/// pixels: whether they were all read, the most held meanwhile (the
/// commands kept included), and the commands' bytes.
fn held_preparing_for_kitty(
    image: &dyn ImageSource,
    target: (u32, u32),
) -> (bool, usize, u64) {
    let still = image.render(target).unwrap();
    let cols = target.0.div_ceil(8) as u16;
    let kitty = Arc::new(
        KittyImage::new(1, &still, (8, 16), cols, target.1.div_ceil(16))
            .unwrap(),
    );
    drop(still);
    let kept: Arc<Mutex<Vec<Arc<[u8]>>>> = Arc::default();
    let into = Arc::clone(&kept);
    let mut read = false;
    let held = most_held_while(|| {
        let mut n = 0;
        let animation = image.frames(
            target,
            &running(),
            Box::new(move |frame| {
                let command = kitty.frame(n, &frame).unwrap();
                n += 1;
                let len = command.len() as u64;
                into.lock().unwrap().push(command);
                ControlFlow::Continue(len)
            }),
        );
        read = animation.is_some();
    });
    let kept: u64 = kept.lock().unwrap().iter().map(|c| c.len() as u64).sum();
    (read, held, kept)
}

/// The least budget `make`'s frames are read in, prepared for kitty
/// `target` large.
fn few_kitty_budget(make: &dyn Fn() -> FileImage, target: (u32, u32)) -> u64 {
    let reads = |budget: u64| {
        held_preparing_for_kitty(&make().with_frames_budget(budget), target).0
    };
    let (mut refused, mut read) = (0u64, 64 << 20);
    assert!(reads(read));
    while read - refused > 64 << 10 {
        let mid = (refused + read) / 2;
        if reads(mid) {
            read = mid;
        } else {
            refused = mid;
        }
    }
    read
}

/// A picture of `size` in 256 shades that compress about as a drawing's
/// do, its pattern moved by `seed`.
fn pattern(size: (u32, u32), seed: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(size.0, size.1, |x, y| {
        let v = ((x * 7 + y * 13 + seed * 31) ^ (x * y)) as u8;
        image::Rgba([v, v.wrapping_mul(3), 255 - v, 255])
    })
}

#[test]
fn reading_and_preparing_frames_for_kitty_keeps_to_the_budget() {
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    let scratch = Scratch::new();
    // A GIF of 400 by 300 pixels, four frames in 256 colours each.
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        let frames =
            (0..4).map(|n| image::Frame::new(pattern((400, 300), n)));
        encoder.encode_frames(frames).unwrap();
    }
    // An animated WebP of 256 by 256 pixels, three frames.
    let frames: Vec<_> = (0..3).map(|n| pattern((256, 256), n)).collect();
    let webp = webp_of((256, 256), &frames);
    // The GIF at its own size, and drawn smaller.
    for (name, bytes, target) in [
        ("edge.gif", gif.clone(), (400, 300)),
        ("smaller.gif", gif, (200, 150)),
        ("edge.webp", webp, (256, 256)),
    ] {
        let path = scratch.file(name, &bytes);
        let make = || FileImage::open(&path).unwrap();
        // At the least budget they are read in, they hold no more.
        let budget = few_kitty_budget(&make, target);
        let (read, held, _) = held_preparing_for_kitty(
            &make().with_frames_budget(budget),
            target,
        );
        eprintln!("{name} at {target:?}: {held} held within {budget}");
        assert!(read, "{name}");
        assert!(
            held as u64 <= budget,
            "{name}: held {held}, budget {budget}"
        );
    }
}

/// The most a drawing may hold: the picture as RGBA, what resizing it
/// takes, and the drawing.
const DRAWING_BUDGET: usize = 512 << 20;

/// A PNG `size` large, 16 bits a channel of RGB, shaded down its rows, as
/// ImageMagick's `gradient:` makes one.
fn gradient_png(size: (u32, u32)) -> Vec<u8> {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let (w, h) = size;
    let mut samples = Vec::with_capacity(w as usize * h as usize * 6);
    for y in 0..h {
        let v = (u64::from(y) * 65535 / u64::from(h)) as u16;
        let row: Vec<u8> = [v, v / 2, 65535 - v]
            .iter()
            .flat_map(|c| c.to_ne_bytes())
            .collect();
        for _ in 0..w {
            samples.extend_from_slice(&row);
        }
    }
    let mut png = Vec::new();
    PngEncoder::new_with_quality(
        &mut png,
        CompressionType::Fast,
        FilterType::NoFilter,
    )
    .write_image(&samples, w, h, image::ExtendedColorType::Rgb16)
    .unwrap();
    png
}

#[test]
fn a_picture_too_large_to_resize_smoothly_is_drawn_within_the_budget() {
    // 4000 by 12000 pixels, 16-bit RGB (288 MB decoded, 192 MB as RGBA),
    // drawn 3200 pixels wide (a window of 200 columns of 16 px): resized
    // smoothly it would hold a 192 MB copy with its colours multiplied by
    // their alpha and a 154 MB buffer besides, 661 MB with the drawing.
    let _measuring = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    let scratch = Scratch::new();
    let path = scratch.file("big.png", &gradient_png((4000, 12000)));
    let image = FileImage::open(&path).unwrap();
    assert_eq!(image.size_px(), (4000, 12000));
    assert!(!image.draws_smoothly((3200, 9600)));
    assert!(image.draws_smoothly((800, 2400)), "a fifth of it fits");
    let mut corners = None;
    let held = most_held_while(|| {
        let drawn = image.render((3200, 9600)).unwrap();
        assert_eq!((drawn.width, drawn.height), (3200, 9600));
        let at = |x: u32, y: u32| {
            let i = (y * drawn.width + x) as usize * 4;
            drawn.pixels[i..i + 3].to_vec()
        };
        corners = Some((at(0, 0), at(3199, 9599)));
    });
    eprintln!("held {held}");
    assert!(held <= DRAWING_BUDGET, "held {held}");
    // Shaded from blue at the top to orange at the bottom.
    let (top, bottom) = corners.unwrap();
    assert!(top[2] == 255 && top[0] < 2, "{top:?}");
    assert!(bottom[0] > 252 && bottom[2] < 3, "{bottom:?}");
}

/// A line of Chinese text.
const CHINESE_TEXT: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                            width=\"200\" height=\"50\"><text x=\"10\" \
                            y=\"35\" font-size=\"30\">\u{4F60}\u{597D}\
                            \u{4E16}\u{754C}</text></svg>";

/// The largest side of a square `fits` says yes to, below 16 385: it says
/// yes up to some side and no past it.
fn largest_square(fits: impl Fn(u32) -> bool) -> u32 {
    let (mut yes, mut no) = (1, 16_385);
    while no - yes > 1 {
        let side = yes + (no - yes) / 2;
        if fits(side) {
            yes = side;
        } else {
            no = side;
        }
    }
    yes
}

#[test]
fn svg_at_its_largest_holds_no_more_than_budget_and_asking_holds_nothing() {
    {
        // resvg draws a group that is see-through, filtered, clipped or
        // masked on a layer of its own as large as its box (a filtered one
        // up to five times the drawing each way), a filter holds images of
        // its region while its steps work, and a pattern is drawn on a tile
        // of its size at the scale it is used at, with any layers inside
        // it. The largest size an SVG allows is where all that, not the
        // drawing alone, reaches the budget: far smaller than the 11 585
        // pixels a side a drawing alone may be.
        let _measuring =
            MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
        let scratch = Scratch::new();
        for (name, svg) in [
            ("shadow", SHADOWED),
            ("nested groups", NESTED_WIDE),
            ("a turned group", TURNED_WIDE),
            ("pattern tile", PATTERN_TILE),
            ("groups in a pattern", PATTERN_LAYERS),
        ] {
            let path = scratch.file("a.svg", svg.as_bytes());
            // Drawn without a deadline: what this checks is what it holds.
            let image = SvgImage::open(&path)
                .unwrap()
                .with_hook(Duration::from_secs(600), || {});
            // A first drawing reads the document.
            image.render((200, 200)).unwrap();
            let largest =
                largest_square(|side| image.can_draw_at((side, side)));
            assert!(largest < 11_585 / 2, "{name}: {largest}");
            let held = most_held_while(|| {
                let drawn = image.render((largest, largest)).unwrap();
                assert_eq!(drawn.width, largest);
            });
            eprintln!("{name}: held {held} at {largest}");
            assert!(
                held <= DRAWING_BUDGET,
                "{name}: held {held} at {largest}"
            );
        }
    }

    {
        // Text is set in the system's fonts, and the parsed document keeps
        // a copy of every font its text uses while it draws: Chinese text,
        // whose font is tens of megabytes on many systems, counts it.
        let _measuring =
            MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
        let scratch = Scratch::new();
        let path = scratch.file("a.svg", CHINESE_TEXT.as_bytes());
        let image = SvgImage::open(&path)
            .unwrap()
            .with_hook(Duration::from_secs(600), || {});
        // A first drawing reads the document and loads the fonts.
        image.render((200, 200)).unwrap();
        let largest = largest_square(|side| image.can_draw_at((side, side)));
        let held = most_held_while(|| {
            let drawn = image.render((largest, largest)).unwrap();
            assert_eq!(drawn.width, largest);
        });
        eprintln!("text: held {held} at {largest}");
        assert!(held <= DRAWING_BUDGET, "text: held {held} at {largest}");
    }

    {
        // A screen asks at the size it shows the picture, every frame: the
        // question takes no memory, and asked again at a size it is answered
        // from what was found the first time, even for a document of thirty
        // thousand layers inside five hundred.
        let _measuring =
            MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
        let scratch = Scratch::new();
        let path = scratch.file("a.svg", many_layers(30_000).as_bytes());
        let image = SvgImage::open(&path)
            .unwrap()
            .with_hook(Duration::from_secs(600), || {});
        // A first drawing reads the document; its 500 layers, each as large
        // as the drawing, are past the budget at 1000 by 1000.
        assert_eq!(
            image.render((1000, 1000)).err().map(|e| e.0).as_deref(),
            Some("too large to show")
        );
        let held =
            most_held_while(|| assert!(image.draws_smoothly((300, 300))));
        assert_eq!(held, 0, "the first time");
        assert_eq!(image.sizes_worked_out(), 1, "the first time");
        for _ in 0..2 {
            let held = most_held_while(|| {
                assert!(image.draws_smoothly((300, 300)));
                assert!(image.can_draw_at((300, 300)));
            });
            assert_eq!(held, 0, "asked again");
            assert_eq!(image.sizes_worked_out(), 1, "asked again");
        }
    }
}
