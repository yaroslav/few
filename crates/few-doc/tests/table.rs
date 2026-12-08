//! A table's rows: how they lay out in their columns, how they draw, how
//! their columns grow and scroll, where a search finds text in them, and
//! the links found in their cells.

use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;

use few_doc::table::{
    COLUMN_GAP, CellAlign, CellNeed, CellPart, ColumnView, FramedRow,
    GridBuilder, NewCell, Solved, TableColumns, TableGlyph, TableRow,
    measure_cell,
};
use few_doc::{
    Block, BlockId, CaseMode, Flow, FoundLink, ImageZoom, Layout,
    LayoutCache, LayoutOpts, MAX_LINKS_PER_BLOCK, PageMargins, Query,
    TableOpts, Wrap, find_links,
};
use proptest::prelude::*;
use ratatui_core::style::Style;

mod common;
use common::Blocks as Rows;

fn columns(widths: &[u16], right: &[bool]) -> Arc<TableColumns> {
    Arc::new(TableColumns::new(widths.to_vec(), right.to_vec()))
}

fn row_in(columns: &Arc<TableColumns>, cells: &[&str]) -> TableRow {
    let mut row = TableRow::new(Arc::clone(columns));
    for cell in cells {
        row.push(cell, Style::new());
        row.end_cell();
    }
    row
}

/// Options for a table with columns up to `column_cap` cells wide and rows
/// up to `row_cap` lines tall; tabs every 4 columns.
fn opts(wrap: Wrap, column_cap: u16, row_cap: u16) -> LayoutOpts {
    LayoutOpts {
        width: 80,
        wrap,
        tab_width: 4,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts {
            column_cap,
            row_cap,
            rules: false,
        },
        page_margins: PageMargins::default(),
    }
}

/// `o` with a rule under every row but the header.
fn ruled(o: LayoutOpts) -> LayoutOpts {
    LayoutOpts {
        table: TableOpts {
            rules: true,
            ..o.table
        },
        ..o
    }
}

/// The columns of `row`'s table as a frame takes them under `cap`.
fn snapshot(row: &TableRow, cap: u16) -> (Vec<u16>, Vec<bool>) {
    let (mut widths, mut right) = (Vec::new(), Vec::new());
    row.columns().shown(cap, &mut widths, &mut right);
    (widths, right)
}

/// One screen row as it shows: each glyph's symbol at its place, blanks
/// where nothing is drawn, trailing blanks left out. No glyph may cover
/// another or reach past the edge.
fn screen_row<'a>(
    glyphs: impl Iterator<Item = TableGlyph<'a>>,
    width: u16,
) -> String {
    let width = usize::from(width);
    let mut cells: Vec<Option<&str>> = vec![Some(" "); width];
    let mut taken = vec![false; width];
    for g in glyphs {
        let (x, w) = (g.x as usize, usize::from(g.width));
        assert!(w > 0, "{:?} takes no cell", g.symbol);
        assert!(x + w <= width, "{:?} at {x} reaches past {width}", g.symbol);
        assert!(
            !taken[x..x + w].contains(&true),
            "{:?} at {x} covers another",
            g.symbol
        );
        taken[x..x + w].fill(true);
        cells[x] = Some(g.symbol);
        cells[x + 1..x + w].fill(None);
    }
    cells
        .into_iter()
        .flatten()
        .collect::<String>()
        .trim_end()
        .to_string()
}

/// The screen rows of `row` laid out under `o`, from column `first` in a
/// text area `width` cells wide.
fn drawn(
    row: &TableRow,
    o: LayoutOpts,
    first: usize,
    width: u16,
) -> Vec<String> {
    let layout = row.layout(o);
    let (widths, right) = snapshot(row, o.table.column_cap);
    let view = ColumnView {
        widths: &widths,
        right_aligned: &right,
        first,
        into: 0,
        width,
        border: false,
    };
    (0..layout.rows.len())
        .map(|r| screen_row(row.glyphs(&layout, r, &view), width))
        .collect()
}

#[test]
fn a_row_is_as_tall_as_its_tallest_cell_and_its_text_keeps_to_its_columns() {
    use Wrap::{Anywhere, Chop, Words};
    // (cells, column widths, wrapping, most lines a row takes (0: no
    // limit), the screen rows)
    type Case<'a> = (&'a [&'a str], &'a [u16], Wrap, u16, &'a [&'a str]);
    let cases: &[Case] = &[
        // Every cell takes the row's height; separators run down all of it.
        (
            &["ab", "c\nd\ne", "f"],
            &[3, 1, 2],
            Chop,
            0,
            &["ab  │ c │ f", "    │ d │", "    │ e │"],
        ),
        // Past the cap, the last line shown ends with `…`, here in place of
        // its only character.
        (
            &["ab", "c\nd\ne", "f"],
            &[3, 1, 2],
            Chop,
            2,
            &["ab  │ c │ f", "    │ … │"],
        ),
        // A cell wider than its column shows what fits in one cell less,
        // and `…` right after it.
        (&["abcdef", "x"], &[4, 1], Chop, 0, &["abc… │ x"]),
        // Wrapped, it takes more lines; wrapping by words breaks at spaces.
        (
            &["abcdef", "x"],
            &[4, 1],
            Anywhere,
            0,
            &["abcd │ x", "ef   │"],
        ),
        (
            &["ab cd ef", "x"],
            &[5, 1],
            Words,
            0,
            &["ab    │ x", "cd ef │"],
        ),
        // A row with fewer cells than the table still draws its separators,
        // and marks the cells it lacks as empty; one with more draws them in
        // columns one cell wide until the table widens.
        (&["a"], &[2, 3], Chop, 0, &["a  │ ·"]),
        (&["ab", "cd", "e"], &[2], Chop, 0, &["ab │ … │ e"]),
        // Tabs reach stops counted from the cell's left edge.
        (&["x", "a\tb"], &[3, 6], Chop, 0, &["x   │ a   b"]),
    ];
    for &(cells, widths, wrap, row_cap, want) in cases {
        let row = row_in(&columns(widths, &[]), cells);
        let got = drawn(&row, opts(wrap, 40, row_cap), 0, 40);
        assert_eq!(
            got, want,
            "{cells:?} in {widths:?}, {wrap:?}, cap {row_cap}"
        );
        let layout = row.layout(opts(wrap, 40, row_cap));
        assert_eq!(
            layout.table().expect("a row's layout").height(),
            want.len()
        );
    }
    // A column is never wider than the cap, whatever it was made with.
    let row = row_in(&columns(&[10], &[]), &["abcdefghij"]);
    assert_eq!(drawn(&row, opts(Chop, 4, 0), 0, 40), ["abc…"]);

    {
        use Wrap::{Anywhere, Chop};
        // (cells, widths, columns aligned right, wrapping, text width, rows)
        type Case<'a> = (
            &'a [&'a str],
            &'a [u16],
            &'a [bool],
            Wrap,
            u16,
            &'a [&'a str],
        );
        let cases: &[Case] = &[
            (&["12\n3"], &[3], &[true], Chop, 40, &[" 12", "  3"]),
            // A wide character that would cross the column's edge gives way
            // to the `…`, which then takes the cell right after the text.
            (&["界界", "x"], &[3, 1], &[], Chop, 40, &["界… │ x"]),
            // In a column narrower than the character, only the `…` shows.
            (&["界", "x"], &[1, 1], &[], Chop, 40, &["… │ x"]),
            (&["界界"], &[3], &[], Anywhere, 40, &["界", "界"]),
            // At the text area's edge a wide character is left out, never
            // cut.
            (&["ab", "界界"], &[2, 4], &[], Chop, 6, &["ab │"]),
        ];
        for &(cells, widths, right, wrap, width, want) in cases {
            let row = row_in(&columns(widths, right), cells);
            let got = drawn(&row, opts(wrap, 40, 0), 0, width);
            assert_eq!(
                got, want,
                "{cells:?} in {widths:?}, right {right:?}, {wrap:?}"
            );
        }
    }
}

