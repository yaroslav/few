//! How a table's cells look by what they hold: numbers, dates and times,
//! `true` and `false`, and the words for a value that is missing.

use std::ops::RangeInclusive;

use csvwalker::is_number;
use ratatui_core::style::Style;

/// How the cells of a table's rows look by what they hold, the header's
/// never: each `None` leaves such cells in the text's own look. What a cell
/// holds is told from its text with the spaces around it left out; a cell
/// showing a control character holds none of these.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CsvLooks {
    /// A cell holding a number (see [`is_number`]).
    pub number: Option<Style>,
    /// A cell holding a date or a time of day in one of ISO 8601's forms
    /// (`2026-10-09`, `2026-10-09T10:00:00Z`, `2026-10-09 10:00`,
    /// `10:00:01`), or `true` or `false` in any case.
    pub constant: Option<Style>,
    /// A cell holding just a word for a value that is missing: `NULL`,
    /// `null`, `NA`, `N/A`, `NaN`, `None`, `nil` or `-`.
    pub missing: Option<Style>,
}

/// The words for a missing value, as they are written.
const MISSING: [&str; 8] =
    ["NULL", "null", "NA", "N/A", "NaN", "None", "nil", "-"];

impl CsvLooks {
    /// The look of a cell of a row whose text is `text`, when it holds what
    /// has one.
    pub(crate) fn of(&self, text: &str) -> Option<Style> {
        let text = text.trim();
        if text.is_empty() {
            None
        } else if MISSING.contains(&text) {
            self.missing
        } else if is_number(text) {
            self.number
        } else if is_date_or_time(text.as_bytes()) || is_boolean(text) {
            self.constant
        } else {
            None
        }
    }
}

fn is_boolean(text: &str) -> bool {
    text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("false")
}

/// Whether `text` is a date or a time of day in one of ISO 8601's forms, each
/// field in its range (month 1 to 12, day 1 to 31, hour 0 to 23, minute 0 to
/// 59, second 0 to 60):
///
/// - a date, `YYYY-MM-DD`;
/// - a date, `T` or a space, a time `HH:MM`, `HH:MM:SS` or `HH:MM:SS.fff`,
///   and perhaps a zone, `Z` or `+HH:MM` or `-HH:MM`;
/// - a time of day alone, `HH:MM` or `HH:MM:SS`.
fn is_date_or_time(text: &[u8]) -> bool {
    match date(text) {
        Some([]) => true,
        Some([b'T' | b' ', time @ ..]) => is_time_and_zone(time),
        Some(_) => false,
        None => clock(text, false) == Some(&[]),
    }
}

/// `YYYY-MM-DD` at the start of `text`: what follows it.
fn date(text: &[u8]) -> Option<&[u8]> {
    field(text, 0, 4, 0..=9999)?;
    (text.get(4) == Some(&b'-')).then_some(())?;
    field(text, 5, 2, 1..=12)?;
    (text.get(7) == Some(&b'-')).then_some(())?;
    field(text, 8, 2, 1..=31)?;
    Some(&text[10..])
}

/// Whether `text` is a time of day, with a fraction of a second when it has
/// seconds, and perhaps a zone.
fn is_time_and_zone(text: &[u8]) -> bool {
    match clock(text, true) {
        Some([] | [b'Z']) => true,
        Some([b'+' | b'-', zone @ ..]) => {
            zone.len() == 5
                && field(zone, 0, 2, 0..=23).is_some()
                && zone[2] == b':'
                && field(zone, 3, 2, 0..=59).is_some()
        }
        _ => false,
    }
}

/// `HH:MM` or `HH:MM:SS` at the start of `text`, the seconds followed by a
/// fraction (`.` and digits) when one is there and `fraction` allows it: what
/// follows it.
fn clock(text: &[u8], fraction: bool) -> Option<&[u8]> {
    field(text, 0, 2, 0..=23)?;
    (text.get(2) == Some(&b':')).then_some(())?;
    field(text, 3, 2, 0..=59)?;
    let rest = &text[5..];
    let Some((b':', seconds)) = rest.split_first() else {
        return Some(rest);
    };
    field(seconds, 0, 2, 0..=60)?;
    let rest = &seconds[2..];
    match rest.split_first() {
        Some((b'.', digits)) if fraction => {
            let n = digits.iter().take_while(|b| b.is_ascii_digit()).count();
            (n > 0).then_some(&digits[n..])
        }
        _ => Some(rest),
    }
}

/// The number written with exactly `len` digits at `at` in `text`, when it
/// lies in `range`.
fn field(
    text: &[u8],
    at: usize,
    len: usize,
    range: RangeInclusive<u32>,
) -> Option<u32> {
    let digits = text.get(at..at + len)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let value = digits
        .iter()
        .fold(0, |value, d| value * 10 + u32::from(d - b'0'));
    range.contains(&value).then_some(value)
}
