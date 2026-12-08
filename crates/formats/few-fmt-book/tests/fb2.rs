//! FB2 books: their elements in the shared document look, one book read the
//! same from a file, a zip or another encoding, and any bytes opening or
//! saying why.
//!
//! The fixtures (`tests/fixtures/fb2/`) were made for these tests, their text
//! made up:
//! - `small.fb2`: `pandoc book.md -t fb2 -o small.fb2` (pandoc 3.12.1), its
//!   pictures made by `magick -size 40x60 xc:'#3060a0' -fill '#e0c040' -draw
//!   'rectangle 10,20 29,39' -strip cover.png` and `magick -size 32x16
//!   xc:'#208040' -fill '#c03030' -draw 'rectangle 16,0 31,15' -strip
//!   lantern.png`;
//! - `small.fb2.zip`: `zip -X small.fb2.zip small.fb2`; `small.fbz`: `cp
//!   small.fb2.zip small.fbz`;
//! - `ru.fb2`: `pandoc ru.md -t fb2 -o ru.fb2`; `ru1251.fb2`: `sed
//!   's/encoding="UTF-8"/encoding="windows-1251"/' ru.fb2 | iconv -f UTF-8 -t
//!   WINDOWS-1251 > ru1251.fb2`;
//! - `elements.fb2`: written by hand, its picture `magick -size 8x8
//!   xc:'#f0d020' -strip star.png` in base64.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::cpu_time;
use few_doc::book::{RULE, SAID, UnitReader, UnitText, block_id, split};
use few_doc::look::DocLooks;
use few_doc::table::TableRow;
use few_doc::{
    Block, Document, Form, HeadingAt, ImageKind, ImageZoom, LayoutOpts,
    PageMargins, TableOpts, Unit, Wrap,
};
use few_fmt_book::{Fb2Document, Fb2File, Fb2Format};
use few_format::{Format, Input, OpenCx};
use few_stream::{HeldBytes, MappedFile};
use proptest::prelude::*;
use proptest::test_runner::TestRunner;
use ratatui_core::style::{Color, Modifier, Style};

/// How long a part is waited for.
const WAIT: Duration = Duration::from_secs(10);

/// Looks of their own for every part, so each can be told in a row.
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

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/fb2")
        .join(name)
}

/// The book in fixture `name`, opened as few opens a file.
fn opened(name: &str) -> Arc<dyn Document> {
    Fb2Format::new(Arc::new(looks))
        .open(Input::File(fixture(name)), &OpenCx::default())
        .expect("an FB2")
}

/// The book in `bytes`, every part of it read.
fn read(bytes: Vec<u8>) -> Fb2Document {
    let file = Fb2File::open_in(
        HeldBytes::Memory(bytes.into()),
        Some(Arc::new(looks)),
    )
    .expect("an FB2");
    let file = Arc::new(file);
    for u in 0..file.count() {
        file.layer().read(&file, u, true);
    }
    UnitText::new(file)
}

fn bytes_of(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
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

/// A row as runs of text of one style.
type Runs = Vec<(String, Style)>;

fn runs(pairs: &[(&str, Style)]) -> Runs {
    pairs.iter().map(|&(t, s)| (t.to_owned(), s)).collect()
}

/// Each screen row `doc` takes at `width` columns, as runs of one style, the
/// blanks at its end left out; a picture drawn is one row, `<picture W×H>`.
fn shown(doc: &dyn Document, width: u16) -> Vec<Runs> {
    let mut rows = Vec::new();
    let mut at = doc.first();
    while let Some(id) = at {
        rows.extend(block_rows(&doc.block(id), width));
        at = doc.next(id);
    }
    rows
}

/// The text of each screen row `doc` takes at `width` columns.
fn rows(doc: &dyn Document, width: u16) -> Vec<String> {
    shown(doc, width)
        .into_iter()
        .map(|runs| runs.into_iter().map(|(text, _)| text).collect())
        .collect()
}

fn block_rows(block: &Block, width: u16) -> Vec<Runs> {
    let o = opts(width);
    let (line, layout, text_opts) = match block {
        Block::TableRow(row) => return table_rows(row, width),
        Block::Image(image) => {
            let (w, h) = image.source.size_px();
            return vec![runs(&[(
                &format!("<picture {w}×{h}>"),
                Style::new(),
            )])];
        }
        Block::Line(line) => (line, line.layout(o), o),
        Block::Formed(formed) => {
            (formed.line(), formed.layout(o), formed.text_opts(o))
        }
        other => panic!("not text: {other:?}"),
    };
    let mut rows = Vec::new();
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
        rows.push(joined(cells));
    }
    rows
}

