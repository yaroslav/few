//! Where the status row's texts go: the name, `lines`, the percentage slot
//! and the hints, or a message in their place, decided at slot widths so
//! nothing moves while scrolling.

use std::borrow::Cow;
use std::ops::Range;

use few_doc::{LineNumber, Unit};

use super::{Detail, Marker, MessageKind, StatusInfo};
use crate::ui::text::{Cols, Cut, shorten, tail_fitting};

/// What a status segment's text is, which decides how it is styled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegKind {
    Name,
    /// `lines A–B/N`.
    Lines,
    /// `P%`, or `following`, per the marker.
    Percent(Marker),
    Message(MessageKind),
    /// `key label · key label`.
    Hints,
}

/// One status text: its start column (unpadded), text and kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub x: u16,
    pub text: String,
    pub kind: SegKind,
}

impl Segment {
    pub fn new(x: u16, text: &str, kind: SegKind) -> Segment {
        Segment {
            x,
            text: text.to_owned(),
            kind,
        }
    }

    /// The hints as `shown`, from column `x`.
    fn hints(x: u16, shown: Shown) -> Segment {
        Segment {
            x,
            text: shown.text(),
            kind: SegKind::Hints,
        }
    }
}

/// Where the status text goes. `draw_status` blanks one padding cell on both
/// sides of each segment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusLayout {
    /// `NAME`, `lines A–B/N`, `P%` (or `following`); the percentage segment
    /// is always last.
    pub left: Vec<Segment>,
    pub right: Option<Segment>,
}

fn line_text(n: LineNumber) -> String {
    match n {
        LineNumber::Known(n) => n.to_string(),
        _ => "…".to_owned(),
    }
}

/// The columns the rule may run in: from one blank cell after the last left
/// text to one blank cell before the hints (the row's end without hints).
/// An empty span has no rule.
pub(super) fn rule_span(layout: &StatusLayout, width: usize) -> Range<usize> {
    // A message that covers the percentage hides the rule too.
    if matches!(
        layout.left.last(),
        Some(s) if matches!(s.kind, SegKind::Message(_))
    ) {
        return 0..0;
    }
    let start = layout
        .left
        .last()
        .map_or(0, |s| usize::from(s.x) + s.text.cols() + 1);
    let end = layout
        .right
        .as_ref()
        .map_or(width, |h| usize::from(h.x).saturating_sub(1).min(width));
    start..end.max(start)
}

/// What stands between two hint items.
const SEPARATOR: &str = " · ";

/// What of the hints shows: the first of the commands (all, some or none)
/// and, after them, help and quit or help alone (`keys`). Both are slices
/// of the hints, drawn with a separator between them.
#[derive(Clone, Copy, Debug)]
struct Shown<'a> {
    commands: &'a str,
    keys: &'a str,
}

impl Shown<'_> {
    /// Whether both parts are there, a separator between them.
    fn joined(self) -> bool {
        !self.commands.is_empty() && !self.keys.is_empty()
    }

    fn cols(self) -> usize {
        let between = if self.joined() { SEPARATOR.cols() } else { 0 };
        self.commands.cols() + between + self.keys.cols()
    }

    fn text(self) -> String {
        let len = self.commands.len() + SEPARATOR.len() + self.keys.len();
        let mut text = String::with_capacity(len);
        text.push_str(self.commands);
        if self.joined() {
            text.push_str(SEPARATOR);
        }
        text.push_str(self.keys);
        text
    }
}

