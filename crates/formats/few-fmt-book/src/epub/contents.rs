//! A book's contents as it lists them: its nav (EPUB 3) or its NCX (EPUB 2),
//! each entry's level, title and where it leads.

use std::collections::{HashMap, HashSet};

use few_doc::book::titled;
use few_fmt_html::{NodeId, Tree};

use super::xml::{
    children_named, elements, has_token, named, resolve, text_of,
};
use crate::shared::{LineStart, MAX_CONTENTS, first_text, line_share};

/// The deepest level a heading has.
const DEEPEST: u8 = 6;

/// An entry of a book's contents, in their own order.
#[derive(Debug)]
pub(crate) struct Listed {
    /// 1 for the top level, at most 6.
    pub(crate) level: u8,
    /// The file it leads to, by its path in the archive.
    pub(crate) path: String,
    /// The element it leads to there, by its id.
    pub(crate) fragment: Option<String>,
    pub(crate) title: Box<str>,
}

/// The entries of nav document `tree` (at `path`): its `toc` nav's, every
/// `ol` a level deeper; and the page its landmarks name as the cover's.
pub(crate) fn from_nav(
    tree: &Tree,
    path: &str,
) -> (Vec<Listed>, Option<String>) {
    let navs: Vec<NodeId> = named(tree, tree.document(), "nav").collect();
    let typed = |nav: NodeId, kind: &str| {
        tree.epub_type(nav).is_some_and(|t| has_token(t, kind))
    };
    let mut listed = Vec::new();
    if let Some(&toc) = navs.iter().find(|&&nav| typed(nav, "toc"))
        && let Some(list) = named(tree, toc, "ol").next()
    {
        // Each item with its depth, the next on top: an item's own list one
        // deeper.
        let mut items: Vec<(NodeId, u8)> =
            children_named(tree, list, "li").map(|li| (li, 1)).collect();
        items.reverse();
        while let Some((li, depth)) = items.pop() {
            if listed.len() >= MAX_CONTENTS {
                break;
            }
            let label = tree
                .children(li)
                .find(|&c| matches!(tree.local_name(c), Some("a" | "span")));
            if let Some(label) = label {
                let title = titled(&text_of(tree, label));
                let target = tree
                    .attr(label, "href")
                    .and_then(|href| resolve(path, href));
                if let Some((target, fragment)) = target
                    && !title.is_empty()
                {
                    listed.push(Listed {
                        level: depth.min(DEEPEST),
                        path: target,
                        fragment,
                        title,
                    });
                }
            }
            // Its own list next, before the items after it.
            if let Some(own) = children_named(tree, li, "ol").next() {
                let mut inner: Vec<(NodeId, u8)> =
                    children_named(tree, own, "li")
                        .map(|li| (li, depth.saturating_add(1)))
                        .collect();
                inner.reverse();
                items.extend(inner);
            }
        }
    }
    (listed, landmark_cover(tree, &navs, path))
}

/// The page a nav's landmarks name as the cover's.
fn landmark_cover(
    tree: &Tree,
    navs: &[NodeId],
    path: &str,
) -> Option<String> {
    let landmarks = navs.iter().find(|&&nav| {
        tree.epub_type(nav)
            .is_some_and(|t| has_token(t, "landmarks"))
    })?;
    elements(tree, *landmarks)
        .filter(|&e| tree.local_name(e) == Some("a"))
        .find(|&a| tree.epub_type(a).is_some_and(|t| has_token(t, "cover")))
        .and_then(|a| tree.attr(a, "href"))
        .and_then(|href| resolve(path, href))
        .map(|(path, _)| path)
}

/// The entries of NCX document `tree` (at `path`): its nav map's points,
/// every point within another a level deeper.
pub(crate) fn from_ncx(tree: &Tree, path: &str) -> Vec<Listed> {
    let mut listed = Vec::new();
    let Some(map) = named(tree, tree.document(), "navMap").next() else {
        return listed;
    };
    let mut points: Vec<(NodeId, u8)> = children_named(tree, map, "navPoint")
        .map(|point| (point, 1))
        .collect();
    points.reverse();
    while let Some((point, depth)) = points.pop() {
        if listed.len() >= MAX_CONTENTS {
            break;
        }
        let title = children_named(tree, point, "navLabel")
            .next()
            .and_then(|label| children_named(tree, label, "text").next())
            .map(|text| titled(&text_of(tree, text)))
            .unwrap_or_default();
        let target = children_named(tree, point, "content")
            .next()
            .and_then(|content| tree.attr(content, "src"))
            .and_then(|src| resolve(path, src));
        if let Some((target, fragment)) = target
            && !title.is_empty()
        {
            listed.push(Listed {
                level: depth.min(DEEPEST),
                path: target,
                fragment,
                title,
            });
        }
        let mut inner: Vec<(NodeId, u8)> =
            children_named(tree, point, "navPoint")
                .map(|p| (p, depth.saturating_add(1)))
                .collect();
        inner.reverse();
        points.extend(inner);
    }
    listed
}

/// Where an element a contents entry leads to is in its part.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fragment {
    /// The share of the part's source before the line holding its `id`, as a
    /// part's blocks are placed.
    pub(crate) share: f32,
    /// Whether it comes before any text of the part's body: an entry leading
    /// there leads to the part's top.
    pub(crate) top: bool,
}

/// Where the elements `wanted` names are in `source`, a part's bytes: each
/// id's first `id="…"` or `id='…'` attribute (after white space), the source
/// read once whatever is wanted. Ids not there are left out.
pub(crate) fn fragments<'a>(
    source: &[u8],
    wanted: &HashSet<&'a str>,
) -> HashMap<&'a str, Fragment> {
    let mut found = HashMap::new();
    if source.is_empty() || wanted.is_empty() {
        return found;
    }
    let text = first_text(source);
    let attribute = memchr::memmem::Finder::new(b"id=");
    // The start of the line holding the last id found, and how far it was
    // looked for.
    let mut line = LineStart::default();
    let mut from = 0;
    while let Some(i) = attribute.find(&source[from..]) {
        let at = from + i;
        from = at + 3;
        let quote = source.get(from).copied();
        if at == 0
            || !source[at - 1].is_ascii_whitespace()
            || !matches!(quote, Some(b'"' | b'\''))
        {
            continue;
        }
        let Some(len) =
            memchr::memchr(quote.expect("a quote"), &source[from + 1..])
        else {
            break;
        };
        let value = &source[from + 1..from + 1 + len];
        // Past the value: an `id=` within it is no attribute.
        from += len + 2;
        let Some(&id) = std::str::from_utf8(value)
            .ok()
            .and_then(|id| wanted.get(id))
        else {
            continue;
        };
        if found.contains_key(id) {
            continue;
        }
        let share = line_share(source, at, &mut line);
        found.insert(
            id,
            Fragment {
                share,
                top: at < text,
            },
        );
        if found.len() == wanted.len() {
            break;
        }
    }
    found
}
