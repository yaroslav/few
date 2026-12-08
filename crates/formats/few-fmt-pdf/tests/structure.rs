//! What a page's text is made of, as the text view shows it: running headers
//! and footers dim where they are, code lines with their spacing, and the
//! page's words in order whatever its bands hold.
//!
//! `tests/fixtures/listings.pdf`, code LaTeX's `listings` sets with its lines
//! numbered, is made from `tests/fixtures/listings.tex` with
//! `SOURCE_DATE_EPOCH=1700000000 tectonic listings.tex` (Tectonic 0.17.0).

mod common;

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use few_doc::look::DocLooks;
use few_doc::{
    Anchor, Block, BlockId, Cancel, CaseMode, Direction, Document, Flow,
    Form, Match, Query, StyledLine,
};
use few_fmt_pdf::test_support::{
    Bookmark, Dest, Face, FontSpec, LabelRange, PdfBuilder,
};
use few_fmt_pdf::{BlockKind, PageText, PdfFile, PdfTextDocument};
use proptest::prelude::*;
use ratatui_core::style::{Color, Modifier, Style};

use common::{fixture, opened};

const LETTER: (f32, f32) = (612.0, 792.0);

/// The code look these tests set where it matters: green.
const CODE: Color = Color::Green;

/// A Letter page.
fn page() -> PdfBuilder {
    PdfBuilder::new().page(LETTER.0, LETTER.1)
}

/// `bytes`, opened with green code.
fn green(bytes: Vec<u8>) -> Arc<PdfFile> {
    let file = opened(bytes);
    file.set_looks(Arc::new(|| DocLooks {
        code: Style::new().fg(CODE),
        ..DocLooks::plain()
    }));
    file
}

/// The first page of `builder`, read with green code.
fn first_page(builder: &PdfBuilder) -> Arc<PageText> {
    let file = green(builder.build());
    file.text().read(&file, 0, true)
}

/// `line`'s text with bold as `*…*`, italic as `_…_` and dim as `~…~`.
fn marked(line: &StyledLine) -> String {
    let mut out = String::new();
    for span in line.spans() {
        let text =
            &line.text()[span.range.start as usize..span.range.end as usize];
        let modifier = |modifier| span.style.add_modifier.contains(modifier);
        let marks: Vec<&str> = [
            ("*", modifier(Modifier::BOLD)),
            ("_", modifier(Modifier::ITALIC)),
            ("~", modifier(Modifier::DIM)),
        ]
        .into_iter()
        .filter_map(|(mark, on)| on.then_some(mark))
        .collect();
        out.extend(marks.iter().copied());
        out.push_str(text);
        out.extend(marks.iter().rev().copied());
    }
    out
}

/// Each block of `page` as the view shows its first row: what goes before its
/// text (a heading's marks, a list item's marker, the indent of what sits
/// under an item), then its text, marked; a rule as three of its character.
fn view(page: &PageText) -> Vec<String> {
    page.blocks()
        .iter()
        .map(|block| {
            let shown = block.block();
            let Some(formed) = shown.formed() else {
                return marked(shown.as_line().expect("text"));
            };
            let lead: String =
                formed.lead().row(0, 0).map(|glyph| glyph.symbol).collect();
            match formed.form() {
                Form::Rule { ch, .. } => lead + &ch.to_string().repeat(3),
                _ => lead + &marked(formed.line()),
            }
        })
        .collect()
}

/// What each block of `page` is.
fn kinds(page: &PageText) -> Vec<BlockKind> {
    page.blocks()
        .iter()
        .map(|block| block.kind().clone())
        .collect()
}

/// Whether all of `line` shows in the code look.
fn all_code(line: &StyledLine) -> bool {
    !line.spans().is_empty()
        && line.spans().iter().all(|span| span.style.fg == Some(CODE))
}

