//! Embedded content few can't play or draw (`video`, `audio`, `iframe`,
//! `embed`, `object`, `canvas`): one line saying what it is, `[video:
//! clip.mp4]`, linked to its source when it names one.

use super::forms::each_below;
use super::inline::collapsed;
use crate::tree::{NodeId, Tree};

/// The embedded element's kind, when `n` is one: its name.
pub(crate) fn kind(tree: &Tree, n: NodeId) -> Option<&'static str> {
    ["video", "audio", "iframe", "embed", "object", "canvas"]
        .into_iter()
        .find(|&kind| tree.is_html(n, kind))
}

/// What embedded element `n` of `kind` names as its source: its `src` (`data`
/// for an `object`), else its first `source` child's.
pub(crate) fn source(tree: &Tree, n: NodeId, kind: &str) -> Option<String> {
    let own = if kind == "object" {
        tree.attr(n, "data")
    } else {
        tree.attr(n, "src")
    };
    let mut src = own.map(str::to_owned);
    if src.is_none() && matches!(kind, "video" | "audio") {
        each_below(tree, n, |s| {
            if src.is_none() && tree.is_html(s, "source") {
                src = tree.attr(s, "src").map(str::to_owned);
            }
        });
    }
    src.filter(|s| !s.trim().is_empty())
}

/// The line embedded element `n` of `kind` shows: `[kind: name]`, the name
/// the last part of its source's path, else its title; `[kind]` with neither.
pub(crate) fn line(
    tree: &Tree,
    n: NodeId,
    kind: &str,
    src: Option<&str>,
) -> String {
    let named = src
        .filter(|s| !s.trim_start().to_ascii_lowercase().starts_with("data:"))
        .and_then(|s| {
            let path = s.split(['?', '#']).next().unwrap_or("");
            path.trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .map(collapsed)
        })
        .or_else(|| tree.attr(n, "title").map(collapsed))
        .filter(|name| !name.is_empty());
    match named {
        Some(name) => format!("[{kind}: {name}]"),
        None => format!("[{kind}]"),
    }
}
