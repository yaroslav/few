use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use few_doc::{AnimationFrame, Loops, RgbaImage};
use few_graphics::{
    KittyError, KittyImage, KittyReply, MAX_SIDE_PX, RawPixels, SendError,
    Transfer, kitty_delete, kitty_file_query, kitty_query, kitty_query_ok,
    kitty_reply, kitty_store_query, kitty_transmit, tmux_wrap,
};
use flate2::read::ZlibDecoder;
use proptest::prelude::*;
use ratatui_core::style::Color;
use std::io::{self, Read};
use std::num::NonZeroU32;
use std::sync::Arc;

fn image(width: u32, height: u32, pixels: Vec<u8>) -> RgbaImage {
    assert_eq!(pixels.len(), (width * height * 4) as usize);
    RgbaImage {
        width,
        height,
        pixels,
    }
}

/// Bytes that do not compress, so payloads grow with the image.
fn noise(len: u32, seed: u64) -> Vec<u8> {
    let mut s = seed | 1;
    (0..len)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 24) as u8
        })
        .collect()
}

/// Splits graphics output into the body of each `ESC _ G ... ESC \` command.
fn commands(bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        assert!(
            rest.starts_with(b"\x1b_G"),
            "command must start with ESC _ G"
        );
        let end = rest
            .windows(2)
            .position(|w| w == b"\x1b\\")
            .expect("command must end with ESC \\");
        out.push(&rest[3..end]);
        rest = &rest[end + 2..];
    }
    out
}

/// Reads a transmitted image back: control keys of the first command (without
/// `m`), the inflated pixels, and the payload size of every chunk.
fn read_back(bytes: &[u8]) -> (String, Vec<u8>, Vec<usize>) {
    let (keys, compressed, sizes) = payload(bytes);
    let mut pixels = Vec::new();
    ZlibDecoder::new(&compressed[..])
        .read_to_end(&mut pixels)
        .expect("valid zlib");
    (keys, pixels, sizes)
}

/// A transmitted image's control keys of the first command (without `m`),
/// its zlib data, and the payload size of every chunk.
fn payload(bytes: &[u8]) -> (String, Vec<u8>, Vec<usize>) {
    let cmds = commands(bytes);
    let mut b64 = Vec::new();
    let mut sizes = Vec::new();
    let mut first_keys = String::new();
    for (i, cmd) in cmds.iter().enumerate() {
        let split = cmd
            .iter()
            .position(|&b| b == b';')
            .expect("payload separator");
        let keys = std::str::from_utf8(&cmd[..split]).unwrap();
        let payload = &cmd[split + 1..];
        let want_more = if i + 1 == cmds.len() { "m=0" } else { "m=1" };
        if i == 0 {
            let (rest, m) = keys.rsplit_once(',').unwrap_or(("", keys));
            assert_eq!(
                m,
                want_more,
                "chunk 0 of {} has keys {keys:?}",
                cmds.len()
            );
            first_keys = rest.to_string();
        } else {
            assert_eq!(keys, want_more, "continuation chunks carry only m=");
        }
        sizes.push(payload.len());
        b64.extend_from_slice(payload);
    }
    let compressed = STANDARD.decode(&b64).expect("valid base64");
    (first_keys, compressed, sizes)
}

#[test]
fn a_payload_of_exact_chunks_has_no_empty_last_chunk() {
    // Widen a one-row image until the base64 payload is a whole number of
    // chunks; read_back checks that the final chunk is not an empty extra.
    let mut found = false;
    for w in 1500u32..4000 {
        let out =
            kitty_transmit(1, &image(w, 1, noise(w * 4, 3)), 1, 1).unwrap();
        let (_, _, sizes) = read_back(&out);
        if sizes.iter().sum::<usize>() % 4096 == 0 {
            assert!(
                sizes.len() >= 2 && sizes.iter().all(|&n| n == 4096),
                "{sizes:?}"
            );
            found = true;
            break;
        }
    }
    assert!(found, "no width produced an exact multiple");
}