/// A bookmark titled `title`, leading to the height `top` points up page
/// `page`.
fn mark_on(page: u32, title: &str, top: f32) -> Bookmark {
    Bookmark::to(
        title,
        Dest::Xyz {
            page,
            top: Some(top),
        },
    )
}

/// Each page of `file`'s view, its blocks as [`view`] shows them, read with
/// the pages beside them given all the time they need.
fn views(file: &Arc<PdfFile>) -> Vec<Vec<String>> {
    file.reading_neighbours_within(Duration::from_secs(60));
    (0..file.count())
        .map(|n| view(&file.text().read(file, n, true)))
        .collect()
}

/// A page of a running head (`head`, in italic at the top), a paragraph
/// saying `body` and a footer (`foot`) at the bottom: the paragraph's two
/// lines are the text.
fn headed(
    builder: PdfBuilder,
    head: &str,
    body: [&str; 2],
    foot: &str,
) -> PdfBuilder {
    builder
        .page(LETTER.0, LETTER.1)
        .text_in(Face::Italic, 72.0, 740.0, 9.0, head)
        .text(72.0, 660.0, 10.0, body[0])
        .text(72.0, 648.0, 10.0, body[1])
        .text(300.0, 40.0, 10.0, foot)
}

/// A page's view: `body`'s blocks between its running lines, `top` before
/// them and `bottom` after them (each as it shows, dim, a band's lines with
/// no blank line between them), every other block a blank line from the next.
fn around(top: &[&str], body: &[&str], bottom: &[&str]) -> Vec<String> {
    let groups = std::iter::once(top)
        .chain(body.chunks(1))
        .chain(std::iter::once(bottom))
        .filter(|group| !group.is_empty());
    let mut view = Vec::new();
    for (n, group) in groups.enumerate() {
        if n > 0 {
            view.push(String::new());
        }
        view.extend(group.iter().map(|block| (*block).to_owned()));
    }
    view
}

