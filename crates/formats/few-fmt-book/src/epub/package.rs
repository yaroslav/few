//! A book's package: its container, what its package document says of it
//! (metadata, manifest, spine, guide), and the locks on it.

use std::collections::HashMap;

use few_doc::book::titled;
use few_fmt_html::{NodeId, Tree, parse_package};

use super::BookError;
use super::xml::{children_named, has_token, named, resolve, text_of};
use crate::archive::{Archive, ZipError};

/// The most bytes a package document (the container, the package, the nav,
/// the NCX, a cover page) is read to: past it the book is damaged.
pub(crate) const MAX_PACKAGE_BYTES: u64 = 4 << 20;

/// What locks a book against few: files only a store's reader opens.
const LOCKS: [&str; 3] = [
    "META-INF/rights.xml",
    "META-INF/sinf.xml",
    "META-INF/license.lcpl",
];

/// Where a book says which files it encrypted.
const ENCRYPTION: &str = "META-INF/encryption.xml";

/// Where a book tells Apple's reader how to show it (whether it is laid out
/// fixed among it).
const APPLE_OPTIONS: &str = "META-INF/com.apple.ibooks.display-options.xml";

/// The encryptions that only obfuscate a font: such a book opens, as few
/// draws no fonts.
const OBFUSCATION: [&str; 2] = [
    "http://www.idpf.org/2008/embedding",
    "http://ns.adobe.com/pdf/enc#RC",
];

/// The names of a font's files, by their extension.
const FONTS: [&str; 6] = ["ttf", "otf", "woff", "woff2", "ttc", "pfb"];

/// What a book's package says.
#[derive(Debug, Default)]
pub(crate) struct Package {
    /// Its EPUB version, as written (`3.0`).
    pub(crate) version: String,
    pub(crate) title: Option<Box<str>>,
    pub(crate) authors: Vec<Box<str>>,
    pub(crate) language: Option<Box<str>>,
    pub(crate) publisher: Option<Box<str>>,
    /// Its series, and its place in it.
    pub(crate) series: Option<(Box<str>, Option<Box<str>>)>,
    /// Its files, in the manifest's order.
    pub(crate) items: Vec<Item>,
    /// Their places among `items`, by id.
    by_id: HashMap<String, usize>,
    /// Its reading order.
    pub(crate) spine: Vec<Itemref>,
    /// The NCX the spine names, by id.
    pub(crate) toc: Option<String>,
    /// The page the guide names as the cover's.
    pub(crate) guide_cover: Option<String>,
    /// What EPUB 2's `meta name="cover"` names: an item's id, or a path.
    pub(crate) cover_meta: Option<String>,
    /// Whether its pages are laid out fixed (`rendition:layout`
    /// `pre-paginated`, EPUB 2's `fixed-layout` `meta`, or Apple's display
    /// options).
    pub(crate) fixed: bool,
    /// Whether its pages follow each other right to left (its spine's
    /// `page-progression-direction`).
    pub(crate) right_to_left: bool,
    /// Whether it says its pages are never shown two side by side
    /// (`rendition:spread` `none`).
    pub(crate) spread_none: bool,
}

/// A file of the book, as its manifest lists it.
#[derive(Debug)]
pub(crate) struct Item {
    /// Its path in the archive.
    pub(crate) path: String,
    pub(crate) media: String,
    pub(crate) properties: String,
    pub(crate) fallback: Option<String>,
}

/// A place in the reading order.
#[derive(Debug)]
pub(crate) struct Itemref {
    pub(crate) idref: String,
    pub(crate) linear: bool,
    /// Its properties: where its page sits in a spread (`page-spread-left`),
    /// among them.
    pub(crate) properties: String,
}

impl Package {
    /// The item `id` names.
    pub(crate) fn item(&self, id: &str) -> Option<&Item> {
        self.by_id.get(id).map(|&at| &self.items[at])
    }

    /// The item at `path`.
    pub(crate) fn item_at(&self, path: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.path == path)
    }

    /// The first item whose properties hold `property`.
    pub(crate) fn with_property(&self, property: &str) -> Option<&Item> {
        self.items
            .iter()
            .find(|item| has_token(&item.properties, property))
    }
}

/// The tree of package document `path` in `archive`, read to
/// [`MAX_PACKAGE_BYTES`].
pub(crate) fn read_tree<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
    path: &str,
) -> Result<Tree, BookError> {
    let entry = archive.find(path).ok_or(BookError::Damaged)?;
    let bytes =
        archive
            .read(entry, MAX_PACKAGE_BYTES)
            .map_err(|e| match e {
                ZipError::Locked => BookError::Locked,
                _ => BookError::Damaged,
            })?;
    Ok(parse_package(&bytes))
}

