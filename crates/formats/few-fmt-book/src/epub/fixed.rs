//! Books laid out fixed whose every page is a picture: comics and manga as
//! converters and publishers make them (a page an `img`, or an SVG holding an
//! `image`). Each page's pictures become the comic's pages, each with the
//! size its page gives it and the side of a spread its page sits on.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;

use few_doc::book::UnitPlace;
use few_doc::{Heading, HeadingAt};
use few_fmt_html::{NodeId, Tree};
use few_fmt_image::MAX_SIDE_PX;

use super::contents::Listed;
use super::package::{Item, MAX_PACKAGE_BYTES, Package, read_tree};
use super::xml::{elements, named, resolve};
use super::{MAX_SCANNED, MAX_UNITS, Part, part_of};
use crate::archive::Archive;
use crate::comic::{FixedBook, Size};

/// Where XLink's attributes are, an SVG `image`'s `href` among them.
const XLINK: &str = "http://www.w3.org/1999/xlink";

/// Where a page sits in a spread, as its book says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Centre,
    Unsaid,
}

/// The comic `package`'s book makes, when it is laid out fixed and every page
/// of its reading order (its linear pages, then the others) is a picture or
/// names one: its pages those pictures in that order (a page naming two
/// giving two, each source once), each with the size its page gives it;
/// paired as its pages say they sit; with its contents (`listed`) at each
/// entry's page's first picture. `None` for any other book, or past
/// [`MAX_SCANNED`] bytes of pages or [`MAX_UNITS`] pictures: it reads as
/// text.
pub(crate) fn book<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
    package: &Package,
    listed: &[Listed],
) -> Option<FixedBook> {
    if !package.fixed {
        return None;
    }
    let spine: Vec<(&Item, &str, bool)> = package
        .spine
        .iter()
        .filter_map(|itemref| {
            let item = package.item(&itemref.idref)?;
            Some((item, itemref.properties.as_str(), itemref.linear))
        })
        .collect();
    let linear = spine.iter().filter(|(_, _, linear)| *linear);
    let others = spine.iter().filter(|(_, _, linear)| !*linear);
    let (mut pages, mut sizes, mut sides) =
        (Vec::new(), Vec::new(), Vec::new());
    // Each page's first picture, by the page's path.
    let mut firsts: HashMap<String, u32> = HashMap::new();
    let mut scanned = 0u64;
    for &(item, properties, _) in linear.chain(others) {
        let named = match part_of(package, item) {
            Part::Picture { path } => vec![(path, None)],
            Part::Page { path, .. } => {
                let size = archive.find(&path)?.size();
                scanned = scanned.saturating_add(size);
                if size > MAX_PACKAGE_BYTES || scanned > MAX_SCANNED {
                    return None;
                }
                let tree = read_tree(archive, &path).ok()?;
                pictures_on(&tree, |href| {
                    resolve(&path, href).map(|(picture, _)| picture)
                })
            }
            Part::Front | Part::Unshown => return None,
        };
        let found: Vec<(usize, Option<Size>)> = named
            .into_iter()
            .filter_map(|(path, size)| Some((archive.position(&path)?, size)))
            .collect();
        if found.is_empty() {
            return None;
        }
        firsts
            .entry(item.path.clone())
            .or_insert(pages.len() as u32);
        let side = side_of(properties);
        for (entry, size) in found {
            pages.push(entry);
            sizes.push(size);
            sides.push(side);
        }
        if pages.len() > MAX_UNITS {
            return None;
        }
    }
    if pages.is_empty() {
        return None;
    }
    let mut contents: Vec<Heading> = listed
        .iter()
        .filter_map(|entry| {
            let unit = *firsts.get(&entry.path)?;
            Some(Heading {
                level: entry.level,
                at: HeadingAt::Unit(UnitPlace { unit, y: 0.0 }),
                title: entry.title.clone(),
            })
        })
        .collect();
    contents.sort_by_key(|heading| match heading.at {
        HeadingAt::Unit(place) => place.unit,
        HeadingAt::Text(_) => 0,
    });
    let format = match package.version.as_str() {
        "" => "EPUB".to_owned(),
        version => format!("EPUB {version}"),
    };
    Some(FixedBook {
        pairs: pairs(&sides, package.right_to_left, package.spread_none),
        pages,
        sizes,
        right_to_left: package.right_to_left,
        format,
        title: package.title.clone(),
        authors: package.authors.clone(),
        language: package.language.clone(),
        publisher: package.publisher.clone(),
        series: package.series.clone(),
        contents: (!contents.is_empty()).then(|| Arc::from(contents)),
        in_place: false,
        len: 0,
        name: String::new(),
    })
}

