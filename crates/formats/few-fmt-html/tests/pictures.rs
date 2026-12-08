//! Pictures in a page: local files beside it, `data:` URIs and inline SVG
//! drawn among its lines at the size the page gives them; web addresses and
//! small pictures in a line as text or nothing; and a picture that can't be
//! shown as its line.
//!
//! The pictures in `tests/fixtures/pictures_files/` are made up: solid-colour
//! PNGs (`red.png` 40×20, `icon.png` 16×16, `small.png` 40×20, `big.png`
//! 80×40, each one uncompressed-filter IDAT written by a few lines of
//! Python's `zlib` and `struct`) and an SVG of a 120×60 rectangle;
//! `data-uri.html` holds a 6×3 PNG in base64.

mod common;

use common::{fixture, ids, opened, page};
use few_doc::{Block, BlockId, Direction, Document, ImageKind, LineNumber};

/// What a block shows: a picture, its size as the page gives it and its
/// indent, or its text.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    Picture { size: (u32, u32), indent: u16 },
    Text(String),
}

fn shown(block: &Block) -> Shown {
    match block {
        Block::Image(image) => Shown::Picture {
            size: image.source.size_px(),
            indent: match image.kind {
                ImageKind::Inline { indent } => indent,
                other => panic!(
                    "a picture in a page fits as one among lines: {other:?}"
                ),
            },
        },
        other => Shown::Text(other.as_line().unwrap().text().to_owned()),
    }
}

fn text(t: &str) -> Shown {
    Shown::Text(t.to_owned())
}

fn picture(w: u32, h: u32, indent: u16) -> Shown {
    Shown::Picture {
        size: (w, h),
        indent,
    }
}

fn all_shown(doc: &dyn Document) -> Vec<Shown> {
    ids(doc)
        .into_iter()
        .map(|id| shown(&doc.block(id)))
        .collect()
}

/// The target of the link holding the start of the text `piece` in block
/// `id`.
fn link_of(doc: &dyn Document, id: BlockId, piece: &str) -> Option<String> {
    let block = doc.block(id);
    let line = block.as_line().unwrap();
    let at = line.text().find(piece)? as u32;
    let link = line.style_at(at).1.link?;
    line.link_target(link).map(str::to_owned)
}

#[test]
fn pictures_show_where_they_stand_at_the_size_the_page_gives_them() {
    let doc = opened("pictures.html");
    let mut blocks = all_shown(&*doc);
    // A file that isn't there says why the first time it is asked for.
    let gone = match &blocks[4] {
        Shown::Text(t) => t.clone(),
        other => panic!("{other:?}"),
    };
    assert!(
        gone.starts_with("[image: Gone — ") && gone.contains("No such file"),
        "{gone:?}"
    );
    blocks[4] = text("[image: Gone — …]");
    assert_eq!(
        blocks,
        [
            text("Before the pictures."),
            text(""),
            // Its own size.
            picture(40, 20, 0),
            text(""),
            text("[image: Gone — …]"),
            text(""),
            // At a web address: a line saying so, leading where its link
            // leads.
            text("[image: Remote]"),
            text(""),
            // In a line of text, a remote picture is its alternative text, in
            // its link.
            text("Build passing today."),
            text(""),
            // An icon in a line of text is its alternative text; a remote
            // picture with none (a spacer) shows nothing.
            text("An icon (icon) in a line."),
            text(""),
            // The largest candidate there is: drawn at twice its pixels, half
            // their size.
            picture(40, 20, 0),
            text(""),
            // As wide as the page says, as tall as its shape makes it.
            picture(60, 30, 0),
            text(""),
            // An inline SVG over two rows tall, at its size; in a line one a
            // row tall or less is left out, and one of two rows is its title.
            picture(100, 50, 0),
            text(""),
            text("Tiny icon, and a gear settings."),
            text(""),
            // In a list, after the item's text, indented as the item's text.
            text("In a list:"),
            picture(80, 40, 2),
            text(""),
            text("After the pictures."),
        ]
    );
    // A picture is a numbered line of the preview.
    let pictures: Vec<BlockId> = ids(&*doc)
        .into_iter()
        .filter(|&id| doc.block(id).as_image().is_some())
        .collect();
    assert_eq!(pictures.len(), 5);
    assert_eq!(doc.line_number(pictures[0]), LineNumber::Known(2));
    assert_eq!(
        link_of(&*doc, BlockId(6), "[image").as_deref(),
        Some("https://example.com/")
    );
    // Drawn sharp at a display's scale: the SVG from vectors, `big.png` from
    // its 80×40 pixels shown at 40×20; `red.png` at its own size no sharper
    // than its pixels.
    let source =
        |i: usize| doc.block(pictures[i]).as_image().unwrap().source.clone();
    assert_eq!(source(2).format(), "SVG");
    assert!(
        source(2).scalable() && source(1).scalable() && !source(0).scalable()
    );
    let drawn = source(1).render((80, 40)).unwrap();
    assert_eq!((drawn.width, drawn.height), (80, 40));
}