/// Each screen row a framed table's row takes, from its first column.
fn table_rows(row: &TableRow, width: u16) -> Vec<Runs> {
    let layout = row.layout(opts(width));
    let grid = row.columns().grid().expect("a framed row");
    let solved = layout
        .table()
        .and_then(|t| t.solved())
        .expect("a framed row keeps its widths");
    let lead = grid.lead_cols(width);
    let view = grid.view(solved, 0, width - lead);
    let mut rows = Vec::new();
    for r in 0..layout.rows.len() {
        let mut cells: Vec<(String, Style)> = Vec::new();
        let mut col = 0u32;
        for g in row.framed_glyphs(&layout, r, &view) {
            while col < g.x {
                cells.push((" ".to_owned(), Style::new()));
                col += 1;
            }
            cells.push((g.symbol.to_owned(), g.style));
            col += u32::from(g.width);
        }
        rows.push(joined(cells));
    }
    rows
}

/// Glyphs as runs of one style, the blanks at the end left out.
fn joined(mut cells: Vec<(String, Style)>) -> Runs {
    while cells.last().is_some_and(|(symbol, _)| symbol == " ") {
        cells.pop();
    }
    let mut runs = Runs::new();
    for (symbol, style) in cells {
        match runs.last_mut() {
            Some((text, last)) if *last == style => text.push_str(&symbol),
            _ => runs.push((symbol, style)),
        }
    }
    runs
}

/// The row of `rows` whose text is `text`.
fn row<'a>(rows: &'a [Runs], text: &str) -> &'a Runs {
    rows.iter()
        .find(|runs| {
            runs.iter().map(|(t, _)| t.as_str()).collect::<String>() == text
        })
        .unwrap_or_else(|| panic!("no row {text:?}"))
}

