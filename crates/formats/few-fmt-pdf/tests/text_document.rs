//! A PDF's text as a document: each page a rule, then its paragraphs; a
//! placeholder until a page is read; numbered by page; searched page by page;
//! and the facet that maps its places to heights on the pages and back.

mod common;

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use few_doc::{
    Anchor, Block, BlockId, Cancel, CaseMode, Direction, Document, Flow,
    LineNumber, Match, Notify, PageRect, Progress, Query, UnitPlace,
};
use few_fmt_pdf::test_support::{Face, PdfBuilder};
use few_fmt_pdf::{PdfFile, PdfTextDocument};
use proptest::prelude::*;
use ratatui_core::style::Modifier;

use common::opened;

const LETTER: (f32, f32) = (612.0, 792.0);
const WAIT: Duration = Duration::from_secs(30);

/// The text view's block `k` of page `page`.
fn id(page: u64, k: u64) -> BlockId {
    BlockId(page << 32 | k)
}

/// The text view's empty line over the rule of the page after `page`: page
/// `page`'s last block, whatever it says.
fn over_rule(page: u64) -> BlockId {
    id(page, u64::from(u32::MAX))
}

/// Block `id`'s text, and whether all of it is dim.
fn shown(doc: &dyn Document, id: BlockId) -> (String, bool) {
    let block = doc.block(id);
    let Block::Line(line) = &*block else {
        panic!("{id:?} is no line: {block:?}");
    };
    let dim = !line.spans().is_empty()
        && line
            .spans()
            .iter()
            .all(|span| span.style.add_modifier.contains(Modifier::DIM));
    (line.text().to_owned(), dim)
}

/// A PDF whose page `n` says each of `pages[n]` as a paragraph of one line,
/// 30 pt apart, their sizes taking turns (10 pt, 13 pt), which tells them
/// apart, the larger in italic as a quotation would be, which tells it is no
/// heading: in the text view, a blank line between each two.
fn paged(pages: &[&[&str]]) -> Arc<PdfFile> {
    let mut builder = PdfBuilder::new();
    for paragraphs in pages {
        builder = builder.page(LETTER.0, LETTER.1);
        for (n, text) in paragraphs.iter().enumerate() {
            let y = 600.0 - 30.0 * n as f32;
            builder = if n % 2 == 0 {
                builder.text(72.0, y, 10.0, text)
            } else {
                builder.text_in(Face::Italic, 72.0, y, 13.0, text)
            };
        }
    }
    opened(builder.build())
}

/// Every page of `file` read and kept.
fn read_all(file: &Arc<PdfFile>) {
    for n in 0..file.count() {
        file.text().read(file, n, true);
    }
}

/// The ids met walking `doc` from `start` with `step`.
fn walk(
    start: Option<BlockId>,
    step: impl Fn(BlockId) -> Option<BlockId>,
) -> Vec<BlockId> {
    std::iter::successors(start, |&id| step(id)).collect()
}

#[test]
fn each_page_starts_with_its_rule_then_its_paragraphs() {
    let file = paged(&[&["first words", "more of them"], &["page two"]]);
    read_all(&file);
    let doc = PdfTextDocument::new(Arc::clone(&file));

    let ids = [
        id(0, 0),
        id(0, 1),
        id(0, 2),
        id(0, 3),
        id(0, 4),
        over_rule(0),
        id(1, 0),
        id(1, 1),
        id(1, 2),
    ];
    assert_eq!(walk(doc.first(), |id| doc.next(id)), ids);
    let mut back = ids;
    back.reverse();
    assert_eq!(walk(doc.last(), |id| doc.prev(id)), back);
    let texts: Vec<(String, bool)> =
        ids.iter().map(|&id| shown(&doc, id)).collect();
    assert_eq!(
        texts,
        [
            ("── page 1 ──".to_owned(), true),
            (String::new(), false),
            ("first words".to_owned(), false),
            (String::new(), false),
            ("more of them".to_owned(), false),
            (String::new(), false),
            ("── page 2 ──".to_owned(), true),
            (String::new(), false),
            ("page two".to_owned(), false),
        ]
    );
    assert!(doc.is_complete());
    assert_eq!(doc.byte_at(Anchor::start(id(0, 1))), None);
}

