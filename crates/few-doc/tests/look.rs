//! The document look: how headings, paragraphs, list items, quotes, code
//! lines and rules become blocks, drawn here by hand at 40 columns.

use few_doc::look::{DocLooks, Marker, Nesting, Part, blank_between, render};
use few_doc::{
    Block, Form, ImageZoom, LayoutOpts, PageMargins, StyledLine, TableOpts,
    Wrap, cell_width,
};
use proptest::prelude::*;
use ratatui_core::style::{Color, Style};

fn looks() -> DocLooks {
    DocLooks {
        heading: Style::new().fg(Color::Yellow),
        code: Style::new().fg(Color::Green),
        link: Style::new().fg(Color::Blue).underlined(),
        dim: Style::new().fg(Color::DarkGray),
        callouts: [Style::new().fg(Color::DarkGray); 5],
    }
}

fn dim() -> Style {
    looks().dim
}

fn opts(width: u16) -> LayoutOpts {
    LayoutOpts {
        width,
        wrap: Wrap::Words,
        tab_width: 8,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts::NONE,
        page_margins: PageMargins::default(),
    }
}

fn plain(text: &str) -> StyledLine {
    let mut line = StyledLine::default();
    line.push(text, Style::new());
    line
}

/// The blocks `part` of `text` shows as, in `nesting`.
fn rendered(part: &Part, text: &str, nesting: &Nesting) -> Vec<Block> {
    render(part, plain(text), nesting, &looks())
        .into_iter()
        .collect()
}

/// Each screen row `blocks` take at `width` columns, wrapped at words, as
/// runs of one style, the blanks at its end left out.
fn shown(blocks: &[Block], width: u16) -> Vec<Runs> {
    let o = opts(width);
    let mut rows = Vec::new();
    for block in blocks {
        let (line, layout, text_opts) = match block {
            Block::Line(line) => (line, line.layout(o), o),
            Block::Formed(formed) => {
                (formed.line(), formed.layout(o), formed.text_opts(o))
            }
            other => panic!("not text: {other:?}"),
        };
        for (i, row) in layout.rows.iter().enumerate() {
            let mut cells: Vec<(String, Style)> = Vec::new();
            if let Some(formed) = block.formed() {
                for g in formed.lead_glyphs(i, &o, 0) {
                    cells.push((g.symbol.to_owned(), g.style));
                }
                if let Form::Rule { ch, style, .. } = formed.form() {
                    for _ in 0..formed.rule_cols(&o) {
                        cells.push((ch.to_string(), style));
                    }
                }
            }
            for g in line.glyphs(*row, text_opts) {
                cells.push((g.symbol.to_owned(), g.style));
            }
            while cells.last().is_some_and(|(symbol, _)| symbol == " ") {
                cells.pop();
            }
            let mut runs = Runs::new();
            for (symbol, style) in cells {
                match runs.last_mut() {
                    Some((text, last)) if *last == style => {
                        text.push_str(&symbol)
                    }
                    _ => runs.push((symbol, style)),
                }
            }
            rows.push(runs);
        }
    }
    rows
}

/// The text of each row `blocks` take at `width` columns.
fn texts(blocks: &[Block], width: u16) -> Vec<String> {
    shown(blocks, width)
        .into_iter()
        .map(|runs| runs.into_iter().map(|(text, _)| text).collect())
        .collect()
}

/// A row as runs of text of one style.
type Runs = Vec<(String, Style)>;

fn runs(pairs: &[(&str, Style)]) -> Runs {
    pairs.iter().map(|&(t, s)| (t.to_owned(), s)).collect()
}