#[test]
fn fb2_elements_show_in_the_document_look() {
    let doc = read(bytes_of("elements.fb2"));
    let want = [
        // The front: the title and the authors.
        "# Every Element",
        "═══════════════",
        "",
        "Ann Example and Owl",
        "",
        "── Part One. The Gate ──",
        "",
        "# Part One. The Gate",
        "════════════════════",
        "",
        "│ Every gate opens twice.",
        "│",
        "│ — Old Saying",
        "",
        "Water is H2O and energy is mc2.",
        "",
        "An Interlude",
        "",
        "* * *",
        "",
        "The sky held one star that night.",
        "",
        "<picture 8×8>",
        "",
        "[image: A moon — no such picture in the book]",
        "",
        "See [1], the deep and the owl's page.",
        "",
        "## Into the Hill",
        "────────────────",
        "",
        "The Owl",
        "",
        "The owl that calls across the hill and through the long",
        "  night",
        "calls once.",
        "",
        "Then all is still.",
        "",
        "1900",
        "",
        "### The Deep",
        "",
        "┌──────┬──────┬─────┐",
        "│ Name │ Kind │ Age │",
        "╞══════╧══════╪═════╡",
        "│ Hollow oak  │ 300 │",
        "├──────┬──────┤     │",
        "│ Ash  │ tree │     │",
        "└──────┴──────┴─────┘",
        "",
        "────",
        "",
        "[1] The gate is older than the wall.",
    ];
    assert_eq!(rows(&doc, 60), want);

    let shown = shown(&doc, 60);
    let plain = Style::new();
    let bold = plain.add_modifier(Modifier::BOLD);
    let heading = looks().heading.add_modifier(Modifier::BOLD);
    assert_eq!(
        *row(&shown, "# Part One. The Gate"),
        runs(&[("# ", dim()), ("Part One. The Gate", heading)])
    );
    assert_eq!(
        *row(&shown, "│ — Old Saying"),
        runs(&[
            ("│ ", dim()),
            ("— Old Saying", plain.add_modifier(Modifier::ITALIC))
        ])
    );
    assert_eq!(
        *row(&shown, "An Interlude"),
        runs(&[("An Interlude", bold)])
    );
    assert_eq!(*row(&shown, "* * *"), runs(&[("* * *", dim())]));
    assert_eq!(
        *row(&shown, "The sky held one star that night."),
        runs(&[
            ("The sky held one ", plain),
            ("star", dim()),
            (" that night.", plain)
        ])
    );
    assert_eq!(
        *row(&shown, "See [1], the deep and the owl's page."),
        runs(&[
            ("See [1], the deep and ", plain),
            ("the owl's page", looks().link),
            (".", plain)
        ])
    );
    assert_eq!(
        *row(&shown, "1900"),
        runs(&[("1900", dim().add_modifier(Modifier::ITALIC))])
    );
    assert_eq!(*row(&shown, "The Owl"), runs(&[("The Owl", bold)]));
    assert_eq!(
        row(&shown, "│ Name │ Kind │ Age │")
            .iter()
            .find(|(text, _)| text == "Name")
            .map(|(_, style)| *style),
        Some(bold)
    );

    // The web link is a link; the book's own and the note's mark are text.
    let see = blocks(&doc)
        .into_iter()
        .find(|b| b.as_line().is_some_and(|l| l.text().starts_with("See ")))
        .unwrap();
    let line = see.as_line().unwrap();
    let linked: Vec<(&str, &str)> = line
        .spans()
        .iter()
        .filter_map(|span| {
            let target = line.link_target(span.extras.link?)?;
            Some((
                &line.text()
                    [span.range.start as usize..span.range.end as usize],
                target,
            ))
        })
        .collect();
    assert_eq!(linked, [("the owl's page", "https://example.com/owl")]);

    // The picture among the lines, fitted from its indent; as its line where
    // the terminal draws none.
    let picture = blocks(&doc).into_iter().find_map(|b| match &*b {
        Block::Image(image) => Some(image.kind),
        _ => None,
    });
    assert_eq!(picture, Some(ImageKind::Inline { indent: 0 }));
    let rendered = doc.rendered().expect("its pictures and tables");
    assert!(rendered.pictures_as_lines(true));
    assert!(rows(&doc, 60).contains(&"[image: A star]".to_owned()));

    // What it says of itself.
    let book = doc.book().unwrap();
    assert_eq!(
        book.facts(),
        [
            ("Format", "FB2".to_owned()),
            ("Title", "Every Element".to_owned()),
            ("Authors", "Ann Example and Owl".to_owned()),
            ("Language", "en".to_owned()),
            ("Publisher", "Nobody Press".to_owned()),
            ("Series", "Small Books, 3".to_owned()),
            ("Parts", "2".to_owned()),
        ]
    );

    // Text and its inline elements standing in a section with no paragraph
    // round them, as pandoc writes a plain block: one paragraph.
    let loose = crate::book(
        "<section><p>Before.</p>Online at <a \
         l:href=\"https://www.example.org\">\
         www.example.org</a>. If <emphasis>not</emphasis>, read \
         on.<p>After.</p></section>",
        "",
    );
    let rows = rows(&read(loose), 60);
    let at = rows
        .iter()
        .position(|r| r == "Before.")
        .expect("its first paragraph");
    assert_eq!(
        rows[at..at + 5],
        [
            "Before.",
            "",
            "Online at www.example.org. If not, read on.",
            "",
            "After."
        ]
    );
}

/// Every block of `doc`, in order.
fn blocks(doc: &dyn Document) -> Vec<Arc<Block>> {
    let mut blocks = Vec::new();
    let mut at = doc.first();
    while let Some(id) = at {
        blocks.push(doc.block(id));
        at = doc.next(id);
    }
    blocks
}

/// The text of every block of `doc`: a line's, a table row's, a picture's
/// size.
fn texts(doc: &dyn Document) -> Vec<String> {
    blocks(doc)
        .iter()
        .map(|block| match &**block {
            Block::Image(image) => format!("{:?}", image.source.size_px()),
            Block::TableRow(row) => row.text().to_owned(),
            block => block
                .as_line()
                .map_or_else(String::new, |l| l.text().to_owned()),
        })
        .collect()
}