/// The hints as they give way on a row too narrow for them, widest first:
/// the whole text, then the commands one at a time from the right, then
/// quit, then help. The last two items are help and quit; any before them
/// are commands. Nothing without hints.
fn hint_steps<'a>(hints: &'a str) -> impl Iterator<Item = Shown<'a>> {
    let quit = hints.rfind(SEPARATOR);
    let help = quit.and_then(|at| hints[..at].rfind(SEPARATOR));
    let keys_at = help.map_or(0, |at| at + SEPARATOR.len());
    let keys = &hints[keys_at..];
    // Help alone, once quit has given way.
    let help_alone = quit.map(|at| &hints[keys_at..at]);
    let widest = Shown {
        commands: help.map_or("", |at| &hints[..at]),
        keys,
    };
    let narrower = move |now: &Shown<'a>| match now.commands.rfind(SEPARATOR)
    {
        // A command fewer, from the right.
        Some(at) => Some(Shown {
            commands: &now.commands[..at],
            keys,
        }),
        None if !now.commands.is_empty() => {
            Some(Shown { commands: "", keys })
        }
        // Then quit gives way, then help.
        None if now.keys.len() == keys.len() => {
            help_alone.map(|help| Shown {
                commands: "",
                keys: help,
            })
        }
        None => None,
    };
    std::iter::successors(Some(widest), narrower)
        .filter(|shown| !shown.commands.is_empty() || !shown.keys.is_empty())
}

/// A text and the slot (columns) it is placed in. The text is left-aligned
/// in its slot, except the percentage, which is right-aligned so it sits
/// right before the rule.
struct Item<'a> {
    text: &'a str,
    kind: SegKind,
    slot: usize,
}

