//! Hot paths of the byte-offset document: walking blocks, counting lines and
//! searching. Inputs are generated from a fixed seed, so runs are comparable.

use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::{
    Anchor, Cancel, CaseMode, Direction, Document, Flow, Query, StyledLine,
    Styler,
};
use few_stream::{
    ByteStore, EncodedLineIndex, EncodedLines, EncodedStreamDocument,
    LineIndex, MemStore, StreamDocument,
};
use ratatui_core::style::Style;

const MIB: usize = 1 << 20;

/// Shows each line's bytes as text, unstyled.
struct Plain;

impl Styler for Plain {
    type State = ();
    fn initial(&self) {}
    fn advance(&self, _: &[u8], _: &mut ()) {}
    fn style(&self, line: &[u8], _: &mut (), out: &mut StyledLine) {
        out.push(&String::from_utf8_lossy(line), Style::new());
    }
    fn plain_text(&self, line: &[u8], out: &mut String) {
        out.push_str(&String::from_utf8_lossy(line));
    }
}

/// xorshift64*: deterministic and dependency-free.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const WORDS: [&str; 12] = [
    "lorem",
    "ipsum",
    "dolor",
    "sit",
    "amet",
    "consectetur",
    "reading",
    "elit",
    "sed",
    "do",
    "tempor",
    "magna",
];

/// A line of `len` bytes of lowercase words (no uppercase letters), plus
/// `\n`.
fn push_line(out: &mut Vec<u8>, rng: &mut Rng, len: usize) {
    let end = out.len() + len;
    while out.len() < end {
        let word = WORDS[rng.below(WORDS.len() as u64) as usize];
        out.extend_from_slice(word.as_bytes());
        out.push(b' ');
    }
    out.truncate(end);
    out.push(b'\n');
}

/// About `size` bytes of lines 0-200 bytes long; with `long`, a 300 KiB line
/// starts after the first 100 KiB and again 250 KiB after each one ends.
fn text(size: usize, long: bool) -> Vec<u8> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::with_capacity(size + 300 * 1024);
    let mut next_long = 100 * 1024;
    while out.len() < size {
        if long && out.len() >= next_long {
            push_line(&mut out, &mut rng, 300 * 1024);
            next_long = out.len() + 250 * 1024;
        } else {
            let len = rng.below(201) as usize;
            push_line(&mut out, &mut rng, len);
        }
    }
    out
}

fn document(bytes: Vec<u8>) -> StreamDocument<Plain> {
    StreamDocument::new(Arc::new(MemStore::new(bytes)), Plain)
}

/// ASCII `bytes` as UTF-16LE.
fn utf16le(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().flat_map(|&b| [b, 0]).collect()
}

fn segmenter(c: &mut Criterion) {
    let doc = document(text(MIB, true));
    let mut group = c.benchmark_group("segmenter");
    group.bench_function("next_1mb", |b| {
        b.iter(|| {
            let mut n = 0u32;
            let mut id = doc.first();
            while let Some(i) = id {
                n += 1;
                id = doc.next(black_box(i));
            }
            n
        });
    });
    group.bench_function("prev_1mb", |b| {
        b.iter(|| {
            let mut n = 0u32;
            let mut id = doc.last();
            while let Some(i) = id {
                n += 1;
                id = doc.prev(black_box(i));
            }
            n
        });
    });
    group.finish();
}

/// The same walks over the same text in UTF-16LE.
fn segmenter_utf16(c: &mut Criterion) {
    let doc = EncodedStreamDocument::new(
        Arc::new(MemStore::new(utf16le(&text(MIB, true)))),
        Plain,
        EncodedLines::UTF_16LE,
    );
    let mut group = c.benchmark_group("segmenter");
    group.bench_function("next_1mb_utf16le", |b| {
        b.iter(|| {
            let mut n = 0u32;
            let mut id = doc.first();
            while let Some(i) = id {
                n += 1;
                id = doc.next(black_box(i));
            }
            n
        });
    });
    group.bench_function("prev_1mb_utf16le", |b| {
        b.iter(|| {
            let mut n = 0u32;
            let mut id = doc.last();
            while let Some(i) = id {
                n += 1;
                id = doc.prev(black_box(i));
            }
            n
        });
    });
    group.finish();
}

fn line_index(c: &mut Criterion) {
    let unit = text(64 * MIB, false);
    let mut bytes = Vec::with_capacity(256 * MIB);
    for _ in 0..4 {
        bytes.extend_from_slice(&unit);
    }
    drop(unit);
    let store = MemStore::new(bytes);
    let never = AtomicBool::new(false);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    // Each build must really count the whole store.
    let counted = LineIndex::new(LineIndex::STRIDE);
    counted
        .build(&store, 1, &never, &|| {}, &mut |_| {})
        .unwrap();
    assert_eq!(counted.indexed_upto(), store.len());
    let mut group = c.benchmark_group("line_index");
    group
        .sample_size(10)
        .measurement_time(Duration::from_secs(5));
    for (name, threads) in [
        ("build_256mib_serial", 1),
        ("build_256mib_parallel", threads),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| {
                let index = LineIndex::new(LineIndex::STRIDE);
                index
                    .build(
                        black_box(&store),
                        threads,
                        &never,
                        &|| {},
                        &mut |_| {},
                    )
                    .unwrap();
                black_box(index.indexed_upto())
            });
        });
    }
    // Half the text in UTF-16LE: 256 MiB again.
    let mut half = vec![0; 128 * MIB];
    assert_eq!(store.read_at(0, &mut half).unwrap(), half.len());
    drop(store);
    let utf16 = MemStore::new(utf16le(&half));
    drop(half);
    group.bench_function("build_256mib_utf16le_parallel", |b| {
        b.iter(|| {
            let index = EncodedLineIndex::new(
                LineIndex::STRIDE,
                EncodedLines::UTF_16LE,
            );
            index
                .build(
                    black_box(&utf16),
                    threads,
                    &never,
                    &|| {},
                    &mut |_| {},
                )
                .unwrap();
            black_box(index.indexed_upto())
        });
    });
    group.finish();
}

fn search(c: &mut Criterion) {
    let doc = document(text(64 * MIB, false));
    let first = doc.first().unwrap();
    let cancel = Cancel::new(Arc::default());
    let mut group = c.benchmark_group("search");
    group
        .sample_size(10)
        .measurement_time(Duration::from_secs(5));
    // The text has no capital letters, so the literal never matches.
    for (name, pattern) in
        [("literal_64mib", "Needle"), ("regex_64mib", r"\b\w+ing\b")]
    {
        let q = Query::new(pattern, CaseMode::Sensitive).unwrap();
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut hits = 0u64;
                doc.search(
                    black_box(&q),
                    Anchor::start(first),
                    Direction::Forward,
                    &cancel,
                    &mut |_| {
                        hits += 1;
                        Flow::Continue
                    },
                );
                hits
            });
        });
    }
    group.finish();
}

criterion_group!(benches, segmenter, segmenter_utf16, line_index, search);
criterion_main!(benches);
