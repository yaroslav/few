//! The two parsers, fed a page a piece at a time, with nothing a page holds
//! lying deeper than [`MAX_DEPTH`].
//!
//! Both parsers scan their stack of open elements on many tags (an HTML block
//! element looks for a `p` to close, an end tag for its element, XML for a
//! namespace), so a page nesting thousands deep would take time quadratic in
//! its depth. Between each parser's tokenizer and its tree builder, every
//! element a token puts deeper than the bound (a start tag's own, the
//! formatting elements HTML opens again, the `p` an end tag makes) is closed
//! with an end tag while the tree builder still holds it, and taken out of
//! the tree, what it holds going up in its place; the page's own end tag for
//! a start tag's element is left out. So what lies deeper goes in the element
//! at the bound, in order, as browsers flatten a page nesting past their own
//! bound; a void element (`br`, `img`) holds nothing and may lie one deeper,
//! and one the tree builder still holds after its end tag stays where it is.
//! Depth is counted in the tree as it is, so it holds however the parsers
//! move elements about.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use encoding_rs::Encoding;
use html5ever::buffer_queue::BufferQueue;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    EndTag, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, TokenizerOpts,
};
use html5ever::tree_builder::{
    Tracer, TreeBuilder, TreeBuilderOpts, TreeSink,
};
use html5ever::{LocalName, QualName, TokenizerResult, local_name};
use xml5ever::tokenizer::{ProcessResult, XmlTokenizer, XmlTokenizerOpts};
use xml5ever::tree_builder::{XmlTreeBuilder, XmlTreeBuilderOpts};

use super::{Sink, Tree};
use crate::decode::{Charset, decode_pieces};

/// The deepest an element holding anything lies in a page's tree (the
/// document's children are 1 deep): what lies deeper goes in its ancestor at
/// this depth. Pages for reading nest far less; past it nothing but
/// indentation would show.
pub const MAX_DEPTH: u16 = 128;

/// `bytes`, in `encoding`, parsed as an HTML page, as browsers parse it with
/// scripting off (`<noscript>` holds markup). Decoded a piece at a time: no
/// decoded copy of the page is held. For a page of at most
/// [`MAX_PAGE_BYTES`](crate::MAX_PAGE_BYTES), which the tree counts in 32-bit
/// offsets.
#[must_use]
pub fn parse_html(bytes: &[u8], encoding: &'static Encoding) -> Tree {
    let opts = TreeBuilderOpts {
        scripting_enabled: false,
        ..TreeBuilderOpts::default()
    };
    let guard = HtmlGuard {
        builder: TreeBuilder::new(Sink::default(), opts),
        left_out: RefCell::default(),
        last_closed: RefCell::default(),
    };
    let tokenizer = Tokenizer::new(guard, TokenizerOpts::default());
    let input = BufferQueue::default();
    let run = |input: &BufferQueue| {
        while !matches!(tokenizer.feed(input), TokenizerResult::Done) {}
    };
    decode_pieces(bytes, encoding, |piece| {
        input.push_back(StrTendril::from_slice(piece));
        run(&input);
    });
    run(&input);
    tokenizer.end();
    tokenizer.sink.builder.sink.finish()
}

/// `bytes`, in `encoding`, parsed as an XHTML page by XML's rules (an empty
/// `<title/>` is empty), fed a line at a time so each element knows its line.
/// For a page of at most [`MAX_PAGE_BYTES`](crate::MAX_PAGE_BYTES).
#[must_use]
pub fn parse_xhtml(bytes: &[u8], encoding: &'static Encoding) -> Tree {
    parse_xml(bytes, encoding, Sink::default())
}

/// `bytes`, a book's package document (its container, its package, its
/// contents), parsed by XML's rules as [`parse_xhtml`] parses a page, keeping
/// every attribute of every element (`full-path`, `media-type`, `idref`,
/// `properties`, `refines`; namespaced ones are read with [`Tree::attr_in`]),
/// in the encoding its byte order mark or XML declaration names, else UTF-8
/// when it is valid UTF-8, else windows-1252. No entity is expanded. For a
/// document of at most [`MAX_PAGE_BYTES`](crate::MAX_PAGE_BYTES).
#[must_use]
pub fn parse_package(bytes: &[u8]) -> Tree {
    let (encoding, _) = Charset::find(bytes);
    parse_xml(bytes, encoding, Sink::keeping_every_attribute())
}

