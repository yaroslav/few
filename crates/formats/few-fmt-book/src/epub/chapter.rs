//! A part of a book as read: its XHTML lowered as a page is, its pictures
//! from the book.

use std::sync::Arc;

use few_doc::book::{PageRect, ReadUnit};
use few_doc::{Block, BlockId, Document, HeadingAt, Rendered, StyledLine};
use few_fmt_html::HtmlDocument;
use regex::Regex;

/// A part of a book as read: its blocks as a page's preview has them (its
/// headings, paragraphs, lists, quotes, code, framed tables and pictures),
/// placed in the part by the share of its source before each block's element;
/// or why it couldn't be read. The default says nothing.
#[derive(Default)]
pub struct ChapterText {
    page: Option<HtmlDocument>,
    failed: Option<String>,
}

impl ChapterText {
    /// The part lowered as `page`.
    pub(crate) fn of(page: HtmlDocument) -> ChapterText {
        ChapterText {
            page: Some(page),
            failed: None,
        }
    }

    /// Its blocks as lowered (a picture's as its line), none for a part that
    /// failed.
    fn lowered(&self) -> &[Arc<Block>] {
        self.page.as_ref().map_or(&[], HtmlDocument::blocks)
    }
}

impl std::fmt::Debug for ChapterText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChapterText")
            .field("blocks", &self.lowered().len())
            .field("failed", &self.failed)
            .finish()
    }
}

impl ReadUnit for ChapterText {
    fn failed_for(reason: &str) -> ChapterText {
        ChapterText {
            page: None,
            failed: Some(reason.to_owned()),
        }
    }

    fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    fn len(&self) -> usize {
        self.lowered().len()
    }

    /// As it shows now: a picture as itself, or as its line where pictures
    /// show as lines or it couldn't be drawn.
    fn block(&self, n: usize) -> Arc<Block> {
        match &self.page {
            Some(page) => page.block(BlockId(n as u64)),
            None => Arc::new(Block::Line(StyledLine::default())),
        }
    }

    /// A line or a table's row showing something: not an empty line, a rule,
    /// a table's border or a picture.
    fn holds_text(&self, n: usize) -> bool {
        self.page.as_ref().is_some_and(|page| page.holds_text(n))
    }

    fn text(&self, n: usize) -> &str {
        match self.lowered().get(n).map(|block| &**block) {
            Some(Block::TableRow(row)) => row.text(),
            Some(block) => block.as_line().map_or("", StyledLine::text),
            None => "",
        }
    }

    /// A table's row cell by cell (no match crosses a cell), a picture by its
    /// line where it shows as one.
    fn matches_from(
        &self,
        n: usize,
        re: &Regex,
        at: usize,
        each: &mut dyn FnMut(u32, u32),
    ) {
        if let Some(page) = &self.page {
            page.matches_from(n, re, at, &mut |start, end| {
                each(start, end - start)
            });
        }
    }

    /// Always: a part of a book's text is text, whatever it says.
    fn has_text(&self) -> bool {
        true
    }

    fn bytes(&self) -> usize {
        size_of::<ChapterText>()
            + self.page.as_ref().map_or(0, HtmlDocument::heap_bytes)
            + self.failed.as_ref().map_or(0, String::capacity)
    }

    /// The share of the part's source before the line where block `n`'s
    /// element starts.
    fn place_of(&self, n: usize, _: u32) -> f32 {
        self.page.as_ref().map_or(0.0, |page| page.share_of(n))
    }

    /// The first block holding text whose element starts at or below `y`.
    fn text_at(&self, y: f32) -> Option<(usize, u32)> {
        let page = self.page.as_ref()?;
        let first = page.block_at_share(y);
        if page.share_of(first) < y {
            return None;
        }
        (first..self.len())
            .find(|&n| page.holds_text(n))
            .map(|n| (n, 0))
    }

    /// Its `h1` to `h6`, each at its block.
    fn headings(&self) -> Vec<(u8, usize, Box<str>)> {
        let Some(headings) = self.page.as_ref().and_then(Document::headings)
        else {
            return Vec::new();
        };
        headings
            .list()
            .iter()
            .filter_map(|heading| match heading.at {
                HeadingAt::Text(at) => Some((
                    heading.level,
                    at.block.0 as usize,
                    heading.title.clone(),
                )),
                HeadingAt::Unit(_) => None,
            })
            .collect()
    }

    fn boxes(&self, _: usize, _: u32, _: u32) -> Vec<PageRect> {
        Vec::new()
    }

    fn rendered(&self) -> Option<Arc<dyn Rendered>> {
        self.page.as_ref().and_then(Document::rendered)
    }
}
