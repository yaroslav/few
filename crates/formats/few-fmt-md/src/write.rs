//! Markdown written as an HTML page that few's HTML pipeline shows, with a
//! line table: for every line of the page, the markdown line its first
//! character came from.
//!
//! The page holds only `\n` line ends (html5ever counts a `\r` as one),
//! starts every block at the start of a line, and puts each piece of text on
//! lines that follow its source's, so the lines html5ever counts are the
//! lines the table holds.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;

use few_fmt_html::{MAX_PAGE_BYTES, TooLarge};
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, CowStr, Event, LinkType,
    Options, Parser, Tag, TagEnd,
};

use crate::emoji::emojified;
use crate::front;
pub(crate) use crate::nesting::capped;

/// A markdown document written as an HTML page, with where each of the page's
/// lines came from in the markdown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WrittenPage {
    /// The page: UTF-8 HTML with only `\n` line ends.
    pub html: String,
    /// For each line of `html`, the 1-based line of the markdown its first
    /// character came from (lines counted at `\n`, as few's source view
    /// counts them).
    pub lines: Vec<u32>,
    /// The front matter's `title`, when it is a string.
    pub title: Option<String>,
}

/// The most lists, items and quotes the page nests: past it a container's
/// tags are left out and what it holds goes in the deepest one written. The
/// preview stops indenting long before, and the page of `- - - - …` stays the
/// size of the markdown.
pub const MAX_NESTING: usize = 32;

/// The most writing a page holds: the markdown, the parser's tree of it and
/// the page, a page's preview's gigabyte.
const MEMORY: u64 = 1 << 30;

/// What the parser's tree holds at most for each character that may start a
/// piece of it. Measured, the tree takes about 100 bytes for each, at most
/// about 200 (a `$` of `$a$`).
const TREE_BYTES: u64 = 256;

/// What writing `markdown` as a page holds at most, planned before it is
/// parsed: the markdown, the page (at most [`MAX_PAGE_BYTES`]), its copy with
/// the nesting past the cap written as text (see [`capped`]; twice it at
/// most, a `>` alone taking a byte more) and the parser's tree, which keeps
/// every piece of the document at once: [`TREE_BYTES`] for each character
/// that may start one (markup, a line end, a list's marker).
fn planned(markdown: &str) -> u64 {
    let bytes = markdown.as_bytes();
    let mut marks = 0u64;
    for (i, &b) in bytes.iter().enumerate() {
        marks += match b {
            b'*' | b'_' | b'[' | b']' | b'(' | b'!' | b'<' | b'>' | b'`'
            | b'|' | b'~' | b'$' | b'\\' | b'&' | b'#' | b'\n' => 1,
            // A list's marker opens a list and an item.
            b'.' | b')' if i > 0 && bytes[i - 1].is_ascii_digit() => 2,
            b'-' | b'+' if matches!(bytes.get(i + 1), Some(b' ' | b'\t')) => {
                2
            }
            _ => 0,
        };
    }
    let len = bytes.len() as u64;
    len + 2 * len + MAX_PAGE_BYTES + marks * TREE_BYTES
}

/// Whether writing `markdown` as a page would hold at most a page's preview's
/// gigabyte, as planned before it is parsed: whether its parser's tree may be
/// made.
pub(crate) fn fits(markdown: &str) -> bool {
    planned(markdown) <= MEMORY
}

/// GitHub's flavour: tables, strikethrough, task lists, footnotes, callouts
/// and math. No metadata blocks (front matter is found at the top only, by
/// few), no heading attributes, smart punctuation, wikilinks, definition
/// lists, super- or subscripts: GitHub shows them as written.
pub(crate) fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
        | Options::ENABLE_MATH
}

