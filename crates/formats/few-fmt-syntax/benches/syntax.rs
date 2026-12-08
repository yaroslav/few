//! Highlighting hot paths: styling a screenful of lines, styling the
//! costliest kind of line the length limit still lets through, advancing the
//! state over a file, and scrolling a highlighted markdown document up and
//! down. Inputs are generated from a fixed seed, so runs are comparable.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use criterion::{
    BatchSize, Criterion, SamplingMode, criterion_group, criterion_main,
};
use few_doc::{BlockId, Document, StyledLine, Styler};
use few_fmt_syntax::{
    MAX_HIGHLIGHT_LINE, SyntaxAssets, SyntaxStyler, global,
};
use few_stream::{HIGHLIGHTER_BUDGET, MemStore, StreamDocument};

const MIB: usize = 1 << 20;

/// Where paging down the markdown starts: the first line at or after this
/// byte, where a checkpoint is for any stride that divides it, so the same
/// lines are paged whatever the stride.
const PAGE_DOWN_FROM: u64 = 16 * 1024;

/// xorshift64*: deterministic and dependency-free.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[(self.next() % items.len() as u64) as usize]
    }
}

const NAMES: [&str; 8] = [
    "reader", "offset", "width", "block", "anchor", "query", "layout",
    "cache",
];

const TYPES: [&str; 5] =
    ["u64", "usize", "String", "Vec<u8>", "Option<Block>"];

/// About `size` bytes of Rust-like source: functions with comments, strings,
/// numbers, generics and closures, and now and then a block comment or raw
/// string over several lines.
fn rust_source(size: usize) -> Vec<String> {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut lines = Vec::new();
    let mut bytes = 0;
    while bytes < size {
        let name = rng.pick(&NAMES);
        let other = rng.pick(&NAMES);
        let ty = rng.pick(&TYPES);
        let n = rng.next() % 10_000;
        let function = [
            format!(
                "/// Returns the {name} of the {other}, or {n} when there is \
                 none."
            ),
            format!(
                "pub fn {name}_{n}(&self, {other}: &{ty}) -> Result<{ty}, \
                 Error> {{"
            ),
            format!(
                "    let {name} = \
                 self.{other}.get({n}).copied().unwrap_or_default();"
            ),
            format!("    // {other} wins over {name} when both are set"),
            format!("    if {name} > {n} && !\"{other}\".is_empty() {{"),
            format!(
                "        return Err(Error::new(format!(\"{name} \
                 {{}}\", {n}_u64)));"
            ),
            "    }".to_owned(),
            format!(
                "    let items: Vec<{ty}> = (0..{n}).map(|i| i * \
                 2).collect();"
            ),
            format!(
                "    Ok(items.into_iter().fold({name}, |a, b| a.max(b)))"
            ),
            "}".to_owned(),
            String::new(),
        ];
        let extra = match rng.next() % 4 {
            0 => vec![
                "/*".to_owned(),
                format!(" * The {name} is kept apart from the {other}:"),
                format!(" * it changes when the {other} does."),
                " */".to_owned(),
            ],
            1 => vec![
                format!("const {}: &str = r#\"", name.to_uppercase()),
                format!("{other} \"{name}\" {n}"),
                "\"#;".to_owned(),
            ],
            _ => Vec::new(),
        };
        for line in function.into_iter().chain(extra) {
            bytes += line.len() + 1;
            lines.push(line);
        }
    }
    lines
}

