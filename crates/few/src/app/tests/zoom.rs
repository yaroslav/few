//! Zooming a picture: `+` and `-` step along a browser's ladder from the
//! size it opens at, `0` goes back to it, within what the picture can be
//! drawn at, what a kitty terminal has room for, and never below one cell;
//! each file keeps its zoom, a resize keeps a percentage, and a reload
//! keeps it for a picture of the same size.

use std::collections::BTreeSet;

use few_doc::{ImageZoom, zoomed_fit};
use few_graphics::{KittyCells, Protocol};
use proptest::prelude::*;

use super::super::DisplayScale;
use super::super::images::SMALL_STORE;
use super::anim::fake_clock;
use super::files::{Dir, confirmed, files_in};
use super::images::{Step, blank_rows, graphics, reply, shown_with, take};
use super::pdf::open_path;
use super::stdin::plain_opts;
use super::{books, images, pdf, *};
use crate::app::Graphics;
use crate::picture_files::Sending;
use crate::test_image::{TestImage, image_view};

/// Options without the scrollbar, so a picture fits the whole width.
fn opts_in(preset: Preset) -> Options {
    Options {
        preset,
        ..plain_opts()
    }
}

/// `image` as `pic.png` at `size`, through `protocol` (none: the terminal
/// shows no images), with 10×20 px cells, at a scale of 1.
pub(super) fn showing(
    preset: Preset,
    protocol: Option<Protocol>,
    image: Arc<TestImage>,
    size: (u16, u16),
) -> App {
    let view = image_view("pic.png", image);
    shown_with(protocol, App::new(vec![view], opts_in(preset), size))
}

/// `image` in a kitty terminal.
pub(super) fn kitty(image: Arc<TestImage>, size: (u16, u16)) -> App {
    showing(Preset::Default, Some(Protocol::Kitty), image, size)
}

/// The zoom the current file asks for.
fn zoom_of(a: &App) -> ImageZoom {
    a.files[a.current].image.zoom()
}

// ---- the size shown stays until the size asked is drawn ----

/// The placeholder cells of `f`: where each is, what it shows, and the
/// colour that names its image.
fn placed(f: &Frame) -> Vec<((u16, u16), String, Color)> {
    let (w, h) = (f.width(), f.height());
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter_map(|(x, y)| {
            let cell = f.buf.cell((x, y)).unwrap();
            let symbol = cell.symbol();
            symbol
                .starts_with('\u{10EEEE}')
                .then(|| ((x, y), symbol.to_owned(), cell.fg))
        })
        .collect()
}

// ---- kitty shows a zoom at once, the picture it holds placed anew ----

/// A kitty command in a frame's graphics, as far as what the terminal
/// holds and how it places it go.
#[derive(Debug)]
enum Kitty {
    /// `a=T`: image `id` sent, placed over `over` cells.
    Sent { id: u8, over: (u16, u32) },
    /// `a=d,d=I`: image `id` deleted.
    Deleted(u8),
    /// `a=d,d=i`: image `id`'s placements deleted, its pixels kept.
    Unplaced(u8),
    /// `a=p`: image `id` placed over `over` cells.
    Placed { id: u8, over: (u16, u32) },
}

