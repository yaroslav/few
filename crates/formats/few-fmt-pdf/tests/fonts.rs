//! What a page's fonts give its text in the text view: bold and italic words
//! show bold and italic, and words in a fixed-width font show in the code
//! look. Each font is told by its name and its descriptor.

mod common;

use std::sync::Arc;

use few_doc::StyledLine;
use few_doc::look::DocLooks;
use few_fmt_pdf::test_support::{Face, FontSpec, PdfBuilder};
use few_fmt_pdf::{BlockKind, PageText, PdfFile};
use ratatui_core::style::{Color, Modifier, Style};

use common::opened;

const LETTER: (f32, f32) = (612.0, 792.0);

/// The code look these tests set: green.
const CODE: Color = Color::Green;

/// `file` with green code.
fn green(file: Arc<PdfFile>) -> Arc<PdfFile> {
    file.set_looks(Arc::new(|| DocLooks {
        code: Style::new().fg(CODE),
        ..DocLooks::plain()
    }));
    file
}

/// `line`'s text with its looks marked: `` `code` ``, `*bold*`, `_italic_`,
/// in that order from the outside in.
fn marked(line: &StyledLine) -> String {
    let mut out = String::new();
    for span in line.spans() {
        let text =
            &line.text()[span.range.start as usize..span.range.end as usize];
        let style = span.style;
        let code = style.fg == Some(CODE);
        let bold = style.add_modifier.contains(Modifier::BOLD);
        let italic = style.add_modifier.contains(Modifier::ITALIC);
        let marks = [(code, "`"), (bold, "*"), (italic, "_")];
        for (on, mark) in marks {
            if on {
                out.push_str(mark);
            }
        }
        out.push_str(text);
        for (on, mark) in marks.iter().rev() {
            if *on {
                out.push_str(mark);
            }
        }
    }
    out
}

/// Each block of `page`'s text but the blank lines between them and the rules
/// under headings, marked.
fn blocks(page: &PageText) -> Vec<String> {
    page.blocks()
        .iter()
        .filter(|block| {
            !matches!(block.kind(), BlockKind::Blank | BlockKind::Rule)
        })
        .map(|block| marked(block.block().as_line().expect("text")))
        .collect()
}

/// Each page of `bytes`, opened with green code, its blocks marked.
fn pages(bytes: Vec<u8>) -> Vec<Vec<String>> {
    let file = green(opened(bytes));
    (0..file.count())
        .map(|n| blocks(&file.text().read(&file, n, true)))
        .collect()
}

#[test]
fn a_fonts_look_comes_from_its_face_its_descriptor_or_its_name() {
    // A page of each, saying "word".
    let faces = [
        (Face::Regular, "word"),
        (Face::Bold, "*word*"),
        (Face::Italic, "_word_"),
        (Face::BoldItalic, "*_word_*"),
        (Face::Fixed, "`word`"),
    ];
    let spec = |name, flags, weight, italic_angle| FontSpec {
        name,
        flags,
        weight,
        italic_angle,
    };
    let specs = [
        (spec("Plain", Some(32), None, None), "word"),
        // ForceBold, Italic, FixedPitch.
        (spec("Plain", Some(0x40000), None, None), "*word*"),
        (spec("Plain", Some(1), None, None), "`word`"),
        (spec("Plain", None, Some(600), None), "*word*"),
        (spec("Plain", None, None, Some(-12.0)), "_word_"),
        // TeX's fonts as their names and descriptors are written: CMTT10's
        // descriptor has no FixedPitch flag.
        (spec("CMBX10", Some(0x40006), None, None), "*word*"),
        (spec("CMTI10", Some(0x46), None, Some(-14.04)), "_word_"),
        (spec("CMTT10", Some(6), None, None), "`word`"),
    ];
    // Its name alone.
    let names = [
        ("TimesNewRomanPS-BoldItalicMT", "*_word_*"),
        ("ABCDEF+Minion-BoldIt", "*_word_*"),
        ("Helvetica-Light", "word"),
        ("AvantGarde-Demi", "*word*"),
        ("CourierNewPSMT", "`word`"),
        ("DejaVuSansMono-Oblique", "`_word_`"),
        ("LMMono10-Regular", "`word`"),
        ("Barcode39", "word"),
        ("Italiana", "word"),
        // A prefix that isn't a subset's stays part of the name.
        ("abcdef+Bold", "*word*"),
        ("CMSLTT10", "`_word_`"),
        ("CMMIB10", "*_word_*"),
        ("CMSY10", "word"),
        ("XYZABC+CMBX10", "*word*"),
    ];
    let mut builder = PdfBuilder::new();
    let mut wanted = Vec::new();
    for (face, want) in faces {
        builder = builder
            .page(LETTER.0, LETTER.1)
            .text_in(face, 72.0, 400.0, 12.0, "word");
        wanted.push((format!("{face:?}"), want));
    }
    let named = specs
        .into_iter()
        .chain(names.map(|(name, want)| (FontSpec::named(name), want)));
    for (font, want) in named {
        builder = builder
            .page(LETTER.0, LETTER.1)
            .text_in_font(font, 72.0, 400.0, 12.0, "word");
        wanted.push((format!("{font:?}"), want));
    }
    // A font missing from the page's resources: drawn in one hayro stands in
    // with.
    builder = builder
        .page(LETTER.0, LETTER.1)
        .content("BT /Nope 12 Tf 72 700 Td (word) Tj ET");
    wanted.push(("a missing font".to_owned(), "word"));

    let shown = pages(builder.build());
    assert_eq!(shown.len(), wanted.len());
    for ((font, want), got) in wanted.iter().zip(&shown) {
        assert_eq!(got, &[*want], "{font}");
    }
}
