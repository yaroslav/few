//! Images: kitty placeholder cells once a worker decoded the picture,
//! iTerm2's and sixel pictures drawn over the cells they own, the note
//! where the terminal shows no images, failures, the status row, and
//! effects that must not touch an image's cells.

use few_graphics::Protocol;
use few_term::Picture;
use ratatui_core::buffer::Cell;

use super::super::{DisplayScale, Graphics};
use super::anim::{fake_clock, now, tick};
use super::*;
use crate::test_image::{TestImage, image_view};

/// The first diacritics of kitty's table: the one at index `n` names row
/// or column `n` of an image.
const DIACRITICS: [char; 30] = [
    '\u{0305}', '\u{030D}', '\u{030E}', '\u{0310}', '\u{0312}', '\u{033D}',
    '\u{033E}', '\u{033F}', '\u{0346}', '\u{034A}', '\u{034B}', '\u{034C}',
    '\u{0350}', '\u{0351}', '\u{0352}', '\u{0357}', '\u{035B}', '\u{0363}',
    '\u{0364}', '\u{0365}', '\u{0366}', '\u{0367}', '\u{0368}', '\u{0369}',
    '\u{036A}', '\u{036B}', '\u{036C}', '\u{036D}', '\u{036E}', '\u{036F}',
];

/// The placeholder cell that shows row `row`, column `col` of an image.
pub(super) fn placeholder(row: usize, col: usize) -> String {
    format!("\u{10EEEE}{}{}", DIACRITICS[row], DIACRITICS[col])
}

/// `pic.png`, `size` pixels.
pub(super) fn picture(size: (u32, u32)) -> (Arc<TestImage>, FileView) {
    let image = TestImage::new(size);
    (image.clone(), image_view("pic.png", image))
}

/// 10×20 px cells, in a terminal that shows images as `protocol` does.
pub(super) fn shown_with(protocol: Option<Protocol>, a: App) -> App {
    drawn_as(Graphics::Known(protocol), a)
}

/// 10×20 px cells, images drawn as `graphics` says.
pub(super) fn drawn_as(graphics: Graphics, mut a: App) -> App {
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(graphics);
    a
}

/// `files` at `w`×`h`, in a kitty terminal with 10×20 px cells.
pub(super) fn kitty_app(files: Vec<FileView>, (w, h): (u16, u16)) -> App {
    let app = App::new(files, opts_for(Preset::Default), (w, h));
    shown_with(Some(Protocol::Kitty), app)
}

/// Decodes what the last frame asked for, as a worker does, and hands the
/// result in.
pub(super) fn decode(a: &mut App) {
    let job = a.take_decode().expect("a decode was asked for");
    feed(a, [job.run()]);
}

/// The commands of `f`'s graphics.
pub(super) fn graphics(f: &Frame) -> Vec<&[u8]> {
    f.graphics.iter().map(|g| &*g.bytes).collect()
}

pub(super) fn starts(bytes: &[u8], prefix: &str) -> bool {
    bytes.starts_with(prefix.as_bytes())
}

/// The cells of `f` that are placeholders.
pub(super) fn image_cells(f: &Frame) -> Vec<&Cell> {
    f.buf
        .content
        .iter()
        .filter(|c| c.symbol().starts_with('\u{10EEEE}'))
        .collect()
}

/// Content rows that show nothing.
pub(super) fn blank_rows(f: &Frame) -> bool {
    (0..f.height() - 1).all(|y| row_text(f, y).trim().is_empty())
}

/// A 100×3000 px picture on a display of scale 2: 200×6000 px shown, 300
/// rows of 20 px; 9 on screen, so the end shows rows 291 to 299.
fn end_of_tall(a: &mut App) -> (u32, String) {
    let f = frame(a);
    let top = a.files[a.current].viewport.top().offset;
    (top, row_text(&f, 9))
}

#[test]
fn a_start_command_sees_the_display_scale() {
    // `+G`: the end is found with the image laid out at the display's
    // scale, not at the one guessed from the cells (1, so 150 rows).
    let (_, view) = picture((100, 3000));
    let opts = Options {
        start: vec![StartCmd::End],
        ..opts_for(Preset::Default)
    };
    let mut a = shown_with(
        Some(Protocol::Kitty),
        App::new(vec![view], opts, (40, 10)),
    );
    a.set_display_scale(DisplayScale::Asking(std::thread::spawn(|| Some(2))));
    a.start_commands(&mut Vec::new());
    let (top, status) = end_of_tall(&mut a);
    assert_eq!(top, 291);
    assert!(status.contains("100%"), "{status:?}");
}

