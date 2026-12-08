//! A CSV or TSV file read as a table document: its records are rows of cells
//! with the header apart, numbered as lines are, searched cell by cell,
//! mapped to the bytes they come from, and kept up with as the file grows or
//! is written anew.

use few_doc::table::TableRow;
use few_doc::{
    Anchor, Block, BlockId, Cancel, CaseMode, Direction, Document, Flow,
    LineNumber, Notify, Progress, Query, Refresh,
};
use few_fmt_csv::{
    CsvDocument, CsvFormat, CsvLooks, CsvSettings, HeaderSetting, NameHint,
    Separator, SeparatorSetting,
};
use few_fmt_image::ImageFormat;
use few_fmt_man::ManFormat;
use few_fmt_syntax::SyntaxFormat;
use few_fmt_text::{AnsiFormat, TextFormat};
use few_format::{
    Confidence, Format, Input, OpenCx, OpenError, Probe, Registry,
};
use few_stream::{ByteStore, MemStore};
use proptest::prelude::*;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// The stride a document marks its records at.
const STRIDE: u64 = csvwalker::DEFAULT_STRIDE;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn store(bytes: &[u8]) -> Arc<MemStore> {
    Arc::new(MemStore::new(bytes.to_vec()))
}

/// `store` opened as a table whose name says `hint`, nothing overridden.
fn open(store: Arc<dyn ByteStore>, hint: NameHint) -> CsvDocument {
    CsvDocument::open(store, Path::new("table"), hint, CsvSettings::default())
        .unwrap()
}

/// `bytes` opened as a table whose name says `hint`, nothing overridden.
fn opened(bytes: &[u8], hint: NameHint) -> CsvDocument {
    open(store(bytes), hint)
}

/// Block `id` as the row it is.
fn row(doc: &dyn Document, id: BlockId) -> TableRow {
    match &*doc.block(id) {
        Block::TableRow(row) => TableRow::clone(row),
        other => panic!("block {} is no row: {other:?}", id.0),
    }
}

/// The text of each cell of `row`.
fn texts(row: &TableRow) -> Vec<String> {
    (0..row.cells())
        .map(|i| {
            let cell = row.cell(i);
            row.text()[cell.start as usize..cell.end as usize].to_owned()
        })
        .collect()
}

fn cells(doc: &dyn Document, id: BlockId) -> Vec<String> {
    texts(&row(doc, id))
}

/// The rows' ids, first to last, stepping forward.
fn ids(doc: &dyn Document) -> Vec<BlockId> {
    let mut ids = Vec::new();
    let mut at = doc.first();
    while let Some(id) = at {
        ids.push(id);
        at = doc.next(id);
    }
    ids
}

fn rows(doc: &dyn Document) -> Vec<Vec<String>> {
    ids(doc).into_iter().map(|id| cells(doc, id)).collect()
}

/// The cells of the row naming the columns, when the table has one.
fn header(doc: &dyn Document) -> Option<Vec<String>> {
    let id = doc.sheet().expect("a table").header()?;
    let row = row(doc, id);
    assert!(row.is_header(), "the header row is marked as one");
    Some(texts(&row))
}

fn strings(cells: &[&str]) -> Vec<String> {
    cells.iter().map(ToString::to_string).collect()
}

/// Walks the document through its bytes, as a viewer starts it, and waits
/// until it is done.
fn walked(doc: &CsvDocument) {
    let (tx, rx) = mpsc::channel();
    let notify: Notify = Arc::new(move |p| {
        let _ = tx.send(p);
    });
    let walking = doc.start_background(notify).expect("a walk starts");
    loop {
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(Progress::Indexed { upto, total }) if upto == total => break,
            Ok(Progress::Failed(why)) => panic!("the walk failed: {why}"),
            Ok(_) => {}
            Err(e) => panic!("no word from the walk: {e}"),
        }
    }
    drop(walking);
}

fn query(pattern: &str) -> Query {
    Query::new(pattern, CaseMode::Sensitive).unwrap()
}

fn uncancelled() -> Cancel {
    Cancel::new(Arc::new(AtomicU64::new(0)))
}

/// A match as (block, offset, length).
type Hit = (u64, u32, u32);

fn search(
    doc: &dyn Document,
    pattern: &str,
    from: Anchor,
    dir: Direction,
) -> Vec<Hit> {
    let mut hits = Vec::new();
    doc.search(&query(pattern), from, dir, &uncancelled(), &mut |m| {
        hits.push((m.anchor.block.0, m.anchor.offset, m.len));
        Flow::Continue
    });
    hits
}

/// Every match of `pattern`, from the start of the bytes on.
fn found(doc: &dyn Document, pattern: &str) -> Vec<Hit> {
    search(doc, pattern, Anchor::start(BlockId(0)), Direction::Forward)
}

/// A store that counts the bytes read from it, through its cache and past it.
struct Counting {
    bytes: MemStore,
    read: AtomicU64,
}

impl Counting {
    fn new(bytes: Vec<u8>) -> Counting {
        Counting {
            bytes: MemStore::new(bytes),
            read: AtomicU64::new(0),
        }
    }

    /// The bytes read since the last count, counting afresh.
    fn take_read(&self) -> u64 {
        self.read.swap(0, Ordering::SeqCst)
    }
}

