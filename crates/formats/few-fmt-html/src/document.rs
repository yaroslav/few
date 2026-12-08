//! A page's preview as a document: the blocks its lowering made, numbered as
//! lines, with a facet mapping them to the page's source.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use few_doc::{
    Anchor, Block, BlockId, Cancel, Direction, Document, Flow, Heading,
    Headings, LineNumber, LinePictures, Match, Query, Refresh, Rendered,
    StyledLine,
};
use few_format::{PROBE_LEN, Probe};
use regex::Regex;

use crate::decode::Charset;
use crate::detect::Parser;
use crate::format::{HtmlFormat, HtmlSettings};
use crate::lower::{Context, Kind, collapsed, lower};
use crate::rendered::HtmlRendered;
use crate::search::{each_from, search};
use crate::tree::{parse_html, parse_xhtml};

/// An HTML page shown as a preview: its headings, paragraphs, lists, quotes
/// and code as few's blocks, made once when it opens.
pub struct HtmlDocument {
    blocks: Box<[Arc<Block>]>,
    kinds: Box<[Kind]>,
    /// Each block's line number: its own, or for a spacer the one before it
    /// (0: none).
    held: Box<[u32]>,
    /// The block of each line.
    numbered: Box<[u32]>,
    /// The display bytes before each block (at least 1 a block), and all of
    /// them last.
    weights: Box<[u64]>,
    rendered: Arc<HtmlRendered>,
    /// Its headings, in order: none for a page without any.
    headings: Option<Arc<dyn Headings>>,
    /// Its own title, when it says something.
    title: Option<String>,
    len: u64,
}

impl std::fmt::Debug for HtmlDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HtmlDocument")
            .field("blocks", &self.blocks.len())
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

/// The most a page's preview holds while it opens: the page, its tree and its
/// blocks. A page whose markup would need more is too large to show as a
/// page.
pub(crate) const MEMORY: u64 = 1 << 30;

/// What a node of a page's tree is planned to hold before the page is parsed:
/// the node, and room for the arena to grow into.
const NODE_PLANNED: u64 = 64;

/// A page too large to show as a page: longer than
/// [`MAX_PAGE_BYTES`](crate::MAX_PAGE_BYTES), or marked up so densely that
/// its preview would hold more than planned. It shows as its text instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLarge;

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("too large to show as a page")
    }
}

impl std::error::Error for TooLarge {}

/// A page another format wrote (markdown's preview): the page, where each of
/// its lines came from in that format's source, the source, and what the info
/// box says of it.
#[derive(Clone, Debug)]
pub struct Written<'a> {
    /// The page: UTF-8 HTML with only `\n` line ends.
    pub html: &'a str,
    /// For each line of `html`, the 1-based source line its first character
    /// came from.
    pub lines: &'a [u32],
    /// The source's bytes as read: its length, and where its lines start.
    pub source: &'a [u8],
    /// What the info box says of it first, in order (`Format`, `Title`,
    /// `Encoding`).
    pub facts: Vec<(&'static str, String)>,
}

/// A book's chapter: XHTML (or HTML) read from the book, the files it names
/// found in the book. Lowered by [`HtmlDocument::lower_chapter`].
pub struct Chapter<'a> {
    /// The chapter's bytes.
    pub bytes: &'a [u8],
    /// What reads them: XML's parser for XHTML.
    pub parser: Parser,
    /// The book's files, by paths relative to the chapter
    /// (`../images/a.png`).
    pub files: &'a dyn BookFiles,
    /// The first number its framed tables take: tables across a book never
    /// share one.
    pub tables_from: u32,
    /// The book's cover, by its path from the chapter: the picture it names
    /// is the cover, a picture of its own (fitted and zoomed as one), never
    /// one among the lines nor kept in its line. Only the page few writes
    /// before a book's first chapter names it.
    pub cover: Option<&'a str>,
    /// Asked between blocks: once it says yes the lowering gives up, as for a
    /// chapter too large (a search cancelled, a reader no longer wanted).
    pub unwanted: &'a dyn Fn() -> bool,
}

