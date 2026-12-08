//! Pages parsed into few's own tree: no page, however deep or broken,
//! overflows the stack, takes more than linear time or panics, and none puts
//! a control character in what few shows.

mod work;

use std::path::Path;
use std::time::Duration;

use encoding_rs::UTF_8;
use few_doc::{Document, LineNumber};
use few_fmt_html::{
    Charset, HtmlDocument, HtmlSettings, MAX_DEPTH, NodeId, NodeKind, Tree,
    parse_html, parse_xhtml,
};
use proptest::prelude::*;
use work::cpu_time;

/// The elements whose text never shows. (A template's contents are no
/// children of it.)
const HIDDEN: &[&str] = &["head", "title", "script", "style"];

/// `bytes` parsed as an HTML page, decoded as `Charset` decides.
fn html(bytes: &[u8]) -> Tree {
    parse_html(bytes, Charset::find(bytes).0)
}

fn xhtml(bytes: &[u8]) -> Tree {
    parse_xhtml(bytes, Charset::find(bytes).0)
}

/// The nodes under `node`, in document order, walked without recursion.
fn under(tree: &Tree, node: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack: Vec<NodeId> = tree.children(node).collect();
    stack.reverse();
    while let Some(n) = stack.pop() {
        out.push(n);
        let mut children: Vec<NodeId> = tree.children(n).collect();
        children.reverse();
        stack.extend(children);
    }
    out
}

/// The text a page shows: its text nodes in order, leaving out what is under
/// an element that never shows.
fn visible(tree: &Tree) -> String {
    let mut out = String::new();
    let mut stack = vec![tree.document()];
    while let Some(n) = stack.pop() {
        match tree.kind(n) {
            NodeKind::Text => out.push_str(tree.text(n).unwrap()),
            NodeKind::Element
                if HIDDEN.iter().any(|h| tree.local_name(n) == Some(h)) => {}
            _ => {
                let mut children: Vec<NodeId> = tree.children(n).collect();
                children.reverse();
                stack.extend(children);
            }
        }
    }
    out
}

/// How many elements nest from the document down through each one's last
/// element, and the text the page shows.
fn last_chain(tree: &Tree) -> (usize, String) {
    let (mut n, mut elements) = (tree.document(), 0);
    while let Some(child) = tree
        .children_back(n)
        .find(|&c| tree.kind(c) == NodeKind::Element)
    {
        elements += 1;
        n = child;
    }
    (elements, visible(tree))
}

#[test]
fn hostile_pages_parse_in_linear_time_within_the_depth_bound() {
    // Pages nesting a hundred thousand deep, which both parsers would take a
    // time quadratic in to read (their stack of open elements scanned on many
    // tags): nested blocks, formatting left open and closed by end tags
    // matching nothing, and XHTML.
    let n = 100_000;
    let pages = [
        (
            "html",
            format!("{}deep{}", "<div>".repeat(n), "</div>".repeat(n)),
        ),
        (
            "html",
            format!("{}deep{}", "<b>".repeat(n), "</i>".repeat(n)),
        ),
        (
            "html",
            format!("{}deep{}", "<ul><li>".repeat(n), "</li></ul>".repeat(n)),
        ),
        (
            "xhtml",
            format!("{}deep{}", "<div>".repeat(n), "</div>".repeat(n)),
        ),
        (
            "xhtml",
            format!("{}deep{}", "<div>".repeat(n), "</b>".repeat(n)),
        ),
        (
            "html",
            format!(
                "{}deep{}",
                "<table><tr><td>".repeat(n),
                "</td></tr></table>".repeat(n)
            ),
        ),
    ];
    for (parser, page) in pages {
        let started = cpu_time();
        let tree = if parser == "html" {
            html(page.as_bytes())
        } else {
            xhtml(page.as_bytes())
        };
        let took = cpu_time() - started;
        // Nested no deeper than the bound; what lies deeper is in its deepest
        // element.
        let (depth, text) = last_chain(&tree);
        assert_eq!(depth, usize::from(MAX_DEPTH), "{parser} {}", &page[..12]);
        assert_eq!(text, "deep");
        // Dropped without recursion too.
        drop(tree);
        // Linear: a quadratic parse of these takes minutes of work. The work
        // is the thread's CPU time, which a busy machine doesn't stretch as
        // it does the clock's.
        assert!(
            took < Duration::from_secs(30),
            "{parser} {}: {took:?} of work",
            &page[..12]
        );
    }
    // Elements right at the bound are kept, however many.
    let at_bound = usize::from(MAX_DEPTH) - 3;
    let page =
        format!("{}{}", "<div>".repeat(at_bound), "<div>x</div>".repeat(n));
    let started = cpu_time();
    let tree = html(page.as_bytes());
    assert!(cpu_time() - started < Duration::from_secs(30));
    let deepest = under(&tree, tree.document())
        .into_iter()
        .filter(|&d| tree.local_name(d) == Some("div"))
        .nth(at_bound - 1)
        .unwrap();
    assert_eq!(tree.children(deepest).count(), n);
    assert_eq!(last_chain(&tree), (usize::from(MAX_DEPTH), "x".repeat(n)));
    // A paragraph of ten megabytes is cut into blocks of at most 64 KiB
    // between its words, each after the first a later part of its line.
    let long = "a word ".repeat((10 << 20) / 7);
    let page = format!("<p>{long}</p>");
    let doc =
        HtmlDocument::lower(page.as_bytes(), None, &HtmlSettings::default())
            .unwrap();
    let mut joined = String::new();
    let mut at = doc.first();
    while let Some(id) = at {
        let block = doc.block(id);
        let text = block.as_line().unwrap().text();
        assert!(text.len() <= 64 << 10, "a block of {} bytes", text.len());
        assert!(
            joined.is_empty() || joined.ends_with(' '),
            "cut inside a word"
        );
        joined.push_str(text);
        let first = id == doc.first().unwrap();
        assert_eq!(
            (doc.line_number(id), doc.line_holding(id)),
            (
                if first {
                    LineNumber::Known(1)
                } else {
                    LineNumber::NotApplicable
                },
                LineNumber::Known(1)
            )
        );
        at = doc.next(id);
    }
    assert_eq!(joined, long.trim_end());
}

