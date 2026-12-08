//! A PDF's outline: its bookmarks, each leading to a page and a height on it.
//! Read once, without recursion and within bounds, so a loop or millions of
//! bookmarks take a bounded time and memory.

use std::collections::{HashMap, HashSet};

use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::Pdf;
use hayro::hayro_syntax::object::dict::keys::{
    A, D, DEST, DESTS, FIRST, KIDS, LIMITS, NAMES, NEXT, OUTLINES, S, TITLE,
};
use hayro::hayro_syntax::object::{
    Array, Dict, MaybeRef, Name, Object, ObjectIdentifier,
};
use hayro::hayro_syntax::xref::XRef;
use hayro::kurbo::Point;

use crate::strings::text_string;

/// The most outline items looked at.
const MAX_BOOKMARKS: usize = 1 << 16;

/// The most levels of the outline read; deeper items are left out.
const MAX_OUTLINE_DEPTH: u8 = 32;

/// The most characters of a title kept; a longer one is cut there.
const MAX_TITLE_CHARS: usize = 256;

/// The most bytes of bookmarks kept, their titles and entries: reading stops
/// there.
const MAX_OUTLINE_BYTES: usize = 4 << 20;

/// The most nodes of the tree of named destinations looked at.
const MAX_NAME_NODES: usize = 1 << 16;

/// How deep that tree is followed.
const MAX_NAME_DEPTH: usize = 32;

/// The most of its names compared with those looked for.
const MAX_NAMES_LOOKED: usize = 1 << 20;

/// The bookmarks a PDF's outline gives its pages, by their place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    /// Sorted by page, then height, then place in the outline.
    marks: Vec<Bookmark>,
}

/// A bookmark of a PDF's outline: its title, how deep it is, and where it
/// leads.
#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    title: Box<str>,
    depth: u8,
    page: u32,
    y: f32,
    order: u32,
}

impl Bookmark {
    /// Its title, as people read it.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// How deep it is in the outline, from 0.
    #[must_use]
    pub fn depth(&self) -> u8 {
        self.depth
    }

    /// The page it leads to, from 0.
    #[must_use]
    pub fn page(&self) -> u32 {
        self.page
    }

    /// The height it leads to, as a share of the page's height from its top
    /// as shown; 0 for a destination naming no height.
    #[must_use]
    pub fn y(&self) -> f32 {
        self.y
    }

    /// Its place in the outline, in reading order, from 0.
    #[must_use]
    pub fn order(&self) -> u32 {
        self.order
    }
}

/// Where an item leads, as it says it.
enum Target {
    /// A destination.
    Dest(Dest),
    /// A destination's name, looked up in the catalog's `/Dests` and in
    /// `/Names /Dests`.
    Named(Box<[u8]>),
}

/// A destination as it names a place: its page, and the left edge and height
/// on it.
#[derive(Clone, Copy)]
struct Dest {
    page: PageNamed,
    left: Option<f64>,
    top: Option<f64>,
}

/// The first element of a destination: its page, as a reference or as an
/// index.
#[derive(Clone, Copy)]
enum PageNamed {
    Ref(ObjectIdentifier),
    Index(i64),
}