impl std::fmt::Debug for Chapter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Chapter")
            .field("bytes", &self.bytes.len())
            .field("parser", &self.parser)
            .field("tables_from", &self.tables_from)
            .field("cover", &self.cover)
            .finish_non_exhaustive()
    }
}

/// Where a book's chapter finds the files it names: its pictures.
pub trait BookFiles: Send + Sync {
    /// The file `href` names from the chapter (as the chapter writes it:
    /// relative to the chapter, percent-encoded, perhaps with a fragment):
    /// what fetches its bytes from the book when they are read, and how many
    /// it says there are, at most `most`; otherwise why not, as a picture's
    /// line says it (`not in the book`, `too large to show`, `the file is
    /// damaged`). Nothing of it is read here.
    ///
    /// # Errors
    ///
    /// When the book holds no such file, it can't be read, or it holds more
    /// than `most` bytes.
    fn file(&self, href: &str, most: u64) -> Result<BookFile, String>;
}

/// A book's file a chapter names: what fetches its bytes from the book each
/// time they are read (see [`few_fmt_image::Fetch`]), and how many there
/// are, as the book says.
#[derive(Clone)]
pub struct BookFile {
    /// What fetches its bytes: a start of them, or all of them.
    pub fetch: few_fmt_image::Fetch,
    /// How many bytes it holds, as the book says.
    pub len: u64,
}

impl std::fmt::Debug for BookFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BookFile({} bytes)", self.len)
    }
}

/// Where the page lowered came from.
enum Source<'a> {
    /// A page of its own, read by its parser.
    Page(Parser),
    /// A page another format wrote, its lines mapped to that format's source.
    Written {
        lines: &'a [u32],
        source: &'a [u8],
        facts: Vec<(&'static str, String)>,
    },
    /// A book's chapter, read by its parser, its pictures from the book.
    Chapter {
        parser: Parser,
        files: &'a dyn BookFiles,
        tables_from: u32,
        cover: Option<&'a str>,
        unwanted: &'a dyn Fn() -> bool,
    },
}

/// What a block of no text, or one asked for past the end, shows.
static EMPTY: LazyLock<Arc<Block>> =
    LazyLock::new(|| Arc::new(Block::Line(StyledLine::default())));

impl HtmlDocument {
    /// Page `bytes`, read from `path` when it is a file, lowered in
    /// `settings`' looks: its encoding found as browsers find it, parsed as
    /// HTML (as XHTML for an `.xhtml` name or an XML declaration with an
    /// XHTML root), its relative links joined to its folder (the working
    /// folder without one).
    ///
    /// # Errors
    ///
    /// [`TooLarge`] for a page whose preview would hold more than a gigabyte,
    /// the page and its tree included: refused before it is parsed when its
    /// tags alone would, else as soon as its blocks pass what is left.
    pub fn lower(
        bytes: &[u8],
        path: Option<&Path>,
        settings: &HtmlSettings,
    ) -> Result<HtmlDocument, TooLarge> {
        let head = &bytes[..bytes.len().min(PROBE_LEN)];
        let parser = HtmlFormat::parser(&Probe { path, head });
        HtmlDocument::lower_as(bytes, path, parser, settings, MEMORY)
    }

    /// A page another format wrote, lowered as [`lower`](HtmlDocument::lower)
    /// lowers a page read from `path` (its links and pictures joined to the
    /// file's folder), each block mapped through `written.lines` to the line
    /// of the source it came from, and the info box saying `written.facts`.
    ///
    /// # Errors
    ///
    /// [`TooLarge`] as for a page, the source counted with it.
    pub fn lower_written(
        written: Written<'_>,
        path: Option<&Path>,
        settings: &HtmlSettings,
    ) -> Result<HtmlDocument, TooLarge> {
        HtmlDocument::lower_written_within(written, path, settings, MEMORY)
    }

    /// `written` lowered as [`lower_written`](HtmlDocument::lower_written)
    /// lowers it, its preview holding `memory` bytes at most: for tests of
    /// pages too large to show.
    #[doc(hidden)]
    pub fn lower_written_within(
        written: Written<'_>,
        path: Option<&Path>,
        settings: &HtmlSettings,
        memory: u64,
    ) -> Result<HtmlDocument, TooLarge> {
        let source = Source::Written {
            lines: written.lines,
            source: written.source,
            facts: written.facts,
        };
        HtmlDocument::lower_from(
            written.html.as_bytes(),
            path,
            source,
            settings,
            memory,
        )
    }

