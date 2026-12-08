//! How a table's cells look by what they hold: numbers, dates and times,
//! `true` and `false`, and the words for a value that is missing, each in the
//! look the opener gives it; the header, and anything else, in the text's
//! own.

use std::path::Path;
use std::sync::Arc;

use few_doc::table::TableRow;
use few_doc::{Block, BlockId, Document};
use few_fmt_csv::{
    CsvDocument, CsvLooks, CsvSettings, HeaderSetting, NameHint, Separator,
    SeparatorSetting,
};
use few_stream::MemStore;
use proptest::prelude::*;
use ratatui_core::style::{Color, Style};

const NUMBER: Style = Style::new().fg(Color::Red);
const CONSTANT: Style = Style::new().fg(Color::Blue);
const MISSING: Style = Style::new().fg(Color::DarkGray);

const LOOKS: CsvLooks = CsvLooks {
    number: Some(NUMBER),
    constant: Some(CONSTANT),
    missing: Some(MISSING),
};

/// `bytes`, separated by tabs, its first row the header, opened with `looks`.
fn opened(bytes: &[u8], looks: CsvLooks) -> CsvDocument {
    let settings = CsvSettings {
        separator: SeparatorSetting::Given(Separator::TAB),
        header: HeaderSetting::Yes,
        looks,
    };
    let store = Arc::new(MemStore::new(bytes.to_vec()));
    CsvDocument::open(store, Path::new("table.tsv"), NameHint::Tsv, settings)
        .unwrap()
}

fn row(doc: &dyn Document, id: BlockId) -> TableRow {
    match &*doc.block(id) {
        Block::TableRow(row) => TableRow::clone(row),
        other => panic!("block {} is no row: {other:?}", id.0),
    }
}

/// The rows after the header, first to last.
fn rows(doc: &dyn Document) -> Vec<TableRow> {
    std::iter::successors(doc.first(), |&id| doc.next(id))
        .map(|id| row(doc, id))
        .collect()
}

/// A row of the table `like` is in, its cells' text each in its look.
fn row_of(like: &TableRow, cells: &[(&str, Style)]) -> TableRow {
    let mut row = TableRow::new(Arc::clone(like.columns()));
    for &(text, look) in cells {
        row.push(text, look);
        row.end_cell();
    }
    row
}

/// The look the first cell of a one-row table holding `cell` (as written,
/// between tabs) takes.
fn look_of(cell: &str) -> Option<Style> {
    let doc = opened(format!("value\tnote\n{cell}\tx\n").as_bytes(), LOOKS);
    let row = &rows(&doc)[0];
    let plain = row_of(
        row,
        &[(row_text(row, 0), Style::new()), ("x", Style::new())],
    );
    for look in [NUMBER, CONSTANT, MISSING] {
        let looked =
            row_of(row, &[(row_text(row, 0), look), ("x", Style::new())]);
        if *row == looked {
            return Some(look);
        }
    }
    assert_eq!(*row, plain, "{cell:?} is in one look");
    None
}

/// The text of cell `i` of `row`.
fn row_text(row: &TableRow, i: usize) -> &str {
    let cell = row.cell(i);
    &row.text()[cell.start as usize..cell.end as usize]
}

#[test]
fn cells_take_the_look_of_what_they_hold() {
    let cases: &[(&str, Option<Style>)] = &[
        // Numbers, as the columns aligned right count them; spaces around and
        // quotes don't count.
        ("42", Some(NUMBER)),
        (" 7 ", Some(NUMBER)),
        ("\"42\"", Some(NUMBER)),
        // `true` and `false` in any case.
        ("TRUE", Some(CONSTANT)),
        ("fAlSe", Some(CONSTANT)),
        // The words for a missing value, as written.
        ("NULL", Some(MISSING)),
        ("-", Some(MISSING)),
        // Anything else is text.
        ("Nullable", None),
        ("n/a", None),
        ("--", None),
        ("2026-1-9", None),
        // A date's digits alone are a number.
        ("20261009", Some(NUMBER)),
        ("2026-10-09T10", None),
        ("2026-10-09T10:00:00+0200", None),
        // A zone's hours and minutes are a clock's, two digits each.
        ("2026-10-09T10:00+24:00", None),
        ("2026-10-09T10:00+5:00", None),
        ("2026-10-09t10:00", None),
        ("10:00Z", None),
        ("1:00", None),
        ("12:30:45:00", None),
        ("1.2.3", None),
    ];
    for &(cell, want) in cases {
        assert_eq!(look_of(cell), want, "{cell:?}");
    }
}

