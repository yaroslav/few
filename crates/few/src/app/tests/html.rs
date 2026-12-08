//! HTML pages in the app: a page opens as its preview, at its main content
//! when it marks one, beside the viewer when it takes a while; one too large
//! to show as a page, or one the options name as text, shows its source. A
//! page piped in shows once all of it came.

use std::path::Path;
use std::sync::Arc;

use super::colours::{Dir, options};
use super::pdf::opened_when_done;
use super::stdin::{Piped, info};
use super::*;
use crate::origin::{
    FileOrigin, Highlighting, OpenGate, StdinBytes, hold_openings, open_stdin,
};

/// The page at `path` as few opens a file named on the command line with
/// `args`, in a window of `size`, its start commands run (what waits for its
/// opening asked in `out`).
pub(super) fn showing(
    path: &Path,
    args: &[&str],
    size: (u16, u16),
    out: &mut Vec<Command>,
) -> App {
    let opts = options(args);
    let origin = FileOrigin::new(path.to_owned())
        .with_highlighting(Highlighting::of(&opts));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let view = FileView::open(name, Arc::new(origin)).unwrap();
    let mut a = App::new(vec![view], opts, size);
    a.start_commands(out);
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

/// A page with a navigation bar above its main content, longer than a screen
/// of 7 rows.
const NAVIGATED: &str = "<!doctype html>
<title>Notes</title>
<nav><a href=a.html>Home</a> <a href=b.html>About</a></nav>
<main><h1>Welcome</h1>
<p>The first paragraph.</p>
<p>The second paragraph.</p>
<p>The third paragraph.</p>
</main>
";

#[test]
fn a_page_opens_at_its_main_content_with_the_navigation_above() {
    let dir = Dir::new("html-main");
    let page = dir.file("notes.html", NAVIGATED.as_bytes());
    let mut a = showing(&page, &[], (40, 8), &mut Vec::new());
    assert_eq!(
        text_rows(&mut a)[..4],
        ["# Welcome", "═════════", "", "The first paragraph."]
    );
    assert_eq!(info(&mut a, "Format").as_deref(), Some("HTML"));
    assert_eq!(info(&mut a, "Title").as_deref(), Some("Notes"));
    press(&mut a, "g");
    assert_eq!(text_rows(&mut a)[0], "Home About");

    // A page that marks no main content opens at its top.
    let plain =
        dir.file("plain.html", b"<!doctype html><p>One.</p><p>Two.</p>");
    let mut a = showing(&plain, &[], (40, 8), &mut Vec::new());
    assert_eq!(text_rows(&mut a)[..3], ["One.", "", "Two."]);
}

#[test]
fn a_page_too_large_to_show_as_a_page_shows_its_source_and_says_so() {
    let dir = Dir::new("html-too-large");
    let page = dir.file("notes.html", NAVIGATED.as_bytes());
    crate::origin::lower_pages_within(1 << 10);
    let mut a = showing(&page, &[], (60, 8), &mut Vec::new());
    assert_eq!(
        text_rows(&mut a)[..2],
        ["<!doctype html>", "<title>Notes</title>"]
    );
    assert_eq!(
        a.message(),
        Some("This page is too large to show as a page")
    );
    assert_eq!(info(&mut a, "Syntax").as_deref(), Some("HTML"));

    // Piped in: the same, its source over the bytes kept.
    let mut p = Piped::new(options(&[]), 60, 8);
    p.write(NAVIGATED.as_bytes());
    p.end(None);
    assert_eq!(text_rows(&mut p.app)[0], "<!doctype html>");
    assert_eq!(
        p.app.message(),
        Some("This page is too large to show as a page")
    );

    // Found too large once it opened beside the viewer: the same.
    let gate = Arc::new(OpenGate::default());
    hold_openings(&gate);
    let mut out = Vec::new();
    let mut a = showing(&page, &[], (60, 8), &mut out);
    gate.release();
    opened_when_done(&mut a, out);
    assert_eq!(text_rows(&mut a)[0], "<!doctype html>");
    assert_eq!(
        a.message(),
        Some("This page is too large to show as a page")
    );
}

#[test]
fn a_page_piped_in_shows_once_whole_one_redirected_opens_beside_the_viewer() {
    let page = NAVIGATED.as_bytes();
    let mut p = Piped::new(options(&[]), 40, 8);
    // Nothing of it shows while it comes: the status row names standard
    // input.
    p.write(&page[..40]);
    assert!(text_rows(&mut p.app).iter().all(String::is_empty));
    assert!(status(&mut p.app).starts_with(" stdin "));
    assert_eq!(info(&mut p.app, "HTML").as_deref(), Some("arriving…"));
    // Its article is found in all of it.
    press(&mut p.app, "a");
    assert_eq!(
        p.app.message(),
        Some("The article view needs the whole page")
    );
    feed(&mut p.app, [ctrl('l')]);
    p.write(&page[40..]);
    // Read and lowered beside the viewer once all of it came, then shown from
    // its main content.
    let gate = Arc::new(OpenGate::default());
    hold_openings(&gate);
    let out = p.end(None);
    let s = status(&mut p.app);
    assert!(s.contains("HTML · opening…"), "{s}");
    gate.release();
    opened_when_done(&mut p.app, out);
    assert_eq!(text_rows(&mut p.app)[..2], ["# Welcome", "═════════"]);

    // Redirected in, all of it there: opened beside the viewer, as a page
    // from a file is.
    let gate = Arc::new(OpenGate::default());
    hold_openings(&gate);
    let opts = options(&[]);
    let store: Arc<dyn ByteStore> = Arc::new(MemStore::new(page.to_vec()));
    let (doc, stream) =
        open_stdin(StdinBytes::InPlace(store), &Highlighting::of(&opts))
            .unwrap();
    let view = FileView::new("stdin".to_owned(), doc).with_stream(stream);
    let mut a = App::new(vec![view], opts, (40, 8));
    let mut out = Vec::new();
    a.start_commands(&mut out);
    let s = status(&mut a);
    assert!(s.contains("HTML · opening…"), "{s}");
    gate.release();
    opened_when_done(&mut a, out);
    assert_eq!(text_rows(&mut a)[0], "# Welcome");
    // Its article looked for in what came, as a file's is in the file.
    let out = press(&mut a, "a");
    opened_when_done(&mut a, out);
    assert_eq!(a.message(), Some("No article found on this page"));
}
