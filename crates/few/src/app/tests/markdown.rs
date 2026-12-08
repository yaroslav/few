//! Markdown files in the app: a markdown file opens as its preview, or as its
//! source where the setting says so, `v` showing the other from where the
//! first was through the lines the preview's blocks come from; `-l markdown`
//! and `--format text` show its text alone, `--format markdown` a preview of
//! any file or of standard input, and a file too large for a preview its
//! source, saying so.

use std::path::Path;
use std::sync::Arc;

use super::colours::{Dir, options};
use super::pdf::opened_when_done;
use super::stdin::{Piped, info, run};
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// The file at `path` as few opens one named on the command line with
/// `opts`, at `size`, its start commands run and its lines counted.
fn showing(path: &Path, opts: Options, size: (u16, u16)) -> App {
    let origin = FileOrigin::new(path.to_owned())
        .with_highlighting(Highlighting::of(&opts));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let view = FileView::open(name, Arc::new(origin)).unwrap();
    let mut a = App::new(vec![view], opts, size);
    let mut out = Vec::new();
    a.start_commands(&mut out);
    out.push(Command::RestartIndexing { file: 0 });
    run(&mut a, out);
    a
}

/// Presses `keys` and does what the runtime would of what they ask for.
fn press_run(a: &mut App, keys: &str) -> Vec<Command> {
    let out = press(a, keys);
    run(a, out)
}

/// The text rows of a frame of `a` (all but the bottom row), trailing blanks
/// cut.
fn text_rows(a: &mut App) -> Vec<String> {
    let f = frame(a);
    (0..f.height() - 1)
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect()
}

