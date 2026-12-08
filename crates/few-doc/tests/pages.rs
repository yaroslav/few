//! Pages among image blocks: how a page fits the text's column with its
//! margins and the rows it lays out as; and pictures among a document's
//! lines, fitted from their indent.

use std::sync::Arc;

use few_doc::{
    Block, BlockId, ImageBlock, ImageError, ImageFit, ImageKind, ImageSource,
    ImageZoom, LayoutCache, LayoutOpts, PageMargins, RgbaImage, TableOpts,
    Wrap, page_fit,
};

/// A picture of a size that draws nothing.
struct Sized(u32, u32);

impl ImageSource for Sized {
    fn size_px(&self) -> (u32, u32) {
        (self.0, self.1)
    }
    fn format(&self) -> &'static str {
        "PDF"
    }
    fn render(&self, _: (u32, u32)) -> Result<RgbaImage, ImageError> {
        Err(ImageError("nothing to draw".to_owned()))
    }
}

fn block(size: (u32, u32), kind: ImageKind) -> ImageBlock {
    ImageBlock {
        source: Arc::new(Sized(size.0, size.1)),
        kind,
    }
}

mod common;
use common::Blocks as Images;

/// A document of image blocks, one after another.
fn images(blocks: impl IntoIterator<Item = ImageBlock>) -> Images {
    Images(
        blocks
            .into_iter()
            .map(|b| Arc::new(Block::Image(b)))
            .collect(),
    )
}

fn opts(
    width: u16,
    cell_px: (u16, u16),
    image_scale: u8,
    image_zoom: ImageZoom,
) -> LayoutOpts {
    LayoutOpts {
        width,
        wrap: Wrap::Anywhere,
        tab_width: 8,
        cell_px,
        image_scale,
        image_zoom,
        table: TableOpts::NONE,
        page_margins: PageMargins::default(),
    }
}

/// Where a page lands with the margins few starts with: columns, rows,
/// columns left of it, pixels drawn and pixels shown, a blank row above it.
fn fit(
    cols: u16,
    rows: u32,
    left: u16,
    px: (u32, u32),
    shown: (u32, u32),
) -> ImageFit {
    ImageFit {
        cols,
        rows,
        left,
        top: 1,
        px,
        shown,
    }
}

#[test]
fn a_page_has_its_margins_round_it_and_lays_out_with_a_row_above_and_below() {
    // 100×50 px in 40 columns of 10×20 px cells.
    let doc = images([block((100, 50), ImageKind::Page)]);
    let page = doc.0[0].as_image().unwrap();
    let rows = [
        // None: the page takes the whole width, 400×200 px, 10 rows.
        ((0, 0), (40, 10, 0, 0, (400, 200)), 10),
        // 4 columns either side leave 32: 320×160 px, 8 rows, 3 blank rows
        // above and below.
        ((3, 4), (32, 8, 4, 3, (320, 160)), 14),
        // The most: 20 columns either side leave none, so the page takes one,
        // centred.
        ((10, 20), (1, 1, 19, 10, (10, 5)), 21),
    ];
    for (
        (margin_rows, margin_cols),
        (cols, rows, left, top, shown),
        laid_out,
    ) in rows
    {
        let margins = PageMargins::new(margin_rows, margin_cols);
        let o = LayoutOpts {
            page_margins: margins,
            ..opts(40, (10, 20), 1, ImageZoom::Fit)
        };
        let want = ImageFit {
            cols,
            rows,
            left,
            top,
            px: shown,
            shown,
        };
        assert_eq!(page.fit(&o), want, "{margins:?}");
        assert_eq!(
            page_fit((100, 50), (10, 20), 40, 1, ImageZoom::Fit, margins),
            want
        );
        let laid = LayoutCache::new(4).get(&doc, BlockId(0), o);
        assert_eq!(laid.rows.len(), laid_out, "{margins:?}");
        let blank = (0..laid_out)
            .filter(|&r| page.image_row(r, &want).is_none())
            .count();
        assert_eq!(blank, 2 * usize::from(margin_rows), "{margins:?}");
        assert_eq!(page.image_row(usize::from(margin_rows), &want), Some(0));
    }
}

#[test]
fn an_inline_picture_fits_from_its_indent_never_centred_never_zoomed() {
    // (size, indent, text columns, scale; columns, rows, left, pixels drawn,
    // pixels shown), in cells of 10×20 px.
    type Inline = (
        (u32, u32),
        u16,
        u16,
        u8,
        (u16, u32, u16, (u32, u32), (u32, u32)),
    );
    let rows: [Inline; 5] = [
        // Smaller than the 76 columns its indent leaves: its own size, from
        // the indent.
        ((100, 50), 4, 80, 1, (10, 3, 4, (100, 50), (100, 50))),
        // Larger: shrunk to those 76 columns, 760 px.
        ((4000, 2000), 4, 80, 1, (76, 19, 4, (760, 380), (760, 380))),
        // At a browser's size: on a display of scale 2, twice its pixels,
        // drawn at its own size for the terminal to enlarge.
        ((100, 50), 0, 80, 2, (20, 5, 0, (100, 50), (200, 100))),
        ((100, 50), 2, 30, 2, (20, 5, 2, (100, 50), (200, 100))),
        // An indent leaves a picture half a narrow text at least, as it
        // leaves text: 15 of 20 columns is cut to 10.
        ((400, 200), 15, 20, 1, (10, 3, 10, (100, 50), (100, 50))),
    ];
    for (size, indent, width, scale, (cols, rows, left, px, shown)) in rows {
        let doc = images([block(size, ImageKind::Inline { indent })]);
        let picture = doc.0[0].as_image().unwrap();
        let want = ImageFit {
            cols,
            rows,
            left,
            top: 0,
            px,
            shown,
        };
        let at = |zoom| picture.fit(&opts(width, (10, 20), scale, zoom));
        assert_eq!(
            at(ImageZoom::Fit),
            want,
            "{size:?} from {indent} in {width}"
        );
        // A picture among lines is never zoomed.
        assert_eq!(at(ImageZoom::Percent(200)), want, "{size:?} zoomed");
        // It lays out as a row per cell row, each its own, no margin round
        // it.
        let o = opts(width, (10, 20), scale, ImageZoom::Fit);
        let laid = LayoutCache::new(4).get(&doc, BlockId(0), o);
        assert_eq!(laid.rows.len(), rows as usize);
        let shown: Vec<Option<u32>> = (0..=rows as usize)
            .map(|r| picture.image_row(r, &want))
            .collect();
        let each: Vec<Option<u32>> =
            (0..rows).map(Some).chain([None]).collect();
        assert_eq!(shown, each);
    }
}

