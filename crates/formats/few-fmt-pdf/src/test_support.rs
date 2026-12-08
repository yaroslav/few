//! Small PDFs built for tests: uncompressed objects, a classic
//! cross-reference table, text in Helvetica (one of the standard fonts, which
//! a PDF never needs to embed), in the other standard faces, in fonts of a
//! name and a descriptor of their own, or in Type 3 fonts of boxes; with an
//! outline, named destinations, page labels and link annotations.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;

/// Builds a small PDF a part at a time. Coordinates are a PDF's own: points
/// from the page's lower left corner, up and to the right. Parts after
/// [`page`](PdfBuilder::page) go on that page; they panic before it.
#[derive(Clone, Debug)]
pub struct PdfBuilder {
    version: String,
    pages: Vec<PageParts>,
    title: Option<Vec<u8>>,
    author: Option<Vec<u8>>,
    nesting: usize,
    junk: usize,
    broken_xref: bool,
    /// The fonts used besides Helvetica (`/F1`), in the order first used:
    /// `/F2` on.
    fonts: Vec<FontUse>,
    /// The codes each Type 3 font draws, by its descriptor's flags.
    type3: BTreeMap<u32, BTreeSet<u8>>,
    /// The outline's bookmarks at its top.
    outline: Vec<Bookmark>,
    /// Destinations named in the `/Names /Dests` tree.
    named: Vec<(String, Dest)>,
    /// Destinations named in the catalog's `/Dests` dictionary.
    old_named: Vec<(String, Dest)>,
    /// The page labels' ranges.
    labels: Vec<LabelRange>,
}

/// A bookmark of the outline: its title as the file holds it (PDFDocEncoding,
/// or UTF-16BE after `FE FF`), where it leads, and the bookmarks under it.
#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    /// Its title's bytes.
    pub title: Vec<u8>,
    /// Where it leads.
    pub dest: Dest,
    /// The bookmarks under it.
    pub kids: Vec<Bookmark>,
}

impl Bookmark {
    /// A bookmark titled `title` (written as its bytes) leading to `dest`,
    /// with none under it.
    #[must_use]
    pub fn to(title: &str, dest: Dest) -> Bookmark {
        Bookmark {
            title: title.as_bytes().to_vec(),
            dest,
            kids: Vec::new(),
        }
    }

    /// This bookmark with `kids` under it.
    #[must_use]
    pub fn with(self, kids: Vec<Bookmark>) -> Bookmark {
        Bookmark { kids, ..self }
    }
}

/// Where a bookmark leads. Pages are counted from 0; a page past the file's
/// last is written as a reference to no object.
#[derive(Clone, Debug, PartialEq)]
pub enum Dest {
    /// `[page /XYZ 0 top 0]`; no top is `null`.
    Xyz {
        /// The page.
        page: u32,
        /// The height on it, in its own points.
        top: Option<f32>,
    },
    /// `[page /Fit]`.
    Fit {
        /// The page.
        page: u32,
    },
    /// `[page /FitH top]`.
    FitH {
        /// The page.
        page: u32,
        /// The height on it.
        top: f32,
    },
    /// `[page /FitR left bottom right top]`.
    FitR {
        /// The page.
        page: u32,
        /// The box: left, bottom, right, top.
        rect: [f32; 4],
    },
    /// A string naming a destination (see [`PdfBuilder::named_destination`]).
    Named(String),
    /// A name naming a destination (see
    /// [`PdfBuilder::old_named_destination`]).
    OldNamed(String),
    /// Through a `GoTo` action.
    GoTo(Box<Dest>),
    /// `[index /XYZ 0 top 0]`: the page as its index, as some programs write
    /// it.
    PageIndex {
        /// The page.
        page: u32,
        /// The height on it.
        top: f32,
    },
}

/// A range of page labels, from page `from` on.
#[derive(Clone, Debug, PartialEq)]
pub struct LabelRange {
    /// Its first page, from 0.
    pub from: u32,
    /// Its numbers' style: `D`, `R`, `r`, `A` or `a`; none for its prefix
    /// alone.
    pub style: Option<char>,
    /// What comes before each number.
    pub prefix: Option<String>,
    /// The number of its first page (`/St`).
    pub start: Option<u32>,
}

/// A link annotation of a page.
#[derive(Clone, Debug)]
struct LinkPart {
    /// `/Rect`, or `/QuadPoints` when there are any.
    rect: [f32; 4],
    quads: Vec<[f32; 8]>,
    /// A URI, or a page to go to.
    to: LinkTo,
}

#[derive(Clone, Debug)]
enum LinkTo {
    Uri(String),
    Page(u32),
}

/// A face of the standard fonts every reader has: Helvetica's four, and
/// Courier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// Helvetica, as [`text`](PdfBuilder::text) writes it.
    Regular,
    /// Helvetica-Bold.
    Bold,
    /// Helvetica-Oblique.
    Italic,
    /// Helvetica-BoldOblique.
    BoldItalic,
    /// Courier.
    Fixed,
}

