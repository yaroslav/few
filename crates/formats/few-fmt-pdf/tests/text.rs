//! A page's text, read from what it draws: words from the gaps between
//! glyphs, lines from their baselines, columns from the gutters between them.
//! And reading kept within its bounds of glyphs and time, and given up at
//! once by a reader dropped.
//!
//! Fixture `tests/fixtures/fonts.pdf` is `fonts.html` printed by headless
//! Chrome 155 (Skia/PDF), with a profile of its own and no header or footer,
//! `KaTeX_Main-Regular.ttf` and `KaTeX_Main-Bold.ttf` beside it: `"Google
//! Chrome" --headless --no-first-run --user-data-dir=DIR
//! --allow-file-access-from-files --no-pdf-header-footer
//! --print-to-pdf=fonts.pdf file://…/fonts.html`. Its fonts are under the SIL
//! Open Font License 1.1: KaTeX Main (the KaTeX project's fonts), embedded as
//! a CID font (CIDFontType2, Identity-H) with a ToUnicode map, and STIX Two
//! Text, embedded as a Type 3 font with one, its ligatures mapped to U+FB01
//! and U+FB02.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use few_fmt_pdf::test_support::{PdfBuilder, raw_pdf, stream_object};
use few_fmt_pdf::{BlockKind, PageText, PdfFile, TextBlock};

use common::{fanned, fixture, mapped, opened, read_deep, type3_heavy};

const LETTER: (f32, f32) = (612.0, 792.0);

/// Page `n` of `file`, read now and kept.
fn read(file: &Arc<PdfFile>, n: u32) -> Arc<PageText> {
    file.text().read(file, n, true)
}

/// The page's blocks but the blank lines and the rules under headings: what
/// it says.
fn said(page: &PageText) -> impl Iterator<Item = &TextBlock> {
    page.blocks().iter().filter(|block| {
        !matches!(block.kind(), BlockKind::Blank | BlockKind::Rule)
    })
}

/// Each paragraph's text.
fn paragraphs(page: &PageText) -> Vec<&str> {
    said(page).map(TextBlock::text).collect()
}

/// Each line's text, paragraph after paragraph.
fn lines(page: &PageText) -> Vec<String> {
    let mut all = Vec::new();
    for paragraph in said(page) {
        let text = paragraph.text();
        let starts: Vec<usize> = paragraph
            .lines()
            .iter()
            .map(|line| line.start as usize)
            .chain([text.len()])
            .collect();
        for pair in starts.windows(2) {
            all.push(text[pair[0]..pair[1]].trim_end_matches(' ').to_owned());
        }
    }
    all
}

/// The one page of `builder`, read.
fn one_page(builder: PdfBuilder) -> Arc<PageText> {
    read(&opened(builder.build()), 0)
}

#[test]
fn lines_come_from_baselines_and_words_from_gaps() {
    // Helvetica at 10 pt: "Hel" is 15 pt wide, so "lo" drawn at 87 goes on
    // the word; "lo" ends at 94.78 and "world" starts 5 pt on, a word apart.
    // Drawn in no order: the last line first, a line's words from its end.
    let page = one_page(
        PdfBuilder::new()
            .page(LETTER.0, LETTER.1)
            .text(72.0, 658.0, 10.0, "fourth")
            .text(72.0, 672.0, 10.0, "third")
            .text(100.0, 700.0, 10.0, "world")
            .text(72.0, 686.0, 10.0, "second line")
            .text(87.0, 700.0, 10.0, "lo")
            .text(72.0, 700.0, 10.0, "Hel")
            // A little off the line's baseline: still on it.
            .text(110.0, 659.0, 10.0, "line"),
    );

    assert_eq!(
        lines(&page),
        ["Hello world", "second line", "third", "fourth line"]
    );
    assert_eq!(
        paragraphs(&page),
        ["Hello world second line third fourth line"]
    );
}

/// How wide `text` (lower-case letters and spaces) is in Helvetica at `size`
/// points, from its font metrics.
fn helvetica_width(text: &str, size: f32) -> f32 {
    let units: u32 = text
        .chars()
        .map(|c| match c {
            'f' | 't' | ' ' => 278,
            'i' | 'j' | 'l' => 222,
            'm' => 833,
            'r' => 333,
            'w' => 722,
            'c' | 'k' | 's' | 'v' | 'x' | 'y' | 'z' => 500,
            _ => 556,
        })
        .sum();
    units as f32 * size / 1000.0
}