/// The pictures page `tree` names, as `picture` finds each from its link (its
/// path in an EPUB's archive, a MOBI's picture number), in order and each
/// once (`img`'s `src`, an SVG `image`'s `href`), each with the size the page
/// gives it: a page of one picture its `viewport`, else its SVG's `viewBox`,
/// else the picture's own `width` and `height`; a page of more each picture's
/// own.
pub(crate) fn pictures_on<K: Clone + Eq + Hash>(
    tree: &Tree,
    picture: impl Fn(&str) -> Option<K>,
) -> Vec<(K, Option<Size>)> {
    let body = named(tree, tree.document(), "body")
        .next()
        .unwrap_or_else(|| tree.document());
    let mut seen = HashSet::new();
    let mut found: Vec<(K, NodeId)> = Vec::new();
    for e in elements(tree, body) {
        let href = match tree.local_name(e) {
            Some("img") => tree.attr(e, "src"),
            Some("image") => tree
                .attr_in(e, XLINK, "href")
                .or_else(|| tree.attr(e, "href")),
            _ => None,
        };
        if let Some(picture) = href.and_then(&picture)
            && seen.insert(picture.clone())
        {
            found.push((picture, e));
        }
    }
    let alone = found.len() == 1;
    let viewport = if alone { viewport(tree) } else { None };
    found
        .into_iter()
        .map(|(picture, e)| {
            let own =
                || size(tree.attr(e, "width")?, tree.attr(e, "height")?);
            let size = if alone {
                viewport.or_else(|| view_box(tree, e)).or_else(own)
            } else {
                own()
            };
            (picture, size)
        })
        .collect()
}

/// The size a page's `viewport` meta gives it: `width=W, height=H`.
fn viewport(tree: &Tree) -> Option<Size> {
    let meta = named(tree, tree.document(), "meta").find(|&meta| {
        tree.attr(meta, "name")
            .is_some_and(|name| name.trim().eq_ignore_ascii_case("viewport"))
    })?;
    let (mut width, mut height) = (None, None);
    for part in tree.attr(meta, "content")?.split([',', ';']) {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "width" => width = Some(value),
            "height" => height = Some(value),
            _ => {}
        }
    }
    size(width?, height?)
}

/// The size the `viewBox` of the SVG holding `e` gives it: `0 0 W H`.
fn view_box(tree: &Tree, e: NodeId) -> Option<Size> {
    let svg = std::iter::successors(tree.parent(e), |&n| tree.parent(n))
        .find(|&n| tree.local_name(n) == Some("svg"))?;
    let values: Vec<&str> = tree
        .attr(svg, "viewBox")?
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|value| !value.is_empty())
        .collect();
    match values[..] {
        [_, _, width, height] => size(width, height),
        _ => None,
    }
}

/// `width` by `height`, each a number of pixels (`px` after it or not) from 1
/// to [`MAX_SIDE_PX`], rounded.
fn size(width: &str, height: &str) -> Option<Size> {
    let side = |text: &str| {
        let text = text.trim();
        let number: f64 = text
            .strip_suffix("px")
            .unwrap_or(text)
            .trim()
            .parse()
            .ok()?;
        (number.is_finite()
            && (1.0..=f64::from(MAX_SIDE_PX)).contains(&number))
        .then(|| number.round() as u32)
    };
    Some((side(width)?, side(height)?))
}

/// Where a page with `properties` sits in a spread: `page-spread-left`,
/// `-right` (with `rendition:` before them or not),
/// `rendition:page-spread-center`.
fn side_of(properties: &str) -> Side {
    for token in properties.split_ascii_whitespace() {
        match token {
            "page-spread-left" | "rendition:page-spread-left" => {
                return Side::Left;
            }
            "page-spread-right" | "rendition:page-spread-right" => {
                return Side::Right;
            }
            "rendition:page-spread-center" => return Side::Centre,
            _ => {}
        }
    }
    Side::Unsaid
}

/// Whether each page pairs with the next, as a book says where its pages sit:
/// none when it says its pages are never shown side by side (`spread_none`);
/// else, when any page says its side, a page on the side its reading starts
/// from (the right when it reads right to left) pairs with a page on the
/// other side right after it, and a centred page stands alone. A page saying
/// no side takes the next place free, as readers place it: the side reading
/// starts from after a page on the other side, a centred one or at the start,
/// else the other side. `None` when no page says its side: the comic pairs
/// its pages by their shapes.
fn pairs(
    sides: &[Side],
    right_to_left: bool,
    spread_none: bool,
) -> Option<Box<[bool]>> {
    if spread_none {
        return Some(vec![false; sides.len()].into());
    }
    if sides.iter().all(|&side| side == Side::Unsaid) {
        return None;
    }
    let (start, end) = if right_to_left {
        (Side::Right, Side::Left)
    } else {
        (Side::Left, Side::Right)
    };
    let mut free = start;
    let placed: Vec<Side> = sides
        .iter()
        .map(|&side| {
            let at = if side == Side::Unsaid { free } else { side };
            free = if at == start { end } else { start };
            at
        })
        .collect();
    Some(
        (0..placed.len())
            .map(|p| placed[p] == start && placed.get(p + 1) == Some(&end))
            .collect(),
    )
}
