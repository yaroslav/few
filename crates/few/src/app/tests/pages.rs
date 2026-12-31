//! A document of pages: every page on screen drawn, one at a time, nearest
//! the screen first; each in the column its margins leave, a blank row above
//! and below it; kitty's ids a page each, and the pages left behind deleted;
//! a page that fails says why in its place; without graphics each says so.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use few_doc::page_fit;
use few_graphics::{KittyCells, KittyImage, Protocol};
use proptest::prelude::*;
use ratatui_core::style::Color;

use super::anim::{fake_clock, now, tick};
use super::images::{refusal, reply, shown_with};
use super::*;
use crate::test_image::{TestImage, pages_view};

/// `n` pages of 400×100 px: at the fit in 40 columns of 10×20 px cells,
/// each fills the 36 columns its margins leave, 360×90 px, 5 rows; with a
/// margin row above and below, 7 rows a page.
fn pages(n: usize) -> Vec<Arc<TestImage>> {
    (0..n).map(|_| TestImage::new((400, 100))).collect()
}

/// `doc.pdf` of `pages` at 40×24 (23 text rows), no scrollbar, drawn as
/// `protocol` draws.
fn showing(pages: &[Arc<TestImage>], protocol: Option<Protocol>) -> App {
    showing_in(pages, protocol, (40, 24))
}

/// `doc.pdf` of `pages` in a window `size` large, no scrollbar, drawn as
/// `protocol` draws.
fn showing_in(
    pages: &[Arc<TestImage>],
    protocol: Option<Protocol>,
    size: (u16, u16),
) -> App {
    let opts = Options {
        scrollbar: false,
        ..opts_for(Preset::Default)
    };
    let a = App::new(vec![pages_view("doc.pdf", pages)], opts, size);
    shown_with(protocol, a)
}

/// Runs the decode the last frame asked for, as a worker does, and says
/// which page (from 1) it drew; `None` when none was asked for.
pub(super) fn decode_page(
    a: &mut App,
    pages: &[Arc<TestImage>],
) -> Option<usize> {
    let job = a.take_decode()?;
    let before: Vec<usize> = pages.iter().map(|p| p.renders()).collect();
    feed(a, [job.run()]);
    let drawn = pages.iter().zip(before).position(|(p, n)| p.renders() > n);
    Some(drawn.expect("a page was drawn") + 1)
}

/// Draws frames and decodes what each asks for until none asks: the pages
/// drawn, in order.
pub(super) fn draw_all(a: &mut App, pages: &[Arc<TestImage>]) -> Vec<usize> {
    let mut drawn = Vec::new();
    loop {
        frame(a);
        match decode_page(a, pages) {
            Some(page) => drawn.push(page),
            None => return drawn,
        }
    }
}

/// The kitty image a placeholder cell names, by its colour.
pub(super) fn id_of(f: &Frame, x: u16, y: u16) -> Option<u32> {
    let cell = f.buf.cell((x, y)).unwrap();
    if !cell.symbol().starts_with('\u{10EEEE}') {
        return None;
    }
    match cell.fg {
        Color::Rgb(r, g, b) => {
            Some(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b))
        }
        Color::Indexed(id) => Some(u32::from(id)),
        other => panic!("a placeholder coloured {other:?}"),
    }
}

/// The kitty images placeholder cells of `f` name.
pub(super) fn ids_drawn(f: &Frame) -> BTreeSet<u32> {
    let mut ids = BTreeSet::new();
    for y in 0..f.height() {
        for x in 0..f.width() {
            ids.extend(id_of(f, x, y));
        }
    }
    ids
}

/// The value of key `name` in a kitty command's keys.
fn key<'a>(command: &'a str, name: &str) -> Option<&'a str> {
    let keys = command.split([';', '\x1b']).next().unwrap();
    keys.split(',')
        .find_map(|k| k.strip_prefix(name)?.strip_prefix('='))
}