impl Face {
    fn base_font(self) -> &'static str {
        match self {
            Face::Regular => "Helvetica",
            Face::Bold => "Helvetica-Bold",
            Face::Italic => "Helvetica-Oblique",
            Face::BoldItalic => "Helvetica-BoldOblique",
            Face::Fixed => "Courier",
        }
    }
}

/// A font of a name of its own, not embedded (a reader draws it in a standard
/// font), with a descriptor holding what is given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSpec {
    /// Its `BaseFont` and `FontName`.
    pub name: &'static str,
    /// The descriptor's `Flags`.
    pub flags: Option<u32>,
    /// The descriptor's `FontWeight`.
    pub weight: Option<u32>,
    /// The descriptor's `ItalicAngle`.
    pub italic_angle: Option<f32>,
}

impl FontSpec {
    /// A font named `name`, its descriptor saying nothing more.
    #[must_use]
    pub fn named(name: &'static str) -> FontSpec {
        FontSpec {
            name,
            flags: None,
            weight: None,
            italic_angle: None,
        }
    }
}

/// A font a file uses besides Helvetica.
#[derive(Clone, Copy, Debug, PartialEq)]
enum FontUse {
    Face(Face),
    Spec(FontSpec),
    /// A Type 3 font of boxes, its descriptor's flags.
    Type3(u32),
}

#[derive(Clone, Debug)]
struct PageParts {
    size: (f32, f32),
    rotate: Option<i32>,
    crop: Option<[f32; 4]>,
    content: Vec<u8>,
    /// Each picture's width and height in pixels and its RGB bytes.
    images: Vec<(u32, u32, Vec<u8>)>,
    /// Its link annotations.
    links: Vec<LinkPart>,
}

impl Default for PdfBuilder {
    fn default() -> PdfBuilder {
        PdfBuilder::new()
    }
}

impl PdfBuilder {
    /// A PDF 1.7 of no pages.
    #[must_use]
    pub fn new() -> PdfBuilder {
        PdfBuilder {
            version: "1.7".to_owned(),
            pages: Vec::new(),
            title: None,
            author: None,
            nesting: 0,
            junk: 0,
            broken_xref: false,
            fonts: Vec::new(),
            type3: BTreeMap::new(),
            outline: Vec::new(),
            named: Vec::new(),
            old_named: Vec::new(),
            labels: Vec::new(),
        }
    }

    /// The version its header says, such as `"1.4"`.
    #[must_use]
    pub fn version(mut self, version: &str) -> PdfBuilder {
        version.clone_into(&mut self.version);
        self
    }

    /// A new page, `width` by `height` points.
    #[must_use]
    pub fn page(mut self, width: f32, height: f32) -> PdfBuilder {
        self.pages.push(PageParts {
            size: (width, height),
            rotate: None,
            crop: None,
            content: Vec::new(),
            images: Vec::new(),
            links: Vec::new(),
        });
        self
    }

    fn last(&mut self) -> &mut PageParts {
        self.pages.last_mut().expect("a page comes first")
    }

    /// The page shown turned `degrees` clockwise (`/Rotate`).
    #[must_use]
    pub fn rotate(mut self, degrees: i32) -> PdfBuilder {
        self.last().rotate = Some(degrees);
        self
    }

    /// The page shown cut to the box from `(x0, y0)` to `(x1, y1)`
    /// (`/CropBox`).
    #[must_use]
    pub fn crop(mut self, x0: f32, y0: f32, x1: f32, y1: f32) -> PdfBuilder {
        self.last().crop = Some([x0, y0, x1, y1]);
        self
    }

    /// `text` in Helvetica, `size` points large, its baseline starting at
    /// `(x, y)`. Characters WinAnsiEncoding lacks are written as `?`: it has
    /// Latin-1's, and in its place of Latin-1's control characters, among
    /// others, `•`, `–`, `—`, `…`, `‘`, `’`, `“` and `”`.
    #[must_use]
    pub fn text(self, x: f32, y: f32, size: f32, text: &str) -> PdfBuilder {
        self.shown_text("F1", x, y, size, text, 0)
    }

    /// `text` as [`text`](PdfBuilder::text) writes it, in the standard face
    /// `face`.
    #[must_use]
    pub fn text_in(
        mut self,
        face: Face,
        x: f32,
        y: f32,
        size: f32,
        text: &str,
    ) -> PdfBuilder {
        if face == Face::Regular {
            return self.text(x, y, size, text);
        }
        let name = self.font_name(FontUse::Face(face));
        self.shown_text(&name, x, y, size, text, 0)
    }