proptest! {
    #[test]
    fn any_image_inflates_back_and_chunks_are_bounded(
        w in 1u32..40,
        h in 1u32..40,
        seed in any::<u64>(),
        id in 1u32..0x100_0000,
    ) {
        let pixels = noise(w * h * 4, seed);
        let out =
            kitty_transmit(id, &image(w, h, pixels.clone()), 3, 2).unwrap();
        let (keys, back, sizes) = read_back(&out);
        prop_assert!(sizes.iter().all(|&n| n <= 4096));
        let want = format!("i={id}");
        prop_assert!(keys.split(',').any(|k| k == want));
        prop_assert_eq!(back, pixels);
    }
}

/// A 800 × 1800 px image of noise.
fn tall_image() -> RgbaImage {
    image(800, 1800, noise(800 * 1800 * 4, 5))
}

fn key<'a>(keys: &'a str, name: &str) -> &'a str {
    keys.split(',')
        .find_map(|k| k.strip_prefix(name)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("no {name} in {keys}"))
}

#[test]
fn a_tall_wide_image_is_tiled_at_297_cells_each_tile_an_image_its_cells_name()
{
    // 400 columns of 2 px and 600 rows of 3 px.
    let img = tall_image();
    let tiled = KittyImage::new(100, &img, (2, 3), 400, 600).unwrap();
    let sends: Vec<&[u8]> = tiled.transmit().collect();
    assert_eq!(sends.len(), 6, "3 tile rows by 2 tile columns");

    let col_ranges = [(0usize, 297usize), (297, 400)];
    let row_ranges = [(0usize, 297usize), (297, 594), (594, 600)];
    let mut ids = Vec::new();
    for (i, send) in sends.iter().enumerate() {
        let (r0, r1) = row_ranges[i / 2];
        let (c0, c1) = col_ranges[i % 2];
        let (keys, back, _) = read_back(send);
        ids.push(key(&keys, "i").to_string());
        assert_eq!(key(&keys, "c"), (c1 - c0).to_string());
        assert_eq!(key(&keys, "r"), (r1 - r0).to_string());
        assert_eq!(key(&keys, "s"), ((c1 - c0) * 2).to_string());
        assert_eq!(key(&keys, "v"), ((r1 - r0) * 3).to_string());
        assert_eq!(
            back.len(),
            (c1 - c0) * 2 * (r1 - r0) * 3 * 4,
            "tile {i} pixels"
        );
    }
    assert_eq!(ids, ["100", "101", "102", "103", "104", "105"]);
    let want: Vec<u8> = (100..106).flat_map(kitty_delete).collect();
    assert_eq!(tiled.delete(), want);

    // Each cell names its tile by its colour, and its row and column in the
    // tile by diacritics of kitty's published table: 0 is U+0305, 3 U+0310,
    // 296 U+1D244.
    assert_eq!(
        tiled.cell(296, 0),
        ("\u{10EEEE}\u{1D244}\u{0305}", Color::Rgb(0, 0, 100))
    );
    assert_eq!(
        tiled.cell(300, 297),
        ("\u{10EEEE}\u{0310}\u{0305}", Color::Rgb(0, 0, 103))
    );
    assert_eq!(tiled.cell(600, 0).0, "");

    // A placement shows a whole image, so a tile placed anew would show its
    // pixels over cells meant for the whole picture: a tiled picture is never
    // placed anew.
    assert_eq!(tiled.cells(), (400, 600));
    assert_eq!(tiled.replaced(200, 300), None);
}