#[test]
fn a_book_reads_the_same_from_fb2_fb2_zip_fbz_and_windows_1251() {
    let doc = opened("small.fb2");
    let book = doc.book().expect("a book");
    assert_eq!(book.unit(), Unit::Part);
    assert_eq!(doc.title().as_deref(), Some("A Small Book"));
    let facts: Vec<(&str, String)> = [
        ("Format", "FB2"),
        ("Title", "A Small Book"),
        ("Author", "Ann Example"),
        ("Language", "en"),
        ("Parts", "4"),
    ]
    .iter()
    .map(|&(k, v)| (k, v.to_owned()))
    .collect();
    assert_eq!(book.facts(), facts);

    // Each part under its rule: what leads the body (its title) and the notes
    // have none of their own.
    let rule = |u| {
        doc.block(block_id(u, RULE))
            .as_line()
            .map(|l| l.text().to_owned())
            .unwrap()
    };
    assert_eq!(
        (1..5).map(rule).collect::<Vec<_>>(),
        [
            "────",
            "── Chapter I. Into the Woods ──",
            "── Chapter II. Out Again ──",
            "────"
        ]
    );

    // The contents, each entry landing on its heading.
    let contents = doc.headings().expect("contents").list();
    let entries: Vec<(&str, u8)> =
        contents.iter().map(|h| (&*h.title, h.level)).collect();
    assert_eq!(
        entries,
        [
            ("Chapter I. Into the Woods", 1),
            ("A Section", 2),
            ("Chapter II. Out Again", 1)
        ]
    );
    for heading in contents.iter() {
        let HeadingAt::Unit(place) = heading.at else {
            panic!("a place in a part");
        };
        let at = book.text_at(place, WAIT);
        let block = doc.block(at.block);
        assert_eq!(
            block.as_line().map(|l| l.text()),
            Some(&*heading.title),
            "{place:?}"
        );
    }

    // The front: the cover its description names, whole on the first screen,
    // then the title and the author.
    let small = read(bytes_of("small.fb2"));
    let cover = small.block(small.first().unwrap());
    let Block::Image(cover) = &*cover else {
        panic!("a cover first");
    };
    assert_eq!(
        (cover.kind, cover.source.size_px()),
        (ImageKind::Cover, (40, 60))
    );
    assert_eq!(
        rows(&small, 60)[..6],
        [
            "<picture 40×60>",
            "",
            "# A Small Book",
            "══════════════",
            "",
            "Ann Example"
        ]
    );
    // A cover naming a picture the book doesn't hold is its line.
    let missing = String::from_utf8(bytes_of("small.fb2"))
        .unwrap()
        .replace(
            "<image l:href=\"#image1\" l:type=\"inlineImageType\"",
            "<image l:href=\"#none\"",
        )
        .into_bytes();
    assert_eq!(
        rows(&read(missing), 60)[0],
        "[image: Cover — no such picture in the book]"
    );

    // The same blocks from a zip, whatever its name.
    let plain = texts(&small);
    assert_eq!(texts(&read(bytes_of("small.fb2.zip"))), plain);
    assert_eq!(texts(&read(bytes_of("small.fbz"))), plain);
    // A zipped one's size is the zip's on disk, and its text, copied out of
    // the zip, is never read from the file itself.
    let file = std::fs::File::open(fixture("small.fbz")).unwrap();
    // SAFETY: nothing writes to the fixture while the tests run.
    let mapped = unsafe { MappedFile::open(file) }.unwrap();
    let zipped = UnitText::new(Arc::new(
        Fb2File::open(HeldBytes::Mapped(mapped)).expect("an FB2"),
    ));
    assert_eq!(zipped.len_bytes(), 1092);
    let facts = zipped.book().unwrap().facts();
    assert!(facts.iter().all(|(label, _)| *label != "Note"), "{facts:?}");

    // In windows-1251, as its declaration says or saying nothing, and in
    // UTF-16, the same text as in UTF-8.
    let ru = read(bytes_of("ru.fb2"));
    assert_eq!(ru.title().as_deref(), Some("Маленькая книга"));
    assert!(rows(&ru, 60).contains(&"# Глава первая. В лесу".to_owned()));
    let ru = texts(&ru);
    assert_eq!(texts(&read(bytes_of("ru1251.fb2"))), ru);
    let raw = bytes_of("ru1251.fb2");
    let named = b" encoding=\"windows-1251\"";
    let at = raw.windows(named.len()).position(|w| w == named).unwrap();
    let undeclared = [&raw[..at], &raw[at + named.len()..]].concat();
    assert_eq!(texts(&read(undeclared)), ru);
    let utf16: Vec<u8> = String::from_utf8(bytes_of("ru.fb2"))
        .unwrap()
        .replace("encoding=\"UTF-8\"", "encoding=\"UTF-16\"")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(texts(&read([&[0xFF, 0xFE][..], &utf16].concat())), ru);
}