impl Outline {
    /// Read from `pdf`'s catalog: its bookmarks whose destination names one
    /// of its pages.
    pub(crate) fn read(pdf: &Pdf) -> Outline {
        let xref = pdf.xref();
        let Some(catalog) = xref.get::<Dict<'_>>(xref.root_id()) else {
            return Outline::default();
        };
        let Some(root) = catalog.get::<Dict<'_>>(OUTLINES) else {
            return Outline::default();
        };
        let (mut marks, targets) = items(&root, xref);
        let named = named(&catalog, &targets, xref);
        let dest = |target: &Target| match target {
            Target::Dest(dest) => Some(*dest),
            Target::Named(name) => named.get(name).copied(),
        };
        // The pages the destinations name, looked up in one pass over the
        // pages.
        let refs: HashSet<ObjectIdentifier> = targets
            .iter()
            .filter_map(|target| match dest(target)?.page {
                PageNamed::Ref(id) => Some(id),
                PageNamed::Index(_) => None,
            })
            .collect();
        let pages = pdf.pages();
        let mut index: HashMap<ObjectIdentifier, usize> = HashMap::new();
        if !refs.is_empty() {
            for (at, page) in pages.iter().enumerate() {
                if let Some(id) = page.raw().obj_id()
                    && refs.contains(&id)
                {
                    index.entry(id).or_insert(at);
                }
            }
        }
        // Each bookmark whose destination names a page, in place.
        let mut kept = 0;
        for (at, target) in targets.iter().enumerate() {
            let Some(dest) = dest(target) else {
                continue;
            };
            let page = match dest.page {
                PageNamed::Ref(id) => index.get(&id).copied(),
                PageNamed::Index(page) => {
                    usize::try_from(page).ok().filter(|&p| p < pages.len())
                }
            };
            let Some((page, number)) =
                page.and_then(|page| Some((page, u32::try_from(page).ok()?)))
            else {
                continue;
            };
            marks[at].page = number;
            marks[at].y = height(&pages[page], dest);
            marks.swap(kept, at);
            kept += 1;
        }
        marks.truncate(kept);
        marks.sort_by(|a, b| {
            a.page
                .cmp(&b.page)
                .then(a.y.total_cmp(&b.y))
                .then(a.order.cmp(&b.order))
        });
        marks.shrink_to_fit();
        Outline { marks }
    }

    /// Its bookmarks: by page, then height, then place in the outline.
    #[must_use]
    pub fn bookmarks(&self) -> &[Bookmark] {
        &self.marks
    }

    /// Page `page`'s bookmarks, top to bottom.
    #[must_use]
    pub fn on(&self, page: u32) -> &[Bookmark] {
        let start = self.marks.partition_point(|mark| mark.page < page);
        let end = self.marks.partition_point(|mark| mark.page <= page);
        &self.marks[start..end]
    }
}

/// The dictionary `key` of `dict` names, unless it is an object already met.
fn child<'a>(
    dict: &Dict<'a>,
    key: &[u8],
    xref: &'a XRef,
    seen: &mut HashSet<ObjectIdentifier>,
) -> Option<Dict<'a>> {
    match dict.get_ref(key) {
        Some(at) => {
            let id = ObjectIdentifier::from(at);
            if !seen.insert(id) {
                return None;
            }
            xref.get::<Dict<'_>>(id)
        }
        None => dict.get::<Dict<'_>>(key),
    }
}

/// The outline's items under `root`, in reading order: pre-order through
/// `/First` and `/Next`, an item met before ending its branch, past
/// [`MAX_OUTLINE_DEPTH`] left out, stopping after [`MAX_BOOKMARKS`] items or
/// [`MAX_OUTLINE_BYTES`] of bookmarks. Those without a title or a destination
/// are left out, keeping their place in the order. Each as a bookmark whose
/// page is still to be found, and where it leads.
fn items<'a>(
    root: &Dict<'a>,
    xref: &'a XRef,
) -> (Vec<Bookmark>, Vec<Target>) {
    let mut marks = Vec::new();
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<(Dict<'a>, u8)> = Vec::new();
    if let Some(first) = child(root, FIRST, xref, &mut seen) {
        stack.push((first, 0));
    }
    let (mut visited, mut bytes) = (0u32, 0usize);
    while let Some((item, depth)) = stack.pop() {
        if visited as usize >= MAX_BOOKMARKS {
            break;
        }
        let order = visited;
        visited += 1;
        // The next item after those under this one.
        if let Some(next) = child(&item, NEXT, xref, &mut seen) {
            stack.push((next, depth));
        }
        if depth + 1 < MAX_OUTLINE_DEPTH
            && let Some(first) = child(&item, FIRST, xref, &mut seen)
        {
            stack.push((first, depth + 1));
        }
        let Some(target) = target(&item) else {
            continue;
        };
        let Some(title) = item
            .get::<hayro::hayro_syntax::object::String<'_>>(TITLE)
            .and_then(|title| text_string(title.as_bytes(), MAX_TITLE_CHARS))
        else {
            continue;
        };
        let name = match &target {
            Target::Named(name) => name.len(),
            Target::Dest(_) => 0,
        };
        bytes +=
            title.len() + name + size_of::<Bookmark>() + size_of::<Target>();
        if bytes > MAX_OUTLINE_BYTES {
            break;
        }
        marks.push(Bookmark {
            title: title.into_boxed_str(),
            depth,
            page: 0,
            y: 0.0,
            order,
        });
        targets.push(target);
    }
    (marks, targets)
}

/// Where `item` leads: its `/Dest`, else its `/A` when that goes to a
/// destination (`/S /GoTo`).
fn target(item: &Dict<'_>) -> Option<Target> {
    if let Some(dest) = item.get::<Object<'_>>(DEST) {
        return target_of(dest);
    }
    let action = item.get::<Dict<'_>>(A)?;
    if action.get::<Name<'_>>(S).as_deref() != Some(b"GoTo") {
        return None;
    }
    target_of(action.get::<Object<'_>>(D)?)
}

