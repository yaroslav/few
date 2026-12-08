//! A page's text lowered into few's blocks: each small page's rows written
//! out by hand at 40 and 80 columns, its looks, its links, and its visible
//! text in order.

mod common;

use common::{
    block_rows, fixture, ids, looks, opened, owned, page, rows, runs, shown,
    texts,
};
use few_doc::{Anchor, Block, BlockId, Document, Form, HeadingAt};
use proptest::prelude::*;
use ratatui_core::style::{Color, Modifier, Style};

#[test]
fn lists_mark_their_items_and_hang_their_rows() {
    let doc = opened("lists.html");
    let tail = [
        "",
        "iii. three",
        " ii. two",
        "  i. one",
        "",
        " 1. a",
        " 9. b",
        "10. c",
        "",
        "• A first paragraph.",
        "",
        "  A second one, under it.",
        "",
        "•",
        "  code first",
    ];
    let narrow: Vec<&str> = [
        "• First item",
        "• Second item that goes on long enough",
        "  to wrap at forty columns",
        "• Third",
        "  ◦ Inner one",
        "    ▪ Deepest",
    ]
    .into_iter()
    .chain(tail)
    .collect();
    assert_eq!(rows(&*doc, 40), owned(&narrow));
    // A list right inside a list, as word processors write one, is indented
    // as a level.
    let direct =
        page("<ul><ul><li>nested directly</li></ul><li>top item</li></ul>");
    assert_eq!(
        rows(&direct, 40),
        owned(&["  ◦ nested directly", "• top item"])
    );
}

#[test]
fn inline_looks_layer_and_a_break_ends_the_line() {
    let doc = opened("inline.html");
    let plain = Style::new();
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let italic = Style::new().add_modifier(Modifier::ITALIC);
    assert_eq!(
        shown(&*doc, 80)[..2],
        [
            runs(&[
                ("bold", bold),
                (" ", plain),
                ("italic", italic),
                (" ", plain),
                ("both", bold.add_modifier(Modifier::ITALIC)),
                (" ", plain),
                ("gone", plain.add_modifier(Modifier::CROSSED_OUT)),
                (" ", plain),
                ("code()", looks().code),
                (" “said ‘inner’” ", plain),
                ("marked", plain.add_modifier(Modifier::REVERSED)),
                (" ", plain),
                ("under", plain.add_modifier(Modifier::UNDERLINED)),
            ]),
            runs(&[("after the break", plain)]),
        ]
    );
    assert_eq!(
        rows(&*doc, 80),
        owned(&[
            "bold italic both gone code() “said ‘inner’” marked under",
            "after the break",
            "",
            "See the docs, a page and the top.",
            "",
            "Ruby: 漢(kan)字(ji); math: x+1.",
            "",
            "LongNameWithoutSpaces",
        ])
    );
    // `wbr` lets the long name wrap between its words, and is no text: it is
    // found whole.
    let name = doc.block(doc.last().unwrap());
    let narrow: Vec<String> = block_rows(&name, 12)
        .into_iter()
        .map(|runs| runs.into_iter().map(|(text, _)| text).collect())
        .collect();
    assert_eq!(narrow, owned(&["LongName", "Without", "Spaces"]));
    assert_eq!(name.as_line().unwrap().text(), "LongNameWithoutSpaces");
}