#[test]
fn a_markdown_file_opens_in_the_view_its_settings_say() {
    let dir = Dir::new("md-settings");
    let words = b"# Notes\n\nSome *words*.\n";
    let notes = dir.file("notes.md", words);
    let text = dir.file("notes.txt", words);
    let preview = ["# Notes", "═══════"];
    let source = ["# Notes", ""];
    // (the file, the options, its first rows, the info box's row, the first
    // rows `v` shows, when it has another view)
    type Case<'a> = (
        &'a Path,
        Options,
        [&'a str; 2],
        (&'a str, &'a str),
        Option<[&'a str; 2]>,
    );
    let cases: [Case; 5] = [
        (
            &notes,
            options(&[]),
            preview,
            ("Format", "Markdown"),
            Some(source),
        ),
        (
            &notes,
            options(&["--markdown-opens=source"]),
            source,
            ("Syntax", "Markdown"),
            Some(preview),
        ),
        (
            &notes,
            options(&["-l", "markdown"]),
            source,
            ("Syntax", "Markdown"),
            None,
        ),
        (
            &notes,
            options(&["--format", "text"]),
            source,
            ("Syntax", "plain text"),
            None,
        ),
        (
            &text,
            options(&["--format", "markdown"]),
            preview,
            ("Format", "Markdown"),
            Some(source),
        ),
    ];
    // `]` in a source shown first: the next heading's line on top, which `v`
    // shows the preview from.
    let mut two = String::from("# One\n\nWords.\n\n## Two\n");
    two.push_str(&"\nMore words.\n".repeat(8));
    let two = dir.file("two.md", two.as_bytes());
    let mut a = showing(&two, options(&["--markdown-opens=source"]), (80, 8));
    press_run(&mut a, "]");
    assert_eq!(top_line(&a), 5);
    // A heading written at its end comes in with the text, and `]` goes on to
    // it.
    let mut grown = std::fs::read(&two).unwrap();
    grown.extend_from_slice(b"\n## Three\n");
    std::fs::write(&two, grown).unwrap();
    press_run(&mut a, "]");
    assert!(top_line(&a) > 5, "{:?}", a.message());
    press_run(&mut a, "5[");
    assert_eq!(top_line(&a), 1);
    press_run(&mut a, "]");
    press_run(&mut a, "v");
    assert_eq!(text_rows(&mut a)[..2], ["## Two", "──────"]);
    for (path, opts, top, (label, value), other) in cases {
        let said = format!("{} {:?}", path.display(), opts.markdown_opens);
        let mut a = showing(path, opts, (80, 8));
        assert_eq!(text_rows(&mut a)[..2], top, "{said}");
        assert_eq!(info(&mut a, label).as_deref(), Some(value), "{said}");
        // A source shown first has no preview made until `v` asks for it.
        if top == source {
            assert!(a.file().parked().is_none(), "{said}");
        }
        press_run(&mut a, "v");
        match other {
            Some(rows) => assert_eq!(text_rows(&mut a)[..2], rows, "{said}"),
            None => {
                assert_eq!(
                    a.message(),
                    Some("This file has no other view"),
                    "{said}"
                );
                assert_eq!(text_rows(&mut a)[..2], top, "{said}");
            }
        }
    }

    // Piped in with `--format markdown`: nothing shows until all of it came,
    // then its preview.
    let mut p = Piped::new(options(&["--format", "markdown"]), 40, 8);
    p.write(&words[..10]);
    assert!(text_rows(&mut p.app).iter().all(String::is_empty));
    assert_eq!(info(&mut p.app, "Markdown").as_deref(), Some("arriving…"));
    p.write(&words[10..]);
    let out = p.end(None);
    if out
        .iter()
        .any(|c| matches!(c, Command::AwaitOpening { .. }))
    {
        opened_when_done(&mut p.app, out);
    }
    assert_eq!(text_rows(&mut p.app)[..2], preview);

    // Compressed, its source first: as it comes; its preview, asked for
    // before all of it came, is said to be arriving, and then opens beside
    // the viewer, keys working meanwhile.
    let opts = options(&["--markdown-opens=source"]);
    let mut p = Piped::unpacked("notes.md.gz", "notes.md", opts, 60, 8);
    p.write(&words[..10]);
    press_run(&mut p.app, "v");
    assert_eq!(
        p.app.message(),
        Some("Can't show the preview of notes.md.gz: it is still arriving")
    );
    p.write(&words[10..]);
    p.end(None);
    assert_eq!(text_rows(&mut p.app)[..2], source);
    // Its headings, read from what it holds: the one on top, and none past
    // it.
    press_run(&mut p.app, "]");
    assert_eq!(p.app.message(), Some("No more headings"));
    let gate = Arc::new(crate::origin::OpenGate::default());
    crate::origin::hold_openings(&gate);
    let out = press(&mut p.app, "v");
    assert!(text_rows(&mut p.app).iter().all(String::is_empty));
    let shown = status(&mut p.app);
    assert!(shown.contains("Markdown · opening…"), "{shown}");
    gate.release();
    opened_when_done(&mut p.app, out);
    assert_eq!(text_rows(&mut p.app)[..2], preview);
    crate::origin::stop_holding_openings();

    // Too large to show as a preview: its source, saying so; `v` says it
    // again and stays, and the status line offers no preview. So too once `v`
    // from a source shown first finds it.
    crate::origin::lower_pages_within(1 << 10);
    let too_large = "This file is too large to show as a preview";
    for (args, said) in [
        (&[][..], Some(too_large)),
        (&["--markdown-opens=source"], None),
    ] {
        let mut a = showing(&notes, options(args), (60, 8));
        assert_eq!(text_rows(&mut a)[..2], source, "{args:?}");
        assert_eq!(a.message(), said, "{args:?}");
        for _ in 0..2 {
            press_run(&mut a, "v");
            assert_eq!(a.message(), Some(too_large), "{args:?}");
            assert_eq!(text_rows(&mut a)[..2], source, "{args:?}");
        }
        feed(&mut a, [ctrl('l')]);
        let shown = status(&mut a);
        assert!(!shown.contains("v preview"), "{args:?}: {shown}");
    }
}

#[test]
fn a_framed_tables_cell_wider_than_the_window_scrolls_to_its_end_and_back() {
    let dir = Dir::new("md-wide-cell");
    // A note of 300 characters: numbered words, the last one `omega`.
    let mut note: String = (1..=58).map(|n| format!("w{n:03} ")).collect();
    note.push_str("v059 omega");
    assert_eq!(note.chars().count(), 300);
    let page =
        format!("| Name | Note |\n|------|------|\n| first | {note} |\n");
    let path = dir.file("wide.md", page.as_bytes());
    let mut a = showing(&path, options(&[]), (80, 24));
    press_run(&mut a, "w");
    let start = text_rows(&mut a);
    let y = start.iter().position(|r| r.contains("first")).unwrap();
    assert!(start[y].contains("│ w001 w002"), "{start:#?}");
    // Each step right shows more of the note, up to its end and the table's
    // right edge, and no further.
    let mut shown = start.clone();
    let mut steps = 0;
    loop {
        press_run(&mut a, "l");
        let now = text_rows(&mut a);
        if now == shown {
            break;
        }
        shown = now;
        steps += 1;
        assert!(steps < 20, "{shown:#?}");
    }
    assert!(shown[y].ends_with("v059 omega │"), "{shown:#?}");
    // Back to where it started, the same steps left.
    for _ in 0..steps {
        press_run(&mut a, "h");
    }
    assert_eq!(text_rows(&mut a), start);
    // A hit far into the note shows in it.
    super::table::find(&mut a, "w040");
    let rows = text_rows(&mut a);
    assert!(rows[y].contains("w040"), "{rows:#?}");
}
