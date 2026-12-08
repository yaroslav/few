//! What a comic's `ComicInfo.xml` (ComicRack's) says: its title, series,
//! writers, publisher, language, which way it reads, and of its pages which
//! stand alone, which are left out, which are bookmarked and how large each
//! is.

use few_doc::book::titled;
use few_fmt_html::{NodeId, Tree, parse_package};

use super::order::MAX_PAGES;
use crate::shared::{children_named, text_of};

/// What a comic's `ComicInfo.xml` says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ComicInfo {
    pub title: Option<Box<str>>,
    pub series: Option<Box<str>>,
    /// Its number in its series.
    pub number: Option<Box<str>>,
    pub writers: Vec<Box<str>>,
    pub publisher: Option<Box<str>>,
    pub language: Option<Box<str>>,
    /// It reads right to left (`Manga` is `YesAndRightToLeft`).
    pub right_to_left: bool,
    /// What it says of its pages, at most [`MAX_PAGES`] of them.
    pub pages: Vec<InfoPage>,
}

/// What a comic's `ComicInfo.xml` says of one of its pages.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct InfoPage {
    /// Which page, among the comic's pictures in reading order, from 0.
    pub image: u32,
    /// It stands alone: a cover, or a double page.
    pub alone: bool,
    /// It is left out, as ComicRack hides it.
    pub deleted: bool,
    /// A bookmark's title.
    pub bookmark: Option<Box<str>>,
    /// Its size, width and height, until its own bytes say.
    pub size: Option<(u32, u32)>,
}

impl ComicInfo {
    /// What `bytes`, a `ComicInfo.xml`, says: nothing when they hold no
    /// `ComicInfo` element. Every text is collapsed and cut as a heading's
    /// title is.
    pub(crate) fn read(bytes: &[u8]) -> ComicInfo {
        let tree = parse_package(bytes);
        let Some(root) = tree
            .children(tree.document())
            .find(|&n| tree.local_name(n) == Some("ComicInfo"))
        else {
            return ComicInfo::default();
        };
        let said = |name: &str| {
            children_named(&tree, root, name)
                .map(|n| titled(&text_of(&tree, n)))
                .find(|text| !text.is_empty())
        };
        let writers = said("Writer").map_or_else(Vec::new, |writers| {
            writers
                .split(',')
                .map(titled)
                .filter(|writer| !writer.is_empty())
                .collect()
        });
        ComicInfo {
            title: said("Title"),
            series: said("Series"),
            number: said("Number"),
            writers,
            publisher: said("Publisher"),
            language: said("LanguageISO"),
            right_to_left: said("Manga")
                .is_some_and(|m| m.eq_ignore_ascii_case("YesAndRightToLeft")),
            pages: pages(&tree, root),
        }
    }
}

/// What the `Page` elements under `root`'s `Pages` say, at most [`MAX_PAGES`]
/// of them.
fn pages(tree: &Tree, root: NodeId) -> Vec<InfoPage> {
    let mut out = Vec::new();
    for list in children_named(tree, root, "Pages") {
        for page in children_named(tree, list, "Page") {
            if out.len() >= MAX_PAGES {
                return out;
            }
            let Some(image) =
                tree.attr(page, "Image").and_then(|i| i.trim().parse().ok())
            else {
                continue;
            };
            let kinds = tree.attr(page, "Type").unwrap_or_default();
            let is = |kind: &str| {
                kinds
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .any(|k| k.eq_ignore_ascii_case(kind))
            };
            let double = tree
                .attr(page, "DoublePage")
                .is_some_and(|d| d.trim().eq_ignore_ascii_case("true"));
            let side = |name| {
                tree.attr(page, name)
                    .and_then(|s| s.trim().parse::<u32>().ok())
            };
            let size = match (side("ImageWidth"), side("ImageHeight")) {
                (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
                _ => None,
            };
            let bookmark = tree
                .attr(page, "Bookmark")
                .map(titled)
                .filter(|b| !b.is_empty());
            out.push(InfoPage {
                image,
                alone: double || is("FrontCover") || is("BackCover"),
                deleted: is("Deleted"),
                bookmark,
                size,
            });
        }
    }
    out
}
