//! Manual pages coloured as the `Manpage` syntax reads them: section
//! headings, options, references to other pages.

use std::cell::RefCell;

use few_doc::{StyledLine, Styler};
use few_fmt_syntax::{SyntaxAssets, SyntaxState, SyntaxStyler, SyntaxTheme};
use few_fmt_text::ansi::Sgr;

use crate::ManStyler;
use crate::looks::{ManLooks, Shown, page_looks};

/// The syntax that reads a manual page's text.
const SYNTAX: &str = "Manpage";

/// What styling a line takes besides its output: its display text, and where
/// each of the page's looks in it ends.
struct Scratch {
    text: String,
    shown: Vec<(usize, Shown)>,
}

thread_local! {
    /// Each thread's [`Scratch`], kept from line to line so a line allocates
    /// none of its own.
    static SCRATCH: RefCell<Scratch> = const {
        RefCell::new(Scratch {
            text: String::new(),
            shown: Vec::new(),
        })
    };
}

/// The most display text a thread keeps room for between lines: a page's
/// lines take far less, and the room a rare long line took is let go.
const KEPT_TEXT: usize = 16 * 1024;

/// Runs `f` with this thread's [`Scratch`], empty.
fn with_scratch<R>(f: impl FnOnce(&mut Scratch) -> R) -> R {
    SCRATCH.with(|scratch| {
        let mut scratch = scratch.borrow_mut();
        scratch.text.clear();
        scratch.shown.clear();
        let result = f(&mut scratch);
        if scratch.text.capacity() > KEPT_TEXT {
            *scratch = Scratch {
                text: String::new(),
                shown: Vec::new(),
            };
        }
        result
    })
}

/// A manual page in its own looks, as [`ManStyler`] shows it, coloured by the
/// `Manpage` syntax in a syntax theme's colours: its headings, options,
/// references to other pages, and C in a SYNOPSIS of library functions.
///
/// The syntax reads each line's display text, the text without overstrikes
/// and escape sequences that search finds, and carries what it read from line
/// to line. Only its foreground colours reach the page, never the bold,
/// italic or underline a syntax theme adds, and they go under the page's own:
/// a colour the page sets wins, and bold and underline stay. The looks in
/// [`ManLooks`] win over both for bold and underlined text. A marker shows as
/// plain text shows it.
///
/// A line whose display text is longer than
/// [`MAX_HIGHLIGHT_LINE`](few_fmt_syntax::MAX_HIGHLIGHT_LINE) shows in the
/// page's looks alone, and the syntax reads past it as if it weren't there;
/// one the parser rejects shows so too, and the syntax starts over after it,
/// as source code is highlighted.
pub struct HighlightedManStyler {
    syntax: SyntaxStyler,
    looks: ManLooks,
}

impl ManStyler {
    /// A styler that colours a manual page too, as the `Manpage` syntax of
    /// `assets` reads it, in `theme`'s colours, with plain bold and
    /// underline. `None` when `assets` have no such syntax.
    #[must_use]
    pub fn highlighted(
        assets: &'static SyntaxAssets,
        theme: SyntaxTheme<'static>,
    ) -> Option<HighlightedManStyler> {
        let language = assets.language(SYNTAX)?;
        Some(HighlightedManStyler {
            syntax: SyntaxStyler::new(assets, language, theme),
            looks: ManLooks::default(),
        })
    }
}

impl HighlightedManStyler {
    /// This styler, with bold and underline in `looks`.
    #[must_use]
    pub fn with_looks(self, looks: ManLooks) -> HighlightedManStyler {
        HighlightedManStyler { looks, ..self }
    }
}

impl Styler for HighlightedManStyler {
    /// The page's SGR look, and where the syntax stands.
    type State = (Sgr, SyntaxState);

    /// The syntax styler's: replaying is mostly the syntax reading lines.
    const CHECKPOINT_STRIDE: Option<u64> =
        <SyntaxStyler as Styler>::CHECKPOINT_STRIDE;

    fn initial(&self) -> Self::State {
        (Sgr::default(), self.syntax.initial())
    }

    fn advance(&self, line: &[u8], (sgr, syntax): &mut Self::State) {
        with_scratch(|Scratch { text, .. }| {
            page_looks(line, sgr, &self.looks, &mut |piece, _| {
                text.push_str(piece)
            });
            self.syntax.highlight(text, syntax, |_, _| {});
        });
    }

    fn style(
        &self,
        line: &[u8],
        (sgr, syntax): &mut Self::State,
        out: &mut StyledLine,
    ) {
        with_scratch(|Scratch { text, shown }| {
            page_looks(line, sgr, &self.looks, &mut |piece, look| {
                text.push_str(piece);
                match shown.last_mut() {
                    Some((end, last)) if *last == look => *end = text.len(),
                    _ => shown.push((text.len(), look)),
                }
            });
            // The syntax's pieces and the page's cut each other: each part
            // takes both.
            let (mut from, mut next) = (0, 0);
            let coloured =
                self.syntax.highlight(text, syntax, |piece, colour| {
                    let to = from + piece.len();
                    while from < to {
                        let (end, look) = shown[next];
                        let upto = end.min(to);
                        out.push(&text[from..upto], look.over(colour.fg));
                        from = upto;
                        if from == end {
                            next += 1;
                        }
                    }
                });
            if !coloured {
                let mut from = 0;
                for &(end, look) in &*shown {
                    out.push(&text[from..end], look.style());
                    from = end;
                }
            }
        });
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        ManStyler.plain_text(line, out);
    }

    fn walk_display(
        &self,
        line: &[u8],
        each: &mut dyn FnMut(usize, usize) -> bool,
    ) {
        ManStyler.walk_display(line, each);
    }
}
