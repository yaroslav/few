//! A page's pictures: `img` (and `picture`'s sources), inline `svg`, a
//! video's poster. A picture is a block of its own where it stands, at the
//! size the page gives it; a small one in a line of text is its alternative
//! text there; a picture at a web address is a line saying so, and a tracking
//! pixel or a spacer is nothing.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use few_doc::look::Part;
use few_doc::{Block, Lead, LinePictures, StyledLine};

use super::inline::{Look, is_space, push_marked, spaced};
use super::{Found, Kind, Lowerer};
use crate::picture::{
    PictureSlot, Src, data_bytes, percent_decoded, shown_size,
};
use crate::tree::{NodeId, NodeKind, Tree};

/// The tallest a picture in a line of text shows as its alternative text: two
/// rows of the 16-pixel cell few counts on before it knows the terminal's.
const IN_A_LINE: u32 = 32;

/// The tallest an inline SVG is left out at: one such row (an icon).
const ICON: u32 = 16;

/// The size an inline SVG that says none is shown at, as browsers show one.
const SVG_DEFAULT: (u32, u32) = (300, 150);

/// How many nodes after a picture are looked at for text sharing its line.
const LOOK_AHEAD: usize = 256;

/// The most bytes a picture in a book is read with: as many as a picture
/// piped in.
const MOST_PICTURE: u64 = 256 << 20;

/// Where a picture's bytes are, as a page names them.
enum Source {
    Local(PathBuf),
    Data(Box<str>),
    /// A file of the book a chapter is in, by its path from the chapter.
    Book(String),
    /// Not fetched: at an address few links to, or at one it hands nowhere
    /// (`None`: a `cid:` picture of a saved mail).
    Remote(Option<String>),
}

/// One candidate of a `srcset` (or `src`): its address and how large it is.
struct Candidate<'a> {
    url: &'a str,
    /// Its width in pixels (`300w`).
    width: Option<u32>,
    /// Its pixels to a CSS pixel (`2x`).
    density: f32,
}

/// A `srcset`'s candidates, as HTML splits them: an address (which may hold
/// commas) and its descriptor, between commas.
fn srcset(value: &str) -> Vec<Candidate<'_>> {
    let mut out = Vec::new();
    let mut rest = value;
    loop {
        rest = rest.trim_start_matches(|c: char| {
            c.is_ascii_whitespace() || c == ','
        });
        if rest.is_empty() {
            return out;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let mut url = &rest[..end];
        rest = &rest[end..];
        let mut descriptor = "";
        if url.ends_with(',') {
            url = url.trim_end_matches(',');
        } else {
            let comma = rest.find(',').unwrap_or(rest.len());
            descriptor = rest[..comma].trim();
            rest = &rest[comma..];
        }
        let mut candidate = Candidate {
            url,
            width: None,
            density: 1.0,
        };
        if let Some(w) = descriptor.strip_suffix('w') {
            candidate.width = w.trim().parse().ok();
        } else if let Some(x) = descriptor.strip_suffix('x') {
            candidate.density = x.trim().parse().unwrap_or(1.0);
        }
        if !url.is_empty() {
            out.push(candidate);
        }
    }
}

/// A `width` or `height` in CSS pixels: digits (a fraction left out); a
/// percentage or anything else says nothing.
fn pixels(value: Option<&str>) -> Option<u32> {
    let value = value?.trim();
    let digits = value
        .find(|c: char| !c.is_ascii_digit())
        .map_or(value, |end| &value[..end]);
    let rest = &value[digits.len()..];
    if digits.is_empty() || rest.starts_with('%') || rest.starts_with('e') {
        return None;
    }
    digits.get(..9.min(digits.len()))?.parse().ok()
}

/// A length in an SVG's `width` or `height`: a number, perhaps with `px`.
fn svg_length(value: Option<&str>) -> Option<u32> {
    let value = value?.trim();
    let number = value.strip_suffix("px").unwrap_or(value).trim();
    let n: f64 = number.parse().ok()?;
    (n.is_finite() && n > 0.0)
        .then(|| n.round().clamp(1.0, f64::from(u32::MAX)) as u32)
}

/// The width and height a `viewBox` gives.
fn view_box(value: Option<&str>) -> Option<(u32, u32)> {
    let numbers: Vec<f64> = value?
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [_, _, w, h] = numbers[..] else {
        return None;
    };
    (w > 0.0 && h > 0.0)
        .then(|| (w.round().max(1.0) as u32, h.round().max(1.0) as u32))
}