fn target_of(dest: Object<'_>) -> Option<Target> {
    match dest {
        Object::Array(array) => dest_of(&array).map(Target::Dest),
        Object::Name(name) => {
            Some(Target::Named(name.to_vec().into_boxed_slice()))
        }
        Object::String(name) => Some(Target::Named(name.as_bytes().into())),
        _ => None,
    }
}

/// A destination as a named one's value holds it: an array, or a dictionary
/// with `/D`.
fn named_dest(value: Object<'_>) -> Option<Dest> {
    match value {
        Object::Array(array) => dest_of(&array),
        Object::Dict(dict) => dest_of(&dict.get::<Array<'_>>(D)?),
        _ => None,
    }
}

/// The place destination `array` names: its page (a reference, or an index),
/// and the left edge and height `/XYZ left top`, `/FitH top`, `/FitBH top`
/// and `/FitR` (its top) give; the other kinds, or no numbers given, name the
/// page's top.
fn dest_of(array: &Array<'_>) -> Option<Dest> {
    let mut parts = array.raw_iter();
    let page = match parts.next()? {
        MaybeRef::Ref(at) => PageNamed::Ref(at.into()),
        MaybeRef::NotRef(Object::Number(index)) => {
            PageNamed::Index(index.as_i64())
        }
        MaybeRef::NotRef(_) => return None,
    };
    let fit = parts.next();
    let mut numbers = [None; 4];
    for (slot, part) in numbers.iter_mut().zip(parts) {
        if let MaybeRef::NotRef(Object::Number(n)) = part {
            *slot = Some(n.as_f64());
        }
    }
    let (left, top) = match fit {
        Some(MaybeRef::NotRef(Object::Name(fit))) => match &*fit {
            b"XYZ" => (numbers[0], numbers[1]),
            b"FitH" | b"FitBH" => (None, numbers[0]),
            b"FitR" => (numbers[0], numbers[3]),
            _ => (None, None),
        },
        _ => (None, None),
    };
    Some(Dest { page, left, top })
}

/// `object` resolved when it is a reference.
pub(crate) fn resolved<'a>(
    object: MaybeRef<Object<'a>>,
    xref: &'a XRef,
) -> Option<Object<'a>> {
    match object {
        MaybeRef::Ref(at) => xref.get::<Object<'_>>(at.into()),
        MaybeRef::NotRef(object) => Some(object),
    }
}

/// The destinations the names `targets` look for name: from the catalog's
/// `/Dests` dictionary, then from its `/Names /Dests` tree, whichever kind of
/// name each is.
fn named<'a>(
    catalog: &Dict<'a>,
    targets: &[Target],
    xref: &'a XRef,
) -> HashMap<Box<[u8]>, Dest> {
    let mut wanted: Vec<&[u8]> = targets
        .iter()
        .filter_map(|target| match target {
            Target::Named(name) => Some(&**name),
            Target::Dest(_) => None,
        })
        .collect();
    let mut found = HashMap::new();
    if wanted.is_empty() {
        return found;
    }
    wanted.sort_unstable();
    wanted.dedup();
    if let Some(dests) = catalog.get::<Dict<'_>>(DESTS) {
        for &name in &wanted {
            if let Some(dest) =
                dests.get::<Object<'_>>(name).and_then(named_dest)
            {
                found.insert(name.into(), dest);
            }
        }
    }
    wanted.retain(|name| !found.contains_key(*name));
    if let Some(tree) = catalog
        .get::<Dict<'_>>(NAMES)
        .and_then(|names| names.get::<Dict<'_>>(DESTS))
        && !wanted.is_empty()
    {
        from_tree(tree, &wanted, xref, &mut found);
    }
    found
}

