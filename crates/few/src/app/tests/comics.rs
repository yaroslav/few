//! Comics in the app: a comic's pages two at a time as the book is printed,
//! each spread whole on one screen, manga read right to left.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use few_doc::{Notify, Progress};
use few_graphics::Protocol;
use ratatui_core::layout::Rect;

use super::images::shown_picture;
use super::pdf::{draw_pages, open_path, still};
use super::stdin::info;
use super::*;
use crate::app::Graphics;
use crate::test_image::Sixel;

const SIXEL: Graphics = Graphics::Known(Some(Protocol::Sixel));

/// The comic fixture `name` of the book format's tests: `small.cbz`, ten
/// pages of solid colours of 60×90 px (the sixth 120×90, a double page) and a
/// `ComicInfo.xml` saying it is The Lighthouse Keeper, manga read right to
/// left, its first page a cover and its eighth bookmarked `Chapter 2`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-book/tests/fixtures/comic")
        .join(name)
}

/// `view` at 80×24 drawn with sixel in 10×20 px cells, its status line above
/// the keys line: 22 rows of text.
fn comic_app(view: FileView) -> App {
    let opts = Options {
        keys_line: Some(true),
        ..still()
    };
    let mut a = App::new(vec![view], opts, (80, 24));
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(SIXEL);
    a
}

/// The status line, the row above the keys line, its runs of spaces one space
/// each.
fn status_line(a: &mut App) -> String {
    let f = frame(a);
    let row = row_text(&f, f.height() - 2);
    row.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The picture on screen, drawn as it comes, read back as the terminal paints
/// it: its box, and the colour (each channel in percent) painted half way
/// down each quarter's middle of its width, `[left, right]` of a spread.
fn shown(a: &mut App) -> (Rect, [Option<[u32; 3]>; 2]) {
    draw_pages(a);
    painted(&frame(a))
}

/// The picture `f` shows, read back as [`shown`] reads it, nothing more
/// drawn.
fn painted(f: &Frame) -> (Rect, [Option<[u32; 3]>; 2]) {
    let picture = shown_picture(f);
    let (cols, rows) = (picture.area.width, u32::from(picture.area.height));
    let first = (picture.first_col, picture.first_row);
    let drawn = picture
        .slicer
        .slice(first.0..first.0 + cols, first.1..first.1 + rows);
    let sixel = Sixel::read(&drawn);
    let (w, h) = sixel.size;
    let at = |x| sixel.at(x, h / 2);
    (picture.area, [at(w / 4), at(w * 3 / 4)])
}

/// Each page's colour in percent, as sixel paints it (`magick … xc:'#c81e1e'`
/// and so on, each channel `(c × 100 + 127) / 255`).
fn page(n: usize) -> Option<[u32; 3]> {
    Some(match n {
        1 => [78, 12, 12],
        2 => [12, 78, 12],
        3 => [12, 12, 78],
        6 => [12, 78, 78],
        7 => [39, 20, 8],
        8 => [8, 39, 20],
        _ => unreachable!("a page this test reads"),
    })
}

/// The fit of every drawing the frames ask for until none is asked for, each
/// run as a worker would run it.
fn drawn_fits(a: &mut App) -> Vec<few_doc::ImageFit> {
    let mut fits = Vec::new();
    loop {
        frame(a);
        let Some(job) = a.take_decode() else {
            return fits;
        };
        fits.push(job.fit);
        feed(a, [job.run()]);
    }
}

/// A PNG of `size` pixels in one colour.
fn solid_png(size: (u32, u32), rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, size.0, size.1);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let pixels = rgb.repeat((size.0 * size.1) as usize);
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    out
}