/// Whether element `n` ends the line of text it stands in.
fn ends_a_line(tree: &Tree, n: NodeId) -> bool {
    let name = tree.local_name(n).unwrap_or("");
    tree.is_html(n, name)
        && matches!(
            name,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "body"
                | "br"
                | "caption"
                | "center"
                | "dd"
                | "details"
                | "dialog"
                | "dir"
                | "div"
                | "dl"
                | "dt"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "hgroup"
                | "hr"
                | "html"
                | "legend"
                | "li"
                | "listing"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "p"
                | "plaintext"
                | "pre"
                | "search"
                | "section"
                | "summary"
                | "table"
                | "tbody"
                | "td"
                | "textarea"
                | "tfoot"
                | "th"
                | "thead"
                | "tr"
                | "ul"
                | "xmp"
                | "video"
                | "audio"
                | "iframe"
                | "embed"
                | "object"
                | "canvas"
        )
}

/// Whether element `n` is a picture: an `img`, or an inline `svg`.
fn is_picture(tree: &Tree, n: NodeId) -> bool {
    tree.is_html(n, "img")
        || (tree.is_svg(n) && tree.local_name(n) == Some("svg"))
}

/// Whether text that shows follows picture `n` in its line: before anything
/// ending the line, its block included, within a few hundred nodes. The
/// pictures the look passes on its way get the same answer in `known`, so a
/// line of pictures is looked along once.
fn text_follows(
    tree: &Tree,
    n: NodeId,
    known: &mut HashMap<NodeId, bool>,
) -> bool {
    if let Some(&follows) = known.get(&n) {
        return follows;
    }
    let mut passed = Vec::new();
    let follows = look_along(tree, n, &mut passed);
    for picture in passed {
        known.insert(picture, follows);
    }
    follows
}

/// Whether text that shows follows `n` in its line, each picture passed in
/// `passed`.
fn look_along(tree: &Tree, n: NodeId, passed: &mut Vec<NodeId>) -> bool {
    let mut at = n;
    let mut looked = 0;
    // The node after `at` once its children are done; `None` past its block.
    let after = |mut at: NodeId| -> Option<NodeId> {
        loop {
            if let Some(next) = tree.next_sibling(at) {
                return Some(next);
            }
            at = tree.parent(at)?;
            if tree.kind(at) != NodeKind::Element || ends_a_line(tree, at) {
                return None;
            }
        }
    };
    let mut next = after(at);
    while let Some(node) = next {
        looked += 1;
        if looked > LOOK_AHEAD {
            return false;
        }
        at = node;
        match tree.kind(at) {
            NodeKind::Text => {
                if tree
                    .text(at)
                    .is_some_and(|t| t.bytes().any(|b| !is_space(b)))
                {
                    return true;
                }
                next = after(at);
            }
            NodeKind::Element if ends_a_line(tree, at) => return false,
            // A picture shows no text: its line goes on past it.
            NodeKind::Element if is_picture(tree, at) => {
                passed.push(at);
                next = after(at);
            }
            NodeKind::Element => {
                next = tree.first_child(at).or_else(|| after(at))
            }
            _ => next = after(at),
        }
    }
    false
}