#[test]
fn an_image_the_terminal_enlarges_is_cropped_in_proportion() {
    // The 800×1800 px image shown at 1200×2700 in cells of 3×5 px: 400
    // columns, 540 rows. A tile ends at cell 297: 891 px across shown,
    // 594 of the image; 1485 px down shown, 990 of the image.
    let img = tall_image();
    let tiled =
        KittyImage::scaled(1, &img, (1200, 2700), (3, 5), 400, 540).unwrap();
    let sizes: Vec<[String; 4]> = tiled
        .transmit()
        .map(|send| {
            let (keys, _, _) = read_back(send);
            ["s", "v", "c", "r"].map(|name| key(&keys, name).to_owned())
        })
        .collect();
    let want = [
        ["594", "990", "297", "297"],
        ["206", "990", "103", "297"],
        ["594", "810", "297", "243"],
        ["206", "810", "103", "243"],
    ];
    assert_eq!(sizes, want);
}

#[test]
fn every_tile_has_exactly_the_pixels_of_its_cells() {
    // 595×901 px in cells of 2×3 px: 297.5 columns and 300.3 rows, so 298
    // by 301 cells, the last ones only partly covered. A tile shorter or
    // narrower than its box would be fitted into it and leave a seam.
    let (w, h) = (595u32, 901u32);
    let img = image(w, h, noise(w * h * 4, 7));
    let tiled = KittyImage::new(1, &img, (2, 3), 298, 301).unwrap();
    let boxes = [
        (0, 0, 297, 297),
        (594, 0, 1, 297),
        (0, 891, 297, 4),
        (594, 891, 1, 4),
    ];
    let sends: Vec<&[u8]> = tiled.transmit().collect();
    assert_eq!(sends.len(), boxes.len());
    for (send, (x0, y0, cols, rows)) in sends.iter().zip(boxes) {
        let (keys, back, _) = read_back(send);
        let (tw, th) = (cols * 2, rows * 3);
        let size =
            ["s", "v", "c", "r"].map(|name| key(&keys, name).to_owned());
        let want = [tw, th, cols, rows].map(|n| n.to_string());
        assert_eq!(size, want, "tile at {x0},{y0}");
        // The image where it reaches, transparent past its edge.
        for ty in 0..th {
            for tx in 0..tw {
                let (x, y) = (x0 + tx, y0 + ty);
                let at = ((ty * tw + tx) * 4) as usize;
                let want = if x < w && y < h {
                    let from = ((y * w + x) * 4) as usize;
                    &img.pixels[from..from + 4]
                } else {
                    &[0, 0, 0, 0][..]
                };
                assert_eq!(&back[at..at + 4], want, "pixel {x},{y}");
            }
        }
    }
}

#[test]
fn tmux_passes_on_each_string_alone_and_an_image_is_wrapped_once_for_good() {
    // Every escape doubled, each string (a transmission's chunks) passed
    // through on its own, so none grows past what tmux holds of a sequence.
    let two = [kitty_delete(3), kitty_delete(4)].concat();
    assert_eq!(
        tmux_wrap(&two),
        b"\x1bPtmux;\x1b\x1b_Ga=d,d=I,i=3,q=2\x1b\x1b\\\x1b\\\
          \x1bPtmux;\x1b\x1b_Ga=d,d=I,i=4,q=2\x1b\x1b\\\x1b\\"
    );
    // A sequence that is no string, such as a query of the device's
    // attributes, passes through whole.
    assert_eq!(tmux_wrap(b"\x1b[c"), b"\x1bPtmux;\x1b\x1b[c\x1b\\");

    // 400×200 px of noise in 1×1 px cells: two tiles across, each many
    // chunks of 4096 base64 bytes.
    let img = image(400, 200, noise(400 * 200 * 4, 7));
    let plain = KittyImage::new(5, &img, (1, 1), 400, 200).unwrap();
    let tmux = KittyImage::new(5, &img, (1, 1), 400, 200)
        .unwrap()
        .through_tmux();
    let sent: Vec<_> = plain.transmissions().collect();
    let wrapped: Vec<_> = tmux.transmissions().collect();
    assert_eq!(wrapped.len(), 2);
    for (wrapped, sent) in wrapped.iter().zip(&sent) {
        assert!(sent.len() > 40_000, "several chunks");
        assert_eq!(**wrapped, *tmux_wrap(sent));
    }
    // Held wrapped: asked again, the same bytes, not wrapped anew.
    let again: Vec<_> = tmux.transmissions().collect();
    assert!(again.iter().zip(&wrapped).all(|(a, w)| Arc::ptr_eq(a, w)));
    // Deleting goes through tmux too.
    assert_eq!(tmux.delete(), tmux_wrap(&plain.delete()));
}