/// Starts `doc`'s work beside the viewer, telling what it reports to the
/// receiver given back.
fn started(
    doc: &dyn Document,
) -> (few_doc::Background, mpsc::Receiver<Progress>) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let notify: Notify = Arc::new(move |progress| {
        let _ = tx.lock().unwrap().send(progress);
    });
    (doc.start_background(notify).expect("work to do"), rx)
}

#[test]
fn an_unread_page_shows_a_placeholder_until_its_text_comes() {
    let file =
        paged(&[&["page one"], &["two words", "and more"], &["three"]]);
    let doc = PdfTextDocument::new(Arc::clone(&file));

    // Not read yet: its rule, then a placeholder.
    assert_eq!(shown(&doc, id(1, 0)), ("── page 2 ──".to_owned(), true));
    assert_eq!(shown(&doc, id(1, 2)), ("…".to_owned(), true));
    assert_eq!(doc.next(id(1, 2)), Some(over_rule(1)));

    let (worker, told) = started(&doc);
    assert_eq!(told.recv_timeout(WAIT), Ok(Progress::Started));
    // The page handed out comes, and the view is told which blocks are new.
    let remade = id(1, 0).0..id(2, 0).0;
    assert_eq!(
        told.recv_timeout(WAIT),
        Ok(Progress::Remade {
            blocks: remade.clone()
        })
    );
    // Its blocks stay as they were until the viewer takes the news in, so
    // what it laid out still holds when it hears.
    assert_eq!(file.text().cached(1).map(|p| p.blocks().len()), Some(3));
    assert_eq!(shown(&doc, id(1, 2)), ("…".to_owned(), true));
    assert_eq!(doc.next(id(1, 2)), Some(over_rule(1)));
    doc.take_remade(remade);
    assert_eq!(shown(&doc, id(1, 2)), ("two words".to_owned(), false));
    assert_eq!(shown(&doc, id(1, 4)), ("and more".to_owned(), false));
    assert_eq!(doc.next(id(1, 2)), Some(id(1, 3)));
    assert_eq!(doc.next(id(1, 4)), Some(over_rule(1)));
    drop(worker);
}

#[test]
fn a_page_whose_text_fails_says_why_in_its_place() {
    let file = paged(&[&["fine"], &["broken"]]);
    file.when_reading_text(|page| assert_ne!(page, 1, "reading page 1"));
    read_all(&file);
    let doc = PdfTextDocument::new(Arc::clone(&file));

    assert_eq!(
        shown(&doc, id(1, 2)),
        ("its text could not be read".to_owned(), true)
    );
    assert_eq!(doc.next(id(1, 2)), None);
}

/// Every match of `q` from `from` going `dir`, as `doc` finds them.
fn found(
    doc: &dyn Document,
    q: &Query,
    from: Anchor,
    dir: Direction,
) -> Vec<Match> {
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut hits = Vec::new();
    doc.search(q, from, dir, &cancel, &mut |m| {
        hits.push(m);
        Flow::Continue
    });
    hits
}

/// Every block of `doc`, in order, with its text: what a reader would search
/// through.
fn blocks_of(doc: &dyn Document) -> Vec<(BlockId, String)> {
    walk(doc.first(), |id| doc.next(id))
        .into_iter()
        .map(|id| (id, shown(doc, id).0))
        .collect()
}

/// The matches of `q` from `from` going `dir` in `blocks`, found the plain
/// way.
fn model(
    blocks: &[(BlockId, String)],
    q: &Query,
    from: Anchor,
    dir: Direction,
) -> Vec<Match> {
    let mut hits = Vec::new();
    for (id, text) in blocks {
        let start = if *id == from.block {
            from.offset as usize
        } else {
            0
        };
        let mut at = start.min(text.len());
        while let Some(m) = q.regex().find_at(text, at) {
            hits.push(Match {
                anchor: Anchor {
                    block: *id,
                    offset: m.start() as u32,
                },
                len: m.len() as u32,
            });
            at = if m.is_empty() { m.end() + 1 } else { m.end() };
            if at > text.len() {
                break;
            }
        }
    }
    match dir {
        Direction::Forward => hits.retain(|m| m.anchor >= from),
        Direction::Backward => {
            let mut all = Vec::new();
            for (id, text) in blocks {
                for m in q.regex().find_iter(text) {
                    all.push(Match {
                        anchor: Anchor {
                            block: *id,
                            offset: m.start() as u32,
                        },
                        len: m.len() as u32,
                    });
                }
            }
            all.retain(|m| m.anchor < from);
            all.reverse();
            return all;
        }
    }
    hits
}

