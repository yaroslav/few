//! PSD and PSB pictures: found by their signature, drawn from the merged
//! picture at 8 and 16 bits with the colours and transparency the file gives,
//! refused with a reason when they can't be shown, and never a panic whatever
//! happens to the bytes.
//!
//! The fixtures were made with ImageMagick 7 from `quadrants.png` (64 by 32:
//! red and green above, blue and yellow below): `quadrants-raw.psd`
//! (`-compress none psd:`), `quadrants-rle.psd` (`-compress rle psd:`),
//! `quadrants-16bit.psd` (`-depth 16`), `quadrants-grey.psd` (`-colorspace
//! Gray`), `quadrants-cmyk.psd` (`-colorspace CMYK`) and `quadrants.psb`
//! (`psb:`). The other variants are built here from the format.

mod common;

use common::raster::*;
use common::*;
use few_format::Confidence;

fn be16(v: u16) -> [u8; 2] {
    v.to_be_bytes()
}

fn be32(v: u32) -> [u8; 4] {
    v.to_be_bytes()
}

/// PackBits: runs of equal bytes as repeats, the rest as literals.
fn packbits(row: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < row.len() {
        let mut run = 1;
        while i + run < row.len() && row[i + run] == row[i] && run < 128 {
            run += 1;
        }
        if run >= 2 {
            out.push((1 - run as i16) as i8 as u8);
            out.push(row[i]);
            i += run;
        } else {
            let start = i;
            while i < row.len()
                && i - start < 128
                && (i + 1 >= row.len() || row[i + 1] != row[i])
            {
                i += 1;
            }
            out.push((i - start - 1) as u8);
            out.extend_from_slice(&row[start..i]);
        }
    }
    out
}

/// How a PSD under test is made.
#[derive(Clone)]
struct Psd {
    big: bool,
    mode: u16,
    depth: u16,
    w: u32,
    h: u32,
    palette: Vec<u8>,
    /// One plane per channel, rows of samples (two bytes each at 16 bits).
    planes: Vec<Vec<u8>>,
    compression: u16,
    /// The layer count of the layer info, none for an empty section.
    layers: Option<i16>,
    /// Whether the image data section is there.
    composite: bool,
    /// The layer count Photoshop keeps under the `Lr16` key of the additional
    /// layer information (as it does at 16 and 32 bits), the layer info
    /// itself being empty.
    lr16: Option<i16>,
    /// Bytes put after the additional layer information as they are.
    raw_additional: Vec<u8>,
    /// Whether the file says (in its version info resource) that its merged
    /// picture is real, none for a file without that resource.
    real_merged: Option<bool>,
}

impl Psd {
    fn new(
        mode: u16,
        depth: u16,
        w: u32,
        h: u32,
        planes: Vec<Vec<u8>>,
    ) -> Psd {
        Psd {
            big: false,
            mode,
            depth,
            w,
            h,
            palette: Vec::new(),
            planes,
            compression: 0,
            layers: None,
            composite: true,
            lr16: None,
            raw_additional: Vec::new(),
            real_merged: None,
        }
    }

    fn rle(mut self) -> Psd {
        self.compression = 1;
        self
    }

    fn big(mut self) -> Psd {
        self.big = true;
        self
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = b"8BPS".to_vec();
        out.extend(be16(if self.big { 2 } else { 1 }));
        out.extend([0; 6]);
        out.extend(be16(self.planes.len() as u16));
        out.extend(be32(self.h));
        out.extend(be32(self.w));
        out.extend(be16(self.depth));
        out.extend(be16(self.mode));
        out.extend(be32(self.palette.len() as u32));
        out.extend(&self.palette);
        // The image resources: with the version info, one of an odd size
        // before it, which is padded.
        let mut resources = Vec::new();
        if let Some(real) = self.real_merged {
            resources.extend(b"8BIM");
            resources.extend(be16(1005));
            resources.extend([0, 0]);
            resources.extend(be32(3));
            resources.extend([1, 2, 3, 0]);
            resources.extend(b"8BIM");
            resources.extend(be16(1057));
            resources.extend([0, 0]);
            resources.extend(be32(5));
            resources.extend(be32(1));
            resources.extend([u8::from(real), 0]);
        }
        out.extend(be32(resources.len() as u32));
        out.extend(resources);
        // The layer and mask section: layer info, then the global mask's
        // (empty) length, then the additional layer information.
        let info =
            self.layers.map_or(Vec::new(), |n| be16(n as u16).to_vec());
        let mut additional = Vec::new();
        if let Some(count) = self.lr16 {
            additional.extend(b"8BIMLr16");
            if self.big {
                additional.extend(4u64.to_be_bytes());
            } else {
                additional.extend(be32(4));
            }
            additional.extend(be16(count as u16));
            additional.extend([0, 0]);
        }
        let info_len = if self.big {
            (info.len() as u64).to_be_bytes().to_vec()
        } else {
            be32(info.len() as u32).to_vec()
        };
        additional.extend(&self.raw_additional);
        let section = info_len.len() + info.len() + 4 + additional.len();
        if self.big {
            out.extend((section as u64).to_be_bytes());
        } else {
            out.extend(be32(section as u32));
        }
        out.extend(info_len);
        out.extend(info);
        out.extend(be32(0));
        out.extend(additional);
        if !self.composite {
            return out;
        }
        out.extend(be16(self.compression));
        if self.compression == 0 {
            for plane in &self.planes {
                out.extend(plane);
            }
        } else {
            let row = (self.w * u32::from(self.depth) / 8) as usize;
            let packed: Vec<Vec<u8>> = self
                .planes
                .iter()
                .flat_map(|p| p.chunks(row).map(packbits))
                .collect();
            for p in &packed {
                if self.big {
                    out.extend(be32(p.len() as u32));
                } else {
                    out.extend(be16(p.len() as u16));
                }
            }
            for p in packed {
                out.extend(p);
            }
        }
        out
    }
}

