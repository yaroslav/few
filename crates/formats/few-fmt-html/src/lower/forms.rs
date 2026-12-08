//! A form's controls as text, as w3m shows them: `[Search]` for a button,
//! `[value____]` for a text field, `[ ]`/`[x]` and `( )`/`(•)` for check
//! boxes and radio buttons, a `select`'s chosen option as `[option ▾]`.

use few_doc::cell_width;

use super::inline::collapsed;
use crate::tree::{NodeId, NodeKind, Tree};

/// The columns a text field shows at least, its value padded with `_`.
const FIELD_COLS: usize = 10;

/// What an `input` shows, or `None` for one that shows nothing
/// (`type="hidden"`).
pub(crate) fn input(tree: &Tree, n: NodeId) -> Option<String> {
    let kind = tree
        .attr(n, "type")
        .map(|t| t.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let value = tree.attr(n, "value").map(collapsed);
    let button = |default: &str| {
        let label = value.clone().filter(|v| !v.is_empty());
        format!("[{}]", label.as_deref().unwrap_or(default))
    };
    Some(match kind.as_str() {
        "hidden" => return None,
        "checkbox" if tree.attr(n, "checked").is_some() => "[x]".to_owned(),
        "checkbox" => "[ ]".to_owned(),
        "radio" if tree.attr(n, "checked").is_some() => "(•)".to_owned(),
        "radio" => "( )".to_owned(),
        "submit" => button("Submit"),
        "reset" => button("Reset"),
        "button" => button(" "),
        "image" => {
            let alt =
                tree.attr(n, "alt").map(collapsed).filter(|a| !a.is_empty());
            match alt {
                Some(alt) => format!("[{alt}]"),
                None => button("Submit"),
            }
        }
        "file" => "[Choose a file]".to_owned(),
        "password" => {
            let hidden =
                "*".repeat(value.as_deref().map_or(0, |v| v.chars().count()));
            field(&hidden)
        }
        _ => field(value.as_deref().unwrap_or("")),
    })
}

/// A text field holding `value`: `[value____]`.
fn field(value: &str) -> String {
    let pad = FIELD_COLS.saturating_sub(cell_width(value));
    format!("[{value}{}]", "_".repeat(pad))
}

/// What a `select` shows: its chosen option (the first marked `selected`,
/// else its first), `[option ▾]`.
pub(crate) fn select(tree: &Tree, n: NodeId) -> String {
    let mut first = None;
    let mut chosen = None;
    each_below(tree, n, |o| {
        if tree.is_html(o, "option") {
            first.get_or_insert(o);
            if chosen.is_none() && tree.attr(o, "selected").is_some() {
                chosen = Some(o);
            }
        }
    });
    let label = chosen.or(first).map_or_else(String::new, |o| {
        let mut text = String::new();
        each_below(tree, o, |t| text.push_str(tree.text(t).unwrap_or("")));
        collapsed(&text)
    });
    format!("[{label} ▾]")
}

/// Calls `each` for every node below `n`, in order, without recursing.
pub(crate) fn each_below(
    tree: &Tree,
    n: NodeId,
    mut each: impl FnMut(NodeId),
) {
    let mut next = tree.first_child(n);
    while let Some(at) = next {
        each(at);
        next = tree
            .first_child(at)
            .filter(|_| tree.kind(at) == NodeKind::Element)
            .or_else(|| {
                let mut up = Some(at);
                while let Some(node) = up {
                    if node == n {
                        return None;
                    }
                    if let Some(sibling) = tree.next_sibling(node) {
                        return Some(sibling);
                    }
                    up = tree.parent(node);
                }
                None
            });
    }
}
