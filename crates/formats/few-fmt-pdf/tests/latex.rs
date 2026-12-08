//! A PDF as LaTeX makes it: `tests/fixtures/latex.pdf`, made from
//! `tests/fixtures/latex.tex` with `SOURCE_DATE_EPOCH=1700000000 tectonic
//! latex.tex` (Tectonic 0.17.0, which typesets with XeLaTeX and writes the
//! PDF with xdvipdfmx). Its fonts are Computer Modern, embedded as Type 1C
//! (`\usepackage[OT1]{fontenc}` and the `cm` families), its outline
//! hyperref's, its front page numbered in roman and the rest in figures, its
//! running heads `headings`'.
//!
//! Four pages: 0 the title and contents (footer `i`); 1 sections 1, 1.1 and
//! 2, with a list, a numbered list, `verbatim` code and two web links; 2
//! section 3; 3 section 4, whose heading takes two lines.

mod common;

use std::sync::Arc;
use std::time::Duration;

use few_doc::look::DocLooks;
use few_doc::{Document, Form, HeadingAt, StyledLine};
use few_fmt_pdf::{PdfDocument, PdfFile, PdfTextDocument};
use ratatui_core::style::{Color, Modifier, Style};

use common::{fixture, mapped};

/// The code look these tests set: green.
const CODE: Color = Color::Green;

fn latex() -> Arc<PdfFile> {
    PdfFile::open(mapped(&fixture("latex.pdf"))).unwrap()
}

/// What a run of text shows as: its link's target, and whether it is code,
/// bold, italic and dim.
type Looks<'a> = (Option<&'a str>, [bool; 4]);

/// `line`'s text with its looks marked, from the outside in: `[text](target)`
/// for a link, `` `code` ``, `*bold*`, `_italic_` and `~dim~`.
fn marked(line: &StyledLine) -> String {
    let mut out = String::new();
    let mut runs: Vec<(String, Looks)> = Vec::new();
    for span in line.spans() {
        let text =
            &line.text()[span.range.start as usize..span.range.end as usize];
        let style = span.style;
        let looks = [
            style.fg == Some(CODE),
            style.add_modifier.contains(Modifier::BOLD),
            style.add_modifier.contains(Modifier::ITALIC),
            style.add_modifier.contains(Modifier::DIM),
        ];
        let key =
            (span.extras.link.and_then(|id| line.link_target(id)), looks);
        match runs.last_mut() {
            Some((run, same)) if *same == key => run.push_str(text),
            _ => runs.push((text.to_owned(), key)),
        }
    }
    for (text, (target, looks)) in runs {
        let marks: Vec<&str> = ["`", "*", "_", "~"]
            .into_iter()
            .zip(looks)
            .filter_map(|(mark, on)| on.then_some(mark))
            .collect();
        if target.is_some() {
            out.push('[');
        }
        out.extend(marks.iter().copied());
        out.push_str(&text);
        out.extend(marks.iter().rev().copied());
        if let Some(target) = target {
            out.push_str(&format!("]({target})"));
        }
    }
    out
}