    /// A book's chapter, lowered as [`lower`](HtmlDocument::lower) lowers a
    /// page, in `settings`' looks, its blocks, pictures and tables holding
    /// `memory` bytes at most beside the chapter and its tree. What differs
    /// in a book:
    ///
    /// - **Pictures** come from the book through `chapter.files`, read now
    ///   and held with the chapter, each within what is left of `memory` and
    ///   256 MiB; one that can't be read is its `[image: ALT — REASON]` line.
    ///   `data:` URIs read as in a page; a picture at a web address is its
    ///   line. The picture `chapter.cover` names is the cover: a picture of
    ///   its own, never kept in its line.
    /// - **Links** to the web and to mail stay links; a link into the book
    ///   (relative, `#id`) and a file's are text in their looks: nothing in a
    ///   book is followed. `<base>` is passed over.
    /// - **Tables** are numbered from `chapter.tables_from`; past 65,536
    ///   framed tables the rest flow as paragraphs.
    /// - **Notes:** an `aside` footnote or endnote (`epub:type` `footnote`,
    ///   `endnote` or `rearnote`, or `role` `doc-footnote` or `doc-endnote`)
    ///   is taken out of the flow, with a container of nothing but notes and
    ///   rules (`epub:type` `footnotes`, `endnotes`, `rearnotes`); after the
    ///   chapter's last block come a dim rule and each note in order, marked
    ///   as the first link to it marks it (a noteref's first), in brackets
    ///   (`[1]`), a note nobody links to by its place among the notes; the
    ///   mark in the text shows in brackets too (`The end.[1]`).
    ///
    /// # Errors
    ///
    /// [`TooLarge`] when the chapter's preview would hold more than `memory`,
    /// as for a page, and once `chapter.unwanted` says yes (asking it again
    /// tells which).
    pub fn lower_chapter(
        chapter: Chapter<'_>,
        settings: &HtmlSettings,
        memory: u64,
    ) -> Result<HtmlDocument, TooLarge> {
        let source = Source::Chapter {
            parser: chapter.parser,
            files: chapter.files,
            tables_from: chapter.tables_from,
            cover: chapter.cover,
            unwanted: chapter.unwanted,
        };
        HtmlDocument::lower_from(
            chapter.bytes,
            None,
            source,
            settings,
            memory,
        )
    }

    /// Page `bytes` lowered as [`lower`](HtmlDocument::lower) lowers it, read
    /// by `parser` whatever its name says, its preview holding `memory` bytes
    /// at most.
    pub(crate) fn lower_as(
        bytes: &[u8],
        path: Option<&Path>,
        parser: Parser,
        settings: &HtmlSettings,
        memory: u64,
    ) -> Result<HtmlDocument, TooLarge> {
        HtmlDocument::lower_from(
            bytes,
            path,
            Source::Page(parser),
            settings,
            memory,
        )
    }