    /// `text` as [`text`](PdfBuilder::text) writes it, in a font of its own:
    /// named as `font` says, not embedded (drawn in a standard font), with a
    /// descriptor holding what `font` gives.
    #[must_use]
    pub fn text_in_font(
        mut self,
        font: FontSpec,
        x: f32,
        y: f32,
        size: f32,
        text: &str,
    ) -> PdfBuilder {
        let name = self.font_name(FontUse::Spec(font));
        self.shown_text(&name, x, y, size, text, 0)
    }

    /// `text` as [`text`](PdfBuilder::text) writes it, in a Type 3 font whose
    /// glyphs are boxes (a space none), each half the size wide, with a
    /// ToUnicode map telling the characters; its descriptor's `Flags` are
    /// `flags`. Texts of the same flags share one font.
    #[must_use]
    pub fn type3_text(
        mut self,
        flags: u32,
        x: f32,
        y: f32,
        size: f32,
        text: &str,
    ) -> PdfBuilder {
        let name = self.font_name(FontUse::Type3(flags));
        let codes = self.type3.entry(flags).or_default();
        codes.extend(text.chars().map(latin1));
        self.shown_text(&name, x, y, size, text, 0)
    }

    /// The resource name of `font`, given one the first time it is used.
    fn font_name(&mut self, font: FontUse) -> String {
        let at = match self.fonts.iter().position(|used| *used == font) {
            Some(at) => at,
            None => {
                self.fonts.push(font);
                self.fonts.len() - 1
            }
        };
        format!("F{}", at + 2)
    }

    /// Text as [`text`](PdfBuilder::text) writes it, but never painted
    /// (render mode 3), as the words a scanner's text recognition lays over a
    /// scanned page.
    #[must_use]
    pub fn invisible_text(
        self,
        x: f32,
        y: f32,
        size: f32,
        text: &str,
    ) -> PdfBuilder {
        self.shown_text("F1", x, y, size, text, 3)
    }

    fn shown_text(
        mut self,
        font: &str,
        x: f32,
        y: f32,
        size: f32,
        text: &str,
        mode: u8,
    ) -> PdfBuilder {
        let content = &mut self.last().content;
        let _ =
            write!(content, "BT {mode} Tr /{font} {size} Tf {x} {y} Td (");
        for c in text.chars() {
            match win_ansi(c) {
                byte @ (b'(' | b')' | b'\\') => {
                    content.extend_from_slice(&[b'\\', byte])
                }
                byte => content.push(byte),
            }
        }
        content.extend_from_slice(b") Tj ET\n");
        self
    }

    /// Content-stream operators written as they are, after what the page
    /// draws so far: `/F1` is Helvetica.
    #[must_use]
    pub fn content(mut self, operators: &str) -> PdfBuilder {
        let content = &mut self.last().content;
        content.extend_from_slice(operators.as_bytes());
        content.push(b'\n');
        self
    }

    /// A rectangle filled with the colour `rgb`, its lower left corner at
    /// `(x, y)`.
    #[must_use]
    pub fn rect(
        mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        rgb: [u8; 3],
    ) -> PdfBuilder {
        let [r, g, b] = rgb.map(|c| f32::from(c) / 255.0);
        let _ = writeln!(
            self.last().content,
            "q {r} {g} {b} rg {x} {y} {width} {height} re f Q"
        );
        self
    }

    /// A picture `size_px` large, its pixels `rgb` (3 bytes each, rows top
    /// down, written as they are, so fewer than it says makes a picture whose
    /// data is short), drawn over the box from `(x, y)`, `width` by `height`
    /// points.
    #[must_use]
    pub fn image(
        mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        size_px: (u32, u32),
        rgb: &[u8],
    ) -> PdfBuilder {
        let page = self.last();
        let name = page.images.len();
        page.images.push((size_px.0, size_px.1, rgb.to_vec()));
        let _ = writeln!(
            page.content,
            "q {width} 0 0 {height} {x} {y} cm /Im{name} Do Q"
        );
        self
    }

    /// The title in its information dictionary: these bytes, as the file
    /// holds them (PDFDocEncoding, or UTF-16BE after `FE FF`).
    #[must_use]
    pub fn title(mut self, bytes: impl AsRef<[u8]>) -> PdfBuilder {
        self.title = Some(bytes.as_ref().to_vec());
        self
    }

    /// The author in its information dictionary, as
    /// [`title`](PdfBuilder::title) writes it.
    #[must_use]
    pub fn author(mut self, bytes: impl AsRef<[u8]>) -> PdfBuilder {
        self.author = Some(bytes.as_ref().to_vec());
        self
    }

    /// The page tree `depth` levels deeper: that many page-tree nodes, each
    /// the only child of the one above, the last holding the pages.
    #[must_use]
    pub fn nested_tree(mut self, depth: usize) -> PdfBuilder {
        self.nesting = depth;
        self
    }

    /// `bytes` bytes of something else before the header, the offsets still
    /// counted from the header, as when a file comes with a mail's leftovers
    /// ahead of it.
    #[must_use]
    pub fn junk_before_header(mut self, bytes: usize) -> PdfBuilder {
        self.junk = bytes;
        self
    }

