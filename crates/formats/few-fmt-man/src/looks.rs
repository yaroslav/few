//! How a page shows its text: the SGR look and the overstrikes together, and
//! the looks someone gives bold and underline, as less's `LESS_TERMCAP_md`
//! and `LESS_TERMCAP_us` do.

use few_fmt_text::MARKER_STYLE;
use few_fmt_text::ansi::{Piece, Sgr, apply, pieces, style_of};
use ratatui_core::style::{Color, Modifier, Style};

use crate::overstrike::{Look, decode};

/// The looks bold and underline take on a manual page in place of plain bold
/// and underline: what less's `LESS_TERMCAP_md` (bold) and `LESS_TERMCAP_us`
/// (underline) set. `None` keeps plain bold or underline.
///
/// A look applies to every bold or underlined character, whether an
/// overstrike or the page's own SGR sequences made it so, in place of the
/// attribute: the look's colours and attributes go over the page's, and over
/// the colours a syntax gives. A character both bold and underlined takes
/// underline's look and then bold's over it, as less writes them: with both
/// looks coloured, it shows in bold's colour, bold and underlined.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ManLooks {
    /// What bold text looks like.
    pub bold: Option<Style>,
    /// What underlined text looks like.
    pub underline: Option<Style>,
}

impl ManLooks {
    /// The looks less's terminal capability strings give: `bold` as `md`
    /// (`LESS_TERMCAP_md`), `underline` as `us` (`LESS_TERMCAP_us`). A value
    /// counts when it is SGR sequences and nothing else (`ESC[1;31m`, `ESC[1m
    /// ESC[38;2;95;175;215m`), read as coloured text reads them; any other
    /// value (empty, a capability's name, a sequence that sets no look, text)
    /// keeps plain bold or underline.
    #[must_use]
    pub fn from_termcap(
        bold: Option<&str>,
        underline: Option<&str>,
    ) -> ManLooks {
        ManLooks {
            bold: bold.and_then(termcap_look),
            underline: underline.and_then(termcap_look),
        }
    }

    /// How text shows that the page's SGR sequences left in `sgr` and its
    /// overstrikes `struck` (bold, underlined or both).
    fn text(&self, sgr: &Sgr, struck: Modifier) -> Style {
        let mut style = style_of(sgr);
        style.add_modifier |= struck;
        // The looks this text takes, in the order less writes them.
        let looks = [
            (Modifier::UNDERLINED, self.underline),
            (Modifier::BOLD, self.bold),
        ]
        .map(|(attr, look)| {
            look.filter(|_| style.add_modifier.contains(attr))
                .map(|look| (attr, look))
        });
        // Each in place of its attribute, and each look over those before it,
        // as a terminal shows one sequence after another.
        for &(attr, _) in looks.iter().flatten() {
            style.add_modifier.remove(attr);
        }
        for (_, look) in looks.into_iter().flatten() {
            style = style.patch(look);
        }
        style
    }
}

/// The look a terminal capability string sets, when it is SGR sequences
/// alone.
fn termcap_look(value: &str) -> Option<Style> {
    let mut sgr = Sgr::default();
    let mut any = false;
    for piece in pieces(value.as_bytes()) {
        let Piece::Sgr(params) = piece else {
            return None;
        };
        apply(params, &mut sgr);
        any = true;
    }
    any.then(|| style_of(&sgr))
}

/// How a piece of a line's display text shows on the page.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Shown {
    /// Text in its SGR look and its overstrikes' attributes (or the looks
    /// they take).
    Text(Style),
    /// A marker for a control character or an invalid byte, as plain text
    /// shows it.
    Marker,
}

impl Shown {
    /// The style it shows in.
    pub(crate) fn style(self) -> Style {
        match self {
            Shown::Text(style) => style,
            Shown::Marker => MARKER_STYLE,
        }
    }

    /// The style it shows in coloured `colour` (a syntax's foreground; a
    /// syntax theme's bold, italic or underline never reach the page): the
    /// page's own colours and attributes go over it, and a marker shows as
    /// plain text shows it.
    pub(crate) fn over(self, colour: Option<Color>) -> Style {
        match self {
            Shown::Text(style) => Style {
                fg: colour,
                ..Style::new()
            }
            .patch(style),
            Shown::Marker => MARKER_STYLE,
        }
    }
}

/// Hands `emit` each piece of `line`'s display text in order, with how the
/// page shows it in `looks`: the line without its escape sequences and with
/// each overstrike as the one character it shows. `st`, the SGR look so far,
/// moves past the line's SGR sequences.
pub(crate) fn page_looks(
    line: &[u8],
    st: &mut Sgr,
    looks: &ManLooks,
    emit: &mut impl FnMut(&str, Shown),
) {
    let mut before = Modifier::empty();
    for piece in pieces(line) {
        match piece {
            Piece::Text(text) => {
                decode(text, &mut before, &mut |shown, look, _| match look {
                    Look::Text(struck) => {
                        emit(shown, Shown::Text(looks.text(st, struck)))
                    }
                    Look::Marker => emit(shown, Shown::Marker),
                })
            }
            Piece::Sgr(params) => apply(params, st),
            Piece::Osc(_) | Piece::Other(_) => {}
        }
    }
}
