//! Decoding a 64 KiB stream of mixed terminal input, fed in 4 KiB reads:
//! plain keys, arrow keys, kitty-protocol keys, mouse wheel reports and one
//! colour reply.

use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use few_term::Decoder;

const SIZE: usize = 64 * 1024;
const READ: usize = 4 * 1024;

fn mixed_input() -> Vec<u8> {
    const ITEMS: [&[u8]; 8] = [
        b"j",
        b"\x1b[A",
        b"\x1b[97;5u",
        b"\x1b[<64;40;12M",
        b"k",
        b"\x1b[B",
        b"\x1b[27;1;1u",
        b"\x1b[<65;41;12M",
    ];
    let mut out = b"\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\".to_vec();
    for item in ITEMS.iter().cycle() {
        if out.len() + item.len() > SIZE {
            break;
        }
        out.extend_from_slice(item);
    }
    out.resize(SIZE, b'x');
    out
}

fn decoder(c: &mut Criterion) {
    let bytes = mixed_input();
    let mut group = c.benchmark_group("decoder");
    group.throughput(Throughput::Bytes(SIZE as u64));
    group.bench_function("feed_64kib_mixed", |b| {
        let mut decoder = Decoder::new();
        let mut out = Vec::with_capacity(SIZE);
        b.iter(|| {
            out.clear();
            for chunk in black_box(&bytes).chunks(READ) {
                decoder.feed(chunk, &mut out);
            }
            out.len()
        });
    });
    group.finish();
}

criterion_group!(benches, decoder);
criterion_main!(benches);