const WORDS: [&str; 6] = ["owl", "fox", "owlet", "page", "cat", "fox owl"];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn search_finds_text_across_pages_both_ways(
        pages in proptest::collection::vec(
            proptest::collection::vec(
                proptest::sample::select(&WORDS[..]),
                1..4,
            ),
            1..5,
        ),
        query in proptest::sample::select(
            &["owl", "fox", "page 2", "o", "x o"][..],
        ),
        from in (0u64..6, 0u64..5, 0u32..12),
        forward in any::<bool>(),
    ) {
        let pages: Vec<Vec<&str>> = pages;
        let refs: Vec<&[&str]> = pages.iter().map(Vec::as_slice).collect();
        let file = paged(&refs);
        read_all(&file);
        let doc = PdfTextDocument::new(Arc::clone(&file));
        let q = Query::new(query, CaseMode::Sensitive).unwrap();
        let from = Anchor {
            block: id(from.0, from.1),
            offset: from.2,
        };
        let dir = if forward {
            Direction::Forward
        } else {
            Direction::Backward
        };

        let blocks = blocks_of(&doc);
        prop_assert_eq!(
            found(&doc, &q, from, dir),
            model(&blocks, &q, from, dir)
        );
    }
}

#[test]
fn search_reads_pages_not_read_yet_and_keeps_those_it_finds_in() {
    let file =
        paged(&[&["nothing"], &["the owl"], &["nothing"], &["nothing"]]);
    let doc = PdfTextDocument::new(Arc::clone(&file));
    let q = Query::new("owl", CaseMode::Sensitive).unwrap();

    let owl = Match {
        anchor: Anchor {
            block: id(1, 2),
            offset: 4,
        },
        len: 3,
    };
    // Gone through to the end, as a count goes: nothing kept, so no page a
    // view shows is pushed out of what is kept.
    let hits = found(&doc, &q, Anchor::start(id(0, 0)), Direction::Forward);
    assert_eq!(hits, [owl]);
    assert!((0..4).all(|n| file.text().cached(n).is_none()));
    // Stopped at, as a find stops: the page with the hit is kept for the view
    // to land on; the others aren't.
    assert_eq!(first_found(&doc, &q), Some(owl));
    assert!(file.text().cached(1).is_some());
    assert!([0, 2, 3].iter().all(|&n| file.text().cached(n).is_none()));
}

/// The first match of `q` from the start, stopped at as a find stops.
fn first_found(doc: &dyn Document, q: &Query) -> Option<Match> {
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut hit = None;
    let first = Anchor::start(doc.first()?);
    doc.search(q, first, Direction::Forward, &cancel, &mut |m| {
        hit = Some(m);
        Flow::Stop
    });
    hit
}