/// The kitty commands in `f`'s graphics, in order; the chunks that carry
/// the rest of a transmission left out.
fn kitty_commands(f: &Frame) -> Vec<Kitty> {
    let mut out = Vec::new();
    for g in graphics(f) {
        let text = String::from_utf8_lossy(g);
        for command in text.split("\x1b_G").skip(1) {
            let keys = command.split([';', '\x1b']).next().unwrap();
            let key = |name: &str| {
                keys.split(',')
                    .find_map(|k| k.strip_prefix(name)?.strip_prefix('='))
            };
            let Some(action) = key("a") else {
                continue;
            };
            let number =
                |name: &str| key(name).expect(name).parse::<u32>().unwrap();
            let id = u8::try_from(number("i")).unwrap();
            let over = || (u16::try_from(number("c")).unwrap(), number("r"));
            out.push(match (action, key("d")) {
                ("T", _) => Kitty::Sent { id, over: over() },
                ("d", Some("I")) => Kitty::Deleted(id),
                ("d", Some("i")) => Kitty::Unplaced(id),
                ("p", _) => Kitty::Placed { id, over: over() },
                other => panic!("{other:?} in {command:?}"),
            });
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// However zooms, drawings that end well or fail (also in the turn of
    /// the next zoom key), and resizes that change the size it opens at
    /// interleave, the terminal holds exactly the kitty images whose cells
    /// the frame shows: each sent once while held, deleted once, no size
    /// left behind, none shown missing; and places each over the cells the
    /// screen lays the picture out in, every cell naming a cell of that
    /// placement. A picture shown stays shown but for a resize. Once every
    /// drawing is over, the size shown is the size asked.
    #[test]
    fn the_terminal_holds_exactly_the_picture_shown(
        // `+`, `-`, `0`, the drawing on its way ends well, it fails, the
        // window grows or shrinks, `+` with the drawing on its way ending
        // well in the same turn, `-` with it failing in the same turn.
        steps in proptest::collection::vec(0u8..8, 1..30),
    ) {
        // 300×100 px opens at its size in 40 columns, smaller in 25.
        let image = TestImage::new((300, 100));
        let mut a = kitty(image.clone(), (40, 10));
        // Each image the terminal holds, and the cells it places it over
        // (none between its placements' deletion and the next).
        let mut held =
            std::collections::BTreeMap::<u8, Option<(u16, u32)>>::new();
        let mut running: Option<DecodeJob> = None;
        let mut wide = true;
        let mut was_shown = false;
        let mut steps = steps;
        // Every drawing on its way ends well, at the end.
        steps.extend([3; 4]);
        for step in steps {
            // The drawing on its way ends, well or not, as an event.
            let mut ended = |fails: bool| {
                running.take().map(|job| {
                    image.fail(fails.then_some("the file is damaged"));
                    let event = job.run();
                    image.fail(None);
                    event
                })
            };
            let turn: Vec<AppEvent> = match step {
                0 => keys("+"),
                1 => keys("-"),
                2 => keys("0"),
                3 | 4 => ended(step == 4).into_iter().collect(),
                5 => {
                    wide = !wide;
                    vec![AppEvent::Resize(if wide { 40 } else { 25 }, 10)]
                }
                _ => {
                    let key = keys(if step == 6 { "+" } else { "-" });
                    key.into_iter().chain(ended(step == 7)).collect()
                }
            };
            feed(&mut a, turn);
            let f = frame(&mut a);
            if let Some(job) = a.take_decode() {
                prop_assert!(running.is_none(), "two drawings at once");
                running = Some(job);
            }
            for command in kitty_commands(&f) {
                match command {
                    Kitty::Sent { id, over } => {
                        let again = held.insert(id, Some(over)).is_some();
                        prop_assert!(!again, "{} sent again", id);
                    }
                    Kitty::Deleted(id) => {
                        prop_assert!(
                            held.remove(&id).is_some(),
                            "{} deleted, not held",
                            id
                        );
                    }
                    Kitty::Unplaced(id) => {
                        let placement = held.get_mut(&id);
                        prop_assert!(
                            placement.is_some(),
                            "{} unplaced, not held",
                            id
                        );
                        *placement.unwrap() = None;
                    }
                    Kitty::Placed { id, over } => {
                        let placement = held.get_mut(&id);
                        prop_assert!(
                            placement.is_some(),
                            "{} placed, not held",
                            id
                        );
                        *placement.unwrap() = Some(over);
                    }
                }
            }
            let cells = placed(&f);
            let shown: std::collections::BTreeSet<u8> = cells
                .iter()
                .map(|(_, _, fg)| match fg {
                    Color::Rgb(0, 0, id) => *id,
                    other => panic!("{other:?}"),
                })
                .collect();
            let held_ids: std::collections::BTreeSet<u8> =
                held.keys().copied().collect();
            prop_assert_eq!(&held_ids, &shown);
            // Placed over the cells the picture is laid out in, its cells
            // naming cells of that placement.
            let opts = a.layout_opts();
            let fit = zoomed_fit(
                (300, 100),
                (10, 20),
                opts.width,
                opts.image_scale,
                opts.image_zoom,
            );
            for (&id, &placement) in &held {
                prop_assert_eq!(
                    placement,
                    Some((fit.cols, fit.rows)),
                    "image {}",
                    id
                );
                let rows = u16::try_from(fit.rows).unwrap();
                let grid = KittyCells::new(u32::from(id), fit.cols, rows);
                let names: std::collections::HashSet<&str> = (0..rows)
                    .flat_map(|r| (0..fit.cols).map(move |c| (r, c)))
                    .map(|(r, c)| grid.symbol(r, c))
                    .collect();
                for (at, symbol, _) in &cells {
                    prop_assert!(
                        names.contains(symbol.as_str()),
                        "{:?} no cell of {}",
                        at,
                        id
                    );
                }
            }
            if was_shown && step != 5 {
                prop_assert!(
                    !shown.is_empty(),
                    "the picture went at step {}",
                    step
                );
            }
            was_shown = !shown.is_empty();
        }
        prop_assert!(running.is_none());
        let st = &a.files[0].image;
        prop_assert_eq!(st.layout_zoom(), st.zoom());
    }
}

// ---- a picture wider than the window ----

/// The size the current file's layout shows a picture of `size` at.
fn shown_at(a: &mut App, size: (u32, u32)) -> (u32, u32) {
    let opts = a.layout_opts();
    zoomed_fit(
        size,
        opts.cell_px,
        opts.width,
        opts.image_scale,
        opts.image_zoom,
    )
    .shown
}

/// The zooms `key` steps through, from where `a` is, until it is refused;
/// each with the size shown there. The first is where it starts.
fn walk(
    a: &mut App,
    key: &str,
    size: (u32, u32),
) -> Vec<(ImageZoom, (u32, u32))> {
    let mut seen = vec![(zoom_of(a), shown_at(a, size))];
    for _ in 0..40 {
        press(a, key);
        if a.message().is_some() {
            return seen;
        }
        seen.push((zoom_of(a), shown_at(a, size)));
    }
    panic!("{key} never stopped: {seen:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Whatever the picture, the window, the display and the scrollbar:
    /// `-` walks down one ladder to its foot and `+` back up the very same
    /// stops to its top, the size shown never shrinking on the way up. The
    /// fit is one stop of it, whatever its size, and every stop below it is
    /// at least a cell each way; `0` lands on it.
    #[test]
    fn zooming_walks_one_ladder_both_ways(
        w in prop_oneof![1u32..40, 1u32..6000],
        h in prop_oneof![1u32..40, 1u32..6000],
        cols in 20u16..240,
        scale in 1u8..=3,
        scrollbar in any::<bool>(),
    ) {
        let size = (w, h);
        let opts = Options {
            scrollbar,
            ..opts_in(Preset::Default)
        };
        let view = image_view("pic.png", TestImage::new(size));
        let mut a = shown_with(
            Some(Protocol::Kitty),
            App::new(vec![view], opts, (cols, 12)),
        );
        a.set_display_scale(DisplayScale::Known(Some(scale)));
        // The terminal is never asked what it holds, as no step past what
        // it is taken to hold fits a question of four bytes: steps up stop
        // there as at the picture's other limits.
        a.set_store(SMALL_STORE, (1, 1));
        let from_fit = walk(&mut a, "+", size);
        let down = walk(&mut a, "-", size);
        let up = walk(&mut a, "+", size);
        let mut back: Vec<_> = down.clone();
        back.reverse();
        prop_assert_eq!(&up, &back);
        // Climbing from the fit is the top of that ladder.
        let fit = up.iter().position(|(z, _)| *z == ImageZoom::Fit);
        prop_assert!(fit.is_some(), "{:?}", up);
        prop_assert!(up.ends_with(&from_fit), "{:?} / {:?}", up, from_fit);
        prop_assert_eq!(
            up.iter().filter(|(z, _)| *z == ImageZoom::Fit).count(),
            1
        );
        // 10×20 px cells.
        for (zoom, shown) in &up[..fit.unwrap_or(0)] {
            prop_assert!(
                shown.0 >= 10 && shown.1 >= 20,
                "{:?} at {:?}",
                shown,
                zoom
            );
        }
        let long = |(w, h): (u32, u32)| if size.0 >= size.1 { w } else { h };
        prop_assert!(
            up.windows(2).all(|s| long(s[0].1) <= long(s[1].1)),
            "{:?}",
            up
        );
        // Percentages are the ladder's, and only grow on the way up.
        let percents: Vec<u16> = up
            .iter()
            .filter_map(|(z, _)| match z {
                ImageZoom::Percent(p) => Some(*p),
                ImageZoom::Fit => None,
            })
            .collect();
        let ladder = [
            10, 25, 33, 50, 67, 75, 90, 100, 110, 125, 150, 175, 200, 250,
            300, 400, 500, 800,
        ];
        prop_assert!(
            percents.iter().all(|p| ladder.contains(p)),
            "{:?}",
            percents
        );
        prop_assert!(
            percents.windows(2).all(|p| p[0] < p[1]),
            "{:?}",
            percents
        );
        press(&mut a, "0");
        prop_assert_eq!(zoom_of(&a), ImageZoom::Fit);
    }
}

// ---- what a kitty terminal has room for ----

/// `names`, each a 300×100 px picture drawn from its vectors, as an SVG
/// is, so at the size it shows; in a kitty terminal 40×10 with 10×20 px
/// cells at a scale of 1, where each opens at its size; on the fake clock.
/// Until it is asked, the terminal is taken to hold 500,000 bytes of
/// pictures, and it is asked with a blank picture 500×600 px large,
/// 1,200,000 bytes. Nothing is drawn yet.
fn holding_little(names: &[&str]) -> App {
    holding(names, 500_000)
}

/// As [`holding_little`], the terminal taken to hold `small` bytes of
/// pictures until it is asked.
fn holding(names: &[&str], small: u64) -> App {
    let views = names
        .iter()
        .map(|name| {
            image_view(name, TestImage::drawn_from_vectors((300, 100)))
        })
        .collect();
    let app = App::new(views, opts_in(Preset::Default), (40, 10));
    let mut a = shown_with(Some(Protocol::Kitty), app);
    a.set_store(small, (500, 600));
    fake_clock(&mut a);
    a
}

/// What the terminal was told while frames were drawn: the keys of each
/// kitty command in the frames' graphics, and in what was asked of it
/// after them, in order; and the images whose cells the last frame shows.
struct Told {
    graphics: Vec<String>,
    asked: Vec<String>,
    shown: BTreeSet<u32>,
}

/// Draws frames, running the drawing each asks for, until one asks for
/// none.
fn drawn(a: &mut App) -> Told {
    let mut told = Told {
        graphics: Vec::new(),
        asked: Vec::new(),
        shown: BTreeSet::new(),
    };
    loop {
        let f = frame(a);
        for g in graphics(&f) {
            told.graphics.extend(keys_of(g));
        }
        if let Some(question) = a.take_probe() {
            told.asked.extend(keys_of(&question));
        }
        told.shown = shown_ids(&f);
        let Some(job) = a.take_decode() else {
            return told;
        };
        feed(a, [job.run()]);
    }
}

/// The keys of each kitty command in `bytes`, passed on through tmux or
/// not.
fn keys_of(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    text.split("\x1b_G")
        .skip(1)
        .map(|command| command.split([';', '\x1b']).next().unwrap().into())
        .collect()
}

/// The value of key `name` among a command's `keys`.
fn key<'a>(keys: &'a str, name: &str) -> Option<&'a str> {
    keys.split(',')
        .find_map(|k| k.strip_prefix(name)?.strip_prefix('='))
}

/// The id a command's `keys` name.
fn id_in(keys: &str) -> u32 {
    key(keys, "i").expect(keys).parse().unwrap()
}

/// The ids of the kitty images whose cells `f` shows.
fn shown_ids(f: &Frame) -> BTreeSet<u32> {
    placed(f)
        .iter()
        .map(|(_, _, fg)| match fg {
            Color::Rgb(r, g, b) => {
                u32::from(*r) << 16 | u32::from(*g) << 8 | u32::from(*b)
            }
            other => panic!("{other:?}"),
        })
        .collect()
}

impl Told {
    /// The ids of the blank pictures the terminal was asked to hold, in
    /// the graphics or after them: each 500×600 px, to be answered.
    fn questions(&self) -> Vec<u32> {
        let blank = |keys: &&String| key(keys, "a") == Some("t");
        let question = |keys: &String| {
            let size = (key(keys, "s"), key(keys, "v"), key(keys, "q"));
            assert_eq!(size, (Some("500"), Some("600"), Some("0")), "{keys}");
            id_in(keys)
        };
        let all = self.graphics.iter().chain(&self.asked);
        all.filter(blank).map(question).collect()
    }

    /// The ids of the images sent (`a=T`).
    fn sent(&self) -> Vec<u32> {
        let sent = |keys: &&String| key(keys, "a") == Some("T");
        self.graphics
            .iter()
            .filter(sent)
            .map(|k| id_in(k))
            .collect()
    }

    /// The ids of the images deleted (`a=d,d=I`).
    fn deleted(&self) -> Vec<u32> {
        let deleted = |keys: &&String| {
            key(keys, "a") == Some("d") && key(keys, "d") == Some("I")
        };
        self.graphics
            .iter()
            .filter(deleted)
            .map(|k| id_in(k))
            .collect()
    }
}

/// The terminal's answer about image `id`: `OK`, or why not.
fn says(id: u32, answer: &str) -> AppEvent {
    reply(Reply::KittyGraphics(
        format!("i={id};{answer}").into_bytes(),
    ))
}

/// `5+` takes the picture in `a` to 200%, within the room the terminal is
/// taken to have, asking nothing; `+` past it asks the terminal, and the
/// key waits for its answer, saying nothing. The blank picture's id, and
/// the images shown at 200%.
fn past_the_room(a: &mut App) -> (u32, BTreeSet<u32>) {
    drawn(a);
    press(a, "5+");
    let told = drawn(a);
    assert_eq!(zoom_of(a), ImageZoom::Percent(200));
    assert_eq!(told.questions(), []);
    let shown = told.shown;
    assert!(!shown.is_empty());
    press(a, "+");
    let told = drawn(a);
    assert_eq!(zoom_of(a), ImageZoom::Percent(200));
    assert_eq!(a.message(), None);
    let [test] = told.questions()[..] else {
        panic!("{:?}", told.asked);
    };
    (test, shown)
}

#[test]
fn the_zoom_stops_where_the_terminal_has_no_room_and_asks_it_once() {
    // Four bytes a pixel, padded to whole cells: 200% is 600×200 px,
    // 480,000 bytes, within the 500,000; 250% 750×260 px (13 rows of 20),
    // 780,000; 300% 900×300, 1,080,000; 400% 1200×400, 1,920,000.
    let mut a = holding_little(&["pic.svg"]);
    let (test, shown) = past_the_room(&mut a);
    // It holds that much: the zoom goes on, what shows is sent again (the
    // terminal may have dropped it to make room), the blank picture goes.
    feed(&mut a, [says(test, "OK")]);
    assert_eq!(zoom_of(&a), ImageZoom::Percent(250));
    let told = drawn(&mut a);
    for id in &shown {
        assert!(told.sent().contains(id), "{id} in {:?}", told.graphics);
    }
    assert!(told.deleted().contains(&test), "{:?}", told.graphics);
    // Within its 1,200,000 bytes, 300%; past them it stops, and asks
    // nothing again.
    press(&mut a, "+");
    let mut questions = drawn(&mut a).questions();
    assert_eq!(zoom_of(&a), ImageZoom::Percent(300));
    press(&mut a, "+");
    assert_eq!(a.message(), Some("Can't zoom in further"));
    questions.extend(drawn(&mut a).questions());
    assert_eq!(zoom_of(&a), ImageZoom::Percent(300));
    assert_eq!(questions, []);
}

#[test]
fn a_terminal_that_refuses_or_never_answers_keeps_the_small_store() {
    // A refusal: the zoom stays, said, and nothing is sent again.
    let mut a = holding_little(&["pic.svg"]);
    let (test, _) = past_the_room(&mut a);
    feed(&mut a, [says(test, "ENOMEM: out of memory")]);
    assert_eq!(a.message(), Some("Can't zoom in further"));
    assert_eq!(zoom_of(&a), ImageZoom::Percent(200));
    let told = drawn(&mut a);
    assert_eq!(told.deleted(), [test]);
    assert_eq!(told.sent(), []);
    // No answer: given up on after a while, the same.
    let mut a = holding_little(&["pic.svg"]);
    let (test, shown) = past_the_room(&mut a);
    take(&mut a, vec![Step::After(2_000)]);
    assert_eq!(a.message(), Some("Can't zoom in further"));
    assert_eq!(zoom_of(&a), ImageZoom::Percent(200));
    let told = drawn(&mut a);
    assert_eq!(told.deleted(), [test]);
    assert_eq!(told.sent(), []);
    // A yes that comes late: nothing zooms, but what shows is sent again,
    // and the terminal holds what it was asked to.
    feed(&mut a, [says(test, "OK")]);
    assert_eq!(zoom_of(&a), ImageZoom::Percent(200));
    let told = drawn(&mut a);
    assert_eq!(told.sent(), Vec::from_iter(shown));
    press(&mut a, "+");
    let told = drawn(&mut a);
    assert_eq!(zoom_of(&a), ImageZoom::Percent(250));
    assert_eq!(told.questions(), []);
}

#[test]
fn a_session_that_never_needs_more_than_the_small_store_asks_nothing() {
    let mut a = holding_little(&["pic.svg"]);
    let mut questions = drawn(&mut a).questions();
    let mut zoom = |a: &mut App, keys: &str| {
        press(a, keys);
        questions.extend(drawn(a).questions());
        zoom_of(a)
    };
    for _ in 0..5 {
        zoom(&mut a, "+");
    }
    assert_eq!(zoom_of(&a), ImageZoom::Percent(200));
    while a.message().is_none() {
        zoom(&mut a, "-");
    }
    assert_eq!(a.message(), Some("Can't zoom out further"));
    assert_eq!(zoom(&mut a, "0"), ImageZoom::Fit);
    assert_eq!(zoom(&mut a, "5+"), ImageZoom::Percent(200));
    assert_eq!(zoom(&mut a, "0"), ImageZoom::Fit);
    assert_eq!(questions, []);
}

#[test]
fn the_store_question_is_no_file_failure_and_its_id_is_no_pictures() {
    // Pictures through files: the blank picture refused is no file the
    // terminal could not read.
    let dir = Dir::new();
    let mut a = holding_little(&["pic.svg"]);
    a.set_picture_files(Some(files_in(&dir)));
    confirmed(&mut a, &dir);
    let (test, _) = past_the_room(&mut a);
    feed(&mut a, [says(test, "ENOMEM: out of memory")]);
    assert_eq!(a.message(), Some("Can't zoom in further"));
    assert_eq!(a.sending(), Some(Sending::Files));
    assert_eq!(drawn(&mut a).sent(), []);

    // While it is asked, the editor waits for its answer, and no picture
    // takes its id; `-` goes at once, and the `+` waiting goes with it.
    let mut a = holding_little(&["pic.svg"]);
    let (test, _) = past_the_room(&mut a);
    assert!(a.answers_owed().is_some());
    a.start_image_ids_at(test);
    press(&mut a, "-");
    assert_eq!(zoom_of(&a), ImageZoom::Percent(175));
    let told = drawn(&mut a);
    assert!(!told.sent().is_empty() && !told.sent().contains(&test));
    assert!(!told.shown.contains(&test));
    feed(&mut a, [says(test, "OK")]);
    assert_eq!(zoom_of(&a), ImageZoom::Percent(175));
    assert_eq!(a.answers_owed(), None);

    // Another file shown meanwhile: the answer zooms neither.
    let mut a = holding_little(&["a.svg", "b.svg"]);
    let (test, _) = past_the_room(&mut a);
    press(&mut a, ":n");
    drawn(&mut a);
    feed(&mut a, [says(test, "OK")]);
    assert_eq!(a.files[0].image.zoom(), ImageZoom::Percent(200));
    assert_eq!(a.files[1].image.zoom(), ImageZoom::Fit);
    press(&mut a, ":p");
    drawn(&mut a);
    assert_eq!(zoom_of(&a), ImageZoom::Percent(200));

    // Inside tmux, the question and the blank picture's deletion go
    // through it.
    let mut a = holding_little(&["pic.svg"]);
    a.set_tmux(true);
    drawn(&mut a);
    press(&mut a, "5+");
    drawn(&mut a);
    press(&mut a, "+");
    frame(&mut a);
    let question = a.take_probe().expect("the terminal is asked");
    assert!(question.starts_with(b"\x1bPtmux;\x1b\x1b_Ga=t,"));
    let test = id_in(&keys_of(&question)[0]);
    feed(&mut a, [says(test, "ENOMEM: out of memory")]);
    let f = frame(&mut a);
    let deletion = format!("a=d,d=I,i={test},");
    let deleted: Vec<&[u8]> = graphics(&f)
        .into_iter()
        .filter(|g| String::from_utf8_lossy(g).contains(&deletion))
        .collect();
    assert_eq!(deleted.len(), 1);
    assert!(deleted[0].starts_with(b"\x1bPtmux;"));

    // Quitting, or handing the terminal to the shell, while it is asked:
    // the blank picture goes with the pictures sent.
    for keep_shown in [false, true] {
        let mut a = holding_little(&["pic.svg"]);
        let (test, _) = past_the_room(&mut a);
        let cleanup = a.take_image_cleanup(keep_shown);
        let deletion = format!("a=d,d=I,i={test},");
        let cleanup = String::from_utf8_lossy(&cleanup);
        assert!(cleanup.contains(&deletion), "{keep_shown}: {cleanup:?}");
    }
}

#[test]
fn a_zoom_kept_past_the_store_after_a_resize_says_so_in_place() {
    // A picture of 300×100 px drawn from its vectors, in 10×20 px cells.
    // At 200%, 600×200 px over 60×10 cells, 480,000 bytes of the 500,000
    // held; at 250%, 750×260 px padded, 780,000. The blank picture the
    // terminal would be asked with is four bytes, which no step fits.
    let mut a = kitty(TestImage::drawn_from_vectors((300, 100)), (60, 10));
    a.set_store(500_000, (1, 1));
    // Told, so larger cells don't pass for a denser display.
    a.set_display_scale(DisplayScale::Known(Some(1)));
    fake_clock(&mut a);
    drawn(&mut a);
    for _ in 0..20 {
        press(&mut a, "+");
        drawn(&mut a);
    }
    assert_eq!(zoom_of(&a), ImageZoom::Percent(200));

    // In cells of 17×37 px the same size takes 36×6 cells, padded to
    // 612×222 px: 543,456 bytes. It isn't drawn, and its place says why.
    a.set_cell_px(Some((17, 37)));
    feed(&mut a, [AppEvent::Resize(60, 10)]);
    let f = frame(&mut a);
    assert!(a.take_decode().is_none(), "drawn all the same");
    let said = "[image: pic.png — the terminal has no room for it]";
    let rows: Vec<String> = (0..9).map(|y| row_text(&f, y)).collect();
    assert!(rows.iter().any(|r| r.trim() == said), "{rows:#?}");
    assert!(placed(&f).is_empty());
    assert_eq!(zoom_of(&a), ImageZoom::Percent(200));
    assert_eq!(
        a.message(),
        Some("Can't show pic.png: the terminal has no room for it")
    );

    // `-` brings it back within: 175%, 525×175 px over 31×5 cells, padded
    // to 527×185 px, 389,980 bytes.
    press(&mut a, "-");
    drawn(&mut a);
    assert!(!placed(&frame(&mut a)).is_empty());
}

/// The one blank picture the terminal was asked to hold while frames were
/// drawn.
fn asked_once(told: &Told) -> u32 {
    let [test] = told.questions()[..] else {
        panic!("{:?} {:?}", told.graphics, told.asked);
    };
    test
}

#[test]
fn a_picture_past_what_the_terminal_holds_at_its_size_asks_and_waits() {
    // 300×100 px at its size, over 30×5 cells of 10×20 px: 120,000 bytes,
    // past the 100,000 the terminal is taken to hold, within the 1,200,000
    // of the blank picture it is asked with.
    let opened = || holding(&["pic.svg"], 100_000);
    // Cut at the window's 40 columns.
    let no_room = "[image: pic.svg — the terminal has no r…";
    let said = "Can't show pic.svg: the terminal has no room for it";

    // Asked at once, with no key; meanwhile its place is blank, and
    // nothing is said.
    let mut a = opened();
    let told = drawn(&mut a);
    let test = asked_once(&told);
    assert_eq!(told.sent(), []);
    assert!(told.shown.is_empty());
    assert!(blank_rows(&frame(&mut a)));
    assert_eq!(a.message(), None);
    // It holds that much: the picture is drawn, and the blank picture goes.
    feed(&mut a, [says(test, "OK")]);
    let told = drawn(&mut a);
    assert_eq!(told.sent().len(), 1, "{:?}", told.graphics);
    assert_eq!(told.shown.len(), 1);
    assert!(told.deleted().contains(&test));
    assert_eq!(a.message(), None);

    // It doesn't: its place says so, and so does the status line.
    let mut a = opened();
    let test = asked_once(&drawn(&mut a));
    feed(&mut a, [says(test, "ENOMEM: out of memory")]);
    let told = drawn(&mut a);
    assert_eq!(told.sent(), []);
    assert_eq!(told.deleted(), [test]);
    assert!(images::says(&frame(&mut a), no_room));
    assert_eq!(a.message(), Some(said));

    // No answer in time: the same; a yes that comes later draws it after
    // all, asking nothing more.
    let mut a = opened();
    let test = asked_once(&drawn(&mut a));
    take(&mut a, vec![Step::After(2_000)]);
    let told = drawn(&mut a);
    assert_eq!(told.sent(), []);
    assert!(images::says(&frame(&mut a), no_room));
    assert_eq!(a.message(), Some(said));
    feed(&mut a, [says(test, "OK")]);
    let told = drawn(&mut a);
    assert_eq!(told.sent().len(), 1, "{:?}", told.graphics);
    assert_eq!(told.shown.len(), 1);
    assert_eq!(told.questions(), []);
}

#[test]
fn a_zoom_waiting_for_the_answer_stays_put_once_the_cover_is_gone() {
    // The cover of a book, 80×120 px, in cells of 1×2 px: at its fit 46 px
    // tall (23 rows), as wide as keeps its shape, 31 px, over 31×23 cells,
    // drawn that size: 5,704 bytes, within the 8,000 the terminal is taken
    // to hold. At 50%, 40×60 px over 40×30 cells, 9,600 bytes: `+` asks.
    let view = open_path(&books::fixture("small3.epub"));
    let mut a =
        pdf::app_of(view, (80, 24), Graphics::Known(Some(Protocol::Kitty)));
    a.set_cell_px(Some((1, 2)));
    a.set_display_scale(DisplayScale::Known(Some(1)));
    a.set_store(8_000, (500, 600));
    fake_clock(&mut a);
    let told = drawn(&mut a);
    assert_eq!(told.questions(), []);
    assert!(!told.shown.is_empty(), "the cover shows");
    press(&mut a, "+");
    let test = asked_once(&drawn(&mut a));
    // The cover scrolled away meanwhile: the answer zooms nothing.
    books::read_parts(&mut a, 1..3);
    press(&mut a, "40j");
    assert!(drawn(&mut a).shown.is_empty(), "the cover still shows");
    feed(&mut a, [says(test, "OK")]);
    assert_eq!(a.file().image.zoom(), ImageZoom::Fit);
    assert_eq!(a.message(), None);
    drawn(&mut a);
    assert_eq!(a.file().image.zoom(), ImageZoom::Fit);
}
