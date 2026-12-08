//! A page's tree lowered into few's blocks, once, as a page without styles
//! shows: one walk over the tree that never recurses, the page's headings,
//! paragraphs, list items, quotes, code lines and rules made into blocks only
//! through the shared document look ([`few_doc::look`]), each block knowing
//! the source line its element starts on.

mod callouts;
mod code;
mod embedded;
mod forms;
mod inline;
mod links;
mod lists;
mod notes;
mod pictures;
mod tables;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use few_doc::look::{DocLooks, Marker, Nesting, Part, blank_between, render};
use few_doc::table::TableColumns;
use few_doc::{
    Anchor, Block, BlockId, Cuts, Extras, Form, FormedLine, Heading,
    HeadingAt, Lead, StyledLine,
};
use ratatui_core::style::Style;

pub use code::CODE_BUDGET;
use code::{Highlighter, code_lines, language, text_below};
use inline::{Ink, LineBuilder, Look, is_space, marked};
pub(crate) use inline::{collapsed, push_marked};
use links::Links;
use lists::List;
use notes::Notes;
pub(crate) use pictures::shown_alt;

use crate::document::{BookFile, BookFiles};
use crate::picture::PictureSlot;
use crate::tree::{NodeId, NodeKind, Tree};

/// The most text a block holds: a longer line is cut into blocks of it at
/// most, between words where it can, as a text file's long lines are.
const MOST_TEXT: usize = 64 << 10;

/// What a block costs besides its own: its entries in the document's lists,
/// with room for them to grow.
const PER_BLOCK: usize = 64;

/// The most quotes, items and indents a block's lead holds; deeper ones add
/// nothing.
const MAX_LEVELS: usize = 16;

/// The most bytes of a heading's text its title in the page's headings keeps:
/// more than a contents shows.
const MOST_TITLE: usize = 1024;

/// What the lowering reads a page with.
pub(crate) struct Context<'a> {
    /// The page's own file (absolute), for its `#id` links.
    pub page: Option<&'a Path>,
    /// The folder its relative links lead into (absolute).
    pub folder: Option<&'a Path>,
    /// The looks of headings, code, links and what frames the text.
    pub looks: &'a DocLooks,
    /// The syntax theme code is highlighted in.
    pub theme: &'a str,
    /// The bytes its blocks, tables and pictures may hold.
    pub room: usize,
    /// A book's files, when it is a book's chapter: its pictures come from
    /// them, and its links into the book are text.
    pub files: Option<&'a dyn BookFiles>,
    /// The number its first framed table takes.
    pub tables_from: u32,
    /// Its notes (`aside` footnotes and endnotes) are gathered after its last
    /// block.
    pub notes: bool,
    /// A book's cover, by its path from the chapter: the picture it names is
    /// the cover.
    pub cover: Option<&'a str>,
    /// Asked before each block: once it says yes the lowering stops, as past
    /// its room.
    pub unwanted: Option<&'a dyn Fn() -> bool>,
}

/// A book's file as found for its pictures: what fetches its bytes, or why
/// they can't be read.
type Found = Result<BookFile, Box<str>>;

/// What a block is to the document around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A line of the preview: numbered, searched.
    Numbered,
    /// What only spaces or frames the text (an empty line between blocks, the
    /// rule under a heading): no number of its own, never searched.
    Spacer,
    /// A table's top or bottom border: no number of its own, never searched.
    Border,
    /// A picture, the slot holding it: numbered, never searched.
    Picture(u32),
    /// A later part of a line too long to be one block: searched, no number
    /// of its own.
    Continued,
}

impl Kind {
    /// Whether the block is a line of the preview, numbered.
    pub(crate) fn numbered(self) -> bool {
        matches!(self, Kind::Numbered | Kind::Picture(_))
    }
}

/// A page lowered.
#[derive(Default)]
pub(crate) struct Lowered {
    pub blocks: Vec<Arc<Block>>,
    pub kinds: Vec<Kind>,
    /// Its pictures, each a block of kind [`Kind::Picture`].
    pub pictures: Vec<PictureSlot>,
    /// Its framed tables' columns.
    pub tables: Vec<Arc<TableColumns>>,
    /// Each block's 1-based source line, never going back.
    pub lines: Vec<u32>,
    /// The page's title.
    pub title: Option<String>,
    /// Its headings, in order, each at its first block.
    pub headings: Vec<Heading>,
    /// The block its main content starts at, when the page marks it.
    pub start: Option<usize>,
    /// Its blocks would hold more than the room it had: it was given up.
    pub over: bool,
}

/// Lowers `tree` into blocks.
pub(crate) fn lower(tree: &Tree, cx: &Context<'_>) -> Lowered {
    let mut lowerer = Lowerer::new(tree, cx);
    lowerer.walk();
    lowerer.finish()
}

/// What a line of text becomes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Paragraph,
    Heading(u8),
    Code,
}

/// A list item whose marker waits for the item's first block.
#[derive(Debug)]
struct Pending {
    depth: u8,
    marker: Marker,
    /// What holds the item's list.
    outer: Nesting,
    /// How many nestings were open inside the item: a first block deeper (in
    /// a quote) leaves the marker alone on its line.
    at: usize,
}