#[test]
fn a_ruled_row_ends_with_a_dotted_rule_and_an_empty_cell_shows_a_dot() {
    use Wrap::Chop;
    // (cells, widths, wrapping, first column shown, text width, rows)
    type Case<'a> =
        (&'a [&'a str], &'a [u16], Wrap, usize, u16, &'a [&'a str]);
    let cases: &[Case] = &[
        // Under the row's last line, `┼` where it crosses a separator.
        (
            &["ab", "c\nd", "e"],
            &[2, 1, 1],
            Chop,
            0,
            40,
            &["ab │ c │ e", "   │ d │", "┈┈┈┼┈┈┈┼┈┈"],
        ),
        // From the first column shown, and no further than the text's edge.
        (
            &["ab", "cde", "f"],
            &[2, 3, 1],
            Chop,
            0,
            6,
            &["ab │ c", "┈┈┈┼┈┈"],
        ),
    ];
    for &(cells, widths, wrap, first, width, want) in cases {
        let row = row_in(&columns(widths, &[]), cells);
        let o = ruled(opts(wrap, 40, 0));
        assert_eq!(
            drawn(&row, o, first, width),
            want,
            "{cells:?} from {first}"
        );
    }
    // The row naming the columns is never ruled: it has a rule of its own.
    let mut header = row_in(&columns(&[2, 1], &[]), &["ab", "c"]);
    header.set_header(true);
    assert_eq!(drawn(&header, ruled(opts(Chop, 40, 0)), 0, 40), ["ab │ c"]);

    {
        // (cells, widths, aligned right, first column shown, rows)
        type Case<'a> =
            (&'a [&'a str], &'a [u16], &'a [bool], usize, &'a [&'a str]);
        let cases: &[Case] = &[
            (&["a", "", "c"], &[1, 2, 1], &[], 0, &["a │ ·  │ c"]),
            // Where its text would start: at the right in a column aligned
            // right.
            (
                &["a", "", "c"],
                &[1, 3, 1],
                &[false, true],
                0,
                &["a │   · │ c"],
            ),
            // On the first line of a taller row only.
            (
                &["a\nb", "", "c"],
                &[1, 1, 1],
                &[],
                0,
                &["a │ · │ c", "b │   │"],
            ),
            // A cell of spaces is no empty cell.
            (&[" ", "x"], &[1, 1], &[], 0, &["  │ x"]),
        ];
        for &(cells, widths, right, first, want) in cases {
            let row = row_in(&columns(widths, right), cells);
            assert_eq!(
                drawn(&row, opts(Wrap::Chop, 40, 0), first, 40),
                want,
                "{cells:?} in {widths:?}"
            );
            assert_eq!(
                row.text(),
                cells.concat(),
                "the dot is no text of the row"
            );
        }
        // A row its source holds more of ends its last cell with `…`, empty
        // or not.
        let mut row = row_in(&columns(&[1, 2], &[]), &["a", ""]);
        row.set_cut(true);
        assert_eq!(drawn(&row, opts(Wrap::Chop, 40, 0), 0, 40), ["a │ …"]);
    }
}

#[test]
fn columns_scroll_by_whole_columns() {
    let row = row_in(
        &columns(&[3, 4, 5, 6], &[]),
        &["aaa", "bbbb", "ccccc", "dddddd"],
    );
    // From the third column on, it shows whole at the left; the last is cut
    // at the text width.
    assert_eq!(drawn(&row, opts(Wrap::Chop, 40, 0), 2, 10), ["ccccc │ dd"]);
    let (widths, right) = snapshot(&row, 40);
    let view = |first, width| ColumnView {
        widths: &widths,
        right_aligned: &right,
        first,
        into: 0,
        width,
        border: false,
    };
    let narrow = view(2, 10);
    assert_eq!(narrow.x_of(1), None, "scrolled out on the left");
    assert_eq!(narrow.x_of(3), Some(5 + u32::from(COLUMN_GAP)));
    assert_eq!(view(0, 30).x_of(4), None, "it would start at the edge");
    assert!(narrow.goes_on_right());
    assert!(!view(2, 14).goes_on_right());
    // Scrolling stops once every column left shows: further would show
    // fewer; the least scroll that shows a column whole.
    assert_eq!(view(0, 10).most_first(), 3);
    assert_eq!(view(0, 10).first_showing(2), 2);
    // The rule under a header crosses the separators.
    let rule: String = narrow.rule().map(|(_, s)| s).collect();
    assert_eq!(rule, "──────┼───");
}