#[test]
fn running_heads_and_page_numbers_show_dim_where_they_are_and_are_found() {
    // Four pages under a running title in small type, each numbered its own
    // way at its foot over a journal's name, the last by its label: the head
    // a dim line first, the foot's two rows a dim stretch last, no blank line
    // between them.
    let feet = ["1", "- 2 -", "3", "A-4"];
    let mut builder = PdfBuilder::new();
    for foot in feet {
        let body =
            ["The page's own words, which go on", "over a second line."];
        builder = headed(builder, "THE RUNNING TITLE", body, foot).text(
            72.0,
            28.0,
            8.0,
            "A JOURNAL OF TESTS",
        );
    }
    let builder = builder.page_labels(vec![LabelRange {
        from: 3,
        style: Some('D'),
        prefix: Some("A-".to_owned()),
        start: Some(4),
    }]);
    let file = green(builder.build());
    let body = "The page's own words, which go on over a second line.";
    let pages: Vec<Vec<String>> = ["~1~", "~- 2 -~", "~3~", "~A-4~"]
        .into_iter()
        .map(|foot| {
            around(
                &["_~THE RUNNING TITLE~_"],
                &[body],
                &[foot, "~A JOURNAL OF TESTS~"],
            )
        })
        .collect();
    assert_eq!(views(&file), pages);
    // They are found as any text is, in the text view and as the pages are
    // searched.
    let doc = PdfTextDocument::new(Arc::clone(&file));
    assert_eq!(found(&doc, "RUNNING").len(), 4);
    let searched = doc.book().expect("a PDF's").searched();
    assert_eq!(found(&*searched, "RUNNING").len(), 4);

    // Slides with a footline under two rows of the navigation's dots, each in
    // three groups, the rows as close together as the footline is to them,
    // and closer than the slide's own lines: the footline one dim line, the
    // dots, no words, left out.
    let mut builder = PdfBuilder::new();
    let said = [
        "The first slide says",
        "The second one says",
        "And the last says",
    ];
    for (n, words) in said.into_iter().enumerate() {
        builder = builder
            .page(362.83, 272.13)
            .text(
                10.9,
                148.0,
                10.9,
                &format!("{words} this, going on a while"),
            )
            .text(10.9, 134.5, 10.9, "and over a second line, then ending.");
        for y in [17.5, 10.5] {
            builder = builder
                .text(200.0, y, 4.0, ". .")
                .text(250.0, y, 4.0, ". .")
                .text(300.0, y, 4.0, ". . . .");
        }
        builder = builder
            .text(26.0, 2.5, 6.0, "A. Speaker (Some Place)")
            .text(148.0, 2.5, 6.0, "Reading PDFs in a Pager")
            .text(250.0, 2.5, 6.0, "2025")
            .text(320.0, 2.5, 6.0, &format!("{} / 3", n + 1));
    }
    let slides: Vec<Vec<String>> = said
        .into_iter()
        .enumerate()
        .map(|(n, words)| {
            let text = format!(
                "{words} this, going on a while and over a second line, then \
                 ending."
            );
            let foot = format!(
                "~A. Speaker (Some Place) Reading PDFs in a Pager 2025 {} / \
                 3~",
                n + 1
            );
            around(&[], &[&text], &[&foot])
        })
        .collect();
    assert_eq!(views(&green(builder.build())), slides);

    // A word processor's pages, each footed `Page N of M` in the body's size
    // and face, its number a word space from its words: a dim line, its
    // number stepping under a total that stays.
    let mut builder = PdfBuilder::new();
    for n in 9..=11 {
        builder = builder
            .page(LETTER.0, LETTER.1)
            .text(72.0, 660.0, 11.0, "The page's own words, which go on")
            .text(72.0, 646.0, 11.0, "over a second line.")
            .text(270.0, 40.0, 11.0, &format!("Page {n} of 12"));
    }
    let footed: Vec<Vec<String>> = (9..=11)
        .map(|n| {
            let foot = format!("~Page {n} of 12~");
            around(&[], &[body], &[&foot])
        })
        .collect();
    assert_eq!(views(&green(builder.build())), footed);
}