/// Opens `bytes` within two seconds of work, then reads every part, on this
/// thread: a book's text or the reason it is none, never a panic. The work is
/// the thread's CPU time, which a busy machine doesn't stretch as it does the
/// clock's. Reading a part is few-fmt-html's parse, linear in what the part
/// holds however deep it nests, and given as long as that parser's own tests
/// give it.
fn opens_or_says_why(bytes: Vec<u8>) -> Result<Vec<String>, String> {
    let started = cpu_time();
    let opened = Fb2File::open_in(HeldBytes::Memory(bytes.into()), None);
    let took = cpu_time() - started;
    assert!(took < Duration::from_secs(2), "opened in {took:?} of work");
    let result = match opened {
        Ok(file) => {
            let file = Arc::new(file);
            for u in 0..file.count() {
                file.layer().read(&file, u, true);
            }
            Ok(texts(&UnitText::new(file)))
        }
        Err(e) => Err(e.to_string()),
    };
    let took = cpu_time() - started;
    assert!(took < Duration::from_secs(30), "read in {took:?} of work");
    if let Err(reason) = &result {
        assert!(!reason.is_empty());
    }
    result
}

/// A book of `body` (inside its main body) and `rest` (binaries and more
/// after it), after `prolog`.
fn book_after(prolog: &str, body: &str, rest: &str) -> Vec<u8> {
    format!(
        "{prolog}<FictionBook \
         xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\" \
         xmlns:l=\"http://www.w3.org/1999/xlink\"><description><title-info>\
         <book-title>Hostile</book-title></title-info></description>\
         <body>{body}</body>{rest}"
    )
    .into_bytes()
}

fn book(body: &str, rest: &str) -> Vec<u8> {
    book_after("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n", body, rest)
}