/// Where a page may mark its main content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Candidate {
    Main,
    RoleMain,
    Article,
}

/// What entering an element changed, undone on leaving it.
#[derive(Debug)]
struct Open {
    node: NodeId,
    look: Look,
    shape: Shape,
    /// A block: its line ends where it starts and ends.
    block: bool,
    /// A blank line asked after it.
    margin: bool,
    nesting: bool,
    list: bool,
    list_like: bool,
    item: bool,
    pre: bool,
    link: bool,
    quote: bool,
    article: bool,
    /// A callout: its look is the innermost's.
    callout: bool,
    /// A callout's title: its text in the callout's look, bold.
    title: bool,
    /// Text it ends with: a closing quote or bracket.
    after: Option<&'static str>,
    /// A place its main content may start, with the blocks made before it.
    start: Option<(Candidate, usize)>,
}

/// Where text flows into blocks: the line being built, what holds it, and
/// what the blocks before it ask of the next. A table's cell is a flow of its
/// own.
#[derive(Debug)]
struct Flow {
    line: LineBuilder,
    shape: Shape,
    /// What holds the blocks now, outermost first; the first holds nothing.
    nestings: Vec<Nesting>,
    /// The fewest nestings open since the last block: what an empty line
    /// before the next one sits in.
    low: usize,
    lists: Vec<List>,
    /// Lists and definition lists open: a list inside one asks no blank
    /// lines.
    list_like: usize,
    /// Lists closed since the last block: items on either side are of
    /// different lists.
    lists_left: usize,
    item: Option<Pending>,
    /// A blank line asked before the next block.
    margin: bool,
    last: Option<Part>,
    /// Preformatted elements open.
    pre: usize,
    /// `q` elements open.
    quotes: usize,
    /// The lines of the table cell this flow makes, in place of blocks.
    cell: Option<Vec<StyledLine>>,
    /// The block before is a callout's title: no blank line goes between it
    /// and the next.
    tight: bool,
}

impl Default for Flow {
    fn default() -> Flow {
        Flow {
            line: LineBuilder::default(),
            shape: Shape::Paragraph,
            nestings: vec![Nesting::default()],
            low: 0,
            lists: Vec::new(),
            list_like: 0,
            lists_left: 0,
            item: None,
            margin: false,
            last: None,
            pre: 0,
            quotes: 0,
            cell: None,
            tight: false,
        }
    }
}

struct Lowerer<'a> {
    tree: &'a Tree,
    looks: &'a DocLooks,
    theme: &'a str,
    links: Links,
    out: Lowered,
    flow: Flow,
    look: Look,
    /// The links open, innermost last: a number of its own, and the target.
    link_stack: Vec<(u32, Box<str>)>,
    links_made: u32,
    /// The source line of the block element last entered: no text in it comes
    /// before.
    hint: u32,
    /// The empty line last made between blocks, and what held it.
    spacer: Option<(Nesting, Arc<Block>)>,
    /// What its blocks, tables and pictures hold so far, and the most they
    /// may.
    held: usize,
    room: usize,
    /// For each picture a look ahead passed, whether text follows it in its
    /// line.
    follows: HashMap<NodeId, bool>,
    highlighter: Option<Option<Highlighter>>,
    code_left: usize,
    /// The slots (rows times columns) its framed tables may still take.
    slots_left: usize,
    mains: [bool; 2],
    main: Option<usize>,
    role_main: Option<usize>,
    articles: usize,
    article: Option<usize>,
    article_depth: usize,
    /// The looks of the callouts open, innermost last.
    callouts: Vec<Style>,
    /// The look a callout's title is in, while one is open.
    tint: Option<Style>,
    /// The check box of the task item last entered, which its marker shows.
    task_box: Option<NodeId>,
    /// A book's files, its pictures' bytes read from them once each.
    files: Option<&'a dyn BookFiles>,
    read: HashMap<Box<str>, Found>,
    /// The sizes of the book's pictures a line names, each told once.
    sized: HashMap<Box<str>, Option<(u32, u32)>>,
    tables_from: u32,
    cover: Option<&'a str>,
    /// Its notes, when they are gathered.
    notes: Option<Notes>,
    unwanted: Option<&'a dyn Fn() -> bool>,
}

/// How text in `look`, in the innermost of `links`, is drawn.
fn ink<'l>(
    look: Look,
    looks: &DocLooks,
    links: &'l [(u32, Box<str>)],
) -> Ink<'l> {
    let link = links.last().map(|(id, target)| (*id, &**target));
    Ink {
        style: look.style(looks, link.is_some()),
        unlinked: look.style(looks, false),
        link,
    }
}

/// The line text node `text` shows its first character on, from the line it
/// ends on (where the parser puts a run of text).
fn first_line(end: u32, text: &str) -> u32 {
    let first = text
        .bytes()
        .position(|b| !is_space(b))
        .unwrap_or(text.len());
    let after = memchr::memchr_iter(b'\n', &text.as_bytes()[first..]).count();
    end.saturating_sub(after as u32).max(1)
}