#[test]
fn columns_widen_to_what_rows_measure_and_only_ever_grow() {
    let table = TableColumns::new(vec![3, 5], vec![false, true]);
    let shown = |cap| {
        let (mut widths, mut right) = (Vec::new(), Vec::new());
        let generation = table.shown(cap, &mut widths, &mut right);
        (widths, right, generation)
    };
    let start = table.generation();
    assert_eq!(shown(40), (vec![3, 5], vec![false, true], start));
    // Narrower cells change nothing.
    assert!(!table.widen(&[2, 5], 40));
    assert_eq!(table.generation(), start);
    // A wider one widens its column, once.
    assert!(table.widen(&[4, 1], 40));
    assert_eq!(table.generation(), start + 1);
    assert_eq!(shown(40).0, [4, 5]);
    // Never past the cap it widens under, which a frame may lower.
    assert!(table.widen(&[100], 10));
    assert!(!table.widen(&[100], 10));
    assert_eq!(shown(40).0, [10, 5]);
    assert_eq!(shown(6).0, [6, 5]);
    // Cells past the last column add columns, at least one cell wide and
    // aligned left.
    assert!(table.widen(&[1, 1, 7, 0], 40));
    assert_eq!(table.len(), 4);
    assert_eq!(
        shown(40),
        (
            vec![10, 5, 7, 1],
            vec![false, true, false, false],
            start + 3
        )
    );
    assert!(table.right_aligned(1));
    assert!(!table.right_aligned(99));
    // A cap of 0 sets no limit.
    assert!(table.widen(&[200], 0));
    assert_eq!(shown(0).0[0], 200);
    // Decided again from scratch, narrower included.
    table.restart(vec![2, 0], vec![true]);
    assert_eq!(shown(40), (vec![2, 1], vec![true, false], start + 5));

    {
        let table = columns(&[1; 5], &[]);
        let cells = ["ab\nabcd", "界", "a\tb", "", "x\ny\nlong one"];
        let row = row_in(&table, &cells);
        // Lines past the cap and wrapping change nothing: the measure is the
        // text's own, tabs reaching stops from the cell's left.
        for o in [opts(Wrap::Chop, 40, 0), opts(Wrap::Words, 3, 1)] {
            let layout = row.layout(o);
            assert_eq!(layout.table().unwrap().natural(), [4, 2, 5, 0, 8]);
        }
        // What a row measures widens its table's columns, up to the cap, and
        // the row laid out again takes them.
        let o = opts(Wrap::Chop, 6, 0);
        let before = row.layout(o);
        assert_eq!(before.table().unwrap().generation(), table.generation());
        assert!(table.widen(before.table().unwrap().natural(), 6));
        let (widths, _) = snapshot(&row, 6);
        assert_eq!(widths, [4, 2, 5, 1, 6]);
        let after = row.layout(o);
        assert_eq!(after.table().unwrap().generation(), table.generation());
    }
}

#[test]
fn a_snapshots_generation_names_its_widths_while_threads_widen() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const COLUMNS: usize = 4;
    const STEPS: u16 = 3000;
    let table = Arc::new(TableColumns::new(vec![1; COLUMNS], Vec::new()));
    let start = table.generation();
    let widening = Arc::new(AtomicBool::new(true));
    // Readers take snapshots as fast as they can while the columns widen.
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let (table, widening) =
                (Arc::clone(&table), Arc::clone(&widening));
            std::thread::spawn(move || {
                let mut seen = Vec::new();
                let (mut widths, mut right) = (Vec::new(), Vec::new());
                while widening.load(Ordering::Acquire) {
                    let generation = table.shown(0, &mut widths, &mut right);
                    seen.push((generation, widths.clone()));
                }
                seen
            })
        })
        .collect();
    // Writers widen every column a cell at a time, several to one column.
    let writers: Vec<_> = (0..8)
        .map(|t| {
            let table = Arc::clone(&table);
            std::thread::spawn(move || {
                (1..=STEPS)
                    .filter(|&step| {
                        let mut natural = [0; COLUMNS];
                        natural[t % COLUMNS] = step;
                        table.widen(&natural, 0)
                    })
                    .count()
            })
        })
        .collect();
    let changes: usize = writers.into_iter().map(|w| w.join().unwrap()).sum();
    widening.store(false, Ordering::Release);
    let mut seen: Vec<(u32, Vec<u16>)> = readers
        .into_iter()
        .flat_map(|r| r.join().unwrap())
        .collect();
    // Every change was one step of the generation, and the widest won.
    assert_eq!(table.generation() - start, changes as u32);
    let (mut widths, mut right) = (Vec::new(), Vec::new());
    table.shown(0, &mut widths, &mut right);
    assert_eq!(widths, [STEPS; COLUMNS]);
    // A generation names exactly its widths: one generation, one set of
    // widths, and a later one's columns each at least as wide.
    seen.sort_by_key(|(generation, _)| *generation);
    assert!(seen.len() > 100, "the readers saw the widening");
    for pair in seen.windows(2) {
        let ((before, earlier), (after, later)) = (&pair[0], &pair[1]);
        if before == after {
            assert_eq!(
                earlier, later,
                "generation {before} named two sets of widths"
            );
        } else {
            let narrower = earlier.iter().zip(later).any(|(e, l)| l < e);
            assert!(
                !narrower,
                "generation {after} {later:?} after {before} {earlier:?}"
            );
        }
    }
}

/// What each `…` of a screen row stands for, with the style it is drawn in.
fn ellipses(
    row: &TableRow,
    o: LayoutOpts,
    width: u16,
) -> Vec<(usize, u32, std::ops::Range<u32>, Style)> {
    let layout = row.layout(o);
    let (widths, right) = snapshot(row, o.table.column_cap);
    let view = ColumnView {
        widths: &widths,
        right_aligned: &right,
        first: 0,
        into: 0,
        width,
        border: false,
    };
    let mut found = Vec::new();
    for r in 0..layout.rows.len() {
        for g in row.glyphs(&layout, r, &view) {
            if let CellPart::Ellipsis { hidden } = g.part {
                assert_eq!(g.symbol, "…");
                found.push((r, g.x, hidden, g.style));
            }
        }
    }
    found
}