/// Every node's links agree: each child's parent is the node it is listed
/// under, siblings link both ways, and no node is listed twice.
fn well_formed(tree: &Tree) -> Result<(), TestCaseError> {
    let mut seen = vec![false; tree.len()];
    let mut stack = vec![tree.document()];
    while let Some(n) = stack.pop() {
        prop_assert!(!seen[n.index()], "listed twice");
        seen[n.index()] = true;
        let children: Vec<NodeId> = tree.children(n).collect();
        let mut back: Vec<NodeId> = tree.children_back(n).collect();
        back.reverse();
        prop_assert_eq!(&children, &back);
        for &c in &children {
            prop_assert_eq!(tree.parent(c), Some(n));
            if tree.kind(c) == NodeKind::Text {
                prop_assert!(tree.text(c).is_some());
            }
        }
        stack.extend(children);
    }
    Ok(())
}

/// Pieces of markup, good and broken.
fn piece() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "<div>",
        "</div>",
        "<p>",
        "</p>",
        "<b>",
        "</b>",
        "<i>",
        "</i>",
        "<table>",
        "<tr>",
        "<td>",
        "</td>",
        "</table>",
        "<svg>",
        "<circle r=\"1\"/>",
        "</svg>",
        "<math>",
        "<mi>x</mi>",
        "<template>",
        "</template>",
        "<select>",
        "<option>",
        "<script>",
        "</script>",
        "<title/>",
        "<!--",
        "-->",
        "&amp;",
        "&bogus;",
        "text",
        " ",
        "\n",
        "<",
        ">",
        "\"",
        "<?xml version=\"1.0\"?>",
        "<html xmlns=\"http://www.w3.org/1999/xhtml\">",
        "<a href=x>",
        "<br/>",
        "<![CDATA[",
        "]]>",
        "<!DOCTYPE html>",
        "\0",
        "\u{FEFF}",
        "é",
    ])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn any_bytes_parse_and_open(
        bytes in prop::collection::vec(any::<u8>(), 0..600),
        pieces in prop::collection::vec(piece(), 0..80),
    ) {
        let markup = pieces.concat();
        for input in [bytes.as_slice(), markup.as_bytes()] {
            let (encoding, _) = Charset::find(input);
            well_formed(&parse_html(input, encoding))?;
            well_formed(&parse_xhtml(input, encoding))?;
            well_formed(&parse_html(input, UTF_8))?;
            // Opened as few opens a page, as HTML and as XHTML: no control
            // character of it reaches a block (a tab may stay, a cell's lines
            // are apart).
            for path in [None, Some(Path::new("page.xhtml"))] {
                let doc = HtmlDocument::lower(
                    input,
                    path,
                    &HtmlSettings::default(),
                )
                .unwrap();
                let mut at = doc.first();
                while let Some(id) = at {
                    let block = doc.block(id);
                    let text = match block.as_table_row() {
                        Some(row) => row.text().to_owned(),
                        None => {
                            block.as_line().map_or_else(String::new, |l| {
                                l.text().to_owned()
                            })
                        }
                    };
                    prop_assert!(
                        !text.chars().any(|c| c.is_control()
                            && c != '\t'
                            && c != '\n'),
                        "{:?}",
                        text
                    );
                    at = doc.next(id);
                }
            }
        }
    }
}

/// The elements of `tree` with how deep each lies (the document's children 1
/// deep).
fn depths(tree: &Tree) -> Vec<(NodeId, usize)> {
    let mut out = Vec::new();
    let mut stack = vec![(tree.document(), 0)];
    while let Some((n, depth)) = stack.pop() {
        if tree.kind(n) == NodeKind::Element {
            out.push((n, depth));
        }
        stack.extend(tree.children(n).map(|c| (c, depth + 1)));
    }
    out
}

/// A piece of a page that nests: blocks, inline elements and list items, open
/// or closed, and words numbered so each shows once.
fn nesting() -> impl Strategy<Value = String> {
    prop_oneof![
        prop::sample::select(vec![
            "<div>",
            "</div>",
            "<p>",
            "</p>",
            "<span>",
            "</span>",
            "<b>",
            "</b>",
            "<i>",
            "</i>",
            "<ul>",
            "</ul>",
            "<li>",
            "</li>",
            "<blockquote>",
            "</blockquote>",
            "<section>",
        ])
        .prop_map(str::to_owned),
        (0u32..1000).prop_map(|n| format!("w{n} ")),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_page_nesting_past_the_bound_keeps_its_text_in_order(
        open in 100usize..300,
        rest in prop::collection::vec(nesting(), 0..200),
        xml in any::<bool>(),
    ) {
        let page = format!("{}{}", "<div>".repeat(open), rest.concat());
        let tree = if xml {
            xhtml(page.as_bytes())
        } else {
            html(page.as_bytes())
        };
        well_formed(&tree)?;
        let deepest =
            depths(&tree).into_iter().map(|(_, d)| d).max().unwrap_or(0);
        prop_assert!(deepest <= usize::from(MAX_DEPTH), "{} deep", deepest);
        // Every word, in the order written.
        let words: String = rest
            .iter()
            .filter(|p| !p.starts_with('<'))
            .map(String::as_str)
            .collect();
        prop_assert_eq!(visible(&tree), words);
    }
}