impl<'a> Lowerer<'a> {
    fn new(tree: &'a Tree, cx: &'a Context<'a>) -> Lowerer<'a> {
        Lowerer {
            tree,
            looks: cx.looks,
            theme: cx.theme,
            links: if cx.files.is_some() {
                Links::in_a_book()
            } else {
                Links::new(cx.page, cx.folder)
            },
            out: Lowered::default(),
            flow: Flow::default(),
            look: Look::default(),
            link_stack: Vec::new(),
            links_made: 0,
            hint: 1,
            spacer: None,
            held: 0,
            room: cx.room,
            follows: HashMap::new(),
            highlighter: None,
            code_left: CODE_BUDGET,
            slots_left: tables::PAGE_SLOTS,
            mains: [false; 2],
            main: None,
            role_main: None,
            articles: 0,
            article: None,
            article_depth: 0,
            callouts: Vec::new(),
            tint: None,
            task_box: None,
            files: cx.files,
            read: HashMap::new(),
            sized: HashMap::new(),
            tables_from: cx.tables_from,
            cover: cx.cover,
            notes: cx.notes.then(|| Notes::of(tree)),
            unwanted: cx.unwanted,
        }
    }

    /// Walks the tree in document order, then the notes it gathered.
    fn walk(&mut self) {
        self.walk_from(self.tree.document());
        self.end_line();
        self.settle_item();
        self.notes_at_the_end();
    }

    /// Walks what `root` holds in document order, by the tree's links, with a
    /// stack of what entering each open element changed.
    fn walk_from(&mut self, root: NodeId) {
        let tree = self.tree;
        let mut stack: Vec<Open> = Vec::new();
        let mut next = tree.first_child(root);
        loop {
            if self.out.over {
                return;
            }
            if let Some(n) = next {
                if let Some(open) = self.enter(n) {
                    if let Some(child) = tree.first_child(n) {
                        stack.push(open);
                        next = Some(child);
                        continue;
                    }
                    self.leave(open);
                }
                next = tree.next_sibling(n);
            } else {
                let Some(open) = stack.pop() else { break };
                let n = open.node;
                self.leave(open);
                next = tree.next_sibling(n);
            }
        }
    }

    fn finish(mut self) -> Lowered {
        for i in 1..self.out.lines.len() {
            self.out.lines[i] = self.out.lines[i].max(self.out.lines[i - 1]);
        }
        let article = (self.articles == 1).then_some(self.article).flatten();
        self.out.start = self.main.or(self.role_main).or(article);
        self.out
    }

    /// A frame undoing nothing yet.
    fn frame(&self, node: NodeId) -> Open {
        Open {
            node,
            look: self.look,
            shape: self.flow.shape,
            block: false,
            margin: false,
            nesting: false,
            list: false,
            list_like: false,
            item: false,
            pre: false,
            link: false,
            quote: false,
            article: false,
            callout: false,
            title: false,
            after: None,
            start: None,
        }
    }

    /// Enters node `n`: what it changes, to undo on leaving it, or `None`
    /// when it is done with (its subtree left out or taken in whole).
    fn enter(&mut self, n: NodeId) -> Option<Open> {
        match self.tree.kind(n) {
            NodeKind::Text => {
                self.text(n);
                None
            }
            NodeKind::Element => self.element(n),
            NodeKind::Document | NodeKind::Other => None,
        }
    }

    fn element(&mut self, n: NodeId) -> Option<Open> {
        let tree = self.tree;
        if tree.is_svg(n) {
            // A picture of its own; its text is no page text.
            self.inline_svg(n);
            return None;
        }
        if tree.is_mathml(n) {
            let annotation = matches!(
                tree.local_name(n),
                Some("annotation" | "annotation-xml")
            );
            return (!annotation).then(|| self.frame(n));
        }
        if tree.attr(n, "hidden").is_some() {
            return None;
        }
        let name = tree.local_name(n).unwrap_or("");
        let mut open = self.frame(n);
        if !tree.is_html(n, name) {
            return Some(open);
        }
        if name == "head" {
            self.read_head(n);
            return None;
        }
        let hidden = matches!(
            name,
            "script"
                | "style"
                | "template"
                | "link"
                | "meta"
                | "base"
                | "datalist"
                | "param"
                | "area"
                | "rp"
                | "noembed"
                | "noframes"
                | "title"
                | "source"
                | "track"
                | "colgroup"
                | "col"
                | "option"
                | "optgroup"
        );
        if hidden || (name == "dialog" && tree.attr(n, "open").is_none()) {
            return None;
        }
        if self.gathers(n) {
            // A book's note: after the chapter.
            return None;
        }
        self.candidate(&mut open, name);
        match name {
            "p" if !self.callouts.is_empty()
                && callouts::is_title(tree, n) =>
            {
                self.begin_block(&mut open, true);
                open.title = true;
                self.tint = self
                    .callouts
                    .last()
                    .map(|&look| Style::new().bold().patch(look));
            }
            "p" | "figure" => self.begin_block(&mut open, true),
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.begin_block(&mut open, true);
                self.flow.shape = Shape::Heading(name.as_bytes()[1] - b'0');
            }
            "blockquote" => {
                self.begin_block(&mut open, true);
                let quoted = self.top().quote();
                self.push_nesting(&mut open, quoted);
            }
            "ul" | "ol" | "menu" | "dir" => {
                let margin = self.flow.list_like == 0;
                self.begin_block(&mut open, margin);
                // A list right inside a list (no item between, as word
                // processors write one) is indented as a level, as one inside
                // an item is.
                let in_a_list = (tree.parent(n)).is_some_and(|parent| {
                    ["ul", "ol", "menu", "dir"]
                        .iter()
                        .any(|list| tree.is_html(parent, list))
                });
                if in_a_list && !self.flow.lists.is_empty() {
                    let indented = self.top().item(&Marker::Bullet);
                    self.push_nesting(&mut open, indented);
                }
                let depth =
                    u8::try_from(self.flow.lists.len()).unwrap_or(u8::MAX);
                self.flow.lists.push(if name == "ol" {
                    List::ordered(tree, n, depth)
                } else {
                    List::bullets(depth)
                });
                open.list = true;
                self.flow.list_like += 1;
                open.list_like = true;
            }
            "div" if let Some(kind) = callouts::kind(tree, n) => {
                self.begin_block(&mut open, true);
                let look = self.looks.callout(kind);
                let inside = self.top().callout(look);
                self.push_nesting(&mut open, inside);
                self.callouts.push(look);
                open.callout = true;
            }
            "li" => self.enter_item(&mut open),
            "dl" => {
                let margin = self.flow.list_like == 0;
                self.begin_block(&mut open, margin);
                self.flow.list_like += 1;
                open.list_like = true;
            }
            "dt" | "summary" | "th" | "legend" => {
                self.begin_block(&mut open, false);
                self.look = self.look.with(Look::BOLD);
            }
            "dd" => {
                self.begin_block(&mut open, false);
                let indented = self.top().item(&Marker::Text("   ".into()));
                self.push_nesting(&mut open, indented);
            }
            "pre" | "listing" | "xmp" | "plaintext" => {
                self.begin_block(&mut open, name != "plaintext");
                if self.highlighted(n) {
                    self.leave(open);
                    return None;
                }
                self.flow.shape = Shape::Code;
                self.flow.pre += 1;
                open.pre = true;
            }
            "textarea" => {
                self.begin_block(&mut open, false);
                let text = text_below(tree, n);
                let first = first_text_line(tree, n);
                for (k, piece) in code_lines(&text).enumerate() {
                    let line = marked(piece, Style::new());
                    self.place(
                        Part::Code,
                        line,
                        Vec::new(),
                        first + k as u32,
                    );
                }
                self.leave(open);
                return None;
            }
            "hr" => {
                self.begin_block(&mut open, true);
                self.place(
                    Part::Rule,
                    StyledLine::default(),
                    Vec::new(),
                    tree.line(n),
                );
            }
            "table" if self.flow.cell.is_some() => {
                // No table inside a table's cell: one saying it is there.
                self.end_line();
                let mut line = StyledLine::default();
                line.push("[table]", self.looks.dim);
                self.place(Part::Paragraph, line, Vec::new(), tree.line(n));
                return None;
            }
            "table" => {
                self.begin_block(&mut open, true);
                if !tables::lays_out(tree, n) {
                    self.framed_table(n);
                    self.leave(open);
                    return None;
                }
            }
            "caption" | "tr" | "td" | "address" | "article" | "aside"
            | "body" | "center" | "details" | "dialog" | "div"
            | "fieldset" | "figcaption" | "footer" | "form" | "header"
            | "hgroup" | "html" | "main" | "nav" | "search" | "section" => {
                self.begin_block(&mut open, false);
            }
            "br" => {
                self.line_break(n);
                return None;
            }
            "wbr" => {
                self.flow.line.soft_break();
                return None;
            }
            "b" | "strong" => self.look = self.look.with(Look::BOLD),
            "i" | "em" | "cite" | "var" | "dfn" => {
                self.look = self.look.with(Look::ITALIC)
            }
            "u" | "ins" => self.look = self.look.with(Look::UNDERLINE),
            "s" | "strike" | "del" => {
                self.look = self.look.with(Look::STRIKE)
            }
            "code" | "kbd" | "samp" | "tt" => {
                self.look = self.look.with(Look::CODE)
            }
            "mark" => self.look = self.look.with(Look::REVERSED),
            "q" => {
                let (opening, closing) = if self.flow.quotes.is_multiple_of(2)
                {
                    ("“", "”")
                } else {
                    ("‘", "’")
                };
                self.put(n, opening, Look::default());
                self.flow.quotes += 1;
                open.quote = true;
                open.after = Some(closing);
            }
            "rt" => {
                self.put(n, "(", Look::default());
                open.after = Some(")");
            }
            "a" => {
                let href = tree.attr(n, "href");
                if let Some(target) = href.and_then(|h| self.links.target(h))
                {
                    self.links_made += 1;
                    self.link_stack
                        .push((self.links_made, target.into_boxed_str()));
                    open.link = true;
                }
                if let Some(href) = href
                    && self.marks_a_note(n, href)
                {
                    // Its mark in brackets, as the note shows it.
                    self.put(n, "[", Look::default());
                    open.after = Some("]");
                }
            }
            "img" => {
                self.picture(n);
                return None;
            }
            "input" => {
                if self.task_box.take_if(|&mut b| b == n).is_some() {
                    // Shown as its item's marker.
                    return None;
                }
                if let Some(text) = forms::input(tree, n) {
                    self.put(n, &text, Look::default());
                }
                return None;
            }
            "select" => {
                let text = forms::select(tree, n);
                self.put(n, &text, Look::default());
                return None;
            }
            "button" => {
                self.put(n, "[", Look::default());
                open.after = Some("]");
            }
            _ => {
                if let Some(kind) = embedded::kind(tree, n) {
                    self.embedded(n, kind);
                    return None;
                }
            }
        }
        Some(open)
    }

