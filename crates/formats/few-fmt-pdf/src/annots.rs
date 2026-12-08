//! The web links a page's annotations make: where each lies on the page as it
//! shows, and where it leads. Links to places in the file (`GoTo`, `/Dest`)
//! and other actions stay text.

use few_doc::MAX_LINK_LEN;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::object::dict::keys::{
    A, ANNOTS, QUADPOINTS, RECT, S, SUBTYPE, URI,
};
use hayro::hayro_syntax::object::{Array, Dict, Name, Object};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::{Affine, Point};

use crate::outline::resolved;

/// The most annotations of a page looked at.
const MAX_ANNOTS_LOOKED: usize = 4096;

/// The most links of a page kept: the first ones.
const MAX_PAGE_LINKS: usize = 256;

/// The most boxes a link's `/QuadPoints` gives it.
const MAX_QUADS: usize = 32;

/// The schemes of the addresses kept as links.
const WEB_SCHEMES: [&str; 4] = ["http", "https", "ftp", "mailto"];

/// A web link a page's annotation makes: the boxes it lies over, in points as
/// the page shows (left, top, right, bottom; y down from its top), and where
/// it leads.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PageLink {
    pub(crate) rects: Vec<[f32; 4]>,
    pub(crate) uri: Box<str>,
}

impl PageLink {
    /// Whether the point `(x, y)` lies over it.
    pub(crate) fn holds(&self, (x, y): (f32, f32)) -> bool {
        self.rects
            .iter()
            .any(|&[x0, y0, x1, y1]| x >= x0 && x <= x1 && y >= y0 && y <= y1)
    }

    /// Whether any of it lies between heights `top` and `bottom`.
    pub(crate) fn meets(&self, top: f32, bottom: f32) -> bool {
        self.rects
            .iter()
            .any(|&[_, y0, _, y1]| y0 <= bottom && y1 >= top)
    }
}

/// The web links of `page`, read from its `/Annots`: `/Link` annotations
/// whose action is `/S /URI` to an `http`, `https`, `ftp` or `mailto` address
/// of no control character and at most [`MAX_LINK_LEN`] bytes, over their
/// `/QuadPoints` (each group of eight numbers a box) or else their `/Rect`.
/// The first [`MAX_PAGE_LINKS`] of [`MAX_ANNOTS_LOOKED`] annotations.
pub(crate) fn links_of(page: &Page<'_>) -> Vec<PageLink> {
    let Some(annots) = page.raw().get::<Array<'_>>(ANNOTS) else {
        return Vec::new();
    };
    let shown = page.initial_transform(true).to_kurbo();
    let mut links = Vec::new();
    for annot in annots.raw_iter().take(MAX_ANNOTS_LOOKED) {
        if links.len() >= MAX_PAGE_LINKS {
            break;
        }
        let Some(Object::Dict(annot)) = resolved(annot, page.xref()) else {
            continue;
        };
        if annot.get::<Name<'_>>(SUBTYPE).as_deref() != Some(b"Link") {
            continue;
        }
        let Some(action) = annot.get::<Dict<'_>>(A) else {
            continue;
        };
        if action.get::<Name<'_>>(S).as_deref() != Some(b"URI") {
            continue;
        }
        let Some(uri) = action
            .get::<hayro::hayro_syntax::object::String<'_>>(URI)
            .and_then(|uri| web(uri.as_bytes()))
        else {
            continue;
        };
        let rects = boxes(&annot, shown);
        if !rects.is_empty() {
            links.push(PageLink { rects, uri });
        }
    }
    links
}

/// `bytes` as a web address few links to: UTF-8 (lossily), not empty, no
/// longer than [`MAX_LINK_LEN`], no control character, of a web scheme (any
/// case).
fn web(bytes: &[u8]) -> Option<Box<str>> {
    if bytes.len() > MAX_LINK_LEN {
        return None;
    }
    let uri = String::from_utf8_lossy(bytes);
    if uri.is_empty()
        || uri.len() > MAX_LINK_LEN
        || uri.chars().any(char::is_control)
    {
        return None;
    }
    let (scheme, _) = uri.split_once(':')?;
    WEB_SCHEMES
        .iter()
        .any(|web| web.eq_ignore_ascii_case(scheme))
        .then(|| uri.into_owned().into_boxed_str())
}

/// The boxes `annot` lies over as the page shows (through `shown`): each
/// group of eight numbers of its `/QuadPoints` when they are whole groups,
/// else its `/Rect`. Boxes not wholly finite are left out.
fn boxes(annot: &Dict<'_>, shown: Affine) -> Vec<[f32; 4]> {
    let numbers = |key: &[u8], most: usize| -> Vec<f64> {
        annot
            .get::<Array<'_>>(key)
            .map(|array| array.iter::<f64>().take(most).collect())
            .unwrap_or_default()
    };
    // Whole groups of eight, or more of them than are kept (the first are).
    let most = 8 * MAX_QUADS;
    let quads = numbers(QUADPOINTS, most + 8);
    let whole =
        !quads.is_empty() && (quads.len() % 8 == 0 || quads.len() > most);
    let corners: Vec<Vec<Point>> = if whole {
        quads
            .as_chunks::<8>()
            .0
            .iter()
            .take(MAX_QUADS)
            .map(|quad| {
                quad.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[x, y]| Point::new(x, y))
                    .collect()
            })
            .collect()
    } else {
        match numbers(RECT, 5).as_slice() {
            &[x0, y0, x1, y1] => vec![vec![
                Point::new(x0, y0),
                Point::new(x1, y0),
                Point::new(x0, y1),
                Point::new(x1, y1),
            ]],
            _ => Vec::new(),
        }
    };
    corners
        .into_iter()
        .filter_map(|corners| {
            let shown: Vec<Point> =
                corners.into_iter().map(|corner| shown * corner).collect();
            let x0 = shown.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
            let x1 =
                shown.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
            let y0 = shown.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
            let y1 =
                shown.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
            let rect = [x0, y0, x1, y1].map(|n| n as f32);
            rect.iter().all(|n| n.is_finite()).then_some(rect)
        })
        .collect()
}
