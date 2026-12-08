//! Where a preview's blocks come from in the markdown: documents generated
//! from a grammar, every word unique and line ends LF, CRLF or lone CR, each
//! block found on the line holding its first word; and any bytes, hostile
//! shapes among them, open with little work.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{cpu_time, ids, said, settings};
use few_doc::{Anchor, Block, BlockId, Document, HeadingAt, LineNumber};
use few_fmt_md::{MarkdownFormat, source_headings};
use few_format::{Format, Input, OpenCx, OpenError};
use few_stream::MemStore;
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;

/// A block of markdown; words are counts, numbered as the document is
/// written.
#[derive(Clone, Debug)]
enum Md {
    Heading(u8, usize),
    /// Words on each line, then footnote references at its end.
    Paragraph(Vec<usize>, usize),
    List(bool, Vec<Item>),
    Quote(Vec<Md>),
    Callout(Vec<Md>),
    Fenced(Vec<usize>),
    /// Indented code, after a heading that ends whatever came before it.
    Indented(Vec<usize>),
    Table(usize, usize),
    Div(Vec<usize>),
    Details(Vec<Md>),
    Rule,
}

#[derive(Clone, Debug)]
struct Item {
    task: Option<bool>,
    words: usize,
    more: Vec<Md>,
}

/// A document: front matter's lines of words, its blocks, and its line end.
#[derive(Clone, Debug)]
struct Doc {
    front: Option<Vec<usize>>,
    blocks: Vec<Md>,
    eol: &'static str,
}

fn leaf() -> impl Strategy<Value = Md> {
    let words = 1usize..4;
    prop_oneof![
        (1u8..7, words.clone()).prop_map(|(level, n)| Md::Heading(level, n)),
        (vec(words.clone(), 1..4), 0usize..3)
            .prop_map(|(lines, notes)| Md::Paragraph(lines, notes)),
        vec(0usize..4, 1..4).prop_map(Md::Fenced),
        vec(words.clone(), 1..3).prop_map(Md::Indented),
        (1usize..4, 0usize..3).prop_map(|(cols, rows)| Md::Table(cols, rows)),
        vec(words, 1..3).prop_map(Md::Div),
        Just(Md::Rule),
    ]
}

fn block() -> impl Strategy<Value = Md> {
    leaf().prop_recursive(3, 24, 3, |inner| {
        let blocks = vec(inner.clone(), 1..3);
        let item = (option::of(any::<bool>()), 1usize..4, vec(inner, 0..3))
            .prop_map(|(task, words, more)| Item { task, words, more });
        prop_oneof![
            (any::<bool>(), vec(item, 1..4))
                .prop_map(|(ordered, items)| Md::List(ordered, items)),
            blocks.clone().prop_map(Md::Quote),
            blocks.clone().prop_map(Md::Callout),
            blocks.prop_map(Md::Details),
        ]
    })
}

fn doc() -> impl Strategy<Value = Doc> {
    (
        option::of(vec(1usize..3, 1..4)),
        vec(block(), 1..6),
        prop_oneof![Just("\n"), Just("\r\n"), Just("\r")],
    )
        .prop_map(|(front, blocks, eol)| Doc { front, blocks, eol })
}

/// A document being written.
struct Out {
    text: String,
    eol: &'static str,
    words: usize,
    notes: usize,
}

