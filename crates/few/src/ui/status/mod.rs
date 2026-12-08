//! The bottom of the window: the status line (text, and a progress rule in
//! the free space between the text and the key hints), the keys line under
//! it, the find/goto prompt and transient messages.

mod draw;
mod layout;
#[cfg(test)]
mod tests;

use few_doc::{LineNumber, Unit};
use few_opts::Options;

use super::palette::Role;

pub use draw::{
    draw_keys, draw_lone_message, draw_message, draw_prompt, draw_status,
};
pub use layout::status_segments;

/// What the status line reports about the reading position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusInfo {
    pub name: String,
    /// What the text is encoded in, said after the name, when it isn't UTF-8.
    pub encoding: Option<&'static str>,
    pub first_line: LineNumber,
    pub last_line: LineNumber,
    pub total: Option<u64>,
    /// Digits the line count is sized for (the gutter's source): the `lines`
    /// slot is as wide as if `A`, `B` and `N` all had this many.
    pub digits: u32,
    /// The reading position; `None` while there is no end to measure it by
    /// (text still arriving).
    pub percent: Option<u8>,
    pub at_end: bool,
    pub following: bool,
    /// What follows the name.
    pub detail: Detail,
}

/// What the status row shows between the name and the percentage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Detail {
    /// `lines A–B/N`, from the line numbers above.
    Lines,
    /// `rows A–B/N`: a table's rows, numbered as lines are.
    Rows,
    /// `page A–B/N`: a book, its units (a PDF's pages) numbered as lines
    /// are; then ` · 150%` when its pages are zoomed from their fit.
    Units {
        /// What its units are.
        unit: Unit,
        /// The zoom asked, when not the fit.
        zoom: Option<u16>,
    },
    /// A text in place of the lines: an image's format and size.
    Text(String),
    /// Nothing: the document has no lines (an empty file).
    Nothing,
}

impl StatusInfo {
    /// What the position shows besides a plain percentage: following
    /// overrides the end, which needs a percentage.
    #[must_use]
    pub fn marker(&self) -> Marker {
        if self.following {
            Marker::Following
        } else if self.at_end && self.percent.is_some() {
            Marker::End
        } else {
            Marker::None
        }
    }

    /// The columns of `A–B/N` when all three have `digits` digits.
    #[must_use]
    fn numbers_slot(&self) -> usize {
        3 * self.digits as usize + 2
    }
}

/// Why a one-shot message is shown, which decides its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    /// Information: `Wrapped to the top`, toggle results.
    Notice,
    /// Something failed or found nothing: `Can't …`, `No matches …`.
    Error,
}

impl MessageKind {
    fn role(self) -> Role {
        match self {
            MessageKind::Notice => Role::Notice,
            MessageKind::Error => Role::Error,
        }
    }
}

/// What stands between a hint item's keys and what they do (`[ ] c`, then
/// `headings`): a no-break space, as wide as the space it is drawn as. All
/// of an item before it is drawn as keys, however many there are and
/// whatever spells them; all after it as what they do, however many words.
pub const KEYS_END: char = '\u{a0}';

/// Hint items as the bottom rows draw them, `keys => what` each:
/// `hint_items!("[ ] c" => "headings", "q" => "quit")` is `[ ] c headings ·
/// q quit`, each item's keys ending at [`KEYS_END`].
macro_rules! hint_items {
    (
        $keys:literal => $what:literal
        $(, $more_keys:literal => $more_what:literal)* $(,)?
    ) => {
        concat!(
            $keys, '\u{a0}', $what
            $(, " \u{b7} ", $more_keys, '\u{a0}', $more_what)*
        )
    };
}
pub(crate) use hint_items;

/// What the percentage slot shows besides a plain percentage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marker {
    /// `P%`.
    None,
    /// `100%` at the end of the document, in green.
    End,
    /// `following`, in place of the percentage.
    Following,
}

/// What the bottom of the window holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bottom {
    /// No status line: the text takes every row, and a message or a prompt
    /// is drawn over its last one while it shows.
    Text,
    /// The status row, the keys at its right.
    StatusRow,
    /// The status line, and under it the keys line, where messages and
    /// prompts show.
    TwoLines,
}

/// The fewest rows a window shows the keys line in.
pub const KEYS_LINE_ROWS: u16 = 12;

impl Bottom {
    /// What the bottom of a window `height` rows tall holds: the status
    /// line unless it is turned off, and the keys line under it when it is
    /// asked for (`keys_line`) and the window has at least
    /// [`KEYS_LINE_ROWS`] rows.
    #[must_use]
    pub fn of(height: u16, status_line: bool, keys_line: bool) -> Bottom {
        match (status_line, keys_line && height >= KEYS_LINE_ROWS) {
            (false, _) => Bottom::Text,
            (true, false) => Bottom::StatusRow,
            (true, true) => Bottom::TwoLines,
        }
    }

    /// What the bottom of a window `height` rows tall holds as `opts` say:
    /// the keys line where it is asked for (`--keys-line`, `keys-line =
    /// true`), else where the preset shows it, unless `--no-hints` leaves
    /// it no keys (the status row alone then, as without it).
    #[must_use]
    pub fn with(height: u16, opts: &Options) -> Bottom {
        let keys = opts.keys_line.unwrap_or_else(|| {
            opts.keys_line_asked_or_preset() && opts.hints
        });
        Bottom::of(height, opts.status_line, keys)
    }

    /// The rows it takes from the text.
    #[must_use]
    pub const fn rows(self) -> u16 {
        match self {
            Bottom::Text => 0,
            Bottom::StatusRow => 1,
            Bottom::TwoLines => 2,
        }
    }
}

/// The rows the text gets in a window `height` rows tall: all but those
/// the `bottom` lines take.
#[must_use]
pub fn text_rows(height: u16, bottom: Bottom) -> u16 {
    height.saturating_sub(bottom.rows())
}

/// `floor(100 × fraction)`, clamped to 0..=100. A fraction worked out in
/// floating point a hair under a whole percentage counts as it (`0.29 ×
/// 100` is 28.999…), so a place at n % reads n %.
#[must_use]
pub fn percent(fraction: f64) -> u8 {
    if fraction.is_nan() {
        return 0;
    }
    (fraction * 100.0 + 1e-9).floor().clamp(0.0, 100.0) as u8
}
