//! Every image format besides PNG and JPEG: found, sized, drawn and refused
//! the way PNG and JPEG are.

mod common;

use std::io::Cursor;
use std::path::Path;

use common::*;
use few_fmt_image::{ImageFormat, may_be_a_picture};
use few_format::{Confidence, Format, Probe};
use image::{
    DynamicImage, ImageBuffer, ImageFormat as Codec, Rgb, Rgba,
    RgbaImage as Pixels,
};

fn detect(path: &str, head: &[u8]) -> Option<Confidence> {
    ImageFormat.detect(&Probe {
        path: Some(Path::new(path)),
        head,
    })
}

/// A 4 by 4 picture, red on the left half and blue on the right.
fn halves() -> Pixels {
    Pixels::from_fn(4, 4, |x, _| {
        if x < 2 {
            Rgba([255, 0, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        }
    })
}

/// `halves` with 16 bits a channel, as farbfeld has.
fn halves16() -> image::ImageBuffer<Rgba<u16>, Vec<u16>> {
    DynamicImage::ImageRgba8(halves()).to_rgba16()
}

fn encoded(codec: Codec, image: DynamicImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, codec).expect("encodes");
    out.into_inner()
}

/// The `halves` picture as a DXT1 DDS file (the image crate can't write one):
/// the header's 124 bytes, then one 4 by 4 block of two colours.
fn dds() -> Vec<u8> {
    let mut words = vec![124, 0x1007, 4, 4, 8, 0, 1];
    words.extend([0; 11]);
    // The pixel format: its size, "has a four-character code", the code and
    // five unused words.
    words.extend([32, 4, u32::from_le_bytes(*b"DXT1"), 0, 0, 0, 0, 0]);
    // Caps (a texture), then the unused rest.
    words.extend([0x1000, 0, 0, 0, 0]);
    assert_eq!(words.len() * 4, 124);
    let mut out = b"DDS ".to_vec();
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
    // Colour 0 is red, colour 1 is blue. A row of four pixels takes two bits
    // a pixel, the left pixel in the low bits: the left two pixels use
    // colour 0 and the right two colour 1, which is 0b01_01_00_00.
    out.extend_from_slice(&0xF800u16.to_le_bytes());
    out.extend_from_slice(&0x001Fu16.to_le_bytes());
    out.extend_from_slice(&[0x50; 4]);
    out
}

/// The `halves` picture as a PAM file.
fn pam() -> Vec<u8> {
    let mut out =
        b"P7\nWIDTH 4\nHEIGHT 4\nDEPTH 3\nMAXVAL 255\nTUPLTYPE RGB\nENDHDR\n"
            .to_vec();
    for _ in 0..4 {
        out.extend_from_slice(&[255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255]);
    }
    out
}

/// The `halves` picture as a plain-text PBM file (1 is black: left white,
/// right black).
fn pbm() -> Vec<u8> {
    b"P1\n4 4\n0 0 1 1\n0 0 1 1\n0 0 1 1\n0 0 1 1\n".to_vec()
}

/// One small file per format: the format's name, a file name with the usual
/// extension, the bytes, and the colours of the left and right halves.
struct Sample {
    name: &'static str,
    file: &'static str,
    bytes: Vec<u8>,
    left: [u8; 3],
    right: [u8; 3],
}

fn samples() -> Vec<Sample> {
    let rgba = || DynamicImage::ImageRgba8(halves());
    let float = || {
        DynamicImage::ImageRgb32F(ImageBuffer::from_fn(4, 4, |x, _| {
            if x < 2 {
                Rgb([1.0, 0.0, 0.0])
            } else {
                Rgb([0.0, 0.0, 1.0])
            }
        }))
    };
    let sample = |name, file, bytes| Sample {
        name,
        file,
        bytes,
        left: RED,
        right: BLUE,
    };
    let black_and_white = Sample {
        name: "PNM",
        file: "bits.pbm",
        bytes: pbm(),
        left: [255, 255, 255],
        right: [0, 0, 0],
    };
    vec![
        sample("GIF", "a.gif", encoded(Codec::Gif, rgba())),
        sample("WebP", "a.webp", encoded(Codec::WebP, rgba())),
        sample("BMP", "a.bmp", encoded(Codec::Bmp, rgba())),
        sample("ICO", "a.ico", encoded(Codec::Ico, rgba())),
        sample("TIFF", "a.tif", encoded(Codec::Tiff, rgba())),
        sample("QOI", "a.qoi", encoded(Codec::Qoi, rgba())),
        sample("OpenEXR", "a.exr", encoded(Codec::OpenExr, float())),
        sample("HDR", "a.hdr", encoded(Codec::Hdr, float())),
        sample("PNM", "a.ppm", encoded(Codec::Pnm, rgba())),
        sample("PNM", "a.pam", pam()),
        black_and_white,
        sample("TGA", "a.tga", encoded(Codec::Tga, rgba())),
        sample("DDS", "a.dds", dds()),
        sample(
            "farbfeld",
            "a.ff",
            encoded(Codec::Farbfeld, DynamicImage::ImageRgba16(halves16())),
        ),
    ]
}

#[test]
fn each_format_is_found_by_its_signature_and_text_like_one_is_none() {
    let scratch = Scratch::new();
    let png = std::fs::read(fixture("quadrants.png")).unwrap();
    let text = b"Dear diary, nothing happened today.\n";
    for s in samples() {
        // Whatever the file is called, and without a name at all.
        let head = &s.bytes[..s.bytes.len().min(256)];
        let want = Some(if s.name == "TGA" {
            Confidence::Extension
        } else {
            Confidence::Magic
        });
        assert_eq!(detect(s.file, head), want, "{} as {}", s.name, s.file);
        if s.name != "TGA" {
            let nameless = ImageFormat.detect(&Probe { path: None, head });
            assert_eq!(nameless, want, "{} without a name", s.name);
        }
        // Not the file's name: a different format's signature wins over it.
        assert_eq!(detect(s.file, &png), Some(Confidence::Magic));
        // Text under the format's own name is not an image.
        assert_eq!(detect(s.file, text), None, "text named {}", s.file);
        // A signature cut short is not one.
        assert_eq!(
            detect("x.dat", &s.bytes[..2]),
            None,
            "{} cut to two bytes",
            s.name
        );
        // The file opens as what it is, under any name. (A TGA is only known
        // by its own name.)
        let name = if s.name == "TGA" { s.file } else { "photo.png" };
        let doc = open(&scratch.file(name, &s.bytes))
            .unwrap_or_else(|e| panic!("{} as {name}: {e}", s.name));
        assert_eq!(image_of(&*doc).source.format(), s.name);
    }

    {
        for text in [
            &b"BMW and Mini\n"[..],
            b"P6 is a good sequel\n",
            b"GIF89a was the standard\n",
            b"#?RADIANCE\n",
            // Camera RAW headers: Olympus's in either byte order,
            // Panasonic's, and Fuji's, long enough to reach where its JPEG's
            // place is said.
            b"MMORPG design notes\n",
            b"IIROC filings, collected\n",
            b"IIU\n",
            b"FUJIFILMCCD-RAW files keep a JPEG of the picture next to the \
              data the sensor \
          caught, and a header that says where each one is.\n",
        ] {
            assert_eq!(detect("notes.txt", text), None, "{:?}", text);
        }
    }
}

#[test]
fn a_stream_may_be_a_picture_while_its_first_bytes_may_start_one() {
    // Binary pictures, their first bytes cut anywhere: within the signature
    // every file of the format starts with, more bytes may complete it; past
    // it, a NUL byte says the bytes are binary data. Whole, each is a
    // picture.
    let mut pictures: Vec<(String, Vec<u8>)> = [
        "quadrants.png",
        "quadrants.jpg",
        "quadrants.avif",
        "quadrants.heic",
        "quadrants.jp2",
        "quadrants.j2k",
        "quadrants-container.jxl",
        "quadrants-raw.psd",
    ]
    .iter()
    .map(|name| (name.to_string(), std::fs::read(fixture(name)).unwrap()))
    .collect();
    let binary = ["WebP", "TIFF", "QOI", "OpenEXR", "ICO", "farbfeld"];
    pictures.extend(
        samples()
            .into_iter()
            .filter(|s| binary.contains(&s.name))
            .map(|s| (s.name.to_owned(), s.bytes)),
    );
    for (name, bytes) in &pictures {
        for cut in 1..=bytes.len().min(64) {
            assert!(
                may_be_a_picture(&bytes[..cut]),
                "{name} cut to {cut} bytes: {:?}",
                &bytes[..cut]
            );
        }
        assert!(may_be_a_picture(bytes), "{name}");
    }
    // Text never is, whatever it starts like, coloured or not; nor is nothing
    // at all.
    for text in [
        &b"hello\n"[..],
        b"\x1b[33mcommit 1a2b3c\x1b[m\n",
        b"GIF89a was the standard\n",
        b"",
    ] {
        assert!(
            !may_be_a_picture(text),
            "{:?}",
            String::from_utf8_lossy(text)
        );
    }
    // Binary data may be, whatever it starts with.
    assert!(may_be_a_picture(b"text, then\0more"));
}

#[test]
fn each_format_renders_its_pixels_and_exr_values_are_clamped() {
    let scratch = Scratch::new();
    for s in samples() {
        let path = scratch.file(s.file, &s.bytes);
        let doc = open(&path).unwrap_or_else(|e| panic!("{}: {e}", s.file));
        let image = image_of(&*doc);
        assert_eq!(image.source.format(), s.name, "{}", s.file);
        assert_eq!(image.source.size_px(), (4, 4), "{}", s.file);
        let shown = image.source.render((4, 4)).unwrap();
        for y in [0, 3] {
            assert!(near(pixel(&shown, 0, y), s.left, 8), "{} left", s.file);
            assert!(
                near(pixel(&shown, 3, y), s.right, 8),
                "{} right",
                s.file
            );
        }
    }

    {
        let scratch = Scratch::new();
        // Brighter than white and darker than black, left and right.
        let bytes = exr_of(2, &[[5.0, -2.0, 0.25], [-1.0, 40.0, 1.0]]);
        let doc = open(&scratch.file("hot.exr", &bytes)).unwrap();
        let shown = image_of(&*doc).source.render((2, 1)).unwrap();
        assert_eq!(pixel(&shown, 0, 0)[..2], [255, 0]);
        assert_eq!(pixel(&shown, 1, 0)[..2], [0, 255]);
        assert!(pixel(&shown, 0, 0)[2].abs_diff(64) <= 2, "in range stays");
        assert_eq!(pixel(&shown, 1, 0)[2], 255);

        // A bright pixel is clamped before the picture is scaled down, so it
        // doesn't light up its dark neighbours: 5.0 next to black makes about
        // half of white, not white.
        let bytes = exr_of(2, &[[5.0, 5.0, 5.0], [0.0, 0.0, 0.0]]);
        let doc = open(&scratch.file("spot.exr", &bytes)).unwrap();
        let shown = image_of(&*doc).source.render((1, 1)).unwrap();
        assert!(
            pixel(&shown, 0, 0)[0].abs_diff(128) <= 40,
            "{:?}",
            pixel(&shown, 0, 0)
        );
    }
}

fn exr_of(width: u32, pixels: &[[f32; 3]]) -> Vec<u8> {
    let image =
        ImageBuffer::from_fn(width, 1, |x, _| Rgb(pixels[x as usize]));
    encoded(Codec::OpenExr, DynamicImage::ImageRgb32F(image))
}

/// The file with `at..at + bytes.len()` replaced.
fn patched(mut file: Vec<u8>, at: usize, bytes: &[u8]) -> Vec<u8> {
    file[at..at + bytes.len()].copy_from_slice(bytes);
    file
}

/// Each format's file claiming a picture of 65535 by 65535 pixels (or, where
/// the format can't say that much, the most it can).
fn hostile_files() -> Vec<(&'static str, Vec<u8>, Outcome)> {
    let sample = |file: &str| {
        samples()
            .into_iter()
            .find(|s| s.file == file)
            .unwrap()
            .bytes
    };
    let huge = 65_535u16.to_le_bytes();
    let mut tiff = sample("a.tif");
    // The width and height entries (tags 256 and 257) in the first directory.
    let dir = u32::from_le_bytes(tiff[4..8].try_into().unwrap()) as usize;
    let entries =
        u16::from_le_bytes(tiff[dir..dir + 2].try_into().unwrap()) as usize;
    for n in 0..entries {
        let entry = dir + 2 + n * 12;
        let tag =
            u16::from_le_bytes(tiff[entry..entry + 2].try_into().unwrap());
        if tag == 256 || tag == 257 {
            tiff[entry + 2..entry + 4].copy_from_slice(&4u16.to_le_bytes());
            tiff[entry + 8..entry + 12]
                .copy_from_slice(&60_000u32.to_le_bytes());
        }
    }
    // A lossless WebP's header holds 14 bits a side, the most 16 384: that is
    // 1 GiB decoded.
    let webp = patched(sample("a.webp"), 21, &0x0FFF_FFFFu32.to_le_bytes());
    // The same inside an extended header whose canvas claims it too.
    let mut extended = b"RIFF".to_vec();
    extended.extend_from_slice(
        &((4 + 18 + webp.len() - 12) as u32).to_le_bytes(),
    );
    extended.extend_from_slice(b"WEBPVP8X");
    extended.extend_from_slice(&10u32.to_le_bytes());
    extended
        .extend_from_slice(&[0x10, 0, 0, 0, 0xFF, 0x3F, 0, 0xFF, 0x3F, 0]);
    extended.extend_from_slice(&webp[12..]);
    let mut dds = sample("a.dds");
    dds[12..16].copy_from_slice(&65_535u32.to_le_bytes());
    dds[16..20].copy_from_slice(&65_535u32.to_le_bytes());
    let mut gif = sample("a.gif");
    gif[6..10].copy_from_slice(&[huge[0], huge[1], huge[0], huge[1]]);
    let mut bmp = sample("a.bmp");
    bmp[18..22].copy_from_slice(&65_535i32.to_le_bytes());
    bmp[22..26].copy_from_slice(&65_535i32.to_le_bytes());
    let mut ff = sample("a.ff");
    ff[8..16].copy_from_slice(&[0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF]);
    let mut qoi_big = sample("a.qoi");
    qoi_big[4..12].copy_from_slice(&[0, 0, 0x3E, 0x80, 0, 0, 0x3E, 0x80]);
    // 16 000 by 16 000 DXT1, a side under the limit.
    let mut dds_big = sample("a.dds");
    dds_big[12..16].copy_from_slice(&16_000u32.to_le_bytes());
    dds_big[16..20].copy_from_slice(&16_000u32.to_le_bytes());
    // An OpenEXR of 11 000 by 11 000 pixels in 64 by 64 tiles (172 by 172 of
    // them): each side is allowed, and 4 bytes a pixel would be too, but its
    // floats take 16. The header is the small file's with the windows and the
    // chunk count changed, then the table of chunk positions, then no pixels.
    let small = sample("a.exr");
    let at = |name: &[u8]| {
        small
            .windows(name.len())
            .position(|w| w == name)
            .expect("an attribute")
    };
    let first_chunk = small
        .windows(8)
        .position(|w| w == 398u64.to_le_bytes())
        .expect("the table of chunk positions");
    let mut exr = small[..first_chunk].to_vec();
    let count = at(b"chunkCount\0int\0") + 15 + 4;
    exr[count..count + 4].copy_from_slice(&(172u32 * 172).to_le_bytes());
    for name in [&b"displayWindow\0box2i\0"[..], b"dataWindow\0box2i\0"] {
        let window = at(name) + name.len() + 4;
        exr[window + 8..window + 12]
            .copy_from_slice(&10_999i32.to_le_bytes());
        exr[window + 12..window + 16]
            .copy_from_slice(&10_999i32.to_le_bytes());
    }
    exr.resize(exr.len() + 172 * 172 * 8, 0);
    // A TIFF whose one strip claims about 4 GiB.
    let mut strip = sample("a.tif");
    let dir = u32::from_le_bytes(strip[4..8].try_into().unwrap()) as usize;
    let entries =
        u16::from_le_bytes(strip[dir..dir + 2].try_into().unwrap()) as usize;
    for n in 0..entries {
        let entry = dir + 2 + n * 12;
        let tag =
            u16::from_le_bytes(strip[entry..entry + 2].try_into().unwrap());
        if tag == 278 || tag == 279 {
            strip[entry + 2..entry + 4].copy_from_slice(&4u16.to_le_bytes());
            strip[entry + 8..entry + 12]
                .copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
        }
    }
    use Outcome::{DrawRefused, Refused, TooLarge};
    vec![
        ("a.gif", gif, TooLarge((65_535, 65_535))),
        ("a.webp", webp, TooLarge((16_384, 16_384))),
        ("b.webp", extended, TooLarge((16_384, 16_384))),
        ("a.tif", tiff, TooLarge((60_000, 60_000))),
        ("b.tif", strip, DrawRefused),
        ("a.bmp", bmp, TooLarge((65_535, 65_535))),
        ("b.qoi", qoi_big, TooLarge((16_000, 16_000))),
        ("a.ff", ff, TooLarge((65_535, 65_535))),
        ("a.dds", dds, Refused("the file is damaged")),
        ("b.dds", dds_big, TooLarge((16_000, 16_000))),
        ("a.exr", exr, TooLarge((11_000, 11_000))),
        (
            "a.pgm",
            b"P5\n4294967295 4294967295\n255\n".to_vec(),
            TooLarge((4_294_967_295, 4_294_967_295)),
        ),
        (
            "a.hdr",
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 65535 +X 65535\n"
                .to_vec(),
            TooLarge((65_535, 65_535)),
        ),
    ]
}

/// What happens to a file whose header claims more than may be decoded.
#[derive(Clone, Copy)]
enum Outcome {
    /// It opens at the size of a single pixel, so the claim never reaches the
    /// layout, and drawing says it is too large; it names the size claimed.
    TooLarge((u32, u32)),
    /// The header is believable and it opens at its size, but the decoder's
    /// own limits stop it when it is drawn.
    DrawRefused,
    /// The decoder or few refuses it at once, for a reason that says this.
    Refused(&'static str),
}

#[test]
fn hostile_headers_get_their_exact_outcome() {
    let scratch = Scratch::new();
    for (file, bytes, outcome) in hostile_files() {
        let opened = open(&scratch.file(file, &bytes));
        match (outcome, opened) {
            (Outcome::TooLarge(claim), Ok(doc)) => {
                let image = image_of(&*doc);
                assert_eq!(
                    image.source.size_px(),
                    (1, 1),
                    "{file}: never the claim"
                );
                assert_eq!(image.source.claimed_px(), Some(claim), "{file}");
                let err = image.source.render((8, 8)).unwrap_err();
                assert_eq!(err.0, "too large to show", "{file}");
            }
            (Outcome::DrawRefused, Ok(doc)) => {
                let image = image_of(&*doc);
                assert_eq!(image.source.size_px(), (4, 4), "{file}");
                assert_eq!(image.source.claimed_px(), None, "{file}");
                let err = image.source.render((8, 8)).unwrap_err();
                assert_eq!(err.0, "too large to show", "{file}");
            }
            (Outcome::DrawRefused, Err(e)) => {
                panic!("{file} was refused: {e}")
            }
            (Outcome::Refused(reason), Err(e)) => {
                assert!(e.to_string().contains(reason), "{file}: {e}");
            }
            (Outcome::TooLarge(_), Err(e)) => {
                panic!("{file} was refused: {e}")
            }
            (Outcome::Refused(reason), Ok(_)) => {
                panic!("{file} opened, wanted {reason}")
            }
        }
    }
}

#[test]
fn a_file_cut_short_is_said_in_few_s_own_words_whatever_its_format() {
    // Never a decoder's own words: a file whose decoder tells that it ended
    // early is cut short, any other cut file is damaged, whether it fails
    // to open or to draw.
    const CUT: &str = "the file is cut short";
    const DAMAGED: &str = "the file is damaged";
    let scratch = Scratch::new();
    let fixture_bytes = |name: &str| std::fs::read(fixture(name)).unwrap();
    let mut files: Vec<(&str, &str, Vec<u8>)> = samples()
        .into_iter()
        .map(|s| (s.name, s.file, s.bytes))
        .collect();
    files.push(("PNG", "a.png", fixture_bytes("quadrants.png")));
    files.push(("JPEG", "a.jpg", fixture_bytes("quadrants.jpg")));
    let mut said = Vec::new();
    for (name, file, bytes) in &files {
        for keep in [bytes.len() / 2] {
            let path = scratch.file(file, &bytes[..keep]);
            let reason = match open(&path) {
                Err(few_format::OpenError::Io { source, .. }) => {
                    source.to_string()
                }
                Err(e) => panic!("{file} cut to {keep}: {e}"),
                Ok(doc) => match image_of(&*doc).source.render((4, 4)) {
                    Err(e) => e.0,
                    Ok(_) => continue,
                },
            };
            assert!(
                [CUT, DAMAGED].contains(&reason.as_str()),
                "{file} cut to {keep}: {reason}"
            );
            said.push((*name, reason));
        }
    }
    // These decoders tell the file ended.
    for format in ["GIF", "BMP", "TIFF", "PNG"] {
        let reasons: Vec<_> =
            said.iter().filter(|(name, _)| *name == format).collect();
        assert!(!reasons.is_empty(), "{format}");
        assert!(
            reasons.iter().all(|(_, r)| r == CUT),
            "{format}: {reasons:?}"
        );
    }
}

/// Fixtures of the formats few reads with its own code or with decoders it
/// guards.
const FIXTURES: [&str; 35] = [
    "quadrants-24bit.pcx",
    "quadrants-256.pcx",
    "quadrants-raw.psd",
    "quadrants-rle.psd",
    "quadrants-16bit.psd",
    "quadrants-cmyk.psd",
    "quadrants.psb",
    "quadrants.jp2",
    "quadrants.j2k",
    "quadrants-lossy.jp2",
    "quadrants-16bit.jp2",
    "quadrants-tiled.j2k",
    "grey.jp2",
    "grey-16bit.jp2",
    "alpha.jp2",
    "indices.j2k",
    "quadrants.jxl",
    "quadrants-container.jxl",
    "quadrants-lossy.jxl",
    "progressive.jxl",
    "grey.jxl",
    "alpha.jxl",
    "animated.jxl",
    "rotated.jxl",
    "icc-profile.jxl",
    "quadrants.avif",
    "quadrants-10bit.avif",
    "quadrants-12bit.avif",
    "alpha.avif",
    "premultiplied.avif",
    "transformed.avif",
    "sequence.avif",
    "grain.avif",
    "progressive.avif",
    "noise.avif",
];

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1024))]

    /// Whatever happens to a file, to its headers or to its data, and
    /// wherever it is cut, opening and drawing it ends with a picture or a
    /// reason, never a panic, a hang or a size past the limits.
    #[test]
    fn damaged_files_never_panic_or_hang(
        which in 0..samples().len() + FIXTURES.len(),
        flips in proptest::collection::vec(
            (
                proptest::prelude::any::<bool>(),
                proptest::prelude::any::<proptest::sample::Index>(),
                proptest::prelude::any::<u8>(),
            ),
            1..8,
        ),
        keep in proptest::option::of(
            proptest::prelude::any::<proptest::sample::Index>(),
        ),
    ) {
        let samples = samples();
        let (name, mut bytes) = match samples.get(which) {
            Some(s) => (s.file.to_owned(), s.bytes.clone()),
            None => {
                let name = FIXTURES[which - samples.len()];
                (name.to_owned(), std::fs::read(fixture(name)).unwrap())
            }
        };
        // Half of the flips land in the file's second half, where its data
        // is.
        let half = bytes.len() / 2;
        for (in_data, at, value) in flips {
            let at = if in_data {
                half + at.index(bytes.len() - half)
            } else {
                at.index(bytes.len())
            };
            bytes[at] = value;
        }
        if let Some(keep) = keep {
            bytes.truncate(keep.index(bytes.len()) + 1);
        }
        let scratch = Scratch::new();
        if let Ok(doc) = open(&scratch.file(&name, &bytes)) {
            let image = image_of(&*doc);
            let (w, h) = image.source.size_px();
            proptest::prop_assert!(w <= 16_384 && h <= 16_384);
            if let Err(e) = image.source.render((8, 8)) {
                proptest::prop_assert!(!e.0.is_empty());
            }
        }
    }
}
