//! Tables in other encodings than UTF-8 read as their text says: the same
//! cells, column widths, number columns and search hits as their UTF-8 twins,
//! and places in their bytes mapping to their cells and back. The fixtures
//! are made-up rows (cities, prices, dates), written in UTF-8 (`ru.csv`,
//! `ja.csv`) and converted with macOS's iconv:
//!
//! ```text
//! iconv -f UTF-8 -t WINDOWS-1251 ru.csv > ru-cp1251.csv
//! iconv -f UTF-8 -t SHIFT_JIS ja.csv > ja-sjis.csv
//! printf '都市|価格|備考\n東京|1200|ポスト\n大阪|980|ポンプ\n' \
//!     | iconv -f UTF-8 -t SHIFT_JIS > ja-pipe-sjis.csv
//! ```

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use encoding_rs::{Encoding, ISO_2022_JP, SHIFT_JIS, WINDOWS_1251};
use few_doc::table::TableRow;
use few_doc::{
    Anchor, Block, BlockId, Cancel, CaseMode, Direction, Document, Flow,
    Notify, Progress, Query,
};
use few_fmt_csv::{
    CsvFormat, CsvSettings, NameHint, Separator, SeparatorSetting, open_table,
};
use few_format::{
    EncodingSetting, Format, Input, OpenCx, OpenError, TextEncoding,
};
use few_stream::MemStore;

fn path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn named(encoding: &'static Encoding) -> TextEncoding {
    TextEncoding::tell(EncodingSetting::Named(encoding), &[], true)
}

/// The fixture `name` opened as a `.csv` table in `encoding`.
fn table(name: &str, encoding: TextEncoding) -> Arc<dyn Document> {
    let store = Arc::new(MemStore::new(std::fs::read(path(name)).unwrap()));
    open_table(
        store,
        Path::new(name),
        NameHint::Csv,
        CsvSettings::default(),
        encoding,
    )
    .unwrap()
}

