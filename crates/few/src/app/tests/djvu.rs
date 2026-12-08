//! DjVu files in the app: a DjVu goes every way a PDF goes, through the same
//! book path; a scan says it has no text by what it is called, as a PDF's
//! does.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use few_doc::BlockId;
use few_fmt_pdf::test_support::PdfBuilder;
use few_graphics::Protocol;

use super::colours::Dir;
use super::images::placeholder;
use super::pdf::{app_of, draw_pages, open_path, opened, rows};
use super::stdin::{info, run};
use super::*;
use crate::app::Graphics;
use crate::origin::{FileOrigin, Highlighting};

const KITTY: Graphics = Graphics::Known(Some(Protocol::Kitty));

/// few-fmt-djvu's fixture `name`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-djvu/tests/fixtures")
        .join(name)
}

/// Searches for `pattern` as typed after `/`, running the search as the
/// runtime would.
fn find(a: &mut App, pattern: &str) {
    press(a, &format!("/{pattern}"));
    let out = feed(a, [enter()]);
    run(a, out);
}

/// The block on top.
fn top(a: &App) -> BlockId {
    a.file().viewport.top().block
}

#[test]
fn a_djvu_reads_as_a_pdf_does() {
    // Four pages 1275×1650 at 150 dpi, shown 816×1056 at 100%: in 80×24 of
    // 10×20-pixel cells, its column of 76 cells is page 1 alone on the first
    // screen.
    let mut a = app_of(open_path(&fixture("made.djvu")), (80, 24), KITTY);
    draw_pages(&mut a);
    let f = frame(&mut a);
    // Under the row of the page's margin, two columns in: the page's first
    // cells.
    assert_eq!(symbol(&f, 2, 1), placeholder(0, 0));
    assert_eq!(symbol(&f, 3, 1), placeholder(0, 1));
    assert!(status(&mut a).contains("page 1–1/4"), "{}", status(&mut a));
    let title = a.take_title_text();
    assert!(
        title
            .as_deref()
            .is_some_and(|t| t.starts_with("A Small Book")),
        "{title:?}"
    );

    // Its text a key away, at the same page, and back.
    press(&mut a, "v");
    assert_eq!(rows(&mut a)[0], "── page 1 ──");
    press(&mut a, "v");
    assert!(a.file().paged.is_some());
    assert_eq!(top(&a), BlockId(0));

    // Found first in page 1's heading: the page on top, drawn again with the
    // hit's box.
    find(&mut a, "Woods");
    assert_eq!(top(&a), BlockId(0));
    frame(&mut a);
    let job = a
        .take_decode()
        .expect("the page with the hit is drawn again");
    assert_eq!(job.marks.as_ref().map(|marks| marks.len()), Some(1));

    // The outline: from page 1's top, whose two bookmarks lead to its top,
    // the next is page 4's; the contents list all three, each indented by its
    // level.
    feed(&mut a, [esc()]);
    press(&mut a, "gg");
    press(&mut a, "]");
    assert_eq!(top(&a), BlockId(3));
    press(&mut a, "c");
    let f = frame(&mut a);
    let rows_shown: Vec<String> = (0..f.height())
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect();
    let first = rows_shown
        .iter()
        .position(|row| row.contains("│ Chapter I. Into the Woods"))
        .unwrap_or_else(|| panic!("{rows_shown:#?}"));
    let listed: Vec<&str> = rows_shown[first..first + 3]
        .iter()
        .map(|r| {
            r[r.find('│').unwrap() + '│'.len_utf8()..]
                .trim_end_matches(['│', ' '])
        })
        .collect();
    assert_eq!(
        listed,
        [" Chapter I. Into the Woods", "   A Section", " Turned"],
        "{rows_shown:#?}"
    );
    feed(&mut a, [esc()]);

    // What it says of itself.
    for (label, said) in [
        ("Format", "DjVu"),
        ("Title", "A Small Book"),
        ("Author", "Ann Example"),
        ("Pages", "4"),
        ("Graphics", "kitty"),
    ] {
        assert_eq!(info(&mut a, label).as_deref(), Some(said), "{label}");
    }
    assert!(info(&mut a, "Zoom").is_some());

    // A scan has no text: it says so by what it is, as a PDF does.
    let dir = Dir::new("djvu-scans");
    let pdf = PdfBuilder::new().page(612.0, 792.0).image(
        72.0,
        72.0,
        200.0,
        200.0,
        (2, 2),
        &[200, 30, 30].repeat(4),
    );
    for (view, called) in [
        (open_path(&fixture("scan.djvu")), "DjVu"),
        (opened(&dir, "scan.pdf", &pdf), "PDF"),
    ] {
        let mut a = app_of(view, (80, 24), KITTY);
        press(&mut a, "v");
        assert_eq!(a.message(), Some(&*format!("This {called} has no text")));
        press(&mut a, "/");
        assert_eq!(
            a.message(),
            Some(&*format!("This {called} has no text to search"))
        );
    }

    // A file named to be a DjVu that doesn't start as one.
    let text = dir.file("notes.txt", b"plain words\n");
    let opts = Options {
        format: Some("djvu".to_owned()),
        ..still_options()
    };
    let origin =
        FileOrigin::new(text).with_highlighting(Highlighting::of(&opts));
    let opened = FileView::open("notes.txt".to_owned(), Arc::new(origin));
    assert_eq!(opened.err().as_deref(), Some("not a DjVu file"));
}

/// The options the app tests use.
fn still_options() -> Options {
    super::pdf::still()
}