#[test]
fn the_terminal_s_replies_are_read_for_their_image_and_answer() {
    // The image question asks about image 31, the file question about image
    // 30, reading one pixel from the file named.
    assert!(kitty_query().starts_with(b"\x1b_Gi=31,"));
    assert_eq!(
        kitty_file_query(b"/tmp/x.rgba"),
        b"\x1b_Ga=q,i=30,s=1,v=1,f=32,t=t;L3RtcC94LnJnYmE=\x1b\\"
    );
    // A reply's payload is what follows its `G`.
    let reply =
        |id, ok, message: &'static [u8]| Some(KittyReply { id, ok, message });
    for (payload, want) in [
        (&b"i=30;OK"[..], reply(30, true, b"OK")),
        (b"I=5,i=31;OK", reply(31, true, b"OK")),
        (
            b"i=12;EBADF:bad file;and more",
            reply(12, false, b"EBADF:bad file;and more"),
        ),
        (b"i=12", reply(12, false, b"")),
        (b"i=+3;OK", None),
    ] {
        let shown = String::from_utf8_lossy(payload);
        assert_eq!(kitty_reply(payload), want, "{shown:?}");
    }
    // Only an OK about image 31 says the terminal shows kitty images.
    for (payload, ok) in [
        (&b"I=5,i=31;OK"[..], true),
        (b"i=31;EINVAL:the image is too small", false),
        (b"i=310;OK", false),
    ] {
        let shown = String::from_utf8_lossy(payload);
        assert_eq!(kitty_query_ok(payload), ok, "{shown:?}");
    }
}

// ---- pixels read from files ----

/// Each tile's pixels as `write_to` writes them, in the order they are
/// asked for; each file is named `/f/N`, N the files that came before it.
#[derive(Default)]
struct Written {
    pixels: Vec<Vec<u8>>,
}

impl Written {
    /// Writes `px` as a file named after how many came before it.
    fn write(&mut self, px: &RawPixels<'_>) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        px.write_to(&mut bytes)?;
        let path = format!("/f/{}", self.pixels.len()).into_bytes();
        self.pixels.push(bytes);
        Ok(path)
    }
}

/// The keys and the payload of a command sent whole, in one piece.
fn one_command(bytes: &[u8]) -> (String, Vec<u8>) {
    let cmds = commands(bytes);
    assert_eq!(cmds.len(), 1, "one command, not chunks");
    let at = cmds[0].iter().position(|&b| b == b';').expect("a payload");
    let keys = std::str::from_utf8(&cmds[0][..at]).unwrap().to_owned();
    (keys, cmds[0][at + 1..].to_vec())
}

