//! What a PDF says of finding one's way through it: its outline's bookmarks
//! (each leading to a page and a height), its pages' labels, and the web
//! links its pages' annotations make, read within bounds whatever the file
//! holds.

mod common;

use std::sync::Arc;
use std::time::Duration;

use std::sync::atomic::AtomicU64;

use few_doc::{
    Anchor, BlockId, Cancel, CaseMode, Direction, Document, Flow, Query,
    StyledLine,
};
use few_fmt_pdf::test_support::{
    Bookmark, Dest, LabelRange, PdfBuilder, raw_pdf,
};
use few_fmt_pdf::{BlockKind, PageText, PdfFile, PdfTextDocument};
use proptest::prelude::*;

use common::{cpu_time, opened};

const LETTER: (f32, f32) = (612.0, 792.0);

/// How much work reading a hostile file may take before it counts as a hang,
/// in a debug build: the thread's CPU time, which a busy machine doesn't
/// stretch as it does the time on the clock.
const HANG: Duration = Duration::from_secs(10);

/// `pages` Letter pages, each saying which it is.
fn pages(pages: u32) -> PdfBuilder {
    let mut builder = PdfBuilder::new();
    for n in 0..pages {
        builder = builder.page(LETTER.0, LETTER.1).text(
            72.0,
            700.0,
            12.0,
            &format!("Page {n}"),
        );
    }
    builder
}

/// Each bookmark of `file`'s outline: its title, depth, page and height (to a
/// thousandth), by page, then height, then its place in the outline.
fn outline(file: &PdfFile) -> Vec<(String, u8, u32, f32)> {
    file.outline()
        .bookmarks()
        .iter()
        .map(|mark| {
            let y = (mark.y() * 1000.0).round() / 1000.0;
            (mark.title().to_owned(), mark.depth(), mark.page(), y)
        })
        .collect()
}

fn mark(title: &str, depth: u8, page: u32, y: f32) -> (String, u8, u32, f32) {
    (title.to_owned(), depth, page, y)
}

/// Each block of `page`'s text but the blank lines and rules between them,
/// with its links written `[text](target)`.
fn linked(page: &PageText) -> Vec<String> {
    page.blocks()
        .iter()
        .filter(|block| {
            !matches!(block.kind(), BlockKind::Blank | BlockKind::Rule)
        })
        .map(|block| with_links(block.block().as_line().expect("a line")))
        .collect()
}

fn with_links(line: &StyledLine) -> String {
    let mut out = String::new();
    let mut open: Option<&str> = None;
    for span in line.spans() {
        let text =
            &line.text()[span.range.start as usize..span.range.end as usize];
        let target = span.extras.link.and_then(|id| line.link_target(id));
        if target != open {
            if let Some(was) = open {
                out.push_str(&format!("]({was})"));
            }
            if target.is_some() {
                out.push('[');
            }
            open = target;
        }
        out.push_str(text);
    }
    if let Some(was) = open {
        out.push_str(&format!("]({was})"));
    }
    out
}

fn read(file: &Arc<PdfFile>, page: u32) -> Arc<PageText> {
    file.text().read(file, page, true)
}

/// A PDF of one Letter page whose outline's items are `items` (objects 5 on,
/// the first item 5), each item's text given whole, and the outline's root 4.
fn with_items(items: &[&str]) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R /Outlines 4 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>".to_vec(),
        b"<< /Type /Outlines /First 5 0 R >>".to_vec(),
    ];
    objects.extend(items.iter().map(|item| item.as_bytes().to_vec()));
    raw_pdf(&objects)
}