    /// Page `bytes` from `source` lowered, its preview holding `memory` bytes
    /// at most.
    fn lower_from(
        bytes: &[u8],
        path: Option<&Path>,
        source: Source<'_>,
        settings: &HtmlSettings,
        memory: u64,
    ) -> Result<HtmlDocument, TooLarge> {
        // A page another format wrote is UTF-8, whatever its markup says.
        let encoding = match source {
            Source::Page(_) | Source::Chapter { .. } => {
                Charset::find(bytes).0
            }
            Source::Written { .. } => UTF_8,
        };
        // What the source and its line table hold beside the page.
        let beside = match &source {
            Source::Page(_) | Source::Chapter { .. } => 0,
            Source::Written { lines, source, .. } => {
                (source.len() + size_of_val(*lines)) as u64
            }
        };
        // Planned before it is parsed: a node for each tag and each run of
        // text between them, and its text decoded (three bytes for one of
        // another encoding at most).
        let page = bytes.len() as u64 + beside;
        let tags = memchr::memchr_iter(b'<', bytes).count() as u64;
        let text = if encoding == UTF_8 { page } else { 3 * page };
        let reserve = memory / 16;
        let planned = page + (2 * tags + 1) * NODE_PLANNED + text + reserve;
        if planned > memory {
            return Err(TooLarge);
        }
        let tree = match source {
            Source::Page(Parser::Xhtml)
            | Source::Chapter {
                parser: Parser::Xhtml,
                ..
            } => parse_xhtml(bytes, encoding),
            _ => parse_html(bytes, encoding),
        };
        // What its blocks may hold: what is left beside the page and its
        // tree.
        let room =
            memory.saturating_sub(page + tree.heap_bytes() as u64 + reserve);
        // A book's chapter: its files, the first number of its tables, its
        // cover, and whether it is still wanted.
        let (files, tables_from, cover, unwanted) = match &source {
            Source::Chapter {
                files,
                tables_from,
                cover,
                unwanted,
                ..
            } => (Some(*files), *tables_from, *cover, Some(*unwanted)),
            Source::Page(_) | Source::Written { .. } => (None, 0, None, None),
        };
        let page: Option<PathBuf> =
            path.and_then(|p| std::path::absolute(p).ok());
        let folder = match &page {
            Some(page) => page.parent().map(Path::to_path_buf),
            // A chapter's relative links lead into its book.
            None if files.is_some() => None,
            None => std::env::current_dir().ok(),
        };
        let looks = (settings.looks)();
        let lowered = lower(
            &tree,
            &Context {
                page: page.as_deref(),
                folder: folder.as_deref(),
                looks: &looks,
                theme: &settings.theme,
                room: usize::try_from(room).unwrap_or(usize::MAX),
                files,
                tables_from,
                notes: files.is_some(),
                cover,
                unwanted,
            },
        );
        drop(tree);
        if lowered.over {
            return Err(TooLarge);
        }
        let mut lowered = lowered;
        crate::picture::open_all(&mut lowered.pictures);
        // A page's title is its `<title>`; a page another format wrote says
        // its own.
        let title = match &source {
            Source::Page(_) | Source::Chapter { .. } => lowered.title.clone(),
            Source::Written { facts, .. } => facts
                .iter()
                .find(|(fact, _)| *fact == "Title")
                .map(|(_, title)| collapsed(title))
                .filter(|title| !title.is_empty()),
        };
        let headings = (!lowered.headings.is_empty()).then(|| {
            let list: Arc<[Heading]> =
                std::mem::take(&mut lowered.headings).into();
            Arc::new(list) as Arc<dyn Headings>
        });
        let (facts, lines, bytes) = match source {
            Source::Page(parser) | Source::Chapter { parser, .. } => {
                let mut facts = vec![(
                    "Format",
                    match parser {
                        Parser::Html => "HTML",
                        Parser::Xhtml => "XHTML",
                    }
                    .to_owned(),
                )];
                if let Some(title) = &lowered.title {
                    facts.push(("Title", title.clone()));
                }
                if encoding != UTF_8 {
                    facts.push(("Encoding", encoding.name().to_owned()));
                }
                (facts, lowered.lines, bytes)
            }
            Source::Written {
                lines,
                source,
                facts,
            } => (facts, through(&lowered.lines, lines), source),
        };
        let mut held = Vec::with_capacity(lowered.blocks.len());
        let mut numbered = Vec::new();
        let mut weights = Vec::with_capacity(lowered.blocks.len() + 1);
        let mut weight = 0u64;
        let mut picture_ids = Vec::with_capacity(lowered.pictures.len());
        for (i, (block, kind)) in
            lowered.blocks.iter().zip(&lowered.kinds).enumerate()
        {
            if kind.numbered() {
                numbered.push(i as u32);
            }
            if let Kind::Picture(_) = kind {
                picture_ids.push(i as u64);
            }
            held.push(numbered.len() as u32);
            weights.push(weight);
            let text = match &**block {
                Block::TableRow(row) => row.text().len(),
                block => block.as_line().map_or(0, |line| line.text().len()),
            };
            weight += text.max(1) as u64;
        }
        weights.push(weight);
        let rendered = HtmlRendered {
            bytes: line_bytes(bytes, encoding, &lines),
            unit: if is_utf16(encoding) { 2 } else { 1 },
            lines: lines.into_boxed_slice(),
            facts,
            start: lowered.start.map(|i| BlockId(i as u64)),
            pictures: LinePictures::new(lowered.pictures, picture_ids, looks),
            tables: lowered.tables.into_boxed_slice(),
        };
        Ok(HtmlDocument {
            blocks: lowered.blocks.into_boxed_slice(),
            kinds: lowered.kinds.into_boxed_slice(),
            held: held.into_boxed_slice(),
            numbered: numbered.into_boxed_slice(),
            weights: weights.into_boxed_slice(),
            rendered: Arc::new(rendered),
            headings,
            title,
            len: bytes.len() as u64,
        })
    }