#[test]
fn code_keeps_spacing_and_a_fixed_width_line_apart_is_a_line_of_its_own() {
    let usage = "few file.txt                      # show a file";
    let cut = "few -S file.txt                   # cut long lines";
    let page = first_page(
        &page()
            .text(72.0, 744.0, 10.0, "The program:")
            .text_in(Face::Fixed, 72.0, 720.0, 10.0, "fn main() {")
            .text_in(Face::Fixed, 72.0, 708.0, 10.0, "    let n     = 1;")
            // Its dash drawn in another font, as where the font lacks the
            // sign.
            .text_in(Face::Fixed, 72.0, 696.0, 10.0, "    // a ")
            .text(126.0, 696.0, 10.0, "–")
            .text_in(Face::Fixed, 132.0, 696.0, 10.0, " b")
            .text_in(Face::Fixed, 72.0, 672.0, 10.0, "    println!(\"{n}\");")
            .text_in(Face::Fixed, 72.0, 660.0, 10.0, "}")
            // A heading a line over code whose comments line up in a column.
            .text(72.0, 636.0, 10.0, "Usage")
            .text_in(Face::Fixed, 72.0, 624.0, 10.0, usage)
            .text_in(Face::Fixed, 72.0, 612.0, 10.0, cut)
            // An address set apart, and one within a sentence.
            .text(72.0, 588.0, 10.0, "Words before the address.")
            .text_in(
                Face::Fixed,
                72.0,
                564.0,
                10.0,
                "https://example.com/project",
            )
            .text(72.0, 540.0, 10.0, "Words after the address.")
            .text(72.0, 516.0, 10.0, "See the project page at")
            .text_in(Face::Fixed, 72.0, 504.0, 10.0, "https://example.com/a")
            .text(72.0, 492.0, 10.0, "for the manual.")
            // A sentence going on after a short line.
            .text(
                72.0,
                468.0,
                10.0,
                "Set it for good with git config --global",
            )
            .text(72.0, 456.0, 10.0, "core.pager 'few -+F'.")
            // Two glyphs of code at 2 pt, 400 pt apart: 333 columns,
            // given 80.
            .text_in(Face::Fixed, 72.0, 420.0, 2.0, "a")
            .text_in(Face::Fixed, 472.0, 420.0, 2.0, "b")
            .text_in(Face::Fixed, 72.0, 417.6, 2.0, "a")
            .text_in(Face::Fixed, 472.0, 417.6, 2.0, "b"),
    );
    let far = format!("a{}b", " ".repeat(80));
    assert_eq!(
        view(&page),
        [
            "The program:",
            "",
            "fn main() {",
            "    let n     = 1;",
            "    // a – b",
            "",
            "    println!(\"{n}\");",
            "}",
            "",
            "Usage",
            "",
            usage,
            cut,
            "",
            "Words before the address.",
            "",
            "https://example.com/project",
            "",
            "Words after the address.",
            "",
            "See the project page at https://example.com/a for the manual.",
            "",
            "Set it for good with git config --global core.pager 'few \
             -+F'.",
            "",
            &far,
            &far,
        ]
    );
    // Each code line is kept as it is, never wrapped at words, in the code
    // look.
    for block in &page.blocks()[2..8] {
        assert_eq!(*block.kind(), BlockKind::Code { under: 0 });
        let formed = block.block().formed().expect("a formed line");
        assert_eq!(formed.form(), Form::Preformatted);
        assert!(
            block.text().is_empty() || all_code(formed.line()),
            "{block:?}"
        );
    }
    // The one set apart is a paragraph of its own in the code look; the other
    // goes on in its sentence, in the code look there.
    let apart = &page.blocks()[16];
    assert_eq!(*apart.kind(), BlockKind::Paragraph);
    let Block::Line(line) = &**apart.block() else {
        panic!("not a line: {apart:?}");
    };
    assert!(all_code(line), "{line:?}");
    let sentence = page.blocks()[20].block().as_line().unwrap();
    let at = sentence.text().find("https").unwrap() as u32;
    let looks = |offset: u32| sentence.style_at(offset).0.fg;
    assert_eq!(
        (looks(at - 2), looks(at), looks(at + 20)),
        (None, Some(CODE), Some(CODE))
    );

    // Code with its lines numbered at their left in the body's font, as
    // `listings` sets it: code still, each line's number before it with the
    // gap between them, all in the code look; the sentence before it a
    // paragraph of its own. Then the same set smaller in fixed columns wider
    // than the font's characters, every other line numbered in tiny figures:
    // its words whole, each in its column.
    let file = green(std::fs::read(fixture("listings.pdf")).unwrap());
    let listing = file.text().read(&file, 0, true);
    assert_eq!(
        view(&listing),
        [
            "The reader below is set with line numbers, as many papers set \
             code.",
            "",
            " 1  #include <stdio.h>",
            " 2",
            " 3  /* Read lines and count them. */",
            " 4  int main(void) {",
            " 5      int lines = 0;",
            " 6      for (int c; (c = getchar()) != EOF; )",
            " 7          if (c == 10)",
            " 8              lines++;",
            " 9      printf(\"%d\\n\", lines);",
            "10      return 0;",
            "11  }",
            "",
            "And the text goes on after it, to the same reader set smaller \
             in fixed \
             columns, as listings sets code unless told otherwise, every \
             other line numbered.",
            "",
            "1  #include <stdio.h>",
            "   int main(void) {",
            "3      int c, lines = 0;",
            "       while ((c = getchar()) != EOF)",
            "5          lines += c == 10;",
            "       printf(\"%d\\n\", lines);",
            "7  }",
        ]
    );
    for block in listing.blocks()[2..13]
        .iter()
        .chain(&listing.blocks()[16..])
    {
        let formed = block.block().formed().expect("a formed line");
        assert!(all_code(formed.line()), "{block:?}");
    }
}