impl<'a> Item<'a> {
    fn new(text: &'a str, kind: SegKind, slot: usize) -> Item<'a> {
        Item {
            text,
            kind,
            slot: slot.max(text.cols()),
        }
    }
}

/// Places the items' slots left to right from column 1 (three blank cells
/// between them) and `hints` flush right, leaving the last column blank.
/// Hints need a blank cell on each side of the (possibly empty) rule span.
/// `None` when they do not fit.
fn place(
    items: &[Item],
    hints: Option<Shown>,
    width: usize,
) -> Option<StatusLayout> {
    let total: usize = items.iter().map(|i| i.slot).sum::<usize>()
        + 3 * items.len().saturating_sub(1);
    // The padding cell after the last text must be inside the row.
    if 1 + total + 1 > width {
        return None;
    }
    let mut col = 1;
    let mut left = Vec::with_capacity(items.len());
    for it in items {
        let pad = match it.kind {
            SegKind::Percent(_) => it.slot - it.text.cols(),
            _ => 0,
        };
        left.push(Segment::new((col + pad) as u16, it.text, it.kind));
        col += it.slot + 3;
    }
    let right = match hints {
        Some(h) => {
            let x = width.checked_sub(1 + h.cols())?;
            if x < 1 + total + 2 {
                return None;
            }
            Some(Segment::hints(x as u16, h))
        }
        None => None,
    };
    Some(StatusLayout { left, right })
}

/// What the row shows left of the percentage.
struct Row<'a> {
    /// The name, or the one-shot message that replaces name and `lines`.
    first: &'a str,
    /// For a name: the name itself, and the encoding said after it (see
    /// [`fitted_name`]), so that gives way first when the name is cut.
    name: Option<(&'a str, Option<&'a str>)>,
    /// What `first` is.
    kind: SegKind,
    cut: Cut,
    /// The first text's slot while the row is whole; a message's takes in
    /// the `lines` segment's area.
    slot: usize,
    /// Its slot once `lines` gave way.
    alone_slot: usize,
    /// The `lines` text and its slot.
    lines: Option<(&'a str, usize)>,
}

/// Lays out the row's texts, the `tail` (percentage and marker) and hints,
/// giving space up in this order: hint items (the commands one at a time
/// from the right, then quit, then help), `lines`, the first text
/// (shortened), the marker. The percentage stays while it fits. Every
/// decision is made at slot widths.
fn layout_row(
    row: &Row,
    tail: &Tail,
    hints: &str,
    width: usize,
) -> StatusLayout {
    let (first, first_kind) = (row.first, row.kind);
    let (pct, marker) = (tail.pct.as_str(), tail.marker);
    let tail_slot = tail.slot;
    let tail = tail.text.as_str();
    let pct_item = Item::new(tail, SegKind::Percent(marker), tail_slot);
    let first_full = row.fit(row.slot);
    let mut full: Vec<Item> = Vec::new();
    if !first.is_empty() {
        full.push(Item::new(&first_full, first_kind, row.slot));
    }
    full.extend(
        row.lines
            .map(|(text, slot)| Item::new(text, SegKind::Lines, slot)),
    );
    full.push(pct_item);
    for shown in hint_steps(hints) {
        if let Some(l) = place(&full, Some(shown), width) {
            return l;
        }
    }
    if let Some(l) = place(&full, None, width) {
        return l;
    }
    // Drop `lines`, then shorten the first segment into what is left.
    let first_alone = row.fit(row.alone_slot);
    let mut short_row: Vec<Item> = Vec::new();
    if !first.is_empty() && row.alone_slot >= 1 {
        short_row.push(Item::new(&first_alone, first_kind, row.alone_slot));
    }
    short_row.push(Item::new(tail, SegKind::Percent(marker), tail_slot));
    if let Some(l) = place(&short_row, None, width) {
        return l;
    }
    let budget = width.saturating_sub(tail_slot + 5);
    if !first.is_empty() && budget >= 1 {
        let short = row.fit(budget);
        if let Some(l) = place(
            &[
                Item::new(&short, first_kind, budget),
                Item::new(tail, SegKind::Percent(marker), tail_slot),
            ],
            None,
            width,
        ) {
            return l;
        }
    }
    let alone = [
        Item::new(tail, SegKind::Percent(marker), tail_slot),
        Item::new(pct, SegKind::Percent(Marker::None), PERCENT_SLOT),
    ];
    for only in alone {
        if let Some(l) = place(&[only], None, width) {
            return l;
        }
    }
    // No room for padding: the percentage alone, from column 0.
    let text = tail_fitting(pct, width);
    StatusLayout {
        left: vec![Segment::new(0, text, SegKind::Percent(Marker::None))],
        right: None,
    }
}

/// `100%`: the widest percentage without a marker.
const PERCENT_SLOT: usize = 4;
/// The least span the rule keeps before the word `lines` gives way.
const MIN_RULE_WITH_WORD: usize = 12;

/// The percentage segment: the percentage alone, what the slot shows (the
/// percentage, or `following`) and the slot: as wide as `100%` (`following`
/// in follow mode). Without a percentage the slot is blank, at its width.
struct Tail {
    pct: String,
    text: String,
    marker: Marker,
    slot: usize,
}

impl Tail {
    fn of(i: &StatusInfo) -> Tail {
        let pct = i.percent.map_or_else(String::new, |p| format!("{p}%"));
        let marker = i.marker();
        let (text, slot) = match marker {
            Marker::Following => ("following".to_owned(), "following".cols()),
            Marker::End | Marker::None => (pct.clone(), "100%".cols()),
        };
        Tail {
            pct,
            text,
            marker,
            slot,
        }
    }
}

/// The word before a book's numbers, as its units are called: `page `.
fn unit_word(unit: Unit) -> &'static str {
    match unit {
        Unit::Page => "page ",
        Unit::Part => "part ",
    }
}

/// How the `lines` segment is laid out.
struct LinesPlan {
    /// Whether it starts with its word (`lines`, or a table's `rows`).
    word: bool,
    /// Its slot.
    slot: usize,
}

/// The segment after the name and its slot: `lines A–B/N` (`rows A–B/N`
/// for a table; see [`lines_plan`]), the text in its place, or none.
fn detail_segment(
    i: &StatusInfo,
    name: &str,
    tail: &Tail,
    hints: &str,
    width: usize,
) -> Option<(String, usize)> {
    let (word, zoom) = match &i.detail {
        Detail::Lines => ("lines ", None),
        Detail::Rows => ("rows ", None),
        Detail::Units { unit, zoom } => (unit_word(*unit), *zoom),
        Detail::Text(text) => return Some((text.clone(), text.cols())),
        Detail::Nothing => return None,
    };
    let zoom =
        zoom.map_or_else(String::new, |percent| format!(" · {percent}%"));
    let plan = lines_plan(i, name, word, zoom.cols(), tail, hints, width);
    let numbers = format!(
        "{}–{}/{}",
        line_text(i.first_line),
        line_text(i.last_line),
        i.total.map_or_else(|| "…".to_owned(), |t| t.to_string()),
    );
    // The word keeps the slot's left edge, the numbers its right edge.
    let numbers_slot = i.numbers_slot();
    let word = if plan.word { word } else { "" };
    Some((format!("{word}{numbers:>numbers_slot$}{zoom}"), plan.slot))
}

