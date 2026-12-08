//! A page's preview as a document: searched both ways, and how it opens from
//! a file or a stream.

mod common;

use std::io;
use std::sync::Arc;

use common::{page, settings, texts};
use few_doc::{
    Anchor, BlockId, Cancel, CaseMode, Direction, Document, Flow, Match,
    Query, Refresh,
};
use few_fmt_html::{HtmlFormat, MAX_PAGE_BYTES};
use few_format::{Format, Input, OpenCx, OpenError};
use few_stream::{ByteStore, MemStore};

/// A heading (and its rule), a paragraph, a quote, a table, a picture that
/// isn't there, a paragraph and a list, with empty lines between them.
const MIXED: &str = "<h1>Alpha one</h1><p>beta</p><blockquote><p>alpha \
                     two</p></blockquote>\
                     <table><tr><td>Tea</td><td>3 alpha</td></tr></table>\
                     <p><img src=\"missing.png\" alt=\"pic\"></p>\
                     <p>alpha three, alpha four</p><ul><li>alpha \
                     five</li></ul>";

fn at(block: u64, offset: u32) -> Anchor {
    Anchor {
        block: BlockId(block),
        offset,
    }
}

/// Every match of `pattern` in `doc` from `from` going `dir`, as (block,
/// offset, length).
fn found(
    doc: &dyn Document,
    pattern: &str,
    from: Anchor,
    dir: Direction,
) -> Vec<(u64, u32, u32)> {
    let q = Query::new(pattern, CaseMode::Insensitive).unwrap();
    let mut hits = Vec::new();
    doc.search(
        &q,
        from,
        dir,
        &Cancel::new(Arc::default()),
        &mut |m: Match| {
            hits.push((m.anchor.block.0, m.anchor.offset, m.len));
            Flow::Continue
        },
    );
    hits
}

#[test]
fn search_goes_both_ways_and_never_stops_where_nothing_is_said() {
    let doc = page(MIXED);
    let all = [
        (0, 0, 5),
        (5, 0, 5),
        (8, 5, 5),
        (13, 0, 5),
        (13, 13, 5),
        (15, 0, 5),
    ];
    assert_eq!(found(&doc, "alpha", at(0, 0), Direction::Forward), all);
    let mut back = all.to_vec();
    back.reverse();
    assert_eq!(found(&doc, "alpha", at(99, 0), Direction::Backward), back);
    assert_eq!(
        found(&doc, "alpha", at(13, 13), Direction::Backward),
        [(13, 0, 5), (8, 5, 5), (5, 0, 5), (0, 0, 5)]
    );
    // Never an empty line, a rule or a border; never a heading's marks, a
    // quote's bar or a list's marker; and a table's cells one at a time. A
    // picture that can't be read is its line, found as any text: `[image: pic
    // — …]`.
    assert_eq!(
        found(&doc, "pic", at(0, 0), Direction::Forward),
        [(11, 8, 3)]
    );
    for pattern in ["^$", "#", "│", "•", "─", "Tea3"] {
        assert_eq!(
            found(&doc, pattern, at(0, 0), Direction::Forward),
            [],
            "{pattern}"
        );
        assert_eq!(
            found(&doc, pattern, at(99, 0), Direction::Backward),
            [],
            "{pattern}"
        );
    }
}

/// A store that is still taking bytes in.
struct Arriving(MemStore);

impl ByteStore for Arriving {
    fn len(&self) -> u64 {
        self.0.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_at(offset, buf)
    }
    fn refresh(&self) -> io::Result<Refresh> {
        self.0.refresh()
    }
    fn is_complete(&self) -> bool {
        false
    }
}

#[test]
fn a_page_opens_from_a_file_or_once_a_stream_is_all_in() {
    let format = HtmlFormat::new(settings());
    let cx = OpenCx::default();
    let html = b"<!doctype html><title>Piped</title><p>From a pipe, <a \
                 href=\"x.html\">x</a>.</p>";
    let stream = |store: Arc<dyn ByteStore>| Input::Stream {
        store,
        name: "stdin".to_owned(),
        hint: None,
    };
    let arriving = Arc::new(Arriving(MemStore::new(html.to_vec())));
    assert!(matches!(
        format.open(stream(arriving), &cx),
        Err(OpenError::NoFormat)
    ));
    let doc = format
        .open(stream(Arc::new(MemStore::new(html.to_vec()))), &cx)
        .unwrap();
    assert_eq!(texts(&*doc), ["From a pipe, x."]);
    // Its links lead into the working folder.
    let block = doc.block(BlockId(0));
    let line = block.as_line().unwrap();
    let link = line.spans().iter().find_map(|s| s.extras.link).unwrap();
    let here = std::env::current_dir().unwrap();
    assert_eq!(
        line.link_target(link),
        Some(format!("file://{}/x.html", here.display()).as_str())
    );
    // A file that isn't there.
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.html");
    assert!(matches!(
        format.open(Input::File(missing.clone()), &cx),
        Err(OpenError::Io { path, .. }) if path == missing
    ));
    // Too large to show as a page, told apart from a damaged one: longer than
    // the most, or marked up so densely that its blocks would hold more than
    // planned. A page of text within the same plan opens.
    let too_large =
        |opened: Result<Arc<dyn Document>, OpenError>| match opened {
            Err(OpenError::TooLarge(reason)) => {
                assert_eq!(reason, "too large to show as a page")
            }
            Err(other) => panic!("{other:?}"),
            Ok(_) => panic!("a page past the most opened"),
        };
    let huge = dir.path().join("huge.html");
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(MAX_PAGE_BYTES + 1)
        .unwrap();
    too_large(format.open(Input::File(huge.clone()), &cx));
    let planned = HtmlFormat::new(settings()).with_memory(64 << 20);
    let dense = dir.path().join("dense.html");
    std::fs::write(&dense, "<p>x".repeat(1 << 20)).unwrap();
    too_large(planned.open(Input::File(dense), &cx));
    let lines = dir.path().join("lines.html");
    std::fs::write(&lines, format!("<pre>{}</pre>", "x\n".repeat(2 << 20)))
        .unwrap();
    too_large(planned.open(Input::File(lines), &cx));
    let prose = dir.path().join("prose.html");
    let paragraph =
        format!("<p>{}</p>\n", "Words of a paragraph, ".repeat(40));
    std::fs::write(&prose, paragraph.repeat((4 << 20) / paragraph.len()))
        .unwrap();
    assert!(planned.open(Input::File(prose), &cx).is_ok());
}