/// The book's package, read from the package document its container names;
/// refused when the book is locked.
pub(crate) fn package<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
) -> Result<Package, BookError> {
    if LOCKS.iter().any(|lock| archive.find(lock).is_some()) {
        return Err(BookError::Locked);
    }
    let container = read_tree(archive, "META-INF/container.xml")?;
    let rootfiles: Vec<NodeId> =
        named(&container, container.document(), "rootfile").collect();
    let rootfile = rootfiles
        .iter()
        .find(|&&r| {
            container.attr(r, "media-type")
                == Some("application/oebps-package+xml")
        })
        .or(rootfiles.first())
        .ok_or(BookError::Damaged)?;
    let path = container
        .attr(*rootfile, "full-path")
        .and_then(|path| resolve("", path))
        .map(|(path, _)| path)
        .ok_or(BookError::Damaged)?;
    let opf = read_tree(archive, &path)?;
    let mut package = read_package(&opf, &path);
    if archive.find(ENCRYPTION).is_some() && encrypted(archive, &package)? {
        return Err(BookError::Locked);
    }
    package.fixed |=
        archive.find(APPLE_OPTIONS).is_some() && fixed_for_apple(archive);
    Ok(package)
}

/// Whether the book encrypts anything but its fonts' obfuscation.
fn encrypted<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
    package: &Package,
) -> Result<bool, BookError> {
    let tree = read_tree(archive, ENCRYPTION)?;
    for data in named(&tree, tree.document(), "EncryptedData") {
        let algorithm = named(&tree, data, "EncryptionMethod")
            .find_map(|method| tree.attr(method, "Algorithm"))
            .unwrap_or_default();
        if OBFUSCATION.contains(&algorithm.trim()) {
            continue;
        }
        let uri = named(&tree, data, "CipherReference")
            .find_map(|r| tree.attr(r, "URI"));
        let font = uri
            .and_then(|uri| resolve("", uri))
            .is_some_and(|(path, _)| is_font(package, &path));
        if !font {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the file at `path` is a font: by its media type, or by its name.
fn is_font(package: &Package, path: &str) -> bool {
    let typed = package.item_at(path).is_some_and(|item| {
        item.media.contains("font") || item.media.contains("opentype")
    });
    let extension = path
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    typed || extension.is_some_and(|ext| FONTS.contains(&ext.as_str()))
}

/// What package document `opf`, at `path`, says.
fn read_package(opf: &Tree, path: &str) -> Package {
    let root = opf.document();
    let mut package = Package::default();
    if let Some(element) = named(opf, root, "package").next() {
        package.version = opf
            .attr(element, "version")
            .unwrap_or_default()
            .trim()
            .to_owned();
    }
    if let Some(metadata) = named(opf, root, "metadata").next() {
        read_metadata(opf, metadata, &mut package);
    }
    if let Some(manifest) = named(opf, root, "manifest").next() {
        for item in named(opf, manifest, "item") {
            let (Some(id), Some(href)) =
                (opf.attr(item, "id"), opf.attr(item, "href"))
            else {
                continue;
            };
            let Some((item_path, _)) = resolve(path, href) else {
                continue;
            };
            let at = package.items.len();
            package.by_id.entry(id.to_owned()).or_insert(at);
            package.items.push(Item {
                path: item_path,
                media: opf
                    .attr(item, "media-type")
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                properties: opf
                    .attr(item, "properties")
                    .unwrap_or_default()
                    .to_owned(),
                fallback: opf.attr(item, "fallback").map(str::to_owned),
            });
        }
    }
    if let Some(spine) = named(opf, root, "spine").next() {
        package.toc = opf.attr(spine, "toc").map(str::to_owned);
        package.right_to_left = opf
            .attr(spine, "page-progression-direction")
            .is_some_and(|direction| direction.trim() == "rtl");
        for itemref in children_named(opf, spine, "itemref") {
            if let Some(idref) = opf.attr(itemref, "idref") {
                package.spine.push(Itemref {
                    idref: idref.to_owned(),
                    linear: opf.attr(itemref, "linear").map(str::trim)
                        != Some("no"),
                    properties: opf
                        .attr(itemref, "properties")
                        .unwrap_or_default()
                        .to_owned(),
                });
            }
        }
    }
    if let Some(guide) = named(opf, root, "guide").next() {
        package.guide_cover = named(opf, guide, "reference")
            .find(|&r| {
                opf.attr(r, "type")
                    .is_some_and(|t| t.eq_ignore_ascii_case("cover"))
            })
            .and_then(|r| opf.attr(r, "href"))
            .and_then(|href| resolve(path, href))
            .map(|(path, _)| path);
    }
    package
}

/// The book's metadata, from `metadata`: its title, authors, language,
/// publisher and series, and whether it says it is laid out fixed.
fn read_metadata(opf: &Tree, metadata: NodeId, package: &mut Package) {
    // EPUB 3's refinements: what each `meta` says of the element whose id it
    // names.
    let mut refines: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut properties: Vec<(String, String, Option<String>)> = Vec::new();
    for meta in named(opf, metadata, "meta") {
        let value = text_of(opf, meta);
        if let Some(property) = opf.attr(meta, "property") {
            let property = property.trim().to_owned();
            match opf.attr(meta, "refines") {
                Some(target) => refines
                    .entry(target.trim().trim_start_matches('#').to_owned())
                    .or_default()
                    .push((property, value.trim().to_owned())),
                None => properties.push((
                    property,
                    value.trim().to_owned(),
                    opf.attr(meta, "id").map(str::to_owned),
                )),
            }
        } else if let (Some(name), Some(content)) =
            (opf.attr(meta, "name"), opf.attr(meta, "content"))
        {
            match name.trim() {
                "cover" => {
                    package.cover_meta = Some(content.trim().to_owned())
                }
                // EPUB 2's own way of saying so.
                "fixed-layout" if content.trim() == "true" => {
                    package.fixed = true
                }
                "calibre:series" if package.series.is_none() => {
                    package.series = Some((titled(content), None));
                }
                "calibre:series_index" => {
                    if let Some((_, index)) = &mut package.series {
                        *index = Some(titled(content));
                    } else {
                        package.series =
                            Some(("".into(), Some(titled(content))));
                    }
                }
                _ => {}
            }
        }
    }
    let refined = |element: NodeId, property: &str| {
        let id = opf.attr(element, "id")?;
        let said = refines.get(id.trim())?;
        said.iter()
            .find(|(p, _)| p == property)
            .map(|(_, value)| value.as_str())
    };
    // The title: the one refined as the main title, else the first.
    let titles: Vec<NodeId> = named(opf, metadata, "title").collect();
    let main = titles
        .iter()
        .find(|&&t| refined(t, "title-type") == Some("main"))
        .or(titles.first());
    package.title = main
        .map(|&t| titled(&text_of(opf, t)))
        .filter(|title| !title.is_empty());
    // The authors: the creators whose role is an author's or not said, all of
    // them when none is.
    let creators: Vec<NodeId> = named(opf, metadata, "creator").collect();
    let role = |c: NodeId| {
        opf.attr_in(c, "http://www.idpf.org/2007/opf", "role")
            .or_else(|| refined(c, "role"))
            .map(str::trim)
    };
    let authors: Vec<NodeId> = creators
        .iter()
        .copied()
        .filter(|&c| role(c).is_none_or(|role| role == "aut"))
        .collect();
    let authors = if authors.is_empty() {
        creators
    } else {
        authors
    };
    package.authors = authors
        .iter()
        .map(|&c| titled(&text_of(opf, c)))
        .filter(|name| !name.is_empty())
        .collect();
    package.language = named(opf, metadata, "language")
        .map(|l| titled(&text_of(opf, l)))
        .find(|l| !l.is_empty());
    package.publisher = named(opf, metadata, "publisher")
        .map(|p| titled(&text_of(opf, p)))
        .find(|p| !p.is_empty());
    // EPUB 3's series: a collection refined as a series, its position refined
    // too.
    let collection = properties
        .iter()
        .filter(|(property, _, _)| property == "belongs-to-collection")
        .find(|(_, _, id)| {
            id.as_ref().is_some_and(|id| {
                refines.get(id.as_str()).is_some_and(|said| {
                    said.iter()
                        .any(|(p, v)| p == "collection-type" && v == "series")
                })
            })
        });
    if let Some((_, name, id)) = collection {
        let position = id
            .as_ref()
            .and_then(|id| refines.get(id.as_str()))
            .and_then(|said| said.iter().find(|(p, _)| p == "group-position"))
            .map(|(_, v)| titled(v));
        package.series = Some((titled(name), position));
    }
    package.series =
        package.series.take().filter(|(name, _)| !name.is_empty());
    let said = |name: &str, value: &str| {
        properties
            .iter()
            .any(|(property, said, _)| property == name && said == value)
    };
    package.fixed |= said("rendition:layout", "pre-paginated");
    package.spread_none = said("rendition:spread", "none");
}

/// Whether Apple's display options say the book is laid out fixed.
fn fixed_for_apple<B: crate::archive::bytes::ArchiveBytes>(
    archive: &Archive<B>,
) -> bool {
    let Ok(tree) = read_tree(archive, APPLE_OPTIONS) else {
        return false;
    };
    named(&tree, tree.document(), "option").any(|option| {
        tree.attr(option, "name").map(str::trim) == Some("fixed-layout")
            && text_of(&tree, option).trim() == "true"
    })
}
