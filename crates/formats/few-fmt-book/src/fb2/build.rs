//! A part of an FB2 built into blocks: its elements mapped straight onto the
//! shared document look ([`few_doc::look`]), no HTML between. Its tree is
//! walked with a stack of its own, never by recursion: sections nest as deep
//! as a book likes.
//!
//! Each part is a run of sections numbered in order (its start the first of
//! them, each section starting in it the next, to [`MAX_SECTION_DEPTH`], as
//! many as the book's outline recorded in it): a place in it is a share of
//! them, `(s + i / n) / S` for block `i` of the `n` of section `s` of `S`, so
//! a place of the book's outline lands on the heading it names however the
//! part is laid out.

use std::collections::HashMap;
use std::sync::Arc;

use few_doc::book::titled;
use few_doc::look::{DocLooks, Marker, Nesting, Part, blank_between, render};
use few_doc::table::{
    CellAlign, FramedRow, GridBuilder, NewCell, TableColumns, TableRow,
};
use few_doc::{Block, Cuts, Lead, LinePictures, StyledLine};
use few_fmt_html::{NodeId, NodeKind, Tree};
use few_fmt_text::{MARKER_STYLE, walk_bytes};
use ratatui_core::style::{Modifier, Style};
use regex::Regex;

use super::Held;
use super::binaries::Binaries;
use super::outline::{MAX_SECTION_DEPTH, separator};
use super::rendered::{Fb2Rendered, Opened, PictureSlot, line_of};

/// The most quotes (epigraphs, cites, annotations) a block sits in: deeper
/// ones add nothing.
pub(crate) const MAX_NESTING: u32 = 32;

/// The most text a block holds: a longer line is cut into blocks of it at
/// most, between words where it can.
const MOST_TEXT: usize = 64 << 10;

/// The framed tables a part numbers: past them a table flows as text.
const PART_TABLES: usize = 1 << 16;

/// The slots (rows times columns) all of a part's framed tables may take
/// together.
const PART_SLOTS: usize = 1 << 24;

/// The most bytes of a note's mark read.
const MOST_MARK: usize = 64;

/// XLink's namespace, which an FB2's links and pictures name their targets
/// in.
pub(crate) const XLINK: &str = "http://www.w3.org/1999/xlink";

/// What a part of a book is, which says how it is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PartKind {
    /// What leads the main body: its picture, its title, its epigraphs.
    Leading,
    /// One of the main body's sections.
    Section,
    /// A body of notes (any body after the first): each of its sections an
    /// item.
    Notes,
}

/// What a block of a part is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A line of text: searched, placed.
    Text,
    /// What only spaces the text (an empty line, a heading's rule): never
    /// searched.
    Spacer,
    /// A table's top or bottom border.
    Border,
    /// A table's row of cells, searched cell by cell.
    Row,
    /// A picture, the slot holding it.
    Picture(u32),
}

/// A part of an FB2 as read: its blocks, what each is, its sections' places,
/// its headings, its pictures and tables.
#[derive(Default)]
pub struct Fb2Part {
    pub(crate) blocks: Vec<Arc<Block>>,
    pub(crate) kinds: Vec<Kind>,
    /// Where each of its sections starts among its blocks: the first block
    /// placed in it.
    pub(crate) starts: Vec<u32>,
    pub(crate) headings: Vec<(u8, usize, Box<str>)>,
    pub(crate) rendered: Option<Arc<Fb2Rendered>>,
    pub(crate) failed: Option<String>,
    pub(crate) bytes: usize,
}

/// The inline looks text is in, layered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Look(u8);

impl Look {
    const BOLD: Look = Look(1);
    const ITALIC: Look = Look(1 << 1);
    const STRIKE: Look = Look(1 << 2);
    const CODE: Look = Look(1 << 3);
    const DIM: Look = Look(1 << 4);

    fn with(self, other: Look) -> Look {
        Look(self.0 | other.0)
    }

    fn has(self, other: Look) -> bool {
        self.0 & other.0 != 0
    }

    /// The terminal style of text in these looks.
    fn style(self, looks: &DocLooks) -> Style {
        let mut style = if self.has(Look::CODE) {
            looks.code
        } else {
            Style::new()
        };
        if self.has(Look::DIM) {
            style = style.patch(looks.dim);
        }
        for (look, modifier) in [
            (Look::BOLD, Modifier::BOLD),
            (Look::ITALIC, Modifier::ITALIC),
            (Look::STRIKE, Modifier::CROSSED_OUT),
        ] {
            if self.has(look) {
                style = style.add_modifier(modifier);
            }
        }
        style
    }
}

/// A line as it is built: white space collapsed (ASCII's alone, as XML's text
/// collapses), each control character shown as its marker.
#[derive(Default)]
pub(crate) struct Line<'a> {
    line: StyledLine,
    /// A collapsed space waiting for a word after it: the style it stood in,
    /// and the link.
    space: Option<(Style, Option<(&'a str, Style)>)>,
}

impl<'a> Line<'a> {
    /// Appends `text` in `style` (in `link`'s look, linked to its target,
    /// when it names one), its white space collapsed: none at the line's
    /// start. A space between two words of one link is the link's.
    fn push(
        &mut self,
        text: &str,
        style: Style,
        link: Option<(&'a str, Style)>,
    ) {
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            if is_space(bytes[at]) {
                if !self.line.text().is_empty() {
                    self.space = Some((style, link));
                }
                at += 1;
                continue;
            }
            let end = bytes[at..]
                .iter()
                .position(|&b| is_space(b))
                .map_or(bytes.len(), |n| at + n);
            if let Some((space, stood_in)) = self.space.take() {
                match (stood_in, link) {
                    (Some((target, look)), Some((next, _)))
                        if target == next =>
                    {
                        self.line.push_linked(" ", space.patch(look), target);
                    }
                    _ => self.line.push(" ", space),
                }
            }
            push_marked(&mut self.line, &text[at..end], style, link);
            at = end;
        }
    }

    /// The line built, its trailing space left out.
    pub(crate) fn take(self) -> StyledLine {
        self.line
    }
}

/// White space as XML's text collapses it.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r')
}

