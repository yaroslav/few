//! Markdown's preview against independent renderings of the same files:
//! pandoc's page of a README-shaped document, GitHub's own HTML of callouts
//! and task lists, and rows written by hand.

mod common;

use common::{
    fixture, html_fixture, ids, looks, markdown, markdown_with, owned,
    page_at, previewed, rendered, rows, said, shapes, shown, styles_of,
};
use few_doc::{Block, LineNumber};
use ratatui_core::style::Style;

/// `tests/fixtures/doc.md` is a document made for this test, shaped like a
/// project's README: headings of three levels, a framed table with a wide
/// cell, nested lists, a quote, code in a language, inline code, emphasis,
/// links, a picture and a footnote. few-fmt-html's `doc.html` is pandoc's
/// page of it: `pandoc -f gfm -t html5 -s --metadata title=Doc doc.md`
/// (pandoc 3.12.1).
#[test]
fn doc_preview_shows_what_pandoc_s_html_of_it_shows() {
    let (ours, pandoc) = (
        previewed(&fixture("doc.md")),
        page_at(&html_fixture("doc.html")),
    );
    let (shown, theirs) = (shapes(&*ours), shapes(&*pandoc));
    // pandoc's page starts with a title heading of its own, the document's
    // first again.
    assert_eq!(theirs[0], shown[0]);
    let theirs = &theirs[1..];
    assert_eq!(shown.len(), theirs.len());
    // Alike up to the footnote, its reference and its note the last two
    // blocks.
    let notes = shown.len() - 2;
    let first_difference = shown[..notes]
        .iter()
        .zip(theirs)
        .position(|(a, b)| a != b)
        .map(|i| (i, &shown[i], &theirs[i]));
    assert_eq!(first_difference, None);
    // The table's header and its three rows, framed.
    let tables: Vec<&String> =
        shown.iter().filter(|s| s.starts_with("table")).collect();
    assert_eq!(tables.len(), 4, "{tables:#?}");
    assert!(tables.iter().all(|s| s.starts_with("table framed=true")));
    // The footnote in each one's marks: pandoc's reference is its number as a
    // link and its note ends with a link back; the preview writes the number
    // in brackets.
    let (said_ours, said_theirs) = (said(&*ours), said(&*pandoc));
    let reference = "Each option also has a key of the same name in \
                     tally.toml, read from the \
                     folder tally runs in, so a setting used every time \
                     needs no flag; see the \
                     notes.";
    let note = "Every key holds the default of the flag of the same name.";
    assert_eq!(
        said_ours[said_ours.len() - 2..],
        [format!("{reference}[1]"), note.to_owned()]
    );
    assert_eq!(
        said_theirs[said_theirs.len() - 2..],
        [format!("{reference}1"), format!("{note}\u{21a9}\u{fe0e}")]
    );
}

#[test]
fn footnotes_are_numbered_by_first_reference_with_their_notes_at_the_end() {
    let doc = markdown(
        "Tea has a note[^leaf] and a big one[^big], then the first \
         again[^leaf], and \
         one[^nowhere] undefined.\n\
         \n\
         [^big]: The big one.\n\
         \n    It has a second paragraph.\n\
         \n    ```\n    and code\n    ```\n\
         \n\
         [^leaf]: The first.\n\
         \n\
         [^unused]: Never referenced.\n",
    );
    assert_eq!(
        rows(&*doc, 40),
        owned(&[
            "Tea has a note[1] and a big one[2],",
            "then the first again[1], and",
            "one[^nowhere] undefined.",
            "",
            "────────────────────────────────────────",
            "",
            "1. The first.",
            "2. The big one.",
            "",
            "   It has a second paragraph.",
            "",
            "   and code",
        ])
    );
    // A definition inside a note's quote is a note of its own, the page
    // around them kept.
    let doc = markdown(
        "Start[^a] and[^b].\n\n[^a]: outer\n\n    > [^b]: nested in quote\n\n\
         After the notes.\n",
    );
    assert_eq!(
        rows(&*doc, 40),
        owned(&[
            "Start[1] and[2].",
            "",
            "After the notes.",
            "",
            "────────────────────────────────────────",
            "",
            "1. outer",
            "2. nested in quote",
        ])
    );
}

