//! A line of a page as it is built: white space collapsed as a page without
//! styles collapses it, the inline looks layered, links kept, and control
//! characters shown as markers, so no escape from a page ever reaches the
//! terminal.

use few_doc::StyledLine;
use few_doc::look::DocLooks;
use few_fmt_text::{MARKER_STYLE, walk_bytes};
use ratatui_core::style::{Modifier, Style};

/// The inline looks text is in, layered: bold and italic together stay both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Look(u8);

impl Look {
    pub(crate) const BOLD: Look = Look(1);
    pub(crate) const ITALIC: Look = Look(1 << 1);
    pub(crate) const UNDERLINE: Look = Look(1 << 2);
    pub(crate) const STRIKE: Look = Look(1 << 3);
    pub(crate) const CODE: Look = Look(1 << 4);
    pub(crate) const REVERSED: Look = Look(1 << 5);
    pub(crate) const DIM: Look = Look(1 << 6);

    /// These looks and `other`'s.
    pub(crate) fn with(self, other: Look) -> Look {
        Look(self.0 | other.0)
    }

    fn has(self, other: Look) -> bool {
        self.0 & other.0 != 0
    }

    /// The terminal style of text in these looks, a link's look over them
    /// when it is one.
    pub(crate) fn style(self, looks: &DocLooks, linked: bool) -> Style {
        let mut style = if self.has(Look::CODE) {
            looks.code
        } else {
            Style::new()
        };
        if self.has(Look::DIM) {
            style = style.patch(looks.dim);
        }
        for (look, modifier) in [
            (Look::BOLD, Modifier::BOLD),
            (Look::ITALIC, Modifier::ITALIC),
            (Look::UNDERLINE, Modifier::UNDERLINED),
            (Look::STRIKE, Modifier::CROSSED_OUT),
            (Look::REVERSED, Modifier::REVERSED),
        ] {
            if self.has(look) {
                style = style.add_modifier(modifier);
            }
        }
        if linked {
            style.patch(looks.link)
        } else {
            style
        }
    }
}

/// How a piece of text is drawn: its style, and the link it belongs to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ink<'a> {
    /// Its style, a link's look included.
    pub style: Style,
    /// Its style were it no link.
    pub unlinked: Style,
    /// The link it belongs to: a number of its own (one per link element) and
    /// the target.
    pub link: Option<(u32, &'a str)>,
}

/// White space as a page's text collapses it: ASCII white space only (a
/// no-break space stays).
pub(crate) fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

/// A collapsed space: the link it stood in (0 for none), and its styles
/// there.
#[derive(Clone, Copy, Debug)]
struct Space {
    link: u32,
    style: Style,
    unlinked: Style,
}

/// A line as it is built.
#[derive(Debug, Default)]
pub(crate) struct LineBuilder {
    line: StyledLine,
    /// A collapsed space waiting for text after it: how it was drawn where it
    /// stood.
    space: Option<Space>,
    /// A soft break waiting for text after it.
    soft: bool,
    /// Where rows may also break, as byte offsets of the text.
    breaks: Vec<u32>,
    /// The source line of what came first.
    line_no: Option<u32>,
}

impl LineBuilder {
    /// Whether nothing shows yet.
    pub(crate) fn is_empty(&self) -> bool {
        self.line.text().is_empty()
    }

    /// Notes the source line of what comes first, unless something already
    /// did.
    pub(crate) fn at_line(&mut self, line: u32) {
        if self.is_empty() && self.line_no.is_none() {
            self.line_no = Some(line);
        }
    }