#[test]
fn two_columns_read_column_by_column() {
    // Drawn a column at a time, as LaTeX draws them: 20 pt apart, and 10 pt
    // apart, as it sets two columns of text 10 pt large.
    let rows = [
        (
            "the left column says one thing",
            "the right column answers it",
        ),
        (
            "and goes on with another thing",
            "and the right one goes on too",
        ),
        (
            "then says a third thing as well",
            "then the right says a third",
        ),
        ("before it ends at its foot", "before it ends at the foot"),
    ];
    let widest = rows
        .iter()
        .map(|(left, _)| helvetica_width(left, 10.0))
        .fold(0.0, f32::max);
    for gutter in [20.0, 10.0] {
        let mut builder = PdfBuilder::new().page(LETTER.0, LETTER.1);
        for (row, (left, _)) in rows.iter().enumerate() {
            builder =
                builder.text(72.0, 700.0 - 12.0 * row as f32, 10.0, left);
        }
        for (row, (_, right)) in rows.iter().enumerate() {
            let y = 700.0 - 12.0 * row as f32;
            builder = builder.text(72.0 + widest + gutter, y, 10.0, right);
        }
        let page = one_page(builder);
        let column = |side: fn(
            &(&'static str, &'static str),
        ) -> &'static str|
         -> String {
            rows.iter().map(side).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(
            paragraphs(&page),
            [column(|row| row.0), column(|row| row.1)],
            "{gutter} pt apart"
        );
    }
}

#[test]
fn fonts_pdf_reads_as_written() {
    let file = PdfFile::open(mapped(&fixture("fonts.pdf"))).unwrap();
    let page = read(&file, 0);

    assert_eq!(
        paragraphs(&page),
        [
            "Fonts and figures",
            "The first flight of fifty fireflies filled the field with \
             light.",
            "Official figures show the flow of traffic in the fjord \
             fluctuates.",
            "Καλημέρα κόσμε, γεια σου.",
            "A final line in the second column.",
        ]
    );
}

#[test]
fn a_page_keeps_its_first_million_glyphs_and_leaves_out_the_rest() {
    // 1,100 lines of 1,000 glyphs, half a point large: 1,100,000 glyphs. The
    // first 2^20 drawn are the 1,048 lines of `a`, then 576 `b`s; the rest
    // are `c`s and lines of `z`.
    let mut content = String::from("BT /F1 0.5 Tf 20 780 Td\n");
    for line in 0..1100 {
        let text = match line {
            ..1048 => "a".repeat(1000),
            1048 => format!("{}{}", "b".repeat(576), "c".repeat(424)),
            _ => "z".repeat(1000),
        };
        content.push_str(&format!("0 -0.7 Td ({text}) Tj\n"));
    }
    content.push_str("ET");
    let page = one_page(
        PdfBuilder::new().page(LETTER.0, LETTER.1).content(&content),
    );

    let mut counts = [0usize; 26];
    for paragraph in page.blocks() {
        for c in paragraph.text().chars().filter(char::is_ascii_lowercase) {
            counts[usize::from(c as u8 - b'a')] += 1;
        }
    }
    assert_eq!(counts[0], 1_048_000);
    assert_eq!(counts[1], 576);
    assert_eq!(counts[2..], [0; 24]);
}

#[test]
fn forms_drawn_again_and_again_are_read_or_refused_at_once() {
    // A word drawn 1,024 times in one place: read.
    let page = read_deep(&opened(fanned(11, 2)), 0);
    assert_eq!(page.failed(), None);
    assert!(paragraphs(&page)[0].starts_with("word"), "{page:?}");

    // Drawn 16 million times by a file of a few kilobytes: refused before it
    // is read, which would take minutes.
    let started = Instant::now();
    let page = read_deep(&opened(fanned(25, 2)), 0);
    assert_eq!(page.failed(), Some("its text would take too long to read"));
    assert!(page.blocks().is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_type_3_glyph_shown_again_and_again_is_followed_to_its_end_once() {
    // A glyph of 20,000 strokes shown 2,000 times: where it ends is found
    // once, not for each of 40 million strokes.
    let started = Instant::now();
    let page = read_deep(&opened(type3_heavy(20_000, 2_000)), 0);
    assert_eq!(page.failed(), None);
    let shown: usize = page
        .blocks()
        .iter()
        .map(|p| {
            p.text()
                .chars()
                .filter(|&c| c == char::REPLACEMENT_CHARACTER)
                .count()
        })
        .sum();
    assert_eq!(shown, 2_000);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_page_read_past_its_time_says_so_and_the_next_is_read() {
    let mut builder = PdfBuilder::new();
    for word in ["first", "second"] {
        builder = builder
            .page(LETTER.0, LETTER.1)
            .text(72.0, 700.0, 10.0, word);
    }
    let file = opened(builder.build());
    let slow = opened(fanned(17, 2));
    slow.reading_text_within(Duration::from_millis(1));

    let started = Instant::now();
    assert_eq!(
        read_deep(&slow, 0).failed(),
        Some("its text took too long to read")
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // Kept as it is: asked for again, it says the same at once.
    assert_eq!(
        slow.text()
            .cached(0)
            .and_then(|p| p.failed().map(str::to_owned))
            .as_deref(),
        Some("its text took too long to read")
    );
    assert_eq!(paragraphs(&read_deep(&file, 1)), ["second"]);
}

#[test]
fn dropping_a_reader_part_way_through_a_slow_page_returns_quickly() {
    use few_doc::Document;
    use few_fmt_pdf::PdfDocument;

    // A page slow to interpret: hayro decodes its one form hundreds of times,
    // with a device call or two between decodes.
    let file = opened(common::fanned_heavy(5, 4, 8));
    // However busy the machine, the page is never given up for time.
    file.reading_text_within(Duration::from_secs(3600));
    let doc = PdfDocument::new(Arc::clone(&file));
    // The census reads page 0 for a glyph: told once it has measured the page
    // and starts interpreting it, it is dropped part way through.
    let (interpreting, told) = mpsc::channel();
    file.when_reading_text(move |page| {
        let _ = interpreting.send(page);
    });
    let background = doc
        .start_background(Arc::new(|_| {}))
        .expect("a census starts");
    assert_eq!(told.recv_timeout(Duration::from_secs(60)), Ok(0));
    std::thread::sleep(Duration::from_millis(100));
    drop(background);
    // It gives the page up at its first device call after the drop. Counted,
    // not timed: a busy machine stretches the time a form takes to decode,
    // never how many calls go by before the reader looks.
    assert!(
        file.unwanted_text_calls() <= 1,
        "the reader went on for {} device calls once dropped",
        file.unwanted_text_calls()
    );
    assert!(file.text().cached(0).is_none(), "the page was read anyway");

    // A page slow to measure: page 1, read for page 0's neighbours, its
    // content tens of mebibytes of spaces packed small. Page 0 draws nothing,
    // so the census, held there while it is dropped, next looks at its flag
    // as it measures page 1, and gives that up within about a megabyte of
    // what it decodes.
    let file = opened(raw_pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 \
          R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 \
          R >>".to_vec(),
        stream_object("", b""),
        stream_object("/Filter /FlateDecode", &common::bomb(32 << 20, b' ')),
    ]));
    file.reading_text_within(Duration::from_secs(3600));
    let doc = PdfDocument::new(Arc::clone(&file));
    let dropping = Arc::new(AtomicBool::new(false));
    let (held, told) = mpsc::channel();
    let seen = Arc::clone(&dropping);
    file.when_reading_text(move |page| {
        let _ = held.send(page);
        // Held until the census is being dropped, and a moment more for the
        // drop to set its flag.
        while !seen.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(100));
    });
    let background = doc
        .start_background(Arc::new(|_| {}))
        .expect("a census starts");
    assert_eq!(told.recv_timeout(Duration::from_secs(60)), Ok(0));
    dropping.store(true, Ordering::SeqCst);
    drop(background);
    assert!(
        file.unwanted_measured_bytes() <= 2 << 20,
        "the reader measured {} bytes once dropped",
        file.unwanted_measured_bytes()
    );
    assert!(file.text().cached(0).is_none(), "the page was read anyway");
}