/// `markdown` (a file's text, decoded) written as a page.
///
/// # Errors
///
/// [`TooLarge`] before anything is parsed when writing the page would hold
/// more than a gigabyte (markup so dense that the parser's tree would), and
/// as soon as the page passes [`MAX_PAGE_BYTES`], the most that few shows as
/// a page.
pub fn write_page(markdown: &str) -> Result<WrittenPage, TooLarge> {
    if !fits(markdown) {
        return Err(TooLarge);
    }
    let found = front::find(markdown);
    let body = found.as_ref().map_or(0, |found| found.body);
    // What the parser reads: the body with the nesting past the cap written
    // as text, its lines the markdown's, one for one, and the front matter as
    // it is.
    let text = match capped(&markdown[body..]) {
        Cow::Borrowed(_) => Cow::Borrowed(markdown),
        Cow::Owned(capped) => {
            Cow::Owned(format!("{}{capped}", &markdown[..body]))
        }
    };
    let markdown = &*text;
    // The parser reads the document's blocks at once, into a tree that holds
    // most at its peak: before the page is made room for, so the two peaks
    // never meet.
    let parser =
        Parser::new_ext(&markdown[body..], options()).into_offset_iter();
    let mut w = Writer::new(markdown);
    let mut title = None;
    if let Some(found) = found {
        match front::table(markdown, &found) {
            // Front matter holding nothing shows nothing.
            Some(table) if table.columns.is_empty() => {}
            Some(table) => {
                w.front_table(&table, found.block.end);
                title = table.title;
            }
            None => w.front_text(found.block),
        }
    }
    let shift = |r: Range<usize>| r.start + body..r.end + body;
    let mut ahead = Ahead {
        events: parser,
        held: VecDeque::new(),
    };
    while let Some((event, range)) = ahead.next() {
        let range = shift(range);
        // Display math alone in its paragraph is a block of its own.
        if matches!(event, Event::Start(Tag::Paragraph))
            && let (
                Some((Event::DisplayMath(_), _)),
                Some((Event::End(TagEnd::Paragraph), _)),
            ) = ahead.two()
            && let Some((Event::DisplayMath(math), at)) = ahead.next()
        {
            ahead.next();
            w.display_math(range.start, &math, shift(at));
        } else {
            w.event(event, range);
        }
        if w.over {
            return Err(TooLarge);
        }
    }
    let page = w.finish();
    if page.html.len() as u64 > MAX_PAGE_BYTES {
        return Err(TooLarge);
    }
    Ok(WrittenPage { title, ..page })
}

/// Events, with two of them looked at before they are taken.
struct Ahead<I: Iterator> {
    events: I,
    held: VecDeque<I::Item>,
}

impl<I: Iterator> Ahead<I> {
    fn next(&mut self) -> Option<I::Item> {
        self.held.pop_front().or_else(|| self.events.next())
    }

    /// The next two events, still to be taken.
    fn two(&mut self) -> (Option<&I::Item>, Option<&I::Item>) {
        while self.held.len() < 2 {
            match self.events.next() {
                Some(event) => self.held.push_back(event),
                None => break,
            }
        }
        (self.held.front(), self.held.get(1))
    }
}

/// HTML written so far, and the markdown line of each of its lines.
#[derive(Debug)]
struct Sink {
    html: String,
    lines: Vec<u32>,
    /// The page is at the start of a line, which has no line of the markdown
    /// yet.
    fresh: bool,
}

impl Default for Sink {
    fn default() -> Sink {
        Sink {
            html: String::new(),
            lines: Vec::new(),
            fresh: true,
        }
    }
}

/// The line of a byte of the markdown, counted from the last one asked for.
#[derive(Debug)]
struct Cursor<'a> {
    text: &'a [u8],
    at: usize,
    line: u32,
}

impl Cursor<'_> {
    fn line_of(&mut self, byte: usize) -> u32 {
        let byte = byte.min(self.text.len());
        let count =
            |bytes: &[u8]| memchr::memchr_iter(b'\n', bytes).count() as u32;
        if byte >= self.at {
            self.line += count(&self.text[self.at..byte]);
        } else {
            self.line -= count(&self.text[byte..self.at]);
        }
        self.at = byte;
        self.line
    }
}

/// A code block's start tag, written with its first line.
#[derive(Debug)]
struct Code {
    tag: String,
    written: bool,
}

/// An image whose alternative text is gathered from the events inside it.
#[derive(Debug)]
struct Alt {
    /// Images open inside it, itself included.
    depth: u32,
    text: String,
    src: String,
    title: String,
    at: usize,
}

/// A table's state as its cells are written.
#[derive(Debug, Default)]
struct Table {
    aligns: Vec<Alignment>,
    cell: usize,
    head: bool,
}

/// Footnotes: each label's number, in the order references are met, and each
/// definition written apart, with its own lines.
#[derive(Debug, Default)]
struct Notes {
    numbers: HashMap<String, u32>,
    labels: Vec<String>,
    defined: HashMap<String, Sink>,
    /// The definitions being written, a later one inside the one before (in
    /// its quote or list), each with what it was written beside: the page, or
    /// the note it is in.
    open: Vec<(String, Sink)>,
}

