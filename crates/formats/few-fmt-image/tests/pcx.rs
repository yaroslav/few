//! PCX pictures: found by a header that makes sense (helped by a `.pcx`
//! name), drawn at every bit depth and plane count with the colours the file
//! gives, refused with a reason when they can't be shown, and never a panic
//! whatever happens to the bytes.
//!
//! The fixtures were made with ImageMagick 7 from `quadrants.png` (64 by 32:
//! red and green above, blue and yellow below): `quadrants-24bit.pcx` (`-type
//! TrueColor pcx:`) and `quadrants-256.pcx` (`-type Palette pcx:`). The other
//! kinds are built here from the format.

mod common;

use common::raster::*;
use common::*;
use few_format::Confidence;

fn pcx_header(
    version: u8,
    encoding: u8,
    bpp: u8,
    (w, h): (u16, u16),
    planes: u8,
    bytes_per_line: u16,
    palette: &[[u8; 3]],
) -> Vec<u8> {
    let mut out = vec![0x0A, version, encoding, bpp];
    for v in [0, 0, w - 1, h - 1, 72, 72] {
        out.extend(v.to_le_bytes());
    }
    for i in 0..16 {
        out.extend(palette.get(i).copied().unwrap_or([0; 3]));
    }
    out.extend([0, planes]);
    out.extend(bytes_per_line.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.resize(128, 0);
    out
}

/// PCX run-length coding of one scanline.
fn pcx_rle(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let mut run = 1;
        while i + run < line.len() && line[i + run] == line[i] && run < 63 {
            run += 1;
        }
        if run > 1 || line[i] >= 0xC0 {
            out.push(0xC0 | run as u8);
        }
        out.push(line[i]);
        i += run;
    }
    out
}

/// A PCX file of `w` by `h` pixels whose scanlines (all planes, each
/// `bytes_per_line` long) are `lines`.
fn pcx(
    bpp: u8,
    planes: u8,
    (w, h): (u16, u16),
    bytes_per_line: u16,
    palette: &[[u8; 3]],
    lines: &[Vec<u8>],
) -> Vec<u8> {
    assert_eq!(lines.len(), usize::from(h));
    let mut out =
        pcx_header(5, 1, bpp, (w, h), planes, bytes_per_line, palette);
    for line in lines {
        assert_eq!(
            line.len(),
            usize::from(planes) * usize::from(bytes_per_line)
        );
        out.extend(pcx_rle(line));
    }
    out
}