/// `bytes`, in `encoding`, parsed by XML's rules into `sink`, fed a line at a
/// time so each element knows its line.
fn parse_xml(bytes: &[u8], encoding: &'static Encoding, sink: Sink) -> Tree {
    let guard = XmlGuard {
        builder: XmlTreeBuilder::new(sink, XmlTreeBuilderOpts::default()),
        left_out: RefCell::default(),
        last_closed: RefCell::default(),
    };
    let tokenizer = XmlTokenizer::new(guard, XmlTokenizerOpts::default());
    let input = BufferQueue::default();
    let mut line = 1u32;
    decode_pieces(bytes, encoding, |piece| {
        for part in piece.split_inclusive('\n') {
            tokenizer.sink.builder.sink.set_line(line);
            input.push_back(StrTendril::from_slice(part));
            while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
            if part.ends_with('\n') {
                line = line.saturating_add(1);
            }
        }
    });
    tokenizer.end();
    tokenizer.sink.builder.sink.finish()
}

/// Whether HTML's start tag `name` makes an element that stays open for what
/// follows it in the same tokenizer state: neither a void element nor one
/// whose contents the tokenizer reads as text.
fn nests(name: &LocalName) -> bool {
    !matches!(
        *name,
        local_name!("area")
            | local_name!("base")
            | local_name!("br")
            | local_name!("col")
            | local_name!("embed")
            | local_name!("hr")
            | local_name!("img")
            | local_name!("image")
            | local_name!("input")
            | local_name!("keygen")
            | local_name!("link")
            | local_name!("meta")
            | local_name!("param")
            | local_name!("source")
            | local_name!("track")
            | local_name!("wbr")
            | local_name!("script")
            | local_name!("style")
            | local_name!("textarea")
            | local_name!("title")
            | local_name!("xmp")
            | local_name!("iframe")
            | local_name!("noembed")
            | local_name!("noframes")
            | local_name!("plaintext")
    )
}

/// Whether a tree builder holds a node: on its stack of open elements, among
/// its formatting elements, or among the few it points at.
struct Holds {
    node: u32,
    found: Cell<bool>,
}

impl Tracer for Holds {
    type Handle = u32;

    fn trace_handle(&self, node: &u32) {
        if *node == self.node {
            self.found.set(true);
        }
    }
}

/// How many rounds settling the elements a token put too deep takes at most:
/// each round handles what the end tags of the round before made (an end tag
/// for a `p` not open makes one).
const ROUNDS: usize = 4;

/// HTML's tree builder behind a guard against nesting past [`MAX_DEPTH`].
struct HtmlGuard {
    builder: TreeBuilder<u32, Sink>,
    /// The elements start tags put too deep and the guard closed, by name,
    /// whose own end tags are left out.
    left_out: RefCell<HashMap<LocalName, u32>>,
    /// The last element a start tag put too deep, and where the nodes made
    /// stood once it was closed.
    last_closed: RefCell<Option<(LocalName, u32)>>,
}

impl HtmlGuard {
    /// Whether the tree builder holds `node`.
    fn holds(&self, node: u32) -> bool {
        let holds = Holds {
            node,
            found: Cell::new(false),
        };
        self.builder.trace_handles(&holds);
        holds.found.get()
    }

    /// Settles what a token put deeper than [`MAX_DEPTH`] since `mark`: each
    /// element, innermost first, closed with an end tag of its name while the
    /// tree builder holds it, then unwrapped (what it holds going up in its
    /// place). Whether the element the start tag `own` made was closed so.
    fn settle(&self, mark: u32, own: Option<&LocalName>, line: u64) -> bool {
        let sink = &self.builder.sink;
        let mut mark = mark;
        let mut own_closed = false;
        for _ in 0..ROUNDS {
            let deep = sink.too_deep_since(mark);
            if deep.is_empty() {
                break;
            }
            mark = sink.mark();
            for element in deep {
                let name = sink.name_of(element);
                if self.holds(element) {
                    // As the tokenizer would name it: lower case.
                    let close = Tag {
                        kind: EndTag,
                        name: LocalName::from(
                            name.local.to_ascii_lowercase(),
                        ),
                        self_closing: false,
                        had_duplicate_attributes: false,
                        attrs: Vec::new(),
                    };
                    let _ = self.builder.process_token(TagToken(close), line);
                    if self.holds(element) {
                        // Still open: it stays, too deep, rather than leave
                        // what follows it out of the tree.
                        continue;
                    }
                    if !own_closed && own == Some(&name.local) {
                        own_closed = true;
                    }
                }
                sink.unwrap(element);
            }
        }
        own_closed
    }
}

