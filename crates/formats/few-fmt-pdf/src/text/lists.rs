//! List items: a line whose first word is a bullet, or a number or letters
//! marking it, with text after it, whose next line, where the text goes on,
//! hangs under that text; the lines hanging there go on the item. A bullet
//! starts an item; a number or letters, or a mark running text uses too (a
//! dash, a star, a middle dot), only where its next line hangs, or a line
//! near it starts with the marker before or after it in its list (the same
//! bullet, `3.` by `4.`, `a)` by `b)`) at its place: so a sentence that
//! merely starts with a number, a paragraph's line that starts with one, a
//! dash or `E. coli`, and a numbered paragraph without a hanging indent stay
//! paragraphs. Items nest by where their markers or their text start.

use super::collect::GlyphText;
use super::lines::Line;

/// How far apart two places may be, in a line's size, and count as one:
/// markers, the edges of their text, a line hanging under a text.
const SAME_X: f32 = 0.6;

/// How many line pitches away a line may be that tells, by its marker, that a
/// numbered line is an item.
const NEAR_PITCHES: f32 = 3.0;

/// How much wider than the lines usually are apart a gap may be within an
/// item.
const ITEM_GAP: f32 = 1.6;

/// How much of the larger size two lines' sizes may differ by within an item.
const SIZE_CHANGE: f32 = 0.15;

/// The longest first word read as a marker, in characters: `(viii)`.
const LONGEST_MARKER: usize = 8;

/// The most figures a number marking an item has.
const MOST_FIGURES: usize = 3;

/// The most letters a Roman numeral marking an item has.
const MOST_NUMERALS: usize = 6;

/// Bullets as pages draw them, the Symbol and Wingdings fonts' among them.
const BULLETS: [char; 12] = [
    '•', '◦', '▪', '‣', '–', '*', '●', '■', '∙', '·', '\u{F0B7}', '\u{F0A7}',
];

/// Bullets running text uses too: a dash, a footnote's star, a middle dot.
const IN_RUNNING_TEXT: [char; 3] = ['–', '*', '·'];

/// A list's marker a line starts with.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Marker {
    /// The marker as the page draws it, the Symbol and Wingdings fonts'
    /// bullets as `•`.
    pub(crate) text: Box<str>,
    pub(crate) kind: Kind,
    /// Where it stands in its list: its number, or its letter's or Roman
    /// numeral's (`i` is both); none for a bullet.
    places: [Option<u32>; 2],
    /// How many of the line's pieces it takes.
    pub(crate) pieces: usize,
    /// Where it starts, and where the text after it starts (its edge), in
    /// points.
    pub(crate) x0: f32,
    pub(crate) edge: f32,
}

/// What marks an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A bullet; `sure` unless running text uses it too.
    Bullet { sure: bool },
    /// Figures or letters, written as `order` says; `number` for figures and
    /// a full stop (`7.`), the list's own numbering.
    Ordered { order: Order, number: Option<u32> },
}

/// How an ordered marker is written: figures or letters (a letter or a Roman
/// numeral, in either case), and around them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Order {
    figures: bool,
    form: Form,
}

/// What is around an ordered marker's figures or letters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// `1.`
    Stop,
    /// `1)`
    Bracket,
    /// `(1)`
    Brackets,
}

/// The marker `line` starts with, followed by text.
pub(crate) fn marker(line: &Line) -> Option<Marker> {
    let pieces = &line.pieces;
    let end = pieces.iter().skip(1).position(|piece| piece.space_before)? + 1;
    let mut word = String::new();
    for piece in &pieces[..end] {
        match &piece.text {
            GlyphText::Char(c) => word.push(*c),
            GlyphText::Text(text) => word.push_str(text),
            GlyphText::Space => {}
        }
        if word.chars().count() > LONGEST_MARKER {
            return None;
        }
    }
    let (kind, places) = kind_of(&word)?;
    let text = match word.as_str() {
        "\u{F0B7}" | "\u{F0A7}" => "•".into(),
        _ => word.into_boxed_str(),
    };
    Some(Marker {
        text,
        kind,
        places,
        pieces: end,
        x0: line.x0,
        edge: pieces[end].x0,
    })
}

/// What kind of marker `word` is, if one, and where it stands in its list.
fn kind_of(word: &str) -> Option<(Kind, [Option<u32>; 2])> {
    let mut chars = word.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && BULLETS.contains(&c)
    {
        let sure = !IN_RUNNING_TEXT.contains(&c);
        return Some((Kind::Bullet { sure }, [None, None]));
    }
    let (inner, form) = if let Some(inner) = word.strip_prefix('(') {
        (inner.strip_suffix(')')?, Form::Brackets)
    } else if let Some(inner) = word.strip_suffix('.') {
        (inner, Form::Stop)
    } else {
        (word.strip_suffix(')')?, Form::Bracket)
    };
    if !inner.is_empty()
        && inner.len() <= MOST_FIGURES
        && inner.bytes().all(|b| b.is_ascii_digit())
    {
        let figure: Option<u32> = inner.parse().ok();
        let number = figure.filter(|_| form == Form::Stop);
        let order = Order {
            figures: true,
            form,
        };
        return Some((Kind::Ordered { order, number }, [figure, None]));
    }
    let letter = (inner.len() == 1)
        .then(|| inner.bytes().next().filter(u8::is_ascii_alphabetic))
        .flatten()
        .map(|b| u32::from(b.to_ascii_lowercase() - b'a') + 1);
    let numeral = roman_value(inner);
    let kind = Kind::Ordered {
        order: Order {
            figures: false,
            form,
        },
        number: None,
    };
    (letter.is_some() || numeral.is_some())
        .then_some((kind, [letter, numeral]))
}