    /// Undoes what entering an element changed.
    fn leave(&mut self, open: Open) {
        if let Some(text) = open.after {
            self.put(open.node, text, Look::default());
        }
        if open.pre {
            self.end_line();
            self.flow.pre -= 1;
        }
        if open.block {
            self.end_line();
        }
        if open.title {
            self.tint = None;
            self.flow.tight = true;
        }
        if open.callout {
            self.callouts.pop();
            self.flow.tight = false;
        }
        if open.item {
            self.settle_item();
        }
        self.look = open.look;
        self.flow.shape = open.shape;
        if open.link {
            self.link_stack.pop();
        }
        if open.nesting {
            self.flow.nestings.pop();
            self.flow.low = self.flow.low.min(self.flow.nestings.len() - 1);
        }
        if open.list {
            self.flow.lists.pop();
            self.flow.lists_left += 1;
        }
        if open.list_like {
            self.flow.list_like -= 1;
        }
        if open.quote {
            self.flow.quotes -= 1;
        }
        if open.margin {
            self.flow.margin = true;
        }
        if open.article {
            self.article_depth -= 1;
        }
        if let Some((candidate, from)) = open.start {
            let first = (from..self.out.kinds.len())
                .find(|&i| self.out.kinds[i].numbered());
            match candidate {
                Candidate::Main => self.main = self.main.or(first),
                Candidate::RoleMain => {
                    self.role_main = self.role_main.or(first)
                }
                Candidate::Article if self.articles == 1 => {
                    self.article = first
                }
                Candidate::Article => {}
            }
        }
    }

