//! A page parsed into few's own tree: a compact arena built through the
//! parsers' `TreeSink`, holding each element's name and the attributes few
//! reads, its text in one buffer, and the line each element starts on.
//!
//! Nothing here recurses: the tree is walked by its links and dropped as a
//! few vectors, so no nesting depth reaches the stack. And nothing a page
//! holds lies deeper than [`MAX_DEPTH`]: the parsers scan their stack of open
//! elements on many tags, which a page nesting thousands deep would make
//! quadratic.

mod depth;

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, HashSet};

use html5ever::tendril::StrTendril;
use html5ever::tree_builder::{
    ElementFlags, NodeOrText, QuirksMode, TreeSink,
};
use html5ever::{Attribute, QualName, ns};

pub use depth::MAX_DEPTH;
pub use depth::{parse_html, parse_package, parse_xhtml};

/// No node.
const NONE: u32 = u32::MAX;

/// The attributes few reads from HTML elements; the others are dropped as
/// each element is made. Every attribute of an SVG element is kept, to write
/// it back as a picture. XML's parser names `epub:type` by its local name,
/// `type`; HTML's keeps it whole.
const KEPT: &[&str] = &[
    "href",
    "src",
    "srcset",
    "alt",
    "title",
    "width",
    "height",
    "colspan",
    "rowspan",
    "align",
    "start",
    "reversed",
    "type",
    "value",
    "class",
    "lang",
    "id",
    "hidden",
    "role",
    "checked",
    "selected",
    "open",
    "poster",
    "charset",
    "content",
    "http-equiv",
    "name",
    "xmlns",
    "viewBox",
    "data",
    "epub:type",
];

/// EPUB's namespace for its structural semantics (`epub:type`).
const OPS: &str = "http://www.idpf.org/2007/ops";

/// A node of a [`Tree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(u32);

impl NodeId {
    /// Its place among the tree's nodes, from 0 to [`Tree::len`].
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// What a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// The document, the root of the tree.
    Document,
    /// An element.
    Element,
    /// A run of text.
    Text,
    /// A comment, a processing instruction, or a template's contents.
    Other,
}

/// A node: its links, the line it starts on, and what it holds.
#[derive(Clone, Copy, Debug)]
struct Node {
    parent: u32,
    first: u32,
    last: u32,
    prev: u32,
    next: u32,
    /// The 1-based line its start tag ends on (where it starts, for any tag
    /// on one line).
    line: u32,
    kind: Kind,
}

/// What a node holds.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Document,
    Element {
        /// Its name, among the interned names.
        name: u32,
        /// Its attributes: `count` of them from `attrs`.
        attrs: u32,
        count: u16,
    },
    Text {
        /// Its bytes in the text buffer.
        at: u32,
        len: u32,
    },
    /// A comment, a processing instruction, or a template's contents.
    Other,
}

/// An attribute kept: its interned name and its value's bytes in the values
/// buffer.
#[derive(Clone, Copy, Debug)]
struct Attr {
    name: u32,
    at: u32,
    len: u32,
}

/// A page parsed: its nodes, their names, the attributes few reads, and its
/// text.
#[derive(Debug)]
pub struct Tree {
    nodes: Vec<Node>,
    names: Vec<QualName>,
    attrs: Vec<Attr>,
    text: String,
    values: String,
    /// Each template's contents.
    templates: HashMap<u32, u32>,
}

impl Tree {
    /// The document, the root of the tree.
    #[must_use]
    pub fn document(&self) -> NodeId {
        NodeId(0)
    }

    /// How many nodes it has (some may have been taken out of it while it was
    /// built).
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether it has no nodes but the document.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    fn node(&self, n: NodeId) -> &Node {
        &self.nodes[n.index()]
    }

    /// What node `n` is.
    #[must_use]
    pub fn kind(&self, n: NodeId) -> NodeKind {
        match self.node(n).kind {
            Kind::Document => NodeKind::Document,
            Kind::Element { .. } => NodeKind::Element,
            Kind::Text { .. } => NodeKind::Text,
            Kind::Other => NodeKind::Other,
        }
    }