struct Writer<'a> {
    text: &'a str,
    sink: Sink,
    /// The byte of the markdown the next character written comes from.
    at: usize,
    cursor: Cursor<'a>,
    /// Text events met in a row, joined, and where they start and end.
    pending: String,
    pending_at: Range<usize>,
    code: Option<Code>,
    alt: Option<Alt>,
    /// The links open: whether each is an autolink, its text as written.
    links: Vec<bool>,
    table: Table,
    notes: Notes,
    /// The lists, items and quotes open, innermost last: whether each one's
    /// tags were written.
    containers: Vec<bool>,
    /// How many of them were.
    nested: usize,
    /// The bytes written, notes included.
    written: u64,
    /// The page passed [`MAX_PAGE_BYTES`]: nothing more is written.
    over: bool,
}

impl<'a> Writer<'a> {
    fn new(text: &'a str) -> Writer<'a> {
        Writer {
            text,
            sink: Sink {
                html: String::with_capacity(text.len() + text.len() / 4),
                ..Sink::default()
            },
            at: 0,
            cursor: Cursor {
                text: text.as_bytes(),
                at: 0,
                line: 1,
            },
            pending: String::new(),
            pending_at: 0..0,
            code: None,
            alt: None,
            links: Vec::new(),
            table: Table::default(),
            notes: Notes::default(),
            containers: Vec::new(),
            nested: 0,
            written: 0,
            over: false,
        }
    }

    /// Opens a list, item or quote: whether its tags are written
    /// ([`MAX_NESTING`]).
    fn open_container(&mut self) -> bool {
        let written = self.nested < MAX_NESTING;
        self.nested += usize::from(written);
        self.containers.push(written);
        written
    }

    /// Closes the innermost list, item or quote: whether its tags were
    /// written.
    fn close_container(&mut self) -> bool {
        let written = self.containers.pop().unwrap_or(true);
        self.nested -= usize::from(written);
        written
    }

    /// Starts the line being written, when it has no markdown line yet, at
    /// `line`.
    fn mark_line(&mut self, line: u32) {
        if self.sink.fresh {
            self.sink.lines.push(line);
            self.sink.fresh = false;
        }
    }

    /// Starts the line being written at the markdown line of
    /// [`at`](Writer::at).
    fn mark(&mut self) {
        if self.sink.fresh {
            let line = self.cursor.line_of(self.at);
            self.mark_line(line);
        }
    }

    /// Writes `html`, which holds no line end.
    fn put(&mut self, html: &str) {
        if !html.is_empty() && self.room(html.len()) {
            self.mark();
            self.sink.html.push_str(html);
        }
    }

    /// Ends the line being written, empty or not.
    fn newline(&mut self) {
        if self.room(1) {
            self.mark();
            self.sink.html.push('\n');
            self.sink.fresh = true;
        }
    }

    /// Whether `bytes` more keep the page within [`MAX_PAGE_BYTES`]; once
    /// they don't, nothing more is.
    fn room(&mut self, bytes: usize) -> bool {
        self.written += bytes as u64;
        self.over |= self.written > MAX_PAGE_BYTES;
        !self.over
    }

    /// Ends the line being written unless it is empty.
    fn end_line(&mut self) {
        if !self.sink.fresh {
            self.newline();
        }
    }

    /// Starts a block on a line of its own, from markdown byte `start`.
    fn block(&mut self, start: usize) {
        self.end_line();
        self.at = start;
    }

    /// Writes `text` as HTML text: its markup characters escaped, a line end
    /// in it (from a character reference) as one, so it adds no line.
    fn escaped(&mut self, text: &str) {
        let mut from = 0;
        for (i, b) in text.bytes().enumerate() {
            let escape = match b {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'\n' => "&#10;",
                b'\r' => "&#13;",
                _ => continue,
            };
            self.put(&text[from..i]);
            self.put(escape);
            from = i + 1;
        }
        self.put(&text[from..]);
    }

    /// Writes `text` (code, math, raw HTML) on the lines its source is on:
    /// each line end in it is one in the page, a `\n` moving on to the
    /// markdown's next line. Raw HTML keeps its markup, GitHub's tag filter
    /// applied; anything else is escaped.
    fn mapped(&mut self, text: &str, raw: bool) {
        let mut rest = text;
        while let Some(i) = memchr::memchr2(b'\n', b'\r', rest.as_bytes()) {
            let piece = &rest[..i];
            if raw {
                self.filtered(piece);
            } else {
                self.escaped(piece);
            }
            let bytes = rest.as_bytes();
            let crlf = bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n');
            self.newline();
            if bytes[i] == b'\n' || crlf {
                let source = &self.text.as_bytes()[self.at..];
                self.at += memchr::memchr(b'\n', source)
                    .map_or(source.len(), |j| j + 1);
            }
            rest = &rest[i + if crlf { 2 } else { 1 }..];
        }
        if raw {
            self.filtered(rest);
        } else {
            self.escaped(rest);
        }
    }

    /// Writes raw HTML with GitHub's tag filter: the `<` of a tag that would
    /// take the text after it as its own (`<plaintext>`, `<textarea>`,
    /// `<script>` and the like) written `&lt;`, so the tag shows as text.
    fn filtered(&mut self, html: &str) {
        let mut from = 0;
        for lt in memchr::memchr_iter(b'<', html.as_bytes()) {
            if is_filtered(&html.as_bytes()[lt..]) {
                self.put(&html[from..lt]);
                self.put("&lt;");
                from = lt + 1;
            }
        }
        self.put(&html[from..]);
    }

    /// Writes the text events met in a row, joined (a shortcode may be split
    /// among them).
    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        if let Some(alt) = &mut self.alt {
            alt.text.push_str(&emojified(&pending));
        } else {
            self.at = self.pending_at.start;
            if self.links.last() == Some(&true) {
                self.escaped(&pending);
            } else {
                self.escaped(&emojified(&pending));
            }
            self.at = self.pending_at.end;
        }
        self.pending = pending;
        self.pending.clear();
    }