/// Whether `letters` are a Roman numeral as it is written, in one case, at
/// most six letters.
pub(crate) fn is_roman(letters: &str) -> bool {
    roman_value(letters).is_some()
}

/// The value of `letters` as a Roman numeral, when they are one as it is
/// written, in one case, at most six letters.
pub(crate) fn roman_value(letters: &str) -> Option<u32> {
    if letters.is_empty() || letters.len() > MOST_NUMERALS {
        return None;
    }
    let lower = letters.to_ascii_lowercase();
    if lower != letters && letters.to_ascii_uppercase() != letters {
        return None;
    }
    let value = |c: char| match c {
        'i' => Some(1),
        'v' => Some(5),
        'x' => Some(10),
        'l' => Some(50),
        'c' => Some(100),
        'd' => Some(500),
        'm' => Some(1000),
        _ => None,
    };
    let values = lower.chars().map(value).collect::<Option<Vec<u32>>>()?;
    let mut total: i64 = 0;
    for (at, &v) in values.iter().enumerate() {
        match values.get(at + 1) {
            Some(&next) if next > v => total -= i64::from(v),
            _ => total += i64::from(v),
        }
    }
    u32::try_from(total)
        .ok()
        .filter(|&total| roman(total) == lower)
}

/// `n` (1 to 3999) as a Roman numeral, in lower case.
fn roman(mut n: u32) -> String {
    const NUMERALS: [(u32, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}

/// Whether `line`, right after `before`, goes on with it: no wider gap than
/// an item's, no other size.
fn goes_on(before: &Line, line: &Line, pitch: f32) -> bool {
    line.baseline - before.baseline <= ITEM_GAP * pitch
        && (line.size - before.size).abs()
            <= SIZE_CHANGE * line.size.max(before.size)
}

/// Whether `line` starts under `x`.
fn under(line: &Line, x: f32) -> bool {
    (line.x0 - x).abs() <= SAME_X * line.size
}

/// The marker each of a region's `lines` starts an item with, if it does;
/// `fixed` says which are code or headings (never items), `pitch` how far
/// apart its lines usually are.
pub(crate) fn starts(
    lines: &[Line],
    fixed: &[bool],
    pitch: f32,
) -> Vec<Option<Marker>> {
    let markers: Vec<Option<Marker>> = lines
        .iter()
        .zip(fixed)
        .map(|(line, &fixed)| if fixed { None } else { marker(line) })
        .collect();
    let starts: Vec<bool> = (0..lines.len())
        .map(|at| {
            let Some(marker) = &markers[at] else {
                return false;
            };
            // The next line, where the text goes on into it: an item's hangs
            // under its text.
            let goes_on = lines.get(at + 1).is_some_and(|next| {
                !fixed[at + 1]
                    && markers[at + 1].is_none()
                    && goes_on(&lines[at], next, pitch)
            });
            let hangs = goes_on && under(&lines[at + 1], marker.edge);
            if goes_on && !hangs {
                return false;
            }
            match marker.kind {
                Kind::Bullet { sure: true } => true,
                _ => hangs || listed_near(lines, &markers, at, pitch),
            }
        })
        .collect();
    markers
        .into_iter()
        .zip(starts)
        .map(|(marker, starts)| marker.filter(|_| starts))
        .collect()
}

/// Whether a line within a few pitches of line `at` of `lines` starts, at the
/// place of its marker (or of its text), with the marker before or after it
/// in its list: the same bullet, or numbers or letters written alike one
/// before (above) or one after (below).
fn listed_near(
    lines: &[Line],
    markers: &[Option<Marker>],
    at: usize,
    pitch: f32,
) -> bool {
    let Some(this) = &markers[at] else {
        return false;
    };
    let line = &lines[at];
    let reach = NEAR_PITCHES * pitch;
    let tolerance = SAME_X * line.size;
    // Whether `marker`, `step` places on in the list (1 or -1), follows this
    // one there.
    let next_in_list =
        |marker: &Marker, step: i64| match (marker.kind, this.kind) {
            (Kind::Bullet { .. }, Kind::Bullet { .. }) => {
                marker.text == this.text
            }
            (
                Kind::Ordered { order: a, .. },
                Kind::Ordered { order: b, .. },
            ) if a == b => {
                this.places.iter().flatten().any(|&here| {
                    marker.places.iter().flatten().any(|&there| {
                        i64::from(there) - i64::from(here) == step
                    })
                })
            }
            _ => false,
        };
    let listed = |other: usize, step: i64| {
        markers[other].as_ref().is_some_and(|marker| {
            next_in_list(marker, step)
                && ((marker.x0 - this.x0).abs() <= tolerance
                    || (marker.edge - this.edge).abs() <= tolerance)
        })
    };
    let after = (at + 1..lines.len())
        .take_while(|&other| lines[other].baseline - line.baseline <= reach)
        .any(|other| listed(other, 1));
    let before = (0..at)
        .rev()
        .take_while(|&other| line.baseline - lines[other].baseline <= reach)
        .any(|other| listed(other, -1));
    after || before
}

/// Where the item starting at line `at` of `lines` with `marker` ends: past
/// the lines that hang under its text, go on from the line before and start
/// no item of their own.
pub(crate) fn item_end(
    lines: &[Line],
    fixed: &[bool],
    starts: &[Option<Marker>],
    (at, marker): (usize, &Marker),
    pitch: f32,
) -> usize {
    let mut end = at + 1;
    while end < lines.len()
        && !fixed[end]
        && starts[end].is_none()
        && goes_on(&lines[end - 1], &lines[end], pitch)
        && under(&lines[end], marker.edge)
    {
        end += 1;
    }
    end
}

/// How deep each of a run of items is (`items`: each one's marker, and its
/// line's size): items whose markers start within a little of one another, or
/// whose text does, are one depth (so markers of growing width, set left or
/// right, keep theirs); the leftmost 0.
pub(crate) fn depths(items: &[(&Marker, f32)]) -> Vec<u8> {
    let mut joined: Vec<usize> = (0..items.len()).collect();
    fn root(joined: &mut [usize], mut at: usize) -> usize {
        while joined[at] != at {
            joined[at] = joined[joined[at]];
            at = joined[at];
        }
        at
    }
    // Neighbours along each place, a little apart, join.
    for place in [|marker: &Marker| marker.x0, |marker: &Marker| marker.edge]
    {
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by(|&a, &b| {
            place(items[a].0).total_cmp(&place(items[b].0))
        });
        for pair in order.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let tolerance = SAME_X * items[a].1.max(items[b].1);
            if place(items[b].0) - place(items[a].0) <= tolerance {
                let (a, b) = (root(&mut joined, a), root(&mut joined, b));
                joined[a] = b;
            }
        }
    }
    // Depths left to right by where each group's text starts.
    let groups: Vec<usize> =
        (0..items.len()).map(|at| root(&mut joined, at)).collect();
    let mut leftmost = vec![f32::INFINITY; items.len()];
    for ((marker, _), &group) in items.iter().zip(&groups) {
        leftmost[group] = leftmost[group].min(marker.edge);
    }
    let mut order: Vec<usize> =
        (0..items.len()).filter(|&at| groups[at] == at).collect();
    order.sort_by(|&a, &b| leftmost[a].total_cmp(&leftmost[b]));
    let mut depth_of = vec![0; items.len()];
    for (depth, &group) in order.iter().enumerate() {
        depth_of[group] = u8::try_from(depth).unwrap_or(u8::MAX);
    }
    groups.iter().map(|&group| depth_of[group]).collect()
}

/// Whether `a` and `b` mark items of one list: the same bullet, or numbers or
/// letters written alike.
pub(crate) fn alike(a: &Marker, b: &Marker) -> bool {
    match (a.kind, b.kind) {
        (Kind::Bullet { .. }, Kind::Bullet { .. }) => a.text == b.text,
        (Kind::Ordered { order: a, .. }, Kind::Ordered { order: b, .. }) => {
            a == b
        }
        _ => false,
    }
}

/// For a run's items in order, each at its depth with a measure where it has
/// one (its number where it is numbered `n.`; its marker's width where it is
/// marked otherwise in order, `iv.`, `(a)`): the widest of the list it is in
/// (0 for one with none). A list goes on past deeper items, and ends at a
/// shallower item or one without a measure.
pub(crate) fn widest(items: &[(u8, Option<u32>)]) -> Vec<u32> {
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut lists: Vec<u32> = Vec::new();
    let mut of: Vec<Option<usize>> = Vec::with_capacity(items.len());
    for &(depth, number) in items {
        let depth = usize::from(depth);
        open.truncate(depth + 1);
        open.resize(depth + 1, None);
        match number {
            Some(n) => {
                let list = *open[depth].get_or_insert_with(|| {
                    lists.push(0);
                    lists.len() - 1
                });
                lists[list] = lists[list].max(n);
                of.push(Some(list));
            }
            None => {
                open[depth] = None;
                of.push(None);
            }
        }
    }
    of.into_iter()
        .map(|list| list.map_or(0, |list| lists[list]))
        .collect()
}