#[test]
fn an_ellipsis_and_a_span_show_where_their_bytes_are() {
    let plain = Style::new();
    // A cut line hides the rest of that line; a cell past the cap hides
    // the rest of the cell from its last line shown.
    let row = row_in(&columns(&[4, 4], &[]), &["abcdef\nxy", "ab\ncd\nef"]);
    assert_eq!(
        ellipses(&row, opts(Wrap::Chop, 40, 2), 40),
        [(0, 3, 3..6, plain), (1, 9, 14..17, plain)]
    );
    // A row its source holds more of ends its last cell with one, hiding
    // nothing held.
    let mut row = row_in(&columns(&[2, 4], &[]), &["ab", "cd"]);
    row.set_cut(true);
    assert_eq!(drawn(&row, opts(Wrap::Chop, 40, 0), 0, 40), ["ab │ cd…"]);
    assert_eq!(
        ellipses(&row, opts(Wrap::Chop, 40, 0), 40),
        [(0, 7, 4..4, plain)]
    );
    // It is drawn as the text it stands for.
    let mut row = TableRow::new(columns(&[4], &[]));
    row.push("abc", plain);
    row.push("def", Style::new().bold());
    assert_eq!(
        ellipses(&row, opts(Wrap::Chop, 40, 0), 40),
        [(0, 3, 3..6, Style::new().bold())]
    );

    {
        // (cells, widths, right, wrapping, first column, the bytes, the runs
        // as (screen row, x, cells))
        type Case<'a> = (
            &'a [&'a str],
            &'a [u16],
            &'a [bool],
            Wrap,
            usize,
            std::ops::Range<u32>,
            &'a [(usize, u32, u32)],
        );
        let cases: &[Case] = &[
            // A match across a wrap shows on both lines.
            (
                &["x", "abcdefgh"],
                &[1, 4],
                &[],
                Wrap::Anywhere,
                0,
                3..7,
                &[(0, 6, 2), (1, 4, 2)],
            ),
            // In the part a `…` hides, the `…`.
            (&["abcdef"], &[4], &[], Wrap::Chop, 0, 4..5, &[(0, 3, 1)]),
            // Aligned right.
            (&["12"], &[4], &[true], Wrap::Chop, 0, 0..1, &[(0, 2, 1)]),
            // A tab's cells and the text after it make one run.
            (&["a\tb"], &[8], &[], Wrap::Chop, 0, 0..3, &[(0, 0, 5)]),
            // Bytes in two cells: a run in each, the separator left out.
            (
                &["ab", "cd"],
                &[2, 2],
                &[],
                Wrap::Chop,
                0,
                1..3,
                &[(0, 1, 1), (0, 5, 1)],
            ),
            // A column scrolled away shows nothing of it.
            (&["ab", "cd"], &[2, 2], &[], Wrap::Chop, 1, 0..2, &[]),
        ];
        for (cells, widths, right, wrap, first, span, want) in
            cases.iter().cloned()
        {
            let row = row_in(&columns(widths, right), cells);
            let o = opts(wrap, 40, 0);
            let layout = row.layout(o);
            let (widths, right) = snapshot(&row, 40);
            let view = ColumnView {
                widths: &widths,
                right_aligned: &right,
                first,
                into: 0,
                width: 40,
                border: false,
            };
            let got: Vec<_> =
                row.span_cells(&layout, &view, span.clone()).collect();
            assert_eq!(got, want, "{span:?} of {cells:?}");
        }
    }
}

/// The fields of options one by one, to compare as a reader would.
type Fields = (
    u16,
    Wrap,
    u8,
    (u16, u16),
    u8,
    ImageZoom,
    TableOpts,
    PageMargins,
);

fn fields(o: &LayoutOpts) -> Fields {
    (
        o.width,
        o.wrap,
        o.tab_width,
        o.cell_px,
        o.image_scale,
        o.image_zoom,
        o.table,
        o.page_margins,
    )
}

fn any_opts() -> impl Strategy<Value = LayoutOpts> {
    let wrap = prop_oneof![
        Just(Wrap::Anywhere),
        Just(Wrap::Words),
        Just(Wrap::Chop)
    ];
    let zoom = prop_oneof![
        Just(ImageZoom::Fit),
        any::<u16>().prop_map(ImageZoom::Percent)
    ];
    (
        any::<u16>(),
        wrap,
        any::<u8>(),
        any::<(u16, u16)>(),
        any::<u8>(),
        zoom,
        any::<(u16, u16, bool)>(),
        any::<(u8, u8)>(),
        any::<u16>(),
    )
        .prop_map(
            |(
                width,
                wrap,
                tab_width,
                cell_px,
                image_scale,
                image_zoom,
                (c, r, rules),
                (margin_rows, margin_cols),
                screen_rows,
            )| {
                LayoutOpts {
                    width,
                    wrap,
                    tab_width,
                    cell_px,
                    image_scale,
                    image_zoom,
                    table: TableOpts {
                        column_cap: c,
                        row_cap: r,
                        rules,
                    },
                    page_margins: PageMargins::new(margin_rows, margin_cols)
                        .with_screen_rows(screen_rows),
                }
            },
        )
}

proptest! {
    #[test]
    fn text_keys_are_as_before(
        a in any_opts(),
        other in any_opts(),
        field in 0usize..11,
    ) {
        // `b` is `a` with at most one field taken from `other` (or whether
        // its rows are ruled alone, which random caps would hide).
        let mut b = a;
        match field {
            0 => b.width = other.width,
            1 => b.wrap = other.wrap,
            2 => b.tab_width = other.tab_width,
            3 => b.cell_px = other.cell_px,
            4 => b.image_scale = other.image_scale,
            5 => b.image_zoom = other.image_zoom,
            6 => b.table = other.table,
            7 => b.table.rules = other.table.rules,
            8 => b.page_margins = other.page_margins,
            9 => {
                let rows = other.page_margins.screen_rows();
                b.page_margins = b.page_margins.with_screen_rows(rows);
            }
            _ => {}
        }
        prop_assert_eq!(a == b, fields(&a) == fields(&b));
        let hashes = RandomState::new();
        if field >= 4 {
            // Images, tables, page margins and a cover's rows are compared,
            // not hashed.
            prop_assert_eq!(hashes.hash_one(a), hashes.hash_one(b));
        }
        // Text carries no table: such options are equal as their other
        // fields are.
        let text = |o: LayoutOpts| LayoutOpts {
            table: TableOpts::NONE,
            ..o
        };
        prop_assert_eq!(
            text(a) == text(b),
            fields(&a) == fields(&b) || field == 6 || field == 7
        );
    }
}

fn any_wrap() -> impl Strategy<Value = Wrap> {
    prop_oneof![Just(Wrap::Anywhere), Just(Wrap::Words), Just(Wrap::Chop)]
}

/// The cell holding byte `offset` of `row`'s text: the first whose range
/// reaches past it.
fn holding(row: &TableRow, offset: u32) -> Option<usize> {
    (0..row.cells()).find(|&c| row.cell(c).end > offset)
}

/// How a row's layout stands to the view drawing it: made in the view's
/// widths, or in wider ones the view no longer has (the columns decided
/// again, or a frame taking them under a lower cap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stale {
    No,
    Restarted,
    CapLowered,
}

/// Where column `c` starts when the view starts at column `first`: the
/// columns before it, each with its gap.
fn left_of(widths: &[u16], first: usize, c: usize) -> u32 {
    (first..c)
        .map(|k| {
            u32::from(widths.get(k).copied().unwrap_or(1))
                + u32::from(COLUMN_GAP)
        })
        .sum()
}