/// How the `lines` segment is laid out: its `word` (and the space after it)
/// stays unless keeping it would leave the rule's span shorter than
/// [`MIN_RULE_WITH_WORD`] cells. Decided from the slot widths only, so it
/// never flips while scrolling. `after` is what follows the numbers (a
/// zoom), its width.
fn lines_plan(
    i: &StatusInfo,
    shown_name: &str,
    word: &str,
    after: usize,
    tail: &Tail,
    hints: &str,
    width: usize,
) -> LinesPlan {
    let numbers = i.numbers_slot() + after;
    let with_word = word.cols() + numbers;
    let name = shown_name.cols();
    let mut items = Vec::new();
    if name > 0 {
        items.push(Item::new(shown_name, SegKind::Name, name));
    }
    items.push(Item::new("", SegKind::Lines, with_word));
    items.push(Item::new("", SegKind::Percent(Marker::None), tail.slot));
    let word = place(&items, hint_steps(hints).next(), width)
        .is_some_and(|l| rule_span(&l, width).len() >= MIN_RULE_WITH_WORD);
    LinesPlan {
        word,
        slot: if word { with_word } else { numbers },
    }
}

/// The name as the row shows it, with the encoding after it (see
/// [`fitted_name`]): at most half of the row's width. Decided from the width,
/// the name and the encoding alone, so the slots never move while scrolling;
/// a name within the cap, said alone, is borrowed.
fn capped_name<'a>(
    name: &'a str,
    encoding: Option<&str>,
    width: usize,
) -> Cow<'a, str> {
    fitted_name(name, encoding, width / 2)
}

/// The columns of the name that show at least beside its encoding: in less
/// room the encoding gives way first.
const NAME_BESIDE_ENCODING: usize = 4;

/// `name`, then ` · ENCODING` when there is one, in at most `room` columns:
/// the name cut in the middle so both fit while at least
/// [`NAME_BESIDE_ENCODING`] of its columns show, else the name alone, cut in
/// the middle when it is wider than `room`.
fn fitted_name<'a>(
    name: &'a str,
    encoding: Option<&str>,
    room: usize,
) -> Cow<'a, str> {
    if let Some(encoding) = encoding {
        let said = format!(" · {encoding}");
        let left = room.saturating_sub(said.cols());
        if name.cols() <= left {
            return Cow::Owned(format!("{name}{said}"));
        }
        if left >= NAME_BESIDE_ENCODING {
            return Cow::Owned(format!(
                "{}{said}",
                shorten(name, left, Cut::Middle)
            ));
        }
    }
    if name.cols() <= room {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(shorten(name, room, Cut::Middle))
    }
}

impl Row<'_> {
    /// The first text in at most `room` columns: a name with its encoding
    /// (see [`fitted_name`]), or else the first text cut as it is.
    fn fit(&self, room: usize) -> Cow<'_, str> {
        match self.name {
            Some((name, Some(encoding))) => {
                fitted_name(name, Some(encoding), room)
            }
            _ => Cow::Owned(shorten(self.first, room, self.cut)),
        }
    }
}