/// Appends `text` to `line` in `style`, linked to a target in its link's look
/// when `link` names one, each control character other than a tab as its
/// marker.
fn push_marked(
    line: &mut StyledLine,
    text: &str,
    style: Style,
    link: Option<(&str, Style)>,
) {
    walk_bytes(text.as_bytes(), |piece, is_marker, _| match link {
        Some((target, look)) => {
            let style = if is_marker {
                MARKER_STYLE
            } else {
                style.patch(look)
            };
            line.push_linked(piece, style, target);
        }
        None => {
            line.push(piece, if is_marker { MARKER_STYLE } else { style })
        }
    });
}

/// `text` as a line in `style`, each control character other than a tab as
/// its marker.
pub(crate) fn marked(text: &str, style: Style) -> StyledLine {
    let mut line = StyledLine::default();
    push_marked(&mut line, text, style, None);
    line
}

/// A picture's line: `[image: alt]`, or `[image: alt — reason]`.
pub(crate) fn shown_alt(alt: &str, reason: Option<&str>) -> String {
    match (alt.is_empty(), reason) {
        (false, Some(reason)) => format!("[image: {alt} — {reason}]"),
        (true, Some(reason)) => format!("[image — {reason}]"),
        (false, None) => format!("[image: {alt}]"),
        (true, None) => "[image]".to_owned(),
    }
}

/// Appends `from`'s text to `line`, each piece in its style and link.
fn append(line: &mut StyledLine, from: &StyledLine) {
    for span in from.spans() {
        let text =
            &from.text()[span.range.start as usize..span.range.end as usize];
        match span.extras.link.and_then(|link| from.link_target(link)) {
            Some(target) => line.push_linked(text, span.style, target),
            None => line.push(text, span.style),
        }
    }
}

/// A level of what holds blocks: its nesting, the level it is in, and how
/// deep it is.
struct Nest {
    nesting: Nesting,
    parent: u32,
    depth: u32,
}

/// A note's item, waiting for its first paragraph.
struct PendingItem {
    marker: Marker,
    /// The level the item stands in, and the one its text is held in.
    outer: u32,
    inner: u32,
}

/// The blocks of a part as they are made, with what the look puts between
/// them.
pub(crate) struct Blocks<'a> {
    looks: &'a DocLooks,
    out: Fb2Part,
    pictures: Vec<PictureSlot>,
    picture_ids: Vec<u64>,
    tables: Vec<Arc<TableColumns>>,
    nests: Vec<Nest>,
    /// The empty line held at each level, made once.
    blanks: Vec<Option<Arc<Block>>>,
    /// The last block's part and level.
    last: Option<(Part, u32)>,
    /// An empty line goes before the next block whatever its part (a stanza's
    /// start).
    force_blank: bool,
    item: Option<PendingItem>,
    /// Sections started that no block has been placed in yet.
    pending: u32,
}

