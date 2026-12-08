//! Previewing markdown and reading what the preview shows: the rows a page's
//! preview shows (few-fmt-html's own helpers), and markdown opened as few
//! opens a file.

#![allow(dead_code)]

#[path = "../../../few-fmt-html/tests/common/mod.rs"]
mod html;
#[path = "../../../few-fmt-html/tests/work/mod.rs"]
mod work;

use std::path::{Path, PathBuf};
use std::sync::Arc;

// Each test binary uses some of them.
use few_doc::{Block, Document, Form, Rendered};
use few_fmt_html::HtmlDocument;
use few_fmt_md::MarkdownFormat;
use few_format::{Format, Input, OpenCx};
#[allow(unused_imports)]
pub use html::{ids, looks, opts, owned, rows, settings, shown};
#[allow(unused_imports)]
pub use work::cpu_time;

/// Fixture `name` of this crate's tests.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// Fixture `name` of few-fmt-html's tests.
pub fn html_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../few-fmt-html/tests/fixtures")
        .join(name)
}

/// The file at `path` opened as few opens markdown.
pub fn previewed(path: &Path) -> Arc<dyn Document> {
    MarkdownFormat::new(settings())
        .open(Input::File(path.to_owned()), &OpenCx::default())
        .unwrap()
}

/// The page at `path` opened as few opens a page.
pub fn page_at(path: &Path) -> Arc<dyn Document> {
    few_fmt_html::HtmlFormat::new(settings())
        .open(Input::File(path.to_owned()), &OpenCx::default())
        .unwrap()
}

/// Markdown `text` previewed as a file `notes.md` in a folder of its own
/// holding `beside` too, each `(name, bytes)`; the folder lasts as long as
/// what is returned with it.
pub fn markdown_with(
    text: &str,
    beside: &[(&str, &[u8])],
) -> (tempfile::TempDir, Arc<dyn Document>) {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in beside {
        std::fs::write(dir.path().join(name), bytes).unwrap();
    }
    let path = dir.path().join("notes.md");
    std::fs::write(&path, text).unwrap();
    let doc = previewed(&path);
    (dir, doc)
}

/// Markdown `text` previewed.
pub fn markdown(text: &str) -> Arc<dyn Document> {
    markdown_with(text, &[]).1
}

/// The preview's facet.
pub fn rendered(doc: &dyn Document) -> Arc<dyn Rendered> {
    doc.rendered().expect("a preview")
}

/// What each block shows, blank ones left out: its first row's lead and its
/// text, or a table row's cells, with the looks of its text.
pub fn shapes(doc: &dyn Document) -> Vec<String> {
    let opts = opts(200);
    ids(doc)
        .into_iter()
        .filter_map(|id| {
            let block = doc.block(id);
            match &*block {
                Block::TableRow(row) => {
                    let framed = row.columns().grid().is_some();
                    let cells: Vec<&str> = (0..row.cells())
                        .map(|i| {
                            let range = row.cell(i);
                            &row.text()
                                [range.start as usize..range.end as usize]
                        })
                        .collect();
                    (!cells.is_empty())
                        .then(|| format!("table framed={framed} {cells:?}"))
                }
                Block::Image(_) => Some("picture".to_owned()),
                block => {
                    let (lead, line, code) = match block {
                        Block::Formed(formed) => (
                            formed
                                .lead_glyphs(0, &opts, 0)
                                .map(|g| g.symbol.to_owned())
                                .collect::<String>(),
                            formed.line(),
                            formed.form() == Form::Preformatted,
                        ),
                        Block::Line(line) => (String::new(), line, false),
                        _ => return None,
                    };
                    if line.text().trim().is_empty() && lead.trim().is_empty()
                    {
                        return None;
                    }
                    let looks: Vec<String> = line
                        .spans()
                        .iter()
                        .map(|s| format!("{:?}", s.style))
                        .collect();
                    Some(format!(
                        "{lead:?} {:?} code={code} {}",
                        line.text(),
                        looks.join(",")
                    ))
                }
            }
        })
        .collect()
}

/// What each block of `doc` says, blank ones left out: its text, a table
/// row's cells joined by ` | `.
pub fn said(doc: &dyn Document) -> Vec<String> {
    ids(doc)
        .into_iter()
        .filter_map(|id| {
            let block = doc.block(id);
            let text = match &*block {
                Block::TableRow(row) => (0..row.cells())
                    .map(|i| {
                        let range = row.cell(i);
                        &row.text()[range.start as usize..range.end as usize]
                    })
                    .collect::<Vec<_>>()
                    .join(" | "),
                Block::Image(_) => "picture".to_owned(),
                block => block.as_line()?.text().to_owned(),
            };
            (!text.trim().is_empty()).then_some(text)
        })
        .collect()
}

/// The styles of the text of `doc`'s block that says `text`.
pub fn styles_of(
    doc: &dyn Document,
    text: &str,
) -> Vec<ratatui_core::style::Style> {
    ids(doc)
        .into_iter()
        .find_map(|id| {
            let block = doc.block(id);
            let line = block.as_line()?;
            (line.text() == text)
                .then(|| line.spans().iter().map(|s| s.style).collect())
        })
        .unwrap_or_else(|| panic!("no block says {text:?}"))
}

/// The page `html` lowered as a page is.
pub fn page(html: &str) -> HtmlDocument {
    HtmlDocument::lower(html.as_bytes(), None, &settings()).unwrap()
}