    /// Front matter as a table on the line of its first key: the keys across
    /// the top as its header, the values in one row under them. The markdown
    /// goes on from `end`.
    fn front_table(&mut self, table: &front::Table, end: usize) {
        self.at = table.columns.first().map_or(0, |c| c.at);
        self.put("<table>");
        self.newline();
        self.put("<thead><tr>");
        for column in &table.columns {
            self.put("<th>");
            self.escaped(&column.key);
            self.put("</th>");
        }
        self.put("</tr></thead>");
        self.newline();
        self.put("<tr>");
        for column in &table.columns {
            self.put("<td>");
            for (i, line) in column.lines.iter().enumerate() {
                if i > 0 {
                    self.put("<br>");
                }
                self.escaped(line);
            }
            self.put("</td>");
        }
        self.put("</tr>");
        self.newline();
        self.put("</table>");
        self.newline();
        self.at = end;
    }

    /// Front matter shown as its text, in the code look.
    fn front_text(&mut self, block: Range<usize>) {
        let text = self.text;
        self.at = block.start;
        self.put("<pre><code>");
        self.mapped(&text[block.clone()], false);
        self.put("</code></pre>");
        self.newline();
        self.at = block.end;
    }

    /// Display math alone in a paragraph starting at `start`: a code block of
    /// its lines, highlighted as LaTeX.
    fn display_math(
        &mut self,
        start: usize,
        math: &str,
        range: Range<usize>,
    ) {
        self.block(start);
        self.at = range.start;
        // Its lines from the first that holds any, on that line.
        let mut math = math;
        while let Some(rest) = math.strip_prefix(['\n', '\r']) {
            if math.starts_with('\n') {
                let source = &self.text.as_bytes()[self.at..];
                self.at += memchr::memchr(b'\n', source)
                    .map_or(source.len(), |j| j + 1);
            }
            math = rest;
        }
        let math = math.trim_end_matches(['\n', '\r']);
        self.put("<pre><code class=\"language-latex\">");
        self.mapped(math, false);
        self.put("</code></pre>");
        self.newline();
    }