proptest! {
    #[test]
    fn every_rows_anchor_maps_back_to_its_row(
        cells in prop::collection::vec("[a-c界 \t\n]{0,12}", 0..5),
        widths in prop::collection::vec(1u16..7, 0..5),
        wrap in any_wrap(), column_cap in 0u16..8, row_cap in 0u16..4,
        rules in any::<bool>(), header in any::<bool>(),
    ) {
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        let mut row = row_in(&columns(&widths, &[]), &cells);
        row.set_header(header);
        let mut o = opts(wrap, column_cap, row_cap);
        o.table.rules = rules;
        let layout = row.layout(o);
        let table = layout.table().expect("a row's layout");
        let len = row.text().len() as u32;
        // A rule under the cells, on a row of its own, unless the row is the
        // header.
        let ruled = rules && !header;
        prop_assert_eq!(table.ruled(), ruled);
        prop_assert_eq!(
            layout.rows.len(),
            table.height() + usize::from(ruled)
        );
        prop_assert!(table.height() >= 1);
        if row_cap > 0 {
            prop_assert!(table.height() <= usize::from(row_cap));
        }
        // The cells' rows partition the text, as a line's do; the rule's
        // holds none of it, and starts past its end.
        let (text, rule) = layout.rows.split_at(table.height());
        prop_assert_eq!(text[0].start, 0);
        prop_assert_eq!(text.last().unwrap().end, len);
        for pair in text.windows(2) {
            prop_assert_eq!(pair[0].end, pair[1].start);
            prop_assert!(pair[0].start < pair[0].end);
        }
        for r in rule {
            prop_assert!(r.start > len && r.start == r.end);
        }
        for (i, r) in layout.rows.iter().enumerate() {
            prop_assert_eq!(layout.row_containing(r.start), i);
        }
        // Every byte of the text, and its end, shows on the cells' rows.
        for offset in (0..=len + 2).chain([u32::MAX]) {
            let on = layout.row_containing(offset);
            if offset <= len {
                prop_assert!(on < table.height());
            } else {
                prop_assert_eq!(on, layout.rows.len() - 1);
            }
            if offset < len {
                prop_assert_eq!(table.cell_of(offset), holding(&row, offset));
            }
        }
        for c in 0..row.cells() {
            let lines = table.lines_of(c);
            prop_assert!(!lines.is_empty() && lines.len() <= table.height());
            for pair in lines.windows(2) {
                prop_assert!(pair[0].end <= pair[1].start);
            }
        }
    }

    #[test]
    fn glyphs_stay_inside_their_columns(
        cells in prop::collection::vec("[a-c界 \t\n]{0,12}", 0..6),
        widths in prop::collection::vec(1u16..7, 0..5),
        right in prop::collection::vec(any::<bool>(), 0..5),
        wrap in any_wrap(),
        row_cap in 0u16..4,
        first in 0usize..4,
        width in 1u16..30,
        stale in prop_oneof![
            Just(Stale::No),
            Just(Stale::Restarted),
            Just(Stale::CapLowered),
        ],
        rules in any::<bool>(),
    ) {
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        let table = columns(&widths, &right);
        let row = row_in(&table, &cells);
        let mut o = opts(wrap, 40, row_cap);
        o.table.rules = rules;
        if stale != Stale::No {
            // Laid out in columns as wide as the cells, which the view then
            // shows narrower.
            table.widen(row.layout(o).table().unwrap().natural(), 40);
        }
        let layout = row.layout(o);
        let height = layout.table().unwrap().height();
        let cap = match stale {
            Stale::No => 40,
            Stale::Restarted => {
                table.restart(widths.clone(), right.clone());
                40
            }
            Stale::CapLowered => 2,
        };
        let (widths, right) = snapshot(&row, cap);
        let view = ColumnView {
            widths: &widths,
            right_aligned: &right,
            first,
            into: 0,
            width,
            border: false,
        };
        let total = widths.len().max(row.cells());
        let wide = |c: usize| u32::from(widths.get(c).copied().unwrap_or(1));
        let empty = |c: usize| row.cell(c).is_empty();
        prop_assert_eq!(layout.rows.len(), height + usize::from(rules));
        for r in 0..layout.rows.len() {
            let mut separators = Vec::new();
            let mut last_end = 0;
            let mut rule_cells = 0;
            let mut dots = Vec::new();
            for g in row.glyphs(&layout, r, &view) {
                prop_assert!(
                    g.x >= last_end,
                    "glyphs go left to right without covering"
                );
                last_end = g.x + u32::from(g.width);
                prop_assert!(last_end <= u32::from(width));
                let cell = match &g.part {
                    CellPart::Separator => {
                        separators.push(g.x);
                        continue;
                    }
                    CellPart::Rule => {
                        prop_assert_eq!(
                            r,
                            height,
                            "a rule only under the cells' lines"
                        );
                        prop_assert_eq!(
                            g.x,
                            rule_cells,
                            "the rule runs on without a gap"
                        );
                        rule_cells += 1;
                        if g.symbol == "┼" {
                            separators.push(g.x);
                        } else {
                            prop_assert_eq!(g.symbol, "┈");
                        }
                        continue;
                    }
                    CellPart::Empty => {
                        prop_assert_eq!(
                            r,
                            0,
                            "an empty cell's dot is on its first line"
                        );
                        let c = (first..total).find(|&c| {
                            left_of(&widths, first, c) + wide(c) > g.x
                        });
                        prop_assert!(
                            c.is_some_and(empty),
                            "a dot at {} in no empty cell",
                            g.x
                        );
                        dots.extend(c);
                        c
                    }
                    CellPart::Text { offset } => holding(&row, *offset),
                    CellPart::Ellipsis { hidden } => {
                        holding(&row, hidden.start)
                            .or_else(|| row.cells().checked_sub(1))
                    }
                    CellPart::Border | CellPart::Junction => {
                        unreachable!("CSV's rows have no border")
                    }
                };
                let c = cell.expect("a cell's glyph");
                prop_assert!(c >= first, "column {} scrolled away", c);
                let x = left_of(&widths, first, c);
                let w = wide(c);
                prop_assert!(
                    g.x >= x && last_end <= x + w,
                    "{:?} at {} outside column {}",
                    g.symbol,
                    g.x,
                    c
                );
            }
            // A separator after every column but the last, on every line; the
            // rule crosses each.
            let want: Vec<u32> = (first..total.saturating_sub(1))
                .map(|c| left_of(&widths, first, c) + wide(c) + 1)
                .filter(|x| *x < u32::from(width))
                .collect();
            prop_assert_eq!(separators, want);
            if r == height {
                // Under every column shown, to the edge.
                let reach = total
                    .checked_sub(1)
                    .filter(|&last| last >= first)
                    .map_or(0, |last| {
                        left_of(&widths, first, last) + wide(last)
                    });
                prop_assert_eq!(rule_cells, reach.min(u32::from(width)));
            }
            // A dot in every empty cell whose first cell (its last, aligned
            // right) shows.
            let want_dots: Vec<usize> = (first..total)
                .filter(|&c| r == 0 && empty(c))
                .filter(|&c| {
                    let x = left_of(&widths, first, c);
                    let at = if right.get(c) == Some(&true) {
                        x + wide(c) - 1
                    } else {
                        x
                    };
                    at < u32::from(width)
                })
                .collect();
            prop_assert_eq!(dots, want_dots);
        }
    }

    #[test]
    fn cell_matches_are_each_cells_own(
        cells in prop::collection::vec("[ab \n]{0,6}", 0..5),
        pattern in prop::sample::select(vec![
            "a", "ab", "^a", "b$", r"\bab", "a*", r"\s", ".", "b\na",
            "(?m)^b",
        ]),
        stop_after in 0usize..6,
    ) {
        let q = Query::new(pattern, CaseMode::Sensitive).unwrap();
        // Each cell searched alone, as a string of its own.
        let mut want = Vec::new();
        let mut start = 0u32;
        for cell in &cells {
            let own = cell.clone();
            for m in q.regex().find_iter(&own) {
                want.push((start + m.start() as u32, start + m.end() as u32));
            }
            start += own.len() as u32;
        }
        let text = cells.concat();
        let ends: Vec<u32> = cells
            .iter()
            .scan(0u32, |end, cell| {
                *end += cell.len() as u32;
                Some(*end)
            })
            .collect();
        let mut got = Vec::new();
        let flow =
            few_doc::table::cell_matches(&q, &text, &ends, |s, e| {
                got.push((s, e));
                if got.len() == stop_after {
                    Flow::Stop
                } else {
                    Flow::Continue
                }
            });
        let stopped = stop_after > 0 && want.len() >= stop_after;
        prop_assert_eq!(
            flow,
            if stopped { Flow::Stop } else { Flow::Continue }
        );
        if stopped {
            want.truncate(stop_after);
        }
        prop_assert_eq!(got, want);
    }
}

