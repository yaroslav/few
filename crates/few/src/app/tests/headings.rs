//! Headings: `]` and `[` move between a document's headings, `c` shows its
//! contents and goes to the one picked; the terminal's title is the
//! document's own.

use std::path::Path;

use few_doc::UnitPlace;
use few_fmt_pdf::test_support::PdfBuilder;
use few_graphics::Protocol;

use super::colours::{Dir, options};
use super::html::showing;
use super::html_article::news;
use super::pdf::{app_of, open_path, opened, rows};
use super::stdin::Piped;
use super::*;
use crate::app::Graphics;
use crate::origin::{Highlighting, StdinBytes, open_stdin};

/// The text rows of a frame of `a` (all but the bottom row), trailing blanks
/// cut.
fn text_rows(f: &Frame) -> Vec<String> {
    (0..f.height() - 1)
        .map(|y| row_text(f, y).trim_end().to_owned())
        .collect()
}

/// A page whose headings, of levels 1 to 3, each stand over its count of
/// paragraphs, after a paragraph of its own.
fn sections(headings: &[(u8, &str, usize)]) -> String {
    let mut page =
        String::from("<!doctype html><p>Before any heading.</p>\n");
    for (level, title, paragraphs) in headings {
        page.push_str(&format!("<h{level}>{title}</h{level}>\n"));
        for n in 0..*paragraphs {
            page.push_str(&format!("<p>{title} says {n}.</p>\n"));
        }
    }
    page
}