    fn event(&mut self, event: Event<'_>, range: Range<usize>) {
        if let Event::Text(text) = event {
            self.text_event(text, range);
            return;
        }
        self.flush();
        match event {
            Event::Start(tag) => self.start(tag, range),
            Event::End(tag) => self.end(tag),
            Event::Code(code)
            | Event::InlineMath(code)
            | Event::DisplayMath(code) => {
                if let Some(alt) = &mut self.alt {
                    alt.text.push_str(&code);
                } else {
                    self.at = range.start;
                    self.put("<code>");
                    self.escaped(&code);
                    self.put("</code>");
                }
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                if self.alt.is_none() {
                    self.at = range.start;
                    self.mapped(&html, true);
                }
            }
            Event::FootnoteReference(label) => {
                if self.alt.is_none() {
                    let n = self.note_number(&label);
                    self.at = range.start;
                    self.put(&format!("<sup>[{n}]</sup>"));
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(alt) = &mut self.alt {
                    alt.text.push(' ');
                } else {
                    if matches!(event, Event::HardBreak) {
                        self.put("<br>");
                    }
                    self.newline();
                    self.at = range.end;
                }
            }
            Event::Rule => {
                self.block(range.start);
                self.put("<hr>");
                self.newline();
            }
            Event::TaskListMarker(ticked) => {
                self.at = range.start;
                self.put(if ticked {
                    "<input type=\"checkbox\" disabled checked>"
                } else {
                    "<input type=\"checkbox\" disabled>"
                });
            }
            Event::Text(_) => {}
        }
    }

    fn text_event(&mut self, text: CowStr<'_>, range: Range<usize>) {
        if let Some(code) = &mut self.code {
            // A code block's lines, its start tag on its first.
            if !code.written {
                code.written = true;
                let tag = std::mem::take(&mut code.tag);
                self.at = range.start;
                self.put(&tag);
            }
            self.at = range.start;
            self.mapped(&text, false);
            return;
        }
        if self.pending.is_empty() {
            self.pending_at = range;
        } else {
            self.pending_at.end = range.end;
        }
        self.pending.push_str(&text);
    }

    fn start(&mut self, tag: Tag<'_>, range: Range<usize>) {
        if self.alt.is_some() {
            // Inside an image's text only its words count.
            match tag {
                Tag::Image { .. } => {
                    if let Some(alt) = &mut self.alt {
                        alt.depth += 1;
                    }
                }
                Tag::Link { .. } => self.links.push(false),
                _ => {}
            }
            return;
        }
        if matches!(tag, Tag::BlockQuote(_) | Tag::List(_) | Tag::Item)
            && !self.open_container()
        {
            // Past the deepest, what it holds goes in the deepest written.
            self.block(range.start);
            return;
        }
        match tag {
            Tag::Paragraph => {
                self.block(range.start);
                self.put("<p>");
            }
            Tag::Heading { level, .. } => {
                self.block(range.start);
                self.put(&format!("<h{}>", level as u8));
            }
            Tag::BlockQuote(None) => {
                self.block(range.start);
                self.put("<blockquote>");
                self.newline();
            }
            Tag::BlockQuote(Some(kind)) => {
                self.block(range.start);
                let (class, name) = callout(kind);
                self.put(&format!(
                    "<div class=\"markdown-alert markdown-alert-{class}\">"
                ));
                self.newline();
                self.put(&format!(
                    "<p class=\"markdown-alert-title\">{name}</p>"
                ));
                self.newline();
            }
            Tag::CodeBlock(kind) => {
                self.block(range.start);
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info
                        .split(|c: char| c.is_ascii_whitespace() || c == ',')
                        .next()
                        .unwrap_or(""),
                    CodeBlockKind::Indented => "",
                };
                let tag = match language {
                    "" => "<pre><code>".to_owned(),
                    // GitHub's math fence is LaTeX.
                    "math" => {
                        "<pre><code class=\"language-latex\">".to_owned()
                    }
                    language => {
                        let mut tag =
                            "<pre><code class=\"language-".to_owned();
                        attribute(&mut tag, language);
                        tag.push_str("\">");
                        tag
                    }
                };
                self.code = Some(Code {
                    tag,
                    written: false,
                });
            }
            Tag::HtmlBlock => self.block(range.start),
            Tag::List(first) => {
                self.block(range.start);
                match first {
                    Some(1) => self.put("<ol>"),
                    Some(n) => self.put(&format!("<ol start=\"{n}\">")),
                    None => self.put("<ul>"),
                }
                self.newline();
            }
            Tag::Item => {
                self.block(range.start);
                self.put("<li>");
            }
            Tag::FootnoteDefinition(label) => {
                let beside = std::mem::take(&mut self.sink);
                self.notes.open.push((label.into_string(), beside));
                self.at = range.start;
            }
            Tag::Table(aligns) => {
                self.block(range.start);
                self.table = Table {
                    aligns,
                    cell: 0,
                    head: false,
                };
                self.put("<table>");
                self.newline();
            }
            Tag::TableHead => {
                self.block(range.start);
                self.table.head = true;
                self.table.cell = 0;
                self.put("<thead><tr>");
            }
            Tag::TableRow => {
                self.block(range.start);
                self.table.cell = 0;
                self.put("<tr>");
            }
            Tag::TableCell => {
                self.at = range.start;
                let name = if self.table.head { "th" } else { "td" };
                let align = match self.table.aligns.get(self.table.cell) {
                    Some(Alignment::Left) => " align=\"left\"",
                    Some(Alignment::Center) => " align=\"center\"",
                    Some(Alignment::Right) => " align=\"right\"",
                    _ => "",
                };
                self.put(&format!("<{name}{align}>"));
            }
            Tag::Emphasis => self.put("<em>"),
            Tag::Strong => self.put("<strong>"),
            Tag::Strikethrough => self.put("<del>"),
            Tag::Superscript => self.put("<sup>"),
            Tag::Subscript => self.put("<sub>"),
            Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            } => {
                let mut tag = "<a href=\"".to_owned();
                if link_type == LinkType::Email {
                    tag.push_str("mailto:");
                }
                attribute(&mut tag, &dest_url);
                tag.push('"');
                if !title.is_empty() {
                    tag.push_str(" title=\"");
                    attribute(&mut tag, &title);
                    tag.push('"');
                }
                tag.push('>');
                self.at = range.start;
                self.put(&tag);
                self.links.push(matches!(
                    link_type,
                    LinkType::Autolink | LinkType::Email
                ));
            }
            Tag::Image {
                dest_url, title, ..
            } => {
                self.alt = Some(Alt {
                    depth: 1,
                    text: String::new(),
                    src: dest_url.into_string(),
                    title: title.into_string(),
                    at: range.start,
                });
            }
            Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::MetadataBlock(_) => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        if let Some(alt) = &mut self.alt {
            match tag {
                TagEnd::Image => {
                    alt.depth -= 1;
                    if alt.depth == 0 {
                        self.image();
                    }
                }
                TagEnd::Link => {
                    self.links.pop();
                }
                _ => {}
            }
            return;
        }
        if matches!(
            tag,
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item
        ) && !self.close_container()
        {
            self.end_line();
            return;
        }
        match tag {
            TagEnd::Paragraph => {
                self.put("</p>");
                self.newline();
            }
            TagEnd::Heading(level) => {
                self.put(&format!("</h{}>", level as u8));
                self.newline();
            }
            TagEnd::BlockQuote(kind) => {
                self.end_line();
                self.put(if kind.is_some() {
                    "</div>"
                } else {
                    "</blockquote>"
                });
                self.newline();
            }
            TagEnd::CodeBlock => {
                if let Some(code) = self.code.take()
                    && !code.written
                {
                    self.put(&code.tag);
                }
                self.put("</code></pre>");
                self.newline();
            }
            TagEnd::HtmlBlock => self.end_line(),
            TagEnd::List(ordered) => {
                self.end_line();
                self.put(if ordered { "</ol>" } else { "</ul>" });
                self.newline();
            }
            TagEnd::Item => {
                self.put("</li>");
                self.newline();
            }
            TagEnd::FootnoteDefinition => {
                self.end_line();
                if let Some((label, beside)) = self.notes.open.pop() {
                    let note = std::mem::replace(&mut self.sink, beside);
                    // The first definition of a label is its note.
                    self.notes.defined.entry(label).or_insert(note);
                }
            }
            TagEnd::Table => {
                self.end_line();
                self.put("</table>");
                self.newline();
            }
            TagEnd::TableHead => {
                self.put("</tr></thead>");
                self.newline();
                self.table.head = false;
            }
            TagEnd::TableRow => {
                self.put("</tr>");
                self.newline();
            }
            TagEnd::TableCell => {
                self.put(if self.table.head { "</th>" } else { "</td>" });
                self.table.cell += 1;
            }
            TagEnd::Emphasis => self.put("</em>"),
            TagEnd::Strong => self.put("</strong>"),
            TagEnd::Strikethrough => self.put("</del>"),
            TagEnd::Superscript => self.put("</sup>"),
            TagEnd::Subscript => self.put("</sub>"),
            TagEnd::Link => {
                self.links.pop();
                self.put("</a>");
            }
            TagEnd::Image
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::MetadataBlock(_) => {}
        }
    }

