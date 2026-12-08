//! Painting the bottom row: the status line with its rule, a message in it,
//! or the prompt.

use crate::ui::text::Cols;
use few_term::Frame;
use ratatui_core::style::Style;

use super::layout::{
    SegKind, Segment, StatusLayout, covering_message, keys_segments,
    message_segments, rule_span,
};
use super::{KEYS_END, Marker, MessageKind, StatusInfo};
use crate::ui::palette::Role;
use crate::ui::text::tail_fitting;

/// Least space between the left part of the prompt and its right hint.
const HINT_GAP: usize = 2;
const RULE: char = '─';

/// Blanks row `y`; false when the row is outside the frame.
fn clear_row(f: &mut Frame, y: u16) -> bool {
    if y >= f.height() {
        return false;
    }
    for x in 0..f.width() {
        f.buf[(x, y)].reset();
    }
    true
}

/// The pieces of `text` and their styles; unstyled spaces stay between them.
type Spans<'a> = Vec<(&'a str, Style)>;

/// `keys label · keys label`: an item's keys, all it holds before its
/// [`KEYS_END`], Bold Cyan; labels and `·` gray.
fn hint_spans(text: &str) -> Spans<'_> {
    let plain = Style::new();
    let mut out = Vec::new();
    for (i, item) in text.split(" · ").enumerate() {
        if i > 0 {
            out.extend([
                (" ", plain),
                ("·", Role::Secondary.style()),
                (" ", plain),
            ]);
        }
        match item.split_once(KEYS_END) {
            Some((keys, label)) => out.extend([
                (keys, Role::HintKey.style()),
                (" ", plain),
                (label, Role::Secondary.style()),
            ]),
            None => out.push((item, Role::HintKey.style())),
        }
    }
    out
}

impl Segment {
    /// The styled pieces of the segment's text.
    fn spans(&self) -> Spans<'_> {
        let text = self.text.as_str();
        let plain = Style::new();
        match self.kind {
            SegKind::Name => vec![(text, Role::FileName.style())],
            SegKind::Message(kind) => vec![(text, kind.role().style())],
            // The word before the numbers (`lines`, `rows`), when it shows.
            SegKind::Lines => match text.split_once(' ') {
                Some((word, rest)) if !word.is_empty() => {
                    vec![
                        (word, Role::Secondary.style()),
                        (" ", plain),
                        (rest, plain),
                    ]
                }
                _ => vec![(text, plain)],
            },
            SegKind::Percent(marker) => {
                let role = match marker {
                    Marker::None => Role::Percent,
                    Marker::End => Role::PercentAtEnd,
                    Marker::Following => Role::Following,
                };
                vec![(text, role.style())]
            }
            SegKind::Hints => hint_spans(text),
        }
    }
}

/// Writes `spans` from `(x, y)`, at most `max` columns in all.
fn put_spans(
    f: &mut Frame,
    x: u16,
    y: u16,
    max: usize,
    spans: &[(&str, Style)],
) {
    let (mut x, mut left) = (x, max);
    for (text, style) in spans {
        if left == 0 {
            break;
        }
        let (end, _) = f.buf.set_stringn(x, y, text, left, *style);
        left -= usize::from(end - x);
        x = end;
    }
}

/// Writes `seg`, blanking one padding cell on each side first.
fn put_padded(f: &mut Frame, y: u16, seg: &Segment) {
    let w = f.width();
    let x = seg.x;
    let from = x.saturating_sub(1);
    let to = (x as usize + seg.text.cols() + 1).min(usize::from(w)) as u16;
    for cx in from..to {
        f.buf[(cx, y)].reset();
    }
    put_spans(f, x, y, usize::from(w.saturating_sub(x)), &seg.spans());
}

