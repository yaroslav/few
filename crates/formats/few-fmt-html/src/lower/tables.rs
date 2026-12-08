//! A page's tables: framed, their cells placed as HTML places them; or, when
//! laid out with a table, flowed as text.

use std::sync::Arc;

use few_doc::look::Part;
use few_doc::table::{
    CellAlign, FramedRow, Grid, GridBuilder, NewCell, TableColumns, TableRow,
};
use few_doc::{Block, StyledLine};

use super::inline::Look;
use super::{Flow, Kind, Lowerer};
use crate::tree::{NodeId, NodeKind, Tree};

/// The slots (rows times columns) all of a page's framed tables may take
/// together: past them a table flows as text. A slot costs four bytes; a page
/// of a thousand-column table in every few dozen bytes stays bounded.
pub(crate) const PAGE_SLOTS: usize = 1 << 24;

/// The framed tables a book's chapter numbers, from its first number on: the
/// numbers before the next chapter's first. Past them a table flows as text.
const CHAPTER_TABLES: usize = 1 << 16;

/// Whether `table` lays a page out rather than holding data, and so flows as
/// text: it is marked so (`role="presentation"` or `"none"`), has one column,
/// or a cell of it holds a heading or another table. Paragraphs and lists in
/// its cells are cell text.
pub(crate) fn lays_out(tree: &Tree, table: NodeId) -> bool {
    let role = tree
        .attr(table, "role")
        .map(|r| r.trim().to_ascii_lowercase());
    if matches!(role.as_deref(), Some("presentation" | "none")) {
        return true;
    }
    let mut most_cells = 0;
    for row in rows_of(tree, table) {
        let mut cells = 0;
        for cell in tree.children(row).filter(|&c| is_cell(tree, c)) {
            cells += 1;
            if holds_heading_or_table(tree, cell) {
                return true;
            }
        }
        most_cells = most_cells.max(cells);
    }
    most_cells <= 1
}

fn is_cell(tree: &Tree, n: NodeId) -> bool {
    tree.is_html(n, "td") || tree.is_html(n, "th")
}

/// Whether anything below `cell` is a heading or a table.
fn holds_heading_or_table(tree: &Tree, cell: NodeId) -> bool {
    let mut next = tree.first_child(cell);
    while let Some(n) = next {
        if tree.kind(n) == NodeKind::Element {
            let name = tree.local_name(n).unwrap_or("");
            if tree.is_html(n, name)
                && matches!(
                    name,
                    "table" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                )
            {
                return true;
            }
        }
        next = tree.first_child(n).or_else(|| next_up(tree, n, cell));
    }
    false
}

/// The node after `n` in document order once its children are done, within
/// `root`.
pub(super) fn next_up(
    tree: &Tree,
    n: NodeId,
    root: NodeId,
) -> Option<NodeId> {
    let mut at = n;
    loop {
        if at == root {
            return None;
        }
        if let Some(sibling) = tree.next_sibling(at) {
            return Some(sibling);
        }
        at = tree.parent(at)?;
    }
}

/// The rows of `table` in its groups, in source order: those of its `thead`,
/// `tbody` and `tfoot` elements and those it holds itself.
fn rows_of(tree: &Tree, table: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    tree.children(table).flat_map(move |child| {
        let group = ["thead", "tbody", "tfoot"]
            .iter()
            .any(|g| tree.is_html(child, g));
        let rows: Box<dyn Iterator<Item = NodeId>> = if group {
            Box::new(
                tree.children(child).filter(move |&r| tree.is_html(r, "tr")),
            )
        } else if tree.is_html(child, "tr") {
            Box::new(std::iter::once(child))
        } else {
            Box::new(std::iter::empty())
        };
        rows
    })
}

/// A table's rows in the order they show: its head's, its bodies' and its
/// own, its foot's last; each with how many rows of its group follow it,
/// itself included.
struct Order {
    rows: Vec<(NodeId, usize)>,
    /// How many of the first rows name the columns.
    header: usize,
    caption: Option<NodeId>,
}

