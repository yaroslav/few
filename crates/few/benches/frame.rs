//! What one frame costs in the pager, over a 10 MB in-memory document in a
//! 200x60 terminal: composing alone, and a one-line scroll through the whole
//! pipeline (key, compose, terminal output). And composing a screen with two
//! web addresses on every line. And the first frame of the costliest file to
//! highlight: long lines of quoted JSON in YAML, and of a 10 MB file in
//! windows-1251, its encoding told from its start. And a one-line scroll
//! through lines far wider than the screen, cut at its width, near their
//! start and far to the right, with and without a search's matches drawn. And
//! a one-row scroll through a table far wider than the screen, and through
//! the same bytes shown as text, with and without a search's matches drawn,
//! and through a table with web addresses in its cells. And a one-row scroll
//! through the pages of a PDF drawn for kitty. And composing a screen of list
//! items in quotes, each with its lead. And a one-row scroll through a
//! README-shaped page's preview, from its first framed table.

use std::hint::black_box;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use criterion::{
    BatchSize, Criterion, SamplingMode, criterion_group, criterion_main,
};
use encoding_rs::WINDOWS_1251;
use few_doc::look::{DocLooks, Marker, Nesting, Part, render};
use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Document, Flow, LineNumber,
    Match, Progress, Query, Refresh, StyledLine,
};
use few_fmt_csv::{CsvDocument, CsvSettings, NameHint};
use few_fmt_html::{HtmlDocument, HtmlSettings};
use few_fmt_pdf::test_support::PdfBuilder;
use few_fmt_pdf::{PdfDocument, PdfFile};
use few_fmt_syntax::{
    MAX_HIGHLIGHT_LINE, SyntaxAssets, SyntaxStyler, global,
};
use few_fmt_text::{PlainStyler, open_text};
use few_format::{EncodingSetting, TextEncoding};
use few_graphics::Protocol;
use few_opts::Options;
use few_stream::{HeldBytes, MemStore, StreamDocument};
use few_term::{Frame, Input, KeyCode, KeyEvent, OutputStage};
use ratatui_core::style::{Modifier, Style};

use few::app::{App, AppEvent, Command, FileView, Graphics, SearchJob};

const W: u16 = 200;
const H: u16 = 60;
const SIZE: usize = 10 * 1000 * 1000;

/// Numbered lines of 60-120 characters, about `SIZE` bytes in all.
fn text() -> Vec<u8> {
    const WORDS: [&str; 7] =
        ["lorem", "ipsum", "dolor", "sit", "amet", "tempor", "magna"];
    let mut out = Vec::with_capacity(SIZE + 200);
    let mut n = 0usize;
    while out.len() < SIZE {
        let target = 60 + (n * 7919) % 61;
        let start = out.len();
        out.extend_from_slice(format!("{n:>8} ").as_bytes());
        let mut i = n;
        while out.len() - start < target {
            out.extend_from_slice(WORDS[i % WORDS.len()].as_bytes());
            out.push(b' ');
            i += 1;
        }
        out.truncate(start + target);
        out.push(b'\n');
        n += 1;
    }
    out
}

/// Numbered lines with two web addresses each, 2000 of them.
fn linked_text() -> Vec<u8> {
    (0..2000)
        .map(|n| {
            format!(
                "{n:>8} see https://example.com/docs/{n}/index.html \
                 and www.example.org/{n} lorem ipsum dolor sit amet\n"
            )
        })
        .collect::<String>()
        .into_bytes()
}

fn app() -> App {
    app_over(text())
}

fn app_over(bytes: Vec<u8>) -> App {
    let doc: Arc<dyn Document> = Arc::new(StreamDocument::new(
        Arc::new(MemStore::new(bytes)),
        PlainStyler,
    ));
    let file = FileView::new("big.txt".to_owned(), doc);
    let opts = Options {
        animation: false,
        ..Options::default()
    };
    App::new(vec![file], opts, (W, H))
}

fn press(app: &mut App, c: char) {
    app.handle(
        AppEvent::Input(Input::Key(KeyEvent::char(c))),
        &mut Vec::new(),
    );
}