/// The status line's text segments for a row `width` columns wide.
///
/// ```text
///  NAME   lines A–B/N   P% ─────── HINTS
/// ```
///
/// A table counts `rows A–B/N`; an image's format and size take the place of
/// `lines A–B/N`; a document without lines leaves it out.
#[must_use]
pub fn status_segments(
    i: &StatusInfo,
    hints: &str,
    width: u16,
) -> StatusLayout {
    let width = usize::from(width);
    let tail = Tail::of(i);
    let shown_name = capped_name(&i.name, i.encoding, width);
    let detail = detail_segment(i, &shown_name, &tail, hints, width);
    let name = shown_name.cols();
    let row = Row {
        first: &shown_name,
        name: Some((&i.name, i.encoding)),
        kind: SegKind::Name,
        cut: Cut::Middle,
        slot: name,
        alone_slot: name,
        lines: detail.as_ref().map(|(text, slot)| (text.as_str(), *slot)),
    };
    layout_row(&row, &tail, hints, width)
}

/// Like [`status_segments`] with `msg` in place of the name and `lines`
/// segments: it takes their area, so the percentage slot, rule and hints
/// stay where the status row has them.
pub(super) fn message_segments(
    msg: &str,
    kind: MessageKind,
    i: &StatusInfo,
    hints: &str,
    width: u16,
) -> StatusLayout {
    let width = usize::from(width);
    let tail = Tail::of(i);
    let shown_name = capped_name(&i.name, i.encoding, width);
    let slot = detail_segment(i, &shown_name, &tail, hints, width)
        .map_or(0, |(_, slot)| slot);
    let name = shown_name.cols();
    let area = match (name, slot) {
        (0, slot) => slot,
        (name, 0) => name,
        (name, slot) => name + 3 + slot,
    };
    // The message stays in the name and lines area only when it fits there
    // and the row has room for that area and the percentage slot.
    let in_place = msg.cols() <= area
        && place(
            &[
                Item::new("", SegKind::Message(kind), area),
                Item::new("", SegKind::Percent(Marker::None), tail.slot),
            ],
            None,
            width,
        )
        .is_some();
    if !in_place && let Some(l) = covering_message(msg, kind, hints, width) {
        return l;
    }
    let row = Row {
        first: msg,
        name: None,
        kind: SegKind::Message(kind),
        cut: Cut::End,
        slot: area,
        alone_slot: name,
        lines: None,
    };
    layout_row(&row, &tail, hints, width)
}

/// The keys line: `keys` flush right, the last column left blank, giving
/// up items as the status row's hints do on a narrow row (the commands
/// one at a time from the right, then quit, then help); nothing at all
/// without keys or room.
pub(super) fn keys_segments(keys: &str, width: u16) -> StatusLayout {
    let width = usize::from(width);
    let right = hint_steps(keys)
        .find(|shown| shown.cols() + 2 <= width)
        .map(|shown| {
            Segment::hints((width - 1 - shown.cols()) as u16, shown)
        });
    StatusLayout {
        left: Vec::new(),
        right,
    }
}

/// A message longer than the name and `lines` area: it covers the
/// percentage slot and the rule too, up to the blank cell before the hints.
/// When it is longer still, hint items give way as on a narrow row (the
/// commands from the right, then quit, then help) until it fits (they come
/// back with the next key); only a message longer than the whole row is cut
/// with `…`. Without hints the message is alone in the row. `None` when no
/// column is left.
pub(super) fn covering_message(
    msg: &str,
    kind: MessageKind,
    hints: &str,
    width: usize,
) -> Option<StatusLayout> {
    let want = msg.cols();
    // The hints shown and their columns; none take none.
    let budget_of = |cols: Option<usize>| match cols {
        None => width.saturating_sub(2),
        Some(cols) => width.saturating_sub(1 + cols).saturating_sub(2),
    };
    let shown = hint_steps(hints)
        .map(|h| Some((h, h.cols())))
        .chain([None])
        .find(|h| budget_of(h.map(|(_, cols)| cols)) >= want)
        .flatten();
    let budget = budget_of(shown.map(|(_, cols)| cols));
    if budget == 0 {
        return None;
    }
    let text = shorten(msg, budget, Cut::End);
    let right =
        shown.map(|(h, cols)| Segment::hints((width - 1 - cols) as u16, h));
    Some(StatusLayout {
        left: vec![Segment::new(1, &text, SegKind::Message(kind))],
        right,
    })
}