/// Every match of `pattern` in `doc` from its start, as (block, offset,
/// length).
fn found(doc: &dyn Document, pattern: &str) -> Vec<(BlockId, u32, u32)> {
    let q = Query::new(pattern, CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut hits = Vec::new();
    let from = Anchor::start(doc.first().unwrap());
    doc.search(&q, from, Direction::Forward, &cancel, &mut |m: Match| {
        hits.push((m.anchor.block, m.anchor.offset, m.len));
        Flow::Continue
    });
    hits
}

/// Lines of code as drawn: each its indent of spaces, then text of no space
/// at either end; an empty line now and then, never first, last or two in a
/// row, and two lines in a row somewhere (which tells how far apart its lines
/// are).
fn code_lines() -> impl Strategy<Value = Vec<String>> {
    let text = "[a-z0-9{}();=\"<>.,]([a-z0-9{}();=\"<>., \
                ]{0,30}[a-z0-9{}();=\"<>.,])?";
    let line = (0usize..8, text)
        .prop_map(|(indent, text)| " ".repeat(indent) + &text);
    let entry = prop_oneof![4 => line.prop_map(Some), 1 => Just(None)];
    proptest::collection::vec(entry, 2..10).prop_filter_map(
        "empty lines placed well",
        |lines| {
            let empty_at_end =
                lines.first()?.is_none() || lines.last()?.is_none();
            let pairs = || {
                lines
                    .windows(2)
                    .map(|pair| (pair[0].is_some(), pair[1].is_some()))
            };
            let empty_twice = pairs().any(|pair| pair == (false, false));
            let two_in_a_row = pairs().any(|pair| pair == (true, true));
            (!empty_at_end && !empty_twice && two_in_a_row).then(|| {
                lines.into_iter().map(Option::unwrap_or_default).collect()
            })
        },
    )
}

/// A line a page draws: its words, its face, whether at a heading's size (in
/// bold: words set larger in the text's own face would be the text, and the
/// other lines smaller than it), whether a bullet goes before it, whether a
/// paragraph's gap comes before it, and whether a bookmark titled as it is
/// leads to it.
#[derive(Clone, Debug)]
struct Drawn {
    words: Vec<String>,
    face: Face,
    large: bool,
    bullet: bool,
    gap: bool,
    named: bool,
}

fn drawn_line() -> impl Strategy<Value = Drawn> {
    let face = prop::sample::select(vec![
        Face::Regular,
        Face::Bold,
        Face::Italic,
        Face::Fixed,
    ]);
    (
        proptest::collection::vec("[a-z]{1,8}", 1..8),
        face,
        prop::bool::weighted(0.2),
        prop::bool::weighted(0.2),
        prop::bool::weighted(0.3),
        prop::bool::weighted(0.2),
    )
        .prop_map(|(words, face, large, bullet, gap, named)| {
            let bullet = bullet && face == Face::Regular && !large;
            Drawn {
                words,
                face: if large { Face::Bold } else { face },
                large,
                bullet,
                gap,
                // A bookmark never names a list's item: its line, bullet and
                // all, would be the heading.
                named: named && !bullet,
            }
        })
}

/// The words of a line of text in a page's band.
fn band_words() -> impl Strategy<Value = Vec<String>> {
    proptest::collection::vec("[a-z]{1,8}", 1..5)
}

/// A line of the text opening each page, in its top band, at one height: a
/// one-line paragraph or a heading over a paragraph's gap, a table's caption,
/// a code listing going on from the page before, a slide's title, or a
/// chapter's number set large and alone.
#[derive(Clone, Copy, Debug)]
enum Opening {
    /// Words of its own.
    Paragraph,
    /// `N words`, numbered as the pages are, in bold at the body's size.
    Heading,
    /// The same words on every page, in bold at the body's size, and a line
    /// of the page's own words at the text's pitch.
    Repeated,
    /// `Table N: words`.
    Caption,
    /// `}`, and the listing's next line, at the code's pitch.
    Code,
    /// `end` in bold, and the listing's next line, at the code's pitch.
    Keyword,
    /// `Question N`, in bold.
    Question,
    /// The same words on every page, set larger than the body, over a wide
    /// gap and a sentence.
    Title,
    /// `N`, set large, over a title as large in bold and a sentence: a page
    /// mostly of large text.
    Number,
}

/// A running head over every page: a title in small type, the same on every
/// page; or the page's number set off from a title by a wide gap, on
/// two-sided pages the number on the outer side and another title on odd
/// pages.
#[derive(Clone, Copy, Debug)]
enum Head {
    Same,
    Numbered { two_sided: bool },
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn the_text_views_words_are_the_pages_words_in_order(
        pages in proptest::collection::vec(
            proptest::collection::vec(drawn_line(), 1..8),
            1..6,
        ),
        // Bookmarks whose titles no line says, leading above each page's
        // first line and below its last.
        titles in
            proptest::collection::vec((any::<bool>(), any::<bool>()), 5),
        // A running head over every page of more than one (two-sided only
        // where each page has another of its side within two), and page
        // numbers at their feet: alone, or as a word processor writes them,
        // `Page N of M`.
        head in prop::option::of(prop_oneof![
            Just(Head::Same),
            any::<bool>().prop_map(|two_sided| Head::Numbered { two_sided }),
        ]),
        feet in prop::option::of(any::<bool>()),
        // Text in the bands at one height on the pages that have it, its
        // words the same on each page but for the page's number: a line
        // opening the page; and a one-line footnote numbered as the pages
        // are, under a smaller raised mark or at the text's size.
        opening in prop::option::of(prop::sample::select(vec![
            Opening::Paragraph,
            Opening::Heading,
            Opening::Repeated,
            Opening::Caption,
            Opening::Code,
            Opening::Keyword,
            Opening::Question,
            Opening::Title,
            Opening::Number,
        ])),
        raised in prop::option::of(any::<bool>()),
        words in band_words(),
        shown in proptest::collection::vec((any::<bool>(), any::<bool>()), 5),
    ) {
        let count = pages.len();
        let two_sided =
            matches!(head, Some(Head::Numbered { two_sided: true }))
                && count >= 4;
        let words = words.join(" ");
        let mut builder = PdfBuilder::new();
        let mut marks = Vec::new();
        // Each word drawn, in order, and whether it shows dim (a running
        // line's).
        let mut wanted: Vec<(String, bool)> = Vec::new();
        let mut want = |text: &str, dim: bool| {
            wanted.extend(text.split(' ').map(|word| (word.to_owned(), dim)));
        };
        for (n, lines) in pages.iter().enumerate() {
            let page = n as u32;
            let number = (n + 1).to_string();
            builder = builder.page(LETTER.0, LETTER.1);
            // The running lines, dim, the head first and the foot last: none
            // on a page alone, where nothing tells them.
            let mut running = (None, None);
            if count > 1 {
                (builder, running.0) = match head {
                    Some(Head::Same) => (
                        builder.text(72.0, 760.0, 8.0, "A RUNNING TITLE"),
                        Some("A RUNNING TITLE".to_owned()),
                    ),
                    Some(Head::Numbered { .. })
                        if two_sided && n % 2 == 1 =>
                    {
                        (
                            builder
                                .text_in(
                                    Face::Italic,
                                    72.0,
                                    760.0,
                                    10.0,
                                    "THE CHAPTER",
                                )
                                .text_in(
                                    Face::Italic,
                                    520.0,
                                    760.0,
                                    10.0,
                                    &number,
                                ),
                            Some(format!("THE CHAPTER {number}")),
                        )
                    }
                    Some(Head::Numbered { .. }) => (
                        builder
                            .text_in(Face::Italic, 72.0, 760.0, 10.0, &number)
                            .text_in(
                                Face::Italic,
                                300.0,
                                760.0,
                                10.0,
                                "THE BOOK'S TITLE",
                            ),
                        Some(format!("{number} THE BOOK'S TITLE")),
                    ),
                    None => (builder, None),
                };
                if let Some(counted) = feet {
                    let foot = if counted {
                        format!("Page {number} of {count}")
                    } else {
                        number.clone()
                    };
                    builder = builder.text(300.0, 40.0, 10.0, &foot);
                    running.1 = Some(foot);
                }
            }
            let (above, below) = titles[n];
            // Above the head.
            if above {
                let title = format!("Title {n}0");
                marks.push(mark_on(page, &title, 775.0));
                want(&title, false);
            }
            if let Some(head) = &running.0 {
                want(head, true);
            }
            let (opens, noted) = shown[n];
            // Below the top band.
            let mut baseline = 650.0;
            if let Some(opening) = opening.filter(|_| opens) {
                builder = match opening {
                    Opening::Paragraph => {
                        // Words of its own: the same paragraph set apart on
                        // every page would be a running line.
                        let own =
                            ["alpha", "bravo", "charlie", "delta", "echo"][n];
                        let text = format!("{own} {words}");
                        want(&text, false);
                        builder.text(72.0, 700.0, 10.0, &text)
                    }
                    Opening::Heading => {
                        let text = format!("{number} {words}");
                        want(&text, false);
                        builder.text_in(Face::Bold, 72.0, 700.0, 10.0, &text)
                    }
                    Opening::Repeated => {
                        let own =
                            ["alpha", "bravo", "charlie", "delta", "echo"][n];
                        let next = format!("{own} {words}");
                        want(&words, false);
                        want(&next, false);
                        builder
                            .text_in(Face::Bold, 72.0, 700.0, 10.0, &words)
                            .text(72.0, 688.0, 10.0, &next)
                    }
                    Opening::Caption => {
                        let text = format!("Table {number}: {words}");
                        want(&text, false);
                        builder.text(72.0, 700.0, 10.0, &text)
                    }
                    Opening::Code => {
                        let own =
                            ["alpha", "bravo", "charlie", "delta", "echo"][n];
                        let next = format!("{own}({words});");
                        want("}", false);
                        want(&next, false);
                        builder
                            .text_in(Face::Fixed, 72.0, 700.0, 10.0, "}")
                            .text_in(Face::Fixed, 72.0, 688.0, 10.0, &next)
                    }
                    Opening::Keyword => {
                        let own =
                            ["alpha", "bravo", "charlie", "delta", "echo"][n];
                        let next = format!("{own}({words});");
                        want("end", false);
                        want(&next, false);
                        builder
                            .text_in_font(
                                FontSpec::named("Courier-Bold"),
                                72.0,
                                700.0,
                                10.0,
                                "end",
                            )
                            .text_in(Face::Fixed, 72.0, 688.0, 10.0, &next)
                    }
                    Opening::Question => {
                        let text = format!("Question {number}");
                        want(&text, false);
                        builder.text_in(Face::Bold, 72.0, 700.0, 10.0, &text)
                    }
                    Opening::Title => {
                        let sentence = "It goes on here.";
                        want(&words, false);
                        want(sentence, false);
                        baseline = 630.0;
                        builder
                            .text(72.0, 700.0, 14.0, &words)
                            .text(72.0, 640.0, 10.0, sentence)
                    }
                    Opening::Number => {
                        let sentence = "It opens here.";
                        want(&number, false);
                        want(&words, false);
                        want(&words, false);
                        want(sentence, false);
                        baseline = 560.0;
                        builder
                            .text(72.0, 700.0, 25.0, &number)
                            .text_in(Face::Bold, 72.0, 640.0, 25.0, &words)
                            .text_in(Face::Bold, 72.0, 610.0, 25.0, &words)
                            .text(72.0, 585.0, 10.0, sentence)
                    }
                };
            }
            // A line after a bulleted one hangs under its text, as an item's
            // goes on.
            let mut under: Option<f32> = None;
            for line in lines {
                let size = if line.large { 14.0 } else { 10.0 };
                if line.gap {
                    baseline -= 1.5 * size;
                }
                baseline -= 1.2 * size;
                let text = line.words.join(" ");
                if line.named {
                    // Just over its top, which is 0.8 of its size over its
                    // baseline.
                    marks.push(mark_on(
                        page,
                        &text,
                        baseline + 0.8 * size + 1.0,
                    ));
                }
                let x = under.unwrap_or(72.0);
                builder = if line.bullet {
                    builder.text(x, baseline, size, "•").text(
                        x + 12.0,
                        baseline,
                        size,
                        &text,
                    )
                } else {
                    builder.text_in(line.face, x, baseline, size, &text)
                };
                under = line.bullet.then_some(x + 12.0);
                want(&text, false);
            }
            if below {
                let title = format!("Title {n}9");
                marks.push(mark_on(page, &title, baseline - 30.0));
                want(&title, false);
            }
            if let Some(raised) = raised.filter(|_| noted) {
                builder = if raised {
                    builder
                        .text(72.0, 93.0, 6.0, &number)
                        .text(80.0, 90.0, 8.0, &words)
                } else {
                    builder.text(
                        72.0,
                        90.0,
                        8.0,
                        &format!("{number}. {words}"),
                    )
                };
                want(
                    &if raised {
                        format!("{number} {words}")
                    } else {
                        format!("{number}. {words}")
                    },
                    false,
                );
            }
            if let Some(foot) = &running.1 {
                want(foot, true);
            }
        }
        let file = green(builder.outline(marks).build());
        file.reading_neighbours_within(Duration::from_secs(60));

        let words: Vec<(String, bool)> = (0..file.count())
            .flat_map(|n| {
                let text = file.text().read(&file, n, false);
                text.blocks()
                    .iter()
                    .flat_map(|block| {
                        let dim =
                            block.block().as_line().is_some_and(|line| {
                                !line.spans().is_empty()
                                    && line.spans().iter().all(|span| {
                                        span.style
                                            .add_modifier
                                            .contains(Modifier::DIM)
                                    })
                            });
                        block
                            .text()
                            .split_whitespace()
                            .map(move |word| (word.to_owned(), dim))
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        prop_assert_eq!(words, wanted);
    }

    #[test]
    fn a_code_lines_spacing_matches_its_glyphs(lines in code_lines()) {
        let mut builder = page();
        for (n, line) in lines.iter().enumerate() {
            if !line.is_empty() {
                // Below the page's top band, where a lone numeral would be
                // its number.
                builder = builder.text_in(
                    Face::Fixed,
                    72.0,
                    640.0 - 12.0 * n as f32,
                    10.0,
                    line,
                );
            }
        }
        let page = first_page(&builder);

        let indent = lines
            .iter()
            .filter(|line| !line.is_empty())
            .map(|line| line.len() - line.trim_start().len())
            .min()
            .unwrap_or(0);
        let wanted: Vec<&str> = lines
            .iter()
            .map(|line| line.get(indent..).unwrap_or_default())
            .collect();
        let texts: Vec<&str> =
            page.blocks().iter().map(|block| block.text()).collect();
        prop_assert_eq!(texts, wanted);
        prop_assert!(
            page.blocks()
                .iter()
                .all(|block| *block.kind() == BlockKind::Code { under: 0 }),
            "{:?}",
            kinds(&page)
        );
    }

}