    /// A cross-reference table whose every offset is wrong, so a reader has
    /// to look for the objects itself.
    #[must_use]
    pub fn broken_xref(mut self) -> PdfBuilder {
        self.broken_xref = true;
        self
    }

    /// An outline of `bookmarks`, in order, each with those under it.
    #[must_use]
    pub fn outline(mut self, bookmarks: Vec<Bookmark>) -> PdfBuilder {
        self.outline = bookmarks;
        self
    }

    /// A destination named `name` in the `/Names /Dests` tree, where a string
    /// names it.
    #[must_use]
    pub fn named_destination(mut self, name: &str, dest: Dest) -> PdfBuilder {
        self.named.push((name.to_owned(), dest));
        self
    }

    /// A destination named `name` in the catalog's `/Dests` dictionary, where
    /// a name names it (as PDF 1.1 did).
    #[must_use]
    pub fn old_named_destination(
        mut self,
        name: &str,
        dest: Dest,
    ) -> PdfBuilder {
        self.old_named.push((name.to_owned(), dest));
        self
    }

    /// Page labels of `ranges`, in one `/Nums` array.
    #[must_use]
    pub fn page_labels(mut self, ranges: Vec<LabelRange>) -> PdfBuilder {
        self.labels = ranges;
        self
    }

    /// A link annotation on the current page to `uri`, over the box from
    /// `(x0, y0)` to `(x1, y1)`.
    #[must_use]
    pub fn uri_link(mut self, rect: [f32; 4], uri: &str) -> PdfBuilder {
        self.last().links.push(LinkPart {
            rect,
            quads: Vec::new(),
            to: LinkTo::Uri(uri.to_owned()),
        });
        self
    }

    /// A link annotation on the current page to `uri` over `quads` (each four
    /// corners, as `/QuadPoints` holds them), its `/Rect` the box round them
    /// all.
    #[must_use]
    pub fn uri_link_quads(
        mut self,
        quads: &[[f32; 8]],
        uri: &str,
    ) -> PdfBuilder {
        let xs = quads.iter().flat_map(|q| [q[0], q[2], q[4], q[6]]);
        let ys = quads.iter().flat_map(|q| [q[1], q[3], q[5], q[7]]);
        let rect = [
            xs.clone().fold(f32::INFINITY, f32::min),
            ys.clone().fold(f32::INFINITY, f32::min),
            xs.fold(f32::NEG_INFINITY, f32::max),
            ys.fold(f32::NEG_INFINITY, f32::max),
        ];
        self.last().links.push(LinkPart {
            rect,
            quads: quads.to_vec(),
            to: LinkTo::Uri(uri.to_owned()),
        });
        self
    }

    /// A link annotation on the current page to page `page` (from 0), through
    /// a `GoTo` action.
    #[must_use]
    pub fn page_link(mut self, rect: [f32; 4], page: u32) -> PdfBuilder {
        self.last().links.push(LinkPart {
            rect,
            quads: Vec::new(),
            to: LinkTo::Page(page),
        });
        self
    }