proptest! {
    /// Whatever the picture, its cells and how large it is shown, the
    /// files hold the pixels the direct transmissions carry, tile for
    /// tile, under the same image and placement.
    #[test]
    fn any_picture_sent_through_files_reads_as_sent_directly(
        w in 1u32..60,
        h in 1u32..60,
        seed in any::<u64>(),
        cell in (1u16..5, 1u16..5),
        larger in (1u32..4, 1u32..4),
    ) {
        let img = image(w, h, noise(w * h * 4, seed));
        let shown = (w * larger.0, h * larger.1);
        let cols =
            u16::try_from(shown.0.div_ceil(u32::from(cell.0))).unwrap();
        let rows = shown.1.div_ceil(u32::from(cell.1));
        let direct = KittyImage::scaled(9, &img, shown, cell, cols, rows);
        let mut written = Written::default();
        let mut write = |px: &RawPixels<'_>| written.write(px);
        let transfer = Transfer::Files(&mut write);
        let files =
            KittyImage::scaled_by(9, &img, shown, cell, cols, rows, transfer);
        let (direct, files) = match (direct, files) {
            (Ok(direct), Ok(files)) => (direct, files),
            (Err(e), Err(SendError::Kitty(f))) => {
                prop_assert_eq!(e, f);
                return Ok(());
            }
            _ => panic!("both or neither"),
        };
        let sent: Vec<&[u8]> = direct.transmit().collect();
        prop_assert_eq!(sent.len(), written.pixels.len());
        let by_files: Vec<&[u8]> = files.transmit().collect();
        for (i, send) in sent.iter().enumerate() {
            let (keys, pixels, _) = read_back(send);
            prop_assert_eq!(&pixels, &written.pixels[i]);
            let (file_keys, _) = one_command(by_files[i]);
            for k in ["a", "U", "f", "s", "v", "i", "c", "r"] {
                prop_assert_eq!(
                    key(&keys, k),
                    key(&file_keys, k),
                    "tile {} key {}",
                    i,
                    k
                );
            }
        }
    }
}

#[test]
fn a_picture_of_one_tile_is_placed_anew_over_other_cells_keeping_its_pixels()
{
    // 100×50 px in cells of 10×20 px: 10 columns by 3 rows, image 7.
    let img = image(100, 50, noise(100 * 50 * 4, 3));
    let kitty = KittyImage::new(7, &img, (10, 20), 10, 3).unwrap();
    assert_eq!(kitty.cells(), (10, 3));
    // Its placements go, its pixels stay, and one is made over 13 by 4
    // cells, which the terminal fits the pixels into.
    let replaced = kitty.replaced(13, 4).expect("one tile");
    assert_eq!(
        &*replaced,
        b"\x1b_Ga=d,d=i,i=7,q=2\x1b\\\x1b_Ga=p,U=1,i=7,c=13,r=4,q=2\x1b\\"
    );
    // Through tmux, each command goes through on its own.
    let tmux = KittyImage::new(7, &img, (10, 20), 10, 3)
        .unwrap()
        .through_tmux();
    let wrapped = tmux.replaced(13, 4).unwrap();
    assert_eq!(*wrapped, *tmux_wrap(&replaced));
}

#[test]
fn a_picture_prepared_to_be_sent_later_writes_nothing_until_then() {
    // Prepared now, its cells drawn as any other's; its files are written
    // only when it is to be sent, holding what a picture sent through files
    // at once holds.
    let img = tall_image();
    let mut written = Written::default();
    let at_once = {
        let mut write = |px: &RawPixels<'_>| written.write(px);
        let files = Transfer::Files(&mut write);
        KittyImage::scaled_by(
            100,
            &img,
            (1200, 2700),
            (3, 5),
            400,
            540,
            files,
        )
        .unwrap()
    };
    let later = KittyImage::scaled_by(
        100,
        &img,
        (1200, 2700),
        (3, 5),
        400,
        540,
        Transfer::Later,
    )
    .unwrap();
    assert!(
        later.transmit().all(<[u8]>::is_empty),
        "nothing to send yet"
    );
    assert_eq!(later.cell(300, 297), at_once.cell(300, 297));
    assert_eq!(later.delete(), at_once.delete());
    let mut then = Written::default();
    let sent = later
        .transmissions_through_files(&img, &mut |px: &RawPixels<'_>| {
            then.write(px)
        })
        .unwrap();
    assert_eq!(then.pixels, written.pixels);
    let first: Vec<&[u8]> = at_once.transmit().collect();
    assert_eq!(sent.iter().map(|s| &**s).collect::<Vec<_>>(), first);
}