/// Walks `doc`'s records to the end.
fn walked(doc: &dyn Document) {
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

/// The rows' ids, first to last.
fn ids(doc: &dyn Document) -> Vec<BlockId> {
    let mut ids = Vec::new();
    let mut at = doc.first();
    while let Some(id) = at {
        ids.push(id);
        at = doc.next(id);
    }
    ids
}

/// Every row's cells, the header's first.
fn rows(doc: &dyn Document) -> Vec<Vec<String>> {
    let header = doc.sheet().unwrap().header();
    header
        .into_iter()
        .chain(ids(doc))
        .map(|id| match &*doc.block(id) {
            Block::TableRow(row) => cells(row),
            other => panic!("block {} is no row: {other:?}", id.0),
        })
        .collect()
}

fn cells(row: &TableRow) -> Vec<String> {
    (0..row.cells())
        .map(|i| {
            let cell = row.cell(i);
            row.text()[cell.start as usize..cell.end as usize].to_owned()
        })
        .collect()
}

/// The columns' widths and which align right.
fn columns(doc: &dyn Document) -> (Vec<u16>, Vec<bool>) {
    let (mut widths, mut right) = (Vec::new(), Vec::new());
    doc.sheet()
        .unwrap()
        .columns()
        .shown(0, &mut widths, &mut right);
    (widths, right)
}

/// Every hit of `pattern` from the first row on: the row (counted from 0),
/// the offset and the length in its text.
fn hits(doc: &dyn Document, pattern: &str) -> Vec<(usize, u32, u32)> {
    let rows = ids(doc);
    let query = Query::new(pattern, CaseMode::Sensitive).unwrap();
    let mut found = Vec::new();
    doc.search(
        &query,
        Anchor::start(rows[0]),
        Direction::Forward,
        &Cancel::new(Arc::default()),
        &mut |m| {
            let row =
                rows.iter().position(|&id| id == m.anchor.block).unwrap();
            found.push((row, m.anchor.offset, m.len));
            Flow::Continue
        },
    );
    found
}

/// Each record of `bytes` (one a line) where it starts, and where each of its
/// cells' text starts: cells split by `separator` outside quotes, past a
/// cell's opening quote.
fn cell_starts(bytes: &[u8], separator: u8) -> Vec<(u64, Vec<u64>)> {
    let mut records: Vec<(u64, Vec<u64>)> = Vec::new();
    let mut quoted = false;
    let mut start = true;
    for (i, &b) in bytes.iter().enumerate() {
        let at = i as u64;
        if i == 0 || bytes[i - 1] == b'\n' {
            records.push((at, Vec::new()));
        }
        if start {
            let cells = &mut records.last_mut().unwrap().1;
            cells.push(at + u64::from(b == b'"'));
            start = false;
        }
        match b {
            b'"' => quoted = !quoted,
            b'\n' => start = true,
            _ if b == separator && !quoted => start = true,
            _ => {}
        }
    }
    records
}

#[test]
fn tables_in_other_encodings_read_as_their_text_says() {
    for (twin, name, encoding, separator) in [
        ("ru.csv", "ru-cp1251.csv", WINDOWS_1251, b';'),
        ("ja.csv", "ja-sjis.csv", SHIFT_JIS, b','),
    ] {
        let utf8 = table(twin, TextEncoding::UTF_8);
        let encoded = table(name, named(encoding));
        assert_eq!(rows(&*encoded), rows(&*utf8), "{name}");
        assert_eq!(columns(&*encoded), columns(&*utf8), "{name}");
        // A cell's first byte shows where the row's text of that cell starts,
        // and back.
        let bytes = std::fs::read(path(name)).unwrap();
        for (record, starts) in cell_starts(&bytes, separator) {
            let Block::TableRow(row) = &*encoded.block(BlockId(record))
            else {
                panic!("block {record} is no row");
            };
            for (i, start) in starts.into_iter().enumerate() {
                let anchor = Anchor {
                    block: BlockId(record),
                    offset: row.cell(i).start,
                };
                assert_eq!(
                    encoded.anchor_at(start),
                    Some(anchor),
                    "{name}: {start}"
                );
                assert_eq!(
                    encoded.byte_at(anchor),
                    Some(start),
                    "{name}: {anchor:?}"
                );
            }
        }
    }

    // Prices grouped with a no-break space (A0 in windows-1251) are numbers:
    // right-aligned.
    let ru = table("ru-cp1251.csv", named(WINDOWS_1251));
    assert_eq!(columns(&*ru).1, [false, true, false, false]);
    assert_eq!(rows(&*ru)[1][1], "1\u{a0}234,50");
    let found = hits(&*ru, "Москва");
    assert_eq!(
        found,
        hits(&*table("ru.csv", TextEncoding::UTF_8), "Москва")
    );
    assert_eq!(found.len(), 2);

    // A record of more than a MiB shows its first MiB, which ends inside a
    // character: the bytes around that end show within the row's text.
    let long =
        format!("名前,説明\n東京,{}\n大阪,短い\n", "渡し舟".repeat(180_000));
    let (bytes, _, _) = SHIFT_JIS.encode(&long);
    let doc = open_table(
        Arc::new(MemStore::new(bytes.into_owned())),
        Path::new("long.csv"),
        NameHint::Csv,
        CsvSettings::default(),
        named(SHIFT_JIS),
    )
    .unwrap();
    walked(&*doc);
    let record = 10;
    let Block::TableRow(row) = &*doc.block(BlockId(record)) else {
        panic!("block {record} is no row");
    };
    assert!(row.is_cut());
    let mark = record + (1 << 20);
    for byte in mark - 2..mark + 2 {
        let at = doc.anchor_at(byte).unwrap();
        assert_eq!(at.block, BlockId(record), "{byte}");
        assert!(at.offset as usize <= row.text().len(), "{byte}: {at:?}");
    }

    // A separator Shift_JIS holds inside characters (`|` is the second byte
    // of `ポ`) makes no table of its text, whether asked for or found.
    let cx = OpenCx {
        encoding: named(SHIFT_JIS),
    };
    let piped = || Input::File(path("ja-pipe-sjis.csv"));
    let pipe = CsvFormat::new(CsvSettings {
        separator: SeparatorSetting::Given(Separator::PIPE),
        ..CsvSettings::default()
    });
    assert!(matches!(pipe.open(piped(), &cx), Err(OpenError::NoFormat)));
    let stream = Input::Stream {
        store: Arc::new(MemStore::new(
            std::fs::read(path("ja-pipe-sjis.csv")).unwrap(),
        )),
        name: "stdin".to_owned(),
        hint: None,
    };
    assert!(matches!(
        CsvFormat::default().open(stream, &cx),
        Err(OpenError::NoFormat)
    ));

    // In ISO-2022-JP's two-byte mode every byte is printable ASCII, so only
    // tabs separate cells: its text with commas makes no table, the same with
    // tabs does.
    let iso = |text: &str, hint| {
        let (bytes, _, _) = ISO_2022_JP.encode(text);
        open_table(
            Arc::new(MemStore::new(bytes.into_owned())),
            Path::new("fruit"),
            hint,
            CsvSettings::default(),
            named(ISO_2022_JP),
        )
    };
    let commas = "品名,数量\nりんご,3\nみかん,12\nぶどう,7\n";
    assert!(matches!(
        iso(commas, NameHint::Csv),
        Err(OpenError::NoFormat)
    ));
    let tabs = iso(&commas.replace(',', "\t"), NameHint::Tsv).unwrap();
    assert_eq!(
        rows(&*tabs),
        [
            ["品名", "数量"],
            ["りんご", "3"],
            ["みかん", "12"],
            ["ぶどう", "7"]
        ]
    );
}
