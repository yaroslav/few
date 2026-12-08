//! What opening an FB2 and reading one of its parts cost.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use few_doc::book::{ReadUnit, UnitReader};
use few_fmt_book::Fb2File;
use few_stream::HeldBytes;

/// A section of a book: its title, then paragraphs of words with their looks,
/// a quote and a poem.
fn section(n: usize) -> String {
    let paragraph = "<p>The path went on <emphasis>under</emphasis> the old \
                     trees, \
                     <strong>straight</strong> past the gate, and the rain \
                     came down on the \
                     road behind them as the night went on.</p>";
    format!(
        "<section><title><p>Chapter {n}</p><p>Into the Woods</p></title>\
         <epigraph><p>Every gate opens twice.</p><text-author>Old \
         Saying</text-author></epigraph>\
         {}<cite><p>The woods are quiet before the rain.</p></cite>\
         <poem><stanza><v>The owl calls once,</v><v>the owl calls \
         twice.</v></stanza></poem>\
         {}</section>",
        paragraph.repeat(20),
        paragraph.repeat(20),
    )
}

fn fb2(c: &mut Criterion) {
    let mut group = c.benchmark_group("fb2");

    // A book of 8 MiB: sections of prose, each a part; opened (its outline
    // scanned, its description read, its front made), none of its parts read.
    let mut body = String::new();
    let mut n = 0;
    while body.len() < 8 << 20 {
        body.push_str(&section(n));
        n += 1;
    }
    let book: Arc<[u8]> = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FictionBook \
         xmlns=\"http://www.gribuser.ru/xml/fictionbook/2.0\" \
         xmlns:l=\"http://www.w3.org/1999/xlink\"><description><title-info>\
         <author>\
         <first-name>Ann</first-name><last-name>Example</last-name></author>\
         <book-title>A Generated \
         Book</book-title><lang>en</lang></title-info>\
         </description><body>{body}</body></FictionBook>"
    )
    .into_bytes()
    .into();
    group.bench_function("open_generated_8mib", |b| {
        b.iter(|| {
            let file =
                Fb2File::open(HeldBytes::Memory(Arc::clone(&book))).unwrap();
            black_box(file.count())
        });
    });

    // One of its parts (a section of about 9 KB) read anew each time, nothing
    // kept.
    let file = Fb2File::open(HeldBytes::Memory(Arc::clone(&book))).unwrap();
    group.bench_function("read_part", |b| {
        b.iter(|| black_box(file.layer().read(&file, 10, false).len()));
    });

    group.finish();
}

criterion_group!(benches, fb2);
criterion_main!(benches);