impl Out {
    fn words(&mut self, n: usize) -> String {
        (0..n)
            .map(|_| {
                self.words += 1;
                format!("w{}", self.words)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn line(&mut self, prefix: &str, text: &str) {
        self.text.push_str(prefix);
        self.text.push_str(text);
        self.text.push_str(self.eol);
    }

    fn blank(&mut self, prefix: &str) {
        self.line(prefix.trim_end(), "");
    }

    fn blocks(&mut self, blocks: &[Md], first: &str, rest: &str) {
        for (i, md) in blocks.iter().enumerate() {
            if i > 0 {
                self.blank(rest);
            }
            self.block(md, if i == 0 { first } else { rest }, rest);
        }
    }

    fn block(&mut self, md: &Md, first: &str, rest: &str) {
        match md {
            Md::Heading(level, n) => {
                let text = format!(
                    "{} {}",
                    "#".repeat(usize::from(*level)),
                    self.words(*n)
                );
                self.line(first, &text);
            }
            Md::Paragraph(lines, notes) => {
                for (k, &n) in lines.iter().enumerate() {
                    let mut text = self.words(n);
                    if k + 1 == lines.len() {
                        for _ in 0..*notes {
                            self.notes += 1;
                            text.push_str(&format!(" [^n{}]", self.notes));
                        }
                    }
                    self.line(if k == 0 { first } else { rest }, &text);
                }
            }
            Md::List(ordered, items) => {
                for (i, item) in items.iter().enumerate() {
                    let marker = if *ordered {
                        format!("{}. ", i + 1)
                    } else {
                        "- ".to_owned()
                    };
                    let task = match item.task {
                        Some(true) => "[x] ",
                        Some(false) => "[ ] ",
                        None => "",
                    };
                    let text = format!("{task}{}", self.words(item.words));
                    let at = if i == 0 { first } else { rest };
                    self.line(&format!("{at}{marker}"), &text);
                    if !item.more.is_empty() {
                        let inner =
                            format!("{rest}{}", " ".repeat(marker.len()));
                        self.blank(&inner);
                        self.blocks(&item.more, &inner, &inner);
                        self.blank(&inner);
                    }
                }
            }
            Md::Quote(blocks) => {
                self.blocks(
                    blocks,
                    &format!("{first}> "),
                    &format!("{rest}> "),
                );
            }
            Md::Callout(blocks) => {
                self.line(&format!("{first}> "), "[!NOTE]");
                let inner = format!("{rest}> ");
                self.blocks(blocks, &inner, &inner);
            }
            Md::Fenced(lines) => {
                self.line(first, "```");
                for &n in lines {
                    let text = self.words(n);
                    self.line(rest, &text);
                }
                self.line(rest, "```");
            }
            Md::Indented(lines) => {
                let heading = format!("# {}", self.words(1));
                self.line(first, &heading);
                self.blank(rest);
                for &n in lines {
                    let text = self.words(n);
                    self.line(&format!("{rest}    "), &text);
                }
            }
            Md::Table(cols, rows) => {
                for row in 0..rows + 2 {
                    let cells: Vec<String> = (0..*cols)
                        .map(|_| {
                            if row == 1 {
                                "---".to_owned()
                            } else {
                                self.words(1)
                            }
                        })
                        .collect();
                    let text = format!("| {} |", cells.join(" | "));
                    self.line(if row == 0 { first } else { rest }, &text);
                }
            }
            Md::Div(lines) => {
                self.line(first, "<div>");
                for &n in lines {
                    let text = self.words(n);
                    self.line(rest, &text);
                }
                self.line(rest, "</div>");
            }
            Md::Details(blocks) => {
                self.line(first, "<details>");
                let summary = format!("<summary>{}</summary>", self.words(1));
                self.line(rest, &summary);
                self.blank(rest);
                self.blocks(blocks, rest, rest);
                self.blank(rest);
                self.line(rest, "</details>");
            }
            Md::Rule => self.line(first, "***"),
        }
    }
}

/// `doc` written out.
fn written(doc: &Doc) -> String {
    let mut out = Out {
        text: String::new(),
        eol: doc.eol,
        words: 0,
        notes: 0,
    };
    if let Some(lines) = &doc.front {
        out.line("", "---");
        for &n in lines {
            let text = format!("{}: {}", out.words(1), out.words(n));
            out.line("", &text);
        }
        out.line("", "---");
        out.blank("");
    }
    out.blocks(&doc.blocks, "", "");
    for n in 1..=out.notes {
        out.blank("");
        let text = format!("[^n{n}]: {}", out.words(2));
        out.line("", &text);
    }
    out.text
}

/// Markdown `bytes` opened as standard input is once it is all in.
fn opened(bytes: &[u8]) -> Result<Arc<dyn Document>, OpenError> {
    let store = Arc::new(MemStore::new(bytes.to_vec()));
    MarkdownFormat::new(settings()).open(
        Input::Stream {
            store,
            name: "stdin".to_owned(),
            hint: None,
        },
        &OpenCx::default(),
    )
}

/// The first generated word block `id` shows.
fn first_word(doc: &dyn Document, id: few_doc::BlockId) -> Option<String> {
    let block = doc.block(id);
    let text = match &*block {
        // Its cells apart.
        Block::TableRow(row) => (0..row.cells())
            .map(|i| {
                &row.text()
                    [row.cell(i).start as usize..row.cell(i).end as usize]
            })
            .collect::<Vec<_>>()
            .join(" "),
        block => block.as_line()?.text().to_owned(),
    };
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| {
            w.len() > 1
                && w.starts_with('w')
                && w[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .map(str::to_owned)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn a_block_and_its_source_line_show_from_each_other(doc in doc()) {
        let text = written(&doc);
        let preview = opened(text.as_bytes()).unwrap();
        let r = preview.rendered().unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        let starts: Vec<u64> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i as u64 + 1))
            .collect();
        let mut last_byte = 0;
        for id in ids(&*preview) {
            let byte = r.source_byte(id);
            prop_assert!(
                byte >= last_byte,
                "block {:?} goes back to byte {}",
                id,
                byte
            );
            last_byte = byte;
            if !matches!(preview.line_number(id), LineNumber::Known(_)) {
                continue;
            }
            let Some(word) = first_word(&*preview, id) else {
                continue;
            };
            let holding = lines
                .iter()
                .position(|line| {
                    line.split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|w| w == word)
                })
                .expect("every word is in the markdown")
                as u64
                + 1;
            prop_assert_eq!(
                r.source_line(id),
                holding,
                "{} in\n{}",
                word,
                text
            );
            let back = r.block_at_byte(starts[holding as usize - 1]).unwrap();
            prop_assert!(
                back <= id,
                "{} maps back to {:?}, after {:?}",
                word,
                back,
                id
            );
            prop_assert_eq!(r.source_line(back), holding);
        }
    }
}

/// Shapes that cost a parser or a page most for their size, each repeated.
fn hostile() -> impl Strategy<Value = String> {
    let shapes = prop_oneof![
        Just("- "),
        Just(">"),
        Just("> "),
        Just("|b"),
        Just("["),
        Just("*a "),
        Just("$a"),
        Just(":"),
        Just(":tada:"),
        Just("[^a]"),
        Just("<div>"),
        Just("`"),
        Just("\n"),
        Just("1. "),
        Just("> [!NOTE]\n"),
    ];
    vec((shapes, 1usize..30_000), 1..4).prop_map(|parts| {
        let mut text = String::new();
        for (shape, times) in parts {
            text.push_str(&shape.repeat(times));
            text.push('\n');
        }
        text.truncate(64 << 10);
        text
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn any_bytes_open_as_a_preview_or_as_too_large(
        bytes in prop_oneof![
            vec(any::<u8>(), 0..4096),
            hostile().prop_map(String::into_bytes),
            (doc(), hostile()).prop_map(|(doc, hostile)| {
                (written(&doc) + &hostile).into_bytes()
            }),
        ],
    ) {
        // Within two seconds of work: the thread's CPU time, which a busy
        // machine doesn't stretch as it does the time on the clock.
        let started = cpu_time();
        let result = opened(&bytes);
        let took = cpu_time() - started;
        prop_assert!(took < Duration::from_secs(2), "{took:?} of work");
        match result {
            Ok(doc) => {
                let r = doc.rendered().unwrap();
                let lines =
                    memchr::memchr_iter(b'\n', &bytes).count() as u64 + 1;
                for id in ids(&*doc) {
                    prop_assert!((1..=lines).contains(&r.source_line(id)));
                    prop_assert!(r.source_byte(id) <= bytes.len() as u64);
                }
            }
            Err(OpenError::TooLarge(_)) => {}
            Err(other) => prop_assert!(false, "{other}"),
        }
        // Every heading is at a line's start, in order.
        let mut last = None;
        for heading in source_headings(&bytes) {
            let HeadingAt::Text(at) = heading.at else {
                panic!("a heading on a page: {heading:?}");
            };
            let byte = at.block.0 as usize;
            prop_assert!(
                byte < bytes.len() && (byte == 0 || bytes[byte - 1] == b'\n')
            );
            prop_assert!(
                last <= Some(byte) && (1..=6).contains(&heading.level)
            );
            last = Some(byte);
        }
    }
}

#[test]
fn source_headings_are_the_lines_headings_start_on() {
    // Front matter at the top (which would read as a setext heading), an ATX
    // heading, a setext one, a `#` line in code, a heading in a quote, a
    // heading of raw HTML.
    let text = "---\ntitle: Tea\n---\n# Brewing :tea:\n\nSome text.\n\n\
                Steeping `hot`\n\
                --------\n\n```sh\n# not a heading\n```\n\n\
                > ### Cups *and* pots\n\n\
                <h2 align=\"center\">Raw <b>bold</b></h2>\n";
    let found: Vec<(u8, HeadingAt, String)> =
        source_headings(text.as_bytes())
            .into_iter()
            .map(|h| (h.level, h.at, h.title.into()))
            .collect();
    let at = |byte| HeadingAt::Text(Anchor::start(BlockId(byte)));
    assert_eq!(
        found,
        [
            (1, at(19), "Brewing 🍵".to_owned()),
            (2, at(48), "Steeping hot".to_owned()),
            (3, at(100), "Cups and pots".to_owned()),
            (2, at(123), "Raw bold".to_owned()),
        ]
    );
    // A line opening 4,000 lists, then 16,000 more lines: previewed and read
    // for headings with little work, the lists past the nesting cap never
    // opened, their 3,968 markers the deepest item's text.
    let deep = format!("{}x\n{}", "1. ".repeat(4000), "\n".repeat(16_000));
    let started = cpu_time();
    let doc = opened(deep.as_bytes()).unwrap();
    let headings = source_headings(deep.as_bytes());
    let took = cpu_time() - started;
    assert!(took < Duration::from_millis(500), "{took:?} of work");
    assert!(headings.is_empty());
    assert_eq!(
        said(&*doc).last(),
        Some(&format!("{}x", "1. ".repeat(3968)))
    );
}