#[test]
fn bookmarks_lead_to_their_page_and_height_however_the_file_names_them() {
    let at = |page| Dest::Fit { page };
    let titled = |title: &[u8]| Bookmark {
        title: title.to_vec(),
        dest: at(0),
        kids: Vec::new(),
    };
    let file = opened(
        pages(3)
            .named_destination(
                "intro",
                Dest::FitH {
                    page: 1,
                    top: 396.0,
                },
            )
            .old_named_destination("old", Dest::Fit { page: 2 })
            .outline(vec![
                Bookmark::to(
                    "Xyz",
                    Dest::Xyz {
                        page: 0,
                        top: Some(692.0),
                    },
                )
                .with(vec![
                    Bookmark::to(
                        "Null top",
                        Dest::Xyz { page: 1, top: None },
                    )
                    .with(vec![Bookmark::to("Fit", at(2))]),
                    Bookmark::to(
                        "FitR",
                        Dest::FitR {
                            page: 2,
                            rect: [72.0, 100.0, 300.0, 594.0],
                        },
                    ),
                ]),
                Bookmark::to(
                    "Index",
                    Dest::PageIndex {
                        page: 1,
                        top: 198.0,
                    },
                ),
                Bookmark::to(
                    "GoTo",
                    Dest::GoTo(Box::new(Dest::Xyz {
                        page: 0,
                        top: Some(396.0),
                    })),
                ),
                // A string in the names tree, a name in the catalog's
                // dictionary, each looked for the other way too, and through
                // an action.
                Bookmark::to(
                    "String in the tree",
                    Dest::Named("intro".into()),
                ),
                Bookmark::to(
                    "Name in the dictionary",
                    Dest::OldNamed("old".into()),
                ),
                Bookmark::to(
                    "Name in the tree",
                    Dest::OldNamed("intro".into()),
                ),
                Bookmark::to(
                    "String in the dictionary",
                    Dest::Named("old".into()),
                ),
                Bookmark::to(
                    "Through GoTo",
                    Dest::GoTo(Box::new(Dest::Named("intro".into()))),
                ),
                // Leading nowhere: a name no one gives, a page the file
                // doesn't have.
                Bookmark::to("Named nowhere", Dest::Named("nowhere".into())),
                Bookmark::to("Missing", Dest::Fit { page: 9 }),
                // A title too long, and one of nothing but spaces (no
                // bookmark).
                titled("x".repeat(300).as_bytes()),
                titled(b"   "),
            ])
            .build(),
    );
    // By page, then height (from the page's top: 100, 396, 198 and 594 of 792
    // points), then their order in the outline.
    assert_eq!(
        outline(&file),
        [
            mark(&"x".repeat(256), 0, 0, 0.0),
            mark("Xyz", 0, 0, 0.126),
            mark("GoTo", 0, 0, 0.5),
            mark("Null top", 1, 1, 0.0),
            mark("String in the tree", 0, 1, 0.5),
            mark("Name in the tree", 0, 1, 0.5),
            mark("Through GoTo", 0, 1, 0.5),
            mark("Index", 0, 1, 0.75),
            mark("Fit", 2, 2, 0.0),
            mark("Name in the dictionary", 0, 2, 0.0),
            mark("String in the dictionary", 0, 2, 0.0),
            mark("FitR", 1, 2, 0.25),
        ]
    );
    let on_one: Vec<&str> =
        file.outline().on(1).iter().map(|m| m.title()).collect();
    assert_eq!(
        on_one,
        [
            "Null top",
            "String in the tree",
            "Name in the tree",
            "Through GoTo",
            "Index"
        ]
    );
    assert!(file.outline().on(7).is_empty());
}

