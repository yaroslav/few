//! Text in other encodings: styling a screen of lines decoded from
//! windows-1251, Shift_JIS and UTF-16LE; searching 64 MiB of windows-1251 and
//! of UTF-16LE text; telling the encoding of a 64 KiB head of GBK text.
//! Inputs are made-up words picked from a fixed seed.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use encoding_rs::{Encoding, GBK, SHIFT_JIS, UTF_16LE, WINDOWS_1251};
use few_doc::{
    Anchor, Cancel, CaseMode, Direction, Document, Flow, Query, StyledLine,
    Styler,
};
use few_fmt_text::{Decoded, PlainStyler};
use few_format::{EncodingSetting, PROBE_LEN, TextEncoding};
use few_stream::{EncodedLines, EncodedStreamDocument, MemStore};

const MIB: usize = 1 << 20;

const RUSSIAN: [&str; 10] = [
    "паром",
    "медленно",
    "пересекал",
    "реку",
    "в",
    "сумерках",
    "огни",
    "берега",
    "дрожали",
    "лодочник",
];
const JAPANESE: [&str; 8] = [
    "夕暮れの",
    "川を",
    "渡し船が",
    "ゆっくり",
    "進んでいく",
    "向こう岸の",
    "灯りが",
    "揺れていた",
];
const CHINESE: [&str; 8] = [
    "黄昏时",
    "渡船",
    "慢慢地",
    "过河",
    "对岸的",
    "灯火",
    "在水面上",
    "摇晃",
];

/// xorshift64*: deterministic and dependency-free.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % n as u64) as usize
    }
}

/// `text` in `encoding`.
fn encoded(encoding: &'static Encoding, text: &str) -> Vec<u8> {
    if encoding == UTF_16LE {
        return text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    }
    let (bytes, _, unmappable) = encoding.encode(text);
    assert!(!unmappable);
    bytes.into_owned()
}

/// Lines of up to 120 characters of `words` in `encoding`, without their
/// ends, until they and their ends are `size` bytes or more.
fn lines(
    words: &[&str],
    encoding: &'static Encoding,
    size: usize,
) -> Vec<Vec<u8>> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let lf = encoded(encoding, "\n").len();
    let (mut lines, mut total) = (Vec::new(), 0);
    while total < size {
        let len = rng.below(121);
        let mut line = String::new();
        while line.chars().count() < len {
            line.push_str(words[rng.below(words.len())]);
            line.push(' ');
        }
        let line = encoded(encoding, &line);
        total += line.len() + lf;
        lines.push(line);
    }
    lines
}

/// `lines` with their ends, as a file holds them.
fn file(lines: &[Vec<u8>], encoding: &'static Encoding) -> Vec<u8> {
    let lf = encoded(encoding, "\n");
    lines
        .iter()
        .flat_map(|line| line.iter().chain(&lf))
        .copied()
        .collect()
}

fn style(c: &mut Criterion) {
    let mut group = c.benchmark_group("decoded");
    group.measurement_time(Duration::from_secs(5));
    for (name, encoding, words) in [
        ("style_screen_windows_1251", WINDOWS_1251, &RUSSIAN[..]),
        ("style_screen_shift_jis", SHIFT_JIS, &JAPANESE[..]),
        ("style_screen_utf16le", UTF_16LE, &RUSSIAN[..]),
    ] {
        let screen = lines(words, encoding, 16 * 1024);
        let screen = &screen[..60];
        let styler = Decoded::new(PlainStyler, encoding);
        group.bench_function(name, |b| {
            b.iter_batched(
                || vec![StyledLine::default(); screen.len()],
                |mut out| {
                    for (line, out) in screen.iter().zip(&mut out) {
                        styler.style(black_box(line), &mut (), out);
                    }
                    out
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

fn search(c: &mut Criterion) {
    let mut group = c.benchmark_group("decoded");
    group
        .sample_size(10)
        .measurement_time(Duration::from_secs(10));
    let cancel = Cancel::new(Arc::default());
    // The words hold no Latin letter, so the literal never matches.
    let query = Query::new("Needle", CaseMode::Sensitive).unwrap();
    for (name, encoding, ends) in [
        (
            "search_literal_64mib_windows_1251",
            WINDOWS_1251,
            EncodedLines::SINGLE_BYTE,
        ),
        (
            "search_literal_64mib_utf16le",
            UTF_16LE,
            EncodedLines::UTF_16LE,
        ),
    ] {
        let bytes = file(&lines(&RUSSIAN, encoding, 64 * MIB), encoding);
        let doc = EncodedStreamDocument::new(
            Arc::new(MemStore::new(bytes)),
            Decoded::new(PlainStyler, encoding),
            ends,
        );
        let first = doc.first().unwrap();
        group.bench_function(name, |b| {
            b.iter(|| {
                let mut hits = 0u64;
                doc.search(
                    black_box(&query),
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

fn tell(c: &mut Criterion) {
    let head = file(&lines(&CHINESE, GBK, PROBE_LEN), GBK);
    let head = &head[..PROBE_LEN];
    let mut group = c.benchmark_group("decoded");
    group.bench_function("tell_64kib_head_gbk", |b| {
        b.iter(|| {
            let told = TextEncoding::tell(
                EncodingSetting::Auto,
                black_box(head),
                false,
            );
            assert_eq!(told.encoding(), GBK);
            told
        });
    });
    group.finish();
}

criterion_group!(benches, style, search, tell);
criterion_main!(benches);