#[test]
fn what_cannot_be_sent_is_refused() {
    let img = image(2, 2, vec![0; 16]);
    assert_eq!(kitty_transmit(0, &img, 1, 1), Err(KittyError::BadId));
    assert_eq!(
        kitty_transmit(0x100_0000, &img, 1, 1),
        Err(KittyError::BadId)
    );
    assert_eq!(kitty_transmit(1, &img, 0, 1), Err(KittyError::Empty));
    let short = RgbaImage {
        width: 2,
        height: 2,
        pixels: vec![0; 15],
    };
    assert_eq!(
        kitty_transmit(1, &short, 1, 1),
        Err(KittyError::PixelLength)
    );
    assert_eq!(
        KittyImage::new(1, &img, (0, 1), 2, 2).err(),
        Some(KittyError::Empty)
    );

    // A file's path goes in one command: 3072 bytes are 4096 in base64,
    // the most; one more byte is refused.
    let img = image(4, 4, vec![9; 64]);
    let fits = vec![b'a'; 3072];
    let mut write = |_: &RawPixels<'_>| Ok(fits.clone());
    let transfer = Transfer::Files(&mut write);
    let kitty =
        KittyImage::scaled_by(1, &img, (4, 4), (4, 4), 1, 1, transfer)
            .unwrap();
    let (_, payload) = one_command(kitty.transmit().next().unwrap());
    assert_eq!(payload.len(), 4096);
    let long = vec![b'a'; 3073];
    let mut write = |_: &RawPixels<'_>| Ok(long.clone());
    let transfer = Transfer::Files(&mut write);
    match KittyImage::scaled_by(1, &img, (4, 4), (4, 4), 1, 1, transfer) {
        Err(SendError::Io(e)) => {
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput)
        }
        other => panic!("{:?}", other.map(|_| ())),
    }
}

#[test]
fn a_moving_picture_s_frames_follow_it_and_play_as_often_as_the_file_says() {
    // 5×3 px in cells of 2×2 px: 3 columns by 2 rows, each frame sent as
    // the picture is, padded with clear pixels to the 6×4 px of its cells.
    let first = image(5, 3, [255, 0, 0, 255].repeat(15));
    let second = image(5, 3, noise(5 * 3 * 4, 7));
    let kitty = KittyImage::new(5, &first, (2, 2), 3, 2).unwrap();
    let frames = [
        (&first, 40, "a=f,r=1,i=5,f=32,s=6,v=4,o=z,X=1,z=40,q=2"),
        (&second, 120, "a=f,i=5,f=32,s=6,v=4,o=z,X=1,z=120,q=2"),
    ];
    for (n, (img, delay_ms, want)) in (0..).zip(frames) {
        let frame = AnimationFrame {
            image: img.clone(),
            delay_ms,
        };
        let (keys, pixels, _) = read_back(&kitty.frame(n, &frame).unwrap());
        assert_eq!(keys, want);
        let padded: Vec<u8> = (0..4)
            .flat_map(|y| (0..6).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                match (x < 5 && y < 3).then_some(((y * 5 + x) * 4) as usize) {
                    Some(at) => img.pixels[at..at + 4].to_vec(),
                    None => vec![0; 4],
                }
            })
            .collect();
        assert_eq!(pixels, padded, "frame {n}");
    }
    // kitty counts plays one up: 1 is for ever, n + 1 is n times.
    assert_eq!(
        kitty.play(Loops::Forever),
        b"\x1b_Ga=a,i=5,s=3,v=1,q=2\x1b\\"
    );
    assert_eq!(
        kitty.play(Loops::Times(NonZeroU32::MIN)),
        b"\x1b_Ga=a,i=5,s=3,v=2,q=2\x1b\\"
    );
    assert_eq!(kitty.stop_at(3), b"\x1b_Ga=a,i=5,s=1,c=3,q=2\x1b\\");
    let through = KittyImage::new(5, &first, (2, 2), 3, 2)
        .unwrap()
        .through_tmux();
    assert_eq!(through.stop_at(3), tmux_wrap(&kitty.stop_at(3)));
}