// ---- links in cells ----

/// `row`, the only block of a document, and the links a cache lays out in it,
/// looking for them when `detect`.
fn links_laid_out(
    row: TableRow,
    detect: bool,
) -> (Arc<Block>, Vec<FoundLink>) {
    let block = Arc::new(Block::TableRow(Box::new(row)));
    let doc = Rows(vec![Arc::clone(&block)]);
    let mut cache = LayoutCache::new(4);
    cache.detect_links(detect);
    let links = cache
        .get(&doc, BlockId(0), opts(Wrap::Chop, 0, 0))
        .links
        .clone();
    (block, links)
}

/// The text of each of `links`, found in the table row `block`.
fn read<'a>(block: &'a Block, links: &[FoundLink]) -> Vec<&'a str> {
    let row = block.as_table_row().expect("a table row");
    links
        .iter()
        .map(|link| &row.text()[link.at.start as usize..link.at.end as usize])
        .collect()
}

#[test]
fn a_row_holds_a_lines_first_links_and_one_its_cut_may_go_past_is_left_out() {
    let table = columns(&[], &[]);
    let cells = vec!["www.a.io"; MAX_LINKS_PER_BLOCK + 10];
    let (block, links) = links_laid_out(row_in(&table, &cells), true);
    assert_eq!(links.len(), MAX_LINKS_PER_BLOCK);
    let row = block.as_table_row().unwrap();
    for (i, link) in links.iter().enumerate() {
        assert_eq!(link.at, row.cell(i), "link {i} is its cell's");
    }

    {
        let table = columns(&[], &[]);
        // (the row's last cell, the links found in it once the row is cut
        // there): one with only what an address or a file's name may go on
        // with after it may go on past the cut.
        let cases: &[(&str, &[&str])] = &[
            ("go to https://example.net/a", &[]),
            ("https://example.net/a, then", &["https://example.net/a"]),
            ("see x.rs.", &[]),
            ("x.rs:3 now", &["x.rs:3"]),
        ];
        for &(last, want) in cases {
            let mut row = row_in(&table, &["https://first.io/", last]);
            row.set_cut(true);
            let (row, links) = links_laid_out(row, true);
            let found = read(&row, &links);
            let mut expected = vec!["https://first.io/"];
            expected.extend(want);
            assert_eq!(found, expected, "{last:?}");
            // Not cut, every one stays.
            let (row, links) = links_laid_out(
                row_in(&table, &["https://first.io/", last]),
                true,
            );
            assert_eq!(read(&row, &links).len(), 2, "{last:?} whole");
        }
    }
}

proptest! {
    #[test]
    fn cell_links_are_each_cells_own(
        cells in prop::collection::vec(
            prop::collection::vec(
                prop::sample::select(vec![
                    "www.", "https://", "file://", "a", "x.rs", "/", ":3",
                    " ", ".", ")", "(", "\n", "é", "<",
                ]),
                0..6,
            )
            .prop_map(|pieces| pieces.concat()),
            0..6,
        ),
    ) {
        // Each cell looked at alone, as a line of its own.
        let mut want = Vec::new();
        let mut start = 0u32;
        let mut own = Vec::new();
        for cell in &cells {
            find_links(cell, &mut own);
            want.extend(own.iter().map(|link| {
                let text =
                    &cell[link.at.start as usize..link.at.end as usize];
                (start + link.at.start, text.to_owned())
            }));
            start += cell.len() as u32;
        }
        let table = columns(&[], &[]);
        let cells: Vec<&str> = cells.iter().map(String::as_str).collect();
        // Unless the cache looks for them, none.
        let (_, none) = links_laid_out(row_in(&table, &cells), false);
        prop_assert!(none.is_empty());
        let (block, links) = links_laid_out(row_in(&table, &cells), true);
        let row = block.as_table_row().unwrap();
        let got: Vec<(u32, String)> = links
            .iter()
            .map(|link| {
                let text =
                    &row.text()[link.at.start as usize..link.at.end as usize];
                (link.at.start, text.to_owned())
            })
            .collect();
        prop_assert_eq!(got, want);
    }
}

// ---- framed tables ----

