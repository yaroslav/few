use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use few_doc::RgbaImage;
use few_graphics::{
    FileSize, Iterm2Image, iterm2_file, iterm2_file_len, iterm2_image,
};
use proptest::prelude::*;

/// An image whose every pixel says where it is: red and green its column,
/// blue its row (both mod 256), opaque.
fn mapped(width: u32, height: u32) -> RgbaImage {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(&[
                x as u8,
                (x >> 8) as u8,
                y as u8,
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

/// What a drawing command carries: its keys, and the PNG it sends.
struct Drawn {
    keys: String,
    png: Vec<u8>,
}

/// Splits `ESC ] 1337 ; File= KEYS : BASE64 BEL` apart.
fn parse(bytes: &[u8]) -> Drawn {
    let body = bytes
        .strip_prefix(b"\x1b]1337;File=")
        .and_then(|b| b.strip_suffix(b"\x07"))
        .unwrap_or_else(|| {
            panic!("not one inline image: {:?}", bytes.escape_ascii())
        });
    let colon = body
        .iter()
        .position(|&b| b == b':')
        .expect("keys, then data");
    Drawn {
        keys: String::from_utf8(body[..colon].to_vec()).unwrap(),
        png: STANDARD.decode(&body[colon + 1..]).expect("base64"),
    }
}

/// The PNG's size and its pixels, as RGBA.
fn decode(png_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png_bytes))
        .read_info()
        .unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgba, png::BitDepth::Eight)
    );
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

/// The slice's box in cells (its `width` and `height` keys), and its
/// pixels as decoded: width, height, RGBA; nothing for a slice of no
/// pixels.
fn slice_of(
    image: &Iterm2Image,
    cols: std::ops::Range<u16>,
    rows: std::ops::Range<u32>,
) -> (String, (u32, u32, Vec<u8>)) {
    let bytes = image.slice(cols, rows);
    if bytes.is_empty() {
        return (String::new(), (0, 0, Vec::new()));
    }
    let drawn = parse(&bytes);
    let size: Vec<&str> = drawn
        .keys
        .split(';')
        .filter(|k| k.starts_with("width=") || k.starts_with("height="))
        .collect();
    (size.join(";"), decode(&drawn.png))
}

#[test]
fn a_picture_and_a_file_are_drawn_in_exact_bytes() {
    // A 2×2 image in a box of 2 by 1 cells: every byte but the compressed
    // pixels is fixed, and those decode to the image.
    let img = RgbaImage {
        width: 2,
        height: 2,
        pixels: vec![
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 255, 0,
        ],
    };
    let bytes = iterm2_image(&img, 2, 1);
    let drawn = parse(&bytes);
    assert_eq!(
        drawn.keys,
        format!(
            "inline=1;size={};width=2;height=1;preserveAspectRatio=0",
            drawn.png.len()
        )
    );
    assert_eq!(decode(&drawn.png), (2, 2, img.pixels));

    // A file is sent as it is, and the terminal decodes it itself (and
    // plays it, when it moves): over a box of cells, or exactly so many of
    // its pixels.
    let file = b"GIF89a\x01\x00\x01\x00 and the rest of a picture".to_vec();
    for (size, keys) in [
        (
            FileSize::Cells {
                cols: 12,
                rows: 5,
                keep_shape: true,
            },
            "width=12;height=5;preserveAspectRatio=1",
        ),
        (
            FileSize::Pixels {
                width: 95,
                height: 200,
            },
            "width=95px;height=200px;preserveAspectRatio=0",
        ),
    ] {
        let drawn = parse(&iterm2_file(&file, size));
        assert_eq!(
            drawn.keys,
            format!("inline=1;size={};{keys}", file.len())
        );
        assert_eq!(drawn.png, file, "the file's own bytes");
    }
}

proptest! {
    /// How long a file's drawing is is known from the file's length alone,
    /// before it is read: exactly what drawing it writes.
    #[test]
    fn a_files_drawing_is_as_long_as_said_beforehand(
        len in 0usize..5000,
        (cols, rows, keep_shape) in
            (0u16..=u16::MAX, 0u16..=u16::MAX, any::<bool>()),
        (width, height) in (0u32..=u32::MAX, 0u32..=u32::MAX),
        pixels in any::<bool>(),
    ) {
        let size = if pixels {
            FileSize::Pixels { width, height }
        } else {
            FileSize::Cells {
                cols,
                rows,
                keep_shape,
            }
        };
        let file = vec![7; len];
        prop_assert_eq!(
            iterm2_file(&file, size).len() as u64,
            iterm2_file_len(len as u64, size)
        );
    }

    /// Slices next to each other fit together without a seam: rows split
    /// anywhere stack up to the slice of all of them, and so do columns,
    /// however large the image is shown.
    #[test]
    fn slices_fit_together(
        (w, h) in (1u32..60, 1u32..60),
        cell in (1u16..12, 1u16..12),
        scale in 1u32..4,
        cut_row in 0u32..100,
        cut_col in 0u16..100,
    ) {
        let img = mapped(w, h);
        let shown = (w * scale, h * scale);
        let cols = shown.0.div_ceil(u32::from(cell.0)) as u16;
        let rows = shown.1.div_ceil(u32::from(cell.1));
        let image = Iterm2Image::new(img, shown, cell, cols, rows).unwrap();
        let (_, (whole_w, whole_h, whole)) =
            slice_of(&image, 0..cols, 0..rows);

        // A part of no pixels at all is nothing.
        let cut = cut_row % rows;
        if cut > 0 {
            let (_, (aw, ah, top)) = slice_of(&image, 0..cols, 0..cut);
            let (_, (bw, bh, bottom)) = slice_of(&image, 0..cols, cut..rows);
            prop_assert_eq!(ah + bh, whole_h);
            prop_assert!(ah == 0 || aw == whole_w);
            prop_assert!(bh == 0 || bw == whole_w);
            prop_assert_eq!([top, bottom].concat(), whole.clone());
        }
        let cut = cut_col % cols;
        if cut > 0 {
            let (_, (lw, lh, left)) = slice_of(&image, 0..cut, 0..rows);
            let (_, (rw, rh, right)) = slice_of(&image, cut..cols, 0..rows);
            prop_assert_eq!(lw + rw, whole_w);
            prop_assert!(lw == 0 || lh == whole_h);
            prop_assert!(rw == 0 || rh == whole_h);
            let row = |px: &[u8], width: u32, y: u32| {
                let len = (width * 4) as usize;
                px.get(y as usize * len..(y as usize + 1) * len)
                    .unwrap_or(&[])
                    .to_vec()
            };
            for y in 0..whole_h {
                prop_assert_eq!(
                    [row(&left, lw, y), row(&right, rw, y)].concat(),
                    row(&whole, whole_w, y)
                );
            }
        }
    }
}