#[test]
fn every_page_on_screen_is_drawn_nearest_first_one_at_a_time() {
    let pages = pages(8);
    let mut a = showing(&pages, Some(Protocol::Kitty));

    // One at a time: while a page is drawn, no other is asked for.
    frame(&mut a);
    let first = a.take_decode().expect("a page asked for");
    frame(&mut a);
    assert!(a.take_decode().is_none(), "another while one is drawn");
    feed(&mut a, [first.run()]);
    // Pages 1 to 4 show (4 its first row): those, top to bottom, then the
    // one after them, going down.
    assert_eq!(draw_all(&mut a, &pages), [2, 3, 4, 5]);
    assert_eq!(pages[0].renders(), 1);

    // At the end, pages 5 (its last row) to 8 show, and nothing follows:
    // those not drawn yet, then the one before them.
    press(&mut a, "G");
    assert_eq!(draw_all(&mut a, &pages), [6, 7, 8]);
    assert!(pages.iter().all(|p| p.renders() == 1), "none drawn twice");

    // Zoom keys, each drawing taking 300 ms: the screen's pages at the zoom
    // asked, and nothing ahead of them until a drawing's time has gone by
    // with no other zoom key, so a second key in that time waits for no page
    // ahead.
    let pages = self::pages(8);
    let mut a = showing(&pages, Some(Protocol::Kitty));
    fake_clock(&mut a);
    let drawn_in_turn = |a: &mut App| {
        let mut drawn = Vec::new();
        loop {
            frame(a);
            let Some(job) = a.take_decode() else {
                return drawn;
            };
            let before: Vec<usize> =
                pages.iter().map(|p| p.renders()).collect();
            let result = job.run();
            tick(a, now() + Duration::from_millis(300));
            feed(a, [result]);
            let page =
                pages.iter().zip(before).position(|(p, n)| p.renders() > n);
            drawn.push(page.expect("a page was drawn") + 1);
        }
    };
    assert_eq!(drawn_in_turn(&mut a), [1, 2, 3, 4, 5]);
    // At 100% the pages take 7 rows, as at the fit; at 110%, 8, and pages 1
    // to 3 show.
    press(&mut a, "+");
    assert_eq!(drawn_in_turn(&mut a), [1, 2, 3, 4]);
    press(&mut a, "+");
    assert_eq!(drawn_in_turn(&mut a), [1, 2, 3]);
    tick(&mut a, now() + Duration::from_millis(300));
    assert_eq!(drawn_in_turn(&mut a), [4]);
}

/// What a test does to the page view.
#[derive(Clone, Debug)]
enum Step {
    /// Rows down (or up when negative).
    Scroll(i16),
    /// The window, columns and rows.
    Resize(u16, u16),
    /// The decode asked for runs.
    Decode,
    /// A frame.
    Frame,
    /// A zoom key: `+`, `-` or `0`.
    Zoom(&'static str),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        (-30i16..30).prop_map(Step::Scroll),
        ((20u16..60), (6u16..30)).prop_map(|(w, h)| Step::Resize(w, h)),
        Just(Step::Decode),
        Just(Step::Frame),
        prop_oneof![Just("+"), Just("-"), Just("0"), Just("3+")]
            .prop_map(Step::Zoom),
    ]
}