/// A page's size in pixels, the cell size, the text's columns, the display's
/// scale and the zoom; and where the page lands.
type Case = ((u32, u32), (u16, u16), u16, u8, ImageZoom, ImageFit);

#[test]
fn pages_fill_the_column_at_the_fit_and_keep_their_size_zoomed() {
    use ImageZoom::{Fit, Percent};
    let a4 = (794, 1123);
    let rows: [Case; 6] = [
        // The 76 columns 80 leave: 760 px wide, as tall as its shape makes
        // it, enlarged.
        (
            a4,
            (10, 20),
            80,
            1,
            Fit,
            fit(76, 54, 2, (760, 1074), (760, 1074)),
        ),
        // An unknown cell size counts as 8 by 16.
        (
            (200, 100),
            (0, 0),
            24,
            1,
            Fit,
            fit(20, 5, 2, (160, 80), (160, 80)),
        ),
        // Too narrow for both margins: a column of one, centred in what there
        // is.
        (
            (100, 200),
            (10, 20),
            4,
            1,
            Fit,
            fit(1, 1, 1, (10, 20), (10, 20)),
        ),
        // Zoomed, narrower than the column: centred in it, the margin counted
        // in.
        (
            a4,
            (10, 20),
            80,
            1,
            Percent(50),
            fit(40, 29, 20, (397, 562), (397, 562)),
        ),
        // Drawn at the size shown, even past its own size: a page is drawn
        // from vectors.
        (
            (200, 100),
            (10, 20),
            80,
            2,
            Percent(150),
            fit(60, 15, 10, (600, 300), (600, 300)),
        ),
        // Wider than the column: from its left edge, past the right margin.
        (
            (780, 100),
            (10, 20),
            80,
            1,
            Percent(100),
            fit(78, 5, 2, (780, 100), (780, 100)),
        ),
    ];
    for (size, cell, cols, scale, zoom, want) in rows {
        assert_eq!(
            page_fit(size, cell, cols, scale, zoom, PageMargins::default()),
            want,
            "{size:?} in {cols} columns of {cell:?} at x{scale} {zoom:?}"
        );
        let page = block(size, ImageKind::Page);
        assert_eq!(page.fit(&opts(cols, cell, scale, zoom)), want);
    }

    // A comic's page fits whole on the screen: 80 columns of 10×20 px cells
    // with the margins few starts with leave a column of 76 (760 px), and
    // 22 text rows less a margin row above and below leave 20 (400 px).
    // (size; columns, rows, left, shown.)
    type Screen = ((u32, u32), (u16, u32, u16, (u32, u32)));
    let on_one_screen: [Screen; 3] = [
        // A page taller than the screen's shape: 400 px tall, 600 × 400 /
        // 900 = 266 px wide, 27 columns centred in the column, (76 − 27) /
        // 2 = 24 past its margin.
        ((600, 900), (27, 20, 26, (266, 400))),
        // Two such pages side by side: 1,200 × 400 / 900 = 533 px, 54
        // columns, 11 past it.
        ((1200, 900), (54, 20, 13, (533, 400))),
        // A strip more than twice as tall as wide fits the column's width, as
        // a PDF's page does: 760 px wide, 3,000 × 760 / 600 = 3,800 px tall,
        // 190 rows.
        ((600, 3000), (76, 190, 2, (760, 3800))),
    ];
    let screen = PageMargins::default().with_screen_rows(22);
    for (size, (cols, rows, left, shown)) in on_one_screen {
        let want = fit(cols, rows, left, shown, shown);
        assert_eq!(
            page_fit(size, (10, 20), 80, 1, Fit, screen),
            want,
            "{size:?} on one screen"
        );
        let page = block(size, ImageKind::Page);
        let o = LayoutOpts {
            page_margins: screen,
            ..opts(80, (10, 20), 1, Fit)
        };
        assert_eq!(page.fit(&o), want, "{size:?} on one screen");
    }
    // With no screen's rows a page fits the column as before.
    for (size, cell, cols, scale, zoom, want) in rows {
        let margins = PageMargins::default().with_screen_rows(0);
        assert_eq!(page_fit(size, cell, cols, scale, zoom, margins), want);
    }
}