#[test]
fn pages_are_numbered_at_their_rules() {
    let file = paged(&[&["a", "b"], &["c"], &["d", "e", "f"], &["g"]]);
    read_all(&file);
    let doc = PdfTextDocument::new(Arc::clone(&file));

    assert_eq!(doc.total_lines(), Some(4));
    for page in 0..4 {
        assert_eq!(doc.line_number(id(page, 0)), LineNumber::Known(page + 1));
        assert_eq!(doc.block_for_line(page + 1), Some(id(page, 0)));
        assert_eq!(
            doc.line_holding(id(page, 1)),
            LineNumber::Known(page + 1)
        );
    }
    assert_eq!(doc.line_number(id(2, 2)), LineNumber::NotApplicable);
    assert_eq!(doc.block_for_line(0), None);
    assert_eq!(doc.block_for_line(5), None);
    // A fraction is the page's share, and the block's share of its page: the
    // end of the book is in its last block.
    assert_eq!(doc.seek_fraction(0.0), Some(id(0, 0)));
    assert_eq!(doc.seek_fraction(0.5), Some(id(2, 0)));
    assert_eq!(doc.seek_fraction(1.0), Some(id(3, 2)));
    assert_eq!(doc.fraction(id(2, 2)), (2.0 + 3.0 / 8.0) / 4.0);
    assert_eq!(doc.fraction(id(3, 2)), 1.0);
    let all = walk(doc.first(), |id| doc.next(id));
    let fractions: Vec<f64> =
        all.iter().map(|&id| doc.fraction(id)).collect();
    assert!(
        fractions.windows(2).all(|pair| pair[0] < pair[1]),
        "{fractions:?}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn a_place_goes_to_the_first_line_at_or_below_and_comes_back_above_none(
        // Baselines a multiple of 15 pt down: lines apart, never one.
        steps in proptest::collection::btree_set(3u32..50, 1..12),
        y in 0.0f32..1.0,
    ) {
        let baselines: Vec<u32> =
            steps.iter().map(|step| step * 15).collect();
        let mut builder = PdfBuilder::new().page(LETTER.0, LETTER.1);
        for down in &baselines {
            builder = builder.text(
                72.0,
                792.0 - *down as f32,
                10.0,
                &format!("at {down}"),
            );
        }
        let file = opened(builder.build());
        let doc = PdfTextDocument::new(Arc::clone(&file));
        let pages = doc.book().unwrap();

        let anchor = pages.text_at(UnitPlace { unit: 0, y }, WAIT);
        let back = pages.place_of(anchor);
        // Each line's top as a fraction of the page.
        let tops: Vec<f32> = baselines
            .iter()
            .map(|down| (*down as f32 - 8.0) / 792.0)
            .collect();
        if anchor.block == id(1, 0) || tops.iter().all(|top| *top < y - 0.002)
        {
            // Below every line: past the page.
            prop_assert!(tops.iter().all(|top| *top < y - 0.002));
        } else {
            prop_assert_eq!(back.unit, 0);
            prop_assert!(back.y >= y - 0.002, "{back:?} above {y}");
            // No line lies between the place and the line found.
            prop_assert!(
                !tops
                    .iter()
                    .any(|top| *top >= y - 0.002 && *top < back.y - 1e-4)
            );
        }
    }
}

#[test]
fn a_hits_boxes_cover_its_characters_on_each_line() {
    // One paragraph of two lines: "the quick" over "brown fox".
    let file = opened(
        PdfBuilder::new()
            .page(LETTER.0, LETTER.1)
            .text(100.0, 700.0, 10.0, "the quick")
            .text(100.0, 688.0, 10.0, "brown fox")
            .build(),
    );
    file.text().read(&file, 0, true);
    let doc = PdfTextDocument::new(Arc::clone(&file));
    let pages = doc.book().unwrap();
    assert_eq!(shown(&doc, id(0, 2)).0, "the quick brown fox");

    let boxes = |offset: u32, len: u32| {
        pages.boxes(Match {
            anchor: Anchor {
                block: id(0, 2),
                offset,
            },
            len,
        })
    };
    // "quick" alone: one box on the first line, from its q to its k.
    let quick = boxes(4, 5);
    assert_eq!(quick.len(), 1);
    let PageRect { x0, y0, x1, y1 } = quick[0];
    // Helvetica at 10 pt: "the " is 16.68 pt, "quick" 23.34 pt; the line's
    // baseline is 92 pt down, so its top is 84 and its bottom 94.
    assert!((x0 - 116.68 / 612.0).abs() < 1e-3, "{x0}");
    assert!((x1 - 140.02 / 612.0).abs() < 1e-3, "{x1}");
    assert!(
        (y0 - 84.0 / 792.0).abs() < 1e-3 && (y1 - 94.0 / 792.0).abs() < 1e-3
    );
    // "quick brown" runs on: a box on each line.
    let across = boxes(4, 11);
    assert_eq!(across.len(), 2);
    assert!(across[0].y1 <= across[1].y0 + 1e-6);
    assert!((across[1].x0 - 100.0 / 612.0).abs() < 1e-3);
}