// ---- what a terminal takes ----

/// The size of each tile's pixels, as its file is asked for.
fn tile_sizes(
    img: &RgbaImage,
    shown: (u32, u32),
    cell: (u16, u16),
    cols: u16,
    rows: u32,
) -> (KittyImage, Vec<(u32, u32)>) {
    let mut sizes = Vec::new();
    let mut write = |px: &RawPixels<'_>| {
        sizes.push(px.size());
        Ok(b"/f".to_vec())
    };
    let kitty = KittyImage::scaled_by(
        1,
        img,
        shown,
        cell,
        cols,
        rows,
        Transfer::Files(&mut write),
    )
    .unwrap();
    (kitty, sizes)
}

/// The most pixels a picture of the tiling test is drawn with: enough for
/// several tiles each way once it shows larger, few enough to allocate.
const MOST_DRAWN: u64 = 4_000_000;

/// A drawing of `wanted` (width, height) pixels made smaller, a whole
/// number of times, until it has no more than [`MOST_DRAWN`] pixels.
fn within_most_drawn(wanted: (u32, u32)) -> (u32, u32) {
    let at = |k: u32| ((wanted.0 / k).max(1), (wanted.1 / k).max(1));
    let pixels = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let k = (1..).find(|&k| pixels(at(k)) <= MOST_DRAWN).unwrap();
    at(k)
}

proptest! {
    /// Whatever the cells, the picture and how much larger it shows, no
    /// tile is wider or taller than 10,000 px, there are as many tiles as
    /// `ids_for` says, their bytes add up to `stored_bytes`, and every
    /// cell names the tile holding it, across rows of tiles as along them.
    #[test]
    fn no_tile_passes_ten_thousand_pixels_and_every_cell_names_its_own(
        cell in (1u16..60, 1u16..80),
        cols in 1u16..900,
        rows in 1u32..900,
        // The picture as a share of what shows, in hundredths, before it is
        // drawn smaller to keep its pixels few.
        share in 1u32..=100,
    ) {
        let shown = (
            u32::from(cols) * u32::from(cell.0),
            rows * u32::from(cell.1),
        );
        let drawn = within_most_drawn((
            (shown.0 * share / 100).max(1),
            (shown.1 * share / 100).max(1),
        ));
        // Never touched: the files are asked for their sizes alone.
        let pixels = vec![0; drawn.0 as usize * drawn.1 as usize * 4];
        let img = image(drawn.0, drawn.1, pixels);
        let (kitty, sizes) = tile_sizes(&img, shown, cell, cols, rows);
        prop_assert!(
            sizes.iter().all(|&(w, h)| w <= 10_000 && h <= 10_000),
            "{sizes:?}"
        );
        prop_assert_eq!(MAX_SIDE_PX, 10_000);
        let ids = KittyImage::ids_for(cols, rows, cell);
        prop_assert_eq!(sizes.len(), ids as usize);
        let held: u64 = sizes
            .iter()
            .map(|&(w, h)| u64::from(w) * u64::from(h) * 4)
            .sum();
        prop_assert_eq!(held, kitty.stored_bytes());
        prop_assert_eq!(
            held,
            KittyImage::stored_bytes_for(drawn, shown, cell, cols, rows)
        );
        // The tiles lie row by row, each as large as its command says.
        let (mut x, mut y) = (0u32, 0u32);
        for send in kitty.transmit() {
            let (keys, _) = one_command(send);
            let [id, c, r] = ["i", "c", "r"]
                .map(|name| key(&keys, name).parse::<u32>().unwrap());
            let colour = Color::Rgb(0, (id >> 8) as u8, id as u8);
            for row in [y, y + r / 2, y + r - 1] {
                for col in [x, x + c / 2, x + c - 1] {
                    let got = kitty.cell(row, col as u16).1;
                    prop_assert_eq!(got, colour, "cell {},{}", row, col);
                }
            }
            x += c;
            if x == u32::from(cols) {
                (x, y) = (0, y + r);
            }
        }
        prop_assert_eq!((x, y), (0, rows));
    }
}

