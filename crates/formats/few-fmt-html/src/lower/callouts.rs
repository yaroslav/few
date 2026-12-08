//! GitHub's callouts (`> [!NOTE]`) as GitHub writes them: a `div` of class
//! `markdown-alert markdown-alert-note` (`tip`, `important`, `warning`,
//! `caution`) holding a title paragraph of class `markdown-alert-title`, then
//! the quote's blocks.

use few_doc::look::Callout;

use crate::tree::{NodeId, Tree};

/// The callout element `n` is, when its classes make it one.
pub(crate) fn kind(tree: &Tree, n: NodeId) -> Option<Callout> {
    let mut alert = false;
    let mut kind = None;
    for class in classes(tree, n) {
        match class {
            "markdown-alert" => alert = true,
            "markdown-alert-note" => kind = Some(Callout::Note),
            "markdown-alert-tip" => kind = Some(Callout::Tip),
            "markdown-alert-important" => kind = Some(Callout::Important),
            "markdown-alert-warning" => kind = Some(Callout::Warning),
            "markdown-alert-caution" => kind = Some(Callout::Caution),
            _ => {}
        }
    }
    kind.filter(|_| alert)
}

/// Whether element `n` is a callout's title.
pub(crate) fn is_title(tree: &Tree, n: NodeId) -> bool {
    classes(tree, n).any(|class| class == "markdown-alert-title")
}

fn classes(tree: &Tree, n: NodeId) -> impl Iterator<Item = &str> {
    tree.attr(n, "class").unwrap_or("").split_ascii_whitespace()
}
