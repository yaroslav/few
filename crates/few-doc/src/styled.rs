use std::ops::Range;

use ratatui_core::style::Style;

use crate::line_text::Cuts;

/// The shape of an underline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnderlineKind {
    /// No underline.
    #[default]
    None,
    /// One straight line.
    Single,
    /// Two straight lines.
    Double,
    /// A wavy line.
    Curly,
    /// A dotted line.
    Dotted,
    /// A dashed line.
    Dashed,
}

/// Names a hyperlink that a span belongs to: an index into the targets its
/// line keeps ([`StyledLine::link_target`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LinkId(pub u32);

/// Per-span attributes that a ratatui `Style` cannot carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extras {
    /// The hyperlink the text belongs to, if any.
    pub link: Option<LinkId>,
    /// The underline's shape.
    pub underline: UnderlineKind,
}

/// A styled range of a line's text.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    /// Byte range into `StyledLine::text`.
    pub range: Range<u32>,
    /// Colours and attributes.
    pub style: Style,
    /// Attributes a `Style` cannot carry.
    pub extras: Extras,
}

/// Display text plus the spans that style it, where the text stands in its
/// line ([`Cuts`]), and the targets of the links its spans belong to.
///
/// The spans are sorted, disjoint and inside the text; appending is the only
/// way in, so every line keeps that shape.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyledLine {
    text: String,
    spans: Vec<Span>,
    cuts: Cuts,
    /// Link targets, indexed by [`LinkId`].
    links: Vec<Box<str>>,
}

impl StyledLine {
    /// The display text.
    #[must_use]
    #[inline]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The styled ranges of the text, in order.
    #[must_use]
    #[inline]
    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    /// Whether the line goes on before and after this text: none for a
    /// whole line, the default.
    #[must_use]
    #[inline]
    pub fn cuts(&self) -> Cuts {
        self.cuts
    }

    /// Says where this text stands in its line: a document cutting a long
    /// line into blocks marks each.
    pub fn set_cuts(&mut self, cuts: Cuts) {
        self.cuts = cuts;
    }

    /// Appends `s` in `style`, with no extras.
    pub fn push(&mut self, s: &str, style: Style) {
        self.push_with(s, style, Extras::default());
    }

    /// Appends `s`, merging into the previous span when style and extras
    /// match.
    pub fn push_with(&mut self, s: &str, style: Style, extras: Extras) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len() as u32;
        self.text.push_str(s);
        let end = self.text.len() as u32;
        if let Some(last) = self.spans.last_mut()
            && last.range.end == start
            && last.style == style
            && last.extras == extras
        {
            last.range.end = end;
            return;
        }
        self.spans.push(Span {
            range: start..end,
            style,
            extras,
        });
    }

    /// Appends `s` in `style` as part of a link to `target`: the line's last
    /// link when it has the same target, else a new one.
    pub fn push_linked(&mut self, s: &str, style: Style, target: &str) {
        if s.is_empty() {
            return;
        }
        if self.links.last().is_none_or(|last| **last != *target) {
            self.links.push(target.into());
        }
        let extras = Extras {
            link: Some(LinkId((self.links.len() - 1) as u32)),
            ..Extras::default()
        };
        self.push_with(s, style, extras);
    }

    /// The target of link `id` of this line, if it has one.
    #[must_use]
    pub fn link_target(&self, id: LinkId) -> Option<&str> {
        self.links.get(id.0 as usize).map(|target| &**target)
    }

    /// Bytes the line's link targets hold.
    #[must_use]
    pub fn link_bytes(&self) -> usize {
        self.links.iter().map(|target| target.len()).sum()
    }

    /// The bytes the line takes from the heap: its text, spans and links as
    /// allocated, room they grew into but don't use included. For a document
    /// keeping its lines within a budget.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.text.capacity()
            + self.spans.capacity() * size_of::<Span>()
            + self.links.capacity() * size_of::<Box<str>>()
            + self.link_bytes()
    }

    /// Lets go of the room its text, spans and links grew into and don't
    /// use: for a line kept long, once it is whole.
    pub fn shrink_to_fit(&mut self) {
        self.text.shrink_to_fit();
        self.spans.shrink_to_fit();
        self.links.shrink_to_fit();
    }

    /// Writes `ascii` over the text from byte `at`, where the text holds as
    /// many ASCII bytes: its spans, styles and links stay as they are. False,
    /// and nothing changes, when it doesn't. For a styler that shows a
    /// stand-in and puts the real thing in its place.
    pub fn replace_ascii(&mut self, at: usize, ascii: &str) -> bool {
        let Some(end) = at.checked_add(ascii.len()) else {
            return false;
        };
        let fits = ascii.is_ascii()
            && self
                .text
                .as_bytes()
                .get(at..end)
                .is_some_and(<[u8]>::is_ascii);
        if fits {
            // ASCII bytes on both sides: `at` and `end` are character
            // boundaries.
            self.text.replace_range(at..end, ascii);
        }
        fits
    }

    /// Gives every span the style `look` makes of its own, keeping its
    /// range, extras and links.
    pub(crate) fn restyle(&mut self, look: impl Fn(Style) -> Style) {
        for span in &mut self.spans {
            span.style = look(span.style);
        }
    }

    /// The style at byte `offset`, or the default outside every span.
    #[must_use]
    pub fn style_at(&self, offset: u32) -> (Style, Extras) {
        let idx = self.spans.partition_point(|s| s.range.end <= offset);
        match self.spans.get(idx) {
            Some(s) if s.range.start <= offset => (s.style, s.extras),
            _ => (Style::default(), Extras::default()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui_core::style::Style;

    #[test]
    fn push_merges_adjacent_equal_spans_and_a_line_keeps_its_link_targets() {
        let mut l = StyledLine::default();
        l.push("", Style::new().bold());
        assert!(l.spans().is_empty(), "an empty push adds no span");
        l.push("ab", Style::new());
        l.push("cd", Style::new());
        l.push("", Style::new().italic());
        l.push("ef", Style::new().bold());
        assert_eq!(l.text(), "abcdef");
        assert_eq!(l.spans().len(), 2);
        assert_eq!(l.spans()[0].range, 0..4);
        assert_eq!(l.spans()[1].range, 4..6);
        assert_eq!(l.style_at(5).0, Style::new().bold());

        {
            let s = Style::new().underlined();
            let mut l = StyledLine::default();
            l.push("a", Style::new());
            l.push_linked("b", s, "https://x");
            l.push_linked("c", s, "https://x");
            l.push_linked("", s, "https://unseen");
            assert_eq!(l.spans().len(), 2, "{:?}", l.spans());
            let bc = &l.spans()[1];
            assert_eq!(bc.range, 1..3, "one span for one link");
            let x = bc.extras.link.expect("a linked span");
            assert_eq!(l.link_target(x), Some("https://x"));

            l.push_linked("d", s, "https://y");
            let y = l.spans()[2].extras.link.expect("a linked span");
            assert_ne!(x, y);
            assert_eq!(l.link_target(y), Some("https://y"));
            assert_eq!(l.link_target(x), Some("https://x"));
            assert_eq!(l.link_target(LinkId(99)), None);
            assert_eq!(l.link_bytes(), 18, "text alone keeps no target");
        }
    }
}