/// A cell of a framed table to build: its text, the columns and rows it
/// takes, and how it aligns when told.
#[derive(Clone, Debug)]
struct Spec {
    text: String,
    span: u16,
    down: u16,
    align: Option<CellAlign>,
}

/// The blocks of a framed table of `rows`, the first `header` of them
/// naming the columns: its top border, its rows, its bottom border.
fn framed(rows: &[Vec<Spec>], header: u32) -> Vec<TableRow> {
    let mut grid = GridBuilder::new(0);
    grid.header_rows(header);
    let mut placed = Vec::new();
    for row in rows {
        assert!(grid.row());
        let cells: Vec<&Spec> = row
            .iter()
            .filter(|s| {
                let mut cell = NewCell::of(&s.text, 8);
                cell.span = s.span;
                cell.down = s.down;
                cell.align = s.align;
                grid.cell(cell)
            })
            .collect();
        placed.push(cells);
    }
    let columns = Arc::new(TableColumns::framed(grid.build()));
    let mut blocks =
        vec![TableRow::framed(Arc::clone(&columns), FramedRow::Top)];
    for (r, cells) in placed.iter().enumerate() {
        let mut row = TableRow::framed(
            Arc::clone(&columns),
            FramedRow::Cells(r as u32),
        );
        for s in cells {
            row.push(&s.text, Style::new());
            row.end_cell();
        }
        blocks.push(row);
    }
    blocks.push(TableRow::framed(columns, FramedRow::Bottom));
    blocks
}

/// Options for framed rows in a text area `width` cells wide, wrapping at
/// words; tabs every 8 columns.
fn framed_opts(width: u16) -> LayoutOpts {
    LayoutOpts {
        width,
        wrap: Wrap::Words,
        tab_width: 8,
        table: TableOpts::NONE,
        ..opts(Wrap::Words, 0, 0)
    }
}

/// Each block of a framed table laid out under `o`, with the widths it was
/// laid out in.
fn framed_rows(
    blocks: &[TableRow],
    o: LayoutOpts,
) -> Vec<(&TableRow, Layout, Arc<Solved>)> {
    blocks
        .iter()
        .map(|row| {
            let layout = row.layout(o);
            let solved = Arc::clone(
                layout
                    .table()
                    .and_then(|t| t.solved())
                    .expect("a framed row's layout keeps its widths"),
            );
            (row, layout, solved)
        })
        .collect()
}

/// A cell's text in a framed table generated for the properties: words of
/// narrow and wide letters, some on lines of their own.
fn any_cell_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        ("[a-e日]{1,5}", prop_oneof![3 => Just(' '), 1 => Just('\n')]),
        1..5,
    )
    .prop_map(|words| {
        let mut text = String::new();
        for (i, (word, gap)) in words.iter().enumerate() {
            if i > 0 {
                text.push(*gap);
            }
            text.push_str(word);
        }
        text
    })
}

fn any_align() -> impl Strategy<Value = Option<CellAlign>> {
    prop_oneof![
        Just(None),
        Just(Some(CellAlign::Left)),
        Just(Some(CellAlign::Centre)),
        Just(Some(CellAlign::Right)),
    ]
}

/// A framed table's rows of cells, some spanning columns and rows; empty
/// cells and numbers among them.
fn any_table() -> impl Strategy<Value = Vec<Vec<Spec>>> {
    let text = prop_oneof![
        6 => any_cell_text(),
        1 => Just(String::new()),
        1 => "[0-9]{1,4}",
    ];
    let span = prop_oneof![4 => Just(1u16), 1 => 2u16..4];
    let down = prop_oneof![4 => Just(1u16), 1 => 2u16..4];
    let cell = (text, span, down, any_align()).prop_map(
        |(text, span, down, align)| Spec {
            text,
            span,
            down,
            align,
        },
    );
    prop::collection::vec(prop::collection::vec(cell, 0..5), 1..6)
}

/// The arms a box-drawing symbol has: up, down, left and right.
fn arms(symbol: &str) -> [bool; 4] {
    match symbol {
        "│" => [true, true, false, false],
        "─" | "═" => [false, false, true, true],
        "┌" | "╒" => [false, true, false, true],
        "┐" | "╕" => [false, true, true, false],
        "└" | "╘" => [true, false, false, true],
        "┘" | "╛" => [true, false, true, false],
        "├" | "╞" => [true, true, false, true],
        "┤" | "╡" => [true, true, true, false],
        "┬" | "╤" => [false, true, true, true],
        "┴" | "╧" => [true, false, true, true],
        "┼" | "╪" => [true, true, true, true],
        _ => [false; 4],
    }
}