    fn index(&self, id: BlockId) -> Option<usize> {
        usize::try_from(id.0)
            .ok()
            .filter(|&i| i < self.blocks.len())
    }

    /// Its blocks as lowered, block `n` at `n`, a picture's as its line (what
    /// it shows as now is [`Document::block`]'s): what a book's unit holds.
    #[doc(hidden)]
    #[must_use]
    pub fn blocks(&self) -> &[Arc<Block>] {
        &self.blocks
    }

    /// Whether block `n` holds text, which a search looks through and a place
    /// in a book lands on: a line or a table's row showing something; not an
    /// empty line, a rule, a table's border or a picture.
    #[doc(hidden)]
    #[must_use]
    pub fn holds_text(&self, n: usize) -> bool {
        let (Some(kind), Some(block)) =
            (self.kinds.get(n), self.blocks.get(n))
        else {
            return false;
        };
        matches!(kind, Kind::Numbered | Kind::Continued)
            && match &**block {
                Block::TableRow(row) => !row.text().is_empty(),
                block => block
                    .as_line()
                    .is_some_and(|line| !line.text().is_empty()),
            }
    }

    /// Calls `each` with the start and end of every match of `re` in block
    /// `n` from byte `at` on, as `find_iter` would go on from there; a
    /// table's row is looked through cell by cell (no match crosses a cell),
    /// a picture as it shows now (its line, where it is one). An empty line,
    /// a rule's line and a table's border hold none.
    #[doc(hidden)]
    pub fn matches_from(
        &self,
        n: usize,
        re: &Regex,
        at: usize,
        each: &mut dyn FnMut(u32, u32),
    ) {
        let Some(&kind) = self.kinds.get(n) else {
            return;
        };
        let block = match kind {
            Kind::Numbered | Kind::Continued => Arc::clone(&self.blocks[n]),
            Kind::Picture(slot) => {
                self.rendered.picture(slot, &self.blocks[n])
            }
            Kind::Spacer | Kind::Border => return,
        };
        if let Block::TableRow(row) = &*block {
            each_cell_match(re, row.text(), row.ends(), |start, end| {
                if start as usize >= at {
                    each(start, end);
                }
            });
        } else if let Some(line) = block.as_line() {
            let text = line.text();
            each_from(re, text, at.min(text.len()), |m| {
                each(m.start() as u32, m.end() as u32);
                false
            });
        }
    }

    /// Where block `n` is in the source, from 0 at its start to 1 at its end:
    /// the share of its bytes before the line its element starts on (the last
    /// block's past the end).
    #[doc(hidden)]
    #[must_use]
    pub fn share_of(&self, n: usize) -> f32 {
        let byte = self
            .rendered
            .bytes
            .get(n)
            .or(self.rendered.bytes.last())
            .copied()
            .unwrap_or(0);
        self.share(byte)
    }

    /// The first block at or below `y` in the source (a share, as
    /// [`share_of`](HtmlDocument::share_of) gives it), the last block past
    /// them all: so `block_at_share(share_of(n))` is `n`, or a block before
    /// it on the same source line.
    #[doc(hidden)]
    #[must_use]
    pub fn block_at_share(&self, y: f32) -> usize {
        let first =
            self.rendered.bytes.partition_point(|&b| self.share(b) < y);
        first.min(self.blocks.len().saturating_sub(1))
    }

