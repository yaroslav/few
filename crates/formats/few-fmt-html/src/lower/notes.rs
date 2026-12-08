//! A book's notes: `aside` footnotes and endnotes, which readers show in
//! pop-ups, taken out of a chapter's flow and gathered after its last block,
//! under a dim rule, each marked as the text marks it, in brackets (`[1]`),
//! the mark in the text in brackets too. Notes a book keeps elsewhere (an
//! endnotes chapter, a list of endnotes) stay where they are.

use std::collections::{HashMap, HashSet};

use few_doc::StyledLine;
use few_doc::cell_width;
use few_doc::look::{Marker, Part};

use super::tables::next_up;
use super::{Lowerer, Pending, collapsed};
use crate::picture::percent_decoded;
use crate::tree::{NodeId, NodeKind, Tree};

/// The widest a link's text may be to mark its note; a longer one (a word
/// linked to its note) leaves the note numbered by its place.
const MOST_MARK: usize = 8;

/// How many nodes below a link, and how many bytes of their text, are read
/// for its mark.
const LOOKED: usize = 64;
const MOST_TEXT: usize = 256;

/// The notes of a chapter as it is lowered.
#[derive(Debug, Default)]
pub(super) struct Notes {
    /// The ids of the notes it holds, for the links to them.
    ids: HashSet<Box<str>>,
    /// The notes met, in order: those left out of the flow, then any inside
    /// them.
    met: Vec<NodeId>,
    /// Each note's mark by its id: the text of the first link to it, a
    /// noteref's first (whether it came from one).
    marks: HashMap<Box<str>, (bool, String)>,
}

impl Notes {
    /// The notes of the chapter `tree` holds: their ids, found before it is
    /// walked, as the links to them may come first.
    pub(super) fn of(tree: &Tree) -> Notes {
        let mut ids = HashSet::new();
        let root = tree.document();
        let mut next = tree.first_child(root);
        while let Some(n) = next {
            let mut inside = tree.first_child(n);
            if tree.kind(n) == NodeKind::Element {
                if tree.attr(n, "hidden").is_some() {
                    inside = None;
                } else if is_note(tree, n) {
                    if let Some(id) = tree.attr(n, "id") {
                        ids.insert(Box::from(id));
                    }
                    inside = None;
                }
            }
            next = inside.or_else(|| next_up(tree, n, root));
        }
        Notes {
            ids,
            ..Notes::default()
        }
    }

    /// The id of the note `href` leads to (`#ID`), when the chapter holds
    /// one.
    fn linked(&self, href: &str) -> Option<&str> {
        let id = href.trim().strip_prefix('#')?;
        if let Some(id) = self.ids.get(id) {
            return Some(&**id);
        }
        let decoded = String::from_utf8(percent_decoded(id)).ok()?;
        self.ids.get(decoded.as_str()).map(|id| &**id)
    }

    /// The mark of `note`, the `place`th of the notes from 0, in brackets:
    /// the text of the first link to it when that is short (its own brackets
    /// left off), else its place from 1.
    fn mark(&self, tree: &Tree, note: NodeId, place: usize) -> String {
        let linked = (tree.attr(note, "id"))
            .and_then(|id| self.marks.get(id))
            .map(|(_, text)| unbracketed(text))
            .filter(|text| !text.is_empty() && cell_width(text) <= MOST_MARK);
        match linked {
            Some(text) => format!("[{text}]"),
            None => format!("[{}]", place + 1),
        }
    }
}

/// Whether `n` is a note taken out of the flow: an `aside` whose `epub:type`
/// holds `footnote`, `endnote` or `rearnote`, or whose `role` is
/// `doc-footnote` or `doc-endnote`.
fn is_note(tree: &Tree, n: NodeId) -> bool {
    tree.is_html(n, "aside")
        && (holds_any(
            tree.epub_type(n),
            &["footnote", "endnote", "rearnote"],
        ) || holds_any(
            tree.attr(n, "role"),
            &["doc-footnote", "doc-endnote"],
        ))
}

/// The notes in `n` when it holds nothing else but them and rules (pandoc's
/// footnotes section): an element whose `epub:type` holds `footnotes`,
/// `endnotes` or `rearnotes`, left out with them.
fn only_notes(tree: &Tree, n: NodeId) -> Option<Vec<NodeId>> {
    if !holds_any(tree.epub_type(n), &["footnotes", "endnotes", "rearnotes"])
    {
        return None;
    }
    let mut notes = Vec::new();
    for child in tree.children(n) {
        match tree.kind(child) {
            NodeKind::Element if is_note(tree, child) => notes.push(child),
            NodeKind::Element if tree.is_html(child, "hr") => {}
            NodeKind::Text
                if tree.text(child).is_some_and(|t| t.trim().is_empty()) => {}
            NodeKind::Other => {}
            _ => return None,
        }
    }
    (!notes.is_empty()).then_some(notes)
}