proptest! {
    #[test]
    fn solving_fits_the_room_whenever_the_narrowest_widths_do(
        needs in prop::collection::vec(
            prop::collection::vec((1u16..12, 0u16..20, 1u16..3), 1..6),
            1..5,
        ),
        width in 0u16..160,
    ) {
        let mut grid = GridBuilder::new(0);
        for row in &needs {
            grid.row();
            for &(min, more, lines) in row {
                let need = CellNeed {
                    min,
                    max: min + more,
                    lines,
                };
                grid.cell(NewCell {
                    need,
                    ..NewCell::default()
                });
            }
        }
        let grid = grid.build();
        // Each column's narrowest and widest are its widest cell's.
        let n = needs.iter().map(Vec::len).max().unwrap();
        let of = |c: usize, f: &dyn Fn(&(u16, u16, u16)) -> u16| -> u64 {
            needs
                .iter()
                .filter_map(|r| r.get(c))
                .map(|need| u64::from(f(need)))
                .max()
                .unwrap()
        };
        let narrowest: Vec<u64> =
            (0..n).map(|c| of(c, &|&(min, _, _)| min)).collect();
        let widest: Vec<u64> = (0..n)
            .map(|c| of(c, &|&(min, more, _)| min + more))
            .collect();
        let solved = grid.solved(width);
        let widths: Vec<u64> =
            solved.widths.iter().map(|&w| u64::from(w)).collect();
        prop_assert_eq!(widths.len(), n);
        // The text less the borders and the gaps between columns.
        let room = i64::from(width) - 4 - 3 * (n as i64 - 1);
        for c in 0..n {
            prop_assert!(
                narrowest[c] <= widths[c] && widths[c] <= widest[c],
                "column {}: {:?}",
                c,
                widths
            );
        }
        let sum = |w: &[u64]| w.iter().sum::<u64>() as i64;
        if sum(&widest) <= room {
            prop_assert_eq!(&widths, &widest);
        } else if sum(&narrowest) <= room {
            prop_assert_eq!(sum(&widths), room, "the table fills the text");
        } else {
            prop_assert_eq!(&widths, &narrowest);
        }
        // At their widest, whatever the width.
        grid.set_widest(true);
        let at_widest: Vec<u64> = grid
            .solved(width)
            .widths
            .iter()
            .map(|&w| u64::from(w))
            .collect();
        prop_assert_eq!(at_widest, widest);
    }

    #[test]
    fn every_framed_row_is_as_wide_as_its_top_border(
        table in any_table(), header in 0u32..3, width in 1u16..100,
        first in 0usize..4, into in 0u16..40, widest in any::<bool>(),
    ) {
        let blocks = framed(&table, header);
        let grid = blocks[0].columns().grid().unwrap();
        grid.set_widest(widest);
        // Drawn in a view wide enough for all of it, from `into` cells into
        // its first column (less than all of them).
        let wide = 2000;
        let mut edge = None;
        for (row, layout, solved) in framed_rows(&blocks, framed_opts(width))
        {
            let into = solved.widths.get(first).map_or(0, |&w| into % w);
            let view = ColumnView {
                into,
                ..grid.view(&solved, first, wide)
            };
            // Where column `c` starts: past the border's line and space,
            // `into` cells before the first column's end.
            let start = |c: usize| {
                2 - i64::from(into)
                    + i64::from(left_of(&solved.widths, first, c))
            };
            let cells = match row.framed_row() {
                Some(FramedRow::Cells(r)) => grid.row_cells(r as usize),
                _ => &[],
            };
            for r in 0..layout.rows.len() {
                let glyphs: Vec<TableGlyph> =
                    row.framed_glyphs(&layout, r, &view).collect();
                screen_row(glyphs.iter().cloned(), wide);
                let end = glyphs
                    .iter()
                    .map(|g| g.x + u32::from(g.width))
                    .max()
                    .unwrap_or(0);
                prop_assert_eq!(
                    *edge.get_or_insert(end),
                    end,
                    "screen row {} of {:?}",
                    r,
                    row.framed_row()
                );
                // Each cell's text lies in the columns it spans, which hold
                // its narrowest (its widest, when widest).
                for (i, cell) in cells.iter().enumerate() {
                    let (col, span) =
                        (usize::from(cell.column), usize::from(cell.span));
                    let room = solved.widths[col..col + span]
                        .iter()
                        .map(|&w| u32::from(w))
                        .sum::<u32>()
                        + 3 * (span as u32 - 1);
                    let bytes = row.cell(i);
                    let need = measure_cell(
                        &row.text()[bytes.start as usize..bytes.end as usize],
                        8,
                    );
                    let least = if widest { need.max } else { need.min };
                    prop_assert!(
                        room >= u32::from(least),
                        "cell {} in {}",
                        i,
                        room
                    );
                }
                for g in &glyphs {
                    let offset = match &g.part {
                        CellPart::Text { offset } => *offset,
                        CellPart::Ellipsis { hidden } => hidden.start,
                        _ => continue,
                    };
                    let i = holding(row, offset)
                        .or_else(|| row.cells().checked_sub(1))
                        .unwrap();
                    let cell = cells[i];
                    let (col, last) = (
                        usize::from(cell.column),
                        usize::from(cell.column + cell.span - 1),
                    );
                    prop_assert!(last >= first, "a cell scrolled away shows");
                    let left = start(col.max(first)).max(2);
                    let right = start(last) + i64::from(solved.widths[last]);
                    let x = i64::from(g.x);
                    prop_assert!(
                        x >= left && x + i64::from(g.width) <= right,
                        "{:?} at {} outside {}..{}",
                        g.symbol,
                        g.x,
                        left,
                        right
                    );
                }
            }
        }
    }

    #[test]
    fn junctions_join(
        table in any_table(), header in 0u32..3, width in 1u16..100,
        first in 0usize..4, into in 0u16..40, widest in any::<bool>(),
        wide in prop_oneof![Just(2000u16), 1u16..60],
    ) {
        let blocks = framed(&table, header);
        let grid = blocks[0].columns().grid().unwrap();
        grid.set_widest(widest);
        // Every screen row's symbols cell by cell, with its block and
        // whether it holds no cell's text: a border or a rule. Drawn from
        // `into` cells into the first column, in a view `wide` cells wide:
        // all of it, or cut on the right.
        let mut screen: Vec<(usize, bool, Vec<String>)> = Vec::new();
        let rows = framed_rows(&blocks, framed_opts(width));
        for (b, (row, layout, solved)) in rows.iter().enumerate() {
            let into = solved.widths.get(first).map_or(0, |&w| into % w);
            let view = ColumnView {
                into,
                ..grid.view(solved, first, wide)
            };
            let height = layout.table().unwrap().height();
            for r in 0..layout.rows.len() {
                // Each in the view, none drawn over another.
                screen_row(row.framed_glyphs(layout, r, &view), wide);
                let mut cells = vec![String::from(" "); usize::from(wide)];
                for g in row.framed_glyphs(layout, r, &view) {
                    cells[g.x as usize] = g.symbol.to_owned();
                }
                let line =
                    !matches!(row.framed_row(), Some(FramedRow::Cells(_)))
                        || r == height;
                screen.push((b, line, cells));
            }
        }
        let at = |y: usize, x: usize| arms(&screen[y].2[x]);
        for y in 0..screen.len() {
            let (block, line) = (screen[y].0, screen[y].1);
            for x in 0..usize::from(wide) {
                let [up, down, left, right] = at(y, x);
                if line {
                    // Along a border or a rule every arm meets another, up to
                    // the view's right edge.
                    if x + 1 < usize::from(wide) {
                        prop_assert_eq!(
                            right,
                            at(y, x + 1)[2],
                            "row {}, column {}",
                            y,
                            x
                        );
                    }
                    let before = x > 0 && at(y, x - 1)[3];
                    prop_assert_eq!(left, before, "row {}, column {}", y, x);
                }
                // Up and down: around a border or a rule, and within a row.
                if let Some((next, next_line, _)) = screen.get(y + 1)
                    && (line || *next_line || *next == block)
                {
                    prop_assert_eq!(
                        down,
                        at(y + 1, x)[0],
                        "rows {} and {}, column {}",
                        y,
                        y + 1,
                        x
                    );
                }
                if y == 0 {
                    prop_assert!(!up, "nothing above the top border");
                }
                if y + 1 == screen.len() {
                    prop_assert!(!down, "nothing below the bottom border");
                }
            }
        }
    }
}