    /// Appends `text` in `ink`, its white space collapsed: a run of it is one
    /// space, and none at the line's start (nor, once the line is taken, at
    /// its end).
    pub(crate) fn push_text(&mut self, text: &str, ink: Ink<'_>) {
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            if is_space(bytes[at]) {
                if !self.is_empty() {
                    self.space = Some(Space {
                        link: ink.link.map_or(0, |(id, _)| id),
                        style: ink.style,
                        unlinked: ink.unlinked,
                    });
                }
                at += 1;
                continue;
            }
            let end = bytes[at..]
                .iter()
                .position(|&b| is_space(b))
                .map_or(bytes.len(), |n| at + n);
            self.push_word(&text[at..end], ink);
            at = end;
        }
    }

    /// Appends `text` in `ink` as it is, its spacing kept (preformatted text,
    /// a form's field), a pending space first.
    pub(crate) fn push_kept(&mut self, text: &str, ink: Ink<'_>) {
        if text.is_empty() {
            return;
        }
        self.settle(ink);
        self.push_shown(text, ink);
    }

    /// Lets the line break here when it wraps at words, as `<wbr>` does.
    pub(crate) fn soft_break(&mut self) {
        if !self.is_empty() {
            self.soft = true;
        }
    }

    /// Takes the line built, its trailing space left out, and its soft
    /// breaks; `None` when nothing shows. The builder starts afresh.
    pub(crate) fn take(
        &mut self,
    ) -> Option<(StyledLine, Vec<u32>, Option<u32>)> {
        if self.is_empty() {
            self.reset();
            return None;
        }
        Some(self.take_any())
    }

    /// Takes the line built even when nothing shows (an empty line of
    /// preformatted text).
    pub(crate) fn take_any(&mut self) -> (StyledLine, Vec<u32>, Option<u32>) {
        let line = std::mem::take(&mut self.line);
        let breaks = std::mem::take(&mut self.breaks);
        let line_no = self.line_no.take();
        self.reset();
        (line, breaks, line_no)
    }

    fn reset(&mut self) {
        self.space = None;
        self.soft = false;
        self.line_no = None;
        self.breaks.clear();
    }

    /// A word: a pending space or soft break first.
    fn push_word(&mut self, word: &str, ink: Ink<'_>) {
        self.settle(ink);
        self.push_shown(word, ink);
    }

    /// Puts down a pending space or soft break before what comes in `ink`:
    /// the space in the look it had where it stood, a link only when the text
    /// after it is in the same link.
    fn settle(&mut self, ink: Ink<'_>) {
        if let Some(space) = self.space.take() {
            match ink.link {
                Some((id, target)) if id == space.link => {
                    self.line.push_linked(" ", space.style, target);
                }
                _ => self.line.push(" ", space.unlinked),
            }
            self.soft = false;
        }
        if std::mem::take(&mut self.soft) {
            self.breaks.push(self.line.text().len() as u32);
        }
    }

    /// Appends `text` with each control character (other than a tab) as its
    /// marker.
    fn push_shown(&mut self, text: &str, ink: Ink<'_>) {
        let line = &mut self.line;
        walk_bytes(text.as_bytes(), |piece, is_marker, _| {
            let style = if is_marker { MARKER_STYLE } else { ink.style };
            match ink.link {
                Some((_, target)) => line.push_linked(piece, style, target),
                None => line.push(piece, style),
            }
        });
    }
}

/// `text` with its white space collapsed and trimmed, each control character
/// as its marker: a title, an option's label.
pub(crate) fn collapsed(text: &str) -> String {
    let mut out = String::new();
    for word in text
        .split(|c: char| c.is_ascii() && is_space(c as u8))
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        walk_bytes(word.as_bytes(), |piece, _, _| out.push_str(piece));
    }
    out
}

/// `text` with its white space collapsed and trimmed, its control characters
/// kept for whatever shows it to mark: a picture's alternative text.
pub(crate) fn spaced(text: &str) -> String {
    let mut out = String::new();
    for word in text
        .split(|c: char| c.is_ascii() && is_space(c as u8))
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Appends `text` to `line` in `style`, linked to `target` when there is one,
/// each control character other than a tab as its marker.
pub(crate) fn push_marked(
    line: &mut StyledLine,
    text: &str,
    style: Style,
    target: Option<&str>,
) {
    walk_bytes(text.as_bytes(), |piece, is_marker, _| {
        let style = if is_marker { MARKER_STYLE } else { style };
        match target {
            Some(target) => line.push_linked(piece, style, target),
            None => line.push(piece, style),
        }
    });
}

/// `text` as a line in `style`, each control character other than a tab as
/// its marker.
pub(crate) fn marked(text: &str, style: Style) -> StyledLine {
    let mut line = StyledLine::default();
    walk_bytes(text.as_bytes(), |piece, is_marker, _| {
        line.push(piece, if is_marker { MARKER_STYLE } else { style });
    });
    line
}