    /// The 1-based line node `n`'s start tag ends on: where it starts, for a
    /// tag on one line. For text, the line it ends on.
    #[must_use]
    pub fn line(&self, n: NodeId) -> u32 {
        self.node(n).line
    }

    fn link(link: u32) -> Option<NodeId> {
        (link != NONE).then_some(NodeId(link))
    }

    /// The node `n` is a child of.
    #[must_use]
    pub fn parent(&self, n: NodeId) -> Option<NodeId> {
        Self::link(self.node(n).parent)
    }

    /// The first child of `n`.
    #[must_use]
    pub fn first_child(&self, n: NodeId) -> Option<NodeId> {
        Self::link(self.node(n).first)
    }

    /// The last child of `n`.
    #[must_use]
    pub fn last_child(&self, n: NodeId) -> Option<NodeId> {
        Self::link(self.node(n).last)
    }

    /// The node after `n` among its parent's children.
    #[must_use]
    pub fn next_sibling(&self, n: NodeId) -> Option<NodeId> {
        Self::link(self.node(n).next)
    }

    /// The node before `n` among its parent's children.
    #[must_use]
    pub fn prev_sibling(&self, n: NodeId) -> Option<NodeId> {
        Self::link(self.node(n).prev)
    }

    /// The children of `n`, first to last.
    pub fn children(&self, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.first_child(n), |&c| self.next_sibling(c))
    }

    /// The children of `n`, last to first.
    pub fn children_back(
        &self,
        n: NodeId,
    ) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.last_child(n), |&c| self.prev_sibling(c))
    }

    /// The element `n`'s name; `None` for any other node.
    fn qual_name(&self, n: NodeId) -> Option<&QualName> {
        match self.node(n).kind {
            Kind::Element { name, .. } => Some(&self.names[name as usize]),
            _ => None,
        }
    }

    /// Element `n`'s local name (`p`, `svg`, `linearGradient`); `None` for
    /// any other node.
    #[must_use]
    pub fn local_name(&self, n: NodeId) -> Option<&str> {
        self.qual_name(n).map(|name| &*name.local)
    }

    /// Whether `n` is the HTML element called `local`: one in the HTML
    /// namespace, or in none (XHTML without its namespace).
    #[must_use]
    pub fn is_html(&self, n: NodeId, local: &str) -> bool {
        self.qual_name(n).is_some_and(|name| {
            (name.ns == ns!(html) || name.ns == ns!())
                && &*name.local == local
        })
    }

    /// Whether `n` is an element in the SVG namespace.
    #[must_use]
    pub fn is_svg(&self, n: NodeId) -> bool {
        self.qual_name(n).is_some_and(|name| name.ns == ns!(svg))
    }

    /// Whether `n` is an element in the MathML namespace.
    #[must_use]
    pub fn is_mathml(&self, n: NodeId) -> bool {
        self.qual_name(n).is_some_and(|name| name.ns == ns!(mathml))
    }

    /// The attributes kept of element `n`.
    fn attrs_of(&self, n: NodeId) -> &[Attr] {
        match self.node(n).kind {
            Kind::Element { attrs, count, .. } => {
                &self.attrs
                    [attrs as usize..attrs as usize + usize::from(count)]
            }
            _ => &[],
        }
    }

    fn value(&self, attr: &Attr) -> &str {
        &self.values[attr.at as usize..(attr.at + attr.len) as usize]
    }

    /// The value of element `n`'s attribute `local` (in no namespace), if it
    /// is kept and given.
    #[must_use]
    pub fn attr(&self, n: NodeId, local: &str) -> Option<&str> {
        self.attrs_of(n).iter().find_map(|attr| {
            let name = &self.names[attr.name as usize];
            (name.ns == ns!() && &*name.local == local)
                .then(|| self.value(attr))
        })
    }

    /// The value of element `n`'s attribute `local` in namespace `ns` (`""`
    /// for none, as [`attr`](Tree::attr) reads it), if it is kept and given.
    /// A package document's tree keeps every attribute ([`parse_package`]):
    /// `opf:role`, `opf:file-as`.
    #[must_use]
    pub fn attr_in(&self, n: NodeId, ns: &str, local: &str) -> Option<&str> {
        self.attrs_of(n).iter().find_map(|attr| {
            let name = &self.names[attr.name as usize];
            (&*name.ns == ns && &*name.local == local)
                .then(|| self.value(attr))
        })
    }

    /// Element `n`'s `epub:type` (EPUB's structural semantics: `footnote`,
    /// `noteref`), as either parser names it: in EPUB's namespace (or under
    /// an `epub` prefix the page never declared) for XML's, as an attribute
    /// called `epub:type` for HTML's.
    #[must_use]
    pub fn epub_type(&self, n: NodeId) -> Option<&str> {
        self.attrs_of(n).iter().find_map(|attr| {
            let name = &self.names[attr.name as usize];
            let epub = if &*name.local == "type" {
                &*name.ns == OPS
                    || name.prefix.as_ref().is_some_and(|p| &**p == "epub")
            } else {
                name.ns == ns!() && &*name.local == "epub:type"
            };
            epub.then(|| self.value(attr))
        })
    }

    /// Text node `n`'s text; `None` for any other node.
    #[must_use]
    pub fn text(&self, n: NodeId) -> Option<&str> {
        match self.node(n).kind {
            Kind::Text { at, len } => {
                Some(&self.text[at as usize..(at + len) as usize])
            }
            _ => None,
        }
    }

    /// Template `n`'s contents, which are no children of it.
    #[must_use]
    pub fn template_contents(&self, n: NodeId) -> Option<NodeId> {
        self.templates.get(&n.0).map(|&c| NodeId(c))
    }

    /// The bytes it holds on the heap.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Node>()
            + self.names.capacity() * size_of::<QualName>()
            + self.attrs.capacity() * size_of::<Attr>()
            + self.text.capacity()
            + self.values.capacity()
            + self.templates.capacity() * 2 * size_of::<u32>()
    }

    /// Element `n` and what is under it written back as an SVG file: elements
    /// by their names, every attribute, text escaped, the SVG and XLink
    /// namespaces declared on it (a page's inline `<svg>` declares none), so
    /// a picture reader reads it as an SVG picture. Written without
    /// recursion.
    #[must_use]
    pub fn svg_source(&self, n: NodeId) -> Vec<u8> {
        let mut out = String::new();
        // (node, whether its children were written): its start tag on the way
        // down, its end tag on the way up.
        let mut stack = vec![(n, false)];
        while let Some((node, closing)) = stack.pop() {
            if closing {
                if let Some(name) = self.qual_name(node) {
                    out.push_str("</");
                    out.push_str(&name.local);
                    out.push('>');
                }
                continue;
            }
            match self.node(node).kind {
                Kind::Text { .. } => {
                    escape(&mut out, self.text(node).unwrap_or(""), false)
                }
                Kind::Element { .. } => {
                    self.start_tag(&mut out, node, node == n);
                    if self.first_child(node).is_none() {
                        out.push_str("/>");
                        continue;
                    }
                    out.push('>');
                    stack.push((node, true));
                    // The last child pushed first, so the first comes off
                    // first.
                    stack
                        .extend(self.children_back(node).map(|c| (c, false)));
                }
                Kind::Document | Kind::Other => {}
            }
        }
        out.into_bytes()
    }

    /// Element `node`'s start tag written into `out` without its `>`, every
    /// attribute with its prefix, the namespaces declared when it is the
    /// `root` written.
    fn start_tag(&self, out: &mut String, node: NodeId, root: bool) {
        out.push('<');
        out.push_str(self.local_name(node).unwrap_or(""));
        if root {
            out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
            out.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
        }
        for attr in self.attrs_of(node) {
            let name = &self.names[attr.name as usize];
            // Namespaces are declared on the root alone.
            if name.ns == ns!(xmlns) || &*name.local == "xmlns" {
                continue;
            }
            out.push(' ');
            if name.ns == ns!(xlink) {
                out.push_str("xlink:");
            } else if name.ns == ns!(xml) {
                out.push_str("xml:");
            }
            out.push_str(&name.local);
            out.push_str("=\"");
            escape(out, self.value(attr), true);
            out.push('"');
        }
    }
}