impl Lowerer<'_> {
    /// What a page names as a picture's address: a file beside it (in a
    /// book's chapter, a file of the book), its own bytes, or a web address;
    /// `None` for one leading nowhere.
    fn source(&self, url: &str) -> Option<Source> {
        let url = url.trim();
        if url
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            return Some(Source::Data(url.into()));
        }
        if self.files.is_some() && !super::links::has_scheme(url) {
            return (!url.is_empty()).then(|| Source::Book(url.to_owned()));
        }
        let Some(target) = self.links.target(url) else {
            // At an address few hands nowhere: shown as one it can't fetch
            // is.
            return super::links::has_scheme(url)
                .then_some(Source::Remote(None));
        };
        match target.strip_prefix("file://") {
            Some(path) => {
                let path = path.split(['?', '#']).next().unwrap_or("");
                let path = String::from_utf8_lossy(&percent_decoded(path))
                    .into_owned();
                #[cfg(windows)]
                let path = path.strip_prefix('/').unwrap_or(&path).to_owned();
                Some(Source::Local(PathBuf::from(path)))
            }
            None => Some(Source::Remote(Some(target))),
        }
    }

    /// The source an `img` shows, and its candidate's density: of every
    /// candidate its `srcset` and its `picture`'s sources name, the largest
    /// held beside the page (one look at the disk each), in the page or in
    /// the book (taken to be there: it is read once chosen); else its `src`.
    fn chosen(&self, img: NodeId) -> Option<(Source, f32)> {
        let tree = self.tree;
        let mut sets: Vec<&str> = Vec::new();
        if let Some(picture) =
            tree.parent(img).filter(|&p| tree.is_html(p, "picture"))
        {
            for source in tree.children(picture) {
                if source == img {
                    break;
                }
                if tree.is_html(source, "source")
                    && let Some(set) = tree.attr(source, "srcset")
                {
                    sets.push(set);
                }
            }
        }
        if let Some(set) = tree.attr(img, "srcset") {
            sets.push(set);
        }
        let mut best: Option<(f64, Source, f32)> = None;
        for set in sets {
            for candidate in srcset(set) {
                let source = match self.source(candidate.url) {
                    Some(Source::Local(path)) if path.is_file() => {
                        Source::Local(path)
                    }
                    Some(Source::Data(uri)) => Source::Data(uri),
                    Some(Source::Book(href)) => Source::Book(href),
                    _ => continue,
                };
                let size = candidate
                    .width
                    .map_or(f64::from(candidate.density), f64::from);
                if best.as_ref().is_none_or(|(most, ..)| size > *most) {
                    let density = if candidate.width.is_some() {
                        1.0
                    } else {
                        candidate.density
                    };
                    best = Some((size, source, density));
                }
            }
        }
        if let Some((_, source, density)) = best {
            return Some((source, density));
        }
        let src = tree.attr(img, "src")?;
        Some((self.source(src)?, 1.0))
    }

    /// An `img`: in a table's cell, its alternative text; else as the page
    /// shows it. A book's cover is never small: it is a picture of its own.
    pub(super) fn picture(&mut self, img: NodeId) {
        let tree = self.tree;
        let alt = tree.attr(img, "alt").map(spaced).unwrap_or_default();
        let width = pixels(tree.attr(img, "width"));
        let height = pixels(tree.attr(img, "height"));
        // Tracking pixels and spacers.
        if width.is_some_and(|w| w <= 2) || height.is_some_and(|h| h <= 2) {
            return;
        }
        let Some((source, density)) = self.chosen(img) else {
            return;
        };
        let remote = matches!(source, Source::Remote(_));
        if alt.is_empty() && remote {
            // Decorative, as a browser leaves a picture it can't fetch.
            return;
        }
        if self.flow.cell.is_some() {
            self.alt_in_line(img, &alt);
            return;
        }
        let cover = matches!(
            (&source, self.cover),
            (Source::Book(href), Some(cover)) if href == cover
        );
        let in_line = !cover && self.in_line(img);
        // A picture at a web address in a line of text is small: it is never
        // fetched.
        if in_line && (remote || self.small(&source, width, height, density))
        {
            self.alt_in_line(img, &alt);
            return;
        }
        let size = (width, height);
        match source {
            Source::Remote(url) => {
                // Leading where its link leads, else to the picture.
                let target = (self.link_stack.last())
                    .map(|(_, target)| target.to_string())
                    .or(url);
                self.picture_line(
                    img,
                    &shown_alt(&alt, None),
                    target.as_deref(),
                );
            }
            Source::Local(path) => {
                self.picture_block(
                    img,
                    Src::File(path),
                    alt,
                    size,
                    density,
                    false,
                );
            }
            Source::Data(uri) => {
                self.picture_block(
                    img,
                    Src::Data(uri),
                    alt,
                    size,
                    density,
                    false,
                );
            }
            Source::Book(href) => match self.book_file(&href) {
                Ok(file) => {
                    let src = Src::Book(file, href.into());
                    self.picture_block(img, src, alt, size, density, cover);
                }
                Err(reason) => {
                    let target =
                        self.link_stack.last().map(|(_, t)| t.to_string());
                    let text = shown_alt(&alt, Some(&reason));
                    self.picture_line(img, &text, target.as_deref());
                }
            },
        }
    }

    /// A picture shown as its line, `text`, dim, linked to `target`: where it
    /// stands, the line before it ended.
    fn picture_line(&mut self, n: NodeId, text: &str, target: Option<&str>) {
        self.end_line();
        let mut line = StyledLine::default();
        push_marked(&mut line, text, self.looks.dim, target);
        let at = self.tree.line(n).max(self.hint);
        self.place(Part::Paragraph, line, Vec::new(), at);
    }

    /// The book's file `href` (a path from the chapter), found in the book
    /// once however many pictures name it: what fetches its bytes when it is
    /// drawn, none of them read here; or why they can't be read.
    fn book_file(&mut self, href: &str) -> Found {
        if let Some(read) = self.read.get(href) {
            return read.clone();
        }
        let read = match self.files {
            Some(files) => files.file(href, MOST_PICTURE).map_err(Box::from),
            None => Err(Box::from("not in the book")),
        };
        // Its entry with room for the list to grow: no bytes of the file.
        self.hold(href.len() + 2 * size_of::<(Box<str>, Found)>());
        self.read.insert(href.into(), read.clone());
        read
    }

    /// Whether picture `n` stands in a line of text: text before it in its
    /// line, or after it.
    fn in_line(&mut self, n: NodeId) -> bool {
        !self.flow.line.is_empty()
            || text_follows(self.tree, n, &mut self.follows)
    }

    /// Whether a picture in a line shows as its text there: at most two rows
    /// tall at the size the page gives it, its own size read from its file
    /// (its header) only for this.
    fn small(
        &mut self,
        source: &Source,
        width: Option<u32>,
        height: Option<u32>,
        density: f32,
    ) -> bool {
        if let Some(height) = height {
            return height <= IN_A_LINE;
        }
        let own = match source {
            Source::Remote(_) => return false,
            Source::Local(path) => few_fmt_image::picture_from_file(path)
                .ok()
                .map(|picture| picture.size_px()),
            Source::Data(uri) => data_bytes(uri)
                .and_then(|bytes| {
                    few_fmt_image::picture_in_memory(bytes.into()).ok()
                })
                .map(|picture| picture.size_px()),
            Source::Book(href) => self.book_picture_size(href),
        };
        own.is_some_and(|own| {
            shown_size(own, width, None, density).1 <= IN_A_LINE
        })
    }

    /// The size of the book's picture `href`, told once however many times
    /// the chapter names it; none when it is no picture few reads.
    fn book_picture_size(&mut self, href: &str) -> Option<(u32, u32)> {
        if let Some(&told) = self.sized.get(href) {
            return told;
        }
        let told = (self.book_file(href).ok()).and_then(|file| {
            few_fmt_image::picture_fetched(
                file.fetch,
                file.len,
                Path::new(href),
            )
            .ok()
        });
        let told = told.map(|picture| picture.size_px());
        self.hold(
            href.len() + 2 * size_of::<(Box<str>, Option<(u32, u32)>)>(),
        );
        self.sized.insert(href.into(), told);
        told
    }

    /// A picture's alternative text, dim, in the line it stands in; in a
    /// table's cell its line, `[image: ALT]`.
    fn alt_in_line(&mut self, img: NodeId, alt: &str) {
        let text = if self.flow.cell.is_some() {
            shown_alt(alt, None)
        } else {
            alt.to_owned()
        };
        if !text.is_empty() {
            self.put(img, &text, Look::DIM);
        }
    }

    /// A picture block where `n` stands: the line before it ends, and the
    /// text after it goes on below it. A book's `cover` is a picture of its
    /// own, not among the lines.
    fn picture_block(
        &mut self,
        n: NodeId,
        src: Src,
        alt: String,
        (width, height): (Option<u32>, Option<u32>),
        density: f32,
        cover: bool,
    ) {
        self.end_line();
        let at = self.tree.line(n).max(self.hint);
        // Placed as a paragraph is: an item's marker before it.
        if let Some(item) = self.flow.item.take() {
            let first = Part::Item {
                depth: item.depth,
                marker: item.marker,
            };
            self.emit(
                first,
                StyledLine::default(),
                Vec::new(),
                &item.outer,
                at,
            );
        }
        self.space_before(&Part::Paragraph);
        let nesting = self.top().clone();
        let indent = self.lead_now().cols();
        let link = self.link_stack.last().map(|(_, target)| target.clone());
        let file_link = match &src {
            Src::File(path) => Some(super::links::file_url(path)),
            Src::Data(_) | Src::Svg(_) | Src::Book(..) => {
                link.as_deref().map(str::to_owned)
            }
        };
        // Its line, what it shows as where pictures show as lines.
        let mut text = StyledLine::default();
        push_marked(
            &mut text,
            &shown_alt(&alt, None),
            self.looks.dim,
            file_link.as_deref(),
        );
        let line = few_doc::look::render(
            &Part::Paragraph,
            text,
            &nesting,
            self.looks,
        )
        .into_iter()
        .next();
        let slot = self.out.pictures.len() as u32;
        let own = match &src {
            Src::File(path) => path.as_os_str().len(),
            Src::Data(uri) => uri.len(),
            Src::Svg(bytes) => bytes.len(),
            // Its name: its bytes stay in the book until it is drawn.
            Src::Book(_, name) => name.len(),
        };
        // Its slot with room for the list to grow, what the document keeps of
        // it beside the slot, and what the slot holds: its address, its text,
        // its link and what holds it (its levels, at most `MAX_LEVELS` of 4
        // bytes).
        let levels = if nesting.is_empty() {
            0
        } else {
            super::MAX_LEVELS * 4
        };
        let link = file_link.as_ref().map_or(0, String::len);
        // Its line's lead goes before each of its rows too.
        let lead = match &line {
            Some(Block::Formed(formed)) => formed.lead().clone(),
            _ => Lead::default(),
        };
        let lead_bytes = 4 * usize::from(lead.cols());
        let kept = 2 * size_of::<PictureSlot>()
            + LinePictures::<PictureSlot>::HELD_EACH;
        self.hold(kept + own + alt.len() + link + levels + lead_bytes);
        self.out.pictures.push(PictureSlot {
            src,
            alt: alt.into_boxed_str(),
            width,
            height,
            density,
            link: file_link.map(String::into_boxed_str),
            nesting,
            indent,
            lead: Arc::new(lead),
            cover,
            opened: OnceLock::new(),
        });
        if let Some(line) = line {
            self.push(line, Kind::Picture(slot), at);
        }
        self.flow.last = Some(Part::Paragraph);
        self.flow.low = self.flow.nestings.len() - 1;
    }

    /// An inline `svg`: left out when it is an icon (a row tall at most), its
    /// title in its line of text when two rows tall at most, else a picture
    /// of its own (300×150 when it says no size); nothing in a table's cell.
    pub(super) fn inline_svg(&mut self, svg: NodeId) {
        let tree = self.tree;
        if self.flow.cell.is_some() || tree.local_name(svg) != Some("svg") {
            return;
        }
        let boxed = view_box(tree.attr(svg, "viewBox"));
        let width = svg_length(tree.attr(svg, "width"));
        let height = svg_length(tree.attr(svg, "height"));
        let size = match (width, height, boxed) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some((bw, bh))) => {
                (w, shown_size((bw, bh), Some(w), None, 1.0).1)
            }
            (None, Some(h), Some((bw, bh))) => {
                (shown_size((bw, bh), None, Some(h), 1.0).0, h)
            }
            (None, None, Some(boxed)) => boxed,
            (Some(w), None, None) => (w, SVG_DEFAULT.1),
            (None, Some(h), None) => (SVG_DEFAULT.0, h),
            (None, None, None) => SVG_DEFAULT,
        };
        if size.1 <= ICON {
            return;
        }
        let alt = tree
            .children(svg)
            .find(|&c| tree.local_name(c) == Some("title"))
            .map(|t| spaced(&super::code::text_below(tree, t)))
            .unwrap_or_default();
        if size.1 <= IN_A_LINE && self.in_line(svg) {
            self.alt_in_line(svg, &alt);
            return;
        }
        let bytes: Arc<[u8]> = tree.svg_source(svg).into();
        let size = (Some(size.0), Some(size.1));
        self.picture_block(svg, Src::Svg(bytes), alt, size, 1.0, false);
    }

    /// A video's poster, when it is a picture beside the page (or in the
    /// book): before the video's line.
    pub(super) fn poster(&mut self, video: NodeId) {
        let Some(poster) = self.tree.attr(video, "poster") else {
            return;
        };
        let src = match self.source(poster) {
            Some(Source::Local(path)) => Src::File(path),
            Some(Source::Book(href)) => match self.book_file(&href) {
                Ok(file) => Src::Book(file, href.into()),
                Err(reason) => {
                    self.picture_line(
                        video,
                        &shown_alt("", Some(&reason)),
                        None,
                    );
                    return;
                }
            },
            _ => return,
        };
        self.picture_block(
            video,
            src,
            String::new(),
            (None, None),
            1.0,
            false,
        );
    }
}

/// A picture's line: `[image: ALT]`, `[image]` with none, and the reason it
/// can't be shown after a dash.
pub(crate) fn shown_alt(alt: &str, reason: Option<&str>) -> String {
    match (alt.is_empty(), reason) {
        (false, Some(reason)) => format!("[image: {alt} — {reason}]"),
        (true, Some(reason)) => format!("[image — {reason}]"),
        (false, None) => format!("[image: {alt}]"),
        (true, None) => "[image]".to_owned(),
    }
}