    /// Notes where element `name` may start the page's main content: the
    /// first `<main>`, else the first element of `role="main"`, else the
    /// page's one `<article>` (not one inside another).
    fn candidate(&mut self, open: &mut Open, name: &str) {
        let from = self.out.kinds.len();
        if name == "main" && !self.mains[0] {
            self.mains[0] = true;
            open.start = Some((Candidate::Main, from));
        } else if !self.mains[1]
            && self
                .tree
                .attr(open.node, "role")
                .is_some_and(|r| r.trim().eq_ignore_ascii_case("main"))
        {
            self.mains[1] = true;
            open.start = Some((Candidate::RoleMain, from));
        } else if name == "article" {
            if self.article_depth == 0 {
                self.articles += 1;
                open.start = Some((Candidate::Article, from));
            }
            self.article_depth += 1;
            open.article = true;
        }
    }

    /// Reads the page's title and `<base href>` from its head.
    fn read_head(&mut self, head: NodeId) {
        let tree = self.tree;
        for n in tree.children(head) {
            if tree.is_html(n, "title") && self.out.title.is_none() {
                let title = collapsed(&text_below(tree, n));
                self.out.title = (!title.is_empty()).then_some(title);
            } else if tree.is_html(n, "base")
                && let Some(href) = tree.attr(n, "href")
            {
                self.links.set_base(href);
            }
        }
    }

    /// What holds blocks now.
    fn top(&self) -> &Nesting {
        &self.flow.nestings[self.flow.nestings.len() - 1]
    }

    /// Opens `next` around the blocks to come; past the deepest, the same as
    /// now.
    fn push_nesting(&mut self, open: &mut Open, next: Nesting) {
        let next = if self.flow.nestings.len() > MAX_LEVELS {
            self.top().clone()
        } else {
            next
        };
        self.flow.nestings.push(next);
        open.nesting = true;
    }

    /// Starts a block: the line before it ends, and a blank line is asked
    /// before it (and after, on leaving) when it has a margin.
    fn begin_block(&mut self, open: &mut Open, margin: bool) {
        self.end_line();
        self.hint = self.tree.line(open.node);
        open.block = true;
        if margin {
            self.flow.margin = true;
            open.margin = true;
        }
    }

    /// Enters a list item: its marker waits for its first block.
    fn enter_item(&mut self, open: &mut Open) {
        self.begin_block(open, false);
        self.settle_item();
        let (depth, mut marker) = match self.flow.lists.last_mut() {
            Some(list) => (list.depth, list.marker(self.tree, open.node)),
            None => (0, Marker::Bullet),
        };
        // A task's box stands in place of its bullet or number, as GitHub
        // shows it.
        self.task_box = None;
        if let Some((input, ticked)) = lists::task_box(self.tree, open.node) {
            self.task_box = Some(input);
            marker = Marker::Text(if ticked { "[x]" } else { "[ ]" }.into());
        }
        let outer = self.top().clone();
        let inner = outer.item(&marker);
        self.push_nesting(open, inner);
        self.flow.item = Some(Pending {
            depth,
            marker,
            outer,
            at: self.flow.nestings.len(),
        });
        open.item = true;
    }

