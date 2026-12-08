//! Books in the app: an EPUB read as one document from its cover to its last
//! part.

use std::path::{Path, PathBuf};

use few_doc::UnitPlace;
use few_doc::book::block_id;
use few_graphics::Protocol;

use super::colours::Dir;
use super::images::{decode, placeholder};
use super::pdf::{app_of, open_path, opened_when_done, rows, still};
use super::stdin::info;
use super::*;
use crate::app::Graphics;

/// Fixture `name` of the book format's tests: `small3.epub` (pandoc's EPUB 3
/// of a made-up book, its cover an 80×120 px picture, its contents naming two
/// chapters).
pub(super) fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-book/tests/fixtures")
        .join(name)
}

/// The columns of row `y` of `f` that show the cover (kitty's placeholders),
/// the first of them its image row `row`'s first.
pub(super) fn cover_columns(f: &Frame, y: u16, row: usize) -> Vec<u16> {
    let shown: Vec<u16> = (0..f.width())
        .filter(|&x| symbol(f, x, y).starts_with('\u{10EEEE}'))
        .collect();
    if let Some(&first) = shown.first() {
        assert_eq!(symbol(f, first, y), placeholder(row, 0), "row {y}");
    }
    shown
}

/// The parts of the current book read now, as the worker would read them, and
/// the app told.
pub(super) fn read_parts(a: &mut App, parts: std::ops::Range<u32>) {
    let book = a.file().book.clone().unwrap();
    for unit in parts.clone() {
        book.text_at(UnitPlace { unit, y: 0.0 }, Duration::from_secs(10));
    }
    let blocks = block_id(parts.start, 0).0..block_id(parts.end, 0).0;
    feed(a, [AppEvent::Remade { file: 0, blocks }]);
}

/// What the headings box on screen lists, each line inside its border.
fn headings_listed(a: &mut App) -> Vec<String> {
    let shown = rows(a);
    let top = shown
        .iter()
        .position(|row| row.contains("┌ Headings"))
        .unwrap();
    let left = shown[top].chars().position(|c| c == '┌').unwrap();
    (shown[top + 1..].iter())
        .take_while(|row| row.chars().nth(left) == Some('│'))
        .map(|row| {
            let inside: String = row
                .chars()
                .skip(left + 1)
                .take_while(|&c| c != '│')
                .collect();
            inside.trim_end().to_owned()
        })
        .collect()
}

/// The book at `path`, read beside the viewer, shown once its opening ended:
/// at 80×24 with the keys line.
fn opened_beside(path: &Path) -> App {
    let gate = Arc::new(crate::origin::OpenGate::default());
    crate::origin::hold_openings(&gate);
    let view = open_path(path);
    crate::origin::stop_holding_openings();
    let opts = Options {
        keys_line: Some(true),
        ..still()
    };
    let mut a = App::new(vec![view], opts, (80, 24));
    let mut out = Vec::new();
    a.start_commands(&mut out);
    gate.release();
    opened_when_done(&mut a, out);
    a
}

