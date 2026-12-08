//! JPEG 2000 pictures: found by their signature, in a JP2 file or as a bare
//! codestream, decoded at 8 bits from any depth with their transparency and
//! palette, refused with a reason when broken, too large or in colours few
//! can't show, and given up on when a decode never ends.
//!
//! The fixtures were made with OpenJPEG's `opj_compress` 2.5.4 from
//! `quadrants.png` (64 by 32: red and green above, blue and yellow below)
//! and from small pictures drawn with ImageMagick 7.1:
//!
//! - `quadrants.jp2`: `opj_compress -i quadrants.png -o quadrants.jp2`,
//!   lossless
//! - `quadrants.j2k`: the same as a bare codestream (`-o quadrants.j2k`)
//! - `quadrants-lossy.jp2`: `-I -q 40` (the irreversible transform, to
//!   40 dB)
//! - `quadrants-16bit.jp2`: from `magick quadrants.png -depth 16 q16.ppm`,
//!   16 bits a channel
//! - `quadrants-tiled.j2k`: `-t 32,16 -n 2 -TP R`, four tiles, each in two
//!   tile-parts
//! - `grey.jp2`: `-n 3` of a 16 by 8 grey picture, 64 on the left half and
//!   192 on the right (`magick -size 16x8 xc:'rgb(64,64,64)' \( -size 8x8
//!   xc:'rgb(192,192,192)' \) -geometry +8+0 -composite -colorspace Gray
//!   -type Grayscale grey.png`)
//! - `grey-16bit.jp2`: `-n 3` of a 16 by 8 PGM of 16 bits, 0x01FF on the
//!   left half and 0x8000 on the right
//! - `alpha.jp2`: `-n 3` of a 32 by 16 picture, opaque red on the left half
//!   and green at alpha 128 on the right (`magick -size 32x16 xc:red -alpha
//!   set \( -size 16x16 xc:'rgba(0,255,0,0.50196)' \) -geometry +16+0
//!   -compose copy -composite PNG32:alpha.png`); its `cdef` box says the
//!   fourth component is the alpha
//! - `indices.j2k`: `-n 3` of a 64 by 32 PGM whose quadrants are 0, 1, 2 and
//!   3, for a palette to map

mod common;

use common::by_content::*;
use common::*;
use few_fmt_image::{ImageFormat, jpeg2000_decode};
use few_format::{Confidence, Format, Probe};
use std::path::Path;

fn j2(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
}

fn detect(path: Option<&str>, head: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: path.map(Path::new),
        head,
    })
}

/// Where the content of the first box of type `kind` starts.
fn content(file: &[u8], kind: &[u8; 4]) -> usize {
    file.windows(4)
        .position(|w| w == kind)
        .unwrap_or_else(|| panic!("no {} box", String::from_utf8_lossy(kind)))
        + 4
}

/// Where the segment of the codestream's first `marker` starts: at its
/// length, just past the marker.
fn segment(file: &[u8], marker: u8) -> usize {
    let start = file
        .windows(4)
        .position(|w| w == [0xFF, 0x4F, 0xFF, 0x51])
        .expect("a codestream");
    file[start..]
        .windows(2)
        .position(|w| w == [0xFF, marker])
        .expect("the marker")
        + start
        + 2
}

/// The SIZ segment: its length, the capabilities, then the reference grid's
/// width and height, the picture's offset on it, the tiles' width and
/// height and their offset, then the components.
const XSIZ: usize = 4;
const XTSIZ: usize = 20;

const CODE_BLOCKS: usize = 8;

/// The file claiming to be `w` by `h` pixels, in one tile.
fn claiming(file: Vec<u8>, w: u32, h: u32) -> Vec<u8> {
    let siz = segment(&file, 0x51);
    let mut size = w.to_be_bytes().to_vec();
    size.extend_from_slice(&h.to_be_bytes());
    let file = patched(file, siz + XSIZ, &size);
    patched(file, siz + XTSIZ, &size)
}