    /// The PDF's bytes.
    #[must_use]
    pub fn build(&self) -> Vec<u8> {
        // 1: the catalog, 2: the page tree's root, 3: the font; then the
        // tree's nested nodes, each page's objects, and the information
        // dictionary.
        let mut objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            Vec::new(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding \
              /WinAnsiEncoding >>"
                .to_vec(),
        ];
        let mut nodes = vec![2];
        for _ in 0..self.nesting {
            objects.push(Vec::new());
            nodes.push(objects.len());
        }
        // The fonts besides Helvetica, each with what it needs.
        let mut fonts = String::new();
        for (at, font) in self.fonts.iter().enumerate() {
            let object = match *font {
                FontUse::Face(face) => format!(
                    "<< /Type /Font /Subtype /Type1 /BaseFont /{} /Encoding \
                     /WinAnsiEncoding >>",
                    face.base_font()
                )
                .into_bytes(),
                FontUse::Spec(spec) => font_of(spec).into_bytes(),
                FontUse::Type3(flags) => {
                    let codes =
                        self.type3.get(&flags).cloned().unwrap_or_default();
                    type3_font(flags, &codes, &mut objects)
                }
            };
            objects.push(object);
            let _ = write!(fonts, " /F{} {} 0 R", at + 2, objects.len());
        }
        let parent = nodes[nodes.len() - 1];
        let mut kids = String::new();
        // Each page's object, content and pictures first, so a page can name
        // any page.
        let mut placed = Vec::with_capacity(self.pages.len());
        for page in &self.pages {
            objects.push(Vec::new());
            let number = objects.len();
            objects.push(stream_object("", &page.content));
            let content = objects.len();
            let mut names = String::new();
            for (i, (width, height, rgb)) in page.images.iter().enumerate() {
                objects.push(stream_object(
                    &format!(
                        "/Type /XObject /Subtype /Image /Width {width} \
                         /Height {height} \
                         /ColorSpace /DeviceRGB /BitsPerComponent 8"
                    ),
                    rgb,
                ));
                let _ = write!(names, "/Im{i} {} 0 R ", objects.len());
            }
            placed.push((number, content, names));
        }
        let numbers: Vec<usize> =
            placed.iter().map(|&(number, ..)| number).collect();
        for (page, (number, content, names)) in self.pages.iter().zip(placed)
        {
            let (width, height) = page.size;
            let mut dict = format!(
                "<< /Type /Page /Parent {parent} 0 R /MediaBox [0 \
                 0 {width} {height}] \
                 /Resources << /Font << /F1 3 0 R{fonts} >> /XObject \
                 << {names}>> >> \
                 /Contents {content} 0 R"
            );
            if let Some(degrees) = page.rotate {
                let _ = write!(dict, " /Rotate {degrees}");
            }
            if let Some([x0, y0, x1, y1]) = page.crop {
                let _ = write!(dict, " /CropBox [{x0} {y0} {x1} {y1}]");
            }
            if !page.links.is_empty() {
                dict.push_str(" /Annots [");
                for link in &page.links {
                    dict.push_str(&annotation(link, &numbers));
                }
                dict.push(']');
            }
            dict.push_str(" >>");
            objects[number - 1] = dict.into_bytes();
            let _ = write!(kids, "{number} 0 R ");
        }
        let count = self.pages.len();
        for (level, &node) in nodes.iter().enumerate() {
            let below = match nodes.get(level + 1) {
                Some(next) => format!("{next} 0 R"),
                None => kids.trim_end().to_owned(),
            };
            let above = match level.checked_sub(1) {
                Some(up) => format!(" /Parent {} 0 R", nodes[up]),
                None => String::new(),
            };
            objects[node - 1] = format!(
                "<< /Type /Pages{above} /Kids [{below}] /Count {count} >>"
            )
            .into_bytes();
        }
        // What the catalog names besides its pages.
        let mut catalog = String::new();
        if !self.outline.is_empty() {
            let root = outline_objects(&self.outline, &numbers, &mut objects);
            let _ = write!(catalog, " /Outlines {root} 0 R");
        }
        if !self.named.is_empty() {
            let mut named = self.named.clone();
            named.sort_by(|a, b| a.0.cmp(&b.0));
            let mut pairs = String::new();
            for (name, dest) in &named {
                let _ = write!(
                    pairs,
                    " <{}> {}",
                    hex(name.as_bytes()),
                    dest_object(dest, &numbers)
                );
            }
            objects.push(format!("<< /Names [{pairs} ] >>").into_bytes());
            let _ =
                write!(catalog, " /Names << /Dests {} 0 R >>", objects.len());
        }
        if !self.old_named.is_empty() {
            catalog.push_str(" /Dests <<");
            for (name, dest) in &self.old_named {
                let _ = write!(
                    catalog,
                    " /{name} {}",
                    dest_object(dest, &numbers)
                );
            }
            catalog.push_str(" >>");
        }
        if !self.labels.is_empty() {
            catalog.push_str(" /PageLabels << /Nums [");
            for range in &self.labels {
                let _ = write!(catalog, " {} <<", range.from);
                if let Some(style) = range.style {
                    let _ = write!(catalog, " /S /{style}");
                }
                if let Some(prefix) = &range.prefix {
                    let _ = write!(
                        catalog,
                        " /P <{}>",
                        hex(&text_string_bytes(prefix))
                    );
                }
                if let Some(start) = range.start {
                    let _ = write!(catalog, " /St {start}");
                }
                catalog.push_str(" >>");
            }
            catalog.push_str(" ] >>");
        }
        if !catalog.is_empty() {
            objects[0] =
                format!("<< /Type /Catalog /Pages 2 0 R{catalog} >>")
                    .into_bytes();
        }
        let mut trailer = "/Root 1 0 R".to_owned();
        if self.title.is_some() || self.author.is_some() {
            let mut info = b"<<".to_vec();
            for (key, value) in
                [("Title", &self.title), ("Author", &self.author)]
            {
                if let Some(bytes) = value {
                    info.extend_from_slice(
                        format!(" /{key} <{}>", hex(bytes)).as_bytes(),
                    );
                }
            }
            info.extend_from_slice(b" >>");
            objects.push(info);
            let _ = write!(trailer, " /Info {} 0 R", objects.len());
        }
        let pdf =
            written(&self.version, &objects, &trailer, self.broken_xref);
        let junk = b"junk ".iter().copied().cycle().take(self.junk);
        junk.chain(pdf).collect()
    }

    /// Writes the PDF to `path`.
    ///
    /// # Errors
    /// When the file can't be written.
    pub fn write(&self, path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::write(path, self.build())
    }
}