impl<'a> Blocks<'a> {
    /// No blocks yet, in `looks`; the part's start the first section, waiting
    /// for a block.
    pub(crate) fn new(looks: &'a DocLooks) -> Blocks<'a> {
        Blocks {
            looks,
            out: Fb2Part::default(),
            pictures: Vec::new(),
            picture_ids: Vec::new(),
            tables: Vec::new(),
            nests: vec![Nest {
                nesting: Nesting::default(),
                parent: 0,
                depth: 0,
            }],
            blanks: vec![None],
            last: None,
            force_blank: false,
            item: None,
            pending: 1,
        }
    }

    /// The level inside a quote within `nest`.
    fn quote(&mut self, nest: u32) -> u32 {
        let nesting = self.nests[nest as usize].nesting.quote();
        self.nest_in(nest, nesting)
    }

    /// The level holding the text of an item marked `marker` within `nest`.
    fn item_in(&mut self, nest: u32, marker: &Marker) -> u32 {
        let nesting = self.nests[nest as usize].nesting.item(marker);
        self.nest_in(nest, nesting)
    }

    fn nest_in(&mut self, parent: u32, nesting: Nesting) -> u32 {
        let depth = self.nests[parent as usize].depth + 1;
        self.nests.push(Nest {
            nesting,
            parent,
            depth,
        });
        self.blanks.push(None);
        (self.nests.len() - 1) as u32
    }

    /// The level both `a` and `b` are in.
    fn common(&self, mut a: u32, mut b: u32) -> u32 {
        let depth = |n: u32| self.nests[n as usize].depth;
        let parent = |n: u32| self.nests[n as usize].parent;
        while depth(a) > depth(b) {
            a = parent(a);
        }
        while depth(b) > depth(a) {
            b = parent(b);
        }
        while a != b {
            a = parent(a);
            b = parent(b);
        }
        a
    }

    /// The empty line at level `nest`.
    fn blank(&mut self, nest: u32) -> Arc<Block> {
        if let Some(blank) = &self.blanks[nest as usize] {
            return Arc::clone(blank);
        }
        let nesting = &self.nests[nest as usize].nesting;
        let blank =
            render(&Part::Blank, StyledLine::default(), nesting, self.looks)
                .into_iter()
                .next()
                .unwrap_or_else(|| Block::Line(StyledLine::default()));
        let blank = Arc::new(blank);
        self.blanks[nest as usize] = Some(Arc::clone(&blank));
        blank
    }

    /// What goes before each row of a block at level `nest`: its quotes'
    /// bars, its items' indents.
    fn lead_at(&mut self, nest: u32) -> Lead {
        self.blank(nest)
            .formed()
            .map(|formed| formed.lead().clone())
            .unwrap_or_default()
    }

    /// A section starts: the next block placed starts it.
    fn section(&mut self) {
        self.pending += 1;
    }

    fn push(&mut self, block: Arc<Block>, kind: Kind) -> usize {
        self.out.blocks.push(block);
        self.out.kinds.push(kind);
        self.out.blocks.len() - 1
    }

    /// Before a block of `part` at level `nest`: an empty line where the look
    /// puts one (at the level both blocks are in), then the sections waiting
    /// for a block start here.
    fn before(&mut self, part: &Part, nest: u32) {
        let force = std::mem::take(&mut self.force_blank);
        if let Some((last, last_nest)) = &self.last
            && *part != Part::Blank
            && *last != Part::Blank
            && (force || blank_between(last, part))
        {
            let low = self.common(*last_nest, nest);
            let blank = self.blank(low);
            self.push(blank, Kind::Spacer);
        }
        for _ in 0..std::mem::take(&mut self.pending) {
            self.out.starts.push(self.out.blocks.len() as u32);
        }
    }

    /// Places a note's marker alone when it waits for a paragraph and
    /// something else comes.
    fn settle_item(&mut self) {
        if let Some(item) = self.item.take() {
            let first = Part::Item {
                depth: 0,
                marker: item.marker,
            };
            self.put(first, StyledLine::default(), item.outer, Kind::Text);
        }
    }

    /// Makes `part` of `line` a block at level `nest`: a note waiting for its
    /// first paragraph takes it, marked.
    pub(crate) fn emit(&mut self, part: Part, line: StyledLine, nest: u32) {
        if let Some(item) = self.item.take() {
            let first = Part::Item {
                depth: 0,
                marker: item.marker,
            };
            if part == Part::Paragraph && nest == item.inner {
                self.put(first, line, item.outer, Kind::Text);
                return;
            }
            self.put(first, StyledLine::default(), item.outer, Kind::Text);
        }
        self.put(part, line, nest, Kind::Text);
    }

    /// The blocks `part` of `line` shows as at level `nest`, after an empty
    /// line where one goes; a line longer than a block holds goes on in
    /// blocks under it.
    fn put(&mut self, part: Part, line: StyledLine, nest: u32, kind: Kind) {
        self.before(&part, nest);
        let nesting = self.nests[nest as usize].nesting.clone();
        let mut pieces = cut(line).into_iter();
        let mut first = pieces.next().unwrap_or_default();
        first.shrink_to_fit();
        let heading = match &part {
            Part::Heading { level } => {
                Some(((*level).clamp(1, 6), titled(first.text())))
            }
            _ => None,
        };
        let mut blocks =
            render(&part, first, &nesting, self.looks).into_iter();
        if let Some(block) = blocks.next() {
            let at = self.push(Arc::new(block), kind);
            if let Some((level, title)) = heading {
                self.out.headings.push((level, at, title));
            }
        }
        for rule in blocks {
            self.push(Arc::new(rule), Kind::Spacer);
        }
        let rest = match &part {
            Part::Item { marker, .. } => nesting.item(marker),
            _ => nesting,
        };
        for mut piece in pieces {
            piece.shrink_to_fit();
            if let Some(block) =
                render(&Part::Paragraph, piece, &rest, self.looks)
                    .into_iter()
                    .next()
            {
                self.push(Arc::new(block), Kind::Text);
            }
        }
        self.last = Some((part, nest));
    }

    /// An empty line where the book puts one.
    fn empty_line(&mut self, nest: u32) {
        if self.item.is_none() {
            self.put(Part::Blank, StyledLine::default(), nest, Kind::Spacer);
        }
    }

    /// A picture at level `nest`, `alt` its words: `opened` its source, or
    /// why it can't be shown. The book's cover when `cover`.
    pub(crate) fn picture(
        &mut self,
        alt: &str,
        opened: Opened,
        nest: u32,
        cover: bool,
    ) {
        self.settle_item();
        self.before(&Part::Paragraph, nest);
        let nesting = self.nests[nest as usize].nesting.clone();
        let lead = Arc::new(self.lead_at(nest));
        let line = Arc::new(line_of(alt, None, &nesting, self.looks));
        let slot = self.pictures.len() as u32;
        let at = self.push(line, Kind::Picture(slot));
        self.pictures.push(PictureSlot {
            alt: alt.into(),
            nesting,
            indent: lead.cols(),
            lead,
            cover,
            opened,
        });
        self.picture_ids.push(at as u64);
        self.last = Some((Part::Paragraph, nest));
    }

    /// The part made: every section waiting for a block starting where the
    /// blocks end.
    pub(crate) fn finish(mut self) -> Fb2Part {
        self.settle_item();
        for _ in 0..std::mem::take(&mut self.pending) {
            self.out.starts.push(self.out.blocks.len() as u32);
        }
        let mut out = self.out;
        if !self.pictures.is_empty() || !self.tables.is_empty() {
            out.rendered = Some(Arc::new(Fb2Rendered {
                pictures: LinePictures::new(
                    self.pictures,
                    self.picture_ids,
                    *self.looks,
                ),
                tables: self.tables.into_boxed_slice(),
            }));
        }
        out.blocks.shrink_to_fit();
        out.kinds.shrink_to_fit();
        out.starts.shrink_to_fit();
        out.bytes = out.heap_bytes();
        out
    }
}

/// A frame of the walk: what to do next.
enum Task {
    /// The node, and its siblings after it.
    From(Option<NodeId>, Ctx),
    /// A note's end: its marker placed if nothing took it.
    EndNote,
}

/// Where a node stands.
#[derive(Clone, Copy)]
struct Ctx {
    nest: u32,
    /// How deep in sections: 1 in a body's own section.
    depth: u32,
    /// How many quotes hold it.
    quotes: u32,
    /// The title that is its section's heading, and the heading's level.
    heading: Option<(NodeId, u8)>,
    /// A note's title, which its marker shows rather than a heading.
    skip: Option<NodeId>,
}

/// A part's tree walked into its blocks.
pub(crate) struct Walk<'a> {
    tree: &'a Tree,
    /// The book's text (in what holds it, from where it starts) and its
    /// binaries, for its pictures.
    held: &'a Arc<Held>,
    start: usize,
    binaries: &'a Binaries,
    /// What each picture the part names was told to be: once, however often
    /// it is named.
    pictures: HashMap<Box<str>, Opened>,
    kind: PartKind,
    /// How deep in sections the part starts (1 for a piece of a section).
    within: u32,
    /// How many more of its sections it numbers: those the outline recorded.
    sections: u32,
    /// The first number its framed tables take.
    tables_from: u32,
    /// How many notes come before the part's (its notes number on from
    /// there).
    note_from: u32,
    notes: u32,
    /// The part's own section is yet to come (a section part's start is that
    /// section).
    own_section: bool,
    slots_left: usize,
    blocks: Blocks<'a>,
}