#[test]
fn keys_before_an_images_first_frame_see_the_display_scale() {
    // Text first: the display is asked when the image is about to be laid
    // out, even by a key handled before its first frame.
    let text = file_over("a.txt", mem(&["text"]), true);
    let (_, view) = picture((100, 3000));
    let mut a = kitty_app(vec![text, view], (40, 10));
    a.set_display_scale(DisplayScale::OnFirstImage(Box::new(|| Some(2))));
    frame(&mut a);
    press(&mut a, ":nG");
    let (top, status) = end_of_tall(&mut a);
    assert_eq!(top, 291);
    assert!(status.contains("100%"), "{status:?}");
}

/// Each line a frame's text rows show: its row, column and text.
type Lines<'a> = &'a [(u16, usize, &'a str)];

/// Asserts that the text rows of `f` (all but the status row) show `lines`
/// and nothing else.
fn shows_lines(f: &Frame, lines: Lines, what: &str) {
    for y in 0..f.height() - 1 {
        let want = lines
            .iter()
            .find(|(row, ..)| *row == y)
            .map_or(String::new(), |(_, x, text)| {
                format!("{}{text}", " ".repeat(*x))
            });
        assert_eq!(row_text(f, y).trim_end(), want, "{what}: row {y}");
    }
}

#[test]
fn no_protocol_shows_the_note() {
    const CANT: &str = "This terminal can't show images.";
    /// The window, the image's size, and the note.
    type Case<'a> = ((u16, u16), (u32, u32), Lines<'a>);
    // Centred in its box, in the text's width.
    let rows: [Case; 2] = [
        // 3 rows: the note fills them.
        (
            (40, 10),
            (100, 50),
            &[(0, 16, "pic.png"), (1, 12, "PNG · 100×50 px"), (2, 4, CANT)],
        ),
        // Shorter boxes keep the lines that matter most: that it can't be
        // shown, then what it is.
        ((40, 10), (100, 20), &[(0, 4, CANT)]),
    ];
    for (window, size, lines) in rows {
        let (_, view) = picture(size);
        let mut a = shown_with(
            None,
            App::new(vec![view], opts_for(Preset::Default), window),
        );
        let f = frame(&mut a);
        assert!(a.take_decode().is_none(), "nothing to decode");
        assert!(f.graphics.is_empty() && image_cells(&f).is_empty());
        shows_lines(&f, lines, &format!("{size:?}"));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    /// Whatever the picture's size, the window's, the cells' and the
    /// display's scale, a picture the terminal can't show is all on screen
    /// from the first frame, so no key moves it.
    #[test]
    fn a_picture_that_isnt_drawn_never_scrolls(
        size in (1u32..=16_384, 1u32..=16_384),
        window in (1u16..=200, 2u16..=60),
        cell_px in proptest::option::of((1u16..=40, 1u16..=80)),
        scale in 1u8..=3,
    ) {
        let (_, view) = picture(size);
        let mut a = App::new(vec![view], opts_for(Preset::Default), window);
        a.set_graphics(Graphics::Known(None));
        a.set_cell_px(cell_px);
        a.set_display_scale(DisplayScale::Known(Some(scale)));
        frame(&mut a);
        proptest::prop_assert_eq!(a.take_progress(), Some(Progress::Clear));
        let top = a.files[0].viewport.top();
        for keys in ["G", " ", "j"] {
            press(&mut a, keys);
            frame(&mut a);
            proptest::prop_assert_eq!(a.files[0].viewport.top(), top);
            proptest::prop_assert_eq!(a.take_progress(), None);
        }
    }
}

// ---- asking the terminal ----

/// `pic.png`, 100×50 px, in 10×20 px cells, its terminal asked how it
/// draws images; on the fake clock.
pub(super) fn asking(graphics: Graphics) -> App {
    let (_, view) = picture((100, 50));
    let mut a = drawn_as(
        graphics,
        App::new(vec![view], opts_for(Preset::Default), (40, 10)),
    );
    fake_clock(&mut a);
    a
}

pub(super) fn reply(r: Reply) -> AppEvent {
    AppEvent::Input(Input::Reply(r))
}

/// kitty's yes to the query.
fn kitty_ok() -> AppEvent {
    reply(Reply::KittyGraphics(b"i=31;OK".to_vec()))
}

/// The terminal's primary device attributes.
pub(super) fn attributes(codes: &[u16]) -> AppEvent {
    reply(Reply::DeviceAttributes(codes.to_vec()))
}

/// The terminal's name and version (XTVERSION).
pub(super) fn named(name: &str) -> AppEvent {
    reply(Reply::XtVersion(name.to_owned()))
}

const KITTY: &str = "kitty(0.35.2)";
const GHOSTTY: &str = "ghostty 1.1.3";
const ITERM2: &str = "iTerm2 3.5.14";
const NOTE: &str = "This terminal can't show images.";

/// What happens while the terminal is asked: an answer comes, or time
/// passes (milliseconds).
pub(super) enum Step {
    Says(AppEvent),
    After(u64),
}

/// Takes `steps` in, on the fake clock.
pub(super) fn take(a: &mut App, steps: Vec<Step>) {
    for step in steps {
        match step {
            Step::Says(event) => {
                feed(a, [event]);
            }
            Step::After(ms) => tick(a, now() + Duration::from_millis(ms)),
        }
    }
}

#[test]
fn the_terminals_answers_decide_how_images_are_drawn() {
    use Step::{After, Says};
    #[derive(Debug, PartialEq)]
    enum Drawn {
        Kitty,
        Iterm2,
        Sixel,
        Note,
        Blank,
    }
    let error = || reply(Reply::KittyGraphics(b"i=31;EINVAL:bad".to_vec()));
    // (how few starts, what happens, how the image is drawn, whether
    // the attributes listed sixel).
    let rows: Vec<(Graphics, Vec<Step>, Drawn, bool)> = vec![
        // A terminal that says yes to kitty's query draws placeholders:
        // kitty, and one that few has never heard of (Rex's answers, word for
        // word).
        (
            Graphics::Ask,
            vec![Says(named(KITTY)), Says(kitty_ok())],
            Drawn::Kitty,
            false,
        ),
        (
            Graphics::Ask,
            vec![
                Says(named("rex 0.0.1793377904-ge6592f")),
                Says(kitty_ok()),
                Says(attributes(&[62, 22])),
            ],
            Drawn::Kitty,
            false,
        ),
        // The terminals known to say yes without drawing placeholders are
        // the only ones told by name. Konsole's and zellij's yes counts for
        // nothing, and the attributes decide: sixel when they list it,
        // else none (zellij 0.45.1's answers, word for word).
        (
            Graphics::Ask,
            vec![
                Says(named("Konsole 23.08.5")),
                Says(kitty_ok()),
                Says(attributes(&[62, 1, 4])),
            ],
            Drawn::Sixel,
            true,
        ),
        (
            Graphics::Ask,
            vec![
                Says(named("Zellij(4501)")),
                Says(kitty_ok()),
                Says(attributes(&[62, 52])),
            ],
            Drawn::Note,
            false,
        ),
        // A yes from a terminal that gives no name counts too: answers
        // come in order, so no name is coming.
        (Graphics::Ask, vec![Says(kitty_ok())], Drawn::Kitty, false),
        // WezTerm says yes without drawing placeholders too: its name
        // sends it iTerm2's pictures, whatever it answers kitty, whenever
        // it comes.
        (
            Graphics::Ask,
            vec![
                Says(named("WezTerm 20240203-110809-5046fc22")),
                Says(kitty_ok()),
            ],
            Drawn::Iterm2,
            false,
        ),
        // Any other name decides nothing: iTerm2 3.7 draws kitty's
        // placeholders because it says yes, an older one says no and its
        // attributes decide, and a name with no yes is no picture.
        (
            Graphics::Ask,
            vec![
                Says(named("iTerm2 3.7.3")),
                Says(kitty_ok()),
                Says(attributes(&[62])),
            ],
            Drawn::Kitty,
            false,
        ),
        (
            Graphics::Ask,
            vec![Says(named(ITERM2)), Says(attributes(&[62, 4]))],
            Drawn::Sixel,
            true,
        ),
        (
            Graphics::Ask,
            vec![Says(named(GHOSTTY)), Says(attributes(&[62]))],
            Drawn::Note,
            false,
        ),
        // The attributes come last: with nothing decided before them, they
        // decide at once: sixel when they list it (foot, xterm), else none.
        (
            Graphics::Ask,
            vec![Says(attributes(&[62, 22]))],
            Drawn::Note,
            false,
        ),
        (
            Graphics::Ask,
            vec![Says(attributes(&[64, 4]))],
            Drawn::Sixel,
            true,
        ),
        // Late, they still count (a slow link); kitty's yes still beats
        // them.
        (
            Graphics::Ask,
            vec![After(100), Says(attributes(&[62, 4]))],
            Drawn::Sixel,
            true,
        ),
        (
            Graphics::Ask,
            vec![
                Says(attributes(&[62, 4])),
                Says(named(KITTY)),
                Says(kitty_ok()),
            ],
            Drawn::Kitty,
            true,
        ),
        // The first code is the terminal's class, not an attribute.
        (
            Graphics::Ask,
            vec![Says(attributes(&[4, 6]))],
            Drawn::Note,
            false,
        ),
        (
            Graphics::Ask,
            vec![Says(named(KITTY)), Says(error()), Says(attributes(&[62]))],
            Drawn::Note,
            false,
        ),
        // No answer: blank for up to 100 ms, then the note.
        (Graphics::Ask, vec![After(99)], Drawn::Blank, false),
        (Graphics::Ask, vec![After(100)], Drawn::Note, false),
        // A yes that comes late still counts (a slow link), by the same
        // rule.
        (
            Graphics::Ask,
            vec![Says(named(KITTY)), After(100), Says(kitty_ok())],
            Drawn::Kitty,
            false,
        ),
        // Answers nobody asked for change nothing.
        (
            Graphics::Known(None),
            vec![Says(named(KITTY)), Says(kitty_ok())],
            Drawn::Note,
            false,
        ),
    ];
    for (i, (graphics, steps, want, sixel)) in rows.into_iter().enumerate() {
        let mut a = asking(graphics);
        frame(&mut a);
        take(&mut a, steps);
        let f = frame(&mut a);
        let drawn = if let Some(job) = a.take_decode() {
            match job.protocol {
                Protocol::Kitty => Drawn::Kitty,
                Protocol::Iterm2 => Drawn::Iterm2,
                Protocol::Sixel => Drawn::Sixel,
            }
        } else if row_text(&f, 2).contains(NOTE) {
            Drawn::Note
        } else {
            assert!(blank_rows(&f), "row {i}");
            Drawn::Blank
        };
        assert_eq!(drawn, want, "row {i}");
        assert_eq!(a.terminal_lists_sixel(), sixel, "row {i}");
    }
}

#[test]
fn sixel_is_drawn_only_at_a_cell_size_the_terminal_told() {
    use Step::{After, Says};
    // The terminal paints sixel pixels as they are: drawn at a guessed
    // cell size, a picture would overrun its place, and one reaching the
    // bottom row makes the terminal scroll.
    const NO_SIZE: &str = "This terminal didn't tell its cell size, so few \
                           can't draw images.";
    const ASKED: &[u8] = b"\x1b[16t";
    let cell = |w, h| Says(reply(Reply::CellSize { w, h }));
    #[derive(Debug, PartialEq)]
    enum Shows {
        /// Decoded for this protocol, so many columns by rows.
        Decoded(Protocol, u16, u32),
        Note(&'static str),
        Blank,
    }
    // (how few starts, what it asks first, what happens, what the
    // image's place shows). 100×50 px: in 9×18 px cells 12 columns by 3
    // rows, in the 8×16 px guessed 13 by 4.
    let all: &[u8] =
        b"\x1b[>q\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[16t\x1b[c";
    let rows: Vec<(Graphics, &[u8], Vec<Step>, Shows)> = vec![
        // Told sixel and not the cell size: only that is asked, and the
        // place is blank meanwhile, 100 ms at most.
        (Graphics::Known(SIXEL), ASKED, vec![], Shows::Blank),
        (Graphics::Known(SIXEL), ASKED, vec![After(99)], Shows::Blank),
        (
            Graphics::Known(SIXEL),
            ASKED,
            vec![After(100)],
            Shows::Note(NO_SIZE),
        ),
        (
            Graphics::Known(SIXEL),
            ASKED,
            vec![cell(9, 18)],
            Shows::Decoded(Protocol::Sixel, 12, 3),
        ),
        // A late answer still counts.
        (
            Graphics::Known(SIXEL),
            ASKED,
            vec![After(100), cell(9, 18)],
            Shows::Decoded(Protocol::Sixel, 12, 3),
        ),
        // Asked everything, the cell size comes before the attributes:
        // attributes that list sixel with no size before them mean none
        // is coming.
        (
            Graphics::Ask,
            all,
            vec![cell(9, 18), Says(attributes(&[62, 4]))],
            Shows::Decoded(Protocol::Sixel, 12, 3),
        ),
        (
            Graphics::Ask,
            all,
            vec![Says(attributes(&[62, 4]))],
            Shows::Note(NO_SIZE),
        ),
        // kitty's pictures fit the cells they are given: drawn at once at
        // the guess.
        (
            Graphics::Known(Some(Protocol::Kitty)),
            b"",
            vec![],
            Shows::Decoded(Protocol::Kitty, 13, 4),
        ),
    ];
    for (i, (graphics, asked, steps, want)) in rows.into_iter().enumerate() {
        let (_, view) = picture((100, 50));
        let mut a = App::new(vec![view], opts_for(Preset::Default), (80, 10));
        a.set_cell_px(None);
        a.set_graphics(graphics);
        fake_clock(&mut a);
        frame(&mut a);
        assert_eq!(a.take_probe().unwrap_or_default(), asked, "row {i}");
        let first = a.take_decode();
        take(&mut a, steps);
        let f = frame(&mut a);
        let shows = match first.or_else(|| a.take_decode()) {
            Some(job) => {
                Shows::Decoded(job.protocol, job.fit.cols, job.fit.rows)
            }
            None if row_text(&f, 2).contains(NO_SIZE) => Shows::Note(NO_SIZE),
            None => {
                assert!(blank_rows(&f), "row {i}");
                Shows::Blank
            }
        };
        assert_eq!(shows, want, "row {i}");
    }
}

// ---- iTerm2's inline images ----

/// The one picture `f` shows over its cells.
pub(super) fn shown_picture(f: &Frame) -> &Picture {
    match &f.pictures[..] {
        [one] => one,
        other => panic!("not one picture: {other:?}"),
    }
}

// ---- sixel ----

/// Sixel graphics.
const SIXEL: Option<Protocol> = Some(Protocol::Sixel);

// ---- refusals ----

/// The terminal answers an error about kitty image `id`.
pub(super) fn refusal(id: u32, message: &str) -> AppEvent {
    reply(Reply::KittyGraphics(
        format!("i={id};{message}").into_bytes(),
    ))
}

/// Whether one of `f`'s text rows says `said`, and nothing else.
pub(super) fn says(f: &Frame, said: &str) -> bool {
    (0..f.height() - 1).any(|y| row_text(f, y).trim() == said)
}

#[test]
fn a_picture_the_terminal_refuses_says_why_in_its_place() {
    use super::pages::ids_drawn;
    // 100×50 px in 10×20 px cells: 10 columns by 3 rows, one image.
    let (image, view) = picture((100, 50));
    let mut a = kitty_app(vec![view], (80, 10));
    frame(&mut a);
    decode(&mut a);
    let f = frame(&mut a);
    let ids = ids_drawn(&f);
    assert_eq!(ids.len(), 1, "{ids:?}");
    let id = *ids.first().unwrap();

    // An error about an image nothing holds changes nothing.
    feed(&mut a, [refusal(id + 100, "ENOENT: no such image")]);
    let f = frame(&mut a);
    assert_eq!(ids_drawn(&f), ids);
    assert!(f.graphics.is_empty());
    assert_eq!(a.message(), None);

    // Refused: its place says why, its tiles go, and it is said once.
    feed(&mut a, [refusal(id, "ENOMEM: out of memory")]);
    let f = frame(&mut a);
    let why = "the terminal refused it (ENOMEM: out of memory)";
    assert!(says(&f, &format!("[image: pic.png — {why}]")));
    assert!(ids_drawn(&f).is_empty());
    let deleted = format!("\x1b_Ga=d,d=I,i={id},");
    assert!(graphics(&f).iter().any(|g| starts(g, &deleted)));
    assert_eq!(a.message(), Some(&*format!("Can't show pic.png: {why}")));
    assert!(a.take_decode().is_none(), "drawn again");
    assert_eq!(image.renders(), 1);
    press(&mut a, "j");
    let f = frame(&mut a);
    assert!(says(&f, &format!("[image: pic.png — {why}]")));
    assert_eq!(a.message(), None);
    assert!(f.graphics.is_empty());

    // Refused while it shows on as the size `+` asked is drawn: it goes,
    // why is said, and the size asked shows once drawn.
    let (_, view) = picture((100, 50));
    let mut a = kitty_app(vec![view], (80, 10));
    frame(&mut a);
    decode(&mut a);
    let ids = ids_drawn(&frame(&mut a));
    let id = *ids.first().unwrap();
    press(&mut a, "+");
    assert_eq!(ids_drawn(&frame(&mut a)), ids, "it shows on");
    feed(&mut a, [refusal(id, "ENOMEM: out of memory")]);
    let f = frame(&mut a);
    assert!(ids_drawn(&f).is_empty());
    assert!(graphics(&f).iter().any(|g| starts(g, &deleted)));
    assert_eq!(a.message(), Some(&*format!("Can't show pic.png: {why}")));
    decode(&mut a);
    let now = ids_drawn(&frame(&mut a));
    assert_eq!(now.len(), 1, "{now:?}");
    assert!(!now.contains(&id));
}