impl Order {
    fn of(tree: &Tree, table: NodeId) -> Order {
        let mut head = Vec::new();
        let mut body = Vec::new();
        let mut foot = Vec::new();
        let mut caption = None;
        // Rows the table holds itself, a group of their own up to the next
        // group.
        let mut loose: Vec<NodeId> = Vec::new();
        // Adds a group's rows to `rows`, each with the rows of the group from
        // it on.
        let add = |group: &mut Vec<NodeId>,
                   rows: &mut Vec<(NodeId, usize)>| {
            let n = group.len();
            rows.extend(group.drain(..).enumerate().map(|(i, r)| (r, n - i)));
        };
        for child in tree.children(table) {
            if tree.is_html(child, "tr") {
                loose.push(child);
                continue;
            }
            add(&mut loose, &mut body);
            let mut group: Vec<NodeId> = tree
                .children(child)
                .filter(|&r| tree.is_html(r, "tr"))
                .collect();
            if tree.is_html(child, "caption") {
                caption = caption.or(Some(child));
            } else if tree.is_html(child, "thead") && head.is_empty() {
                add(&mut group, &mut head);
            } else if tree.is_html(child, "tfoot") {
                add(&mut group, &mut foot);
            } else if tree.is_html(child, "tbody")
                || tree.is_html(child, "thead")
            {
                add(&mut group, &mut body);
            }
        }
        add(&mut loose, &mut body);
        let header = if head.is_empty() {
            // A first row of header cells alone names the columns.
            let first = body.first().map(|&(r, _)| r);
            let all_th = first.is_some_and(|r| {
                let mut cells =
                    tree.children(r).filter(|&c| is_cell(tree, c)).peekable();
                cells.peek().is_some() && cells.all(|c| tree.is_html(c, "th"))
            });
            usize::from(all_th)
        } else {
            head.len()
        };
        let mut rows = head;
        rows.extend(body);
        rows.extend(foot);
        Order {
            rows,
            header,
            caption,
        }
    }
}

/// A cell's `colspan` or `rowspan`: digits after white space, as HTML reads
/// them; `None` when it says nothing it can read.
fn count(value: Option<&str>) -> Option<u32> {
    let value = value?.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let end = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    let digits = &value[..end.min(9)];
    digits.parse().ok()
}

/// How `align` places a cell's lines.
fn align(value: Option<&str>) -> Option<CellAlign> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "left" | "justify" => Some(CellAlign::Left),
        "center" | "middle" => Some(CellAlign::Centre),
        "right" => Some(CellAlign::Right),
        _ => None,
    }
}

/// A cell's lines as they are placed: they go in a row of the grid, or after
/// the table.
type CellLines = Vec<StyledLine>;