/// Whether element `name` is HTML's void one, holding nothing.
fn is_void(name: &QualName) -> bool {
    use html5ever::local_name;
    (name.ns == ns!(html) || name.ns == ns!())
        && matches!(
            name.local,
            local_name!("area")
                | local_name!("base")
                | local_name!("br")
                | local_name!("col")
                | local_name!("embed")
                | local_name!("hr")
                | local_name!("img")
                | local_name!("input")
                | local_name!("keygen")
                | local_name!("link")
                | local_name!("meta")
                | local_name!("param")
                | local_name!("source")
                | local_name!("track")
                | local_name!("wbr")
        )
}

/// `text` written into XML, `&`, `<` and `>` escaped, and in an attribute's
/// value `"` too.
fn escape(out: &mut String, text: &str, attribute: bool) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

/// Pushes `item` onto `v`, growing it by half when full rather than doubling
/// it: a large page's arena keeps less room it never uses.
fn push_grown<T>(v: &mut Vec<T>, item: T) {
    if v.len() == v.capacity() {
        v.reserve_exact((v.capacity() / 2).max(256));
    }
    v.push(item);
}

/// Appends `s` to `text`, growing it by half when full.
fn push_str_grown(text: &mut String, s: &str) {
    if text.capacity() - text.len() < s.len() {
        text.reserve_exact((text.capacity() / 2).max(s.len()).max(4096));
    }
    text.push_str(s);
}