impl<'a> Walk<'a> {
    /// The walk of part `kind` of `tree` (its root's body), in `looks`, its
    /// pictures from the book's text in `held` (from `start`); it starts
    /// `within` sections deep, and numbers `sections` of them.
    pub(crate) fn new(
        tree: &'a Tree,
        looks: &'a DocLooks,
        (held, start, binaries): (&'a Arc<Held>, usize, &'a Binaries),
        (kind, within, sections): (PartKind, u32, u32),
        tables_from: u32,
        note_from: u32,
    ) -> Walk<'a> {
        Walk {
            tree,
            held,
            start,
            binaries,
            pictures: HashMap::new(),
            kind,
            within,
            sections,
            tables_from,
            note_from,
            notes: 0,
            own_section: kind == PartKind::Section,
            slots_left: PART_SLOTS,
            blocks: Blocks::new(looks),
        }
    }

    fn local(&self, n: NodeId) -> &'a str {
        self.tree.local_name(n).unwrap_or("")
    }

    /// The first `title` among `n`'s children, before any section.
    fn own_title(&self, n: NodeId) -> Option<NodeId> {
        self.tree
            .children(n)
            .filter(|&c| self.tree.kind(c) == NodeKind::Element)
            .take_while(|&c| self.local(c) != "section")
            .find(|&c| self.local(c) == "title")
    }

    /// Walks the part's body into its blocks.
    pub(crate) fn build(mut self) -> Fb2Part {
        let tree = self.tree;
        let root = tree
            .children(tree.document())
            .find(|&c| tree.kind(c) == NodeKind::Element);
        let body = root.and_then(|r| {
            tree.children(r).find(|&c| self.local(c) == "body")
        });
        if let Some(body) = body {
            let ctx = Ctx {
                nest: 0,
                depth: self.within,
                quotes: 0,
                heading: self.own_title(body).map(|t| (t, 1)),
                skip: None,
            };
            let mut tasks = vec![Task::From(tree.first_child(body), ctx)];
            while let Some(task) = tasks.pop() {
                match task {
                    Task::From(None, _) => {}
                    // Text standing where blocks do, and the inline elements
                    // beside it: one paragraph.
                    Task::From(Some(n), ctx) if self.is_inline(n) => {
                        let after = self.run(n, ctx);
                        tasks.push(Task::From(after, ctx));
                    }
                    Task::From(Some(n), ctx) => {
                        tasks.push(Task::From(tree.next_sibling(n), ctx));
                        self.node(n, ctx, &mut tasks);
                    }
                    Task::EndNote => self.blocks.settle_item(),
                }
            }
        }
        self.blocks.finish()
    }

    /// Whether `n` is text, or an element of a line's text (emphasis, a link
    /// and the like).
    fn is_inline(&self, n: NodeId) -> bool {
        match self.tree.kind(n) {
            NodeKind::Text => true,
            NodeKind::Element => matches!(
                self.local(n),
                "emphasis"
                    | "strong"
                    | "strikethrough"
                    | "sub"
                    | "sup"
                    | "code"
                    | "style"
                    | "a"
            ),
            NodeKind::Document | NodeKind::Other => false,
        }
    }

    /// The run of text and inline elements from `n` on, standing where blocks
    /// do, as one paragraph (none when it shows nothing); what follows it.
    fn run(&mut self, n: NodeId, ctx: Ctx) -> Option<NodeId> {
        let mut line = Line::default();
        let mut at = Some(n);
        while let Some(c) = at.filter(|&c| self.is_inline(c)) {
            self.inline_into(c, Look::default(), &mut line, true);
            at = self.tree.next_sibling(c);
        }
        let line = line.take();
        if !line.text().is_empty() {
            self.blocks.emit(Part::Paragraph, line, ctx.nest);
        }
        at
    }

    /// Node `n`, standing where `ctx` says.
    fn node(&mut self, n: NodeId, ctx: Ctx, tasks: &mut Vec<Task>) {
        let tree = self.tree;
        match tree.kind(n) {
            NodeKind::Element => match self.local(n) {
                "section" => self.section(n, ctx, tasks),
                "title" => self.title(n, ctx),
                "epigraph" | "cite" | "annotation" => {
                    let inner = if ctx.quotes < MAX_NESTING {
                        Ctx {
                            nest: self.blocks.quote(ctx.nest),
                            quotes: ctx.quotes + 1,
                            ..ctx
                        }
                    } else {
                        ctx
                    };
                    tasks.push(Task::From(tree.first_child(n), inner));
                }
                "stanza" => {
                    self.blocks.force_blank = self.blocks.last.is_some();
                    tasks.push(Task::From(tree.first_child(n), ctx));
                }
                "v" => self.line(n, ctx, Part::Verse),
                "p" => self.line(n, ctx, Part::Paragraph),
                "subtitle" => self.subtitle(n, ctx),
                "text-author" => self.author(n, ctx),
                "date" => {
                    let line = self.inline(n, Look::default());
                    let look =
                        self.blocks.looks.dim.add_modifier(Modifier::ITALIC);
                    self.styled(line, look, ctx);
                }
                "empty-line" => self.blocks.empty_line(ctx.nest),
                "image" => self.picture(n, ctx),
                "table" => self.table(n, ctx),
                "binary" | "description" => {}
                _ => tasks.push(Task::From(tree.first_child(n), ctx)),
            },
            NodeKind::Text | NodeKind::Document | NodeKind::Other => {}
        }
    }

    /// A section: to [`MAX_SECTION_DEPTH`] deep, and among those the book
    /// records, one of the part's own, its first title its heading; in a body
    /// of notes, a note, an item marked by its title.
    fn section(&mut self, n: NodeId, ctx: Ctx, tasks: &mut Vec<Task>) {
        let depth = ctx.depth + 1;
        let mut inner = Ctx {
            depth,
            heading: None,
            ..ctx
        };
        // Too deep, or past the sections the book records: content of what
        // holds it.
        if depth > MAX_SECTION_DEPTH || self.sections == 0 {
            tasks.push(Task::From(self.tree.first_child(n), inner));
            return;
        }
        self.sections -= 1;
        if self.own_section && depth == self.within + 1 {
            self.own_section = false;
        } else {
            self.blocks.section();
        }
        let title = self.own_title(n);
        if self.kind == PartKind::Notes && depth == 1 {
            self.notes += 1;
            let said = title.map(|t| titled(self.title_line(t).text()));
            let mark = match said.filter(|s| !s.is_empty()) {
                Some(s) => bracketed(&s),
                None => format!("[{}]", self.note_from + self.notes).into(),
            };
            let marker = Marker::Text(mark);
            let outer = ctx.nest;
            let held = self.blocks.item_in(outer, &marker);
            self.blocks.settle_item();
            self.blocks.item = Some(PendingItem {
                marker,
                outer,
                inner: held,
            });
            inner.nest = held;
            inner.skip = title;
            tasks.push(Task::EndNote);
        } else {
            inner.heading = title.map(|t| (t, depth.min(6) as u8));
        }
        tasks.push(Task::From(self.tree.first_child(n), inner));
    }

    /// A title: its section's heading, a note's (shown as its marker), or a
    /// title of something else (a poem's, a stanza's, a section's too deep),
    /// a bold paragraph.
    fn title(&mut self, n: NodeId, ctx: Ctx) {
        if ctx.skip == Some(n) {
            return;
        }
        let line = self.title_line(n);
        if line.text().is_empty() {
            return;
        }
        match ctx.heading {
            Some((title, level)) if title == n => {
                self.blocks.emit(Part::Heading { level }, line, ctx.nest);
            }
            _ => self.styled(
                line,
                Style::new().add_modifier(Modifier::BOLD),
                ctx,
            ),
        }
    }

    /// A title's paragraphs as one line: `Chapter I` and `Into the Woods`
    /// make `Chapter I. Into the Woods`.
    fn title_line(&self, n: NodeId) -> StyledLine {
        let mut out = StyledLine::default();
        for c in self.tree.children(n) {
            if self.local(c) == "empty-line" {
                continue;
            }
            let mut line = Line::default();
            self.inline_into(c, Look::default(), &mut line, true);
            let line = line.take();
            if line.text().is_empty() {
                continue;
            }
            if !out.text().is_empty() {
                let between = separator(out.text());
                out.push(between, Style::new());
            }
            append(&mut out, &line);
        }
        out
    }

    /// A paragraph or a verse of `n`'s text; nothing when it shows nothing.
    fn line(&mut self, n: NodeId, ctx: Ctx, part: Part) {
        let line = self.inline(n, Look::default());
        if !line.text().is_empty() {
            self.blocks.emit(part, line, ctx.nest);
        }
    }

    /// `line` as a paragraph with `look` under its own looks.
    fn styled(&mut self, line: StyledLine, look: Style, ctx: Ctx) {
        if line.text().is_empty() {
            return;
        }
        let mut under = StyledLine::default();
        for span in line.spans() {
            let text = &line.text()
                [span.range.start as usize..span.range.end as usize];
            let style = look.patch(span.style);
            match span.extras.link.and_then(|link| line.link_target(link)) {
                Some(target) => under.push_linked(text, style, target),
                None => under.push(text, style),
            }
        }
        self.blocks.emit(Part::Paragraph, under, ctx.nest);
    }

    /// A subtitle: bold; one holding no letter or digit (`* * *`) as written,
    /// dim.
    fn subtitle(&mut self, n: NodeId, ctx: Ctx) {
        let line = self.inline(n, Look::default());
        let look = if line.text().chars().any(char::is_alphanumeric) {
            Style::new().add_modifier(Modifier::BOLD)
        } else {
            self.blocks.looks.dim
        };
        self.styled(line, look, ctx);
    }

    /// Who said what is quoted: `— ` before it, in italic.
    fn author(&mut self, n: NodeId, ctx: Ctx) {
        let said = self.inline(n, Look::default());
        if said.text().is_empty() {
            return;
        }
        let mut line = StyledLine::default();
        line.push("— ", Style::new());
        append(&mut line, &said);
        self.styled(line, Style::new().add_modifier(Modifier::ITALIC), ctx);
    }

    /// The target `n` names (`l:href`, in XLink's namespace or by its local
    /// name).
    fn href(&self, n: NodeId) -> Option<&'a str> {
        self.tree
            .attr_in(n, XLINK, "href")
            .or_else(|| self.tree.attr(n, "href"))
    }

    /// A picture standing as a block, from the binary it names.
    fn picture(&mut self, n: NodeId, ctx: Ctx) {
        let tree = self.tree;
        let alt = tree.attr(n, "alt").or_else(|| tree.attr(n, "title"));
        let alt = titled(alt.unwrap_or(""));
        let href = self.href(n).unwrap_or("");
        let opened = match self.pictures.get(href) {
            Some(opened) => opened.clone(),
            None => {
                let opened =
                    self.binaries.picture(self.held, self.start, href);
                self.pictures.insert(href.into(), opened.clone());
                opened
            }
        };
        self.blocks.picture(&alt, opened, ctx.nest, false);
    }

    /// `n`'s text as a line, `base` the looks it starts in.
    fn inline(&self, n: NodeId, base: Look) -> StyledLine {
        let mut line = Line::default();
        self.inline_into(n, base, &mut line, false);
        line.take()
    }

    /// Appends the text below `n` to `line` (`n`'s own looks too when
    /// `itself`), the inline looks layered: emphasis italic, strong bold,
    /// struck crossed out, code in the code look; a web link linked, any
    /// other link as text; a note's mark in brackets; a picture in the line
    /// its words, dim.
    fn inline_into(
        &self,
        n: NodeId,
        base: Look,
        line: &mut Line<'a>,
        itself: bool,
    ) {
        let tree = self.tree;
        let looks = self.blocks.looks;
        // Each frame: the next node, its looks, the link it is in.
        let mut stack: Vec<(Option<NodeId>, Look, Option<&'a str>)> =
            Vec::new();
        if itself {
            match tree.kind(n) {
                NodeKind::Text => {
                    let text = tree.text(n).unwrap_or("");
                    line.push(text, base.style(looks), None);
                }
                NodeKind::Element => {
                    self.enter(n, base, None, line, &mut stack)
                }
                NodeKind::Document | NodeKind::Other => {}
            }
        } else {
            stack.push((tree.first_child(n), base, None));
        }
        while let Some(top) = stack.last_mut() {
            let Some(c) = top.0 else {
                stack.pop();
                continue;
            };
            top.0 = tree.next_sibling(c);
            let (look, link) = (top.1, top.2);
            match tree.kind(c) {
                NodeKind::Text => {
                    let text = tree.text(c).unwrap_or("");
                    line.push(
                        text,
                        look.style(looks),
                        link.map(|t| (t, looks.link)),
                    );
                }
                NodeKind::Element => {
                    self.enter(c, look, link, line, &mut stack)
                }
                NodeKind::Document | NodeKind::Other => {}
            }
        }
    }

    /// Element `c` in an inline walk, in `look` and `link`: what it adds to
    /// `line` now, or its children pushed to walk.
    fn enter(
        &self,
        c: NodeId,
        look: Look,
        link: Option<&'a str>,
        line: &mut Line<'a>,
        stack: &mut Vec<(Option<NodeId>, Look, Option<&'a str>)>,
    ) {
        let tree = self.tree;
        let looks = self.blocks.looks;
        let first = tree.first_child(c);
        match self.local(c) {
            "emphasis" => stack.push((first, look.with(Look::ITALIC), link)),
            "strong" => stack.push((first, look.with(Look::BOLD), link)),
            "strikethrough" => {
                stack.push((first, look.with(Look::STRIKE), link))
            }
            "code" => stack.push((first, look.with(Look::CODE), link)),
            "image" => {
                let alt = tree.attr(c, "alt").unwrap_or("");
                line.push(alt, look.with(Look::DIM).style(looks), None);
            }
            "a" if tree.attr(c, "type") == Some("note") => {
                let mark = titled(&self.text_below(c));
                if !mark.is_empty() {
                    line.push(&bracketed(&mark), look.style(looks), None);
                }
            }
            "a" => {
                let target = self.href(c).filter(|t| is_web(t));
                stack.push((first, look, target.or(link)));
            }
            _ => stack.push((first, look, link)),
        }
    }

    /// The text below `n`, its first [`MOST_MARK`] bytes at most.
    fn text_below(&self, n: NodeId) -> String {
        let tree = self.tree;
        let mut out = String::new();
        let mut stack = vec![tree.first_child(n)];
        while let Some(top) = stack.last_mut() {
            let Some(c) = *top else {
                stack.pop();
                continue;
            };
            *top = tree.next_sibling(c);
            if let Some(text) = tree.text(c) {
                out.push_str(text);
                if out.len() >= MOST_MARK {
                    break;
                }
            } else {
                stack.push(tree.first_child(c));
            }
        }
        out.truncate(out.floor_char_boundary(MOST_MARK));
        out
    }

    /// A table: framed, its first row of header cells alone its header; spans
    /// and alignment as its cells say. Past the part's numbers or slots, its
    /// cells flow as paragraphs.
    fn table(&mut self, n: NodeId, ctx: Ctx) {
        let tree = self.tree;
        let rows: Vec<NodeId> = tree
            .children(n)
            .filter(|&r| self.local(r) == "tr")
            .collect();
        let cells_of = |r: NodeId| {
            tree.children(r).filter(move |&c| {
                matches!(tree.local_name(c), Some("th" | "td"))
            })
        };
        let header = rows.first().is_some_and(|&r| {
            let mut cells = cells_of(r).peekable();
            cells.peek().is_some()
                && cells.all(|c| tree.local_name(c) == Some("th"))
        });
        let numbered = self.blocks.tables.len() < PART_TABLES;
        let number = self
            .tables_from
            .saturating_add(self.blocks.tables.len() as u32);
        let mut grid = GridBuilder::new(number);
        grid.header_rows(u32::from(header));
        grid.lead(self.blocks.lead_at(ctx.nest));
        let mut placed: Vec<Vec<StyledLine>> = Vec::new();
        let mut spilled: Vec<StyledLine> = Vec::new();
        let mut full = false;
        let count = rows.len();
        for (i, &row) in rows.iter().enumerate() {
            full = full || !grid.row();
            let mut cells = Vec::new();
            for cell in cells_of(row) {
                let base = if tree.local_name(cell) == Some("th") {
                    Look::BOLD
                } else {
                    Look::default()
                };
                let line = self.inline(cell, base);
                let mut new = NewCell::of(line.text(), 8);
                new.span = span(tree.attr(cell, "colspan"))
                    .map_or(1, |s| s.clamp(1, 1000) as u16);
                new.down = match span(tree.attr(cell, "rowspan")) {
                    // To the table's end.
                    Some(0) => (count - i).min(usize::from(u16::MAX)) as u16,
                    Some(s) => s.clamp(1, u32::from(u16::MAX)) as u16,
                    None => 1,
                };
                new.align = align(tree.attr(cell, "align"))
                    .or(align(tree.attr(row, "align")));
                if !full && grid.cell(new) {
                    cells.push(line);
                } else {
                    spilled.push(line);
                }
            }
            if !full {
                placed.push(cells);
            }
        }
        let slots = grid.slots();
        if placed.is_empty() || slots > self.slots_left || !numbered {
            for line in placed.into_iter().flatten() {
                if !line.text().is_empty() {
                    self.blocks.emit(Part::Paragraph, line, ctx.nest);
                }
            }
        } else {
            self.slots_left -= slots;
            let columns = Arc::new(TableColumns::framed(grid.build()));
            let blocks = &mut self.blocks;
            blocks.settle_item();
            blocks.before(&Part::Paragraph, ctx.nest);
            let border = |which| {
                Arc::new(Block::TableRow(Box::new(TableRow::framed(
                    Arc::clone(&columns),
                    which,
                ))))
            };
            blocks.push(border(FramedRow::Top), Kind::Border);
            for (r, cells) in placed.into_iter().enumerate() {
                let mut shown = TableRow::framed(
                    Arc::clone(&columns),
                    FramedRow::Cells(r as u32),
                );
                for line in cells {
                    for span in line.spans() {
                        let text = &line.text()[span.range.start as usize
                            ..span.range.end as usize];
                        match span
                            .extras
                            .link
                            .and_then(|link| line.link_target(link))
                        {
                            Some(target) => {
                                shown.push_linked(text, span.style, target)
                            }
                            None => shown.push(text, span.style),
                        }
                    }
                    shown.end_cell();
                }
                shown.shrink_to_fit();
                blocks.push(
                    Arc::new(Block::TableRow(Box::new(shown))),
                    Kind::Row,
                );
            }
            blocks.push(border(FramedRow::Bottom), Kind::Border);
            blocks.tables.push(columns);
            blocks.last = Some((Part::Paragraph, ctx.nest));
        }
        for line in spilled {
            if !line.text().is_empty() {
                self.blocks.emit(Part::Paragraph, line, ctx.nest);
            }
        }
    }
}

/// A note's mark in brackets, unless it has them: `1` as `[1]`.
fn bracketed(mark: &str) -> Box<str> {
    if mark.starts_with('[') && mark.ends_with(']') {
        mark.into()
    } else {
        format!("[{mark}]").into()
    }
}

/// Whether `target` is a link few shows as one: to the web, a file server
/// or mail.
fn is_web(target: &str) -> bool {
    let target = target.trim_start();
    ["http://", "https://", "ftp://", "mailto:"]
        .iter()
        .any(|scheme| {
            target
                .get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
        })
}

/// A cell's `colspan` or `rowspan`: digits after white space; `None` when it
/// says nothing that reads.
fn span(value: Option<&str>) -> Option<u32> {
    let value = value?.trim_start();
    let end = value
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(value.len());
    value[..end.min(9)].parse().ok()
}

/// How `align` places a cell's text.
fn align(value: Option<&str>) -> Option<CellAlign> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "left" | "justify" => Some(CellAlign::Left),
        "center" | "middle" => Some(CellAlign::Centre),
        "right" => Some(CellAlign::Right),
        _ => None,
    }
}