#[test]
fn any_bytes_open_as_an_fb2_or_say_why() {
    // Sections nested a hundred thousand deep: the outline counts 64 of them.
    let deep = book(
        &format!(
            "{}<p>deep</p>{}",
            "<section><title><p>s</p></title>".repeat(100_000),
            "</section>".repeat(100_000)
        ),
        "",
    );
    // What lies past the parser's depth goes in its deepest element: kept.
    let texts = opens_or_says_why(deep).expect("a book");
    assert!(texts.iter().any(|t| t.contains("deep")));
    // A binary its end never closes, at the end of the file.
    let picture = "<section><image l:href=\"#x\" alt=\"x\"/></section>";
    opens_or_says_why(book(
        picture,
        "<binary id=\"x\" content-type=\"image/png\">iVBORw0K",
    ))
    .expect("a book");
    // More binaries than a book may hold.
    let many = "<binary id=\"b\" content-type=\"image/png\">AAAA</binary>"
        .repeat(70_000);
    assert_eq!(
        opens_or_says_why(book("<section><p>x</p></section>", &many)),
        Err("this book is too large to show".to_owned())
    );
    // More sections than a book records (65,536), and so more than the parts
    // it may have (65,534 and its front): the rest read as content of its
    // last part.
    let sections: String = (0..65_540)
        .map(|i| format!("<section><p>s{i}</p></section>"))
        .collect();
    let file =
        Fb2File::open_in(HeldBytes::Memory(book(&sections, "").into()), None);
    let file = Arc::new(file.expect("a book"));
    let last = file.count() - 1;
    assert_eq!(last, 65_534);
    file.layer().read(&file, last, true);
    let doc = UnitText::new(Arc::clone(&file));
    let mut at = Some(block_id(last, SAID));
    let mut said = Vec::new();
    while let Some(id) = at.filter(|&id| split(id).0 == last) {
        said.extend(doc.block(id).as_line().map(|l| l.text().to_owned()));
        at = doc.next(id);
    }
    said.retain(|s| !s.is_empty());
    let rest: Vec<String> =
        (65_533..65_540).map(|i| format!("s{i}")).collect();
    assert_eq!(said, rest);
    drop((doc, file, sections));
    // Entities declared to expand a billion times: none is expanded.
    let mut laughs =
        String::from("<?xml version=\"1.0\"?><!DOCTYPE FictionBook [");
    laughs.push_str("<!ENTITY a \"lol\">");
    for (name, of) in "bcdefghij".chars().zip("abcdefghi".chars()) {
        laughs.push_str(&format!(
            "<!ENTITY {name} \"{}\">",
            format!("&{of};").repeat(10)
        ));
    }
    laughs.push_str("]>");
    let bomb = book_after(&laughs, "<section><p>&j;</p></section>", "");
    let texts = opens_or_says_why(bomb).expect("a book");
    assert!(texts.iter().all(|t| !t.contains("lollol")));
    // A picture whose base64 is garbage, and one naming no binary: each its
    // line.
    let pictures = "<section><image l:href=\"#bad\" alt=\"bad\"/><image \
                    l:href=\"#gone\" \
                    alt=\"gone\"/></section>";
    let texts = opens_or_says_why(book(
        pictures,
        "<binary id=\"bad\" content-type=\"image/png\">!!!!not \
         base64!!!!</binary>",
    ))
    .expect("a book");
    assert!(
        texts.contains(&"[image: bad — the picture is damaged]".to_owned())
    );
    assert!(
        texts.contains(
            &"[image: gone — no such picture in the book]".to_owned()
        )
    );
    // What is no FictionBook.
    assert_eq!(
        opens_or_says_why(b"<html><body>hi</body></html>".to_vec()),
        Err("the file is damaged".to_owned())
    );

    // The fixtures cut short, their bytes changed, pieces of one put in the
    // other.
    let mut runner = TestRunner::new(ProptestConfig {
        source_file: Some(file!()),
        ..ProptestConfig::with_cases(64)
    });
    let books = (prop::bool::ANY, prop::collection::vec(change(), 1..4));
    runner
        .run(&books, |(first, changes)| {
            let (one, other) = if first {
                (bytes_of("small.fb2"), bytes_of("elements.fb2"))
            } else {
                (bytes_of("elements.fb2"), bytes_of("small.fb2"))
            };
            let _ = opens_or_says_why(changed(one, &other, changes));
            Ok(())
        })
        .unwrap();
}

/// How a book's bytes are changed: cut short, a byte changed, or a piece of
/// another book put in.
#[derive(Clone, Debug)]
enum Change {
    Cut(prop::sample::Index),
    Flip(prop::sample::Index, u8),
    Splice(
        prop::sample::Index,
        prop::sample::Index,
        prop::sample::Index,
    ),
}

fn change() -> impl Strategy<Value = Change> {
    prop_oneof![
        any::<prop::sample::Index>().prop_map(Change::Cut),
        (any::<prop::sample::Index>(), any::<u8>())
            .prop_map(|(at, b)| Change::Flip(at, b)),
        (
            any::<prop::sample::Index>(),
            any::<prop::sample::Index>(),
            any::<prop::sample::Index>()
        )
            .prop_map(|(at, from, len)| Change::Splice(at, from, len)),
    ]
}

/// `bytes` with `changes` made, pieces put in taken from `other`.
fn changed(
    mut bytes: Vec<u8>,
    other: &[u8],
    changes: Vec<Change>,
) -> Vec<u8> {
    for change in changes {
        match change {
            Change::Cut(at) => bytes.truncate(at.index(bytes.len() + 1)),
            Change::Flip(at, b) if !bytes.is_empty() => {
                let at = at.index(bytes.len());
                bytes[at] = b;
            }
            Change::Flip(..) => {}
            Change::Splice(at, from, len) => {
                let from = from.index(other.len());
                let len = len.index(other.len() - from + 1);
                let at = at.index(bytes.len() + 1);
                bytes.splice(at..at, other[from..from + len].iter().copied());
            }
        }
    }
    bytes
}