/// `text` as a PDF text string's bytes: as it is in ASCII, else UTF-16BE
/// after its mark.
fn text_string_bytes(text: &str) -> Vec<u8> {
    if text.is_ascii() {
        return text.as_bytes().to_vec();
    }
    let mut bytes = vec![0xfe, 0xff];
    bytes.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    bytes
}

/// A reference to page `page` (from 0) among the pages' object `numbers`; one
/// to no object past the last page.
fn page_ref(page: u32, numbers: &[usize]) -> String {
    let number = numbers.get(page as usize).copied().unwrap_or(9999);
    format!("{number} 0 R")
}

/// `dest` as the object a bookmark's `/Dest` or a `GoTo` action's `/D` holds.
fn dest_object(dest: &Dest, numbers: &[usize]) -> String {
    match dest {
        Dest::Xyz { page, top } => {
            let top =
                top.map_or_else(|| "null".to_owned(), |top| top.to_string());
            format!("[{} /XYZ 0 {top} 0]", page_ref(*page, numbers))
        }
        Dest::Fit { page } => format!("[{} /Fit]", page_ref(*page, numbers)),
        Dest::FitH { page, top } => {
            format!("[{} /FitH {top}]", page_ref(*page, numbers))
        }
        Dest::FitR {
            page,
            rect: [l, b, r, t],
        } => format!("[{} /FitR {l} {b} {r} {t}]", page_ref(*page, numbers)),
        Dest::Named(name) => format!("<{}>", hex(name.as_bytes())),
        Dest::OldNamed(name) => format!("/{name}"),
        Dest::GoTo(dest) => dest_object(dest, numbers),
        Dest::PageIndex { page, top } => format!("[{page} /XYZ 0 {top} 0]"),
    }
}

/// What a bookmark leading to `dest` holds: its `/Dest`, or its `/A` for a
/// `GoTo`.
fn dest_entry(dest: &Dest, numbers: &[usize]) -> String {
    match dest {
        Dest::GoTo(inner) => {
            format!("/A << /S /GoTo /D {} >>", dest_object(inner, numbers))
        }
        dest => format!("/Dest {}", dest_object(dest, numbers)),
    }
}

/// `link` as a link annotation's dictionary.
fn annotation(link: &LinkPart, numbers: &[usize]) -> String {
    let [x0, y0, x1, y1] = link.rect;
    let mut dict = format!(
        "<< /Type /Annot /Subtype /Link /Rect [{x0} {y0} {x1} {y1}] /Border \
         [0 0 0]"
    );
    if !link.quads.is_empty() {
        dict.push_str(" /QuadPoints [");
        for quad in &link.quads {
            for n in quad {
                let _ = write!(dict, " {n}");
            }
        }
        dict.push_str(" ]");
    }
    match &link.to {
        LinkTo::Uri(uri) => {
            let _ = write!(
                dict,
                " /A << /S /URI /URI <{}> >>",
                hex(uri.as_bytes())
            );
        }
        LinkTo::Page(page) => {
            let _ = write!(
                dict,
                " /A << /S /GoTo /D [{} /Fit] >>",
                page_ref(*page, numbers)
            );
        }
    }
    dict.push_str(" >> ");
    dict
}

/// The outline of `bookmarks` written into `objects`: each item an object of
/// its own, linked to those beside, above and under it; the outline's root's
/// object number.
fn outline_objects(
    bookmarks: &[Bookmark],
    numbers: &[usize],
    objects: &mut Vec<Vec<u8>>,
) -> usize {
    objects.push(Vec::new());
    let root = objects.len();
    let (first, last, count) = items(bookmarks, root, numbers, objects);
    objects[root - 1] = format!(
        "<< /Type /Outlines /First {first} 0 R /Last {last} 0 R \
         /Count {count} >>"
    )
    .into_bytes();
    root
}

/// `bookmarks`, under the item `parent`, written into `objects`: the first's
/// and the last's object numbers, and how many items they are with those
/// under them.
fn items(
    bookmarks: &[Bookmark],
    parent: usize,
    numbers: &[usize],
    objects: &mut Vec<Vec<u8>>,
) -> (usize, usize, usize) {
    let start = objects.len() + 1;
    for _ in bookmarks {
        objects.push(Vec::new());
    }
    let mut count = bookmarks.len();
    for (i, bookmark) in bookmarks.iter().enumerate() {
        let number = start + i;
        let mut dict = format!(
            "<< /Title <{}> /Parent {parent} 0 R {}",
            hex(&bookmark.title),
            dest_entry(&bookmark.dest, numbers)
        );
        if i > 0 {
            let _ = write!(dict, " /Prev {} 0 R", number - 1);
        }
        if i + 1 < bookmarks.len() {
            let _ = write!(dict, " /Next {} 0 R", number + 1);
        }
        if !bookmark.kids.is_empty() {
            let (first, last, under) =
                items(&bookmark.kids, number, numbers, objects);
            count += under;
            let _ = write!(
                dict,
                " /First {first} 0 R /Last {last} 0 R /Count {under}"
            );
        }
        dict.push_str(" >>");
        objects[number - 1] = dict.into_bytes();
    }
    (start, start + bookmarks.len() - 1, count)
}