#[test]
fn an_epub_reads_as_one_document_from_its_cover_to_its_last_chapter() {
    let view = open_path(&fixture("small3.epub"));
    let mut a =
        app_of(view, (80, 24), Graphics::Known(Some(Protocol::Kitty)));
    // The cover first, whole on the first screen: 80×120 px in 23 rows of 20
    // px is 460 px tall and 306 px wide, 31 columns of 10 px, from column (80
    // − 31) / 2 = 24. The title comes below it.
    frame(&mut a);
    decode(&mut a);
    let f = frame(&mut a);
    for y in 0..23 {
        assert_eq!(
            cover_columns(&f, y, y.into()),
            (24..55).collect::<Vec<_>>(),
            "row {y}"
        );
    }
    assert!(rows(&mut a).iter().all(|row| !row.contains("A Small Book")));
    assert!(status(&mut a).contains("part 1–1/3"), "{}", status(&mut a));
    // `+` asks the next size up: the fit is 460 / 120 = 383% of the cover's
    // size, and the ladder's next stop 400%, 320×480 px, 32 columns and 24
    // rows from column 24. The cover drawn at the fit stays until that size
    // is drawn, then the middle stays: the view shows from the cover's second
    // row.
    press(&mut a, "+");
    let f = frame(&mut a);
    assert_eq!(cover_columns(&f, 0, 0), (24..55).collect::<Vec<_>>());
    assert!(
        status(&mut a).contains("part 1–1/3 · 400%"),
        "{}",
        status(&mut a)
    );
    decode(&mut a);
    let f = frame(&mut a);
    for y in 0..23 {
        let row = usize::from(y) + 1;
        assert_eq!(
            cover_columns(&f, y, row),
            (24..56).collect::<Vec<_>>(),
            "row {y}"
        );
    }
    // `0` goes back to the fit, drawn anew.
    press(&mut a, "0");
    frame(&mut a);
    decode(&mut a);
    let f = frame(&mut a);
    assert_eq!(cover_columns(&f, 0, 0), (24..55).collect::<Vec<_>>());
    assert!(!status(&mut a).contains("400%"), "{}", status(&mut a));
    // A larger window: 39 rows of 20 px, 780 px tall and 520 px wide, 52
    // columns from column 24, every text row.
    feed(&mut a, [AppEvent::Resize(100, 40)]);
    frame(&mut a);
    decode(&mut a);
    let f = frame(&mut a);
    for y in [0, 29] {
        assert_eq!(
            cover_columns(&f, y, y.into()),
            (24..76).collect::<Vec<_>>(),
            "row {y}"
        );
    }
    assert!(symbol(&f, 24, 38).starts_with('\u{10EEEE}'));
    // In a short window the cover fits seven rows, and the parts come under
    // it: each under its rule, one not read yet its placeholder until its
    // text comes, the line on top staying on top.
    feed(&mut a, [AppEvent::Resize(80, 8)]);
    let into = "── Chapter I. Into the Woods ──";
    for _ in 0..40 {
        if rows(&mut a)[0] == into {
            break;
        }
        press(&mut a, "j");
    }
    assert_eq!(rows(&mut a)[..3], [into, "", "…"]);
    press(&mut a, "ma");
    read_parts(&mut a, 1..4);
    // The text now leaves the mark column on its left, three columns.
    let text = |a: &mut App| -> Vec<String> {
        rows(a)
            .iter()
            .map(|row| row.chars().skip(3).collect())
            .collect()
    };
    assert_eq!(text(&mut a)[..3], [into, "", "# Chapter I. Into the Woods"]);
    // The mark set on the placeholder's rule is still there.
    press(&mut a, "g'a");
    assert_eq!(text(&mut a)[0], into);
    // `]` goes to the next heading of the book's contents, `c` lists them.
    press(&mut a, "g]");
    assert_eq!(text(&mut a)[0], "# Chapter I. Into the Woods");
    press(&mut a, "]");
    assert_eq!(text(&mut a)[0], "## A Clearing");
    feed(&mut a, [AppEvent::Resize(80, 24)]);
    press(&mut a, "c");
    let listed = rows(&mut a).join("\n");
    let titles = [
        "Chapter I. Into the Woods",
        "A Clearing",
        "Chapter II. Out Again",
    ];
    for title in titles.into_iter().chain(["The Road Home"]) {
        assert!(listed.contains(title), "{listed}");
    }
    feed(&mut a, [esc()]);
    // What the book says of itself, its title the terminal's.
    assert_eq!(info(&mut a, "Format").as_deref(), Some("EPUB 3.0"));
    assert_eq!(info(&mut a, "Parts").as_deref(), Some("3"));
    frame(&mut a);
    let title = a.take_title_text().unwrap_or_default();
    assert!(title.starts_with("A Small Book - "), "{title}");
    // A book has no other view, and is no text an editor shows or that grows:
    // its help offers neither, and lists the moves between headings.
    feed(&mut a, [AppEvent::Resize(120, 100)]);
    press(&mut a, "?");
    let help = rows(&mut a).join("\n");
    assert!(help.contains("Quit"), "{help}");
    assert!(help.contains("Show the headings"), "{help}");
    assert!(!help.contains("Edit the file"), "{help}");
    assert!(!help.contains("Follow the file"), "{help}");
    feed(&mut a, [esc()]);
    press(&mut a, "v");
    assert_eq!(a.message(), None);
    press(&mut a, "e");
    assert_eq!(a.message(), Some("Can't edit small3.epub"));

    // An FB2's chapter starts its part: `]` puts its heading on top as an
    // EPUB's, not the part's rule above it; on that heading, none lies above.
    // The zoom keys are the cover's only while it shows: past it `-N` numbers
    // the lines, as in text. Its contents nest a section two columns in from
    // its chapter.
    let fb2 = open_path(&fixture("fb2/small.fb2"));
    let opts = Options {
        keys_line: Some(true),
        ..still()
    };
    let mut a = App::new(vec![fb2], opts, (80, 24));
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(Graphics::Known(Some(Protocol::Kitty)));
    a.start_commands(&mut Vec::new());
    let keys = |a: &mut App| row_text(&frame(a), 23).trim().to_owned();
    assert_eq!(
        keys(&mut a),
        "/ find · + zoom in · [ ] c headings · - zoom out · ? help · q quit"
    );
    read_parts(&mut a, 1..4);
    let into = "# Chapter I. Into the Woods";
    press(&mut a, "]");
    assert_eq!(rows(&mut a)[0], into);
    assert_eq!(keys(&mut a), "/ find · [ ] c headings · ? help · q quit");
    press(&mut a, "-N");
    assert!(a.opts.line_numbers);
    press(&mut a, "-N");
    assert!(!a.opts.line_numbers);
    press(&mut a, "]");
    assert_eq!(rows(&mut a)[0], "## A Section");
    press(&mut a, "g");
    while rows(&mut a)[0] != into {
        press(&mut a, "j");
    }
    press(&mut a, "[");
    assert_eq!(a.message(), Some("No heading above"));
    press(&mut a, "c");
    assert_eq!(
        headings_listed(&mut a),
        [
            " Chapter I. Into the Woods",
            "   A Section",
            " Chapter II. Out Again"
        ]
    );

    // An AZW3 reads as the EPUB it was made from: its cover first, centred in
    // the same columns, then its title page and its chapters, its contents
    // the book's own.
    let view = open_path(&fixture("mobi/small.azw3"));
    let mut a =
        app_of(view, (80, 24), Graphics::Known(Some(Protocol::Kitty)));
    frame(&mut a);
    decode(&mut a);
    let f = frame(&mut a);
    for y in 0..23 {
        assert_eq!(
            cover_columns(&f, y, y.into()),
            (24..55).collect::<Vec<_>>(),
            "row {y}"
        );
    }
    assert!(status(&mut a).contains("part 1–1/3"), "{}", status(&mut a));
    read_parts(&mut a, 1..4);
    press(&mut a, "]");
    assert_eq!(rows(&mut a)[0], "# A Small Book");
    press(&mut a, "]");
    assert_eq!(rows(&mut a)[0], "# Chapter I. Into the Woods");
    press(&mut a, "c");
    assert_eq!(
        headings_listed(&mut a),
        [
            " A Small Book",
            " Chapter I. Into the Woods",
            "   A Clearing",
            " Chapter II. Out Again",
            "   The Road Home"
        ]
    );
    feed(&mut a, [esc()]);
    assert_eq!(info(&mut a, "Format").as_deref(), Some("AZW3"));
    assert_eq!(info(&mut a, "Parts").as_deref(), Some("3"));
    frame(&mut a);
    let title = a.take_title_text().unwrap_or_default();
    assert!(title.starts_with("A Small Book - "), "{title}");

    // A book of one part names no part on its status line: its name and where
    // it is.
    let dir = Dir::new("book-one-part");
    let one = dir.file(
        "one.fb2",
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<FictionBook \
    xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\"><description>\
    <title-info>
<book-title>One</book-title></title-info></description><body><section><title>\
    <p>Only</p>
</title><p>A single part.</p></section></body></FictionBook>",
    );
    let mut a = app_of(open_path(&one), (80, 24), Graphics::Known(None));
    let status = status(&mut a);
    assert!(
        status.contains("one.fb2") && status.contains(" 100%"),
        "{status}"
    );
    assert!(!status.contains("part"), "{status}");

    // A locked book read beside the viewer says what it is and why it can't
    // be shown, and offers no key that needs its text.
    let mut a = opened_beside(&fixture("locked.epub"));
    assert_eq!(
        a.message(),
        Some("Can't show locked.epub: this book is locked (DRM)")
    );
    feed(&mut a, [ctrl('l')]);
    let f = frame(&mut a);
    let status = row_text(&f, 22);
    assert!(status.contains("EPUB · can't be shown"), "{status}");
    assert_eq!(row_text(&f, 23).trim(), "? help · q quit");
    let said = (0..22).map(|y| row_text(&f, y)).collect::<String>();
    assert!(
        said.contains("[book: locked.epub — this book is locked (DRM)]"),
        "{said}"
    );
    // Its archive is no text an editor shows either.
    press(&mut a, "e");
    assert_eq!(a.message(), Some("Can't edit locked.epub"));
    // So a locked AZW3: its record 0, found at the record list's first entry
    // (byte 78), says encryption 2 at its byte 12.
    let mut locked = std::fs::read(fixture("mobi/small.azw3")).unwrap();
    let record0 =
        u32::from_be_bytes(locked[78..82].try_into().unwrap()) as usize;
    locked[record0 + 12..record0 + 14].copy_from_slice(&2u16.to_be_bytes());
    let dir = Dir::new("book-locked-azw3");
    let mut a = opened_beside(&dir.file("locked.azw3", &locked));
    assert_eq!(
        a.message(),
        Some("Can't show locked.azw3: this book is locked (DRM)")
    );
    feed(&mut a, [ctrl('l')]);
    let status = row_text(&frame(&mut a), 22);
    assert!(status.contains("MOBI · can't be shown"), "{status}");
}