    /// An item whose marker still waits shows it alone on its line.
    fn settle_item(&mut self) {
        if let Some(item) = self.flow.item.take() {
            let part = Part::Item {
                depth: item.depth,
                marker: item.marker,
            };
            self.emit(
                part,
                StyledLine::default(),
                Vec::new(),
                &item.outer,
                self.hint,
            );
        }
    }

    /// Text node `n`.
    fn text(&mut self, n: NodeId) {
        let tree = self.tree;
        let text = tree.text(n).unwrap_or("");
        let end = tree.line(n);
        if self.flow.pre > 0 {
            let newlines =
                memchr::memchr_iter(b'\n', text.as_bytes()).count() as u32;
            for (k, piece) in text.split('\n').enumerate() {
                if self.out.over {
                    return;
                }
                if k > 0 {
                    self.code_line();
                }
                self.flow
                    .line
                    .at_line(end.saturating_sub(newlines - k as u32).max(1));
                let ink = ink(self.look, self.looks, &self.link_stack);
                self.flow.line.push_kept(piece, ink);
            }
            return;
        }
        if text.bytes().any(|b| !is_space(b)) {
            self.flow.line.at_line(first_line(end, text));
        }
        let ink = ink(self.look, self.looks, &self.link_stack);
        self.flow.line.push_text(text, ink);
    }

    /// Puts `text` (a form's control, a quote mark) in the line as it is, in
    /// the look now and `look`.
    fn put(&mut self, n: NodeId, text: &str, look: Look) {
        self.flow.line.at_line(self.tree.line(n));
        let ink = ink(self.look.with(look), self.looks, &self.link_stack);
        self.flow.line.push_kept(text, ink);
    }

    /// A `br`: the line ends (an empty one when nothing came since the last);
    /// in a heading it is a space, in preformatted text a line end.
    fn line_break(&mut self, n: NodeId) {
        if self.flow.pre > 0 {
            self.code_line();
        } else if let Shape::Heading(_) = self.flow.shape {
            let ink = ink(self.look, self.looks, &self.link_stack);
            self.flow.line.push_text(" ", ink);
        } else if self.flow.line.is_empty() {
            let line = self.tree.line(n).max(self.hint);
            let part = self.part();
            self.place(part, StyledLine::default(), Vec::new(), line);
        } else {
            self.end_line();
        }
    }

    /// What a line of text becomes now.
    fn part(&self) -> Part {
        match self.flow.shape {
            Shape::Paragraph => Part::Paragraph,
            Shape::Heading(level) => Part::Heading { level },
            Shape::Code => Part::Code,
        }
    }

    /// Ends the line being built, when it shows anything.
    fn end_line(&mut self) {
        if let Some((mut line, breaks, at)) = self.flow.line.take() {
            if let Some(tint) = self.tint {
                let mut tinted = StyledLine::default();
                append_under(&mut tinted, &line, tint);
                line = tinted;
            }
            let at = at.map_or(self.hint, |at| at.max(self.hint));
            let part = self.part();
            self.place(part, line, breaks, at);
        }
    }

    /// Ends a line of preformatted text, empty or not.
    fn code_line(&mut self) {
        let (line, breaks, at) = self.flow.line.take_any();
        let at = at.map_or(self.hint, |at| at.max(self.hint));
        self.place(Part::Code, line, breaks, at);
    }

    /// Makes `part` of `line` a block where it stands: as its item's first,
    /// marked, when it is a paragraph right in the item; else after its
    /// item's marker alone.
    fn place(
        &mut self,
        part: Part,
        line: StyledLine,
        breaks: Vec<u32>,
        at: u32,
    ) {
        if self.flow.cell.is_some() {
            self.cell_line(part, line);
            return;
        }
        if let Some(item) = self.flow.item.take() {
            let first = Part::Item {
                depth: item.depth,
                marker: item.marker,
            };
            if part == Part::Paragraph && self.flow.nestings.len() == item.at
            {
                self.emit(first, line, breaks, &item.outer, at);
                return;
            }
            self.emit(
                first,
                StyledLine::default(),
                Vec::new(),
                &item.outer,
                at,
            );
        }
        let nesting = self.top().clone();
        self.emit(part, line, breaks, &nesting, at);
    }

    /// Makes the blocks `part` shows as, held by `nesting`, from source line
    /// `at`, after a blank line when one goes there
    /// ([`space_before`](Lowerer::space_before)).
    fn emit(
        &mut self,
        part: Part,
        line: StyledLine,
        breaks: Vec<u32>,
        nesting: &Nesting,
        at: u32,
    ) {
        self.space_before(&part);
        let mut pieces = cut(line, breaks).into_iter();
        let (mut first, breaks) = pieces.next().unwrap_or_default();
        // Kept as long as the page shows: no room beyond its text.
        first.shrink_to_fit();
        let heading = match &part {
            Part::Heading { level } => Some((*level, title(first.text()))),
            _ => None,
        };
        let mut blocks =
            render(&part, first, nesting, self.looks).into_iter();
        if let Some(first) = blocks.next() {
            let id = BlockId(self.out.blocks.len() as u64);
            self.push(soft(first, breaks), Kind::Numbered, at);
            if let Some((level, title)) = heading {
                self.heading(level, id, title);
            }
        }
        for rule in blocks {
            self.push(rule, Kind::Spacer, at);
        }
        // The rest of a long line, its later parts, under its first as a
        // paragraph goes on (an item's under its text).
        let (rest, nesting) = match &part {
            Part::Code => (Part::Code, nesting.clone()),
            Part::Item { marker, .. } => {
                (Part::Paragraph, nesting.item(marker))
            }
            _ => (Part::Paragraph, nesting.clone()),
        };
        for (mut piece, breaks) in pieces {
            piece.shrink_to_fit();
            if let Some(block) = render(&rest, piece, &nesting, self.looks)
                .into_iter()
                .next()
            {
                self.push(soft(block, breaks), Kind::Continued, at);
            }
        }
        self.flow.last = Some(part);
        self.flow.low = self.flow.nestings.len() - 1;
    }