/// A time of day, `HH:MM` and perhaps `:SS`, from its fields.
fn time(h: u32, m: u32, s: Option<u32>) -> String {
    match s {
        Some(s) => format!("{h:02}:{m:02}:{s:02}"),
        None => format!("{h:02}:{m:02}"),
    }
}

/// Dates and times in one of the forms taken, from their fields, and how it
/// reads: `T` or a space between date and time, a fraction of a second, a
/// zone.
#[derive(Clone, Debug)]
struct Written {
    date: Option<(u32, u32, u32)>,
    time: Option<(u32, u32, Option<u32>)>,
    space: bool,
    fraction: Option<String>,
    zone: Option<Option<(char, u32, u32)>>,
}

impl Written {
    fn text(&self) -> String {
        let mut s = String::new();
        if let Some((y, mo, d)) = self.date {
            s.push_str(&format!("{y:04}-{mo:02}-{d:02}"));
        }
        if let Some((h, mi, sec)) = self.time {
            if self.date.is_some() {
                s.push(if self.space { ' ' } else { 'T' });
            }
            s.push_str(&time(h, mi, sec));
            if self.date.is_some() {
                if let (Some(fraction), Some(_)) = (&self.fraction, sec) {
                    s.push('.');
                    s.push_str(fraction);
                }
                match self.zone {
                    Some(None) => s.push('Z'),
                    Some(Some((sign, zh, zm))) => {
                        s.push_str(&format!("{sign}{zh:02}:{zm:02}"))
                    }
                    None => {}
                }
            }
        }
        s
    }
}

/// A date, a time of day, or both, each field in its range, in any of the
/// forms taken.
fn written() -> impl Strategy<Value = Written> {
    let date = prop::option::of((0u32..10000, 1u32..13, 1u32..32));
    let time =
        prop::option::of((0u32..24, 0u32..60, prop::option::of(0u32..61)));
    let offset = (prop::sample::select(vec!['+', '-']), 0u32..24, 0u32..60);
    let zone = prop::option::of(prop::option::of(offset));
    (
        date,
        time,
        any::<bool>(),
        prop::option::of("[0-9]{1,9}"),
        zone,
    )
        .prop_filter("a date or a time", |(date, time, ..)| {
            date.is_some() || time.is_some()
        })
        .prop_map(|(date, time, space, fraction, zone)| Written {
            date,
            time,
            space,
            fraction,
            zone,
        })
}

proptest! {
    #[test]
    fn a_date_or_time_is_one_while_each_field_is_in_its_range(
        w in written(), out in 0usize..6, wild in 0u32..100,
    ) {
        prop_assert_eq!(look_of(&w.text()), Some(CONSTANT), "{:?}", w.text());
        // One field out of its range, just past it half the time, and it is
        // no date or time.
        let mut bad = w.clone();
        let past = |end: u32, room: u32| {
            if wild % 2 == 0 {
                end
            } else {
                end + wild % room
            }
        };
        match (out, &mut bad.date, &mut bad.time) {
            (0, Some(date), _) => date.1 = past(13, 87),
            (1, Some(date), _) => date.1 = 0,
            (2, Some(date), _) => {
                date.2 = if wild % 3 == 0 { 0 } else { past(32, 68) }
            }
            (3, _, Some(time)) => time.0 = past(24, 76),
            (4, _, Some(time)) => time.1 = past(60, 40),
            (5, _, Some((_, _, Some(s)))) => *s = past(61, 39),
            _ => return Ok(()),
        }
        prop_assert_eq!(look_of(&bad.text()), None, "{:?}", bad.text());
    }
}