    /// Source byte `byte`'s share of the source.
    fn share(&self, byte: u32) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        (f64::from(byte) / self.len as f64).min(1.0) as f32
    }

    /// About how many bytes it holds on the heap: its blocks and their lists,
    /// its source map, its tables' grids, its headings and its pictures, a
    /// book's pictures' bytes included.
    #[doc(hidden)]
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        let blocks: usize = (self.blocks.iter())
            .map(|block| {
                let own = size_of::<Block>()
                    + match &**block {
                        Block::Line(line) => line.heap_bytes(),
                        Block::Formed(formed) => formed.heap_bytes(),
                        Block::TableRow(row) => row.heap_bytes(),
                        _ => 0,
                    };
                // A block shared (the empty lines between blocks) counted
                // once in all.
                size_of::<Arc<Block>>()
                    + own.div_ceil(Arc::strong_count(block))
            })
            .sum();
        let lists = size_of_val(&*self.kinds)
            + size_of_val(&*self.held)
            + size_of_val(&*self.numbered)
            + size_of_val(&*self.weights);
        let headings = self.headings.as_ref().map_or(0, |headings| {
            (headings.list().iter())
                .map(|h| size_of::<Heading>() + h.title.len())
                .sum()
        });
        blocks
            + lists
            + headings
            + self.title.as_ref().map_or(0, String::capacity)
            + self.rendered.heap_bytes()
    }
}

/// Calls `each` with the start and end of every match of `re` in each cell of
/// a table's row (`text`, its cells ending at `ends`), each cell looked
/// through alone.
fn each_cell_match(
    re: &Regex,
    text: &str,
    ends: &[u32],
    mut each: impl FnMut(u32, u32),
) {
    let mut start = 0;
    for &end in ends {
        let Some(cell) = text.get(start..end as usize) else {
            return;
        };
        for m in re.find_iter(cell) {
            each((start + m.start()) as u32, (start + m.end()) as u32);
        }
        start = end as usize;
    }
}

/// Each of `lines` (1-based lines of a page another format wrote) as the line
/// of that format's source its first character came from, by `table` (a line
/// past it takes its last entry), never going back.
fn through(lines: &[u32], table: &[u32]) -> Vec<u32> {
    let mut last = 1;
    lines
        .iter()
        .map(|&line| {
            let at =
                usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX);
            let mapped = table.get(at).or(table.last()).copied().unwrap_or(1);
            last = mapped.max(last);
            last
        })
        .collect()
}

/// Whether text in `encoding` takes two bytes a code unit (and a line feed
/// two).
fn is_utf16(encoding: &Encoding) -> bool {
    encoding == UTF_16LE || encoding == UTF_16BE
}

/// The byte each of `lines` (1-based, never going back) starts at in `bytes`,
/// written in `encoding`: past a line feed's byte, or past its two-byte code
/// unit in UTF-16 (a byte order mark first), whose other units may hold the
/// byte a line feed is.
fn line_bytes(
    bytes: &[u8],
    encoding: &Encoding,
    lines: &[u32],
) -> Box<[u32]> {
    let line_feed: [u8; 2] = if encoding == UTF_16LE {
        [b'\n', 0]
    } else {
        [0, b'\n']
    };
    let utf16 = is_utf16(encoding);
    let skip = if utf16
        && (bytes.starts_with(&[0xFF, 0xFE])
            || bytes.starts_with(&[0xFE, 0xFF]))
    {
        2
    } else {
        0
    };
    let units = (bytes[skip..].as_chunks::<2>().0.iter().enumerate())
        .filter(move |&(_, unit)| utf16 && *unit == line_feed)
        .map(move |(i, _)| (skip + 2 * i + 2) as u32);
    let single = (memchr::memchr_iter(b'\n', bytes))
        .filter(move |_| !utf16)
        .map(|at| at as u32 + 1);
    let mut starts = units.chain(single);
    let (mut line, mut start) = (1u32, 0u32);
    lines
        .iter()
        .map(|&wanted| {
            while line < wanted {
                match starts.next() {
                    Some(next) => {
                        line += 1;
                        start = next;
                    }
                    None => break,
                }
            }
            start
        })
        .collect()
}