    /// A blank line before a block of `part`, when one was asked and the look
    /// puts one there, or between two code blocks or two lists the look would
    /// run together.
    fn space_before(&mut self, part: &Part) {
        let lists_left = std::mem::take(&mut self.flow.lists_left);
        let tight = std::mem::take(&mut self.flow.tight);
        let wanted = self.flow.last.as_ref().is_some_and(|last| {
            blank_between(last, part)
                || (*last == Part::Code && *part == Part::Code)
                || (matches!(last, Part::Item { .. })
                    && matches!(part, Part::Item { .. })
                    && lists_left > 0)
        });
        if self.flow.margin && wanted && !tight {
            let low = &self.flow.nestings
                [self.flow.low.min(self.flow.nestings.len() - 1)];
            // One empty line for every one in the same place: they are alike.
            let blank = match &self.spacer {
                Some((nesting, blank)) if nesting == low => Arc::clone(blank),
                _ => {
                    let made = render(
                        &Part::Blank,
                        StyledLine::default(),
                        low,
                        self.looks,
                    );
                    let blank =
                        Arc::new(made.into_iter().next().unwrap_or_else(
                            || Block::Line(StyledLine::default()),
                        ));
                    self.spacer = Some((low.clone(), Arc::clone(&blank)));
                    blank
                }
            };
            let held = self.out.lines.last().copied().unwrap_or(1);
            self.push_shared(blank, Kind::Spacer, held);
        }
        self.flow.margin = false;
    }

    /// What goes before every row of a block held as blocks are now: a
    /// quote's bar, a list's indent.
    fn lead_now(&self) -> Lead {
        let blank = render(
            &Part::Blank,
            StyledLine::default(),
            self.top(),
            self.looks,
        );
        blank
            .first()
            .formed()
            .map(|formed| formed.lead().clone())
            .unwrap_or_default()
    }

    /// In a table's cell: `part` of `line` as a line of the cell's text, an
    /// item's marker or a quote's bar before it and its look on it; a rule
    /// shows nothing.
    fn cell_line(&mut self, part: Part, line: StyledLine) {
        if let Some(item) = self.flow.item.take() {
            let first = Part::Item {
                depth: item.depth,
                marker: item.marker,
            };
            if part == Part::Paragraph && self.flow.nestings.len() == item.at
            {
                self.cell_push(&first, line, &item.outer);
                return;
            }
            self.cell_push(&first, StyledLine::default(), &item.outer);
        }
        let nesting = self.top().clone();
        self.cell_push(&part, line, &nesting);
    }

    /// Adds to the cell's text the line `part` of `line` shows as, its first
    /// lead before it.
    fn cell_push(
        &mut self,
        part: &Part,
        line: StyledLine,
        nesting: &Nesting,
    ) {
        let Some(block) =
            render(part, line, nesting, self.looks).into_iter().next()
        else {
            return;
        };
        let mut shown = StyledLine::default();
        let text = match &block {
            Block::Line(line) => line,
            Block::Formed(formed)
                if !matches!(formed.form(), Form::Rule { .. }) =>
            {
                for g in formed.lead().row(0, 0) {
                    shown.push(g.symbol, g.style);
                }
                formed.line()
            }
            _ => return,
        };
        append(&mut shown, text);
        if let Some(cell) = &mut self.flow.cell {
            cell.push(shown);
        }
    }

    fn push(&mut self, block: Block, kind: Kind, line: u32) {
        let own = size_of::<Block>()
            + 2 * size_of::<usize>()
            + match &block {
                Block::Line(line) => line.heap_bytes(),
                Block::Formed(formed) => formed.heap_bytes(),
                Block::TableRow(row) => row.heap_bytes(),
                _ => 0,
            };
        self.hold(own);
        self.push_shared(Arc::new(block), kind, line);
    }

    /// A heading of `level` titled `title`, its first block `id`, among the
    /// page's headings (one showing nothing is none).
    fn heading(&mut self, level: u8, id: BlockId, title: Box<str>) {
        if title.is_empty() || self.out.over {
            return;
        }
        self.hold(size_of::<Heading>() + title.len());
        self.out.headings.push(Heading {
            level,
            at: HeadingAt::Text(Anchor::start(id)),
            title,
        });
    }

    /// Counts `bytes` more held, giving the page up once they pass its room.
    fn hold(&mut self, bytes: usize) {
        self.held = self.held.saturating_add(bytes);
        if self.held > self.room {
            self.out.over = true;
        }
    }

    /// Counts `bytes` no longer held.
    fn let_go(&mut self, bytes: usize) {
        self.held = self.held.saturating_sub(bytes);
    }