    /// The image whose alternative text was gathered.
    fn image(&mut self) {
        let Some(alt) = self.alt.take() else {
            return;
        };
        let mut tag = "<img src=\"".to_owned();
        attribute(&mut tag, &alt.src);
        tag.push_str("\" alt=\"");
        attribute(&mut tag, &alt.text);
        tag.push('"');
        if !alt.title.is_empty() {
            tag.push_str(" title=\"");
            attribute(&mut tag, &alt.title);
            tag.push('"');
        }
        tag.push('>');
        self.at = alt.at;
        self.put(&tag);
    }

    /// The number of footnote `label`: given by the first reference to it.
    fn note_number(&mut self, label: &str) -> u32 {
        if let Some(&n) = self.notes.numbers.get(label) {
            return n;
        }
        self.notes.labels.push(label.to_owned());
        let n = self.notes.labels.len() as u32;
        self.notes.numbers.insert(label.to_owned(), n);
        n
    }

    /// The page, the notes referenced at its end under a rule, in number
    /// order.
    fn finish(mut self) -> WrittenPage {
        self.flush();
        // A definition left open: the page is what the first was written
        // beside.
        if let Some((_, beside)) = self.notes.open.drain(..).next() {
            self.sink = beside;
        }
        let labels = std::mem::take(&mut self.notes.labels);
        if !labels.is_empty() {
            let mut notes: Vec<Option<Sink>> = labels
                .iter()
                .map(|label| self.notes.defined.remove(label))
                .collect();
            // The rule and the list on the line of the first note.
            let first = notes
                .iter()
                .flatten()
                .find_map(|note| note.lines.first().copied())
                .unwrap_or_else(|| self.cursor.line_of(self.at));
            self.end_line();
            for opening in ["<hr>", "<ol>"] {
                self.mark_line(first);
                self.put(opening);
                self.newline();
            }
            for note in notes.iter_mut() {
                let note = note.take().unwrap_or_default();
                let line = note.lines.first().copied().unwrap_or(first);
                self.mark_line(line);
                self.put("<li>");
                self.newline();
                self.sink.html.push_str(&note.html);
                self.sink.lines.extend_from_slice(&note.lines);
                self.sink.fresh = note.fresh;
                self.end_line();
                self.put("</li>");
                self.newline();
            }
            self.put("</ol>");
            self.newline();
        }
        // Held as long as the page is lowered: no room beyond it.
        self.sink.html.shrink_to_fit();
        self.sink.lines.shrink_to_fit();
        WrittenPage {
            html: self.sink.html,
            lines: self.sink.lines,
            title: None,
        }
    }
}