/// A kitty command: what it does (its first keys), the image, and the cells
/// it places it over, when it does.
type Holding = (&'static str, u32, Option<(u16, u32)>);

/// The kitty commands in `f`'s graphics that change what the terminal holds
/// or how it places it: an image sent placed over its cells (`a=T`), deleted
/// (`a=d,d=I`), its placements deleted (`a=d,d=i`), placed over cells anew
/// (`a=p`).
fn holding(f: &Frame) -> Vec<Holding> {
    let mut out = Vec::new();
    for g in &f.graphics {
        let text = String::from_utf8_lossy(&g.bytes);
        for command in text.split("\x1b_G").skip(1) {
            let what = ["a=T", "a=d,d=I", "a=d,d=i", "a=p"]
                .into_iter()
                .find(|what| command.starts_with(what));
            let Some(what) = what else {
                continue;
            };
            let number =
                |name| -> Option<u32> { key(command, name)?.parse().ok() };
            let over = number("c")
                .map(|c| (u16::try_from(c).unwrap(), number("r").unwrap()));
            out.push((what, number("i").unwrap(), over));
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn the_terminal_holds_exactly_the_pages_kept(
        steps in proptest::collection::vec(step(), 1..40),
    ) {
        let pages = pages(12);
        let mut a = showing(&pages, Some(Protocol::Kitty));
        // The images the terminal holds, as the frames' commands leave it,
        // each with the cells it is placed over (none between its placements'
        // deletion and the next).
        let mut held: BTreeMap<u32, Option<(u16, u32)>> = BTreeMap::new();
        for step in steps.into_iter().chain([Step::Frame]) {
            match step {
                Step::Scroll(rows) => {
                    let key = if rows < 0 { "k" } else { "j" };
                    press(
                        &mut a,
                        &key.repeat(usize::from(rows.unsigned_abs())),
                    );
                }
                Step::Resize(w, h) => {
                    feed(&mut a, [AppEvent::Resize(w, h)]);
                }
                Step::Decode => {
                    let _ = decode_page(&mut a, &pages);
                }
                Step::Zoom(keys) => {
                    press(&mut a, keys);
                }
                Step::Frame => {
                    let f = frame(&mut a);
                    for (what, id, over) in holding(&f) {
                        match what {
                            "a=T" => {
                                let again = held.insert(id, over).is_some();
                                prop_assert!(
                                    !again,
                                    "image {id} sent again while held"
                                );
                            }
                            "a=d,d=I" => {
                                prop_assert!(
                                    held.remove(&id).is_some(),
                                    "image {id} deleted, not held"
                                );
                            }
                            _ => {
                                let placement = held.get_mut(&id);
                                prop_assert!(
                                    placement.is_some(),
                                    "image {id} placed, not held"
                                );
                                *placement.unwrap() = over;
                            }
                        }
                    }
                    // Every page drawn on screen is one the terminal holds,
                    // and it holds the drawings kept, sent, and no other.
                    let drawn = ids_drawn(&f);
                    let ids: BTreeSet<u32> = held.keys().copied().collect();
                    prop_assert!(
                        drawn.is_subset(&ids),
                        "{drawn:?} not all in {ids:?}"
                    );
                    let kept: BTreeSet<u32> =
                        a.page_ids_sent().into_iter().flatten().collect();
                    prop_assert_eq!(&kept, &ids);
                    // Each page drawn is placed over the cells it is laid out
                    // in (one image of a page a single tile),
                    // and each of its cells names a cell of that placement.
                    let o = a.layout_opts();
                    let fit = page_fit(
                        (400, 100),
                        o.cell_px,
                        o.width,
                        o.image_scale,
                        o.image_zoom,
                        o.page_margins,
                    );
                    for id in drawn {
                        let over = held[&id];
                        let cell = o.cell_px;
                        if KittyImage::ids_for(fit.cols, fit.rows, cell) == 1
                        {
                            prop_assert_eq!(
                                over,
                                Some((fit.cols, fit.rows)),
                                "image {}",
                                id
                            );
                        }
                        let (cols, rows) = over.expect("placed");
                        let grid = KittyCells::new(
                            id,
                            cols,
                            u16::try_from(rows).unwrap(),
                        );
                        for y in 0..f.height() {
                            for x in 0..f.width() {
                                if id_of(&f, x, y) == Some(id) {
                                    let symbol =
                                        f.buf.cell((x, y)).unwrap().symbol();
                                    let known = (0..u16::try_from(rows)
                                        .unwrap())
                                        .any(|r| {
                                            (0..cols).any(|c| {
                                                grid.symbol(r, c) == symbol
                                            })
                                        });
                                    prop_assert!(
                                        known,
                                        "({}, {}) no cell of {}",
                                        x,
                                        y,
                                        id
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_page_that_fails_says_why_in_its_place_and_the_rest_still_draw() {
    let pages = pages(3);
    pages[1].fail(Some("the file is damaged"));
    let mut a = showing(&pages, Some(Protocol::Kitty));
    assert_eq!(draw_all(&mut a, &pages), [1, 2, 3]);
    let f = frame(&mut a);

    // Page 2's box (rows 8 to 12) says why in its middle row.
    assert_eq!(row_text(&f, 10).trim(), "[page 2 — the file is damaged]");
    for y in [8, 9, 11, 12] {
        assert!(row_text(&f, y).trim().is_empty(), "row {y}");
    }
    let ids = ids_drawn(&f);
    assert_eq!(ids.len(), 2, "pages 1 and 3: {ids:?}");
    assert!(id_of(&f, 2, 15).is_some_and(|id| id != 1), "page 3 drawn");
    assert!(
        !status(&mut a).contains("damaged"),
        "said in its place only"
    );
}

#[test]
fn iterm2_and_sixel_hold_pages_ahead_only_within_their_bytes() {
    // 360×90 px drawn: 129 600 bytes for iTerm2, its pixels kept; 32 400 for
    // sixel, a byte a pixel. Pages 1 to 4 show; page 5 is drawn ahead only
    // while it fits the budget.
    for (protocol, page_bytes) in
        [(Protocol::Iterm2, 129_600), (Protocol::Sixel, 32_400)]
    {
        let stack = pages(8);
        let mut a = showing(&stack, Some(protocol));
        a.set_held_page_bytes(4 * page_bytes);
        assert_eq!(draw_all(&mut a, &stack), [1, 2, 3, 4], "{protocol:?}");
        let held = a.page_drawings().len() as u64;
        assert_eq!(held, 4, "{protocol:?}");

        // At the end: pages 5 to 8 show, and page 4, behind, isn't held.
        press(&mut a, "G");
        assert_eq!(draw_all(&mut a, &stack), [5, 6, 7, 8], "{protocol:?}");
        let held: Vec<u64> = a.page_drawings().iter().map(|d| d.0).collect();
        assert_eq!(held, [5, 6, 7, 8], "{protocol:?}");

        // Room for one more: the page next the reader's way is drawn ahead.
        let stack = pages(8);
        let mut a = showing(&stack, Some(protocol));
        a.set_held_page_bytes(5 * page_bytes);
        assert_eq!(draw_all(&mut a, &stack), [1, 2, 3, 4, 5], "{protocol:?}");
    }
}

#[test]
fn kitty_pages_ahead_stay_within_the_store_and_a_page_past_it_says_so() {
    // Each page is drawn 360×90 px and stored padded to its 36×5 cells of
    // 10×20 px, 360×100 px: 144,000 bytes. Pages 1 to 4 show.
    const PAGE: u64 = 144_000;
    let stack = pages(8);
    let mut a = showing(&stack, Some(Protocol::Kitty));
    a.set_store(4 * PAGE, (1, 1));
    assert_eq!(draw_all(&mut a, &stack), [1, 2, 3, 4]);
    assert_eq!(a.page_drawings().len(), 4);

    // Room for three: page 4, on screen, is never drawn, and says why on
    // its row on screen.
    let stack = pages(8);
    let mut a = showing(&stack, Some(Protocol::Kitty));
    a.set_store(3 * PAGE, (1, 1));
    assert_eq!(draw_all(&mut a, &stack), [1, 2, 3]);
    // Cut at the 36 columns of the pages' column.
    let f = frame(&mut a);
    assert_eq!(
        row_text(&f, 22).trim(),
        "[page 4 — the terminal has no room …"
    );
    assert_eq!(ids_drawn(&f).len(), 3);
    assert_eq!(stack[3].renders(), 0);

    // Scrolled a page down, pages 2 to 5 show: page 4 has room now and is
    // drawn, and page 5 has none.
    press(&mut a, "7j");
    assert_eq!(draw_all(&mut a, &stack), [4]);
    let f = frame(&mut a);
    assert_eq!(
        row_text(&f, 22).trim(),
        "[page 5 — the terminal has no room …"
    );
    assert_eq!(ids_drawn(&f).len(), 3);
}

#[test]
fn a_page_the_terminal_refuses_says_why_in_its_place() {
    // At 64 columns each page fills the 60 its margins leave, 600×150 px,
    // 8 rows, 10 with its margins: page 2's box is rows 11 to 18, and page
    // 3's starts on row 21.
    let stack = pages(3);
    let mut a = showing_in(&stack, Some(Protocol::Kitty), (64, 24));
    assert_eq!(draw_all(&mut a, &stack), [1, 2, 3]);
    let f = frame(&mut a);
    let page_2 = id_of(&f, 2, 11).expect("page 2 drawn");
    let others: BTreeSet<u32> = ids_drawn(&f)
        .into_iter()
        .filter(|&id| id != page_2)
        .collect();
    assert_eq!(others.len(), 2, "{others:?}");

    feed(&mut a, [refusal(page_2, "ENOMEM: out of memory")]);
    let f = frame(&mut a);
    // Said in the middle row of its box, 11 + (8 - 1) / 2.
    assert_eq!(
        row_text(&f, 14).trim(),
        "[page 2 — the terminal refused it (ENOMEM: out of memory)]"
    );
    assert!(holding(&f).contains(&("a=d,d=I", page_2, None)));
    assert_eq!(ids_drawn(&f), others, "pages 1 and 3 drawn");
    assert!(a.take_decode().is_none(), "drawn again");
    assert_eq!(stack[1].renders(), 1);
    assert!(
        !status(&mut a).contains("refused"),
        "said in its place only"
    );
}

#[test]
fn a_screen_of_drawn_pages_past_the_store_drops_one_never_holding_more() {
    // At 40×22, 21 text rows: three pages of 7 rows show. Each is stored
    // padded to its 36×5 cells of 10×20 px, 360×100 px: 144,000 bytes; the
    // terminal holds three.
    const PAGE: u64 = 144_000;
    const STORE: u64 = 3 * PAGE;
    let stack = pages(8);
    let mut a = showing_in(&stack, Some(Protocol::Kitty), (40, 22));
    a.set_store(STORE, (1, 1));
    // The images the terminal holds, as the frames leave it.
    let mut held: BTreeSet<u32> = BTreeSet::new();
    let mut drawn_within = |a: &mut App| {
        let mut drawn = Vec::new();
        loop {
            let f = frame(a);
            for (what, id, _) in holding(&f) {
                match what {
                    "a=T" => assert!(held.insert(id), "{id} sent again"),
                    "a=d,d=I" => assert!(held.remove(&id), "{id} not held"),
                    _ => {}
                }
            }
            // Every page is one image.
            let shown = ids_drawn(&f).len() as u64;
            assert!(shown * PAGE <= STORE, "{shown} pages shown");
            assert!(held.len() as u64 * PAGE <= STORE, "{held:?} held");
            match decode_page(a, &stack) {
                Some(page) => drawn.push(page),
                None => return (drawn, f),
            }
        }
    };
    assert_eq!(drawn_within(&mut a).0, [1, 2, 3]);
    // A page down: pages 2 to 4 show, page 1 goes.
    press(&mut a, "7j");
    assert_eq!(drawn_within(&mut a).0, [4]);
    // Two rows up, the screen shows the document's rows 5 to 25: page 1's
    // last row (its picture on rows 1 to 5), pages 2 and 3, and page 4's
    // first four (its picture on rows 22 to 26). Taken top to bottom,
    // page 1, new, has room, and page 4, drawn, has none: it says so in
    // the middle of its rows on screen, 17 to 20, so on 17 + (4 - 1) / 2.
    press(&mut a, "2k");
    let (drawn, f) = drawn_within(&mut a);
    assert_eq!(drawn, [1]);
    assert_eq!(
        row_text(&f, 18).trim(),
        "[page 4 — the terminal has no room …"
    );
    assert_eq!(ids_drawn(&f).len(), 3);
}

/// The terminal's answer about kitty image `id`: `OK`, or why not.
fn answer(id: u32, said: &str) -> AppEvent {
    reply(Reply::KittyGraphics(format!("i={id};{said}").into_bytes()))
}

/// The id of the one blank picture the terminal was asked to hold since it
/// was last looked at, 600×300 px.
fn store_asked(a: &mut App) -> u32 {
    let asked = a.take_probe().expect("the terminal is asked");
    let asked = String::from_utf8_lossy(&asked);
    let commands: Vec<&str> = asked.split("\x1b_G").skip(1).collect();
    let [command] = commands[..] else {
        panic!("{asked:?}");
    };
    let size = (key(command, "a"), key(command, "s"), key(command, "v"));
    assert_eq!(size, (Some("t"), Some("600"), Some("300")), "{command}");
    key(command, "i").unwrap().parse().unwrap()
}

#[test]
fn kitty_pages_past_what_the_terminal_holds_ask_it_and_wait_blank() {
    // Each page is drawn 360×90 px and stored padded to its 36×5 cells of
    // 10×20 px, 360×100 px: 144,000 bytes. Pages 1 to 4 show, 576,000
    // bytes. The terminal is asked with a blank picture 600×300 px large,
    // 720,000 bytes.
    const PAGE: u64 = 144_000;
    let opened = |small: u64| {
        let stack = pages(8);
        let mut a = showing(&stack, Some(Protocol::Kitty));
        a.set_store(small, (600, 300));
        fake_clock(&mut a);
        (a, stack)
    };
    let page_4 = |a: &mut App| row_text(&frame(a), 22).trim().to_owned();
    let no_room = "[page 4 — the terminal has no room …";

    // Held whole: nothing is asked.
    let (mut a, stack) = opened(4 * PAGE);
    assert_eq!(draw_all(&mut a, &stack), [1, 2, 3, 4]);
    assert_eq!(a.take_probe(), None);

    // Room for three until it is asked: it is asked at once, and page 4
    // waits, blank, saying nothing. It holds that much: page 4 is drawn.
    let (mut a, stack) = opened(3 * PAGE);
    assert_eq!(draw_all(&mut a, &stack), [1, 2, 3]);
    let test = store_asked(&mut a);
    assert_eq!(page_4(&mut a), "");
    assert_eq!(stack[3].renders(), 0);
    assert_eq!(a.message(), None);
    // Page 5 follows, ahead: five pages are within the 720,000.
    feed(&mut a, [answer(test, "OK")]);
    assert_eq!(draw_all(&mut a, &stack), [4, 5]);
    assert_eq!(ids_drawn(&frame(&mut a)).len(), 4);
    assert_eq!(a.take_probe(), None);

    // It doesn't: page 4 says so in its place.
    let (mut a, stack) = opened(3 * PAGE);
    assert_eq!(draw_all(&mut a, &stack), [1, 2, 3]);
    let test = store_asked(&mut a);
    feed(&mut a, [answer(test, "ENOMEM: out of memory")]);
    assert_eq!(draw_all(&mut a, &stack), []);
    assert_eq!(page_4(&mut a), no_room);
    assert_eq!(ids_drawn(&frame(&mut a)).len(), 3);

    // No answer in time: the same; a yes that comes later draws it.
    let (mut a, stack) = opened(3 * PAGE);
    assert_eq!(draw_all(&mut a, &stack), [1, 2, 3]);
    let test = store_asked(&mut a);
    tick(&mut a, now() + Duration::from_millis(2_000));
    assert_eq!(draw_all(&mut a, &stack), []);
    assert_eq!(page_4(&mut a), no_room);
    feed(&mut a, [answer(test, "OK")]);
    assert_eq!(draw_all(&mut a, &stack), [4, 5]);
    assert_eq!(ids_drawn(&frame(&mut a)).len(), 4);
}