/// The destinations named `wanted` (sorted) in the name tree under `root`,
/// added to `found`: nodes whose `/Limits` hold none of them are passed by; a
/// node met before, past [`MAX_NAME_NODES`] nodes, [`MAX_NAME_DEPTH`] deep or
/// [`MAX_NAMES_LOOKED`] names compared, no further.
fn from_tree<'a>(
    root: Dict<'a>,
    wanted: &[&[u8]],
    xref: &'a XRef,
    found: &mut HashMap<Box<[u8]>, Dest>,
) {
    let mut seen = HashSet::new();
    if let Some(id) = root.obj_id() {
        seen.insert(id);
    }
    let mut stack = vec![(root, 0usize)];
    let (mut nodes, mut looked) = (0usize, 0usize);
    while let Some((node, depth)) = stack.pop() {
        nodes += 1;
        if nodes > MAX_NAME_NODES {
            return;
        }
        if let Some(limits) = node.get::<Array<'_>>(LIMITS) {
            let mut ends =
                limits.iter::<hayro::hayro_syntax::object::String<'_>>();
            if let (Some(low), Some(high)) = (ends.next(), ends.next()) {
                let from =
                    wanted.partition_point(|name| *name < low.as_bytes());
                if wanted.get(from).is_none_or(|name| *name > high.as_bytes())
                {
                    continue;
                }
            }
        }
        if let Some(names) = node.get::<Array<'_>>(NAMES) {
            let mut pairs = names.raw_iter();
            while let (Some(key), Some(value)) = (pairs.next(), pairs.next())
            {
                looked += 1;
                if looked > MAX_NAMES_LOOKED {
                    return;
                }
                let Some(Object::String(key)) = resolved(key, xref) else {
                    continue;
                };
                if wanted.binary_search(&key.as_bytes()).is_ok()
                    && !found.contains_key(key.as_bytes())
                    && let Some(dest) =
                        resolved(value, xref).and_then(named_dest)
                {
                    found.insert(key.as_bytes().into(), dest);
                }
            }
        }
        if depth + 1 < MAX_NAME_DEPTH
            && let Some(kids) = node.get::<Array<'_>>(KIDS)
        {
            // No more than the nodes left to look at.
            let room = MAX_NAME_NODES.saturating_sub(nodes + stack.len());
            for kid in kids.raw_iter().take(room) {
                let kid = match kid {
                    MaybeRef::Ref(at) => {
                        let id = ObjectIdentifier::from(at);
                        if !seen.insert(id) {
                            continue;
                        }
                        xref.get::<Dict<'_>>(id)
                    }
                    MaybeRef::NotRef(Object::Dict(kid)) => Some(kid),
                    MaybeRef::NotRef(_) => None,
                };
                if let Some(kid) = kid {
                    stack.push((kid, depth + 1));
                }
            }
        }
    }
}

/// The height `dest` leads to on `page`, as a share of its height from its
/// top as shown, placed as the page shows; its top for a destination naming
/// none.
fn height(page: &hayro::hayro_syntax::page::Page<'_>, dest: Dest) -> f32 {
    let Some(top) = dest.top else {
        return 0.0;
    };
    let left = dest.left.unwrap_or(page.crop_box().x0);
    let shown =
        page.initial_transform(true).to_kurbo() * Point::new(left, top);
    let height = f64::from(page.render_dimensions().1);
    let y = shown.y / height;
    if y.is_finite() {
        y.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}