/// Builds a [`Tree`] as a parser hands it the page. Every method takes
/// `&self`, as the parsers' `TreeSink` asks: the tree is kept behind cells.
pub(crate) struct Sink {
    nodes: RefCell<Vec<Node>>,
    names: RefCell<Vec<QualName>>,
    by_name: RefCell<HashMap<QualName, u32>>,
    attrs: RefCell<Vec<Attr>>,
    text: RefCell<String>,
    values: RefCell<String>,
    templates: RefCell<HashMap<u32, u32>>,
    /// Each template's contents' template.
    contents_of: RefCell<HashMap<u32, u32>>,
    /// The MathML `annotation-xml` elements HTML may go in.
    integration: RefCell<HashSet<u32>>,
    /// The line the parser is on.
    line: Cell<u32>,
    /// Every attribute of every element is kept (a package document's), not
    /// only those the lowering reads.
    keep_all: bool,
}

impl Default for Sink {
    /// A tree of the document alone.
    fn default() -> Sink {
        Sink {
            nodes: RefCell::new(vec![Node {
                parent: NONE,
                first: NONE,
                last: NONE,
                prev: NONE,
                next: NONE,
                line: 1,
                kind: Kind::Document,
            }]),
            names: RefCell::default(),
            by_name: RefCell::default(),
            attrs: RefCell::default(),
            text: RefCell::default(),
            values: RefCell::default(),
            templates: RefCell::default(),
            contents_of: RefCell::default(),
            integration: RefCell::default(),
            line: Cell::new(1),
            keep_all: false,
        }
    }
}

impl Sink {
    /// A tree of the document alone that keeps every attribute of every
    /// element.
    pub(crate) fn keeping_every_attribute() -> Sink {
        Sink {
            keep_all: true,
            ..Sink::default()
        }
    }

    /// Where the next node made will be among the nodes: what a token makes
    /// lies past it.
    pub(crate) fn mark(&self) -> u32 {
        self.nodes.borrow().len() as u32
    }