/// A character's byte in Latin-1, which is WinAnsiEncoding where both have
/// it; `?` past it.
fn latin1(c: char) -> u8 {
    u8::try_from(c).unwrap_or(b'?')
}

/// A character's byte in WinAnsiEncoding; `?` for one it lacks.
fn win_ansi(c: char) -> u8 {
    /// What WinAnsiEncoding has from 0x80 to 0x9F, where Latin-1 has control
    /// characters.
    const TYPOGRAPHIC: [(char, u8); 27] = [
        ('€', 0x80),
        ('‚', 0x82),
        ('ƒ', 0x83),
        ('„', 0x84),
        ('…', 0x85),
        ('†', 0x86),
        ('‡', 0x87),
        ('ˆ', 0x88),
        ('‰', 0x89),
        ('Š', 0x8A),
        ('‹', 0x8B),
        ('Œ', 0x8C),
        ('Ž', 0x8E),
        ('‘', 0x91),
        ('’', 0x92),
        ('“', 0x93),
        ('”', 0x94),
        ('•', 0x95),
        ('–', 0x96),
        ('—', 0x97),
        ('˜', 0x98),
        ('™', 0x99),
        ('š', 0x9A),
        ('›', 0x9B),
        ('œ', 0x9C),
        ('ž', 0x9E),
        ('Ÿ', 0x9F),
    ];
    match u8::try_from(c) {
        Ok(0x80..=0x9F) => b'?',
        Ok(byte) => byte,
        Err(_) => TYPOGRAPHIC
            .iter()
            .find(|&&(typographic, _)| typographic == c)
            .map_or(b'?', |&(_, byte)| byte),
    }
}

/// A Type 1 font named as `spec` says, not embedded, with a descriptor of
/// what it gives.
fn font_of(spec: FontSpec) -> String {
    let name = spec.name;
    let mut descriptor = format!("/Type /FontDescriptor /FontName /{name}");
    if let Some(flags) = spec.flags {
        let _ = write!(descriptor, " /Flags {flags}");
    }
    if let Some(weight) = spec.weight {
        let _ = write!(descriptor, " /FontWeight {weight}");
    }
    if let Some(angle) = spec.italic_angle {
        let _ = write!(descriptor, " /ItalicAngle {angle}");
    }
    descriptor.push_str(
        " /FontBBox [0 -200 1000 900] /Ascent 800 /Descent -200 /CapHeight \
         700 /StemV 80",
    );
    format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /{name} /Encoding \
         /WinAnsiEncoding \
         /FontDescriptor << {descriptor} >> >>"
    )
}

/// A Type 3 font drawing `codes` as boxes 500 units wide (a space as nothing,
/// 250 wide), its glyphs' procedures and its ToUnicode map added to
/// `objects`; its descriptor's `Flags` are `flags`.
fn type3_font(
    flags: u32,
    codes: &BTreeSet<u8>,
    objects: &mut Vec<Vec<u8>>,
) -> Vec<u8> {
    let mut procs = String::new();
    let mut differences = String::new();
    for &code in codes {
        let drawn: &[u8] = if code == b' ' {
            b"250 0 d0"
        } else {
            b"500 0 d0 50 0 400 600 re f"
        };
        objects.push(stream_object("", drawn));
        let _ = write!(procs, " /g{code} {} 0 R", objects.len());
        let _ = write!(differences, " {code} /g{code}");
    }
    let first = codes.first().copied().unwrap_or(b' ');
    let last = codes.last().copied().unwrap_or(b' ');
    let widths: Vec<&str> = (first..=last)
        .map(|code| match code {
            b' ' => "250",
            code if codes.contains(&code) => "500",
            _ => "0",
        })
        .collect();
    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 \
         >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<00> <FF>\nendcodespacerange\n",
    );
    let codes: Vec<u8> = codes.iter().copied().collect();
    for chunk in codes.chunks(100) {
        let _ = writeln!(map, "{} beginbfchar", chunk.len());
        for &code in chunk {
            let _ = writeln!(map, "<{code:02X}> <{:04X}>", u32::from(code));
        }
        map.push_str("endbfchar\n");
    }
    map.push_str(
        "endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n",
    );
    objects.push(stream_object("", map.as_bytes()));
    let to_unicode = objects.len();
    format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 500 700] \
         /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs <<{procs} >> \
         /Encoding << /Type /Encoding /Differences [{differences} ] >> \
         /FirstChar {first} /LastChar {last} /Widths [{}] \
         /ToUnicode {to_unicode} 0 R \
         /FontDescriptor << /Type /FontDescriptor /FontName /Boxes{flags} \
         /Flags {flags} \
         /FontBBox [0 0 500 700] /ItalicAngle 0 /Ascent 700 /Descent 0 \
         /CapHeight 700 \
         /StemV 80 >> /Resources << >> >>",
        widths.join(" ")
    )
    .into_bytes()
}