#[test]
fn tiles_of_tall_cells_hold_fewer_rows_than_can_be_named() {
    // Cells of 17×37 px: 10,000 px hold 588 columns, of which 297 can be
    // named, and 270 rows. A tile of 270 rows is 9,990 px tall.
    assert_eq!(KittyImage::tile_cells((17, 37)), (297, 270));
    // Cells of 10×20 px leave all 297 either way; a cell past 10,000 px
    // still gets a tile of one.
    assert_eq!(KittyImage::tile_cells((10, 20)), (297, 297));
    assert_eq!(KittyImage::tile_cells((20_000, 100)), (1, 100));
    // 10,032 px square: 591 columns (590 are 10,030 px) and 272 rows (271
    // are 10,027 px), two tiles across and two down.
    assert_eq!(KittyImage::ids_for(591, 272, (17, 37)), 4);
    let img = image(10_032, 10_032, vec![0; 10_032 * 10_032 * 4]);
    let (kitty, sizes) =
        tile_sizes(&img, (10_032, 10_032), (17, 37), 591, 272);
    // 297 columns are 5,049 px and the other 294 are 4,998; 270 rows are
    // 9,990 px and the other 2 are 74.
    assert_eq!(sizes, [(5049, 9990), (4998, 9990), (5049, 74), (4998, 74)]);
    // 10,047 × 10,064 px of cells, four bytes each.
    assert_eq!(kitty.stored_bytes(), 404_452_032);
    assert_eq!(
        KittyImage::stored_bytes_for(
            (10_032, 10_032),
            (10_032, 10_032),
            (17, 37),
            591,
            272
        ),
        404_452_032
    );
}

#[test]
fn the_store_question_is_a_blank_picture_of_exactly_its_size() {
    // 10,000 × 8,000 px of RGBA: 320,000,000 bytes, every one zero, read
    // a piece at a time (the decoder checks the Adler-32 at the end).
    let q = kitty_store_query(42, (10_000, 8_000));
    let (keys, compressed, sizes) = payload(&q);
    assert_eq!(key(&keys, "a"), "t");
    assert_eq!(key(&keys, "f"), "32");
    assert_eq!(key(&keys, "o"), "z");
    assert_eq!(key(&keys, "i"), "42");
    assert_eq!(key(&keys, "q"), "0");
    assert_eq!((key(&keys, "s"), key(&keys, "v")), ("10000", "8000"));
    let mut z = ZlibDecoder::new(&compressed[..]);
    let (mut piece, zeros) = (vec![0; 64 << 10], vec![0; 64 << 10]);
    let mut len: u64 = 0;
    loop {
        let read = z.read(&mut piece).expect("valid zlib");
        if read == 0 {
            break;
        }
        assert!(piece[..read] == zeros[..read], "not zeros near {len}");
        len += read as u64;
    }
    assert_eq!(len, 320_000_000);
    assert!(sizes.iter().all(|&n| n <= 4096));
    // A size that is no whole number of the repeated piece.
    let (_, back, _) = read_back(&kitty_store_query(7, (333, 77)));
    assert_eq!(back.len(), 333 * 77 * 4);
    assert!(back.iter().all(|&b| b == 0));
}

#[test]
fn a_tile_sent_directly_asks_for_errors_only() {
    // q=1: the terminal says nothing for OK, and names a refusal.
    let img = image(20, 40, noise(20 * 40 * 4, 3));
    let kitty = KittyImage::new(3, &img, (10, 20), 2, 2).unwrap();
    let (keys, _, _) = read_back(kitty.transmit().next().unwrap());
    assert_eq!(key(&keys, "q"), "1");
    let (keys, _, _) = read_back(&kitty_transmit(3, &img, 2, 2).unwrap());
    assert_eq!(key(&keys, "q"), "1");
}