/// `line` in pieces of at most [`MOST_TEXT`] bytes, each cut after a space
/// where one is in its second half, else at a character's start.
fn cut(line: StyledLine) -> Vec<StyledLine> {
    let text = line.text();
    if text.len() <= MOST_TEXT {
        return vec![line];
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = text.len();
        if end - start > MOST_TEXT {
            let half = text.floor_char_boundary(start + MOST_TEXT / 2);
            let most = text.floor_char_boundary(start + MOST_TEXT);
            end = match text[half..most].rfind(' ') {
                Some(space) => half + space + 1,
                None => most,
            };
        }
        let mut piece = StyledLine::default();
        for span in line.spans() {
            let (from, to) = (
                (span.range.start as usize).max(start),
                (span.range.end as usize).min(end),
            );
            if from >= to {
                continue;
            }
            match span.extras.link.and_then(|link| line.link_target(link)) {
                Some(target) => {
                    piece.push_linked(&text[from..to], span.style, target)
                }
                None => piece.push(&text[from..to], span.style),
            }
        }
        piece.set_cuts(Cuts {
            before: start > 0,
            after: end < text.len(),
        });
        pieces.push(piece);
        start = end;
    }
    pieces
}

impl Fb2Part {
    /// About how many bytes it holds on the heap: its blocks (a block shared,
    /// the empty lines between blocks, counted once in all), its lists, its
    /// pictures' bytes and its tables' grids.
    fn heap_bytes(&self) -> usize {
        let blocks: usize = (self.blocks.iter())
            .map(|block| {
                let own = size_of::<Block>()
                    + match &**block {
                        Block::Line(line) => line.heap_bytes(),
                        Block::Formed(formed) => formed.heap_bytes(),
                        Block::TableRow(row) => row.heap_bytes(),
                        _ => 0,
                    };
                size_of::<Arc<Block>>()
                    + own.div_ceil(Arc::strong_count(block))
            })
            .sum();
        let headings: usize = (self.headings.iter())
            .map(|(_, _, title)| {
                size_of::<(u8, usize, Box<str>)>() + title.len()
            })
            .sum();
        blocks
            + size_of_val(&*self.kinds)
            + size_of_val(&*self.starts)
            + headings
            + self.rendered.as_ref().map_or(0, |r| r.heap_bytes())
    }