/// Planes of an 8-bit picture of the quadrants, one per colour.
fn rgb_planes(w: u32, h: u32) -> Vec<Vec<u8>> {
    (0..3)
        .map(|c| {
            (0..h)
                .flat_map(|y| (0..w).map(move |x| quadrant(x, y, w, h)[c]))
                .collect()
        })
        .collect()
}

/// The same with 16 bits a sample (the 8-bit value repeated, as 255 is
/// 65535).
fn rgb_planes_16(w: u32, h: u32) -> Vec<Vec<u8>> {
    rgb_planes(w, h)
        .into_iter()
        .map(|p| p.into_iter().flat_map(|v| [v, v]).collect())
        .collect()
}

#[test]
fn psd_is_found_by_its_signature_and_every_kind_shows_its_quadrants() {
    let psd = file("quadrants-rle.psd");
    let psb = file("quadrants.psb");
    for (name, bytes) in [("a.png", &psd), ("noname", &psd), ("a.psb", &psb)]
    {
        assert_eq!(detect(name, bytes), Some(Confidence::Magic), "{name}");
    }
    let mut version_3 = psd.clone();
    version_3[5] = 3;
    assert_eq!(detect("a.psd", &version_3), None);
    assert_eq!(detect("a.psd", b"8BPS"), None);
    assert_eq!(detect("a.psd", &psd[..5]), None);

    {
        for (name, tolerance) in [
            ("quadrants-raw.psd", 0),
            ("quadrants-16bit.psd", 0),
            ("quadrants.psb", 0),
            // CMYK is converted without a colour profile, so a few steps off.
            ("quadrants-cmyk.psd", 12),
        ] {
            let img = shown(name, &file(name));
            assert_eq!((img.width, img.height), (64, 32), "{name}");
            assert_corners(&img, QUADRANTS, tolerance, name);
        }
    }

    {
        // Photoshop stores 255 for no ink. Cyan, magenta, yellow and black
        // quadrants plus: white (no ink at all) top-left.
        let planes = vec![
            vec![255, 0, 255, 255],
            vec![255, 255, 0, 255],
            vec![255, 255, 255, 0],
            vec![255, 255, 255, 255],
        ];
        let img = shown("a.psd", &Psd::new(4, 8, 2, 2, planes).bytes());
        assert_eq!(
            corners(&img),
            [
                [255, 255, 255, 255],
                [0, 255, 255, 255],
                [255, 0, 255, 255],
                [255, 255, 0, 255]
            ]
        );
    }

    {
        let (w, h) = (8, 4);
        let rgb = Psd::new(3, 8, w, h, rgb_planes(w, h));
        let rgb16 = Psd::new(3, 16, w, h, rgb_planes_16(w, h));
        // Indexed: one channel of palette indices, the table as all the reds,
        // then all the greens, then all the blues.
        let mut table = vec![0; 768];
        for (i, c) in QUADRANTS.iter().enumerate() {
            for k in 0..3 {
                table[k * 256 + i] = c[k];
            }
        }
        let indexed_plane = (0..h)
            .flat_map(|y| {
                (0..w).map(move |x| {
                    let [r, g, _] = quadrant(x, y, w, h);
                    match (r, g) {
                        (255, 0) => 0,
                        (0, 255) => 1,
                        (0, 0) => 2,
                        _ => 3,
                    }
                })
            })
            .collect();
        let mut indexed = Psd::new(2, 8, w, h, vec![indexed_plane]);
        indexed.palette = table;
        let grey16 = Psd::new(
            1,
            16,
            w,
            h,
            vec![[0x12, 0x34].repeat((w * h) as usize)],
        );
        let cases = [
            ("rgb rle", rgb.clone().rle()),
            ("rgb 16 rle", rgb16.rle()),
            ("psb rle", rgb.rle().big()),
            ("indexed", indexed),
        ];
        for (what, psd) in cases {
            assert_corners(&shown("a.psd", &psd.bytes()), QUADRANTS, 0, what);
        }
        // 16 bits are brought to 8 by rounding: 0x1234 of 0xFFFF is 18.2
        // of 255.
        let grey = shown("a.psd", &grey16.bytes());
        assert_eq!(pixel(&grey, 3, 1), [18, 18, 18, 255]);
    }
}

