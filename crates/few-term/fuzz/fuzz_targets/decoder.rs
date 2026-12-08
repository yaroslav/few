#![no_main]

use few_term::Decoder;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Whole input.
    let mut d = Decoder::new();
    let mut out = Vec::new();
    d.feed(data, &mut out);
    d.flush_pending(&mut out);

    // Split input must decode identically.
    let at = data
        .first()
        .map_or(0, |&b| usize::from(b) % (data.len() + 1));
    let mut d2 = Decoder::new();
    let mut out2 = Vec::new();
    d2.feed(&data[..at], &mut out2);
    d2.feed(&data[at..], &mut out2);
    d2.flush_pending(&mut out2);
    assert_eq!(out, out2);
});