#[test]
fn pages_are_labelled_their_own_way_and_their_rules_say_so() {
    let range = |from, style, prefix: Option<&str>, start| LabelRange {
        from,
        style,
        prefix: prefix.map(str::to_owned),
        start,
    };
    let file = opened(
        pages(14)
            .page_labels(vec![
                range(0, Some('r'), None, Some(4)),
                range(2, Some('D'), None, None),
                range(5, Some('A'), Some("A-"), None),
                range(7, None, Some("Cover"), None),
                range(8, Some('a'), None, Some(27)),
                // Numbered as the file counts its pages: no label of its own.
                range(12, Some('D'), None, Some(13)),
            ])
            .build(),
    );
    let labels: Vec<Option<String>> =
        (0..15).map(|page| file.label(page)).collect();
    let some = |label: &str| Some(label.to_owned());
    assert_eq!(
        labels,
        [
            some("iv"),
            some("v"),
            some("1"),
            some("2"),
            some("3"),
            some("A-A"),
            some("A-B"),
            some("Cover"),
            some("aa"),
            some("bb"),
            some("cc"),
            some("dd"),
            None,
            None,
            // No such page.
            None,
        ]
    );
    let doc = PdfTextDocument::new(Arc::clone(&file));
    let rule = |page: u64| {
        let block = doc.block(BlockId(page << 32));
        block.as_line().unwrap().text().to_owned()
    };
    assert_eq!(rule(1), "── page v ──");
    assert_eq!(rule(12), "── page 13 ──");
    let mut found = Vec::new();
    doc.search(
        &Query::new("page v\\b", CaseMode::Sensitive).unwrap(),
        Anchor::start(doc.first().unwrap()),
        Direction::Forward,
        &Cancel::new(Arc::new(AtomicU64::new(0))),
        &mut |m| {
            found.push(m.anchor.block.0 >> 32);
            Flow::Continue
        },
    );
    assert_eq!(found, [1]);
}

#[test]
fn web_links_link_their_words_and_other_links_stay_text() {
    // Helvetica at 12 pt: "Visit " ends at 98.0, "the site" at 136.7. On page
    // 1, quads over "end" closing the first line and "start" opening the
    // second: one link, the space joining its parts in it. Page 2 is turned.
    let mut builder = PdfBuilder::new()
        .page(LETTER.0, LETTER.1)
        .text(72.0, 400.0, 12.0, "Visit the site today")
        .uri_link([97.0, 395.0, 137.5, 412.0], "https://example.com/")
        .page(LETTER.0, LETTER.1)
        .text(72.0, 400.0, 12.0, "at the end")
        .text(72.0, 386.0, 12.0, "start here")
        .uri_link_quads(
            &[
                [108.0, 412.0, 130.0, 412.0, 108.0, 396.0, 130.0, 396.0],
                [70.0, 398.0, 99.0, 398.0, 70.0, 382.0, 99.0, 382.0],
            ],
            "https://example.org/a",
        )
        .page(LETTER.0, LETTER.1)
        .rotate(90)
        .text(72.0, 400.0, 12.0, "Visit the site today")
        .uri_link([97.0, 395.0, 137.5, 412.0], "https://example.com/");
    // Then a page each: a word, and a link of some target over it.
    let targets = [
        ("http://example.com/", true),
        ("mailto:someone@example.com", true),
        ("javascript:alert(1)", false),
        ("file:///etc/hosts", false),
        ("https://example.com/\nx", false),
    ];
    for (target, _) in targets {
        builder = builder
            .page(LETTER.0, LETTER.1)
            .text(72.0, 400.0, 12.0, "word")
            .uri_link([70.0, 390.0, 110.0, 415.0], target);
    }
    // A link to another page stays text.
    builder = builder
        .page(LETTER.0, LETTER.1)
        .text(72.0, 400.0, 12.0, "word")
        .page_link([70.0, 390.0, 110.0, 415.0], 0);
    let file = opened(builder.build());

    assert_eq!(
        linked(&read(&file, 0)),
        ["Visit [the site](https://example.com/) today"]
    );
    assert_eq!(
        linked(&read(&file, 1)),
        ["at the [end start](https://example.org/a) here"]
    );
    assert_eq!(linked(&read(&file, 2)), linked(&read(&file, 0)));
    for (page, (target, kept)) in (3..).zip(targets) {
        let want = if kept {
            format!("[word]({target})")
        } else {
            "word".to_owned()
        };
        assert_eq!(linked(&read(&file, page)), [want], "{target:?}");
    }
    assert_eq!(linked(&read(&file, 3 + targets.len() as u32)), ["word"]);
}