#[test]
fn its_text_view_shows_its_structure_and_looks() {
    // Every page read, with the code look green, as the text view shows it a
    // row each block: its lead and its text marked, a rule as three of its
    // character.
    let file = latex();
    file.set_looks(Arc::new(|| DocLooks {
        code: Style::new().fg(CODE),
        ..DocLooks::plain()
    }));
    file.reading_neighbours_within(Duration::from_secs(60));
    for page in 0..file.count() {
        file.text().read(&file, page, true);
    }
    let doc = PdfTextDocument::new(Arc::clone(&file));
    let mut shown = Vec::new();
    let mut at = doc.first();
    while let Some(id) = at {
        let block = doc.block(id);
        shown.push(match block.formed() {
            Some(formed) => {
                let lead: String = formed
                    .lead()
                    .row(0, 0)
                    .map(|glyph| glyph.symbol)
                    .collect();
                match formed.form() {
                    Form::Rule { ch, .. } => lead + &ch.to_string().repeat(3),
                    _ => lead + &marked(formed.line()),
                }
            }
            None => marked(block.as_line().expect("text")),
        });
        at = doc.next(id);
    }

    // The front page numbered `i`, its footer saying so (its label) dim at
    // its foot; the title and the contents' heading headings by their size;
    // the contents' entries, sections' in bold. Then pages 1 to 3 under their
    // running heads, each naming another section, so no page shows one
    // repeated, and they are text: the outline's sections at their depths,
    // the bookmark naming no line put in; bold, italic and typewriter words;
    // the itemize, its nested list, then the enumerate and the verbatim block
    // with its spacing; the two web links, the reference within the file
    // text.
    assert_eq!(
        shown,
        [
            "~── page i ──~",
            "",
            "# *Reading a Typeset Page*",
            "═══",
            "",
            "## *Contents*",
            "───",
            "",
            "*1 Looks of the Words 1*",
            "",
            "1.1 A List and Some Code . . . . . . . . . . . . . . . . . . . \
             . . . . . 1",
            "",
            "*2 Links and Pages 1*",
            "",
            "*3 More Pages 2*",
            "",
            "*4 A Heading Long Enough to Be Set Over Two Lines at the Top of \
             the Last Page 3*",
            "",
            "~i~",
            "",
            "~── page 1 ──~",
            "",
            "_1 LOOKS OF THE WORDS_ 1",
            "",
            "# *1 Looks of the Words*",
            "═══",
            "",
            "Most of this page is set in the body font. Some words are *set \
             in bold*, some are \
             _set in italic_, and a command such as `least --help` is set in \
             a typewriter face. \
             A sentence long enough to wrap shows that paragraphs are joined \
             again whatever the \
             width of the window, and that words broken across two lines \
             with a hyphen read \
             whole. Uncharacteristically, incomprehensibilities \
             notwithstanding, \
             counterrevolutionaries institutionalised extraordinarily \
             uncompromising \
             misunderstandings internationally.",
            "",
            "## *1.1 A List and Some Code*",
            "───",
            "",
            "• The first item of a list, long enough to run over onto a \
             second line under its \
             own text rather than under the bullet.",
            "• The second item, with a list of its own:",
            "  ◦ a deeper item;",
            "  ◦ another deeper item.",
            "",
            "1. A numbered step.",
            "2. Another numbered step.",
            "",
            "`fn main() {`",
            "`    let words = [\"one\", \"two\"];`",
            "`    let n     = words.len();`",
            "`    println!(\"{n}\");`",
            "`}`",
            "",
            "# *2 Links and Pages*",
            "═══",
            "",
            "The project’s page is at \
             [`https://example.com/project`](https://example.com/project), \
             and [the manual](https://example.org/manual) says more. Section \
             3 is on another \
             page.",
            "",
            "## *A Bookmark Without a Line*",
            "───",
            "",
            "A paragraph under a bookmark that names no line of the page.",
            "",
            "~── page 2 ──~",
            "",
            "_3 MORE PAGES_ 2",
            "",
            "# *3 More Pages*",
            "═══",
            "",
            "This page has the same running header as the one before it, and \
             its page number at \
             the top, so neither shows in the text view.",
            "",
            "~── page 3 ──~",
            "",
            "_4 A HEADING LONG ENOUGH TO BE SET OVER TWO LINES AT THE TOP OF \
             THE LAST PAGE_3",
            "",
            "# *4 A Heading Long Enough to Be Set Over Two Lines at the Top \
             of the Last Page*",
            "═══",
            "",
            "A last short paragraph.",
        ]
    );

    // Its headings are its bookmarks, each on the page it leads to, the same
    // in both views; it has no Title.
    let listed = doc.headings().expect("a PDF lists its headings").list();
    let pages: Vec<(u8, &str, u32)> = listed
        .iter()
        .map(|h| match h.at {
            HeadingAt::Unit(at) => (h.level, &*h.title, at.unit),
            HeadingAt::Text(_) => {
                panic!("a PDF's heading is on its page: {h:?}")
            }
        })
        .collect();
    let long = "A Heading Long Enough to Be Set Over Two Lines at the Top of \
                the Last Page";
    let by_hand = [
        (1, "Looks of the Words", 1),
        (2, "A List and Some Code", 1),
        (1, "Links and Pages", 1),
        (2, "A Bookmark Without a Line", 1),
        (1, "More Pages", 2),
        (1, long, 3),
    ];
    assert_eq!(pages, by_hand);
    let pages_view = PdfDocument::new(Arc::clone(&file));
    assert_eq!(pages_view.headings().unwrap().list(), listed);
    assert_eq!((doc.title(), pages_view.title()), (None, None));
}