impl Lowerer<'_> {
    /// `cell`'s text as lines, lowered as a flow of its own in `look`: its
    /// paragraphs and list items each a line, an item's marker before it.
    fn cell_lines(&mut self, cell: NodeId, look: Look) -> CellLines {
        let outer = std::mem::replace(
            &mut self.flow,
            Flow {
                cell: Some(Vec::new()),
                ..Flow::default()
            },
        );
        let outer_look = self.look;
        self.look = self.look.with(look);
        self.walk_from(cell);
        self.end_line();
        self.settle_item();
        let mut lines = self.flow.cell.take().unwrap_or_default();
        lines.shrink_to_fit();
        self.flow = outer;
        self.look = outer_look;
        lines
    }

    /// Lowers framed table `table`: its caption a line above it, then its top
    /// border, its rows in their grid and its bottom border, held as the
    /// blocks are now (its lead). Cells the grid has no room for, and a table
    /// past the page's slots, flow as lines.
    pub(super) fn framed_table(&mut self, table: NodeId) {
        let tree = self.tree;
        let order = Order::of(tree, table);
        if let Some(caption) = order.caption {
            for line in self.cell_lines(caption, Look::default()) {
                self.place(
                    Part::Paragraph,
                    line,
                    Vec::new(),
                    tree.line(caption),
                );
            }
        }
        self.settle_item();
        let number = self
            .tables_from
            .saturating_add(self.out.tables.len() as u32);
        let mut grid = GridBuilder::new(number);
        grid.header_rows(order.header as u32);
        grid.lead(self.lead_now());
        // Each row's cells placed, and the lines of those that weren't.
        let mut placed: Vec<(NodeId, Vec<CellLines>)> = Vec::new();
        let mut spilled: Vec<(u32, CellLines)> = Vec::new();
        let mut full = false;
        // What the cells' lines, the rows placed and the grid being built
        // hold until the table is made.
        let mut built = grid.heap_bytes();
        let mut collected = built;
        self.hold(built);
        for &(row, rows_left) in &order.rows {
            full = full || !grid.row();
            let mut cells = Vec::new();
            for cell in tree.children(row).filter(|&c| is_cell(tree, c)) {
                let header = tree.is_html(cell, "th");
                let lines = self.cell_lines(
                    cell,
                    if header { Look::BOLD } else { Look::default() },
                );
                let cost = lines
                    .iter()
                    .map(|l| size_of::<StyledLine>() + l.heap_bytes())
                    .sum::<usize>();
                collected += cost;
                self.hold(cost);
                if self.out.over {
                    return;
                }
                let text = joined(&lines);
                let mut new = NewCell::of(&text, 8);
                new.span = count(tree.attr(cell, "colspan"))
                    .map_or(1, |n| n.clamp(1, 1000) as u16);
                new.down = match count(tree.attr(cell, "rowspan")) {
                    // To the end of its row group.
                    Some(0) => rows_left.min(usize::from(u16::MAX)) as u16,
                    Some(n) => n.clamp(1, u32::from(u16::MAX)) as u16,
                    None => 1,
                };
                new.align = align(tree.attr(cell, "align"))
                    .or(align(tree.attr(row, "align")));
                if !full && grid.cell(new) {
                    cells.push(lines);
                } else {
                    spilled.push((tree.line(cell), lines));
                }
            }
            if !full {
                cells.shrink_to_fit();
                // Its place in the list, with room for the list to grow.
                let cost = 2 * size_of::<(NodeId, Vec<CellLines>)>()
                    + cells.capacity() * size_of::<CellLines>();
                collected += cost;
                self.hold(cost);
                placed.push((row, cells));
            }
            let now = grid.heap_bytes();
            collected += now.saturating_sub(built);
            self.hold(now.saturating_sub(built));
            built = now;
            if self.out.over {
                return;
            }
        }
        let slots = grid.slots();
        // A book's chapter numbers no more tables than it has numbers of its
        // own.
        let numbered =
            self.files.is_none() || self.out.tables.len() < CHAPTER_TABLES;
        if placed.is_empty() || slots > self.slots_left || !numbered {
            // No room or number left on the page: its cells as lines.
            for (row, cells) in placed {
                for lines in cells {
                    self.flow_lines(lines, tree.line(row));
                }
            }
        } else {
            self.slots_left -= slots;
            let columns = Arc::new(TableColumns::framed(grid.build()));
            self.hold(columns.grid().map_or(0, Grid::heap_bytes));
            self.space_before(&Part::Paragraph);
            let first = tree.line(table);
            self.push(
                Block::TableRow(Box::new(TableRow::framed(
                    Arc::clone(&columns),
                    FramedRow::Top,
                ))),
                Kind::Border,
                first,
            );
            let mut last = first;
            for (r, (row, cells)) in placed.into_iter().enumerate() {
                let mut shown = TableRow::framed(
                    Arc::clone(&columns),
                    FramedRow::Cells(r as u32),
                );
                for lines in cells {
                    for (i, line) in lines.iter().enumerate() {
                        if i > 0 {
                            shown.push(
                                "\n",
                                ratatui_core::style::Style::new(),
                            );
                        }
                        push_line(&mut shown, line);
                    }
                    shown.end_cell();
                }
                shown.shrink_to_fit();
                last = tree.line(row);
                self.push(
                    Block::TableRow(Box::new(shown)),
                    Kind::Numbered,
                    last,
                );
            }
            self.push(
                Block::TableRow(Box::new(TableRow::framed(
                    Arc::clone(&columns),
                    FramedRow::Bottom,
                ))),
                Kind::Border,
                last,
            );
            self.out.tables.push(columns);
            self.flow.last = Some(Part::Paragraph);
            self.flow.low = self.flow.nestings.len() - 1;
        }
        for (line, lines) in spilled {
            self.flow_lines(lines, line);
        }
        self.let_go(collected);
    }

    /// A cell's lines as paragraphs where the table would be.
    fn flow_lines(&mut self, lines: CellLines, at: u32) {
        for line in lines {
            self.place(Part::Paragraph, line, Vec::new(), at);
        }
    }
}

/// A cell's lines as one text, a line feed between each two.
fn joined(lines: &[StyledLine]) -> String {
    let mut text = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            text.push('\n');
        }
        text.push_str(line.text());
    }
    text
}

/// Appends `line`'s text to the current cell of `row`, each piece in its
/// style and link.
fn push_line(row: &mut TableRow, line: &StyledLine) {
    for span in line.spans() {
        let text =
            &line.text()[span.range.start as usize..span.range.end as usize];
        match span.extras.link.and_then(|link| line.link_target(link)) {
            Some(target) => row.push_linked(text, span.style, target),
            None => row.push(text, span.style),
        }
    }
}
