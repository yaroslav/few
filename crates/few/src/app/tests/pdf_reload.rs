//! A PDF that changes on disk: rewritten, it is opened again at the same page
//! and zoom (the fit, for pages of another size); still being written, the
//! old view stays and says why once; both views share the new reading; the
//! text view opened first after a rewrite shows the file as it is; text that
//! comes keeps the line on top; and a PDF read in place says so.

use std::path::Path;

use few_doc::ImageZoom;
use few_fmt_pdf::test_support::PdfBuilder;
use few_graphics::Protocol;

use super::colours::Dir;
use super::pdf::{app_of, draw_pages, open_path, rows, still};
use super::*;
use crate::app::Graphics;

const KITTY: Graphics = Graphics::Known(Some(Protocol::Kitty));

/// Pages of `size` points, each saying `word N` in four paragraphs down it (N
/// its number), at the heights the text-view tests use: 700, 500, 300 and 100
/// pt up from the foot of a US Letter page.
fn worded(word: &str, pages: usize, size: (f32, f32)) -> Vec<u8> {
    (1..=pages)
        .fold(PdfBuilder::new(), |pdf, n| {
            let pdf = pdf.page(size.0, size.1);
            [700.0, 500.0, 300.0, 100.0].into_iter().enumerate().fold(
                pdf,
                |pdf, (k, y)| {
                    pdf.text(72.0, y, 10.0, &format!("{word} {n}.{k}")).text(
                        72.0,
                        y - 12.0,
                        10.0,
                        "goes on",
                    )
                },
            )
        })
        .build()
}

const LETTER: (f32, f32) = (612.0, 792.0);

/// A key that moves nothing: the look before it reloads a changed file.
fn look(a: &mut App) -> Vec<Command> {
    feed(a, [ctrl('l')])
}

/// `bytes` written over the file at `path`, as an editor or a TeX run saves
/// it.
fn rewrite(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn a_pdf_rewritten_on_disk_is_opened_again_at_the_same_page() {
    let dir = Dir::new("pdf-rewritten");
    let path = dir.file("paper.pdf", &worded("alpha", 3, LETTER));
    let mut a = app_of(open_path(&path), (40, 8), KITTY);
    draw_pages(&mut a);
    // Halfway down page 2: a page of 24 rows with a blank row above it.
    press(&mut a, "39j");
    let top = a.file().viewport.top();
    rewrite(&path, &worded("zulu", 3, LETTER));
    look(&mut a);
    assert_eq!(a.message(), Some("The file changed on disk, reloaded"));
    assert_eq!(a.file().viewport.top(), top);
    // What shows is the file as it is now.
    press(&mut a, "v");
    assert!(rows(&mut a)[0].starts_with("zulu 2."), "{:?}", rows(&mut a));
}

/// Whether `bytes` delete kitty image `id`.
fn deletes(bytes: &[u8], id: u32) -> bool {
    let delete = format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
    bytes.windows(delete.len()).any(|w| w == delete.as_bytes())
}

#[test]
fn quitting_right_after_a_reload_deletes_the_old_pages_from_the_terminal() {
    // The look before `q` reads the rewritten file anew, and few quits
    // without drawing another frame: the old pages' images go with what
    // quitting writes.
    let dir = Dir::new("pdf-reload-quit");
    let path = dir.file("paper.pdf", &worded("alpha", 3, LETTER));
    let mut a = app_of(open_path(&path), (40, 8), KITTY);
    draw_pages(&mut a);
    let ids = a.page_ids_sent();
    assert!(!ids.is_empty());
    rewrite(&path, &worded("zulu", 3, LETTER));
    press(&mut a, "q");
    assert_eq!(a.message(), Some("The file changed on disk, reloaded"));
    let cleanup = a.take_image_cleanup(false);
    for id in ids.iter().map(|r| r.start) {
        assert!(deletes(&cleanup, id), "image {id} left in the terminal");
    }
}

#[test]
fn switching_files_after_a_reload_deletes_old_pages_with_the_next_frame() {
    let dir = Dir::new("pdf-reload-switch");
    let path = dir.file("paper.pdf", &worded("alpha", 3, LETTER));
    let notes = dir.file("notes.txt", b"just words\n");
    let mut a =
        App::new(vec![open_path(&path), open_path(&notes)], still(), (40, 8));
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(KITTY);
    draw_pages(&mut a);
    let ids = a.page_ids_sent();
    assert!(!ids.is_empty());
    rewrite(&path, &worded("zulu", 3, LETTER));
    // The look before `:n` reads the file anew; the next frame is the other
    // file's.
    press(&mut a, ":n");
    let f = frame(&mut a);
    let sent: Vec<u8> = f
        .graphics
        .iter()
        .flat_map(|g| g.bytes.iter().copied())
        .collect();
    for id in ids.iter().map(|r| r.start) {
        assert!(deletes(&sent, id), "image {id} left in the terminal");
    }
}

#[test]
fn a_reload_while_the_text_shows_keeps_the_pages_zoom_and_pan() {
    let dir = Dir::new("pdf-reload-parked-zoom");
    let path = dir.file("paper.pdf", &worded("alpha", 3, LETTER));
    let mut a = app_of(open_path(&path), (40, 8), KITTY);
    draw_pages(&mut a);
    press(&mut a, "++");
    draw_pages(&mut a);
    press(&mut a, "l");
    let (zoom, pan) = (a.file().image.zoom(), a.file().hscroll);
    assert!(zoom != ImageZoom::Fit && pan > 0);
    press(&mut a, "v");
    assert!(a.file().paged.is_none());

    // The same pages written anew while the text shows: back on the pages,
    // the zoom and the pan are theirs still.
    rewrite(&path, &worded("bravo", 3, LETTER));
    look(&mut a);
    assert_eq!(a.message(), Some("The file changed on disk, reloaded"));
    press(&mut a, "v");
    assert!(a.file().paged.is_some());
    assert_eq!((a.file().image.zoom(), a.file().hscroll), (zoom, pan));

    // Pages of another size: their fit.
    press(&mut a, "v");
    rewrite(&path, &worded("charlie", 3, (400.0, 600.0)));
    look(&mut a);
    press(&mut a, "v");
    assert_eq!(
        (a.file().image.zoom(), a.file().hscroll),
        (ImageZoom::Fit, 0)
    );
}