    /// Block `n` as it shows now: a picture as itself or its line.
    pub(crate) fn shown(&self, n: usize) -> Option<&Arc<Block>> {
        match self.kinds.get(n)? {
            Kind::Picture(slot) => {
                let line = self.blocks.get(n)?;
                Some(self.rendered.as_ref()?.pictures.shown(*slot, line))
            }
            _ => self.blocks.get(n),
        }
    }

    /// Where block `n` is: its section's share of the part, and its own share
    /// of that.
    pub(crate) fn place(&self, n: usize) -> f32 {
        let sections = self.starts.len().max(1);
        // Its section: the last to start at or before it.
        let s = self
            .starts
            .partition_point(|&start| start as usize <= n)
            .saturating_sub(1);
        let start = self.starts.get(s).map_or(0, |&s| s as usize);
        let end = self
            .starts
            .get(s + 1)
            .map_or(self.blocks.len(), |&e| e as usize)
            .max(start + 1);
        share(s, n.saturating_sub(start), end - start, sections)
    }
}

/// Where block `i` of the `n` of section `s` of a part's `sections` lies in
/// it, from 0 at its top to 1 at its end: the book's outline places a
/// section's heading at `share(s, 0, 1, sections)`.
pub(crate) fn share(s: usize, i: usize, n: usize, sections: usize) -> f32 {
    (s as f32 + i as f32 / n.max(1) as f32) / sections.max(1) as f32
}

/// Calls `each` with the start and length of every match of `re` in `hay`
/// from `at` on, as `find_iter` would go on from there (an empty match right
/// where the one before ended passed over).
pub(crate) fn each_from(
    re: &Regex,
    hay: &str,
    mut at: usize,
    each: &mut dyn FnMut(u32, u32),
) {
    let mut last_end: Option<usize> = None;
    while at <= hay.len() {
        let Some(mut m) = re.find_at(hay, at) else {
            return;
        };
        if m.is_empty() && Some(m.end()) == last_end {
            if at + 1 > hay.len() {
                return;
            }
            match re.find_at(hay, at + 1) {
                Some(next) => m = next,
                None => return,
            }
        }
        each(m.start() as u32, m.len() as u32);
        last_end = Some(m.end());
        at = m.end();
    }
}