impl TokenSink for HtmlGuard {
    type Handle = u32;

    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<u32> {
        let sink = &self.builder.sink;
        let mark = sink.mark();
        let TagToken(tag) = &token else {
            let result = self.builder.process_token(token, line);
            self.settle(mark, None, line);
            return result;
        };
        match tag.kind {
            EndTag => {
                let mut left_out = self.left_out.borrow_mut();
                if let Some(count) = left_out.get_mut(&tag.name)
                    && *count > 0
                {
                    *count -= 1;
                    return TokenSinkResult::Continue;
                }
                drop(left_out);
                self.last_closed.take();
                let result = self.builder.process_token(token, line);
                self.settle(mark, None, line);
                result
            }
            StartTag => {
                let name = tag.name.clone();
                // The same start tag right after one closed for lying too
                // deep, nothing made since: it would lie as deep.
                if self.last_closed.borrow().as_ref()
                    == Some(&(name.clone(), mark))
                {
                    *self.left_out.borrow_mut().entry(name).or_default() += 1;
                    return TokenSinkResult::Continue;
                }
                self.last_closed.take();
                let result = self.builder.process_token(token, line);
                if nests(&name) && self.settle(mark, Some(&name), line) {
                    *self
                        .left_out
                        .borrow_mut()
                        .entry(name.clone())
                        .or_default() += 1;
                    *self.last_closed.borrow_mut() =
                        Some((name, sink.mark()));
                }
                result
            }
        }
    }

    fn end(&self) {
        self.builder.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(
        &self,
    ) -> bool {
        self.builder
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// XML's tree builder behind a guard against nesting past [`MAX_DEPTH`].
struct XmlGuard {
    builder: XmlTreeBuilder<u32, Sink>,
    /// The elements start tags put too deep and the guard closed, innermost
    /// last, whose own end tags are left out.
    left_out: RefCell<Vec<QualName>>,
    /// The last element a start tag put too deep, and where the nodes made
    /// stood once it was closed.
    last_closed: RefCell<Option<(QualName, u32)>>,
}

impl XmlGuard {
    /// Whether the tree builder holds `node`.
    fn holds(&self, node: u32) -> bool {
        let holds = Holds {
            node,
            found: Cell::new(false),
        };
        self.builder.trace_handles(&holds);
        holds.found.get()
    }

    /// As [`HtmlGuard::settle`]: whether the element the start tag `own` made
    /// was closed.
    fn settle(&self, mark: u32, own: Option<&QualName>) -> bool {
        use xml5ever::tokenizer::{Tag, TagKind, Token, TokenSink};
        let sink = &self.builder.sink;
        let mut mark = mark;
        let mut own_closed = false;
        for _ in 0..ROUNDS {
            let deep = sink.too_deep_since(mark);
            if deep.is_empty() {
                break;
            }
            mark = sink.mark();
            for element in deep {
                let name = sink.name_of(element);
                if self.holds(element) {
                    let close = Tag {
                        kind: TagKind::EndTag,
                        name: name.clone(),
                        attrs: Vec::new(),
                    };
                    let _ = self.builder.process_token(Token::Tag(close));
                    if self.holds(element) {
                        continue;
                    }
                    if !own_closed
                        && own.is_some_and(|own| own.local == name.local)
                    {
                        own_closed = true;
                    }
                }
                sink.unwrap(element);
            }
        }
        own_closed
    }
}

impl xml5ever::tokenizer::TokenSink for XmlGuard {
    type Handle = u32;

    fn process_token(
        &self,
        token: xml5ever::tokenizer::Token,
    ) -> ProcessResult<u32> {
        use xml5ever::tokenizer::{TagKind, Token};
        let sink = &self.builder.sink;
        let mark = sink.mark();
        let Token::Tag(tag) = &token else {
            let result = self.builder.process_token(token);
            self.settle(mark, None);
            return result;
        };
        match tag.kind {
            TagKind::StartTag => {
                let name = tag.name.clone();
                // The same start tag right after one closed for lying too
                // deep, nothing made since: it would lie as deep.
                if self.last_closed.borrow().as_ref()
                    == Some(&(name.clone(), mark))
                {
                    self.left_out.borrow_mut().push(name);
                    return ProcessResult::Continue;
                }
                self.last_closed.take();
                let result = self.builder.process_token(token);
                if self.settle(mark, Some(&name)) {
                    self.left_out.borrow_mut().push(name.clone());
                    *self.last_closed.borrow_mut() =
                        Some((name, sink.mark()));
                }
                result
            }
            TagKind::EndTag
                if self.left_out.borrow().last() == Some(&tag.name) =>
            {
                self.left_out.borrow_mut().pop();
                ProcessResult::Continue
            }
            // `</>` closes the innermost element.
            TagKind::ShortTag
                if self.left_out.borrow_mut().pop().is_some() =>
            {
                ProcessResult::Continue
            }
            TagKind::EndTag | TagKind::ShortTag | TagKind::EmptyTag => {
                if tag.kind != TagKind::EmptyTag {
                    self.last_closed.take();
                }
                let result = self.builder.process_token(token);
                self.settle(mark, None);
                result
            }
        }
    }

    fn end(&self) {
        self.builder.end();
    }
}