/// A tar archive (a CBT) of `files`, each a ustar header and its bytes padded
/// to a block.
fn tar(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, bytes) in files {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..107].copy_from_slice(b"0000644");
        header[108..115].copy_from_slice(b"0000000");
        header[116..123].copy_from_slice(b"0000000");
        header[124..135]
            .copy_from_slice(format!("{:011o}", bytes.len()).as_bytes());
        header[136..147].copy_from_slice(b"00000000000");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        header[148..156].copy_from_slice(b"        ");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        header[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(bytes);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// The census of the current comic started: what it tells comes through the
/// receiver.
fn census(a: &App) -> (Option<few_doc::Background>, Receiver<Progress>) {
    let (tell, told) = std::sync::mpsc::channel();
    let notify: Notify = Arc::new(move |progress| {
        let _ = tell.send(progress);
    });
    (a.file().doc.start_background(notify), told)
}

/// The pages made anew the census tells, handed to the app as the runtime
/// would hand them, until it ends.
fn told_until_the_end(a: &mut App, told: &Receiver<Progress>) {
    while let Ok(progress) = told.recv_timeout(Duration::from_secs(20)) {
        if let Progress::Remade { blocks } = progress {
            feed(a, [AppEvent::Remade { file: 0, blocks }]);
        }
    }
}

#[test]
fn a_comic_reads_as_spreads_from_its_cover_and_flips_its_reading() {
    let mut a = comic_app(open_path(&fixture("small.cbz")));
    // The cover alone, whole on the first screen: 60×90 px in the 20 rows of
    // 20 px the margins leave of 22 is 266×400 px, 27 columns of 10 px;
    // centred in the 76 columns between the margins, from column 2 + (76
    // − 27) / 2 = 26, under a margin row.
    let (area, [cover, _]) = shown(&mut a);
    assert_eq!(area, Rect::new(26, 1, 27, 20));
    assert_eq!(cover, page(1));
    assert!(
        status_line(&mut a).contains("page 1–1/10"),
        "{}",
        status_line(&mut a)
    );

    // `space` turns to the second spread, two pages 533×400 px side by side,
    // 54 columns from column 2 + (76 − 54) / 2 = 13: the earlier page on the
    // right.
    press(&mut a, " ");
    let (area, halves) = shown(&mut a);
    assert_eq!(area, Rect::new(13, 1, 54, 20));
    assert_eq!(halves, [page(3), page(2)]);
    assert!(
        status_line(&mut a).contains("page 2–3/10"),
        "{}",
        status_line(&mut a)
    );
    // Zoomed in twice and back to the fit: the spread whole on the screen
    // again, its top on top.
    for zoom in ["+", "+", "0"] {
        press(&mut a, zoom);
        draw_pages(&mut a);
    }
    assert_eq!(a.file().viewport.top(), Anchor::start(BlockId(1)));
    assert_eq!(
        shown(&mut a),
        (Rect::new(13, 1, 54, 20), [page(3), page(2)])
    );

    // Line 8 is page 8: taken to pair with page 9 while page 6's shape is not
    // told, the pages pair anew once the census tells it is a double page
    // standing alone. Page 8 stays on top, now beside page 7, and that spread
    // is drawn.
    press(&mut a, "8g");
    assert_eq!(a.file().viewport.top().block, BlockId(7));
    let (_census, told) = census(&a);
    told_until_the_end(&mut a, &told);
    assert_eq!(a.file().viewport.top().block, BlockId(6));
    let (_, halves) = shown(&mut a);
    assert_eq!(halves, [page(8), page(7)]);
    assert!(
        status_line(&mut a).contains("page 7–8/10"),
        "{}",
        status_line(&mut a)
    );
    // Half way through the pages is page 6, the double page, alone.
    press(&mut a, "50%");
    assert_eq!(a.file().viewport.top().block, BlockId(5));
    let (area, halves) = shown(&mut a);
    assert_eq!(area, Rect::new(13, 1, 54, 20));
    assert_eq!(halves, [page(6), page(6)]);
    assert!(
        status_line(&mut a).contains("page 6–6/10"),
        "{}",
        status_line(&mut a)
    );

    // What it says of itself, and the terminal's title.
    for (label, said) in [
        ("Format", "CBZ"),
        ("Title", "The Lighthouse Keeper"),
        ("Series", "Small Comics, 3"),
        ("Author", "A. Writer"),
        ("Language", "en"),
        ("Reading", "right to left"),
        ("Pages", "10"),
        ("Graphics", "sixel"),
    ] {
        assert_eq!(info(&mut a, label).as_deref(), Some(said), "{label}");
    }
    assert!(info(&mut a, "Zoom").is_some());
    let title = a.take_title_text();
    assert!(
        (title.as_deref())
            .is_some_and(|t| t.starts_with("The Lighthouse Keeper")),
        "{title:?}"
    );

    // Its bookmark is its contents.
    press(&mut a, "c");
    let f = frame(&mut a);
    let listed =
        (0..f.height()).any(|y| row_text(&f, y).contains("│ Chapter 2"));
    assert!(listed, "the contents list Chapter 2");
    feed(&mut a, [esc()]);

    // A comic has one view, no text and no file an editor shows.
    press(&mut a, "v");
    assert_eq!(a.message(), None);
    press(&mut a, "/");
    assert_eq!(a.message(), Some("This comic has no text to search"));
    press(&mut a, "e");
    assert_eq!(a.message(), Some("Can't edit small.cbz"));

    // In a window too narrow for a spread's height to bind, a spread is
    // shorter than the screen: the page keys still turn a whole spread, to
    // the next one's top, and back.
    feed(&mut a, [AppEvent::Resize(40, 24)]);
    press(&mut a, "gg");
    press(&mut a, " ");
    assert_eq!(a.file().viewport.top(), Anchor::start(BlockId(1)));
    press(&mut a, " ");
    assert_eq!(a.file().viewport.top(), Anchor::start(BlockId(3)));
    press(&mut a, "b");
    assert_eq!(a.file().viewport.top(), Anchor::start(BlockId(1)));

    // `small.cbz` with a byte of page 3's bytes changed: its CRC no longer
    // agrees, so that page can't be drawn; page 2 beside it can.
    let mut bytes = std::fs::read(fixture("small.cbz")).unwrap();
    let name = bytes
        .windows(9)
        .position(|w| w == b"page3.png")
        .expect("page 3's header");
    let png = name
        + bytes[name..]
            .windows(4)
            .position(|w| w == b"\x89PNG")
            .unwrap();
    bytes[png + 60] ^= 0xff;
    let dir = super::colours::Dir::new("comic-damaged");
    let path = dir.file("damaged.cbz", &bytes);
    let mut a = comic_app(open_path(&path));
    press(&mut a, " ");
    let (area, halves) = shown(&mut a);
    // Page 2 drawn on the right; page 3's half blank, saying why in its
    // middle, in cells the picture leaves to the words.
    assert_eq!(halves, [None, page(2)]);
    let f = frame(&mut a);
    let why = "[the file is damaged]";
    let (x, y) = (area.y..area.bottom())
        .find_map(|y| Some((row_text(&f, y).find(why)?, y)))
        .expect("why page 3 is blank");
    let half = usize::from(area.x)..usize::from(area.x + area.width / 2);
    assert!(
        half.contains(&x) && half.contains(&(x + why.len() - 1)),
        "{x}"
    );
    assert!(y.abs_diff(area.y + area.height / 2) <= 1, "row {y}");
    let words = Rect::new(x as u16, y, why.len() as u16, 1);
    let picture = shown_picture(&f);
    assert!(picture.parts.iter().all(|part| !part.intersects(words)));
    assert!(
        picture
            .parts
            .iter()
            .any(|part| part.contains((x as u16 + 2, y + 1).into()))
    );

    // A comic that is RAR can't be shown, and says why.
    let origin =
        Arc::new(crate::origin::FileOrigin::new(fixture("real.cbr")));
    let opened = FileView::open("real.cbr".to_owned(), origin);
    assert_eq!(opened.err().as_deref(), Some("few can't read RAR archives"));

    // `o` reads the pages the other way: the spread on screen shows as it was
    // drawn until it is drawn the new way, then the earlier page on the left.
    let path =
        dir.file("small.cbz", &std::fs::read(fixture("small.cbz")).unwrap());
    let mut a = comic_app(open_path(&path));
    press(&mut a, " ");
    assert_eq!(shown(&mut a).1, [page(3), page(2)]);
    press(&mut a, "o");
    assert_eq!(a.message(), Some("Reading left to right"));
    assert_eq!(painted(&frame(&mut a)).1, [page(3), page(2)]);
    assert_eq!(shown(&mut a).1, [page(2), page(3)]);
    press(&mut a, "o");
    assert_eq!(a.message(), Some("Reading right to left"));
    assert_eq!(shown(&mut a).1, [page(3), page(2)]);
    // The way asked stays through a reload of the file written again as it
    // was.
    press(&mut a, "o");
    std::fs::write(&path, std::fs::read(fixture("small.cbz")).unwrap())
        .unwrap();
    press(&mut a, "r");
    assert_eq!(a.message(), Some("Reloaded"));
    assert_eq!(shown(&mut a).1, [page(2), page(3)]);
    // Its keys line, once the message has gone with the next key.
    feed(&mut a, [ctrl('l')]);
    let f = frame(&mut a);
    let keys = row_text(&f, f.height() - 1).replace('\u{a0}', " ");
    assert_eq!(
        keys.trim(),
        "+ zoom in · - zoom out · o direction · [ ] c headings · ? help · q \
         quit"
    );
    // Its help lists `o`, and, as a book's, nothing to edit or follow.
    feed(&mut a, [AppEvent::Resize(120, 100)]);
    press(&mut a, "?");
    let f = frame(&mut a);
    let help: Vec<String> =
        (0..f.height()).map(|y| row_text(&f, y)).collect();
    let said = |what: &str| help.iter().any(|row| row.contains(what));
    let flips = help.iter().any(|row| {
        row.contains("│ o ")
            && row.contains("Read the pages right to left or left to right")
    });
    assert!(flips, "{help:#?}");
    // Nor what does nothing in a comic (finding, wrapping, line numbers); its
    // page keys turn the spread.
    for unused in [
        "Search forward",
        "Toggle line wrapping",
        "Toggle line numbers",
    ] {
        assert!(!said(unused), "{unused}: {help:#?}");
    }
    let turns = help.iter().any(|row| {
        row.contains("│ Space, PgDn") && row.contains("Turn the spread ")
    });
    assert!(turns, "{help:#?}");
    assert!(
        !said("Edit the file") && !said("Follow the file"),
        "{help:#?}"
    );
    feed(&mut a, [esc()]);

    // A page alone is drawn the same either way: `o` on the cover draws again
    // only the spreads of two pages (54 columns), never the cover (27).
    let mut a = comic_app(open_path(&path));
    drawn_fits(&mut a);
    press(&mut a, "o");
    assert!(drawn_fits(&mut a).iter().all(|fit| fit.cols != 27));

    // Where the terminal draws no pictures, a spread's note names both its
    // pages.
    let mut a = comic_app(open_path(&path));
    a.set_graphics(Graphics::Known(None));
    press(&mut a, " ");
    let f = frame(&mut a);
    let noted = (0..f.height())
        .any(|y| row_text(&f, y).contains("PNG · pages 2–3 · "));
    assert!(
        noted,
        "{:?}",
        (0..f.height()).map(|y| row_text(&f, y)).collect::<Vec<_>>()
    );

    // A strip (a webtoon's page, ten times as tall as wide) fits the column's
    // width: 760 px wide, 7,600 tall, 380 rows and its margin rows, 382.
    // `Space` reads it a screen of 22 rows at a time, every row shown, and
    // turns to the next strip's top once that is within a screen: from row
    // 374, 8 rows away.
    let strips =
        [[0, 0, 200], [0, 200, 0]].map(|rgb| solid_png((60, 600), rgb));
    let strips: Vec<(String, Vec<u8>)> = (strips.iter().enumerate())
        .map(|(n, strip)| (format!("strip{}.png", n + 1), strip.clone()))
        .collect();
    let path = dir.file("strips.cbt", &tar(&strips));
    let mut a = comic_app(open_path(&path));
    draw_pages(&mut a);
    let mut tops = Vec::new();
    for _ in 0..18 {
        press(&mut a, " ");
        let top = a.file().viewport.top();
        tops.push((top.block.0, top.offset));
    }
    let mut want: Vec<(u64, u32)> = (1..=17).map(|n| (0, 22 * n)).collect();
    want.push((1, 0));
    assert_eq!(tops, want);

    // A share of the pages that falls inside a spread lands at that spread's
    // top: half way through 300 pages is page 151, beside page 150.
    let pages: Vec<(String, Vec<u8>)> = (1..=300)
        .map(|n| (format!("{n:03}.png"), solid_png((60, 90), [30, 30, 200])))
        .collect();
    let path = dir.file("three-hundred.cbt", &tar(&pages));
    let mut a = comic_app(open_path(&path));
    press(&mut a, "50%");
    assert_eq!(a.file().viewport.top(), Anchor::start(BlockId(149)));
    assert!(
        status_line(&mut a).contains("page 150–151/300"),
        "{}",
        status_line(&mut a)
    );
    // Its own word on its reading coming late (a `ComicInfo.xml` unpacked
    // last) turns its spreads, told made anew: few says so, once.
    let book = a.file().book.clone().unwrap();
    book.set_reading(few_doc::Reading::RightToLeft);
    feed(
        &mut a,
        [AppEvent::Remade {
            file: 0,
            blocks: 0..300,
        }],
    );
    assert_eq!(
        a.message(),
        Some("Reading right to left, as the comic says")
    );
    feed(&mut a, [ctrl('l')]);
    feed(
        &mut a,
        [AppEvent::Remade {
            file: 0,
            blocks: 0..300,
        }],
    );
    assert_eq!(a.message(), None);

    // Anywhere else `o` changes nothing and says nothing: a PDF's pages,
    // text.
    let pdf = few_fmt_pdf::test_support::PdfBuilder::new().page(612.0, 792.0);
    let mut a = comic_app(super::pdf::opened(&dir, "one.pdf", &pdf));
    draw_pages(&mut a);
    let before = a.page_drawings();
    press(&mut a, "o");
    assert_eq!((a.message(), a.page_drawings()), (None, before));
    let mut a = app_lines(30, Preset::Default);
    let top = a.file().viewport.top();
    press(&mut a, "o");
    assert_eq!((a.message(), a.file().viewport.top()), (None, top));
}
