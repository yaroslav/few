//! A page's tables: framed, their cells in their columns, spans merged, a
//! header under a double rule; tables laid out with tables flowing as text;
//! hostile tables kept within bounds.

mod common;
mod work;

use std::time::Duration;

use common::{ids, looks, opened, owned, page, rows, shown};
use few_doc::Document;
use few_doc::table::FramedRow;
use ratatui_core::style::{Modifier, Style};
use work::cpu_time;

#[test]
fn spanning_cells_merge_and_the_header_and_footer_keep_their_places() {
    let doc = opened("spans.html");
    let table = [
        "Contacts",
        "┌───────┬─────────────────────────┐",
        "│ Name  │ Contact                 │",
        "╞═══════╪═══════╤═════════════════╡",
        "│ Ann   │ phone │             555 │",
        "│       ├───────┼─────────────────┤",
        "│       │ mail  │ ann@example.com │",
        "├───────┼───────┴─────────────────┤",
        "│ Bob   │          none           │",
        "├───────┼─────────────────────────┤",
        "│ Total │ 2 people                │",
        "└───────┴─────────────────────────┘",
    ];
    let mut want = vec!["Who to reach:", ""];
    want.extend(table);
    want.extend(["", "That is all."]);
    assert_eq!(rows(&*doc, 80), owned(&want));
    // It fits 40 columns as it is.
    assert_eq!(rows(&*doc, 40), owned(&want));
    // The header is bold; a link in a cell stays a link.
    let header = &shown(&*doc, 80)[4];
    assert_eq!(
        header[1],
        ("Name".to_owned(), Style::new().add_modifier(Modifier::BOLD))
    );
    let mail = ids(&*doc)
        .into_iter()
        .map(|id| doc.block(id))
        .find(|b| b.as_table_row().is_some_and(|r| r.text().contains("mail")))
        .unwrap();
    let row = mail.as_table_row().unwrap();
    let at = row.text().find("ann@").unwrap() as u32;
    let link = row.styled().style_at(at).1.link.unwrap();
    assert_eq!(
        row.styled().link_target(link),
        Some("mailto:ann@example.com")
    );
    assert_eq!(row.styled().style_at(at).0, looks().link);
}

#[test]
fn tables_laid_out_with_tables_flow_as_text() {
    let doc = opened("layout-table.html");
    assert_eq!(
        rows(&*doc, 40),
        owned(&[
            // `role="presentation"`.
            "Menu",
            "Body text",
            "",
            // A cell holding a heading.
            "## Section",
            "──────────",
            "",
            "beside it",
            "",
            // A cell holding a table: the inner one is a table of its own.
            "outer",
            "",
            "┌───────┬──────┐",
            "│ inner │ cell │",
            "└───────┴──────┘",
            "",
            // One column.
            "only",
            "one column",
        ])
    );
}

#[test]
fn hostile_pages_lower_quickly_and_within_bounds() {
    // Opened in debug within `most` seconds of work: the thread's CPU time,
    // which a busy machine doesn't stretch as it does the time on the clock.
    let opened = |html: &str, most: u64| {
        let started = cpu_time();
        let doc = page(html);
        let took = cpu_time() - started;
        assert!(took < Duration::from_secs(most), "{took:?} of work");
        doc
    };
    // 10,000 cells each spanning 1,000 columns, the table never closed; and
    // as many rows of one such cell. Every cell's text is still there, in the
    // table or after it, and a table's slots keep to its bound.
    let wide: String =
        "<table>".to_owned() + &"<td colspan=1000>x".repeat(10_000);
    let tall: String =
        "<table>".to_owned() + &"<tr><td colspan=1000>y".repeat(10_000);
    for html in [wide, tall] {
        let doc = opened(&html, 2);
        let mut cells = 0;
        let mut slots = 0;
        for id in ids(&doc) {
            let block = doc.block(id);
            match block.as_table_row() {
                Some(row) => {
                    cells += row.cells();
                    let grid = row.columns().grid().unwrap();
                    if row.framed_row() == Some(FramedRow::Top) {
                        slots += grid.rows() * grid.columns();
                    }
                }
                None => {
                    cells += usize::from(
                        block.as_line().is_some_and(|l| !l.text().is_empty()),
                    )
                }
            }
        }
        assert_eq!(cells, 10_000);
        assert!(slots <= 1 << 22, "{slots} slots");
    }
    // Tables of two rows of a thousand columns, two thousand slots for a few
    // bytes: the page keeps to its slots and flows the tables past them.
    let doc = opened(
        &"<table><tr><td colspan=999>z<td>w<tr><td>a<td>b</table>"
            .repeat(10_000),
        10,
    );
    let mut framed = 0usize;
    let mut slots = 0usize;
    let mut flowed = 0usize;
    for id in ids(&doc) {
        let block = doc.block(id);
        if let Some(row) = block.as_table_row() {
            if row.framed_row() == Some(FramedRow::Top) {
                let grid = row.columns().grid().unwrap();
                framed += 1;
                slots += grid.rows() * grid.columns();
            }
        } else if block.as_line().is_some_and(|l| l.text() == "z") {
            flowed += 1;
        }
    }
    assert!(framed > 0 && flowed > 0, "{framed} framed, {flowed} flowed");
    assert_eq!(framed + flowed, 10_000);
    assert!(slots <= 1 << 24, "{slots} slots");
    // Lists nested deeper than sixteen add nothing to the lead: lists far
    // deeper than any page nests them open as one line each.
    let shown =
        rows(&opened(&format!("{}x", "<ul><li>".repeat(5_000)), 10), 200);
    let last = shown.last().unwrap();
    assert!(last.ends_with("▪ x") && last.len() < 200, "{last:?}");
}