#[test]
fn links_lead_to_the_web_to_files_beside_the_page_and_into_the_page() {
    let doc = opened("inline.html");
    let line = doc.block(ids(&*doc)[3]);
    let line = line.as_line().unwrap();
    let linked: Vec<(String, String)> = line
        .spans()
        .iter()
        .filter_map(|span| {
            let target = line.link_target(span.extras.link?)?;
            let text = &line.text()
                [span.range.start as usize..span.range.end as usize];
            Some((text.to_owned(), target.to_owned()))
        })
        .collect();
    let folder = fixture("").canonicalize().unwrap();
    let folder = folder.to_str().unwrap();
    assert_eq!(
        linked,
        [
            ("the docs".into(), "https://example.com/docs".into()),
            (
                "a page".into(),
                format!("file://{folder}/notes/other.html#part")
            ),
            ("the top".into(), format!("file://{folder}/inline.html#top")),
        ]
    );
    // A link is in the link look; the space between its words is part of it.
    let at = |text: &str| line.text().find(text).unwrap() as u32;
    let link = looks().link;
    assert_eq!(line.style_at(at("docs")).0, link);
    assert_eq!(line.style_at(at(" docs")).0, link);
    assert_eq!(line.style_at(at(", a")).0, Style::new());
    // Only the web's, a file's and mail's addresses are handed on to the
    // terminal: any other scheme shows as text.
    let schemes = page(
        "<p><a href='HTTP://a.example/'>web</a> <a \
         href='ftp://f.example/x'>ftp</a> \
         <a href='mailto:me@example.com'>mail</a> <a \
         href='file:///etc/hosts'>file</a> \
         <a href='vscode://file/etc/passwd'>vscode</a> <a \
         href='ssh://evil.example/x'>ssh</a> \
         <a href='javascript:alert(1)'>script</a></p>",
    );
    let block = schemes.block(ids(&schemes)[0]);
    let line = block.as_line().unwrap();
    let linked: Vec<&str> = (line.spans().iter())
        .filter(|span| span.extras.link.is_some())
        .map(|span| {
            &line.text()[span.range.start as usize..span.range.end as usize]
        })
        .collect();
    assert_eq!(linked, ["web", "ftp", "mail", "file"]);
    // A picture at such an address shows its alternative text, as one that
    // few can't fetch does, leading nowhere.
    let cid = page("<img src='cid:logo@example.net' alt='Company logo'>");
    assert_eq!(rows(&cid, 40), ["[image: Company logo]"]);
    let block = cid.block(ids(&cid)[0]);
    let line = block.as_line().unwrap();
    assert!(line.spans().iter().all(|span| span.extras.link.is_none()));
}

#[test]
fn code_keeps_spacing_wraps_anywhere_and_is_highlighted_in_its_language() {
    let doc = opened("code.html");
    assert_eq!(
        rows(&*doc, 80),
        owned(&[
            "Code follows.",
            "",
            "fn main() {",
            "    let answer = 42; // the answer",
            "    println!(\"{answer}\");",
            "}",
            "",
            "  two  spaces   kept",
            "and a line long enough to wrap anywhere at forty columns",
        ])
    );
    // Each code line is preformatted.
    let blocks: Vec<_> =
        ids(&*doc).into_iter().map(|id| doc.block(id)).collect();
    for block in &blocks[2..6] {
        assert_eq!(
            block.formed().map(|f| f.form()),
            Some(Form::Preformatted)
        );
    }
    // The Rust block in the ansi theme's colours; the other in the code look.
    let fg = |block: &Block, piece: &str| {
        let line = block.as_line().unwrap();
        let at = line.text().find(piece).unwrap() as u32;
        line.style_at(at).0.fg
    };
    assert_eq!(fg(&blocks[2], "fn"), Some(Color::Magenta));
    assert_eq!(fg(&blocks[3], "// the answer"), Some(Color::Green));
    assert_eq!(fg(&blocks[7], "two"), looks().code.fg);
}

#[test]
fn code_past_the_pages_budget_shows_in_the_code_look() {
    // A short block, one longer than all the page may highlight, and a short
    // one after it.
    let long = "let x = 1;\n".repeat(few_fmt_html::CODE_BUDGET / 11 + 1);
    let html = format!(
        "<pre><code class=\"language-rust\">fn a() {{}}</code></pre>\
         <pre><code class=\"language-rust\">{long}</code></pre>\
         <pre><code class=\"language-rust\">fn b() {{}}</code></pre>"
    );
    let doc = page(&html);
    let fg = |id: u64| {
        let block = doc.block(few_doc::BlockId(id));
        let line = block.as_line().unwrap();
        (line.text().to_owned(), line.style_at(0).0.fg)
    };
    // Highlighted while the budget lasts: `fn` a keyword in the ansi theme.
    assert_eq!(fg(0), ("fn a() {}".to_owned(), Some(Color::Magenta)));
    // Past it, in the code look.
    assert_eq!(fg(2), ("let x = 1;".to_owned(), looks().code.fg));
    let last = ids(&doc).len() as u64 - 1;
    assert_eq!(fg(last), ("fn b() {}".to_owned(), looks().code.fg));
}