#[test]
fn headings_show_their_level_with_marks_and_rules_and_keep_their_words_looks()
{
    let coloured = Style::new().fg(Color::Yellow).bold();
    let bold = Style::new().bold();
    let top = Nesting::default();
    // (level, text, the rows it shows)
    let cases: Vec<(u8, &str, Vec<Runs>)> = vec![
        (
            1,
            "Title",
            vec![
                runs(&[("# ", dim()), ("Title", coloured)]),
                runs(&[("═══════", dim())]),
            ],
        ),
        (
            2,
            "Section",
            vec![
                runs(&[("## ", dim()), ("Section", coloured)]),
                runs(&[("──────────", dim())]),
            ],
        ),
        (3, "Sub", vec![runs(&[("### ", dim()), ("Sub", coloured)])]),
        (4, "Four", vec![runs(&[("#### ", dim()), ("Four", bold)])]),
        (
            5,
            "Five",
            vec![runs(&[("##### ", dim()), ("Five", bold.italic())])],
        ),
        (
            6,
            "Six",
            vec![runs(&[("###### ", dim()), ("Six", Style::new().italic())])],
        ),
        // Deeper than six is six; none is one.
        (
            9,
            "Deep",
            vec![runs(&[
                ("###### ", dim()),
                ("Deep", Style::new().italic()),
            ])],
        ),
        (
            0,
            "Top",
            vec![
                runs(&[("# ", dim()), ("Top", coloured)]),
                runs(&[("═════", dim())]),
            ],
        ),
    ];
    for (level, text, want) in cases {
        let blocks = rendered(&Part::Heading { level }, text, &top);
        assert_eq!(shown(&blocks, 40), want, "level {level}");
    }

    // A long one hangs under its text, its rule no wider than the text.
    let blocks = rendered(
        &Part::Heading { level: 1 },
        "A heading that is long enough to wrap onto a second row",
        &top,
    );
    assert_eq!(
        texts(&blocks, 40),
        [
            "# A heading that is long enough to wrap".to_owned(),
            "  onto a second row".to_owned(),
            "═".repeat(40),
        ]
    );

    // Its words keep their own looks and links under the heading's.
    let mut line = StyledLine::default();
    line.push("Use ", Style::new());
    line.push("few", looks().code);
    line.push_linked(" here", Style::new(), "https://example.com");
    let blocks: Vec<Block> =
        render(&Part::Heading { level: 2 }, line, &top, &looks())
            .into_iter()
            .collect();
    assert_eq!(
        shown(&blocks, 40)[0],
        runs(&[
            ("## ", dim()),
            ("Use ", coloured),
            ("few", Style::new().fg(Color::Green).bold()),
            (" here", coloured),
        ])
    );
    let text = blocks[0].as_line().unwrap();
    assert_eq!(text.text(), "Use few here");
    let link = text.style_at(10).1.link.expect("still a link");
    assert_eq!(text.link_target(link), Some("https://example.com"));

    // In a quote, the bar goes on its rule too.
    let blocks = rendered(&Part::Heading { level: 1 }, "Q", &top.quote());
    assert_eq!(
        shown(&blocks, 40),
        [
            runs(&[("│ # ", dim()), ("Q", coloured)]),
            runs(&[("│ ═══", dim())]),
        ]
    );
}

#[test]
fn items_quotes_code_and_rules_show_as_the_look_says() {
    let top = Nesting::default();
    let item = |depth, marker| Part::Item { depth, marker };

    // Bullets by depth, plain, each level under the text of the one above; a
    // number right-aligned to its list's widest, a marker given as text as
    // given, their later rows under their text. A lead leaving the text too
    // few columns (here 12 of 20, where the text keeps 10) is cut from its
    // left, the marker next to the text staying.
    let one = top.item(&Marker::Bullet);
    let two = one.item(&Marker::Bullet);
    let nine = Marker::Number { n: 9, widest: 10 };
    let under_nine = two.item(&nine);
    let mut blocks = rendered(&item(0, Marker::Bullet), "one", &top);
    blocks.extend(rendered(&item(1, Marker::Bullet), "two", &one));
    blocks.extend(rendered(&item(2, nine.clone()), "nine is the last", &two));
    blocks.extend(rendered(
        &item(3, Marker::Text("(a)".into())),
        "a choice",
        &under_nine,
    ));
    blocks.extend(rendered(&Part::Paragraph, "more of it", &under_nine));
    blocks.extend(rendered(&Part::Code, "let x  = 1;", &under_nine));
    assert_eq!(
        texts(&blocks, 20),
        [
            "• one",
            "  ◦ two",
            "     9. nine is the",
            "        last",
            "      (a) a choice",
            "        more of it",
            "        let x  = 1;",
        ]
    );
    assert_eq!(shown(&blocks, 40)[0], runs(&[("• one", Style::new())]));

    // Code keeps its spacing in the code look, wraps anywhere, its own
    // colours winning.
    let mut line = StyledLine::default();
    line.push("fn", Style::new().fg(Color::Red));
    line.push(" x()  { }", Style::new());
    let code: Vec<Block> = render(&Part::Code, line, &top, &looks())
        .into_iter()
        .collect();
    assert_eq!(code[0].formed().map(|f| f.form()), Some(Form::Preformatted));
    assert_eq!(
        shown(&code, 10),
        [
            runs(&[
                ("fn", Style::new().fg(Color::Red)),
                (" x()  {", looks().code)
            ]),
            runs(&[("}", looks().code)]),
        ]
    );

    // A quote's dim bar on every row of what it holds, an empty line's too; a
    // paragraph held by nothing is a plain line, an empty line outside a
    // quote empty.
    let quoted = top.quote();
    let mut blocks = rendered(&item(0, Marker::Bullet), "quoted", &quoted);
    blocks.extend(rendered(&Part::Blank, "", &quoted));
    blocks.extend(rendered(
        &Part::Paragraph,
        "aa bb cc dd ee",
        &quoted.quote(),
    ));
    assert_eq!(
        shown(&blocks, 12),
        [
            runs(&[("│ ", dim()), ("• quoted", Style::new())]),
            runs(&[("│", dim())]),
            runs(&[("│ │ ", dim()), ("aa bb", Style::new())]),
            runs(&[("│ │ ", dim()), ("cc dd ee", Style::new())]),
        ]
    );
    let plain = rendered(&Part::Paragraph, "words", &top);
    assert!(
        matches!(&plain[..], [Block::Line(line)] if line.text() == "words")
    );
    let blank = rendered(&Part::Blank, "", &top);
    assert!(
        matches!(&blank[..], [Block::Line(line)] if line.text().is_empty())
    );

    // A verse keeps its line, its later rows two columns in, inside a quote
    // too; no empty line between two verses, one between a verse and a
    // paragraph.
    let mut verses =
        rendered(&Part::Verse, "The woods are lovely, dark and deep", &top);
    verses.extend(rendered(
        &Part::Verse,
        "But I have promises to keep",
        &quoted,
    ));
    assert_eq!(
        shown(&verses, 20),
        [
            runs(&[("The woods are", Style::new())]),
            runs(&[("  lovely, dark and", Style::new())]),
            runs(&[("  deep", Style::new())]),
            runs(&[("│ ", dim()), ("But I have", Style::new())]),
            runs(&[("│ ", dim()), ("  promises to keep", Style::new())]),
        ]
    );
    assert!(!blank_between(&Part::Verse, &Part::Verse));
    assert!(blank_between(&Part::Paragraph, &Part::Verse));
    assert!(blank_between(&Part::Verse, &Part::Paragraph));

    // A rule dim across the text, after what holds it.
    let mut rules = rendered(&Part::Rule, "", &top);
    rules.extend(rendered(&Part::Rule, "", &quoted));
    assert_eq!(
        shown(&rules, 40),
        [
            runs(&[(&"─".repeat(40), dim())]),
            runs(&[(&format!("│ {}", "─".repeat(38)), dim())]),
        ]
    );
}

