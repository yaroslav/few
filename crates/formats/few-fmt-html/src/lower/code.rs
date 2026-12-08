//! Code blocks: the language a `pre` names, and its lines highlighted in the
//! files' syntax theme, the state carried from line to line.

use few_doc::{StyledLine, Styler};
use few_fmt_syntax::{SyntaxAssets, SyntaxStyler, SyntaxTheme, global};
use ratatui_core::style::Style;

use super::forms::each_below;
use super::inline::marked;
use crate::tree::{NodeId, NodeKind, Tree};

/// How much code a page has highlighted, at most: past it, code shows in the
/// code look.
pub const CODE_BUDGET: usize = 512 << 10;

/// The language a `pre` names: on its first `code` child, else on itself, as
/// `language-X`, `lang-X`, GitHub's `highlight-source-X`, or pandoc's
/// `sourceCode X`.
pub(crate) fn language(tree: &Tree, pre: NodeId) -> Option<String> {
    let code = tree
        .children(pre)
        .find(|&c| tree.kind(c) == NodeKind::Element)
        .filter(|&c| tree.is_html(c, "code"));
    code.into_iter()
        .chain([pre])
        .find_map(|n| tree.attr(n, "class").and_then(named))
}

/// The language a `class` names.
fn named(class: &str) -> Option<String> {
    let classes = || class.split_ascii_whitespace();
    for c in classes() {
        for prefix in ["language-", "lang-", "highlight-source-"] {
            if let Some(name) =
                c.strip_prefix(prefix).filter(|n| !n.is_empty())
            {
                return Some(name.to_owned());
            }
        }
    }
    if classes().any(|c| c == "sourceCode") {
        return classes().find(|&c| c != "sourceCode").map(str::to_owned);
    }
    None
}

/// The text of every node below `n`, in order.
pub(crate) fn text_below(tree: &Tree, n: NodeId) -> String {
    let mut text = String::new();
    each_below(tree, n, |t| text.push_str(tree.text(t).unwrap_or("")));
    text
}

/// Highlights code in a syntax theme, the assets loaded the first time a
/// block names a language.
pub(crate) struct Highlighter {
    assets: &'static SyntaxAssets,
    theme: SyntaxTheme<'static>,
}

impl Highlighter {
    /// The highlighter in theme `theme` (`ansi` when it doesn't know that
    /// one).
    pub(crate) fn new(theme: &str) -> Option<Highlighter> {
        let assets = global().get_or_init(SyntaxAssets::load);
        let theme = assets
            .syntax_theme(theme)
            .or_else(|| assets.syntax_theme("ansi"))?;
        Some(Highlighter { assets, theme })
    }

    /// `code`'s lines highlighted in `language`, or `None` when the assets
    /// don't know it. A line holding a control character other than a tab
    /// shows plain, its markers marked, and leaves the state as it was; one
    /// the syntax doesn't highlight shows plain.
    pub(crate) fn lines(
        &self,
        language: &str,
        code: &str,
    ) -> Option<Vec<StyledLine>> {
        let language = self.assets.language(language)?;
        let styler = SyntaxStyler::new(self.assets, language, self.theme);
        let mut state = styler.initial();
        Some(
            code_lines(code)
                .map(|text| {
                    let mut line = StyledLine::default();
                    let controls = text
                        .bytes()
                        .any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
                        || text
                            .chars()
                            .any(|c| ('\u{80}'..='\u{9f}').contains(&c));
                    if controls
                        || !styler.highlight(
                            text,
                            &mut state,
                            |piece, style| {
                                line.push(piece, style);
                            },
                        )
                    {
                        line = marked(text, Style::new());
                    }
                    line
                })
                .collect(),
        )
    }
}

/// The lines of a block of code: split at line feeds, an empty last one
/// (after the final line feed) left out.
pub(crate) fn code_lines(code: &str) -> impl Iterator<Item = &str> {
    code.strip_suffix('\n')
        .unwrap_or(code)
        .split('\n')
        .take(if code.is_empty() { 0 } else { usize::MAX })
}