#[test]
fn hostile_navigation_objects_are_read_in_time_within_their_bounds() {
    let titles = |file: &PdfFile| -> Vec<String> {
        outline(file).into_iter().map(|m| m.0).collect()
    };
    // An outline whose items loop.
    let looping = with_items(&[
        "<< /Title (A) /Dest [3 0 R /Fit] /Next 6 0 R >>",
        "<< /Title (B) /Dest [3 0 R /Fit] /Next 5 0 R /First 6 0 R >>",
    ]);
    assert_eq!(titles(&opened(looping)), ["A", "B"]);

    // One 40 deep, read to its 32nd level.
    let mut deep = Bookmark::to("39", Dest::Fit { page: 0 });
    for depth in (0..39).rev() {
        deep = Bookmark::to(&depth.to_string(), Dest::Fit { page: 0 })
            .with(vec![deep]);
    }
    let file = opened(pages(1).outline(vec![deep]).build());
    let depths: Vec<u8> = outline(&file).iter().map(|m| m.1).collect();
    assert_eq!(depths, (0..32).collect::<Vec<u8>>());

    // 1 << 17 items one after another, each its own object: reading stops at
    // the items or the bytes it keeps, whichever comes first, in time.
    let count = 1 << 17;
    let items: Vec<String> = (0..count)
        .map(|n| {
            let next = if n + 1 < count {
                format!(" /Next {} 0 R", n + 6)
            } else {
                String::new()
            };
            format!("<< /Title (i{n}) /Dest [3 0 R /Fit]{next} >>")
        })
        .collect();
    let refs: Vec<&str> = items.iter().map(String::as_str).collect();
    let file = opened(with_items(&refs));
    let started = cpu_time();
    let read_in = file.outline().bookmarks().len();
    let took = cpu_time() - started;
    assert!(took < HANG, "{took:?} of work");
    assert!(read_in > 0 && read_in <= 1 << 16, "{read_in} read");

    // Labels after 1 << 17 pairs naming pages the file doesn't have, and
    // after 5,000 kids: looked for no further than their bounds, in time.
    let past: String = (0..1 << 17)
        .map(|n| format!("{} << /S /D >> ", 1_000_000 + n))
        .collect();
    let mut kids = "<< >> ".repeat(5000);
    kids.push_str("<< /Nums [0 << /S /r >>] >>");
    for labels in [
        format!("<< /Nums [{past} 0 << /S /r >>] >>"),
        format!("<< /Kids [{kids}] >>"),
    ] {
        let file = opened(raw_pdf(&[
            format!("<< /Type /Catalog /Pages 2 0 R /PageLabels {labels} >>")
                .into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] >>"
                .to_vec(),
        ]));
        let started = cpu_time();
        assert_eq!(file.label(0), None);
        let took = cpu_time() - started;
        assert!(took < HANG, "{took:?} of work");
    }

    // A page of 4,096 link annotations: 300 words in rows of ten, each under
    // a link of its own, then links over nothing. The first 256 links are
    // kept, in time.
    let mut builder = PdfBuilder::new().page(LETTER.0, LETTER.1);
    let place = |word: u32| {
        (
            72.0 + 50.0 * (word % 10) as f32,
            750.0 - 15.0 * (word / 10) as f32,
        )
    };
    for word in 0..300u32 {
        let (x, y) = place(word);
        builder = builder.text(x, y, 10.0, &format!("w{word:03}"));
    }
    for word in 0..300u32 {
        let (x, y) = place(word);
        builder = builder.uri_link(
            [x - 1.0, y - 3.0, x + 22.0, y + 9.0],
            &format!("https://example.com/{word}"),
        );
    }
    for _ in 300..4096 {
        builder = builder
            .uri_link([0.0, 0.0, 1.0, 1.0], "https://example.com/elsewhere");
    }
    let file = opened(builder.build());
    // However busy the machine, the page is never given up for time.
    file.reading_text_within(Duration::from_secs(3600));
    let started = cpu_time();
    let page = read(&file, 0);
    let took = cpu_time() - started;
    assert!(took < HANG, "{took:?} of work");
    let mut targets: Vec<String> = page
        .blocks()
        .iter()
        .flat_map(|block| {
            let line = block.block().as_line().unwrap();
            line.spans()
                .iter()
                .filter_map(|span| {
                    span.extras.link.and_then(|id| line.link_target(id))
                })
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    targets.dedup();
    let wanted: Vec<String> = (0..256)
        .map(|n| format!("https://example.com/{n}"))
        .collect();
    assert_eq!(targets, wanted);
}

/// A random object of a navigation structure: dictionaries of the keys
/// outlines, name trees, number trees and annotations use, holding references
/// among `count` objects (numbered from 4), numbers, strings, names and
/// arrays of them.
fn object(count: u32) -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        (4..4 + count).prop_map(|n| format!("{n} 0 R")),
        (-5i64..300).prop_map(|n| n.to_string()),
        Just("null".to_owned()),
        proptest::collection::vec(any::<u8>(), 0..12).prop_map(|bytes| {
            let hex: String =
                bytes.iter().map(|b| format!("{b:02X}")).collect();
            format!("<{hex}>")
        }),
        prop::sample::select(vec![
            "/Fit", "/XYZ", "/FitH", "/FitR", "/GoTo", "/URI", "/Link", "/D",
            "/r", "/R", "/a", "/A", "/x",
        ])
        .prop_map(str::to_owned),
        Just("(https://example.com/)".to_owned()),
    ];
    leaf.prop_recursive(3, 24, 6, |inner| {
        let keys = prop::sample::select(vec![
            "First",
            "Next",
            "Last",
            "Parent",
            "Count",
            "Title",
            "Dest",
            "A",
            "S",
            "D",
            "Kids",
            "Nums",
            "Names",
            "Limits",
            "URI",
            "Rect",
            "QuadPoints",
            "Subtype",
            "St",
            "P",
            "Dests",
        ]);
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..8)
                .prop_map(|items| format!("[{}]", items.join(" "))),
            proptest::collection::vec((keys, inner), 0..8).prop_map(
                |entries| {
                    let entries: Vec<String> = entries
                        .into_iter()
                        .map(|(k, v)| format!("/{k} {v}"))
                        .collect();
                    format!("<< {} >>", entries.join(" "))
                }
            ),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn navigation_reads_any_objects_without_panic_or_hang(
        objects in proptest::collection::vec(object(12), 12),
        outlines in 4u32..16,
        names in 4u32..16,
        dests in 4u32..16,
        labels in 4u32..16,
        annots in 4u32..16,
    ) {
        let mut all: Vec<Vec<u8>> = vec![
                format!(
                    "<< /Type /Catalog /Pages 2 0 R /Outlines {outlines} 0 R \
                     /Names << /Dests {names} 0 R >> /Dests {dests} 0 R \
                     /PageLabels {labels} 0 R >>"
                )
                .into_bytes(),
                b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                     /Annots {annots} 0 R \
                     /Contents 16 0 R /Resources << /Font << /F1 17 0 R >> \
                     >> >>"
                )
                .into_bytes(),
            ];
        all.extend(objects.into_iter().map(String::into_bytes));
        all.push(few_fmt_pdf::test_support::stream_object(
            "",
            b"BT /F1 12 Tf 72 700 Td (some words) Tj ET",
        ));
        all.push(
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"
                .to_vec(),
        );
        let Ok(file) = PdfFile::open(common::in_memory(raw_pdf(&all))) else {
            return Ok(());
        };
        let started = cpu_time();
        let _ = file.outline().bookmarks().len();
        let _ = file.label(0);
        let _ = file.text().read(&file, 0, false);
        let took = cpu_time() - started;
        prop_assert!(took < HANG, "{took:?} of work");
    }
}