/// The status row: the text segments and, in the free span between them and
/// the hints, a dim `─` rule as long as the reading position
/// (`1 + floor((span − 1) × percent / 100)` cells of the span). The rule
/// never runs under, between or behind any text, and is left out when the
/// span is empty or there is no position (`None`).
pub fn draw_status(
    f: &mut Frame,
    y: u16,
    layout: &StatusLayout,
    percent: Option<u8>,
) {
    if !clear_row(f, y) {
        return;
    }
    let rule = rule_span(layout, usize::from(f.width()));
    if let Some(percent) = percent
        && !rule.is_empty()
    {
        let len = 1 + (rule.len() - 1) * usize::from(percent.min(100)) / 100;
        for x in rule.start..rule.start + len {
            f.buf[(x as u16, y)]
                .set_char(RULE)
                .set_style(Role::Secondary.style());
        }
    }
    for seg in &layout.left {
        put_padded(f, y, seg);
    }
    if let Some(seg) = &layout.right {
        put_padded(f, y, seg);
    }
}

/// The keys line in row `y`: `keys` (`/ find · ? help · q quit`)
/// right-aligned, ending in the last column but one, as many of them as
/// fit; a blank row without them.
pub fn draw_keys(f: &mut Frame, y: u16, keys: &str) {
    draw_status(f, y, &keys_segments(keys, f.width()), None);
}

/// A one-shot message in the status row: it replaces the name and `lines`
/// segments (truncated with `…`) while the percentage, rule and hints stay.
pub fn draw_message(
    f: &mut Frame,
    y: u16,
    msg: &str,
    kind: MessageKind,
    i: &StatusInfo,
    hints: &str,
) {
    let layout = message_segments(msg, kind, i, hints, f.width());
    draw_status(f, y, &layout, i.percent);
}

/// A one-shot message alone in row `y`, for a window without the status
/// line: the row is blanked and the message starts in column 1, cut with `…`
/// at its end when the row is too short for it.
pub fn draw_lone_message(
    f: &mut Frame,
    y: u16,
    msg: &str,
    kind: MessageKind,
) {
    match covering_message(msg, kind, "", usize::from(f.width())) {
        // A message has no rule, whatever the percentage.
        Some(layout) => draw_status(f, y, &layout, None),
        None => {
            clear_row(f, y);
        }
    }
}

/// `label`, the input (scrolled so its end stays visible) and a right-aligned
/// hint, followed by ` · N matches` when the live match `count` is known
/// (green, red at zero); the right part is dropped when it would crowd the
/// input. Replaces the whole row (no rule). Returns the cursor column.
pub fn draw_prompt(
    f: &mut Frame,
    y: u16,
    label: &str,
    input: &str,
    hint: &str,
    count: Option<u64>,
) -> u16 {
    let w = usize::from(f.width());
    if w == 0 || !clear_row(f, y) {
        return 0;
    }
    let label_w = label.cols().min(w);
    let avail = w - label_w;
    let count_text = count.map(|n| match n {
        1 => "1 match".to_owned(),
        n => format!("{n} matches"),
    });
    let mut spans = hint_spans(hint);
    if let Some(text) = &count_text {
        if !hint.is_empty() {
            spans.extend([
                (" ", Style::new()),
                ("·", Role::Secondary.style()),
            ]);
            spans.push((" ", Style::new()));
        }
        let role = if count == Some(0) {
            Role::NoMatches
        } else {
            Role::MatchCount
        };
        spans.push((text, role.style()));
    }
    let right_w: usize = spans.iter().map(|(t, _)| t.cols()).sum();
    let input_w = input.cols();
    let shown = if input_w < avail {
        input
    } else {
        tail_fitting(input, avail.saturating_sub(1))
    };
    f.buf.set_stringn(0, y, label, w, Role::PromptLabel.style());
    f.buf
        .set_stringn(label_w as u16, y, shown, avail, Style::new());
    if right_w > 0 && label_w + input_w + 1 + HINT_GAP + right_w <= w {
        put_spans(f, (w - right_w) as u16, y, right_w, &spans);
    }
    (label_w + shown.cols()).min(w - 1) as u16
}
