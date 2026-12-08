//! Manual pages as `man` hands them to a pager: bold and underline written as
//! overstrikes (a character, a backspace and another character printed over
//! it), as mandoc and groff's grotty write them, or as SGR sequences, as
//! grotty also does; coloured as the `Manpage` syntax reads them.

#![warn(missing_docs)]

mod detect;
mod headings;
mod highlighted;
mod looks;
mod overstrike;

use std::sync::Arc;

use few_doc::{DisplayWalk, Document, StyledLine, Styler};
use few_fmt_syntax::{SyntaxAssets, global};
use few_fmt_text::ansi::{Piece, Sgr, advance_sgr, pieces};
use few_fmt_text::{open_text, open_text_with_headings};
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};

use ratatui_core::style::Modifier;

pub use detect::{has_overstrikes, is_sgr_man_page};
pub use highlighted::HighlightedManStyler;
pub use looks::ManLooks;

use headings::ManHeadings;
use looks::page_looks;
use overstrike::decode;

/// A manual page's own looks: bold and underline from overstrikes, colours
/// and attributes from SGR sequences. [`ManStyler::highlighted`] colours the
/// page too.
///
/// Overstrikes: `c BS c` is bold, `_ BS c` and `c BS _` underlined, `_ BS c
/// BS c` both, and `+ BS o` a bullet (`•`), for characters of any length in
/// UTF-8; a character can be struck again any number of times. An underscore
/// struck by an underscore is both when the cell is already bold or
/// underlined, else takes the look of the overstrike before it on the line
/// (bold when none came before), as in less. A character struck by a
/// different one shows the later one, as on a terminal. A backspace without a
/// printable character on each side shows as `^H`. An overstrike never
/// reaches across an escape sequence. Overstrikes are read code point by code
/// point, so a decomposed character (a letter and a combining mark) isn't
/// struck as one; grotty and mandoc never write one.
///
/// SGR sequences are read in the same pass and look exactly as
/// [`AnsiStyler`](few_fmt_text::AnsiStyler) shows them, carried from line
/// to line; the attributes overstrikes give are added to theirs. An OSC 8
/// link is left out as other sequences are: its text shows, in no link.
/// Overstrikes carry nothing from one line to the next, so the state is the
/// SGR look alone. The display text is the line without its escape sequences
/// and with each overstrike as the one character it shows; the rest shows as
/// [`PlainStyler`](few_fmt_text::PlainStyler) shows it.
#[derive(Clone, Copy, Debug, Default)]
pub struct ManStyler;

impl Styler for ManStyler {
    type State = Sgr;

    /// As for coloured text: a state is a few bytes, and replaying is mostly
    /// a search for ESC.
    const CHECKPOINT_STRIDE: Option<u64> = Some(64 * 1024);

    fn initial(&self) -> Sgr {
        Sgr::default()
    }

    fn advance(&self, line: &[u8], st: &mut Sgr) {
        advance_sgr(line, st);
    }

    fn style(&self, line: &[u8], st: &mut Sgr, out: &mut StyledLine) {
        page_looks(line, st, &ManLooks::default(), &mut |piece, look| {
            out.push(piece, look.style());
        });
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        let mut before = Modifier::empty();
        for piece in pieces(line) {
            if let Piece::Text(text) = piece {
                decode(text, &mut before, &mut |shown, _, _| {
                    out.push_str(shown)
                });
            }
        }
    }

    /// An overstruck character in one step of all its strikes, other text a
    /// character (or a marker) at a time, each escape sequence in one step
    /// that shows nothing.
    fn walk_display(
        &self,
        line: &[u8],
        each: &mut dyn FnMut(usize, usize) -> bool,
    ) {
        let mut walk = DisplayWalk::new(each);
        let mut before = Modifier::empty();
        let mut pieces = pieces(line);
        let mut from = 0;
        while let Some(piece) = pieces.next() {
            let to = pieces.offset();
            let going = match piece {
                Piece::Text(text) => {
                    let mut going = true;
                    decode(text, &mut before, &mut |shown, _, bytes| {
                        going = walk.piece(bytes, shown);
                    });
                    going
                }
                Piece::Sgr(_) | Piece::Osc(_) | Piece::Other(_) => {
                    walk.piece(&line[from..to], "")
                }
            };
            if !going {
                return;
            }
            from = to;
        }
    }
}

/// Manual pages as `man` hands them to a pager, shown by a
/// [`HighlightedManStyler`] in a syntax theme's colours. It claims input
/// whose head has an overstrike pair ([`has_overstrikes`]), or a manual
/// page's title and SGR bold, underline or italic ([`is_sgr_man_page`]);
/// other text in SGR sequences alone is coloured text.
///
/// Register it before [`AnsiFormat`](few_fmt_text::AnsiFormat): a page with
/// both overstrikes and SGR sequences is detected by both as
/// [`Confidence::Magic`], and the first registered wins.
#[derive(Clone, Debug)]
pub struct ManFormat {
    /// The name of the syntax theme the colours come from.
    theme: String,
    looks: ManLooks,
}

impl ManFormat {
    /// The format's name, as [`Format::name`] gives it.
    pub const NAME: &str = "man";

    /// Manual pages coloured by the syntax theme `theme` (its name, ignoring
    /// case), with plain bold and underline. Opening fails when there is no
    /// such theme.
    #[must_use]
    pub fn new(theme: impl Into<String>) -> ManFormat {
        ManFormat {
            theme: theme.into(),
            looks: ManLooks::default(),
        }
    }

    /// This format, with bold and underline in `looks`.
    #[must_use]
    pub fn with_looks(self, looks: ManLooks) -> ManFormat {
        ManFormat { looks, ..self }
    }
}

impl Default for ManFormat {
    /// Manual pages in the `ansi` syntax theme, the terminal's own colours.
    fn default() -> Self {
        ManFormat::new("ansi")
    }
}

impl Format for ManFormat {
    fn name(&self) -> &'static str {
        ManFormat::NAME
    }

    fn detect(&self, probe: &Probe) -> Option<Confidence> {
        (has_overstrikes(probe.head) || is_sgr_man_page(probe.head))
            .then_some(Confidence::Magic)
    }

    /// Loads the syntax assets the first time. The document's headings are
    /// the page's sections and subsections, found as the page arrives (none
    /// in UTF-16).
    fn open(
        &self,
        input: Input,
        cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let assets = global().get_or_init(SyntaxAssets::load);
        let styler = assets
            .syntax_theme(&self.theme)
            .and_then(|theme| ManStyler::highlighted(assets, theme))
            .ok_or(OpenError::NoFormat)?
            .with_looks(self.looks);
        let store = input.into_store()?;
        Ok(match ManHeadings::of(Arc::clone(&store), cx.encoding) {
            Some(headings) => open_text_with_headings(
                store,
                styler,
                cx.encoding,
                Arc::new(headings),
            ),
            None => open_text(store, styler, cx.encoding),
        })
    }
}