    /// The elements made since `mark` and put deeper than [`MAX_DEPTH`],
    /// innermost (last made) first, void ones left out: they hold nothing.
    pub(crate) fn too_deep_since(&self, mark: u32) -> Vec<u32> {
        let nodes = self.nodes.borrow();
        let names = self.names.borrow();
        (mark..nodes.len() as u32)
            .rev()
            .filter(|&n| match nodes[n as usize].kind {
                Kind::Element { name, .. } => {
                    !is_void(&names[name as usize])
                        && self.depth(&nodes, n) > MAX_DEPTH
                }
                _ => false,
            })
            .collect()
    }

    /// Element `n`'s name.
    pub(crate) fn name_of(&self, n: u32) -> QualName {
        match self.nodes.borrow()[n as usize].kind {
            Kind::Element { name, .. } => {
                self.names.borrow()[name as usize].clone()
            }
            _ => QualName::new(None, ns!(), html5ever::local_name!("")),
        }
    }

    /// Takes element `n` out of the tree, what it holds going up in its
    /// place, in order: the parser holds it no longer.
    pub(crate) fn unwrap(&self, n: u32) {
        let mut nodes = self.nodes.borrow_mut();
        let parent = nodes[n as usize].parent;
        if parent != NONE {
            let mut child = nodes[n as usize].first;
            while child != NONE {
                let next = nodes[child as usize].next;
                Self::unlink(&mut nodes, child);
                Self::link(&mut nodes, parent, child, n);
                child = next;
            }
        }
        Self::unlink(&mut nodes, n);
    }

    /// Sets the line the parser is on.
    pub(crate) fn set_line(&self, line: u32) {
        self.line.set(line);
    }

    /// A new node, in no parent yet.
    fn push(&self, kind: Kind) -> u32 {
        let mut nodes = self.nodes.borrow_mut();
        let id = u32::try_from(nodes.len()).unwrap_or(NONE - 1);
        push_grown(
            &mut nodes,
            Node {
                parent: NONE,
                first: NONE,
                last: NONE,
                prev: NONE,
                next: NONE,
                line: self.line.get(),
                kind,
            },
        );
        id
    }

    /// The index of `name` among the names, added when new.
    fn intern(&self, name: QualName) -> u32 {
        if let Some(&id) = self.by_name.borrow().get(&name) {
            return id;
        }
        let mut names = self.names.borrow_mut();
        let id = names.len() as u32;
        names.push(name.clone());
        self.by_name.borrow_mut().insert(name, id);
        id
    }

    /// Keeps `attrs` (those few reads of an HTML element, all of an SVG
    /// one, all of any in a tree keeping every one) after the attributes kept
    /// so far; where they start and how many.
    fn keep(&self, element: &QualName, attrs: Vec<Attribute>) -> (u32, u16) {
        let all = self.keep_all || element.ns == ns!(svg);
        let mut kept = self.attrs.borrow_mut();
        let start = kept.len() as u32;
        let mut values = self.values.borrow_mut();
        let mut count = 0u16;
        for attr in attrs {
            if count == u16::MAX {
                break;
            }
            if !all && !KEPT.contains(&&*attr.name.local) {
                continue;
            }
            let at = values.len() as u32;
            push_str_grown(&mut values, &attr.value);
            let len = attr.value.len() as u32;
            let name = self.intern(attr.name);
            push_grown(&mut kept, Attr { name, at, len });
            count += 1;
        }
        (start, count)
    }

    /// How deep node `n` lies in the tree as it is now: its parents up to the
    /// document (a template's contents counting as in their template), one
    /// past [`MAX_DEPTH`] at most counted. Counted afresh, so it holds
    /// whatever the parsers moved.
    fn depth(&self, nodes: &[Node], n: u32) -> u16 {
        let contents_of = self.contents_of.borrow();
        let mut depth = 0;
        let mut at = n;
        while depth <= MAX_DEPTH {
            let parent = nodes[at as usize].parent;
            if parent != NONE {
                depth += 1;
                at = parent;
            } else if let Some(&template) = contents_of.get(&at) {
                at = template;
            } else {
                break;
            }
        }
        depth
    }