    fn push_shared(&mut self, block: Arc<Block>, kind: Kind, line: u32) {
        self.hold(PER_BLOCK);
        if self.unwanted.is_some_and(|unwanted| unwanted()) {
            self.out.over = true;
        }
        if self.out.over {
            return;
        }
        self.out.blocks.push(block);
        self.out.kinds.push(kind);
        self.out.lines.push(line.max(1));
    }

    /// A `pre` naming a language, highlighted while the page's budget lasts:
    /// its lines as code blocks. Whether it was.
    fn highlighted(&mut self, pre: NodeId) -> bool {
        let tree = self.tree;
        if self.flow.pre > 0 || self.code_left == 0 {
            return false;
        }
        let Some(language) = language(tree, pre) else {
            return false;
        };
        let code = text_below(tree, pre);
        if code.len() > self.code_left {
            // Past the budget, code shows in the code look.
            self.code_left = 0;
            return false;
        }
        let theme = self.theme;
        let highlighter = self
            .highlighter
            .get_or_insert_with(|| Highlighter::new(theme));
        let Some(lines) =
            highlighter.as_ref().and_then(|h| h.lines(&language, &code))
        else {
            return false;
        };
        self.code_left -= code.len();
        let first = first_text_line(tree, pre);
        for (k, line) in lines.into_iter().enumerate() {
            self.place(Part::Code, line, Vec::new(), first + k as u32);
        }
        true
    }

    /// Embedded content few can't play: one dim line, linked to its source.
    fn embedded(&mut self, n: NodeId, kind: &str) {
        let tree = self.tree;
        self.end_line();
        if kind == "video" && self.flow.cell.is_none() {
            self.poster(n);
        }
        let src = embedded::source(tree, n, kind);
        let shown = embedded::line(tree, n, kind, src.as_deref());
        let target = src.as_deref().and_then(|s| self.links.target(s));
        let mut line = StyledLine::default();
        match target {
            Some(target) => line.push_linked(&shown, self.looks.dim, &target),
            None => line.push(&shown, self.looks.dim),
        }
        self.place(
            Part::Paragraph,
            line,
            Vec::new(),
            tree.line(n).max(self.hint),
        );
    }
}

/// A heading's title from its text: trimmed, its first [`MOST_TITLE`] bytes
/// at most.
fn title(text: &str) -> Box<str> {
    let text = text.trim();
    text[..text.floor_char_boundary(MOST_TITLE)]
        .trim_end()
        .into()
}

/// The first line text below `n` shows on, `n`'s own at least.
fn first_text_line(tree: &Tree, n: NodeId) -> u32 {
    let mut first = None;
    forms::each_below(tree, n, |t| {
        if first.is_none()
            && let Some(text) = tree.text(t)
        {
            let newlines =
                memchr::memchr_iter(b'\n', text.as_bytes()).count() as u32;
            first = Some(tree.line(t).saturating_sub(newlines));
        }
    });
    first.unwrap_or(0).max(tree.line(n)).max(1)
}

/// `block` breaking at `breaks` too, where it wraps at words.
fn soft(block: Block, breaks: Vec<u32>) -> Block {
    if breaks.is_empty() {
        return block;
    }
    match block {
        Block::Formed(formed) => {
            Block::Formed(Box::new(formed.with_soft_breaks(breaks)))
        }
        Block::Line(line) => Block::Formed(Box::new(
            FormedLine::new(line, Lead::default()).with_soft_breaks(breaks),
        )),
        other => other,
    }
}

/// Appends `from`'s text to `out`, each piece in its style and link.
fn append(out: &mut StyledLine, from: &StyledLine) {
    append_under(out, from, Style::new());
}

/// Appends `from`'s text to `out`, each piece in its link and its style over
/// `under`.
fn append_under(out: &mut StyledLine, from: &StyledLine, under: Style) {
    for span in from.spans() {
        let text =
            &from.text()[span.range.start as usize..span.range.end as usize];
        let style = under.patch(span.style);
        match span.extras.link.and_then(|link| from.link_target(link)) {
            Some(target) => out.push_linked(text, style, target),
            None => out.push_with(
                text,
                style,
                Extras {
                    link: None,
                    ..span.extras
                },
            ),
        }
    }
}

/// `line` with its soft breaks in pieces of at most [`MOST_TEXT`] bytes, each
/// cut after the last space within its second half, else at a character's
/// start; each piece knows where it stands in the line, and its soft breaks
/// counted from its own start.
fn cut(line: StyledLine, breaks: Vec<u32>) -> Vec<(StyledLine, Vec<u32>)> {
    let text = line.text();
    if text.len() <= MOST_TEXT {
        return vec![(line, breaks)];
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
                None => piece.push_with(
                    &text[from..to],
                    span.style,
                    Extras {
                        link: None,
                        ..span.extras
                    },
                ),
            }
        }
        piece.set_cuts(Cuts {
            before: start > 0,
            after: end < text.len(),
        });
        let own = breaks
            .iter()
            .filter(|&&at| {
                (start..end).contains(&(at as usize)) && at as usize > start
            })
            .map(|&at| at - start as u32)
            .collect();
        pieces.push((piece, own));
        start = end;
    }
    pieces
}