#[test]
fn text_becomes_emoji_and_code_stays_code() {
    let cases: &[(&str, &[&str])] = &[
        ("Tea :tea: time", &["Tea 🍵 time"]),
        ("# Party :tada:", &["Party 🎉"]),
        ("- one :+1:", &["one 👍"]),
        ("| a :tada: |\n|---|\n| b :+1: |", &["a 🎉", "b 👍"]),
        ("[link :tada:](https://example.com/:tada:)", &["link 🎉"]),
        (
            "![a :tada: cup](https://example.com/cup.png)",
            &["[image: a 🎉 cup]"],
        ),
        ("Say `:tada:` here", &["Say :tada: here"]),
        ("```\n:tada:\n```", &[":tada:"]),
        (
            "<https://example.com/:tada:>",
            &["https://example.com/:tada:"],
        ),
        ("<div>\n:tada:\n</div>", &[":tada:"]),
        ("Math $:tada:$ here", &["Math :tada: here"]),
        (
            ":not_one:tada: at 12:30:45 or :Tada:",
            &[":not_one🎉 at 12:30:45 or :Tada:"],
        ),
        ("Inline $x^2$ math", &["Inline x^2 math"]),
        ("$$\n\\frac{a}{b}\n$$", &["\\frac{a}{b}"]),
        ("```mermaid\ngraph TD\n```", &["graph TD"]),
        ("See [[Page]]", &["See [[Page]]"]),
        ("# Title {#id}", &["Title {#id}"]),
        ("Go to www.example.com", &["Go to www.example.com"]),
    ];
    for &(md, want) in cases {
        assert_eq!(said(&*markdown(md)), owned(want), "{md:?}");
    }
    let code = looks().code;
    // A link's address keeps its colons; its text has the emoji.
    let doc = markdown("[link :tada:](https://example.com/:tada:)");
    let block = doc.block(doc.first().unwrap());
    let line = block.as_line().unwrap();
    let link = line.spans()[0].extras.link.unwrap();
    assert_eq!(line.link_target(link), Some("https://example.com/:tada:"));
    // Math in a line is in the code look; display math alone is LaTeX,
    // highlighted; a language few doesn't know is in the code look alone.
    assert_eq!(
        styles_of(&*markdown("Inline $x^2$ math"), "Inline x^2 math")[1],
        code
    );
    let latex = styles_of(&*markdown("$$\n\\frac{a}{b}\n$$"), "\\frac{a}{b}");
    assert!(latex.iter().any(|&s| s != code), "{latex:?}");
    assert!(
        styles_of(&*markdown("```mermaid\ngraph TD\n```"), "graph TD")
            .iter()
            .all(|&s| s == code)
    );
    // A bare address is text: few's own link finder makes it a link when it
    // is drawn.
    let doc = markdown("Go to www.example.com");
    let block = doc.block(doc.first().unwrap());
    assert!(
        block
            .as_line()
            .unwrap()
            .spans()
            .iter()
            .all(|s| s.extras.link.is_none())
    );
}

#[test]
fn raw_html_nests_as_a_browser_nests_it_and_github_s_filter_applies() {
    let png = std::fs::read(html_fixture("pictures_files/big.png")).unwrap();
    let (_dir, doc) = markdown_with(
        "<details>\n\
         <summary>More tea</summary>\n\
         \n\
         - green\n\
         - black\n\
         \n\
         </details>\n\
         \n\
         <img src=\"cup.png\" alt=\"a cup\">\n\
         \n\
         <plaintext>\n\
         \n\
         After *plaintext*.\n\
         \n\
         <textarea>\n\
         typed\n\
         </textarea>\n\
         \n\
         After the textarea.\n\
         \n\
         <STYLE>\n\
         p { color: red }\n\
         </style>\n\
         \n\
         After the style.\n",
        &[("cup.png", &png)],
    );
    let r = rendered(&*doc);
    let numbered: Vec<(String, u64)> = ids(&*doc)
        .into_iter()
        .filter(|&id| matches!(doc.line_number(id), LineNumber::Known(_)))
        .map(|id| {
            let block = doc.block(id);
            let text = match &*block {
                Block::Image(_) => "picture".to_owned(),
                block => block.as_line().unwrap().text().to_owned(),
            };
            (text, r.source_line(id))
        })
        .collect();
    let want: Vec<(String, u64)> = [
        ("More tea", 2),
        ("green", 4),
        ("black", 5),
        ("picture", 9),
        ("<plaintext>", 11),
        ("After plaintext.", 13),
        ("<textarea> typed </textarea>", 15),
        ("After the textarea.", 19),
        ("<STYLE> p { color: red } </style>", 21),
        ("After the style.", 25),
    ]
    .into_iter()
    .map(|(text, line)| (text.to_owned(), line))
    .collect();
    assert_eq!(numbered, want);
    assert_eq!(styles_of(&*doc, "More tea"), [Style::new().bold()]);
}

/// few-fmt-html's `github.html` is GitHub's own HTML of `github.md` beside
/// it: callouts of every kind, a plain quote, and task lists ticked,
/// unticked, nested, numbered and mixed.
#[test]
fn callouts_and_task_lists_show_as_github_s_own_html_of_them() {
    let ours = previewed(&html_fixture("github.md"));
    let github = page_at(&html_fixture("github.html"));
    assert_eq!(shown(&*ours, 40), shown(&*github, 40));
}