#[test]
fn headings_move_and_the_contents_jumps() {
    let dir = Dir::new("headings-move");
    // The last too near the end to come on top.
    let headings = [
        (1, "One", 20),
        (2, "Two", 20),
        (3, "Three", 20),
        (2, "Four", 20),
        (1, "Five", 2),
    ];
    let path = dir.file("page.html", sections(&headings).as_bytes());
    let mut a = showing(&path, &[], (80, 24), &mut Vec::new());
    let top = |a: &mut App| text_rows(&frame(a))[0].clone();
    assert_eq!(top(&mut a), "Before any heading.");
    press(&mut a, "[");
    assert_eq!(a.message(), Some("No heading above"));
    press(&mut a, "]");
    assert_eq!(top(&mut a), "# One");
    press(&mut a, "2]");
    assert_eq!(top(&mut a), "### Three");
    press(&mut a, "[");
    assert_eq!(top(&mut a), "## Two");
    press(&mut a, "''");
    assert_eq!(top(&mut a), "### Three");

    // The contents: each heading indented by its level, the section on top
    // marked.
    press(&mut a, "c");
    let f = frame(&mut a);
    let rows = text_rows(&f);
    let at = |title: &str| {
        let y = rows.iter().position(|r| r.contains(&format!("│ {title}")));
        let y = y.unwrap_or_else(|| panic!("{title} in {rows:#?}"));
        let x = rows[y].chars().position(|c| c == '│').unwrap() as u16;
        (y, x)
    };
    let (first, x) = at("One");
    assert!(rows[first - 1].contains(" Headings "), "{rows:#?}");
    assert!(
        rows[first + 5].contains(" ↑↓ pick · Enter go · Esc close "),
        "{rows:#?}"
    );
    let listed: Vec<&str> = rows[first..first + 5]
        .iter()
        .map(|r| {
            r[r.find('│').unwrap() + '│'.len_utf8()..]
                .trim_end_matches(['│', ' '])
        })
        .collect();
    assert_eq!(
        listed,
        [" One", "   Two", "     Three", "   Four", " Five"],
        "{rows:#?}"
    );
    let marked = |y: usize| reversed(&f, x + 2, y as u16);
    let marks: Vec<bool> = (first..first + 5).map(marked).collect();
    assert_eq!(marks, [false, false, true, false, false]);

    // `j` and Enter: the next one on top, the box closed.
    press(&mut a, "j");
    feed(&mut a, [enter()]);
    let rows = text_rows(&frame(&mut a));
    assert_eq!(rows[0], "## Four");
    assert!(!rows.iter().any(|r| r.contains(" Headings ")), "{rows:#?}");

    // A count past the last goes to it, near the end the last screen; past it
    // there is none, though it shows below the top.
    press(&mut a, "50]");
    let end = text_rows(&frame(&mut a));
    assert!(
        end[0] != "# Five" && end.contains(&"# Five".to_owned()),
        "{end:#?}"
    );
    press(&mut a, "]");
    assert_eq!(a.message(), Some("No more headings"));
    assert_eq!(top(&mut a), end[0]);

    // The help lists their keys under View, after the line numbers.
    feed(&mut a, [AppEvent::Resize(80, 60)]);
    press(&mut a, "?");
    let rows = text_rows(&frame(&mut a));
    let view = rows.iter().position(|r| r.contains("│ View ")).unwrap();
    let said: Vec<String> = rows[view + 3..view + 6]
        .iter()
        .map(|r| r.split_whitespace().skip(1).collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        said,
        [
            "] Go to the next heading │",
            "[ Go to the previous heading │",
            "c Show the headings, to pick one │",
        ],
        "{rows:#?}"
    );

    // The keys line names them, whole at 80 columns, where there are
    // headings, and only there: the line, after `typed`, and what of it shows
    // in the keys' colour.
    let keys = |path: &Path, typed: &str| {
        let mut a =
            showing(path, &["--keys-line"], (80, 24), &mut Vec::new());
        press(&mut a, typed);
        let f = frame(&mut a);
        let keyed: String = (0..f.width())
            .map(|x| {
                let c = f.buf.cell((x, 23)).unwrap();
                let key = c.fg == Color::Cyan
                    && c.modifier.contains(Modifier::BOLD);
                if key { c.symbol() } else { " " }
            })
            .collect();
        let keyed = keyed.split_whitespace().collect::<Vec<_>>().join(" ");
        (row_text(&f, 23).trim().to_owned(), keyed)
    };
    let line = "/ find · v source · a article · [ ] c headings · w widest · \
                ? help · q quit";
    assert_eq!(keys(&path, ""), (line.into(), "/ v a [ ] c w ? q".into()));
    // A page's article: every key of an item takes the keys' colour, and no
    // word of what it does.
    let line =
        "/ find · v source · a full page · [ ] c headings · ? help · q quit";
    assert_eq!(keys(&news(), "a"), (line.into(), "/ v a [ ] c ? q".into()));
    let text = dir.file("notes.txt", b"# Not a heading\n");
    let line = "/ find · e edit · w wrap · ? help · q quit";
    assert_eq!(keys(&text, ""), (line.into(), "/ e w ? q".into()));

    // A man page piped in, as `man` hands it to a pager: its sections are its
    // headings, found as the page comes, while it is still coming.
    let page = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-man/tests/fixtures/lsdemo.man"),
    )
    .unwrap();
    let mut p = Piped::new(options(&["--keys-line"]), 80, 24);
    let contents = |a: &mut App| {
        press(a, "c");
        let rows = text_rows(&frame(a));
        feed(a, [esc()]);
        let first =
            rows.iter().position(|r| r.contains(" Headings ")).unwrap() + 1;
        // Each line between the box's sides.
        (rows[first..].iter())
            .take_while(|r| !r.contains(" ↑↓ pick "))
            .map(|r| r.split('│').nth(1).unwrap().trim().to_owned())
            .collect::<Vec<_>>()
    };
    // Up to DESCRIPTION's line: two sections came.
    p.write(&page[..367]);
    assert_eq!(contents(&mut p.app), ["NAME", "SYNOPSIS"]);
    let f = frame(&mut p.app);
    let line = "/ find · [ ] c headings · w wrap · ? help · q quit";
    assert_eq!(row_text(&f, 23).trim(), line);
    // The rest: `]` goes on to DESCRIPTION, and the contents list every
    // section.
    p.write(&page[367..]);
    press(&mut p.app, "2]");
    assert_eq!(top(&mut p.app), "SYNOPSIS");
    press(&mut p.app, "]");
    assert_eq!(top(&mut p.app), "DESCRIPTION");
    let sections = [
        "NAME",
        "SYNOPSIS",
        "DESCRIPTION",
        "ENVIRONMENT",
        "EXIT STATUS",
        "EXAMPLES",
        "SEE ALSO",
        "HISTORY",
    ];
    assert_eq!(contents(&mut p.app), sections);
}

/// How long a page's text may take to be read here.
const WAIT: Duration = Duration::from_secs(30);

/// The row on top of the current view: its block and which of its rows.
fn top_of(a: &App) -> Anchor {
    a.files[a.current].viewport.top()
}

