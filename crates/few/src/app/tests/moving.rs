//! Moving pictures: kitty gets every frame and its delay once, after the
//! first frame shows, each frame a command of its own and all of them
//! capped; iTerm2's protocol gets the file itself while all of the picture
//! shows, its first frame otherwise; sixel, a picture of more than one
//! kitty tile, terminals known not to play kitty's frames and
//! `--no-animation` show the first frame only.

use few_graphics::Protocol;

use super::images::{decode, graphics, shown_with, starts};
use super::*;
use crate::test_image::{TestImage, image_view};

/// Options that let pictures move (and moves glide: no test here moves).
fn moving_opts() -> Options {
    Options {
        animation: true,
        ..opts_for(Preset::Default)
    }
}

/// `files` at `w`×`h` with `opts`, in a terminal that draws images as
/// `protocol` does, with 10×20 px cells.
fn app(
    files: Vec<FileView>,
    opts: Options,
    protocol: Protocol,
    (w, h): (u16, u16),
) -> App {
    shown_with(Some(protocol), App::new(files, opts, (w, h)))
}

/// The first frame decoded and shown: the frame that sends it.
fn first_frame_shown(a: &mut App) -> Frame {
    frame(a);
    decode(a);
    frame(a)
}

/// Whether `sent` are the commands that play image `id`'s `frames`
/// frames: each frame a command of its own, the first replacing the
/// image's pixels, then the command that plays them.
fn played(sent: &[&[u8]], id: u32, frames: usize) -> bool {
    let play = format!("\x1b_Ga=a,i={id},s=3,v=1,q=2\x1b\\");
    sent.len() == frames + 1
        && starts(sent[0], &format!("\x1b_Ga=f,r=1,i={id},"))
        && sent[1..frames]
            .iter()
            .all(|s| starts(s, &format!("\x1b_Ga=f,i={id},")))
        && sent[frames] == play.as_bytes()
}

/// The rows inside the box drawn over the frame.
fn boxed_rows(f: &Frame) -> Vec<String> {
    (0..f.height())
        .filter_map(|y| {
            let row = row_text(f, y);
            let start = row.find('│')? + '│'.len_utf8();
            let end = row.rfind('│')?;
            (start < end).then(|| row[start..end].trim().to_owned())
        })
        .collect()
}

/// The status row of `f`, 10 rows tall.
fn status_of(f: &Frame) -> String {
    row_text(f, 9)
}

/// What a moving picture of `frames` frames of noise, `size` pixels, sends
/// to kitty once its frames are read, with what kitty may take of them
/// capped at `cap` (else as it is): the graphics, the status row, and the
/// info box's rows.
fn kitty_sent(
    size: (u32, u32),
    frames: u32,
    cap: Option<u64>,
) -> (Vec<Vec<u8>>, String, Vec<String>) {
    let image = TestImage::moving_noise(size, frames);
    let view = image_view("pic.gif", image);
    let mut a = app(vec![view], moving_opts(), Protocol::Kitty, (130, 10));
    if let Some(cap) = cap {
        a.set_frames_cap(cap);
    }
    first_frame_shown(&mut a);
    decode(&mut a);
    let f = frame(&mut a);
    let sent = graphics(&f).into_iter().map(<[u8]>::to_vec).collect();
    press(&mut a, "=");
    (sent, status_of(&f), boxed_rows(&frame(&mut a)))
}

#[test]
fn the_frames_kitty_is_sent_are_capped_and_past_it_the_picture_shows_still() {
    // Noise compresses to nothing less. Allowed exactly what the three
    // frames' commands take, it plays; a byte less, it shows still, and
    // says so.
    let (sent, _, _) = kitty_sent((100, 50), 3, None);
    let refs: Vec<&[u8]> = sent.iter().map(Vec::as_slice).collect();
    assert!(played(&refs, 1, 3));
    let frames: u64 = sent[..3].iter().map(|s| s.len() as u64).sum();
    let (sent, status, _) = kitty_sent((100, 50), 3, Some(frames));
    assert_eq!(sent.len(), 4, "{status}");
    let (sent, status, info) = kitty_sent((100, 50), 3, Some(frames - 1));
    assert!(sent.is_empty());
    assert!(
        status.contains("PNG · 100×50 px · 3 frames, shown still · kitty"),
        "{status}"
    );
    assert!(info.contains(
        &"Image     PNG, 100×50 px, 3 frames, shown still".to_owned()
    ));
}

// ---- iTerm2's inline images ----