/// A PDF 1.7 of `objects` as written, numbered from 1 and listed in a correct
/// cross-reference table; object 1 is its catalog. For files of a shape
/// [`PdfBuilder`] doesn't build.
#[must_use]
pub fn raw_pdf<O: AsRef<[u8]>>(objects: &[O]) -> Vec<u8> {
    let objects: Vec<&[u8]> = objects.iter().map(AsRef::as_ref).collect();
    written("1.7", &objects, "/Root 1 0 R", false)
}

/// A PDF 1.7 of `objects`, numbered as [`raw_pdf`] numbers them but packed as
/// most files written today are: every object that isn't a stream in one
/// object stream, and the cross-reference table a stream of its own, both
/// packed with flate.
#[must_use]
pub fn compressed_pdf<O: AsRef<[u8]>>(objects: &[O]) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    let packed = |bytes: &[u8]| {
        let mut encoder =
            ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).expect("written to memory");
        encoder.finish().expect("written to memory")
    };
    let count = objects.len();
    let in_stream = count + 1;
    let xref_number = count + 2;
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    // Each object's entry: where it starts, or which place in the object
    // stream holds it.
    let mut entries: Vec<(u8, u64, u32)> = vec![(0, 0, 65535)];
    let mut header = String::new();
    let mut body = Vec::new();
    let mut packed_count = 0u32;
    for (i, object) in objects.iter().enumerate() {
        let object = object.as_ref();
        if object.ends_with(b"endstream") {
            entries.push((1, out.len() as u64, 0));
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(object);
            out.extend_from_slice(b"\nendobj\n");
        } else {
            entries.push((2, in_stream as u64, packed_count));
            let _ = write!(header, "{} {} ", i + 1, body.len());
            body.extend_from_slice(object);
            body.push(b'\n');
            packed_count += 1;
        }
    }
    let mut whole = header.into_bytes();
    let first = whole.len();
    whole.extend_from_slice(&body);
    entries.push((1, out.len() as u64, 0));
    out.extend_from_slice(format!("{in_stream} 0 obj\n").as_bytes());
    out.extend_from_slice(&stream_object(
        &format!(
            "/Type /ObjStm /N {packed_count} /First {first} /Filter \
             /FlateDecode"
        ),
        &packed(&whole),
    ));
    out.extend_from_slice(b"\nendobj\n");
    let xref_at = out.len() as u64;
    entries.push((1, xref_at, 0));
    let mut table = Vec::new();
    for (kind, field, generation) in entries {
        table.push(kind);
        table.extend_from_slice(&(field as u32).to_be_bytes());
        table.extend_from_slice(&generation.to_be_bytes());
    }
    let size = xref_number + 1;
    out.extend_from_slice(format!("{xref_number} 0 obj\n").as_bytes());
    out.extend_from_slice(&stream_object(
        &format!(
            "/Type /XRef /Size {size} /W [1 4 4] /Root 1 0 R /Filter \
             /FlateDecode"
        ),
        &packed(&table),
    ));
    out.extend_from_slice(
        format!("\nendobj\nstartxref\n{xref_at}\n%%EOF\n").as_bytes(),
    );
    out
}

/// A stream object's text: the dictionary entries `dict` and the stream's
/// length around `data`.
#[must_use]
pub fn stream_object(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut object =
        format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    object.extend_from_slice(data);
    object.extend_from_slice(b"\nendstream");
    object
}

/// A whole file: the header, `objects` numbered from 1, the cross-reference
/// table (every offset 5 bytes off when `broken`) and the trailer of
/// `trailer`'s entries.
fn written<O: AsRef<[u8]>>(
    version: &str,
    objects: &[O],
    trailer: &str,
    broken: bool,
) -> Vec<u8> {
    let mut out = format!("%PDF-{version}\n").into_bytes();
    // Bytes past ASCII in a comment, telling programs the file is binary.
    out.extend_from_slice(b"%\xe2\xe3\xcf\xd3\n");
    let mut offsets = Vec::with_capacity(objects.len());
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object.as_ref());
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    let size = objects.len() + 1;
    let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
    for offset in offsets {
        let offset = if broken { offset + 5 } else { offset };
        let _ = writeln!(table, "{offset:010} 00000 n ");
    }
    let _ = write!(
        table,
        "trailer\n<< /Size {size} {trailer} >>\nstartxref\n{xref}\n%%EOF\n"
    );
    out.extend_from_slice(table.as_bytes());
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02X}");
        hex
    })
}