fn frame(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");

    let mut a = app();
    let mut f = Frame::new(W, H);
    a.compose(&mut f);
    group.bench_function("compose_200x60", |b| {
        b.iter(|| black_box(a.compose(black_box(&mut f))));
    });

    // Each frame's links start afresh, as the runtime starts them.
    let mut a = app_over(linked_text());
    let mut f = Frame::new(W, H);
    a.compose(&mut f);
    group.bench_function("compose_200x60_links", |b| {
        b.iter(|| {
            f.links.clear();
            black_box(a.compose(black_box(&mut f)))
        });
    });

    // Alternates one line down and one line up, so the view stays near the
    // top; both directions scroll by the same one row.
    let mut a = app();
    let mut f = Frame::new(W, H);
    let mut stage = OutputStage::new();
    let mut out = Vec::with_capacity(1 << 16);
    let shift = a.compose(&mut f);
    stage.render(&f, shift, &mut out);
    let mut down = true;
    group.bench_function("scroll_line_compose_render_200x60", |b| {
        b.iter(|| {
            press(&mut a, if down { 'j' } else { 'k' });
            down = !down;
            let shift = a.compose(&mut f);
            out.clear();
            stage.render(black_box(&f), shift, &mut out);
            black_box(out.len())
        });
    });
    group.finish();
}

/// A YAML line of quoted JSON as long as is still highlighted: the costliest
/// kind of line to style (about a tenth of a second each).
fn yaml_quoted_json_line() -> String {
    let record = concat!(
        r#"{"name":"web","ports":[80,443],"#,
        r#""env":{"MODE":"prod","DEBUG":"0"}},"#,
    );
    let mut line = String::from("services: '[");
    while line.len() + record.len() + 2 <= MAX_HIGHLIGHT_LINE {
        line.push_str(record);
    }
    line.push_str("]'\n");
    line
}

/// A fresh app over 200 such lines, cut at the window's width (`-S`), so a
/// screen shows 39 of them, at 120x40. Its first frame draws what it can
/// style in the time a frame has, the rest plain.
fn yaml_app() -> App {
    let assets = global().get_or_init(SyntaxAssets::load);
    let styler = SyntaxStyler::new(
        assets,
        assets.language("YAML").unwrap(),
        assets.syntax_theme("ansi").unwrap(),
    );
    let bytes = yaml_quoted_json_line().repeat(200).into_bytes();
    let doc: Arc<dyn Document> =
        Arc::new(StreamDocument::new(Arc::new(MemStore::new(bytes)), styler));
    let opts = Options {
        animation: false,
        chop: true,
        ..Options::default()
    };
    App::new(
        vec![FileView::new("data.yaml".to_owned(), doc)],
        opts,
        (120, 40),
    )
}

