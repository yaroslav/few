//! A page's pictures in its preview: drawn where they stand through each
//! protocol, beside the lead of what holds them; the pictures on screen and
//! one ahead drawn, within what drawings may hold; one line each, saying what
//! they show, where the terminal draws none; and a picture that can't be
//! drawn becomes its line, saying why.

use std::path::{Path, PathBuf};

use few_graphics::Protocol;
use ratatui_core::layout::Rect;

use super::colours::{Dir, options};
use super::images::{decode, placeholder, shown_picture};
use super::*;
use crate::app::Graphics;
use crate::origin::{FileOrigin, Highlighting};

/// A picture of four coloured quarters, 64×32 px.
fn quadrants() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-image/tests/fixtures/quadrants.png");
    std::fs::read(path).unwrap()
}

/// `html` as `page.html` in `dir`, beside `pic.png` (the quadrants) and
/// `cut.png` (the quadrants cut short: its header reads, its pixels don't),
/// as few opens a file named on the command line, in a window of `size`,
/// its cells 10×20 px, the terminal drawing pictures as `graphics` says.
fn page(dir: &Dir, html: &str, size: (u16, u16), graphics: Graphics) -> App {
    let png = quadrants();
    dir.file("pic.png", &png);
    dir.file("cut.png", &png[..png.len() * 3 / 4]);
    let path: PathBuf = dir.file("page.html", html.as_bytes());
    let opts = options(&[]);
    let origin =
        FileOrigin::new(path).with_highlighting(Highlighting::of(&opts));
    let view =
        FileView::open("page.html".to_owned(), Arc::new(origin)).unwrap();
    let mut a = App::new(vec![view], opts, size);
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(graphics);
    a.start_commands(&mut Vec::new());
    a
}

/// The text rows of a frame of `a` (all but the bottom row), trailing blanks
/// cut.
fn text_rows(a: &mut App) -> Vec<String> {
    let f = frame(a);
    (0..f.height() - 1)
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect()
}

/// Draws frames and the drawings each asks for, as a worker would, until none
/// is asked for: how many were.
fn draw_all(a: &mut App) -> usize {
    let mut drawn = 0;
    loop {
        frame(a);
        let Some(job) = a.take_decode() else {
            return drawn;
        };
        feed(a, [job.run()]);
        drawn += 1;
    }
}

/// A picture in a quote, 200×100 CSS px: 20 columns by 5 rows of 10×20 px
/// cells.
const QUOTED: &str = "<!doctype html><title>Pictures</title>
<p>Above the picture.</p>
<blockquote><p>Quoted:</p><img src=pic.png width=200 height=100 \
    alt=Quadrants></blockquote>
<p>Below the picture.</p>";

#[test]
fn a_picture_draws_where_it_stands_beside_its_quotes_bar_in_each_protocol() {
    let dir = Dir::new("html-pictures-protocols");
    let mut boxes = Vec::new();
    for protocol in [Protocol::Kitty, Protocol::Iterm2, Protocol::Sixel] {
        let mut a =
            page(&dir, QUOTED, (40, 16), Graphics::Known(Some(protocol)));
        frame(&mut a);
        decode(&mut a);
        let f = frame(&mut a);
        let rows: Vec<String> = (0..15).map(|y| row_text(&f, y)).collect();
        let quoted =
            (rows.iter().position(|r| r.starts_with("│ Quoted:"))).unwrap();
        // The picture's box: from the quote's text column, 20 columns by 5
        // rows, below the quoted line.
        let shown = match protocol {
            Protocol::Kitty => {
                let y =
                    (0..15).find(|&y| symbol(&f, 2, y) == placeholder(0, 0));
                Rect::new(2, y.expect("drawn"), 20, 5)
            }
            Protocol::Iterm2 | Protocol::Sixel => shown_picture(&f).area,
        };
        assert!(usize::from(shown.y) > quoted, "{protocol:?}: {rows:#?}");
        // The quote's bar beside each of its rows; the text after it below
        // it.
        for y in shown.y..shown.bottom() {
            assert_eq!(
                symbol(&f, 0, y),
                "│",
                "{protocol:?}, row {y}: {rows:#?}"
            );
        }
        let below = (rows
            .iter()
            .position(|r| r.starts_with("Below the picture.")))
        .unwrap();
        assert!(
            usize::from(shown.bottom()) <= below,
            "{protocol:?}: {rows:#?}"
        );
        boxes.push(shown);
    }
    assert_eq!(boxes[0].width, 20);
    assert!(boxes.iter().all(|b| *b == boxes[0]), "{boxes:?}");
}

#[test]
fn a_picture_whose_drawing_fails_becomes_its_line_saying_why() {
    let dir = Dir::new("html-pictures-fail");
    let html = "<!doctype html><p>Before.</p><img src=cut.png width=200 \
                height=100 alt=Damaged>
                <p>After.</p>";
    let mut a =
        page(&dir, html, (40, 16), Graphics::Known(Some(Protocol::Kitty)));
    frame(&mut a);
    decode(&mut a);
    draw_all(&mut a);
    let rows = text_rows(&mut a);
    assert!(
        rows.iter().any(|r| r.starts_with("[image: Damaged — ")),
        "{rows:#?}"
    );
    let line =
        (rows.iter().position(|r| r.starts_with("[image: Damaged"))).unwrap();
    assert_eq!(rows[line + 2], "After.", "{rows:#?}");
}

#[test]
fn a_picture_the_terminal_has_no_room_for_says_so_and_draws_once_it_has() {
    // The page draws the picture 200×100 px, 20×5 cells of 10×20 px: 80,000
    // bytes.
    let dir = Dir::new("html-pictures-room");
    let mut a = page(
        &dir,
        QUOTED,
        (40, 16),
        Graphics::Known(Some(Protocol::Kitty)),
    );
    a.set_store(79_999, (1, 1));
    assert_eq!(draw_all(&mut a), 0);
    let rows = text_rows(&mut a);
    // Cut at the picture's 20 columns, beside the quote's bar.
    assert!(
        rows.iter().any(|r| r == "│ [the terminal has n…"),
        "{rows:#?}"
    );
    // It is still the page's picture, not turned into its line for good.
    a.set_store(80_000, (1, 1));
    assert_eq!(draw_all(&mut a), 1);
    let rows = text_rows(&mut a);
    assert!(!rows.iter().any(|r| r.contains("[the")), "{rows:#?}");
}
