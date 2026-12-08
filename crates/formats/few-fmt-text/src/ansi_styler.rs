//! Text another program coloured for a terminal, shown in its colours: SGR
//! sequences style the text after them and OSC 8 sequences link it, on the
//! same line and the lines after it, and every other escape sequence is left
//! out of the text.

use std::sync::Arc;

use few_doc::{DisplayWalk, StyledLine, Styler};

use crate::ansi::{
    Hyperlink, Piece, Sgr, apply, each_piece, hyperlink, pieces, style_of,
};
use crate::plain::{MARKER_STYLE, walk, walk_bytes};

/// Colours and attributes from SGR sequences, and links from OSC 8 sequences,
/// as a terminal shows them: carried from line to line, as some programs
/// leave a colour or a link open across a line end (less `-R` starts every
/// line afresh instead).
///
/// The display text is the line without its escape sequences (an OSC 8 link
/// keeps its text), shown as [`PlainStyler`](crate::PlainStyler) shows it: an
/// ESC that starts no sequence as `^[`, other control characters, invalid
/// UTF-8 and a CR in reverse video, whatever the colours around them. Text no
/// sequence has styled has exactly the plain styler's style. Text inside a
/// link, markers included, is pushed as part of a link to its target
/// ([`StyledLine::push_linked`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct AnsiStyler;

/// Where coloured text stands after a line: the look SGR sequences have set,
/// and the link an OSC 8 sequence left open, if any. The default is where
/// text starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnsiState {
    sgr: Sgr,
    /// The open link's target, as written: read as UTF-8, each byte that
    /// isn't replaced by U+FFFD.
    link: Option<Arc<str>>,
}

impl AnsiState {
    /// Opens the link an OSC 8 opens, in place of any open, or closes the one
    /// open.
    fn follow(&mut self, link: Hyperlink) {
        self.link = match link {
            Hyperlink::Open(target) => {
                Some(String::from_utf8_lossy(target).into())
            }
            Hyperlink::Close => None,
        };
    }
}

impl Styler for AnsiStyler {
    type State = AnsiState;

    /// A state is a few bytes and a shared target, and replaying is mostly a
    /// search for ESC, so a jump replays up to 64 KiB from the checkpoint
    /// before it in well under a millisecond.
    const CHECKPOINT_STRIDE: Option<u64> = Some(64 * 1024);

    fn initial(&self) -> AnsiState {
        AnsiState::default()
    }

    fn advance(&self, line: &[u8], st: &mut AnsiState) {
        each_piece(line, |piece| match piece {
            Piece::Sgr(params) => apply(params, &mut st.sgr),
            Piece::Osc(osc) => {
                if let Some(link) = hyperlink(osc) {
                    st.follow(link);
                }
            }
            Piece::Text(_) | Piece::Other(_) => {}
        });
    }

    fn style(&self, line: &[u8], st: &mut AnsiState, out: &mut StyledLine) {
        for piece in pieces(line) {
            match piece {
                Piece::Text(text) => {
                    let style = style_of(&st.sgr);
                    walk(text, |shown, marker| {
                        let style = if marker { MARKER_STYLE } else { style };
                        match &st.link {
                            Some(target) => {
                                out.push_linked(shown, style, target)
                            }
                            None => out.push(shown, style),
                        }
                    });
                }
                Piece::Sgr(params) => apply(params, &mut st.sgr),
                Piece::Osc(osc) => {
                    if let Some(link) = hyperlink(osc) {
                        st.follow(link);
                    }
                }
                Piece::Other(_) => {}
            }
        }
    }

    fn plain_text(&self, line: &[u8], out: &mut String) {
        for piece in pieces(line) {
            if let Piece::Text(text) = piece {
                walk(text, |shown, _| out.push_str(shown));
            }
        }
    }

    /// Text a character (or a marker) at a time, each escape sequence in one
    /// step that shows nothing.
    fn walk_display(
        &self,
        line: &[u8],
        each: &mut dyn FnMut(usize, usize) -> bool,
    ) {
        let mut walk = DisplayWalk::new(each);
        let mut pieces = pieces(line);
        let mut from = 0;
        while let Some(piece) = pieces.next() {
            let to = pieces.offset();
            let going = match piece {
                Piece::Text(text) => {
                    let mut going = true;
                    walk_bytes(text, |shown, _, bytes| {
                        going = walk.piece(bytes, shown)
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