#[test]
fn the_viewer_turns_pictures_into_their_lines_and_says_why_one_failed() {
    let doc = opened("pictures.html");
    let facet = doc.rendered().unwrap();
    assert!(facet.has_pictures());
    let pictures: Vec<BlockId> = ids(&*doc)
        .into_iter()
        .filter(|&id| doc.block(id).as_image().is_some())
        .collect();
    // Planned ahead: the nearest picture past a block.
    assert_eq!(
        facet.picture_near(pictures[1], Direction::Backward),
        Some(BlockId(4))
    );
    // Where the terminal draws none, each is its one line, linked to its
    // file.
    assert!(facet.pictures_as_lines(true));
    assert!(!facet.pictures_as_lines(true));
    let lines: Vec<Shown> =
        pictures.iter().map(|&id| shown(&doc.block(id))).collect();
    assert_eq!(
        lines,
        [
            text("[image: A red box]"),
            text("[image: Sharp]"),
            text("[image: Logo]"),
            text("[image]"),
            text("[image: Listed]"),
        ]
    );
    // A picture that can't be read says why in its line, whatever draws it.
    let missing = page(
        "<p>Before.</p><img src=\"/few-nowhere/missing.png\" \
         alt=\"Missing\">",
    );
    assert!(missing.rendered().unwrap().pictures_as_lines(true));
    let id = (ids(&missing).into_iter())
        .find(|&id| {
            missing
                .block(id)
                .as_line()
                .is_some_and(|l| l.text().contains("Missing"))
        })
        .expect("its line");
    assert_eq!(
        shown(&missing.block(id)),
        text("[image: Missing — No such file or directory]")
    );
    let red = fixture("pictures_files/red.png").canonicalize().unwrap();
    assert_eq!(
        link_of(&*doc, pictures[0], "[image").as_deref(),
        Some(format!("file://{}", red.display()).as_str())
    );
    // Its list item's indent goes on, before each row of the picture too.
    assert_eq!(facet.picture_lead(pictures[4]).map(|l| l.cols()), Some(2));
    // Back as pictures; one the terminal couldn't draw says why from now on.
    assert!(facet.pictures_as_lines(false));
    assert!(facet.picture_failed(pictures[0], "too large to show"));
    assert!(!facet.picture_failed(pictures[0], "again"));
    assert!(!facet.picture_failed(BlockId(0), "no picture"));
    assert_eq!(
        shown(&doc.block(pictures[0])),
        text("[image: A red box — too large to show]")
    );
    assert!(doc.block(pictures[1]).as_image().is_some());
}

#[test]
fn a_data_uri_picture_is_drawn_from_the_page_itself() {
    let doc = opened("data-uri.html");
    let blocks = all_shown(&*doc);
    assert_eq!(blocks[0], picture(30, 15, 0));
    assert_eq!(blocks[2], picture(6, 3, 0));
    assert_eq!(blocks[4], picture(40, 40, 0));
    match &blocks[6] {
        Shown::Text(t) => {
            assert!(t.starts_with("[image: Broken — "), "{t:?}")
        }
        other => panic!("{other:?}"),
    }
    let drawn = doc.block(BlockId(0));
    let drawn = drawn.as_image().unwrap().source.render((30, 15)).unwrap();
    // Its yellow, from the page's own bytes.
    assert_eq!(&drawn.pixels[..4], [250, 200, 0, 255]);
}
