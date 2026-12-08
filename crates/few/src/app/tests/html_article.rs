//! A page's article: `a` flips a page between its full preview and its
//! article alone, as a reader view finds it (on a worker, the first time,
//! then kept), each keeping its place; `v` from the article shows the source
//! at its own place; `--article` opens pages as their article; a page with
//! none, or too large or deep to look in, says so and stays.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::colours::{Dir, options};
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// The made-up saved news page: a story between a header, a menu, a sidebar
/// and a footer.
pub(super) fn news() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-html/tests/fixtures/news.html")
}

/// The page at `path` as few opens a file named on the command line with
/// `args`, at `size`, its start commands run (what waits asked in `out`).
fn showing(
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
/// cut, and the bottom row.
fn shown(a: &mut App) -> (Vec<String>, String) {
    let f = frame(a);
    let rows = (0..f.height() - 1)
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect();
    (rows, row_text(&f, f.height() - 1))
}

#[test]
fn a_flips_a_page_between_full_preview_and_article_each_keeping_its_place() {
    let mut a = showing(&news(), &[], (100, 12), &mut Vec::new());
    let (full, status) = shown(&mut a);
    assert!(
        status
            .trim_end()
            .ends_with("/ find · v source · a article · ? help · q quit"),
        "{status}"
    );
    press(&mut a, "3j");
    let (moved, _) = shown(&mut a);
    // Its article: the title above, the story, none of what frames it.
    press(&mut a, "a");
    let (rows, status) = shown(&mut a);
    assert_eq!(
        rows[0], "# Harbour bridge reopens after repairs",
        "{rows:#?}"
    );
    assert!(
        status
            .trim_end()
            .ends_with("/ find · v source · a full page · ? help · q quit"),
        "{status}"
    );
    press(&mut a, "G");
    let text = shown(&mut a).0.join("\n");
    for framing in ["Most read", "Advertisement", "Copyright", "Privacy"] {
        assert!(!text.contains(framing), "{framing:?} in {text}");
    }
    let (end, _) = shown(&mut a);
    // Back at the full page where it was, and at the article where it was.
    press(&mut a, "a");
    assert_eq!(shown(&mut a).0, moved);
    press(&mut a, "a");
    assert_eq!(shown(&mut a).0, end);
    press(&mut a, "a");
    press(&mut a, "3k");
    assert_eq!(shown(&mut a).0, full);
    // Help says what `a` does.
    let mut a = showing(&news(), &[], (120, 60), &mut Vec::new());
    press(&mut a, "?");
    let help = shown(&mut a).0.join("\n");
    assert!(
        help.contains("Show the article alone or the full page"),
        "{help}"
    );
    // Markdown is no web page: neither its preview's help nor its source's
    // says `a`.
    let dir = Dir::new("html-article-markdown");
    let notes = dir.file("notes.md", b"# Notes\n\nA line.\n");
    for keys in ["", "v"] {
        let mut a = showing(&notes, &[], (120, 60), &mut Vec::new());
        press(&mut a, keys);
        press(&mut a, "?");
        let help = shown(&mut a).0.join("\n");
        assert!(!help.contains("article"), "{keys:?}: {help}");
    }
}
