//! A run of a region's lines makes paragraphs: a new one where the spacing
//! opens wider than lines usually are apart, the size changes, or a line is
//! indented or the line before stopped short, unless the sentence goes on
//! (the line before ends in no stop and the line goes on in lower case); and
//! after a line ending in a page's number, after a dot leader or set off at
//! the right margin, a table of contents' entry. A paragraph set clearly
//! larger than the body text is a heading.

use few_doc::look::{Nesting, Part};

use super::builder::{Shown, TextBuilder};
use super::collect::GlyphText;
use super::headings;
use super::lines::Line;
use super::lists::is_roman;
use super::shape::{Pending, made};
use super::{BlockKind, HeadingFrom, pitches, usual_pitch};

/// What a region's paragraphs are told apart by: its left and right edges,
/// and how far apart its lines usually are.
pub(crate) struct Frame {
    left: f32,
    right: f32,
    pub(crate) pitch: f32,
}

impl Frame {
    /// The frame of a region's `lines`. A region of fewer than three lines
    /// tells too little of how far apart its lines usually are: the page's
    /// `pitch` stands in, else 1.2 of its first line's size.
    pub(crate) fn of(lines: &[Line], pitch: Option<f32>) -> Frame {
        let left = lines
            .iter()
            .map(|line| line.x0)
            .fold(f32::INFINITY, f32::min);
        let right = lines
            .iter()
            .map(|line| line.x1)
            .fold(f32::NEG_INFINITY, f32::max);
        let mut own: Vec<f32> = pitches(lines).collect();
        let own = if own.len() >= 2 {
            usual_pitch(&mut own)
        } else {
            None
        };
        let size = lines.first().map_or(10.0, |line| line.size);
        Frame {
            left,
            right,
            pitch: own.or(pitch).unwrap_or(1.2 * size),
        }
    }
}

/// The paragraphs of `lines`, a run of a region's lines framed by `frame`,
/// top to bottom, added to `out`, made as `shown` says: one set clearly
/// larger than the body text a heading.
pub(crate) fn add(
    lines: &[Line],
    frame: &Frame,
    shown: &Shown<'_>,
    out: &mut Vec<Pending>,
) {
    let indented = |line: &Line| line.x0 - frame.left > 1.5 * line.size;
    let mut first = 0;
    for at in 0..lines.len() {
        let next = lines.get(at + 1);
        let ends = next.is_none_or(|line| {
            let before = &lines[at];
            ends_in_a_leader(before)
                || ends_at_the_margin(before, frame)
                || line.baseline - before.baseline > 1.6 * frame.pitch
                || (line.size - before.size).abs()
                    > 0.15 * line.size.max(before.size)
                || (!goes_on_reading(before, line)
                    && ((indented(line) && !indented(before))
                        || frame.right - before.x1 > 4.0 * before.size))
        });
        if ends {
            out.push(paragraph(&lines[first..=at], shown));
            first = at + 1;
        }
    }
}

/// How many dots in a row, spaces aside, make a dot leader.
const LEADER_DOTS: usize = 3;

/// How wide a gap sets a page's number off at the end of a line, in the
/// line's size.
const NUMBER_GAP: f32 = 2.0;

/// Whether `line` ends at the right margin of `frame` in a page's number
/// (figures or a Roman numeral) set off from the words before it by a wide
/// gap, as a chapter's entry of a table of contents does.
fn ends_at_the_margin(line: &Line, frame: &Frame) -> bool {
    let Some(start) =
        line.pieces.iter().rposition(|piece| piece.space_before)
    else {
        return false;
    };
    let (before, last) = line.pieces.split_at(start);
    let mut number = String::new();
    for piece in last {
        match &piece.text {
            GlyphText::Char(c) => number.push(*c),
            GlyphText::Text(text) => number.push_str(text),
            GlyphText::Space => {}
        }
    }
    let numbered = !number.is_empty()
        && (number.bytes().all(|b| b.is_ascii_digit()) || is_roman(&number));
    let gap = before.last().map(|piece| last[0].x0 - piece.x1);
    numbered
        && gap.is_some_and(|gap| gap >= NUMBER_GAP * line.size)
        && frame.right - line.x1 <= 0.5 * line.size
}

/// Whether `line` ends in a dot leader and a page's number (figures or a
/// Roman numeral), as an entry of a table of contents does.
fn ends_in_a_leader(line: &Line) -> bool {
    let mut chars = line
        .pieces
        .iter()
        .flat_map(|piece| match &piece.text {
            GlyphText::Char(c) => vec![*c],
            GlyphText::Text(text) => text.chars().collect(),
            GlyphText::Space => Vec::new(),
        })
        .rev()
        .filter(|c| !c.is_whitespace())
        .peekable();
    let mut number = String::new();
    while let Some(c) = chars.next_if(|c| c.is_alphanumeric()) {
        number.insert(0, c);
    }
    let numbered = !number.is_empty()
        && (number.bytes().all(|b| b.is_ascii_digit()) || is_roman(&number));
    numbered
        && chars.take_while(|&c| matches!(c, '.' | '·' | '…')).count()
            >= LEADER_DOTS
}

/// Whether the sentence of `before` goes on into `line`: `before` ends in no
/// stop (`.`, `!`, `?`, `:`, `…`, closing quotation marks aside) and `line`
/// starts in lower case.
pub(crate) fn goes_on_reading(before: &Line, line: &Line) -> bool {
    let chars = |line: &Line| -> Vec<char> {
        line.pieces
            .iter()
            .flat_map(|piece| match &piece.text {
                GlyphText::Char(c) => vec![*c],
                GlyphText::Text(text) => text.chars().collect(),
                GlyphText::Space => Vec::new(),
            })
            .collect()
    };
    let last = chars(before)
        .into_iter()
        .rev()
        .find(|c| !matches!(c, '”' | '’' | '"' | '\'' | '»' | ')' | ']'));
    let first = line.pieces.iter().find_map(|piece| match &piece.text {
        GlyphText::Char(c) => Some(*c),
        GlyphText::Text(text) => text.chars().next(),
        GlyphText::Space => None,
    });
    !last.is_some_and(|c| matches!(c, '.' | '!' | '?' | ':' | '…'))
        && first.is_some_and(char::is_lowercase)
}

/// `lines`, one paragraph's, made: a heading by its size, or a paragraph.
fn paragraph(lines: &[Line], shown: &Shown<'_>) -> Pending {
    let mut builder = TextBuilder::new(shown);
    for line in lines {
        builder.line(line, 0);
    }
    if headings::by_size(lines, shown.body) {
        return Pending::Heading {
            built: builder.done(),
            size: lines[0].size,
            rank: None,
            from: HeadingFrom::Size,
        };
    }
    made(
        builder.done(),
        BlockKind::Paragraph,
        Part::Paragraph,
        &Nesting::default(),
        shown.looks,
    )
}