impl Document for HtmlDocument {
    fn first(&self) -> Option<BlockId> {
        (!self.blocks.is_empty()).then_some(BlockId(0))
    }

    fn last(&self) -> Option<BlockId> {
        self.blocks.len().checked_sub(1).map(|i| BlockId(i as u64))
    }

    fn next(&self, id: BlockId) -> Option<BlockId> {
        let next = id.0.checked_add(1)?;
        (next < self.blocks.len() as u64).then_some(BlockId(next))
    }

    fn prev(&self, id: BlockId) -> Option<BlockId> {
        let prev = id.0.checked_sub(1)?;
        (prev < self.blocks.len() as u64).then_some(BlockId(prev))
    }

    /// The stored block; a picture as it shows now (its line, or the picture,
    /// read the first time it is asked for).
    fn block(&self, id: BlockId) -> Arc<Block> {
        match self.index(id) {
            Some(i) => match self.kinds[i] {
                Kind::Picture(slot) => {
                    self.rendered.picture(slot, &self.blocks[i])
                }
                _ => Arc::clone(&self.blocks[i]),
            },
            None => Arc::clone(&EMPTY),
        }
    }

    fn seek_fraction(&self, f: f64) -> Option<BlockId> {
        let last = self.blocks.len().checked_sub(1)?;
        let total = self.weights[self.blocks.len()];
        let target = (f.clamp(0.0, 1.0) * total as f64) as u64;
        // The block whose bytes hold the target: the last starting at or
        // before it.
        let i = self.weights[..self.blocks.len()]
            .partition_point(|&w| w <= target);
        Some(BlockId(i.saturating_sub(1).min(last) as u64))
    }

    fn fraction(&self, id: BlockId) -> f64 {
        let Some(i) = self.index(id) else {
            return 1.0;
        };
        let total = self.weights[self.blocks.len()].max(1);
        self.weights[i + 1] as f64 / total as f64
    }

    fn line_number(&self, id: BlockId) -> LineNumber {
        match self.index(id) {
            Some(i) if self.kinds[i].numbered() => {
                LineNumber::Known(u64::from(self.held[i]))
            }
            _ => LineNumber::NotApplicable,
        }
    }

    fn line_holding(&self, id: BlockId) -> LineNumber {
        match self.index(id) {
            Some(i) => LineNumber::Known(u64::from(self.held[i].max(1))),
            None => LineNumber::NotApplicable,
        }
    }

    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let i = usize::try_from(line.checked_sub(1)?).ok()?;
        self.numbered.get(i).map(|&b| BlockId(u64::from(b)))
    }

    fn total_lines(&self) -> Option<u64> {
        Some(self.numbered.len() as u64)
    }

    fn len_bytes(&self) -> u64 {
        self.len
    }

    fn is_complete(&self) -> bool {
        true
    }

    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }

    fn take_error(&self) -> Option<String> {
        None
    }

    fn block_holding(&self, id: BlockId) -> Option<BlockId> {
        let last = self.blocks.len().checked_sub(1)? as u64;
        Some(BlockId(id.0.min(last)))
    }

    fn search(
        &self,
        q: &Query,
        from: Anchor,
        dir: Direction,
        cancel: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        let picture =
            |slot, line: &Arc<Block>| self.rendered.picture(slot, line);
        search(
            &self.blocks,
            &self.kinds,
            picture,
            q,
            (from, dir),
            cancel,
            on_hit,
        );
    }

    fn wraps_at_words(&self) -> bool {
        true
    }

    fn rendered(&self) -> Option<Arc<dyn Rendered>> {
        Some(Arc::clone(&self.rendered) as Arc<dyn Rendered>)
    }

    /// Its `h1` to `h6`, each at its first block.
    fn headings(&self) -> Option<Arc<dyn Headings>> {
        self.headings.clone()
    }

    /// Its `<title>`, white space collapsed (a page another format wrote: the
    /// title it says); none when that says nothing.
    fn title(&self) -> Option<String> {
        self.title.clone()
    }
}