#[test]
fn a_pdfs_bookmarks_move_both_views_and_pages_found_later_join() {
    // Four pages LaTeX typeset, its outline's sections from page 1 on.
    let latex = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-pdf/tests/fixtures/latex.pdf");
    let kitty = || Graphics::Known(Some(Protocol::Kitty));
    let mut a = app_of(open_path(&latex), (80, 24), kitty());
    // Reading a page's text reads the outline first.
    let pages = a.files[0].book.clone().unwrap();
    assert_eq!(pages.has_text(WAIT), Some(true));
    // On its pages: the first section's page, from the row holding its
    // bookmark's height, whose first line the text view shows from.
    press(&mut a, "]");
    assert_eq!(top_of(&a).block, BlockId(1));
    press(&mut a, "v");
    assert_eq!(rows(&mut a)[0], "# 1 Looks of the Words");
    press(&mut a, "]");
    assert_eq!(rows(&mut a)[0], "## 1.1 A List and Some Code");

    // No outline: the headings its pages read so far show by their size, a
    // page with none in between.
    let dir = Dir::new("headings-pdf");
    let pdf = (PdfBuilder::new().page(612.0, 792.0))
        .text(72.0, 720.0, 18.0, "First")
        .text(72.0, 690.0, 10.0, "Words under it.")
        .page(612.0, 792.0)
        .text(72.0, 690.0, 10.0, "Words alone.")
        .page(612.0, 792.0)
        .text(72.0, 720.0, 18.0, "Later")
        .text(72.0, 690.0, 10.0, "Words under it.");
    let mut a = app_of(opened(&dir, "sized.pdf", &pdf), (80, 24), kitty());
    // None read: no heading, so the key does nothing.
    press(&mut a, "]");
    assert_eq!((top_of(&a), a.message()), (Anchor::start(BlockId(0)), None));
    let pages = a.files[0].book.clone().unwrap();
    pages.text_at(UnitPlace { unit: 0, y: 0.0 }, WAIT);
    press(&mut a, "]");
    let first = top_of(&a);
    assert_eq!(first.block, BlockId(0));
    assert!(first.offset > 0, "{first:?}");
    press(&mut a, "]");
    assert_eq!(a.message(), Some("No more headings"));
    assert_eq!(top_of(&a), first);
    // The third page read: its heading joins, and `]` goes there.
    pages.text_at(UnitPlace { unit: 2, y: 0.0 }, WAIT);
    press(&mut a, "]");
    assert_eq!(top_of(&a).block, BlockId(2));
    press(&mut a, "[");
    assert_eq!(top_of(&a), first);
}

#[test]
fn the_terminal_title_is_the_documents_own() {
    let dir = Dir::new("headings-title");
    // The title last set: a frame sets it only when it changes.
    let mut last = String::new();
    let mut title = |a: &mut App| {
        frame(a);
        if let Some(set) = a.take_title_text() {
            last = set;
        }
        last.clone()
    };
    // A page's title, its white space collapsed; its source keeps it.
    let page = dir.file(
        "page.html",
        b"<!doctype html><title> A\n Page </title><h1>One</h1>",
    );
    let mut a = showing(&page, &[], (80, 24), &mut Vec::new());
    let t = title(&mut a);
    assert!(t.starts_with("A Page - "), "{t:?}");
    press(&mut a, "v");
    let t = title(&mut a);
    assert!(t.starts_with("A Page - "), "{t:?}");
    // What steers how text runs (a right-to-left override, an isolate) never
    // reaches it.
    let steered = dir.file(
        "steered.html",
        "<!doctype html><title>Red\u{202E} Fox\u{2067}</title><h1>One</h1>"
            .as_bytes(),
    );
    let mut a = showing(&steered, &[], (80, 24), &mut Vec::new());
    let t = title(&mut a);
    assert!(t.starts_with("Red Fox - "), "{t:?}");
    // A markdown file's front matter's title.
    let notes = dir.file("notes.md", b"---\ntitle: Notes\n---\n# Brewing\n");
    let mut a = showing(&notes, &[], (80, 24), &mut Vec::new());
    assert!(title(&mut a).starts_with("Notes - "));
    // A long title is cut, so the position still shows.
    let long = format!(
        "<!doctype html><title>{}</title><p>Text.</p>",
        "Long ".repeat(60)
    );
    let long = dir.file("long.html", long.as_bytes());
    let mut a = showing(&long, &[], (80, 24), &mut Vec::new());
    let t = title(&mut a);
    assert!(
        t.ends_with("Long… - END") && t.chars().count() <= 128,
        "{t:?}"
    );
    // A PDF's Title.
    let pdf = PdfBuilder::new()
        .title("A Paper")
        .page(612.0, 792.0)
        .text(72.0, 700.0, 10.0, "Words.");
    let mut a = App::new(
        vec![opened(&dir, "paper.pdf", &pdf)],
        options(&[]),
        (80, 24),
    );
    a.start_commands(&mut Vec::new());
    let t = title(&mut a);
    assert!(t.starts_with("A Paper - "), "{t:?}");
    // A title that says nothing: the file's name.
    let blank = dir
        .file("blank.html", b"<!doctype html><title> </title><p>Text.</p>");
    let mut a = showing(&blank, &[], (80, 24), &mut Vec::new());
    assert!(title(&mut a).starts_with("blank.html - "));
    // Standard input: none, whatever its page says.
    let opts = options(&[]);
    let page: Arc<dyn ByteStore> = Arc::new(MemStore::new(
        b"<!doctype html><title>Piped</title><h1>One</h1>".to_vec(),
    ));
    let (doc, stream) =
        open_stdin(StdinBytes::InPlace(page), &Highlighting::of(&opts))
            .unwrap();
    let view = FileView::new("stdin".to_owned(), doc).with_stream(stream);
    let mut a = App::new(vec![view], opts, (80, 24));
    a.start_commands(&mut Vec::new());
    assert_eq!(text_rows(&frame(&mut a))[0], "# One");
    assert_eq!(a.take_title(), None);
}
