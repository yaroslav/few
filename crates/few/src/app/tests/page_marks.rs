//! Marks in a PDF: kept as a page and a height on it, so a mark comes back to
//! the same place on its page through zooms, resizes and reloads, its letter
//! on the row of the page holding that height (a page's top on its first row
//! of pixels). Its pages and its text share one set of marks, and the place
//! before a jump: a mark set in the text keeps its line too, which the text
//! shows while it is there.

use std::ops::Range;
use std::time::Duration;

use few_doc::{UnitPlace, VisibleRow};
use few_fmt_pdf::test_support::PdfBuilder;
use few_graphics::Protocol;
use proptest::prelude::*;

use super::colours::Dir;
use super::pdf::{app_of, draw_pages, lettered, open_path, opened, rows};
use super::*;
use crate::app::Graphics;
use crate::app::marks::Spot;

const KITTY: Graphics = Graphics::Known(Some(Protocol::Kitty));

/// The rows the frame shows, each the page and its row there.
fn shown(a: &mut App) -> Vec<VisibleRow> {
    a.with_view(|v, p| v.visible_rows(p))
}

/// The screen row whose mark column flags `mark`, and the page and the page's
/// row it is.
fn flagged(a: &mut App, mark: char) -> Option<(u16, u64, usize)> {
    let f = frame(a);
    let flag = format!("⚑{mark}");
    let y =
        (0..f.height() - 1).find(|&y| row_text(&f, y).starts_with(&flag))?;
    let row = shown(a)[usize::from(y)];
    Some((y, row.block.0, row.row))
}

/// The page on top and its row there.
fn top(a: &App) -> (u64, u32) {
    let top = a.file().viewport.top();
    (top.block.0, top.offset)
}

// ---- one set of marks for a PDF's pages and its text ----

/// The text of `pages` of the current PDF read, as its worker reads it, and
/// the view told that it came.
fn read_text(a: &mut App, pages: Range<u32>) {
    let book = a.file().book.clone().expect("a PDF");
    for page in pages.clone() {
        book.text_at(
            UnitPlace { unit: page, y: 0.5 },
            Duration::from_secs(5),
        );
    }
    let blocks = u64::from(pages.start) << 32..u64::from(pages.end) << 32;
    feed(a, [AppEvent::Remade { file: 0, blocks }]);
}

/// What the row flagging `mark` shows right of the mark column.
fn flagged_text(a: &mut App, mark: char) -> Option<String> {
    let f = frame(a);
    let flag = format!("⚑{mark} ");
    (0..f.height() - 1).find_map(|y| {
        let row = row_text(&f, y);
        Some(row.strip_prefix(&flag)?.trim_end().to_owned())
    })
}

/// Three pages, each of its own size in points, without text.
fn sized_pages(sizes: [(u16, u16); 3]) -> PdfBuilder {
    sizes.into_iter().fold(PdfBuilder::new(), |pdf, (w, h)| {
        pdf.page(f32::from(w), f32::from(h))
    })
}