#[test]
fn a_book_written_anew_or_touched_is_read_anew_at_the_line_it_showed() {
    let dir = Dir::new("book-reload");
    let bytes = std::fs::read(fixture("guide.epub")).unwrap();
    let path = dir.file("guide.epub", &bytes);
    let mut a = app_of(open_path(&path), (80, 24), Graphics::Known(None));
    // A row well into Sallow Head's part, the second chapter: its second
    // paragraph's second row.
    read_parts(&mut a, 0..5);
    let line = "The first keeper was Bertram,";
    press(&mut a, "3g");
    for _ in 0..20 {
        if rows(&mut a)[0].starts_with(line) {
            break;
        }
        press(&mut a, "j");
    }
    assert!(rows(&mut a)[0].starts_with(line), "{:?}", rows(&mut a));
    press(&mut a, "j");
    let row = rows(&mut a)[0].clone();

    // The same book with a note in its archive's comment, written over it:
    // another length, the same text. `r` reads the book as it is now, its
    // part read anew, and the row stays on top.
    let mut longer = bytes.clone();
    let comment = longer.len() - 2;
    longer[comment..].copy_from_slice(&5u16.to_le_bytes());
    longer.extend(b"again");
    std::fs::write(&path, &longer).unwrap();
    press(&mut a, "r");
    assert_eq!(a.message(), Some("Reloaded"));
    assert_eq!(rows(&mut a)[0], row);
    let size = info(&mut a, "Size").unwrap();
    assert!(
        size.starts_with(&format!("{} bytes", longer.len())),
        "{size}"
    );
    // Touched, it is read anew at the next key, the row again on top.
    let later = std::time::SystemTime::now() + Duration::from_secs(60);
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(later).unwrap();
    feed(&mut a, [ctrl('l')]);
    assert_eq!(a.message(), Some("The file changed on disk, reloaded"));
    assert_eq!(rows(&mut a)[0], row);

    // A share of the book in a part not read yet lands at the part's start,
    // then, once the part is read, at that share within it.
    press(&mut a, "60%");
    let book = a.file().book.clone().unwrap();
    let top = book.place_of(a.file().viewport.top());
    assert_eq!(top.y, 0.0);
    read_parts(&mut a, top.unit..top.unit + 1);
    assert!(status(&mut a).contains(" 60% "), "{}", status(&mut a));
    // So when the part comes with no word of it, read beside the viewer
    // before the next frame (as a part a reload waited for in vain may be):
    // that frame lands it. A book opened afresh, nothing of it read before
    // the jump.
    let mut a = app_of(open_path(&path), (80, 24), Graphics::Known(None));
    press(&mut a, "60%");
    let book = a.file().book.clone().unwrap();
    let top = book.place_of(a.file().viewport.top());
    assert_eq!(top.y, 0.0);
    book.text_at(
        UnitPlace {
            unit: top.unit,
            y: 0.0,
        },
        Duration::from_secs(10),
    );
    assert!(status(&mut a).contains(" 60% "), "{}", status(&mut a));
    // `G` shows the end once its last parts are read: laid out over their
    // placeholders at first, it moves on to the end as they come.
    press(&mut a, "G");
    read_parts(&mut a, 18..22);
    assert!(status(&mut a).contains(" 100% "), "{}", status(&mut a));
    let shown = rows(&mut a);
    assert!(shown[22].ends_with("and watched her go."), "{shown:?}");
}