/// A callout's class and the name its title shows.
fn callout(kind: BlockQuoteKind) -> (&'static str, &'static str) {
    match kind {
        BlockQuoteKind::Note => ("note", "Note"),
        BlockQuoteKind::Tip => ("tip", "Tip"),
        BlockQuoteKind::Important => ("important", "Important"),
        BlockQuoteKind::Warning => ("warning", "Warning"),
        BlockQuoteKind::Caution => ("caution", "Caution"),
    }
}

/// Appends `value` to `tag` as an attribute's value in double quotes is
/// written.
fn attribute(tag: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => tag.push_str("&amp;"),
            '<' => tag.push_str("&lt;"),
            '>' => tag.push_str("&gt;"),
            '"' => tag.push_str("&quot;"),
            '\n' => tag.push_str("&#10;"),
            '\r' => tag.push_str("&#13;"),
            c => tag.push(c),
        }
    }
}

/// Tags GitHub's filter leaves as text: each would take what follows it as
/// its own text.
const FILTERED: [&str; 9] = [
    "title",
    "textarea",
    "style",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "script",
    "plaintext",
];

/// Whether `tag` (from a `<` on) starts or ends a tag the filter leaves as
/// text: its name in any case, then the end of the text, white space, `/` or
/// `>`.
fn is_filtered(tag: &[u8]) -> bool {
    let start = if tag.get(1) == Some(&b'/') { 2 } else { 1 };
    FILTERED.iter().any(|name| {
        let end = start + name.len();
        tag.get(start..end)
            .is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes()))
            && tag.get(end).is_none_or(|&b| {
                b.is_ascii_whitespace() || b == b'/' || b == b'>'
            })
    })
}