#[test]
fn embedded_content_is_one_dim_line_linked_to_its_source() {
    let doc = opened("embedded.html");
    assert_eq!(
        rows(&*doc, 80)[2..7],
        owned(&[
            "[video: clip.mp4]",
            "[audio: song.ogg]",
            "[iframe: map]",
            "[object: chart.svg]",
            "[canvas]",
        ])
    );
    let block = doc.block(ids(&*doc)[3]);
    let line = block.as_line().unwrap();
    assert_eq!(line.spans()[0].style, looks().dim);
    let link = line.spans()[0].extras.link.unwrap();
    assert_eq!(line.link_target(link), Some("https://example.com/song.ogg"));
}

#[test]
fn pages_in_other_encodings_are_decoded() {
    // No charset said, bytes no UTF-8: windows-1252.
    let latin = opened("latin1.html");
    assert_eq!(rows(&*latin, 80), owned(&["Café crème, “quoted”, 5 €."]));
    let facts = latin.rendered().unwrap().facts();
    assert_eq!(
        facts,
        [
            ("Format", "HTML".to_owned()),
            ("Title", "Café".to_owned()),
            ("Encoding", "windows-1252".to_owned()),
        ]
    );
    // The charset its `<meta>` says.
    let cyrillic = opened("meta-charset.html");
    assert_eq!(rows(&*cyrillic, 80), owned(&["Привет, мир."]));
    // A page saying UTF-8 in another encoding shows replacement characters.
    let bytes = b"<meta charset=utf-8><p>caf\xe9 au lait</p>";
    let wrong =
        few_fmt_html::HtmlDocument::lower(bytes, None, &common::settings())
            .unwrap();
    assert_eq!(texts(&wrong), ["caf\u{fffd} au lait"]);
    // A byte order mark says it whatever the page says.
    let mut utf16: Vec<u8> = vec![0xFF, 0xFE];
    utf16.extend(
        "<meta charset=windows-1252><p>Grüße</p>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    let marked =
        few_fmt_html::HtmlDocument::lower(&utf16, None, &common::settings())
            .unwrap();
    assert_eq!(texts(&marked), ["Grüße"]);
}

#[test]
fn headings_show_their_level_and_hidden_parts_show_nothing() {
    let doc = page(
        "<title>Kept apart</title><style>p { color: red }</style>\
         <h1>One</h1><h3>Three <em>and a half</em></h3>\
         <script>alert(1)</script><template><p>later</p></template>\
         <p hidden>hidden</p><input type=hidden \
         value=x><dialog>closed</dialog>\
         <dialog open>open</dialog><noscript>no scripts here</noscript>\
         <details><summary>More</summary><p>Inside.</p></details><hr>\
         <dl><dt>Term</dt><dd>Its meaning.</dd></dl>",
    );
    assert_eq!(
        rows(&doc, 40),
        owned(&[
            "# One",
            "═════",
            "",
            "### Three and a half",
            "",
            "open",
            "no scripts here",
            "More",
            "",
            "Inside.",
            "",
            "────────────────────────────────────────",
            "",
            "Term",
            "    Its meaning.",
        ])
    );
    // Its headings, each at its first block, and its title.
    let listed = doc
        .headings()
        .expect("a page with headings lists them")
        .list();
    let at = |block| HeadingAt::Text(Anchor::start(BlockId(block)));
    let headings: Vec<(u8, HeadingAt, &str)> =
        listed.iter().map(|h| (h.level, h.at, &*h.title)).collect();
    assert_eq!(
        headings,
        [(1, at(0), "One"), (3, at(3), "Three and a half")]
    );
    assert_eq!(doc.title().as_deref(), Some("Kept apart"));
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let shown = shown(&doc, 40);
    assert_eq!(
        shown[3],
        runs(&[
            ("### ", looks().dim),
            ("Three ", bold.fg(Color::Yellow)),
            (
                "and a half",
                bold.add_modifier(Modifier::ITALIC).fg(Color::Yellow)
            ),
        ])
    );
}

#[test]
fn escapes_in_a_page_show_as_markers() {
    // A page's text clearing the screen and setting the clipboard (OSC 52),
    // and a code block colouring itself, as bytes and as character
    // references.
    let doc = page(
        "<p>clear\u{1b}[2J and copy\u{1b}]52;c;aGk=\u{7} end</p>\
         <pre>\u{1b}[31mred&#x1b;[0m</pre>\
         <p><input value=\"\u{1b}[5m\"> <img alt=\"\u{9b}2J\" \
         src=\"https://example.com/x.png\"></p>",
    );
    assert_eq!(
        texts(&doc),
        [
            "clear^[[2J and copy^[]52;c;aGk=^G end",
            "",
            "^[[31mred^[[0m",
            "",
            "[^[[5m_____] <U+009B>2J",
        ]
    );
    // Markers stand out as markers do, in code too.
    let code = doc.block(ids(&doc)[2]);
    let style = code.as_line().unwrap().style_at(0).0;
    assert!(style.add_modifier.contains(Modifier::REVERSED));
}

/// GitHub's own HTML of `tests/fixtures/github.md`, made with GitHub's
/// markdown API: `jq -n --rawfile text github.md '{text: $text, mode:
/// "gfm"}' | curl -s -X POST https://api.github.com/markdown -d @- -o
/// github.html`. Its callouts are quotes whose bar and name take their kind's
/// look; a task item's box stands in place of its bullet or number, as
/// GitHub's style shows it, also in pandoc's `<label>` items.
#[test]
fn github_callouts_and_task_lists_show_as_github_shows_them() {
    let doc = opened("github.html");
    assert_eq!(
        rows(&*doc, 40),
        owned(&[
            "│ Note",
            "│ Tea keeps best in a closed tin, away",
            "│ from light and from strong smells.",
            "",
            "│ Tip",
            "│ Warm the pot first.",
            "",
            "│ Important",
            "│ Green tea wants water well below the",
            "│ boil.",
            "",
            "│ Warning",
            "│ A lid left open lets the steam scald",
            "│ a hand.",
            "",
            "│ Caution",
            "│ Never leave the kettle on an empty",
            "│ stove.",
            "",
            "│ A plain quote.",
            "",
            "[x] boil the water",
            "[ ] warm the pot, then pour a little",
            "    water in and swirl it round",
            "    [ ] rinse the cups",
            "• a plain item",
            "",
            "[x] measure the leaves",
            "[ ] steep",
        ])
    );
    let shown = shown(&*doc, 40);
    let plain = Style::new();
    for (row, colour) in [
        (0, Color::LightBlue),
        (4, Color::LightGreen),
        (7, Color::LightMagenta),
        (11, Color::LightYellow),
        (15, Color::LightRed),
    ] {
        let name = &shown[row][1].0;
        let bar = Style::new().fg(colour);
        assert_eq!(
            shown[row],
            runs(&[("│ ", bar), (name, bar.add_modifier(Modifier::BOLD))])
        );
        assert_eq!(shown[row + 1][0], ("│ ".to_owned(), bar), "{name}");
    }
    assert_eq!(
        shown[19],
        runs(&[("│ ", looks().dim), ("A plain quote.", plain)])
    );
    // pandoc's task items hold their box in a label.
    let pandoc = page(
        "<ul class=\"task-list\"><li><label><input type=\"checkbox\" \
         checked=\"\" />boil\
         </label></li></ul>",
    );
    assert_eq!(rows(&pandoc, 40), owned(&["[x] boil"]));
}

/// Pieces of a page made up for the property: the text a page shows, and how
/// it is marked up.
#[derive(Clone, Debug)]
enum Piece {
    Text(String),
    /// Text in an inline element.
    Inline(&'static str, String),
    /// A block element holding pieces.
    Block(&'static str, Vec<Piece>),
    /// Something hidden holding text that must not show.
    Hidden(&'static str, String),
}

fn word() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9]{1,8}"
}

fn text() -> impl Strategy<Value = String> {
    // Words with white space of every kind around them, entities included.
    proptest::collection::vec(
        (
            word(),
            prop_oneof![Just(" "), Just("\n"), Just("  \t"), Just("")],
        ),
        1..5,
    )
    .prop_map(|words| {
        words
            .into_iter()
            .map(|(w, space)| format!("{w}{space}"))
            .collect()
    })
}

fn piece() -> impl Strategy<Value = Piece> {
    let leaf = prop_oneof![
        text().prop_map(Piece::Text),
        (
            prop_oneof![
                Just("b"),
                Just("em"),
                Just("code"),
                Just("span"),
                Just("a")
            ],
            text()
        )
            .prop_map(|(tag, t)| Piece::Inline(tag, t)),
        (
            prop_oneof![Just("script"), Just("style"), Just("template")],
            word()
        )
            .prop_map(|(tag, t)| Piece::Hidden(tag, t)),
    ];
    // Paragraphs, headings and preformatted text hold text alone, as pages
    // write them: the parser closes a paragraph or a heading another block
    // opens in.
    let text_block = (
        prop_oneof![Just("p"), Just("h2"), Just("pre")],
        proptest::collection::vec(leaf.clone(), 1..4),
    )
        .prop_map(|(tag, pieces)| Piece::Block(tag, pieces));
    prop_oneof![leaf, text_block].prop_recursive(4, 24, 4, |inner| {
        (
            prop_oneof![
                Just("div"),
                Just("blockquote"),
                Just("ul"),
                Just("section")
            ],
            proptest::collection::vec(inner, 1..4),
        )
            .prop_map(|(tag, pieces)| Piece::Block(tag, pieces))
    })
}

impl Piece {
    /// The piece as markup.
    fn markup(&self, out: &mut String) {
        match self {
            Piece::Text(t) => out.push_str(t),
            Piece::Inline("a", t) => {
                out.push_str(&format!("<a href=\"#x\">{t}</a>"))
            }
            Piece::Inline(tag, t) | Piece::Hidden(tag, t) => {
                out.push_str(&format!("<{tag}>{t}</{tag}>"));
            }
            // A list's item always in its list: an item opening in another
            // closes it.
            Piece::Block("ul", pieces) => {
                out.push_str("<ul><li>");
                for p in pieces {
                    p.markup(out);
                }
                out.push_str("</li></ul>");
            }
            Piece::Block(tag, pieces) => {
                out.push_str(&format!("<{tag}>"));
                for p in pieces {
                    p.markup(out);
                }
                out.push_str(&format!("</{tag}>"));
            }
        }
    }

    /// The words the piece shows, in order: hidden text left out.
    fn words(&self, out: &mut Vec<String>) {
        match self {
            Piece::Text(t) | Piece::Inline(_, t) => {
                out.extend(t.split_ascii_whitespace().map(str::to_owned));
            }
            Piece::Hidden(..) => {}
            Piece::Block(_, pieces) => {
                // Text runs on across inline pieces; a block ends a word.
                let mut joined = String::new();
                for p in pieces {
                    match p {
                        Piece::Text(t) | Piece::Inline(_, t) => {
                            joined.push_str(t)
                        }
                        Piece::Hidden(..) => {}
                        Piece::Block(..) => {
                            out.extend(
                                joined
                                    .split_ascii_whitespace()
                                    .map(str::to_owned),
                            );
                            joined.clear();
                            p.words(out);
                        }
                    }
                }
                out.extend(
                    joined.split_ascii_whitespace().map(str::to_owned),
                );
            }
        }
    }
}

proptest! {
    #[test]
    fn the_preview_text_is_the_visible_text_in_order(
        pieces in proptest::collection::vec(piece(), 1..6),
    ) {
        // The page's body is one block holding the pieces.
        let body = Piece::Block("div", pieces);
        let mut html = String::from("<!doctype html><title>t</title>");
        body.markup(&mut html);
        let mut want = Vec::new();
        body.words(&mut want);
        let doc = page(&html);
        let shown: Vec<String> = texts(&doc)
            .iter()
            .flat_map(|t| {
                t.split_ascii_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect();
        prop_assert_eq!(shown, want, "{}", html);
    }

    #[test]
    fn the_source_map_goes_forward(
        pieces in proptest::collection::vec(piece(), 1..6),
        breaks in proptest::collection::vec(any::<bool>(), 0..40),
        utf16: bool,
    ) {
        let body = Piece::Block("div", pieces);
        let mut markup = String::new();
        body.markup(&mut markup);
        // Line ends between some tags; a title whose code unit in UTF-16
        // holds the byte a line feed is.
        let mut html =
            String::from("<!doctype html>\n<title>t \u{10A}</title>\n");
        let mut k = 0;
        for c in markup.chars() {
            html.push(c);
            if c == '>' {
                if breaks.get(k).copied().unwrap_or(false) {
                    html.push('\n');
                }
                k += 1;
            }
        }
        // Where each line starts in the page's bytes: UTF-8, or UTF-16 after
        // a byte order mark, two bytes a code unit.
        let (source, starts): (Vec<u8>, Vec<u64>) = if utf16 {
            let units: Vec<u16> = html.encode_utf16().collect();
            let mut bytes = vec![0xFF, 0xFE];
            bytes.extend(units.iter().flat_map(|u| u.to_le_bytes()));
            let starts = std::iter::once(2)
                .chain(
                    units
                        .iter()
                        .enumerate()
                        .filter(|(_, u)| **u == 0x0A)
                        .map(|(i, _)| 2 * i as u64 + 4),
                )
                .collect();
            (bytes, starts)
        } else {
            let starts = std::iter::once(0)
                .chain(
                    html.bytes()
                        .enumerate()
                        .filter(|(_, b)| *b == b'\n')
                        .map(|(i, _)| i as u64 + 1),
                )
                .collect();
            (html.clone().into_bytes(), starts)
        };
        let doc = few_fmt_html::HtmlDocument::lower(
            &source,
            None,
            &common::settings(),
        )
        .unwrap();
        let map = doc.rendered().unwrap();
        let blocks = ids(&doc);
        let bytes: Vec<u64> =
            blocks.iter().map(|&id| map.source_byte(id)).collect();
        let lines: Vec<u64> =
            blocks.iter().map(|&id| map.source_line(id)).collect();
        prop_assert!(bytes.windows(2).all(|w| w[0] <= w[1]), "{:?}", bytes);
        prop_assert!(lines.windows(2).all(|w| w[0] <= w[1]), "{:?}", lines);
        // So do the fractions, and seeking by them.
        let fractions: Vec<f64> =
            blocks.iter().map(|&id| doc.fraction(id)).collect();
        prop_assert!(
            fractions.windows(2).all(|w| w[0] < w[1]),
            "{:?}",
            fractions
        );
        prop_assert!(
            fractions.last().is_none_or(|&f| f == 1.0),
            "{:?}",
            fractions
        );
        prop_assert_eq!(doc.seek_fraction(0.0), doc.first());
        prop_assert_eq!(doc.seek_fraction(1.0), doc.last());
        let sought: Vec<_> =
            fractions.iter().map(|&f| doc.seek_fraction(f)).collect();
        prop_assert!(sought.windows(2).all(|w| w[0] <= w[1]), "{:?}", sought);
        for (&id, (&byte, &line)) in
            blocks.iter().zip(bytes.iter().zip(&lines))
        {
            // A line's byte is where it starts.
            prop_assert_eq!(byte, starts[line as usize - 1], "line {}", line);
            // A block's own byte maps back to it, or to an earlier block of
            // its line.
            let back = map.block_at_byte(byte).unwrap();
            prop_assert!(back <= id);
            prop_assert_eq!(map.source_line(back), line);
            if utf16 && byte > starts[0] {
                // Read as bytes, a line of UTF-16 starts right after its line
                // feed's first.
                let back = map.block_at_byte(byte - 1).unwrap();
                prop_assert_eq!(map.source_line(back), line);
            }
        }
    }
}