/// Whether a link is a note's reference: its `epub:type` holds `noteref`, or
/// its `role` is `doc-noteref`.
fn is_noteref(tree: &Tree, a: NodeId) -> bool {
    holds_any(tree.epub_type(a), &["noteref"])
        || holds_any(tree.attr(a, "role"), &["doc-noteref"])
}

/// Whether the space-separated list `value` holds any of `tokens` (in any
/// case).
fn holds_any(value: Option<&str>, tokens: &[&str]) -> bool {
    value.is_some_and(|value| {
        value
            .split_ascii_whitespace()
            .any(|word| tokens.iter().any(|t| word.eq_ignore_ascii_case(t)))
    })
}

/// The text link `a` shows, white space collapsed, as far as a mark needs it:
/// from the first nodes below it, cut short.
fn link_text(tree: &Tree, a: NodeId) -> String {
    let mut text = String::new();
    let mut next = tree.first_child(a);
    for _ in 0..LOOKED {
        let Some(n) = next else { break };
        if let Some(piece) = tree.text(n) {
            text.push_str(&piece[..piece.floor_char_boundary(MOST_TEXT)]);
            if text.len() >= MOST_TEXT {
                break;
            }
        }
        next = tree.first_child(n).or_else(|| next_up(tree, n, a));
    }
    collapsed(&text)
}

/// `text` without the brackets around it, if it has them.
fn unbracketed(text: &str) -> &str {
    text.strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .map_or(text, str::trim)
}

impl Lowerer<'_> {
    /// Whether element `n` is a note gathered after the chapter (or holds
    /// nothing but notes), out of the flow: it is noted among the notes met.
    pub(super) fn gathers(&mut self, n: NodeId) -> bool {
        let tree = self.tree;
        let Some(notes) = &mut self.notes else {
            return false;
        };
        if is_note(tree, n) {
            notes.met.push(n);
            return true;
        }
        if let Some(inside) = only_notes(tree, n) {
            notes.met.extend(inside);
            return true;
        }
        false
    }

    /// Whether link `a`, to `href`, leads to a note gathered after the
    /// chapter, and so shows in brackets (unless it is bracketed already, or
    /// shows no text); its text is the note's mark when it is the first link
    /// to it, a noteref's first.
    pub(super) fn marks_a_note(&mut self, a: NodeId, href: &str) -> bool {
        let tree = self.tree;
        let Some(notes) = &mut self.notes else {
            return false;
        };
        let Some(id) = notes.linked(href).map(Box::<str>::from) else {
            return false;
        };
        let text = link_text(tree, a);
        let noteref = is_noteref(tree, a);
        let bracketed = text.starts_with('[') && text.ends_with(']');
        let shows = !text.is_empty() && !bracketed;
        match notes.marks.get_mut(&id) {
            Some(mark) if !mark.0 && noteref => *mark = (true, text),
            Some(_) => {}
            None => {
                notes.marks.insert(id, (noteref, text));
            }
        }
        shows
    }

    /// The notes gathered, after the chapter's last block: a dim rule, then
    /// each note as an item marked as its link marks it.
    pub(super) fn notes_at_the_end(&mut self) {
        let tree = self.tree;
        let Some(&first) =
            self.notes.as_ref().and_then(|notes| notes.met.first())
        else {
            return;
        };
        self.flow.margin = true;
        self.place(
            Part::Rule,
            StyledLine::default(),
            Vec::new(),
            tree.line(first),
        );
        self.flow.margin = true;
        // A note may hold notes of its own, met as it is lowered: they come
        // after.
        let mut place = 0;
        while let Some(note) = (self.notes.as_ref())
            .and_then(|notes| notes.met.get(place).copied())
        {
            if self.out.over {
                return;
            }
            let mark = (self.notes.as_ref())
                .map(|notes| notes.mark(tree, note, place))
                .unwrap_or_default();
            // Lowered as a list item of its own, its mark for a marker.
            let mut open = self.frame(note);
            self.begin_block(&mut open, false);
            let marker = Marker::Text(mark.into_boxed_str());
            let outer = self.top().clone();
            let inner = outer.item(&marker);
            self.push_nesting(&mut open, inner);
            self.flow.item = Some(Pending {
                depth: 0,
                marker,
                outer,
                at: self.flow.nestings.len(),
            });
            open.item = true;
            self.walk_from(note);
            self.leave(open);
            place += 1;
        }
    }
}