#[test]
fn the_texts_marks_survive_a_reload_while_their_page_does() {
    let dir = Dir::new("text-mark-reload");
    let path = dir.file("paper.pdf", &lettered(6).build());
    let mut a = app_of(open_path(&path), (40, 14), KITTY);
    draw_pages(&mut a);
    press(&mut a, "v");
    read_text(&mut a, 0..6);
    press(&mut a, "2g5jma");
    press(&mut a, "5g5jmb");
    // `''` would come back to page 5.
    press(&mut a, "g");

    std::fs::write(&path, lettered(3).build()).unwrap();
    feed(&mut a, [ctrl('l')]);
    assert_eq!(
        a.message(),
        Some("The file changed on disk, reloaded; mark b was past the end")
    );
    // The place before the jump, past the last page, is forgotten without a
    // word.
    press(&mut a, "''");
    assert_eq!(rows(&mut a)[0], "   ── page 1 ──");
    assert_eq!(a.message(), None);
    // The line at the mark's height in the file as it is now, the same words.
    press(&mut a, "'a");
    read_text(&mut a, 1..2);
    assert_eq!(
        flagged_text(&mut a, 'a').as_deref(),
        Some("bravo 2 goes on")
    );
    press(&mut a, "'b");
    assert_eq!(a.message(), Some("No mark 'b'"));
    // In the pages too.
    press(&mut a, "v");
    draw_pages(&mut a);
    press(&mut a, "g'a");
    assert_eq!(
        flagged(&mut a, 'a').map(|(y, page, _)| (y, page)),
        Some((0, 1))
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever the pages' sizes, the window and the zoom: a mark at any
    /// height of any page shows its letter on a row of that page, and `'`
    /// puts a row of that page on top, or shows the last screen with the
    /// letter on it, never a row past the end. A mark set with `m` at the
    /// zoom in use comes back to the row it was set on (from the blank row
    /// above a page for its first row of pixels).
    #[test]
    fn a_page_marks_letter_sits_on_a_row_of_its_page_at_every_zoom(
        sizes in prop::array::uniform3((60u16..1200, 60u16..1200)),
        page in 0u32..3,
        y in 0.0f32..1.0,
        zoom in -3i8..7,
        width in 24u16..90,
        height in 5u16..20,
        from_the_end: bool,
        down in 0u16..200,
    ) {
        let dir = Dir::new("page-mark-props");
        let view = opened(&dir, "pages.pdf", &sized_pages(sizes));
        // Where nothing draws pictures, a zoom shows at once; without text,
        // the pages stay.
        let mut a = app_of(view, (width, height), Graphics::Known(None));
        prop_assert!(a.file().paged.is_some());
        let place = UnitPlace { unit: page, y };
        a.file_mut()
            .marks
            .set('a', Spot::Page { place, line: None });
        let key = if zoom < 0 { "-" } else { "+" };
        for _ in 0..zoom.unsigned_abs() {
            press(&mut a, key);
        }
        press(&mut a, if from_the_end { "G" } else { "g" });
        press(&mut a, "'a");

        let rows = shown(&mut a);
        let text_rows = usize::from(height - 1);
        let at_end = a.with_view(|v, p| v.at_end(p));
        prop_assert!(
            rows[0].block.0 == u64::from(page) || at_end,
            "{:?} on top of page {}",
            rows[0],
            page
        );
        let (_, flagged_page, _) =
            flagged(&mut a, 'a').expect("the letter shows");
        prop_assert_eq!(flagged_page, u64::from(page));
        // A screen with rows past the end shows the whole document.
        let first = rows[0].block.0 == 0 && rows[0].row == 0;
        prop_assert!(
            rows.len() == text_rows || first,
            "{} of {} rows",
            rows.len(),
            text_rows
        );

        // Set with `m`, at the zoom in use, from a row of the pages.
        press(&mut a, "g");
        if down > 0 {
            press(&mut a, &format!("{down}j"));
        }
        let (block, row) = top(&a);
        press(&mut a, "mb");
        press(&mut a, if from_the_end { "g" } else { "G" });
        press(&mut a, "'b");
        let opts = a.layout_opts();
        let shown = a.file().doc.block(BlockId(block));
        let image = shown.as_image().unwrap();
        let fit = image.fit(&opts);
        match image.image_row(row as usize, &fit) {
            // A row of pixels below the page's first: that row.
            Some(r) if r > 0 => prop_assert_eq!(top(&a), (block, row)),
            // Its first, or the blank row above it: the page's top, from that
            // blank row.
            Some(_) => prop_assert_eq!(top(&a), (block, 0)),
            None if row < fit.top => prop_assert_eq!(top(&a), (block, 0)),
            // The blank row below a page: the next page's top, unless that is
            // past the last screen's top.
            None => prop_assert!(
                top(&a) == (block + 1, 0) || a.with_view(|v, p| v.at_end(p)),
                "{:?} from {:?}",
                top(&a),
                (block, row)
            ),
        }
    }
}