impl ByteStore for Counting {
    fn len(&self) -> u64 {
        self.bytes.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.bytes.read_at(offset, buf)?;
        self.read.fetch_add(n as u64, Ordering::SeqCst);
        Ok(n)
    }

    fn read_direct(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.read_at(offset, buf)
    }

    fn refresh(&self) -> io::Result<Refresh> {
        self.bytes.refresh()
    }
}

/// A store whose reads fail while it is told to, or panic when it `panics`.
struct Failing {
    bytes: MemStore,
    failing: AtomicBool,
    panics: bool,
}

impl ByteStore for Failing {
    fn len(&self) -> u64 {
        self.bytes.len()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if self.failing.load(Ordering::SeqCst) {
            assert!(!self.panics, "the store blew up");
            return Err(io::Error::other("the disk went away"));
        }
        self.bytes.read_at(offset, buf)
    }

    fn refresh(&self) -> io::Result<Refresh> {
        self.bytes.refresh()
    }
}

/// A header and its numbered rows, `n,row n` and on.
fn numbered(rows: u32) -> Vec<u8> {
    let mut bytes = b"n,text\n".to_vec();
    for n in 1..=rows {
        bytes.extend(format!("{n},row {n}\n").bytes());
    }
    bytes
}

#[test]
fn the_samples_read_as_rows_of_cells() {
    type Sample = (
        &'static str,
        NameHint,
        [&'static str; 3],
        Option<&'static [&'static str]>,
        &'static [&'static [&'static str]],
    );
    // Each sample's format, separator and header as the sheet tells them (a
    // tab spelled out), its header, and its first rows, as its cells hold
    // them.
    let samples: &[Sample] = &[
        (
            "quoted.csv",
            NameHint::Csv,
            ["CSV", ",", "yes"],
            Some(&["product", "details", "price", "notes"]),
            &[
                &["Desk lamp", "Adjustable arm", "34.90", ""],
                &[
                    "Tea kettle",
                    "Steel body",
                    "49.00",
                    "Holds 1.7 litres\nBoils in four minutes\nAuto off",
                ],
                &["Notebook", "Cover says \"Field notes\"", "4.50", "Ruled"],
            ],
        ),
        (
            "bom.csv",
            NameHint::Csv,
            ["CSV", ",", "yes"],
            Some(&["city, country", "population", "elevation_m"]),
            &[&["Lisbon, Portugal", "545000", "2"]],
        ),
        (
            "ragged.csv",
            NameHint::Csv,
            ["CSV", ",", "yes"],
            Some(&["date", "item", "qty", "price"]),
            &[
                &["2026-09-01", "Apples", "12", "0.40"],
                &["2026-09-01", "Pears", "8"],
                &["2026-09-02", "Plums", "20", "0.25", "discounted"],
            ],
        ),
        (
            "data.tsv",
            NameHint::Tsv,
            ["TSV", "tab", "yes"],
            Some(&["date", "product", "units", "revenue", "region"]),
            &[&[
                "2026-08-01",
                "Wool socks, grey",
                "120",
                "1,440.00",
                "North",
            ]],
        ),
        (
            "table.txt",
            NameHint::Other,
            ["CSV", "|", "yes"],
            Some(&["model", "cores", "clock_ghz", "cache_mb", "released"]),
            &[&["TX-100", "4", "3.2", "8", "2019"]],
        ),
        (
            "no-header.csv",
            NameHint::Csv,
            ["CSV", ",", "no"],
            None,
            &[&["2026-03-01", "Bergen", "6.2", "81", "1008.4"]],
        ),
    ];
    for &(name, hint, facts, want_header, want_rows) in samples {
        let doc = opened(&fixture(name), hint);
        assert_eq!(told(&doc), facts, "{name}");
        assert_eq!(header(&doc), want_header.map(strings), "{name}");
        let got = rows(&doc);
        let want: Vec<Vec<String>> =
            want_rows.iter().map(|r| strings(r)).collect();
        assert_eq!(got[..want.len()], want, "{name}");
        for id in ids(&doc) {
            let row = row(&doc, id);
            assert!(
                !row.is_header() && !row.is_guess() && !row.is_cut(),
                "{name}: row {}",
                id.0
            );
        }
    }

    // The sheet counts the columns, and spells out a separator that shows as
    // nothing.
    let facts = opened(&fixture("quoted.csv"), NameHint::Csv)
        .sheet()
        .unwrap()
        .facts();
    assert_eq!(facts[1], ("Columns", "4".to_owned()));
    let settings = CsvSettings {
        separator: SeparatorSetting::Given(Separator::new(b' ').unwrap()),
        ..CsvSettings::default()
    };
    let sizes = store(b"name size\nlog 12\nnotes 3\n");
    let spaced = CsvDocument::open(
        sizes,
        Path::new("sizes"),
        NameHint::Other,
        settings,
    )
    .unwrap();
    assert_eq!(told(&spaced), ["CSV", "space", "yes"]);
}

/// What the sheet tells of its format, separator and header.
fn told(doc: &CsvDocument) -> [String; 3] {
    let facts = doc.sheet().unwrap().facts();
    [0, 2, 3].map(|i| facts[i].1.clone())
}

#[test]
fn records_step_and_are_numbered_like_lines_with_the_header_apart() {
    // The header is no row: stepping, seeking and places inside it leave it
    // out.
    let bytes = fixture("simple.csv");
    let doc = opened(&bytes, NameHint::Csv);
    let ids = ids(&doc);
    let (first, porto, last) = (ids[0], ids[1], ids[5]);
    assert_eq!(cells(&doc, first)[0], "Lisbon");
    assert_eq!(doc.prev(first), None);
    assert_eq!(doc.last(), Some(last));
    assert_eq!(doc.prev(porto), Some(first));
    assert_eq!(doc.seek_fraction(0.0), Some(first));
    assert_eq!(doc.fraction(first), porto.0 as f64 / bytes.len() as f64);
    assert_eq!(doc.block_holding(BlockId(3)), Some(first));
    assert_eq!(doc.block_holding(BlockId(bytes.len() as u64)), None);
    // A header alone is a table without rows; so is nothing at all.
    for (bytes, want_header) in
        [(&b"a,b\n"[..], Some(strings(&["a", "b"]))), (b"", None)]
    {
        let doc = opened(bytes, NameHint::Csv);
        assert_eq!(header(&doc), want_header, "{bytes:?}");
        let ends = (doc.first(), doc.last(), doc.seek_fraction(0.5));
        assert_eq!(ends, (None, None, None), "{bytes:?}");
    }

    // The header has no number: the record after it is record 1.
    assert_eq!(ids.len(), 6);
    assert_eq!(doc.line_number(BlockId(0)), LineNumber::NotApplicable);
    assert_eq!(
        doc.total_lines(),
        None,
        "nothing is counted before the walk"
    );
    walked(&doc);
    assert_eq!(doc.total_lines(), Some(6));
    for (n, &id) in (1..).zip(&ids) {
        assert_eq!(doc.line_number(id), LineNumber::Known(n));
        assert_eq!(doc.block_for_line(n), Some(id));
    }
    assert_eq!(doc.block_for_line(7), None);

    // A record over several lines is one: the records after it are numbered
    // as records, and the sheet tells the line of the file each starts on
    // once walked.
    let doc = opened(&fixture("quoted.csv"), NameHint::Csv);
    let sheet = doc.sheet().unwrap();
    let ids = self::ids(&doc);
    assert_eq!(sheet.source_line(BlockId(0)), LineNumber::Known(1));
    assert_eq!(sheet.source_line(ids[2]), LineNumber::Pending);
    walked(&doc);
    let notebook = doc.block_for_line(3).unwrap();
    assert_eq!(cells(&doc, notebook)[0], "Notebook");
    assert_eq!(doc.line_number(notebook), LineNumber::Known(3));
    assert_eq!(doc.total_lines(), Some(4));
    // The kettle's notes take three lines.
    let lines: Vec<LineNumber> =
        ids.iter().map(|&id| sheet.source_line(id)).collect();
    assert_eq!(lines, [2, 3, 6, 7].map(LineNumber::Known));

    // Without a header, the first record is the first row, record 1.
    let doc = opened(&fixture("no-header.csv"), NameHint::Csv);
    walked(&doc);
    assert_eq!(doc.first(), Some(BlockId(0)));
    assert_eq!(doc.prev(BlockId(0)), None);
    assert_eq!(doc.line_number(BlockId(0)), LineNumber::Known(1));
    assert_eq!(doc.total_lines(), Some(6));

    // Where the walk hasn't been, a record has no number yet; once it has,
    // record n is the one holding n.
    let doc = opened(&numbered(3000), NameHint::Csv).with_stride(1024);
    let far = doc.seek_fraction(0.8).unwrap();
    assert_eq!(doc.line_number(far), LineNumber::Pending);
    assert_eq!(doc.block_for_line(2400), None);
    walked(&doc);
    let n: u64 = cells(&doc, far)[0].parse().unwrap();
    assert_eq!(doc.line_number(far), LineNumber::Known(n));
    assert_eq!(doc.block_for_line(n), Some(far));
    assert_eq!(doc.total_lines(), Some(3000));
}

#[test]
fn search_finds_text_inside_cells_either_way_and_stops_where_told() {
    let doc = opened(&fixture("quoted.csv"), NameHint::Csv);
    let ids: Vec<u64> = ids(&doc).iter().map(|id| id.0).collect();
    // Nothing runs across a separator, and the quotes around a cell are no
    // part of it.
    for pattern in ["lamp,Adj", "\"Adjustable", "\"\"Field"] {
        assert_eq!(found(&doc, pattern), [], "{pattern}");
    }
    // A doubled quote is one quote of the text.
    assert_eq!(
        found(&doc, "\"Field notes\""),
        [(
            ids[2],
            "Notebook".len() as u32 + "Cover says ".len() as u32,
            13
        )]
    );
    // `^` and `$` are a cell's start and end.
    assert_eq!(
        found(&doc, "^Steel"),
        [(ids[1], "Tea kettle".len() as u32, 5)]
    );
    assert_eq!(
        found(&doc, "arm$"),
        [(ids[0], "Desk lampAdjustable ".len() as u32, 3)]
    );
    // Text over a cell's lines is found where it is.
    assert_eq!(
        found(&doc, "Boils"),
        [(
            ids[1],
            "Tea kettleSteel body49.00Holds 1.7 litres\n".len() as u32,
            5
        )]
    );
    // The header is not searched: it is drawn apart from the rows.
    assert_eq!(found(&doc, "product"), []);
    assert_eq!(
        found(&doc, "notes"),
        [(ids[2], "NotebookCover says \"Field ".len() as u32, 5)]
    );

    // Either way from where it starts, up to a bound, and not once cancelled
    // or past a stop.
    let doc = opened(&fixture("simple.csv"), NameHint::Csv);
    let ids = self::ids(&doc);
    let (lisbon, porto) = (ids[0].0, ids[1].0);
    let both = [(lisbon, 6, 8), (porto, 5, 8)];
    let at = |id: u64, offset| Anchor {
        block: BlockId(id),
        offset,
    };
    assert_eq!(
        search(
            &doc,
            "Portugal",
            Anchor::start(BlockId(0)),
            Direction::Forward
        ),
        both
    );
    assert_eq!(
        search(&doc, "Portugal", Anchor::end(ids[5]), Direction::Backward),
        [both[1], both[0]]
    );
    // From inside a row: forward from the match on, back from before it.
    assert_eq!(
        search(&doc, "Portugal", at(lisbon, 7), Direction::Forward),
        [both[1]]
    );
    assert_eq!(
        search(&doc, "Portugal", at(porto, 5), Direction::Backward),
        [both[0]]
    );
    // Up to a bound.
    let mut hits = Vec::new();
    doc.search_until(
        &query("Portugal"),
        Anchor::start(BlockId(0)),
        at(porto, 5),
        Direction::Forward,
        &uncancelled(),
        &mut |m| {
            hits.push(m.anchor.block.0);
            Flow::Continue
        },
    );
    assert_eq!(hits, [lisbon]);
    // Not once cancelled, nor past a stop.
    let generation = Arc::new(AtomicU64::new(0));
    let cancel = Cancel::new(Arc::clone(&generation));
    generation.store(1, Ordering::SeqCst);
    let mut hits = 0;
    doc.search(
        &query("Portugal"),
        Anchor::start(BlockId(0)),
        Direction::Forward,
        &cancel,
        &mut |_| {
            hits += 1;
            Flow::Continue
        },
    );
    assert_eq!(hits, 0);
    doc.search(
        &query("Portugal"),
        Anchor::start(BlockId(0)),
        Direction::Forward,
        &uncancelled(),
        &mut |_| {
            hits += 1;
            Flow::Stop
        },
    );
    assert_eq!(hits, 1);
}

/// The widths a frame would take of the table's columns, which align right,
/// and their generation.
fn widths(doc: &CsvDocument) -> (Vec<u16>, Vec<bool>, u32) {
    let sheet = doc.sheet().unwrap();
    let (mut widths, mut right) = (Vec::new(), Vec::new());
    let generation = sheet.columns().shown(0, &mut widths, &mut right);
    (widths, right, generation)
}

#[test]
fn a_rewrite_decides_again_and_an_append_keeps_the_widths() {
    let bytes = store(b"name,qty\nwidget,3\nlongername,12\n");
    let doc = open(bytes.clone(), NameHint::Csv);
    let (w, right, generation) = widths(&doc);
    assert_eq!((w, right), (vec![10, 3], vec![false, true]));
    assert_eq!(
        rows(&doc),
        [strings(&["widget", "3"]), strings(&["longername", "12"])]
    );

    // Rows added: the columns and the header are as the first rows made them.
    bytes.set(
        b"name,qty\nwidget,3\nlongername,12\nan even longer name,123456\n"
            .to_vec(),
    );
    assert_eq!(doc.refresh(), Refresh::Grew);
    assert_eq!(widths(&doc), (vec![10, 3], vec![false, true], generation));
    assert_eq!(header(&doc), Some(strings(&["name", "qty"])));
    assert_eq!(
        rows(&doc).last(),
        Some(&strings(&["an even longer name", "123456"]))
    );

    // Written anew: its first rows decide again, narrower columns and the
    // header too.
    bytes.set(
        b"1,2,3\n4,5,6\n7,8,9\n10,11,12\n13,14,15\n16,17,18\n19,20,21\n\
          22,23,24\n"
            .to_vec(),
    );
    assert_eq!(doc.refresh(), Refresh::Rewritten);
    let (w, right, rewritten) = widths(&doc);
    assert_eq!((w, right), (vec![2, 2, 2], vec![true, true, true]));
    assert_ne!(rewritten, generation);
    assert_eq!(header(&doc), None);
    assert_eq!(doc.first(), Some(BlockId(0)));
    assert_eq!(rows(&doc)[0], strings(&["1", "2", "3"]));
}

#[test]
fn a_huge_record_is_held_in_part() {
    // A record of 3 MiB after a stride of rows: a word near its start,
    // another 2 MiB in.
    let mut huge = vec![b'x'; 3 << 20];
    huge[100..105].copy_from_slice(b"early");
    huge[2 << 20..(2 << 20) + 4].copy_from_slice(b"late");
    let mut bytes = numbered(8000);
    bytes.extend(b"8001,");
    bytes.extend(&huge);
    bytes.extend(b"\n8002,after\n");
    let store = Arc::new(Counting::new(bytes));
    let doc = open(store.clone(), NameHint::Csv);
    walked(&doc);
    let after = doc.block_for_line(8002).unwrap();
    assert_eq!(cells(&doc, after), ["8002", "after"]);

    // Stepping across it reads no more than a stride.
    store.take_read();
    let at = doc.prev(after).unwrap();
    assert!(store.take_read() <= STRIDE);
    assert_eq!(doc.next(at), Some(after));
    assert!(store.take_read() <= STRIDE);
    assert_eq!(doc.line_number(at), LineNumber::Known(8001));

    // Its row holds its first MiB, cut.
    let row = row(&doc, at);
    assert!(store.take_read() <= (1 << 20) + STRIDE);
    assert!(row.is_cut());
    let shown = &texts(&row)[1];
    assert!(
        shown.len() <= 1 << 20 && shown.len() > (1 << 20) - 16,
        "{}",
        shown.len()
    );
    assert!(shown.bytes().enumerate().all(|(i, b)| b == huge[i]));

    // What it shows is searched, and nothing past it.
    assert_eq!(found(&doc, "early"), [(at.0, 4 + 100, 5)]);
    assert_eq!(found(&doc, "late"), []);
    assert_eq!(found(&doc, "after"), [(after.0, 4, 5)]);
}

#[test]
fn the_walk_drops_guesses_before_it_reports() {
    let doc = Arc::new(
        opened(&numbered(150_000), NameHint::Csv)
            .with_stride(4096)
            .with_report_interval(Duration::ZERO),
    );
    // Rows read before the walk gets to them are guesses.
    let guesses: Vec<BlockId> = (1..20)
        .filter_map(|i| doc.seek_fraction(f64::from(i) / 20.0))
        .filter(|&id| row(&*doc, id).is_guess())
        .collect();
    assert!(guesses.len() >= 15, "{guesses:?}");
    // Each report, as it comes: how far it reaches, and the guesses before it
    // still read.
    let reports = Arc::new(Mutex::new(Vec::new()));
    let notify: Notify = {
        let (doc, reports, guesses) =
            (Arc::clone(&doc), Arc::clone(&reports), guesses.clone());
        Arc::new(move |p| {
            if let Progress::Indexed { upto, total } = p {
                let passed = guesses.iter().filter(|id| id.0 < upto).count();
                let stale: Vec<u64> = guesses
                    .iter()
                    .filter(|id| id.0 < upto && row(&*doc, **id).is_guess())
                    .map(|id| id.0)
                    .collect();
                reports.lock().unwrap().push((upto, total, passed, stale));
            }
        })
    };
    let walking = doc.start_background(notify).unwrap();
    while !walking.is_finished() {
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(walking);
    let reports = reports.lock().unwrap();
    assert!(
        reports
            .iter()
            .any(|&(upto, total, passed, _)| upto < total && passed > 0),
        "a report on the way covers guesses: {reports:?}"
    );
    assert!(
        reports.iter().all(|(_, _, _, stale)| stale.is_empty()),
        "{reports:?}"
    );
    let &(upto, total, ..) = reports.last().unwrap();
    assert_eq!(upto, total);
    for &id in &guesses {
        let row = row(&*doc, id);
        assert!(!row.is_guess());
        assert_eq!(
            doc.line_number(id),
            LineNumber::Known(texts(&row)[0].parse().unwrap())
        );
    }
}

#[test]
fn a_store_that_fails_is_said_once_kept_out_of_the_rows_and_ends_the_walk() {
    let store = Arc::new(Failing {
        bytes: MemStore::new(fixture("simple.csv")),
        failing: AtomicBool::new(false),
        panics: false,
    });
    let doc = open(store.clone(), NameHint::Csv);
    walked(&doc);
    let first = doc.first().unwrap();
    store.failing.store(true, Ordering::SeqCst);
    let porto = BlockId(
        first.0 + "Lisbon,Portugal,545000,100.05,1147\n".len() as u64,
    );
    assert_eq!(cells(&doc, porto), ["Can't read: the disk went away"]);
    assert_eq!(doc.take_error().as_deref(), Some("the disk went away"));
    assert_eq!(doc.take_error(), None);
    assert_eq!(found(&doc, "Porto"), []);
    assert!(doc.take_error().is_some());
    // Where a row starts in the file is read too.
    let sheet = doc.sheet().unwrap();
    assert_eq!(sheet.source_line(porto), LineNumber::Pending);
    assert_eq!(doc.take_error().as_deref(), Some("the disk went away"));
    assert_eq!(doc.take_error(), None);
    store.failing.store(false, Ordering::SeqCst);
    assert_eq!(cells(&doc, porto)[0], "Porto", "a failure is not kept");

    // A table whose first rows can't be read doesn't open, and says what it
    // was.
    store.failing.store(true, Ordering::SeqCst);
    let name = Path::new("readings.csv");
    match CsvDocument::open(
        store,
        name,
        NameHint::Csv,
        CsvSettings::default(),
    ) {
        Err(OpenError::Io { path, .. }) => assert_eq!(path, name),
        other => panic!("{:?}", other.map(|_| ())),
    }

    // A walk that fails says so in a line count's words, a panic too.
    for (panics, said) in [
        (false, "the disk went away"),
        (true, "Counting lines failed: the store blew up"),
    ] {
        let store = Arc::new(Failing {
            bytes: MemStore::new(numbered(20_000)),
            failing: AtomicBool::new(false),
            panics,
        });
        let doc = open(store.clone(), NameHint::Csv);
        store.failing.store(true, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        let walking = doc
            .start_background(Arc::new(move |p| {
                let _ = tx.send(p);
            }))
            .expect("a walk starts");
        let mut told = Vec::new();
        while let Ok(progress) = rx.recv_timeout(Duration::from_secs(60)) {
            let failed = matches!(progress, Progress::Failed(_));
            told.push(progress);
            if failed {
                break;
            }
        }
        drop(walking);
        // On a thread of its own, which says so first.
        assert_eq!(
            told,
            [Progress::Started, Progress::Failed(said.to_owned())]
        );
        assert_eq!(doc.total_lines(), None);
    }
}

#[test]
fn format_finds_tables_leaves_prose_and_opens_files_and_streams_as_tables() {
    {
        // As a viewer orders them: formats with their own signatures, then
        // tables, then syntax.
        let registry = Registry::new()
            .with(ManFormat::default())
            .with(AnsiFormat)
            .with(ImageFormat)
            .with(CsvFormat::default())
            .with(SyntaxFormat::default())
            .with(TextFormat);
        let prose = b"Few shows files, one screen at a time.\n\
                      It opens large files at once\n\
                      and keeps up, as they grow, with them.\n";
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(b"a,b,c\n1,2,3\n4,5,6\n7,8,9\n");
        let coloured = b"\x1b[1mname\x1b[0m,qty\nwidget,3\nbolt,12\nnut,40\n";
        let man_page =
            b"N\x08NA\x08AM\x08ME\x08E, one, two\n  ls, list, files\n  cp, \
              copy, files\n";
        let python = b"x = [1, 2, 3]\ny = [4, 5, 6]\nz = [7, 8, 9]\n";
        let cases: &[(Option<&str>, &[u8], &str)] = &[
            // A table by its name.
            (Some("cities.csv"), &fixture("simple.csv"), "csv"),
            // Without a name that says so, what a file holds decides: a
            // table, or prose, whatever its commas.
            (Some("table.txt"), &fixture("table.txt"), "csv"),
            (None, &fixture("quoted.csv"), "csv"),
            (Some("notes.txt"), prose, "text"),
            // A language its name gives stays that language.
            (Some("lists.py"), python, "syntax"),
            // Pictures, coloured text and manual pages keep what makes them
            // that.
            (Some("chart.csv"), &png, "image"),
            (Some("stock.csv"), coloured, "ansi"),
            (None, man_page, "man"),
        ];
        for &(name, head, want) in cases {
            let probe = Probe {
                path: name.map(Path::new),
                head,
            };
            let chosen = registry.detect(&probe).map(Format::name);
            assert_eq!(chosen, Some(want), "{name:?}");
        }
        // Its name says more than its content: what syntax highlighting finds
        // in a file's first line ties with a table's content and comes after
        // it.
        let csv = CsvFormat::default();
        let named = Probe {
            path: Some(Path::new("table.csv")),
            head: &fixture("table.txt"),
        };
        let content = Probe {
            path: None,
            head: &fixture("table.txt"),
        };
        assert_eq!(csv.detect(&named), Some(Confidence::Extension));
        assert_eq!(csv.detect(&content), Some(Confidence::FirstLine));
    }

    {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        let cx = OpenCx::default();
        let csv = CsvFormat::default();
        assert_eq!(csv.name(), CsvFormat::NAME);
        let quoted = fixture("quoted.csv");
        for input in [
            Input::File(write("notes.txt", &quoted)),
            Input::Stream {
                store: store(&quoted),
                name: "stdin".into(),
                hint: None,
            },
        ] {
            let doc = csv.open(input, &cx).unwrap();
            assert_eq!(rows(&*doc).len(), 4);
            assert_eq!(header(&*doc).unwrap()[0], "product");
        }

        // A table that can't be read is said by its name.
        let failing = Arc::new(Failing {
            bytes: MemStore::new(quoted.clone()),
            failing: AtomicBool::new(true),
            panics: false,
        });
        match csv.open(
            Input::Stream {
                store: failing,
                name: "stdin".into(),
                hint: None,
            },
            &cx,
        ) {
            Err(OpenError::Io { path, .. }) => {
                assert_eq!(path, Path::new("stdin"))
            }
            other => panic!("{:?}", other.map(|_| ())),
        }
    }
}

/// A piece of a cell's text, and what it shows.
#[derive(Clone, Copy, Debug)]
enum Piece {
    /// Characters showing as themselves, a place between each two.
    Text(&'static str),
    /// A control character, or a byte that isn't UTF-8, and the marker it
    /// shows: one place after all of it.
    Marker(&'static [u8], &'static str),
    /// A quote, written twice in a quoted cell.
    Quote,
    /// A line feed, after a CR showing nothing when `cr`.
    Break { cr: bool },
}

impl Piece {
    fn shows(self) -> &'static str {
        match self {
            Piece::Text(text) => text,
            Piece::Marker(_, marker) => marker,
            Piece::Quote => "\"",
            Piece::Break { .. } => "\n",
        }
    }

    /// Whether a cell holding it is written in quotes, split by `separator`.
    fn needs_quotes(self, separator: u8) -> bool {
        match self {
            Piece::Text(text) => text.as_bytes().contains(&separator),
            Piece::Marker(..) => false,
            Piece::Quote | Piece::Break { .. } => true,
        }
    }
}

/// Plain characters, those a table writes in quotes, characters of more than
/// one byte or code point, control characters and bytes that aren't UTF-8.
fn piece() -> impl Strategy<Value = Piece> {
    prop::sample::select(vec![
        Piece::Text("a"),
        Piece::Text("Zq"),
        Piece::Text(" "),
        Piece::Text(","),
        Piece::Text(";"),
        Piece::Text("\t"),
        Piece::Text("|"),
        Piece::Text("é"),
        Piece::Text("日本"),
        Piece::Text("e\u{301}"),
        Piece::Text("\u{1F469}\u{200D}\u{1F52C}"),
        Piece::Marker(b"\x01", "^A"),
        Piece::Marker(b"\x7f", "^?"),
        Piece::Marker(b"\xff", "<FF>"),
        Piece::Marker(b"\xc2\x85", "<U+0085>"),
        Piece::Quote,
        Piece::Break { cr: false },
        Piece::Break { cr: true },
    ])
}

/// A cell to write: its text; whether to quote it when it needn't be; and
/// text after its closing quote, when it has one (what can follow a quote
/// unquoted: no quote, separator or line break).
#[derive(Clone, Debug)]
struct Cell {
    text: Vec<Piece>,
    quote: bool,
    tail: Vec<Piece>,
}

fn cell() -> impl Strategy<Value = Cell> {
    (
        prop::collection::vec(piece(), 0..5),
        any::<bool>(),
        prop::collection::vec(piece(), 0..3),
    )
        .prop_map(|(text, quote, tail)| Cell { text, quote, tail })
}

/// A table to write: its separator, its rows, whether lines end with CRLF,
/// whether the last has a line end, whether it starts with a byte-order mark,
/// and whether its first row is the header.
#[derive(Clone, Debug)]
struct Table {
    separator: u8,
    rows: Vec<Vec<Cell>>,
    crlf: bool,
    final_end: bool,
    bom: bool,
    header: bool,
}

fn separator() -> impl Strategy<Value = u8> {
    prop::sample::select(b",;\t|".to_vec())
}

fn table() -> impl Strategy<Value = Table> {
    (
        separator(),
        prop::collection::vec(prop::collection::vec(cell(), 1..5), 1..7),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(|(separator, rows, crlf, final_end, bom, header)| {
            Table {
                separator,
                rows,
                crlf,
                final_end,
                bom,
                header,
            }
        })
}

/// Where the bytes of a record written show in its row. A character of a
/// cell's text shows as itself, a control character or a byte that isn't
/// UTF-8 as its marker, and `""` as one `"`; a quote, a separator, a
/// byte-order mark and a CR right before a line feed show nothing.
struct Shown {
    /// The record's first byte.
    start: u64,
    /// For each byte of the record, its line end included: the offset in the
    /// row's text of the character it is part of, or for a byte that shows
    /// nothing the offset of the text after it.
    offsets: Vec<u32>,
    /// Each character of the row's text: its offset, and the first byte of
    /// what shows it.
    chars: Vec<(u32, u64)>,
    /// The length of the row's text.
    text_len: u32,
    /// Where the record's text ends: before its line end.
    content_end: u64,
}

impl Shown {
    /// Writes `piece` into `bytes`, each of its bytes showing at `at`.
    fn put(&mut self, bytes: &mut Vec<u8>, piece: &[u8], at: u32) {
        bytes.extend_from_slice(piece);
        self.offsets.extend(std::iter::repeat_n(at, piece.len()));
    }

    /// Writes `piece` of a cell's text into `bytes` (a quote twice when
    /// `doubled`), showing from `at` on, which it moves past what it shows,
    /// and adds what it shows to `text`.
    fn show(
        &mut self,
        bytes: &mut Vec<u8>,
        piece: Piece,
        doubled: bool,
        at: &mut u32,
        text: &mut String,
    ) {
        match piece {
            Piece::Text(chars) => {
                for c in chars.chars() {
                    let written =
                        c.encode_utf8(&mut [0; 4]).as_bytes().to_vec();
                    self.one(bytes, &written, at, c.len_utf8());
                }
            }
            Piece::Marker(written, marker) => {
                self.one(bytes, written, at, marker.len())
            }
            Piece::Quote => {
                self.one(bytes, if doubled { b"\"\"" } else { b"\"" }, at, 1)
            }
            Piece::Break { cr } => {
                if cr {
                    self.put(bytes, b"\r", *at);
                }
                self.one(bytes, b"\n", at, 1);
            }
        }
        text.push_str(piece.shows());
    }

    /// Writes `written`, one place of the row's text `width` bytes long, at
    /// `at`.
    fn one(
        &mut self,
        bytes: &mut Vec<u8>,
        written: &[u8],
        at: &mut u32,
        width: usize,
    ) {
        self.chars.push((*at, bytes.len() as u64));
        self.put(bytes, written, *at);
        *at += width as u32;
    }
}

/// The bytes of `t`, where the bytes of each record show, and the text of
/// each row's cells.
fn write(t: &Table) -> (Vec<u8>, Vec<Shown>, Vec<Vec<String>>) {
    let mut bytes = Vec::new();
    let mut records = Vec::new();
    let mut rows = Vec::new();
    for (i, row) in t.rows.iter().enumerate() {
        let mut shown = Shown {
            start: bytes.len() as u64,
            offsets: Vec::new(),
            chars: Vec::new(),
            text_len: 0,
            content_end: 0,
        };
        let mut at = 0;
        if i == 0 && t.bom {
            shown.put(&mut bytes, b"\xef\xbb\xbf", at);
        }
        let mut texts = Vec::new();
        for (j, cell) in row.iter().enumerate() {
            if j > 0 {
                shown.put(&mut bytes, &[t.separator], at);
            }
            let mut text = String::new();
            if cell.quote
                || cell.text.iter().any(|p| p.needs_quotes(t.separator))
                || (row.len() == 1 && cell.text.is_empty())
            {
                shown.put(&mut bytes, b"\"", at);
                for &piece in &cell.text {
                    shown.show(&mut bytes, piece, true, &mut at, &mut text);
                }
                shown.put(&mut bytes, b"\"", at);
                for &piece in &cell.tail {
                    if matches!(piece, Piece::Text(_) | Piece::Marker(..))
                        && !piece.needs_quotes(t.separator)
                    {
                        shown.show(
                            &mut bytes, piece, false, &mut at, &mut text,
                        );
                    }
                }
            } else {
                for &piece in &cell.text {
                    shown.show(&mut bytes, piece, false, &mut at, &mut text);
                }
            }
            texts.push(text);
        }
        shown.text_len = at;
        shown.content_end = bytes.len() as u64;
        if i + 1 < t.rows.len() || t.final_end {
            shown.put(&mut bytes, if t.crlf { b"\r\n" } else { b"\n" }, at);
        }
        records.push(shown);
        rows.push(texts);
    }
    (bytes, records, rows)
}

/// `bytes`, written from `t`, opened with its separator and its header as
/// they were written.
fn opened_as_written(bytes: &[u8], t: &Table) -> CsvDocument {
    let header = if t.header {
        HeaderSetting::Yes
    } else {
        HeaderSetting::No
    };
    let settings = CsvSettings {
        separator: SeparatorSetting::Given(
            Separator::new(t.separator).unwrap(),
        ),
        header,
        looks: CsvLooks::default(),
    };
    CsvDocument::open(
        store(bytes),
        Path::new("table.csv"),
        NameHint::Csv,
        settings,
    )
    .unwrap()
}

/// Checks that each record's places and bytes map to each other as `record`
/// says.
fn mapped_as_written(
    doc: &CsvDocument,
    record: &Shown,
) -> Result<(), TestCaseError> {
    let block = BlockId(record.start);
    let at = |offset| Anchor { block, offset };
    // The place before each character is the byte its piece starts at, past
    // what shows nothing before it; the end of the text is the end of the
    // record's.
    for &(offset, byte) in &record.chars {
        prop_assert_eq!(
            doc.byte_at(at(offset)),
            Some(byte),
            "{:?}",
            at(offset)
        );
    }
    prop_assert_eq!(
        doc.byte_at(at(record.text_len)),
        Some(record.content_end)
    );
    // Each byte shows where its piece does.
    for (byte, &offset) in (record.start..).zip(&record.offsets) {
        prop_assert_eq!(
            doc.anchor_at(byte),
            Some(at(offset)),
            "byte {}",
            byte
        );
    }
    Ok(())
}

/// The table's rows, the header's included.
fn all_rows_of(doc: &CsvDocument) -> Vec<BlockId> {
    let header = doc.sheet().unwrap().header();
    header
        .into_iter()
        .chain(std::iter::successors(doc.first(), |&id| doc.next(id)))
        .collect()
}

proptest! {
    #[test]
    fn bytes_and_places_map_both_ways(t in table()) {
        let (bytes, records, want) = write(&t);
        let doc = opened_as_written(&bytes, &t);
        // Every row shows its cells' text, starting where its record does.
        let blocks = all_rows_of(&doc);
        let got: Vec<Vec<String>> =
            blocks.iter().map(|&id| cells(&doc, id)).collect();
        prop_assert_eq!(&got, &want);
        let starts: Vec<u64> = records.iter().map(|r| r.start).collect();
        prop_assert_eq!(
            blocks.iter().map(|id| id.0).collect::<Vec<_>>(),
            starts
        );
        for record in &records {
            mapped_as_written(&doc, record)?;
        }
        // The end of the bytes is the end of the last row's text; past it
        // there is nothing.
        let last = records.last().unwrap();
        let end = Anchor {
            block: BlockId(last.start),
            offset: last.text_len,
        };
        prop_assert_eq!(doc.anchor_at(bytes.len() as u64), Some(end));
        prop_assert_eq!(doc.anchor_at(bytes.len() as u64 + 1), None);
    }

}