#[test]
fn pcx_is_found_by_its_header_and_every_kind_shows_its_quadrants() {
    let header = file("quadrants-256.pcx");
    assert_eq!(detect("noname", &header), Some(Confidence::Magic));
    // Two bytes are not enough, with or without the name.
    assert_eq!(detect("a.pcx", &[0x0A, 5]), None);
    let with = |at: usize, v: u8| {
        let mut b = header.clone();
        b[at] = v;
        b
    };
    for (what, bytes) in [
        ("version 6", with(1, 6)),
        ("encoding 2", with(2, 2)),
        ("3 bits", with(3, 3)),
        ("5 planes", with(65, 5)),
        ("a line too short for the window", with(66, 1)),
    ] {
        assert_eq!(detect("noname", &bytes), None, "{what}");
    }
    // A header that is only mostly right is a PCX under its own name.
    let mut odd = header.clone();
    odd[65] = 0;
    assert_eq!(detect("a.pcx", &odd), Some(Confidence::Extension));
    // An empty window is no picture.
    let mut backwards = header.clone();
    backwards[8..10].copy_from_slice(&[0, 0]);
    backwards[4..6].copy_from_slice(&[9, 0]);
    assert_eq!(detect("a.pcx", &backwards), None);

    let img = shown("quadrants-256.pcx", &file("quadrants-256.pcx"));
    assert_eq!((img.width, img.height), (64, 32));
    assert_corners(&img, QUADRANTS, 0, "quadrants-256.pcx");

    {
        // 16 by 2 pixels: the left byte of each line all ones, the right all
        // zeros.
        let lines = vec![vec![0xFF, 0x00]; 2];
        let white = [255, 255, 255, 255];
        let bw = [white, OPAQUE_BLACK, white, OPAQUE_BLACK];
        // A header that names no colours, or the same one twice, means black
        // for 0 and white for 1.
        let same = pcx(1, 1, (16, 2), 2, &[[9, 9, 9], [9, 9, 9]], &lines);
        assert_corners(
            &shown("a.pcx", &same),
            bw,
            0,
            "the same colour twice",
        );
        let named =
            pcx(1, 1, (16, 2), 2, &[[255, 0, 0], [0, 0, 255]], &lines);
        assert_corners(
            &shown("a.pcx", &named),
            [OPAQUE_BLUE, OPAQUE_RED, OPAQUE_BLUE, OPAQUE_RED],
            0,
            "named colours",
        );
        // Version 3 says it has no palette information: whatever the header
        // holds is not a palette.
        let mut v3 = named.clone();
        v3[1] = 3;
        assert_corners(&shown("a.pcx", &v3), bw, 0, "version 3");
    }

    {
        let (w, h) = (9u32, 4u32);
        let palette = pcx_palette();
        // 4 bits a pixel, one plane: two pixels a byte, high nibble first;
        // the line of 9 pixels takes 5 bytes, padded to 6.
        let nibbles: Vec<Vec<u8>> = (0..h)
            .map(|y| {
                let mut line = vec![0; 6];
                for x in 0..w {
                    line[(x / 2) as usize] |= quadrant_index(x, y, w, h)
                        << (if x % 2 == 0 { 4 } else { 0 });
                }
                line
            })
            .collect();
        let four_bit = pcx(4, 1, (w as u16, h as u16), 6, &palette, &nibbles);
        // 2 bits a pixel (4 colours), four pixels a byte; 3 bytes a line.
        let crumbs: Vec<Vec<u8>> = (0..h)
            .map(|y| {
                let mut line = vec![0; 3];
                for x in 0..w {
                    line[(x / 4) as usize] |=
                        (quadrant_index(x, y, w, h) - 1) << (6 - 2 * (x % 4));
                }
                line
            })
            .collect();
        let two_bit =
            pcx(2, 1, (w as u16, h as u16), 3, &palette[1..], &crumbs);
        // Four planes of one bit each (EGA): plane p holds bit p of the
        // index.
        let ega: Vec<Vec<u8>> = (0..h)
            .map(|y| {
                let mut line = vec![0; 4 * 2];
                for x in 0..w {
                    let index = quadrant_index(x, y, w, h);
                    for p in 0..4 {
                        if index >> p & 1 == 1 {
                            line[p * 2 + (x / 8) as usize] |= 0x80 >> (x % 8);
                        }
                    }
                }
                line
            })
            .collect();
        let planar = pcx(1, 4, (w as u16, h as u16), 2, &palette, &ega);
        // 24 bits as three planes of 8 bits, 10 bytes a plane (a line padded
        // past 9 pixels).
        let truecolour: Vec<Vec<u8>> = (0..h)
            .map(|y| {
                let mut line = vec![0; 30];
                for x in 0..w {
                    for (c, v) in quadrant(x, y, w, h).into_iter().enumerate()
                    {
                        line[c * 10 + x as usize] = v;
                    }
                }
                line
            })
            .collect();
        let rgb = pcx(8, 3, (w as u16, h as u16), 10, &[], &truecolour);
        // 8 bits with the 256 colour table at the end (so far from the
        // header's first colours), and without a table (greys).
        let eight: Vec<Vec<u8>> = (0..h)
            .map(|y| {
                let mut line = vec![0; 10];
                for x in 0..w {
                    line[x as usize] = 200 + quadrant_index(x, y, w, h);
                }
                line
            })
            .collect();
        let mut with_table = pcx(8, 1, (w as u16, h as u16), 10, &[], &eight);
        with_table.push(0x0C);
        let mut table = vec![0u8; 768];
        for (i, c) in palette[1..].iter().enumerate() {
            table[(201 + i) * 3..(202 + i) * 3].copy_from_slice(c);
        }
        with_table.extend(table);
        let greys = pcx(8, 1, (w as u16, h as u16), 10, &[], &eight);
        for (what, bytes) in [
            ("4 bits", four_bit),
            ("2 bits", two_bit),
            ("4 planes", planar),
            ("24 bits", rgb),
            ("256 colours", with_table),
        ] {
            assert_corners(&shown("a.pcx", &bytes), QUADRANTS, 0, what);
        }
        let grey = shown("a.pcx", &greys);
        assert_eq!(corners(&grey)[0], [201, 201, 201, 255]);
    }
}

/// The sixteen colours the narrow PCX kinds use for the quadrants (index 1
/// to 4; 0 is black).
fn pcx_palette() -> Vec<[u8; 3]> {
    vec![
        [0, 0, 0],
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 0],
    ]
}

/// The palette index of the quadrant a pixel of a `w` by `h` picture is in.
fn quadrant_index(x: u32, y: u32, w: u32, h: u32) -> u8 {
    1 + (u8::from(y >= h / 2) * 2 + u8::from(x >= w / 2))
}