fn jp2_box(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
    let mut out = (8 + content.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(content);
    out
}

const SIGNATURE: &[u8] = b"\0\0\0\x0CjP  \r\n\x87\n";

/// A JP2 file whose header box holds the boxes `header` and whose
/// codestream box holds `codestream`.
fn jp2_of(header: &[Vec<u8>], codestream: &[u8]) -> Vec<u8> {
    let mut out = SIGNATURE.to_vec();
    out.extend(jp2_box(b"ftyp", b"jp2 \0\0\0\0jp2 "));
    out.extend(jp2_box(b"jp2h", &header.concat()));
    out.extend(jp2_box(b"jp2c", codestream));
    out
}

/// indices.j2k (64 by 32, one component of 8 bits) in a JP2 file whose
/// palette makes its quadrants red, green, blue and yellow; with or without
/// the component mapping box that says so.
fn with_palette(mapped: bool) -> Vec<u8> {
    let ihdr =
        jp2_box(b"ihdr", &[0, 0, 0, 32, 0, 0, 0, 64, 0, 1, 7, 7, 0, 0]);
    let colr = jp2_box(b"colr", &[1, 0, 0, 0, 0, 0, 16]);
    // Four entries of three 8-bit columns.
    let mut palette = vec![0, 4, 3, 7, 7, 7];
    palette.extend([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0]);
    let pclr = jp2_box(b"pclr", &palette);
    // Component 0 through each column of the palette.
    let cmap = jp2_box(b"cmap", &[0, 0, 1, 0, 0, 0, 1, 1, 0, 0, 1, 2]);
    let mut header = vec![ihdr, colr, pclr];
    if mapped {
        header.push(cmap);
    }
    jp2_of(&header, &j2("indices.j2k"))
}

#[test]
fn jpeg_2000_is_found_by_its_signature_and_each_kind_shows_its_colours() {
    let scratch = Scratch::new();
    let jp2 = j2("quadrants.jp2");
    let ftyp = content(&jp2, b"ftyp");
    let cases = [
        ("JP2", jp2.clone()),
        ("a bare codestream", j2("quadrants.j2k")),
        // JPX and JPM files start the same way and name themselves in the
        // file type box.
        ("JPX", patched(jp2.clone(), ftyp, b"jpx ")),
        // Another main brand, with JP2 among the compatible ones.
        ("compatible", patched(jp2.clone(), ftyp, b"mif1")),
    ];
    for (what, file) in &cases {
        for path in [Some("notes.txt"), None] {
            assert_eq!(
                detect(path, file),
                Some(Confidence::Magic),
                "{what} as {path:?}"
            );
        }
        // Under another format's name it opens as what it is.
        let doc = open(&scratch.file("photo.png", file)).unwrap();
        assert_eq!(image_of(&*doc).source.format(), "JPEG 2000", "{what}");
    }
    // And another format's file under a JPEG 2000 name opens as that format.
    let png = std::fs::read(fixture("quadrants.png")).unwrap();
    assert_eq!(detect(Some("a.j2k"), &png), Some(Confidence::Magic));
    let doc = open(&scratch.file("a.jp2", &png)).unwrap();
    assert_eq!(image_of(&*doc).source.format(), "PNG");

    {
        let (dark, light) = ([64, 64, 64, 255], [192, 192, 192, 255]);
        let (red, half_green) = (OPAQUE_RED, [0, 255, 0, 128]);
        // 0x01FF of 0xFFFF is 2 of 255, where dropping the low byte would
        // make it 1; 0x8000 is 128.
        let (two, mid) = ([2, 2, 2, 255], [128, 128, 128, 255]);
        // The file, its size, its corners and how far lossy coding may move
        // them.
        let table = [
            ("quadrants.jp2", (64, 32), QUADRANTS, 0),
            ("quadrants-lossy.jp2", (64, 32), QUADRANTS, 8),
            ("quadrants-16bit.jp2", (64, 32), QUADRANTS, 0),
            ("quadrants-tiled.j2k", (64, 32), QUADRANTS, 0),
            ("grey.jp2", (16, 8), [dark, light, dark, light], 0),
            ("grey-16bit.jp2", (16, 8), [two, mid, two, mid], 0),
            ("alpha.jp2", (32, 16), [red, half_green, red, half_green], 0),
        ];
        for (name, size, want, tolerance) in table {
            let doc = open(&fixture(name))
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            let image = image_of(&*doc);
            assert_eq!(image.source.format(), "JPEG 2000", "{name}");
            assert_eq!(image.source.size_px(), size, "{name}");
            let shown = image.source.render(size).unwrap();
            assert_eq!((shown.width, shown.height), size, "{name}");
            assert_corners(&shown, want, tolerance, name);
        }
    }

    {
        // With the component mapping box, and without it, as some files have
        // it: every column through the one component.
        for mapped in [true, false] {
            let shown = shown(&with_palette(mapped));
            assert_eq!((shown.width, shown.height), (64, 32));
            assert_corners(
                &shown,
                QUADRANTS,
                0,
                &format!("mapped: {mapped}"),
            );
        }
    }
}

#[test]
fn what_a_jpeg_2000_file_holds_that_few_cant_show_is_refused() {
    // Besides counting what the decoder keeps, few refuses outright more
    // than 2^20 tiles times components and more than 2^19 code-blocks in a
    // tile's component: no real picture has as many. Each case here is
    // within the bytes few counts, so only these limits refuse it.
    // indices.j2k (one component) in tiles of a pixel: 1 024 by 1 024 is
    // 2^20 tiles; one column more is too many.
    let indices = j2("indices.j2k");
    let siz = segment(&indices, 0x51);
    let pixel_tiles = |w: u32, h: u32| {
        let file = claiming(indices.clone(), w, h);
        patched(file, siz + XTSIZ, &[0, 0, 0, 1, 0, 0, 0, 1])
    };
    assert_eq!(opened_size(&pixel_tiles(1024, 1024)), Ok((1024, 1024)));
    assert_eq!(opened_size(&pixel_tiles(1025, 1024)), Ok((1, 1)));
    // In code-blocks of 4 by 4 (one layer, a segment a layer): a 2 048-pixel
    // square has about 2^18 of them; a 3 100-pixel one about 2^19 and more.
    let cod = segment(&indices, 0x52);
    let small_blocks = |side: u32| {
        patched(
            claiming(indices.clone(), side, side),
            cod + CODE_BLOCKS,
            &[0, 0],
        )
    };
    assert_eq!(opened_size(&small_blocks(2048)), Ok((2048, 2048)));
    assert_eq!(opened_size(&small_blocks(3100)), Ok((1, 1)));

    {
        // quadrants.jp2's colour specification: method 1 (enumerated), two
        // bytes few ignores, then the colour space, 16 (sRGB).
        let jp2 = j2("quadrants.jp2");
        let space = content(&jp2, b"colr") + 3;
        assert_eq!(be32(&jp2, space), 16);
        // alpha.jp2, its four components: without the channel definition box
        // saying the fourth is alpha, and in CMYK, they are cyan, magenta,
        // yellow and black.
        let alpha = j2("alpha.jp2");
        let alpha_space = content(&alpha, b"colr") + 3;
        let cdef = content(&alpha, b"cdef") - 4;
        let cmyk = patched(alpha, cdef, b"free");
        let cmyk = patched(cmyk, alpha_space, &12u32.to_be_bytes());
        let cases = [
            ("CMYK", cmyk, "CMYK pictures can't be shown"),
            (
                "CIELab",
                patched(jp2.clone(), space, &14u32.to_be_bytes()),
                "its colour space can't be shown",
            ),
        ];
        for (what, file, want) in cases {
            assert_eq!(reason(&file), want, "{what}");
        }
    }
}

#[test]
fn a_picture_another_format_holds_is_counted_as_the_decoder_is_asked_for_it()
{
    // A PDF page holds JPEG 2000 pictures in its own file, and hayro asks the
    // decoder for them at the size they are drawn: it stops at the smallest
    // resolution at least that large. quadrants.jp2 is 64 by 32, with five
    // halvings.
    let file = j2("quadrants.j2k");
    let whole = jpeg2000_decode(&file, Some((64, 32))).unwrap();
    assert_eq!((whole.size, whole.decoded), ((64, 32), (64, 32)));
    let quarter = jpeg2000_decode(&file, Some((16, 8))).unwrap();
    assert_eq!(quarter.decoded, (16, 8));
    let between = jpeg2000_decode(&file, Some((20, 10))).unwrap();
    assert_eq!(between.decoded, (32, 16));
    assert!(quarter.bytes < between.bytes && between.bytes < whole.bytes);
    assert_eq!(jpeg2000_decode(&file, None).unwrap().decoded, (64, 32));
    // Claiming 16 000 by 16 000, it is counted at that size, far past 1 GiB
    // whole.
    let claimed =
        jpeg2000_decode(&claiming(j2("quadrants.jp2"), 16_000, 16_000), None)
            .unwrap();
    assert!(claimed.bytes > 1 << 30);
    assert!(jpeg2000_decode(b"not a picture", None).is_none());
}