    /// Takes node `n` out of its parent's children, if it has a parent.
    fn unlink(nodes: &mut [Node], n: u32) {
        let Node {
            parent, prev, next, ..
        } = nodes[n as usize];
        if parent == NONE {
            return;
        }
        if prev == NONE {
            nodes[parent as usize].first = next;
        } else {
            nodes[prev as usize].next = next;
        }
        if next == NONE {
            nodes[parent as usize].last = prev;
        } else {
            nodes[next as usize].prev = prev;
        }
        let node = &mut nodes[n as usize];
        (node.parent, node.prev, node.next) = (NONE, NONE, NONE);
    }

    /// Puts node `n` among `parent`'s children, before `before` (`NONE`:
    /// last).
    fn link(nodes: &mut [Node], parent: u32, n: u32, before: u32) {
        let prev = if before == NONE {
            nodes[parent as usize].last
        } else {
            nodes[before as usize].prev
        };
        {
            let node = &mut nodes[n as usize];
            (node.parent, node.prev, node.next) = (parent, prev, before);
        }
        if prev == NONE {
            nodes[parent as usize].first = n;
        } else {
            nodes[prev as usize].next = n;
        }
        if before == NONE {
            nodes[parent as usize].last = n;
        } else {
            nodes[before as usize].prev = n;
        }
    }

    /// Puts `child` among `parent`'s children before `before` (`NONE`: last):
    /// a node, taken out of any parent it had first; or text, run on into the
    /// text node just before that place when it ends the text buffer, else a
    /// text node of its own. Never copying text keeps a page that splits one
    /// run of text many times linear.
    fn insert(&self, parent: u32, before: u32, child: NodeOrText<u32>) {
        match child {
            NodeOrText::AppendNode(n) => {
                let mut nodes = self.nodes.borrow_mut();
                Self::unlink(&mut nodes, n);
                Self::link(&mut nodes, parent, n, before);
            }
            NodeOrText::AppendText(piece) => {
                let mut text = self.text.borrow_mut();
                let end = text.len() as u32;
                {
                    let mut nodes = self.nodes.borrow_mut();
                    let prev = if before == NONE {
                        nodes[parent as usize].last
                    } else {
                        nodes[before as usize].prev
                    };
                    if let Some(Node {
                        kind: Kind::Text { at, len },
                        line,
                        ..
                    }) = nodes.get_mut(prev as usize)
                        && *at + *len == end
                    {
                        push_str_grown(&mut text, &piece);
                        *len += piece.len() as u32;
                        // The parser hands a run of text over in pieces (a
                        // character reference, a line end after another tag
                        // ends one): the text's line is where its last piece
                        // ends.
                        *line = self.line.get();
                        return;
                    }
                }
                push_str_grown(&mut text, &piece);
                drop(text);
                let n = self.push(Kind::Text {
                    at: end,
                    len: piece.len() as u32,
                });
                Self::link(&mut self.nodes.borrow_mut(), parent, n, before);
            }
        }
    }
}

impl TreeSink for Sink {
    type Handle = u32;
    type Output = Tree;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Tree {
        let mut tree = Tree {
            nodes: self.nodes.into_inner(),
            names: self.names.into_inner(),
            attrs: self.attrs.into_inner(),
            text: self.text.into_inner(),
            values: self.values.into_inner(),
            templates: self.templates.into_inner(),
        };
        tree.nodes.shrink_to_fit();
        tree.attrs.shrink_to_fit();
        tree.text.shrink_to_fit();
        tree.values.shrink_to_fit();
        tree
    }