/// A part of any kind, and a marker of any kind.
fn part_strategy() -> impl Strategy<Value = Part> {
    let marker = prop_oneof![
        Just(Marker::Bullet),
        (1u32..200, 1u32..2000)
            .prop_map(|(n, widest)| Marker::Number { n, widest }),
        "[a-z(]{1,4}[.)]".prop_map(|text| Marker::Text(text.into())),
    ];
    prop_oneof![
        (0u8..9).prop_map(|level| Part::Heading { level }),
        Just(Part::Paragraph),
        Just(Part::Verse),
        (0u8..5, marker)
            .prop_map(|(depth, marker)| Part::Item { depth, marker }),
        Just(Part::Code),
    ]
}

/// Quotes and items, outermost first.
fn nesting_strategy() -> impl Strategy<Value = Nesting> {
    proptest::collection::vec(proptest::option::of(1u32..30), 0..6).prop_map(
        |levels| {
            levels.into_iter().fold(
                Nesting::default(),
                |n, level| match level {
                    None => n.quote(),
                    Some(widest) => n.item(&Marker::Number { n: 1, widest }),
                },
            )
        },
    )
}

proptest! {
    #[test]
    fn a_block_shows_the_text_and_links_it_was_given_within_the_width(
        part in part_strategy(),
        nesting in nesting_strategy(),
        words in proptest::collection::vec("[a-z界]{1,9}", 0..12),
        linked in 0usize..12,
        width in 1u16..60,
    ) {
        let mut line = StyledLine::default();
        for (i, word) in words.iter().enumerate() {
            if i == linked {
                line.push_linked(word, Style::new(), "https://example.com");
            } else {
                line.push(word, Style::new().italic());
            }
            line.push(" ", Style::new());
        }
        let given = line.clone();
        let blocks: Vec<Block> = render(&part, line, &nesting, &looks())
            .into_iter()
            .collect();
        let first = blocks[0].as_line().expect("text");
        prop_assert_eq!(first.text(), given.text());
        let ranges = |l: &StyledLine| {
            l.spans()
                .iter()
                .map(|s| (s.range.clone(), s.extras))
                .collect::<Vec<_>>()
        };
        prop_assert_eq!(ranges(first), ranges(&given));
        if linked < words.len() {
            let id = first
                .spans()
                .iter()
                .find_map(|s| s.extras.link)
                .expect("a link");
            prop_assert_eq!(
                first.link_target(id),
                Some("https://example.com")
            );
        }
        // Only a heading of level 1 or 2 has a second block: its rule.
        let ruled = matches!(part, Part::Heading { level } if level <= 2);
        prop_assert_eq!(blocks.len(), if ruled { 2 } else { 1 });
        for row in shown(&blocks, width) {
            let cols: usize =
                row.iter().map(|(text, _)| cell_width(text)).sum();
            let lone =
                row.last().is_some_and(|(text, _)| text.ends_with('界'));
            prop_assert!(
                cols <= usize::from(width) || lone,
                "{:?} at {}",
                row,
                width
            );
        }
    }
}