/// About 30 KB of markdown: headings, paragraphs with emphasis, code spans
/// and links (lines of up to about 800 bytes), lists, quotes and now and then
/// a fenced code block.
fn markdown() -> Vec<u8> {
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut out = String::new();
    let mut section = 0;
    while out.len() < 30 * 1024 {
        section += 1;
        let (name, other) = (rng.pick(&NAMES), rng.pick(&NAMES));
        out.push_str(&format!(
            "## {section}. The {name} and the {other}\n\n"
        ));
        for _ in 0..1 + rng.next() % 3 {
            let target = 60 + (rng.next() % 740) as usize;
            let mut line = String::new();
            while line.len() < target {
                let word = rng.pick(&NAMES);
                line.push_str(&match rng.next() % 5 {
                    0 => format!("the *{word}* "),
                    1 => format!("a **{word}** "),
                    2 => format!("`{word}()` "),
                    3 => format!("[{word}](https://example.com/{word}) "),
                    _ => format!("and then the {word} "),
                });
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out.push('\n');
        match section % 4 {
            0 => {
                out.push_str("```rust\n");
                for line in rust_source(300).iter().take(8) {
                    out.push_str(line);
                    out.push('\n');
                }
                out.push_str("```\n\n");
            }
            1 => {
                for _ in 0..5 {
                    let word = rng.pick(&NAMES);
                    out.push_str(&format!(
                        "- the _{word}_, see [{word}](#{word})\n"
                    ));
                }
                out.push('\n');
            }
            2 => out.push_str(&format!(
                "> A quote about the **{name}**,\n> on two lines.\n\n"
            )),
            _ => {}
        }
    }
    out.into_bytes()
}

/// A document of [`markdown`] whose highlighter has run to the end, keeping
/// up to `budget` styled blocks, and its blocks.
fn highlighted_markdown(
    budget: usize,
) -> (StreamDocument<SyntaxStyler>, Vec<BlockId>) {
    let store = Arc::new(MemStore::new(markdown()));
    let doc = StreamDocument::new(store, styler("Markdown"))
        .with_highlighter_budget(budget);
    let highlighter = doc
        .start_styling(Arc::new(|_| {}))
        .expect("syntax highlighting carries state");
    while !highlighter.is_finished() {
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(highlighter);
    let ids =
        std::iter::successors(doc.first(), |&id| doc.next(id)).collect();
    (doc, ids)
}

/// A styler for `language` in the `ansi` syntax theme.
fn styler(language: &str) -> SyntaxStyler {
    let assets = global().get_or_init(SyntaxAssets::load);
    let found = assets.language(language).expect("the language is bundled");
    let ansi = assets.syntax_theme("ansi").expect("ansi is bundled");
    SyntaxStyler::new(assets, found, ansi)
}

/// A YAML line as long as the limit allows: a key whose quoted value is JSON.
/// The YAML syntax takes time growing with the square of such a line's
/// length, so this is the costliest line still highlighted.
fn yaml_quoted_json_line() -> String {
    let record = concat!(
        r#"{"name":"web","ports":[80,443],"#,
        r#""env":{"MODE":"prod","DEBUG":"0"}},"#,
    );
    let mut line = String::from("services: '[");
    while line.len() + record.len() + 2 <= MAX_HIGHLIGHT_LINE {
        line.push_str(record);
    }
    line.push_str("]'");
    line
}

fn syntax(c: &mut Criterion) {
    let rust = styler("Rust");
    let lines = rust_source(MIB);
    let mut group = c.benchmark_group("syntax");

    // A screenful from the middle of the file, from the state the lines
    // before it leave.
    let middle = lines.len() / 2;
    let mut state = rust.initial();
    for line in &lines[..middle] {
        rust.advance(line.as_bytes(), &mut state);
    }
    let screen = &lines[middle..middle + 50];
    group.measurement_time(Duration::from_secs(8));
    group.bench_function("style_screen_rust", |b| {
        b.iter_batched(
            || (state.clone(), StyledLine::default()),
            |(mut st, mut out)| {
                for line in screen {
                    rust.style(black_box(line.as_bytes()), &mut st, &mut out);
                }
                (st, out)
            },
            BatchSize::SmallInput,
        );
    });

    // Each run of these takes a tenth of a second or more.
    group
        .sampling_mode(SamplingMode::Flat)
        .sample_size(10)
        .measurement_time(Duration::from_secs(10));
    let yaml = styler("YAML");
    let long = yaml_quoted_json_line();
    group.bench_function("style_long_line_yaml", |b| {
        b.iter_batched(
            || (yaml.initial(), StyledLine::default()),
            |(mut st, mut out)| {
                yaml.style(black_box(long.as_bytes()), &mut st, &mut out);
                (st, out)
            },
            BatchSize::SmallInput,
        );
    });

    group.bench_function("advance_1mib_rust", |b| {
        b.iter(|| {
            let mut st = rust.initial();
            for line in &lines {
                rust.advance(black_box(line.as_bytes()), &mut st);
            }
            st
        });
    });

    // Scrolling a highlighted markdown file a screen at a time, each run in a
    // fresh document (highlighting it is set-up, not measured) whose
    // highlighter kept nothing, so every line is styled as it is read: what
    // reading a file past what its highlighter keeps costs.
    group
        .warm_up_time(Duration::from_millis(1))
        .measurement_time(Duration::from_secs(2));
    let uncached = || highlighted_markdown(0);
    group.bench_function("scroll_up_markdown", |b| {
        b.iter_batched(
            uncached,
            |(doc, ids)| {
                for &id in ids.iter().rev().take(50) {
                    black_box(doc.block(id));
                }
                doc
            },
            BatchSize::PerIteration,
        );
    });
    let page_down =
        |(doc, ids): (StreamDocument<SyntaxStyler>, Vec<BlockId>)| {
            let at = ids
                .iter()
                .position(|id| id.0 >= PAGE_DOWN_FROM)
                .expect("a long file");
            for &id in &ids[at..at + 50] {
                black_box(doc.block(id));
            }
            doc
        };
    group.bench_function("page_down_markdown", |b| {
        b.iter_batched(uncached, page_down, BatchSize::PerIteration);
    });
    // The same 50 lines once the highlighter has walked the whole file,
    // keeping what it styled, as a reader who opened it a moment ago finds
    // them.
    group.bench_function("page_down_markdown_after_highlighter", |b| {
        b.iter_batched(
            || highlighted_markdown(HIGHLIGHTER_BUDGET),
            page_down,
            BatchSize::PerIteration,
        );
    });
    group.finish();
}

criterion_group!(benches, syntax);
criterion_main!(benches);
