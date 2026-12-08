//! Links in a table's cells: web addresses and references to files found in
//! each cell's own text, drawn and put in the frame's links as in text, in
//! the header too, and printed by emulated `-X` as they show.

use std::collections::HashMap;
use std::path::Path;

use proptest::prelude::*;

use super::links::link_at;
use super::stdin::plain_opts;
use super::*;

/// What the cells of a table in
/// [`links_lead_to_one_cells_address_and_cover_nothing_else`] hold:
/// addresses, one on a line of its own, words, nothing, and a file never
/// found.
const CELLS: &[&str] = &[
    "https://a.io/x",
    "www.b.io",
    "\"see\nhttps://c.io/y\"",
    "word",
    "",
    "x.rs:3",
    "see https://a.io/x then",
];

/// Where the addresses of [`CELLS`] lead.
const LEADS: &[&str] =
    &["https://a.io/x", "http://www.b.io", "https://c.io/y"];

/// An app over the table whose records are `records`, under a header of their
/// columns, in a window `width` wide.
fn table_of(records: &[Vec<&str>], width: u16) -> App {
    let columns = records.iter().map(Vec::len).max().unwrap_or(1);
    let mut text = (0..columns)
        .map(|c| format!("h{c}"))
        .collect::<Vec<_>>()
        .join(",");
    text.push('\n');
    for record in records {
        text.push_str(&record.join(","));
        text.push('\n');
    }
    let doc = few_fmt_csv::CsvDocument::open(
        Arc::new(MemStore::new(text.into_bytes())),
        Path::new("t.csv"),
        few_fmt_csv::NameHint::Csv,
        few_fmt_csv::CsvSettings::default(),
    )
    .unwrap();
    let view = FileView::new("t.csv".to_owned(), Arc::new(doc));
    App::new(vec![view], plain_opts(), (width, 12))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn links_lead_to_one_cells_address_and_cover_nothing_else(
        records in prop::collection::vec(
            prop::collection::vec(prop::sample::select(CELLS), 3),
            1..5,
        ),
        width in 20u16..80,
        wrapped in any::<bool>(),
        moved in 0usize..3,
    ) {
        let mut a = table_of(&records, width);
        if wrapped {
            press(&mut a, "w");
        }
        press(&mut a, &"l".repeat(moved));
        let f = frame(&mut a);
        // Each link's cells, row by row, and where it leads.
        let mut links: HashMap<_, (String, Vec<(u16, u16)>)> = HashMap::new();
        for y in 0..f.height() - 1 {
            for x in 0..width {
                let Some((id, uri)) = link_at(&f, x, y) else {
                    continue;
                };
                let shown = symbol(&f, x, y);
                prop_assert!(
                    !["│", "─", "┼", "┈", "·", " "].contains(&shown),
                    "({}, {}) {:?} is linked",
                    x,
                    y,
                    shown
                );
                prop_assert!(LEADS.contains(&uri.as_str()), "{}", uri);
                let (to, cells) = links
                    .entry(id)
                    .or_insert_with(|| (uri.clone(), Vec::new()));
                prop_assert_eq!(&*to, &uri, "one link leads one way");
                cells.push((x, y));
            }
        }
        // A link's cells on a row run on without a separator between them:
        // the link lies in one cell.
        for (_, cells) in links.values() {
            for &(x, y) in cells {
                let first = cells
                    .iter()
                    .filter(|c| c.1 == y)
                    .map(|c| c.0)
                    .min()
                    .unwrap();
                let between = (first..x).any(|x| symbol(&f, x, y) == "│");
                prop_assert!(!between, "({}, {}) past a separator", x, y);
            }
        }
    }
}
