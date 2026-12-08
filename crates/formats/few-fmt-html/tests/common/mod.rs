//! Opening pages and reading the rows their previews show.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use few_doc::look::DocLooks;
use few_doc::table::TableRow;
use few_doc::{
    Block, BlockId, Document, Form, ImageZoom, LayoutOpts, PageMargins,
    TableOpts, Wrap,
};
use few_fmt_html::{HtmlDocument, HtmlFormat, HtmlSettings};
use few_format::{Format, Input, OpenCx};
use ratatui_core::style::{Color, Style};

/// Looks of their own for every part, so each can be told in a row.
pub fn looks() -> DocLooks {
    DocLooks {
        heading: Style::new().fg(Color::Yellow),
        code: Style::new().fg(Color::Green),
        link: Style::new().fg(Color::Blue).underlined(),
        dim: Style::new().fg(Color::DarkGray),
        // Note, tip, important, warning, caution: GitHub's hues.
        callouts: [
            Color::LightBlue,
            Color::LightGreen,
            Color::LightMagenta,
            Color::LightYellow,
            Color::LightRed,
        ]
        .map(|c| Style::new().fg(c)),
    }
}

pub fn settings() -> HtmlSettings {
    HtmlSettings {
        theme: "ansi".to_owned(),
        looks: Arc::new(looks),
    }
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// The page in fixture `name`, opened as few opens a file.
pub fn opened(name: &str) -> Arc<dyn Document> {
    HtmlFormat::new(settings())
        .open(Input::File(fixture(name)), &OpenCx::default())
        .unwrap()
}

/// Page `html`, read from no file.
pub fn page(html: &str) -> HtmlDocument {
    HtmlDocument::lower(html.as_bytes(), None, &settings())
        .expect("within the memory planned")
}

pub fn opts(width: u16) -> LayoutOpts {
    LayoutOpts {
        width,
        wrap: Wrap::Words,
        tab_width: 8,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts::NONE,
        page_margins: PageMargins::default(),
    }
}

/// A row as runs of text of one style.
pub type Runs = Vec<(String, Style)>;

pub fn runs(pairs: &[(&str, Style)]) -> Runs {
    pairs.iter().map(|&(t, s)| (t.to_owned(), s)).collect()
}

/// The ids of every block of `doc`, in order.
pub fn ids(doc: &dyn Document) -> Vec<BlockId> {
    let mut ids = Vec::new();
    let mut at = doc.first();
    while let Some(id) = at {
        ids.push(id);
        at = doc.next(id);
    }
    ids
}

/// Each screen row block `block` takes at `width` columns, wrapped at words,
/// as runs of one style, the blanks at its end left out: its lead, its rule,
/// its text.
pub fn block_rows(block: &Block, width: u16) -> Vec<Runs> {
    let o = opts(width);
    if let Block::TableRow(row) = block {
        return table_rows(row, width);
    }
    let (line, layout, text_opts) = match block {
        Block::Line(line) => (line, line.layout(o), o),
        Block::Formed(formed) => {
            (formed.line(), formed.layout(o), formed.text_opts(o))
        }
        other => panic!("not text: {other:?}"),
    };
    let mut rows = Vec::new();
    for (i, row) in layout.rows.iter().enumerate() {
        let mut cells: Vec<(String, Style)> = Vec::new();
        if let Some(formed) = block.formed() {
            for g in formed.lead_glyphs(i, &o, 0) {
                cells.push((g.symbol.to_owned(), g.style));
            }
            if let Form::Rule { ch, style, .. } = formed.form() {
                for _ in 0..formed.rule_cols(&o) {
                    cells.push((ch.to_string(), style));
                }
            }
        }
        for g in line.glyphs(*row, text_opts) {
            cells.push((g.symbol.to_owned(), g.style));
        }
        while cells.last().is_some_and(|(symbol, _)| symbol == " ") {
            cells.pop();
        }
        let mut runs = Runs::new();
        for (symbol, style) in cells {
            match runs.last_mut() {
                Some((text, last)) if *last == style => {
                    text.push_str(&symbol)
                }
                _ => runs.push((symbol, style)),
            }
        }
        rows.push(runs);
    }
    rows
}

/// Every screen row `doc` takes at `width` columns, as runs.
pub fn shown(doc: &dyn Document, width: u16) -> Vec<Runs> {
    ids(doc)
        .into_iter()
        .flat_map(|id| block_rows(&doc.block(id), width))
        .collect()
}

/// The text of every screen row `doc` takes at `width` columns.
pub fn rows(doc: &dyn Document, width: u16) -> Vec<String> {
    shown(doc, width)
        .into_iter()
        .map(|runs| runs.into_iter().map(|(text, _)| text).collect())
        .collect()
}

pub fn owned(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|&row| row.to_owned()).collect()
}

/// The text of each block of `doc` (a rule's empty).
pub fn texts(doc: &dyn Document) -> Vec<String> {
    ids(doc)
        .into_iter()
        .map(|id| {
            doc.block(id)
                .as_line()
                .map_or_else(String::new, |line| line.text().to_owned())
        })
        .collect()
}

/// Each screen row a framed table's row takes in a text area `width` cells
/// wide, from its first column: its lead, then its glyphs, as runs, the
/// blanks at its end left out.
pub fn table_rows(row: &TableRow, width: u16) -> Vec<Runs> {
    let layout = row.layout(opts(width));
    let grid = row.columns().grid().expect("a framed row");
    let solved = layout
        .table()
        .and_then(|t| t.solved())
        .expect("a framed row keeps its widths");
    let lead = grid.lead_cols(width);
    let view = grid.view(solved, 0, width - lead);
    let mut rows = Vec::new();
    for r in 0..layout.rows.len() {
        // Each glyph and its style, `col` counting the columns they take.
        let mut cells: Vec<(String, Style)> = Vec::new();
        let mut col = 0u32;
        for g in grid.lead_glyphs(width, 0) {
            let symbol = if g.symbol == " " {
                " ".repeat(usize::from(g.width))
            } else {
                g.symbol.to_owned()
            };
            cells.push((symbol, g.style));
            col += u32::from(g.width);
        }
        let lead = col;
        for g in row.framed_glyphs(&layout, r, &view) {
            while col < lead + g.x {
                cells.push((" ".to_owned(), Style::new()));
                col += 1;
            }
            cells.push((g.symbol.to_owned(), g.style));
            col += u32::from(g.width);
        }
        while cells.last().is_some_and(|(symbol, _)| symbol == " ") {
            cells.pop();
        }
        let mut runs = Runs::new();
        for (symbol, style) in cells {
            match runs.last_mut() {
                Some((text, last)) if *last == style => {
                    text.push_str(&symbol)
                }
                _ => runs.push((symbol, style)),
            }
        }
        rows.push(runs);
    }
    rows
}
