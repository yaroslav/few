//! A CSV file of 256 MiB as `scripts/gen-big-csv.sh` writes it: the walk
//! through all its records, and opening it and making the screen of rows in
//! its middle that a jump there draws before the walk has been there.
//!
//! The script writes the file into a temporary directory the first time one
//! of these runs (about a quarter of a minute), and the directory goes once
//! they have all run.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use criterion::{Criterion, SamplingMode, criterion_group, criterion_main};
use csvwalker::{CsvWalker, Separator};
use few_doc::{
    Document, ImageZoom, LayoutOpts, PageMargins, TableOpts, Wrap,
};
use few_fmt_csv::{CsvDocument, CsvSettings, NameHint, Store};
use few_stream::FileStore;
use tempfile::TempDir;

/// The file, in a directory of its own that goes with it.
struct Big {
    _dir: TempDir,
    path: PathBuf,
}

impl Big {
    fn new() -> Big {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.csv");
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../scripts/gen-big-csv.sh");
        let made = Command::new("sh")
            .arg(&script)
            .arg("256M")
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success(), "{}", script.display());
        Big { _dir: dir, path }
    }
}

/// Text rows of a 120×40 terminal: the status row, the header and the rule
/// under it left out.
const TEXT_ROWS: usize = 37;

/// Opens the file, jumps to its middle and makes the screen of rows there as
/// a 120×40 frame does: each record read from where a guess says it starts,
/// its cells taken out, laid out in the columns (cut, the default) and the
/// columns widened to what it holds. The rows made.
fn jump_and_screen(path: &Path) -> usize {
    let store = Arc::new(FileStore::open(path).unwrap());
    let doc =
        CsvDocument::open(store, path, NameHint::Csv, CsvSettings::default())
            .unwrap();
    let columns = Arc::clone(doc.sheet().unwrap().columns());
    let opts = LayoutOpts {
        width: 120,
        wrap: Wrap::Chop,
        tab_width: 8,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        // The default caps: 40 % of the width, 20 % of the text rows; rows of
        // one line, unruled.
        table: TableOpts {
            column_cap: 48,
            row_cap: 7,
            rules: false,
        },
        page_margins: PageMargins::default(),
    };
    let mut rows = 0;
    let mut at = doc.seek_fraction(0.5);
    while let Some(id) = at
        && rows < TEXT_ROWS
    {
        let block = doc.block(id);
        let layout = block.as_table_row().unwrap().layout(opts);
        columns
            .widen(layout.table().unwrap().natural(), opts.table.column_cap);
        rows += layout.rows.len();
        at = doc.next(id);
    }
    rows
}

fn csv(c: &mut Criterion) {
    let mut big: Option<Big> = None;
    let mut group = c.benchmark_group("csv");
    group
        .sampling_mode(SamplingMode::Flat)
        .sample_size(10)
        .measurement_time(Duration::from_secs(10));
    group.bench_function("walk_records_256mib", |b| {
        let big = big.get_or_insert_with(Big::new);
        let store = Store(Arc::new(FileStore::open(&big.path).unwrap()));
        b.iter(|| {
            let walker = CsvWalker::new(store.clone(), Separator::COMMA);
            walker.walk(&AtomicBool::new(false), |_| {}).unwrap();
            black_box(walker.walk_end())
        });
    });
    group.bench_function("jump_and_screen_256mib", |b| {
        let big = big.get_or_insert_with(Big::new);
        b.iter(|| black_box(jump_and_screen(&big.path)));
    });
    group.finish();
}

criterion_group!(benches, csv);
criterion_main!(benches);
