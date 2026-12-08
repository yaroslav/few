//! Zooming a picture: `+` and `-` step along a browser's ladder from the
//! size it opens at, `0` goes back to it, within what the picture can be
//! drawn at and never below one cell; each file keeps its zoom, a resize
//! keeps a percentage, and a reload keeps it for a picture of the same
//! size.

use few_doc::{ImageZoom, zoomed_fit};
use few_graphics::{KittyCells, Protocol};
use proptest::prelude::*;

use super::super::DisplayScale;
use super::images::{graphics, shown_with};
use super::stdin::plain_opts;
use super::*;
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