fn first_frame(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");
    group
        .sampling_mode(SamplingMode::Flat)
        .sample_size(10)
        .warm_up_time(Duration::from_millis(1))
        .measurement_time(Duration::from_secs(1));
    group.bench_function("first_frame_yaml_quoted_json_chop_120x40", |b| {
        b.iter_batched(
            yaml_app,
            |mut a| {
                // As the pager draws its first frame.
                a.start_frame();
                let mut f = Frame::new(120, 40);
                black_box(a.compose(&mut f));
                a
            },
            BatchSize::PerIteration,
        );
    });
    // From the bytes: the encoding told from their start, the document opened
    // in it, and the first frame drawn.
    let bytes = cyrillic_text();
    group.bench_function("first_frame_windows_1251_120x40", |b| {
        b.iter_batched(
            || Arc::new(MemStore::new(bytes.clone())),
            |store| {
                let head = &bytes[..few_format::PROBE_LEN];
                let told =
                    TextEncoding::tell(EncodingSetting::Auto, head, false);
                let doc = open_text(store, PlainStyler, told);
                let file = FileView::new("big-cp1251.txt".to_owned(), doc);
                let opts = Options {
                    animation: false,
                    ..Options::default()
                };
                let mut a = App::new(vec![file], opts, (120, 40));
                a.start_frame();
                let mut f = Frame::new(120, 40);
                black_box(a.compose(&mut f));
                a
            },
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

/// Numbered lines of Russian words, 60-120 characters each, about `SIZE`
/// bytes in all, in windows-1251.
fn cyrillic_text() -> Vec<u8> {
    const WORDS: [&str; 7] = [
        "паром",
        "река",
        "берег",
        "туман",
        "лодочник",
        "вечер",
        "огни",
    ];
    let mut text = String::with_capacity(SIZE + 400);
    let mut n = 0usize;
    // Its letters take two bytes each in UTF-8, one in windows-1251.
    while text.len() < 2 * SIZE {
        let target = 60 + (n * 7919) % 61;
        let mut line = format!("{n:>8} ");
        let mut i = n;
        while line.chars().count() < target {
            line.push_str(WORDS[i % WORDS.len()]);
            line.push(' ');
            i += 1;
        }
        text.extend(line.chars().take(target));
        text.push('\n');
        n += 1;
    }
    WINDOWS_1251.encode(&text).0.into_owned()
}

/// 60 lines of minified JSON, 120 000 characters each: every line is two
/// blocks, cut where its first 64 KiB end.
fn long_lines() -> Vec<u8> {
    const LINE: usize = 120_000;
    let mut out = Vec::with_capacity(60 * (LINE + 1));
    for line in 0..60 {
        let start = out.len();
        let mut n = line * 10_000;
        out.push(b'[');
        while out.len() - start < LINE - 1 {
            out.extend_from_slice(
                format!(r#"{{"id":{n},"name":"item {n}","on":true}},"#)
                    .as_bytes(),
            );
            n += 1;
        }
        out.truncate(start + LINE - 1);
        out.extend_from_slice(b"]\n");
    }
    out
}

/// An app over [`long_lines`] at 120x40, cut at the window's width (`-S`),
/// scrolled `offset` columns to the right, its matches of `name` drawn when
/// `highlight`.
fn long_lines_app(offset: u32, highlight: bool) -> App {
    let doc: Arc<dyn Document> = Arc::new(StreamDocument::new(
        Arc::new(MemStore::new(long_lines())),
        PlainStyler,
    ));
    let opts = Options {
        animation: false,
        chop: true,
        ..Options::default()
    };
    let mut a = App::new(
        vec![FileView::new("data.json".to_owned(), doc)],
        opts,
        (120, 40),
    );
    let mut key = |key: KeyEvent| {
        a.handle(AppEvent::Input(Input::Key(key)), &mut Vec::new());
    };
    if offset > 0 {
        for digit in offset.to_string().chars() {
            key(KeyEvent::char(digit));
        }
        key(KeyEvent::plain(KeyCode::Right));
    }
    if highlight {
        for c in "/name".chars() {
            key(KeyEvent::char(c));
        }
        key(KeyEvent::plain(KeyCode::Enter));
    }
    a
}

fn chop_scroll(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");
    for (offset, highlight, id) in [
        (0, false, "chop_scroll_120x40_long_lines_offset_0"),
        (0, true, "chop_scroll_120x40_long_lines_offset_0_highlight"),
        (60_000, false, "chop_scroll_120x40_long_lines_offset_60000"),
        (
            60_000,
            true,
            "chop_scroll_120x40_long_lines_offset_60000_highlight",
        ),
    ] {
        // One line down and one up in turn, as `scroll_line_*` does.
        let mut a = long_lines_app(offset, highlight);
        let mut f = Frame::new(120, 40);
        a.compose(&mut f);
        let mut down = true;
        group.bench_function(id, |b| {
            b.iter(|| {
                press(&mut a, if down { 'j' } else { 'k' });
                down = !down;
                black_box(a.compose(black_box(&mut f)))
            });
        });
    }
    group.finish();
}

/// A table of 120 columns under a header and 10 000 records: whole numbers,
/// words and decimals in turn, about 6 MB.
fn table_text() -> Vec<u8> {
    let mut out = String::new();
    let header: Vec<String> = (0..120).map(|c| format!("col{c}")).collect();
    out.push_str(&header.join(","));
    out.push('\n');
    for r in 0..10_000usize {
        for c in 0..120usize {
            if c > 0 {
                out.push(',');
            }
            match c % 3 {
                0 => out.push_str(&(r * (c + 1) % 100_000).to_string()),
                1 => out.push_str(&format!("w{}", (r + c) % 997)),
                _ => out.push_str(&format!("{}.{:02}", r % 500, c)),
            }
        }
        out.push('\n');
    }
    out.into_bytes()
}

/// `doc` with its records (or lines) all counted, as the walk counts them in
/// the background while one reads.
fn counted(doc: Arc<dyn Document>) -> Arc<dyn Document> {
    let len = doc.len_bytes();
    let (tx, rx) = mpsc::channel();
    let walk = doc.start_background(Arc::new(move |progress| {
        let _ = tx.send(progress);
    }));
    while let Ok(progress) = rx.recv() {
        if matches!(progress, Progress::Indexed { upto, .. } if upto >= len) {
            break;
        }
    }
    drop(walk);
    doc
}

/// A table of 12 columns under a header and 10 000 records: whole numbers,
/// web addresses and decimals in turn, about 1.5 MB.
fn linked_table_text() -> Vec<u8> {
    let mut out = String::new();
    let header: Vec<String> = (0..12).map(|c| format!("col{c}")).collect();
    out.push_str(&header.join(","));
    out.push('\n');
    for r in 0..10_000usize {
        for c in 0..12usize {
            if c > 0 {
                out.push(',');
            }
            match c % 3 {
                0 => out.push_str(&(r * (c + 1) % 100_000).to_string()),
                1 => out.push_str(&format!("https://example.com/{r}/{c}")),
                _ => out.push_str(&format!("{}.{:02}", r % 500, c)),
            }
        }
        out.push('\n');
    }
    out.into_bytes()
}

/// An app over [`table_text`] at 120x40, its records all counted first.
fn table_app() -> App {
    table_app_over(table_text())
}

/// An app over the table `bytes` at 120x40, its records all counted first.
fn table_app_over(bytes: Vec<u8>) -> App {
    let doc: Arc<dyn Document> = Arc::new(
        CsvDocument::open(
            Arc::new(MemStore::new(bytes)),
            Path::new("table.csv"),
            NameHint::Csv,
            CsvSettings::default(),
        )
        .unwrap(),
    );
    let opts = Options {
        animation: false,
        ..Options::default()
    };
    App::new(
        vec![FileView::new("table.csv".to_owned(), counted(doc))],
        opts,
        (120, 40),
    )
}

/// The bytes of [`table_text`] shown as plain text at 120x40, a record to a
/// screen row as in the table (`-S`), its lines all counted first.
fn csv_as_text_app() -> App {
    let doc: Arc<dyn Document> = Arc::new(StreamDocument::new(
        Arc::new(MemStore::new(table_text())),
        PlainStyler,
    ));
    let opts = Options {
        animation: false,
        chop: true,
        ..Options::default()
    };
    App::new(
        vec![FileView::new("table.txt".to_owned(), counted(doc))],
        opts,
        (120, 40),
    )
}

/// Searches `a` for `pattern`, as a worker would: its first match is found
/// and told to the app, and its matches are drawn from then on.
fn find(a: &mut App, pattern: &str) {
    for c in format!("/{pattern}").chars() {
        press(a, c);
    }
    let mut asked = Vec::new();
    a.handle(
        AppEvent::Input(Input::Key(KeyEvent::plain(KeyCode::Enter))),
        &mut asked,
    );
    for command in asked {
        let Command::Search {
            generation,
            file,
            job:
                SearchJob::Find {
                    query, from, dir, ..
                },
        } = command
        else {
            continue;
        };
        let doc = Arc::clone(a.files()[file].doc());
        let cancel = Cancel::new(a.search_generation());
        let mut hit = None;
        doc.search(&query, from, dir, &cancel, &mut |m| {
            hit = Some(m);
            Flow::Stop
        });
        let mut found = hit
            .map(|m| AppEvent::SearchHit { generation, m })
            .into_iter()
            .collect::<Vec<_>>();
        found.push(AppEvent::SearchDone {
            generation,
            total: u64::from(hit.is_some()),
            wrapped: None,
        });
        for event in found {
            a.handle(event, &mut Vec::new());
        }
    }
}

/// Panics unless `f` shows `text` somewhere, every time in reversed cells,
/// as a search's matches are drawn.
fn assert_lit(f: &Frame, text: &str) {
    let area = f.buf.area;
    let mut shown = 0;
    for y in area.top()..area.bottom() {
        let cells: Vec<_> = (area.left()..area.right())
            .map(|x| &f.buf[(x, y)])
            .collect();
        let row: String = cells.iter().map(|c| c.symbol()).collect();
        for (at, _) in row.match_indices(text) {
            let x = row[..at].chars().count();
            let lit = cells[x..x + text.chars().count()]
                .iter()
                .all(|c| c.modifier.contains(Modifier::REVERSED));
            assert!(
                lit,
                "{text:?} on row {y} is drawn without its highlight"
            );
            shown += 1;
        }
    }
    assert!(shown > 0, "{text:?} is nowhere on the screen");
}

/// Found on the first screen of [`table_text`] in a cell of every third
/// record up to the 17th, and nowhere below them on it.
const SOUGHT: &str = "w17";

fn table_scroll(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");
    // One row down and one up in turn, as `scroll_line_*` does; the same
    // bytes in a table and as text, with a search's matches drawn and
    // without.
    for (app, highlight, id) in [
        (table_app as fn() -> App, false, "table_scroll_120x40"),
        (table_app, true, "table_scroll_120x40_highlight"),
        (csv_as_text_app, false, "csv_as_text_scroll_120x40"),
        (csv_as_text_app, true, "csv_as_text_scroll_120x40_highlight"),
    ] {
        let mut a = app();
        if highlight {
            find(&mut a, SOUGHT);
        }
        let mut f = Frame::new(120, 40);
        a.compose(&mut f);
        if highlight {
            assert_lit(&f, SOUGHT);
        }
        let mut down = true;
        group.bench_function(id, |b| {
            b.iter(|| {
                press(&mut a, if down { 'j' } else { 'k' });
                down = !down;
                black_box(a.compose(black_box(&mut f)))
            });
        });
    }
    // A web address in every third column: the links of the cells shown are
    // drawn each frame, which starts its links afresh as the runtime does.
    let mut a = table_app_over(linked_table_text());
    let mut f = Frame::new(120, 40);
    a.compose(&mut f);
    assert!(f.links.added() > 0, "the addresses are links");
    let mut down = true;
    group.bench_function("table_scroll_120x40_links", |b| {
        b.iter(|| {
            f.links.clear();
            press(&mut a, if down { 'j' } else { 'k' });
            down = !down;
            black_box(a.compose(black_box(&mut f)))
        });
    });
    group.finish();
}

/// A PDF of 50 Letter pages of text, each drawn for kitty in a 120x40
/// terminal of 10x20 px cells, every page near the top ready.
fn pages_app() -> App {
    let mut pdf = PdfBuilder::new();
    for page in 0..50 {
        pdf = pdf.page(612.0, 792.0);
        for line in 0..40 {
            let y = 740.0 - 16.0 * line as f32;
            pdf = pdf.text(
                72.0,
                y,
                11.0,
                &format!(
                    "Page {page}, line {line}: lorem ipsum dolor sit amet"
                ),
            );
        }
    }
    let file = PdfFile::open(HeldBytes::Memory(pdf.build().into())).unwrap();
    let doc: Arc<dyn Document> = Arc::new(PdfDocument::new(file));
    let opts = Options {
        animation: false,
        ..Options::default()
    };
    let mut a = App::new(
        vec![FileView::new("doc.pdf".to_owned(), doc)],
        opts,
        (120, 40),
    );
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(Graphics::Known(Some(Protocol::Kitty)));
    // Every page the top of the document plans is drawn.
    let mut f = Frame::new(120, 40);
    loop {
        a.compose(&mut f);
        let Some(job) = a.take_decode() else {
            break;
        };
        a.handle(job.run(), &mut Vec::new());
    }
    a
}

/// Blocks given as they are, ordinal ids, each a line of its own.
struct Blocks(Vec<Arc<Block>>);

impl Document for Blocks {
    fn first(&self) -> Option<BlockId> {
        (!self.0.is_empty()).then_some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        self.0.len().checked_sub(1).map(|n| BlockId(n as u64))
    }
    fn next(&self, id: BlockId) -> Option<BlockId> {
        (id.0 + 1 < self.0.len() as u64).then_some(BlockId(id.0 + 1))
    }
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        id.0.checked_sub(1).map(BlockId)
    }
    fn block(&self, id: BlockId) -> Arc<Block> {
        Arc::clone(&self.0[id.0 as usize])
    }
    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let last = self.0.len().checked_sub(1)?;
        Some(BlockId((f * last as f64) as u64))
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.0.len() as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        LineNumber::Known(id.0 + 1)
    }
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        (1..=self.0.len() as u64)
            .contains(&line)
            .then(|| BlockId(line - 1))
    }
    fn total_lines(&self) -> Option<u64> {
        Some(self.0.len() as u64)
    }
    fn len_bytes(&self) -> u64 {
        self.0.len() as u64 * 100
    }
    fn is_complete(&self) -> bool {
        true
    }
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn search(
        &self,
        _: &Query,
        _: Anchor,
        _: Direction,
        _: &Cancel,
        _: &mut dyn FnMut(Match) -> Flow,
    ) {
    }
}

/// 2000 list items of 40-130 characters in three levels of quotes and
/// lists, as the document look makes them: numbered at the top, bulleted
/// in a quote under an item, and again in a quote under that.
fn formed_doc() -> Arc<dyn Document> {
    const WORDS: [&str; 7] =
        ["lorem", "ipsum", "dolor", "sit", "amet", "tempor", "magna"];
    let looks = DocLooks::plain();
    let top = Marker::Number { n: 1, widest: 2000 };
    let one = Nesting::default().item(&top).quote();
    let two = one.item(&Marker::Bullet).quote();
    let blocks = (0..2000u32)
        .flat_map(|n| {
            let target = 40 + (n as usize * 7919) % 91;
            let mut text = String::new();
            let mut i = n as usize;
            while text.len() < target {
                text.push_str(WORDS[i % WORDS.len()]);
                text.push(' ');
                i += 1;
            }
            let mut line = StyledLine::default();
            line.push(&text, Style::new());
            let (depth, marker, nesting) = match n % 3 {
                0 => (
                    0,
                    Marker::Number {
                        n: n + 1,
                        widest: 2000,
                    },
                    Nesting::default(),
                ),
                1 => (1, Marker::Bullet, one.clone()),
                _ => (2, Marker::Bullet, two.clone()),
            };
            render(&Part::Item { depth, marker }, line, &nesting, &looks)
        })
        .map(Arc::new)
        .collect();
    Arc::new(Blocks(blocks))
}

fn formed(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");
    let opts = Options {
        animation: false,
        ..Options::default()
    };
    let file = FileView::new("formed".to_owned(), formed_doc());
    let mut a = App::new(vec![file], opts, (W, H));
    let mut f = Frame::new(W, H);
    a.compose(&mut f);
    group.bench_function("compose_200x60_formed", |b| {
        b.iter(|| black_box(a.compose(black_box(&mut f))));
    });
    group.finish();
}

fn pages_scroll(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");
    // A row down and a row up in turn, among the pages drawn: the frame
    // and what the terminal is sent of it.
    let mut a = pages_app();
    let mut f = Frame::new(120, 40);
    let mut stage = OutputStage::new();
    let mut out = Vec::with_capacity(1 << 16);
    let shift = a.compose(&mut f);
    stage.render(&f, shift, &mut out);
    let mut down = true;
    group.bench_function("pages_scroll_120x40", |b| {
        b.iter(|| {
            press(&mut a, if down { 'j' } else { 'k' });
            down = !down;
            let shift = a.compose(&mut f);
            out.clear();
            stage.render(black_box(&f), shift, &mut out);
            black_box(out.len())
        });
    });
    group.finish();
}

/// A README-shaped page made for the bench, in a 120x40 terminal, moved down
/// until its first framed table starts within the screen's top rows:
/// `few-fmt-html`'s `doc.html` (headings, paragraphs, lists, a table, code,
/// a quote, a picture and a footnote, as pandoc writes them), its body
/// repeated to about 64 KiB, a long README's size.
fn html_app() -> App {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-html/tests/fixtures/doc.html");
    let shaped = std::fs::read_to_string(&path).unwrap();
    let body = shaped.find("<body>").unwrap() + "<body>".len();
    let end = shaped.rfind("</body>").unwrap();
    let mut html = shaped[..body].to_owned();
    while html.len() < 64 << 10 {
        html.push_str(&shaped[body..end]);
    }
    html.push_str(&shaped[end..]);
    let page = HtmlDocument::lower(
        html.as_bytes(),
        Some(&path),
        &HtmlSettings::default(),
    )
    .unwrap();
    let opts = Options {
        animation: false,
        ..Options::default()
    };
    let file = FileView::new("doc.html".to_owned(), Arc::new(page));
    let mut a = App::new(vec![file], opts, (120, 40));
    let mut f = Frame::new(120, 40);
    for _ in 0..1000 {
        a.compose(&mut f);
        if (0..4).any(|y| f.buf[(0, y)].symbol() == "┌") {
            return a;
        }
        press(&mut a, 'j');
    }
    panic!("no framed table near the top");
}

fn html_scroll(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");
    // A row down and a row up in turn, through the page's first framed table
    // and the text around it (the name is from when the page was few's own
    // README).
    let mut a = html_app();
    let mut f = Frame::new(120, 40);
    a.compose(&mut f);
    let mut down = true;
    group.bench_function("html_scroll_120x40", |b| {
        b.iter(|| {
            press(&mut a, if down { 'j' } else { 'k' });
            down = !down;
            black_box(a.compose(black_box(&mut f)))
        });
    });
    group.finish();
}

criterion_group!(
    benches,
    frame,
    first_frame,
    chop_scroll,
    table_scroll,
    pages_scroll,
    formed,
    html_scroll
);
criterion_main!(benches);