    fn parse_error(&self, _: Cow<'static, str>) {}

    fn get_document(&self) -> u32 {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a u32) -> Ref<'a, QualName> {
        let name = match self.nodes.borrow()[*target as usize].kind {
            Kind::Element { name, .. } => name,
            // The parsers ask only of elements.
            _ => 0,
        };
        Ref::map(self.names.borrow(), |names| &names[name as usize])
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
    ) -> u32 {
        let (start, count) = self.keep(&name, attrs);
        let name = self.intern(name);
        let element = self.push(Kind::Element {
            name,
            attrs: start,
            count,
        });
        if flags.template {
            let contents = self.push(Kind::Other);
            self.templates.borrow_mut().insert(element, contents);
            self.contents_of.borrow_mut().insert(contents, element);
        }
        if flags.mathml_annotation_xml_integration_point {
            self.integration.borrow_mut().insert(element);
        }
        element
    }

    fn create_comment(&self, _: StrTendril) -> u32 {
        self.push(Kind::Other)
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> u32 {
        self.push(Kind::Other)
    }

    fn append(&self, parent: &u32, child: NodeOrText<u32>) {
        self.insert(*parent, NONE, child);
    }

    fn append_based_on_parent_node(
        &self,
        element: &u32,
        prev: &u32,
        child: NodeOrText<u32>,
    ) {
        let has_parent =
            self.nodes.borrow()[*element as usize].parent != NONE;
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _: StrTendril,
        _: StrTendril,
        _: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &u32) -> u32 {
        // Only templates are asked about; anything else holds its own
        // contents.
        self.templates
            .borrow()
            .get(target)
            .copied()
            .unwrap_or(*target)
    }

    fn same_node(&self, x: &u32, y: &u32) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &u32, child: NodeOrText<u32>) {
        let parent = self.nodes.borrow()[*sibling as usize].parent;
        if parent != NONE {
            self.insert(parent, *sibling, child);
        }
    }

    fn add_attrs_if_missing(&self, target: &u32, attrs: Vec<Attribute>) {
        let Kind::Element {
            name,
            attrs: start,
            count,
        } = self.nodes.borrow()[*target as usize].kind
        else {
            return;
        };
        let element = self.names.borrow()[name as usize].clone();
        // Its attributes and the missing ones, together at the end.
        let had: Vec<Attr> = {
            let kept = self.attrs.borrow();
            kept[start as usize..start as usize + usize::from(count)].to_vec()
        };
        let missing: Vec<Attribute> = {
            let names = self.names.borrow();
            attrs
                .into_iter()
                .filter(|attr| {
                    !had.iter().any(|h| names[h.name as usize] == attr.name)
                })
                .collect()
        };
        let start = self.attrs.borrow().len() as u32;
        self.attrs.borrow_mut().extend_from_slice(&had);
        let (_, added) = self.keep(&element, missing);
        let count = (had.len() + usize::from(added))
            .min(usize::from(u16::MAX)) as u16;
        self.nodes.borrow_mut()[*target as usize].kind = Kind::Element {
            name,
            attrs: start,
            count,
        };
    }

    fn remove_from_parent(&self, target: &u32) {
        Self::unlink(&mut self.nodes.borrow_mut(), *target);
    }

    fn reparent_children(&self, node: &u32, new_parent: &u32) {
        let mut nodes = self.nodes.borrow_mut();
        let mut child = nodes[*node as usize].first;
        while child != NONE {
            let next = nodes[child as usize].next;
            Self::unlink(&mut nodes, child);
            Self::link(&mut nodes, *new_parent, child, NONE);
            child = next;
        }
    }

    fn is_mathml_annotation_xml_integration_point(
        &self,
        handle: &u32,
    ) -> bool {
        self.integration.borrow().contains(handle)
    }

    fn set_current_line(&self, line: u64) {
        self.line.set(u32::try_from(line).unwrap_or(u32::MAX));
    }

    /// Shadow roots are left out: their template stays a template.
    fn allow_declarative_shadow_roots(&self, _: &u32) -> bool {
        false
    }
}