#[test]
fn psd_transparency_comes_from_the_extra_channel_of_a_negative_layer_count() {
    let (w, h) = (8, 4);
    let mut planes = rgb_planes(w, h);
    planes.push(
        (0..h)
            .flat_map(|_| (0..w).map(|x| if x < w / 2 { 255 } else { 128 }))
            .collect(),
    );
    let mut psd = Psd::new(3, 8, w, h, planes);
    psd.layers = Some(-1);
    for psd in [psd.clone(), psd.clone().rle()] {
        let img = shown("a.psd", &psd.bytes());
        assert_eq!(
            corners(&img),
            [
                OPAQUE_RED,
                [0, 255, 0, 128],
                OPAQUE_BLUE,
                [255, 255, 0, 128]
            ]
        );
    }
    // The same channel in a file whose layers say nothing about the
    // composite is a saved selection, not transparency.
    // (Run-length coded files hold the rows of every channel, shown or not.)
    for layers in [None, Some(3)] {
        for rle in [false, true] {
            let mut opaque = psd.clone();
            opaque.layers = layers;
            if rle {
                opaque = opaque.rle();
            }
            assert_corners(
                &shown("a.psd", &opaque.bytes()),
                QUADRANTS,
                0,
                &format!("alpha channel, layers {layers:?}, rle {rle}"),
            );
        }
    }
}

#[test]
fn what_a_psd_holds_that_few_cant_show_is_said_and_the_rest_is_read() {
    let (w, h) = (8, 4);
    let mut psd = Psd::new(3, 8, w, h, rgb_planes(w, h)).rle();
    psd.real_merged = Some(false);
    assert_eq!(
        reason("a.psd", &psd.bytes()),
        "the file has no merged picture"
    );
    // The same file saved with the picture, and one with no such resource.
    psd.real_merged = Some(true);
    assert_corners(&shown("a.psd", &psd.bytes()), QUADRANTS, 0, "real");
    psd.real_merged = None;
    assert_corners(
        &shown("a.psd", &psd.bytes()),
        QUADRANTS,
        0,
        "no resource",
    );

    {
        let (w, h) = (4, 2);
        let planes = |n: usize, bytes: usize| {
            vec![vec![0; (w * h) as usize * bytes]; n]
        };
        let cases = [
            ("bitmap", Psd::new(0, 1, w, h, planes(1, 1))),
            ("32 bits", Psd::new(3, 32, w, h, planes(3, 4))),
            ("Lab", Psd::new(9, 8, w, h, planes(3, 1))),
            ("zip", {
                let mut p = Psd::new(3, 8, w, h, planes(3, 1));
                p.compression = 2;
                p
            }),
            ("unknown compression", {
                let mut p = Psd::new(3, 8, w, h, planes(3, 1));
                p.compression = 9;
                p
            }),
        ];
        for (what, psd) in cases {
            let why = reason("a.psd", &psd.bytes());
            assert!(why.contains("can't be shown"), "{what}: {why}");
        }
        // Fewer channels than the mode needs is a damaged file.
        let short = Psd::new(3, 8, w, h, planes(2, 1));
        assert!(reason("a.psd", &short.bytes()).contains("damaged"));
    }

    {
        let (w, h) = (8, 4);
        let mut planes = rgb_planes(w, h);
        planes.push(vec![255; (w * h) as usize]);
        let block = |key: &[u8; 4], length: u64, data: &[u8]| {
            let mut b = b"8BIM".to_vec();
            b.extend(key);
            b.extend(length.to_be_bytes());
            b.extend(data);
            b
        };
        // A PSB's wide keys carry 8-byte lengths: the largest, and one that
        // overflows when rounded up to a multiple of 4.
        for length in [u64::MAX, 0xFFFF_FFFF_FFFF_FFF0] {
            let mut psd = Psd::new(3, 8, w, h, planes.clone()).big();
            psd.raw_additional = block(b"Alph", length, &[0; 4]);
            assert_corners(
                &shown("a.psd", &psd.bytes()),
                QUADRANTS,
                0,
                &format!("{length}"),
            );
        }
        // A layer count whose bytes would lie past the end of the section:
        // not read, and not a reason to refuse the picture. (A PSD's blocks
        // have 4-byte lengths, so 8B64 is not wide there.)
        for big in [false, true] {
            let mut psd = Psd::new(3, 8, w, h, planes.clone());
            psd.big = big;
            psd.raw_additional = if big {
                block(b"Lr16", 4, &[])
            } else {
                [b"8BIMLr16".as_slice(), &be32(4)].concat()
            };
            assert_corners(
                &shown("a.psd", &psd.bytes()),
                QUADRANTS,
                0,
                &format!("big {big}"),
            );
        }
    }
}
