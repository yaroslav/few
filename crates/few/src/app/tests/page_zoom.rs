//! Zooming a document of pages: one zoom for all its pages, on the ladder of
//! the page in the middle of the screen, the middle kept; in kitty the pages'
//! drawings placed anew at the zoom at once, else the pages on screen stay
//! until the pages the zoom asked shows are drawn; a page that can't be drawn
//! that large says so in its place; pages wider than the screen pan together,
//! narrower ones stay centred; scanned pages drawn from their decode whole,
//! kept.

use std::collections::BTreeSet;

use few_doc::{Decoding, ImageZoom, PageMargins, PageRect, page_fit};
use few_graphics::Protocol;
use proptest::prelude::*;

use super::super::{
    Graphics, LookError, Origin, OtherView, Stamp, View, ViewNames,
};
use super::images::shown_with;
use super::*;
use crate::test_image::{
    PagesDoc, Sixel, TestImage, pages_view, pages_view_with_text,
};

fn zoom_of(a: &App) -> ImageZoom {
    a.file().image.zoom()
}

/// The zoom `key` steps through, from where `a` is, until it is refused; each
/// with how wide a page of `size` shows there.
fn walk(a: &mut App, key: &str, size: (u32, u32)) -> Vec<(ImageZoom, u32)> {
    let shown = |a: &mut App| {
        let o = a.layout_opts();
        let fit = page_fit(
            size,
            o.cell_px,
            o.width,
            o.image_scale,
            o.image_zoom,
            o.page_margins,
        );
        fit.shown.0
    };
    let mut seen = vec![(zoom_of(a), shown(a))];
    for _ in 0..40 {
        press(a, key);
        if a.message().is_some() {
            return seen;
        }
        seen.push((zoom_of(a), shown(a)));
    }
    panic!("{key} never stopped: {seen:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever the pages' size, their count, the window and the display: `-`
    /// walks down one ladder to its foot and `+` back up the very same stops
    /// to its top, the pages shown never narrower on the way up; the fit is
    /// one stop of it, and `0` lands on it.
    #[test]
    fn zooming_a_stack_walks_one_ladder_both_ways(
        w in prop_oneof![1u32..60, 1u32..4000],
        h in prop_oneof![1u32..60, 1u32..4000],
        count in 1usize..4,
        cols in 20u16..200,
        scale in 1u8..=3,
    ) {
        let pages: Vec<_> =
            (0..count).map(|_| TestImage::new((w, h))).collect();
        let opts = Options {
            scrollbar: false,
            animation: false,
            ..opts_for(Preset::Default)
        };
        let mut a =
            App::new(vec![pages_view("doc.pdf", &pages)], opts, (cols, 12));
        a.set_cell_px(Some((10, 20)));
        a.set_graphics(Graphics::Known(None));
        a.set_display_scale(crate::app::DisplayScale::Known(Some(scale)));
        let from_fit = walk(&mut a, "+", (w, h));
        let down = walk(&mut a, "-", (w, h));
        let up = walk(&mut a, "+", (w, h));
        let mut back = down.clone();
        back.reverse();
        prop_assert_eq!(&up, &back);
        prop_assert!(up.ends_with(&from_fit), "{:?} / {:?}", up, from_fit);
        prop_assert_eq!(
            up.iter().filter(|(z, _)| *z == ImageZoom::Fit).count(),
            1
        );
        prop_assert!(up.windows(2).all(|s| s[0].1 <= s[1].1), "{:?}", up);
        press(&mut a, "0");
        prop_assert_eq!(zoom_of(&a), ImageZoom::Fit);
        prop_assert_eq!(a.layout_opts().page_margins, PageMargins::default());
    }
}

/// Draws frames and runs the drawing each asks for until none asks: how many
/// ran.
fn drawn(a: &mut App) -> usize {
    let mut ran = 0;
    loop {
        frame(a);
        let Some(job) = a.take_decode() else {
            return ran;
        };
        feed(a, [job.run()]);
        ran += 1;
    }
}

/// Pages with text on a pretend disk, as unchanged whenever they are read
/// anew.
struct PagesOnDisk(Vec<Arc<TestImage>>, PageRect);

impl Origin for PagesOnDisk {
    fn stamp(&self) -> Result<Stamp, LookError> {
        Ok(Stamp {
            len: 1000,
            modified: None,
            identity: None,
        })
    }

    fn open(&self) -> Result<Arc<dyn Document>, String> {
        Ok(Arc::new(PagesDoc::with_text(&self.0, self.1)))
    }
}

/// The colours the top page's sixel picture paints in the frame, each channel
/// in percent.
fn top_page_paints(a: &mut App) -> BTreeSet<[u32; 3]> {
    let f = frame(a);
    let top = (f.pictures.iter())
        .min_by_key(|p| p.area.y)
        .expect("a page drawn");
    let cols = top.first_col..top.first_col + top.area.width;
    let rows = top.first_row..top.first_row + u32::from(top.area.height);
    let sixel = Sixel::read(&top.slicer.slice(cols, rows));
    sixel.pixels.into_iter().flatten().collect()
}

#[test]
fn scanned_pages_are_decoded_whole_once_zoomed_and_drawn_from_that() {
    // Two scans of 400×100 px, white, decoded whole at a size of their own
    // from the first zoom on; room kept for one of them only. At 40×24 in
    // 10×20 px cells, in sixel, the fit is 90% and the first zoom 100%: each
    // page drawn at its own size, both on screen.
    let pages: Vec<_> = (0..2)
        .map(|_| TestImage::decoding((400, 100), Decoding::Smaller))
        .collect();
    let whole_page = PageRect {
        x0: 0.0,
        y0: 0.0,
        x1: 1.0,
        y1: 1.0,
    };
    let opts = Options {
        scrollbar: false,
        ..opts_for(Preset::Default)
    };
    // The pages read anew from their file, and shown beside their text.
    let disk = Arc::new(PagesOnDisk(pages.clone(), whole_page));
    let stamp = disk.stamp();
    let names = ViewNames {
        this: View::Preview,
        other: View::Source,
    };
    let text = OtherView::unopened(
        names,
        Box::new(|| Ok(file_over("text", mem(&["t"]), true))),
    );
    let scans = pages_view_with_text("scan.pdf", &pages, whole_page)
        .with_origin(disk, stamp)
        .with_other_view(Some(text));
    let files = vec![scans, file_over("notes.txt", mem(&["notes"]), true)];
    let mut a = shown_with(
        Some(Protocol::Sixel),
        App::new(files, opts.clone(), (40, 24)),
    );
    a.set_kept_bytes(200_000);
    let counts = || -> Vec<(usize, usize)> {
        pages.iter().map(|p| (p.renders(), p.decodes())).collect()
    };

    // At the fit each page is drawn as it is asked for, nothing decoded whole
    // or kept.
    assert_eq!(drawn(&mut a), 2);
    assert_eq!(counts(), [(1, 0), (1, 0)]);

    // The first zoom decodes the first page whole, once, and keeps its
    // 160,000 bytes; the second's would pass the room beside them, the first
    // on screen, so it is drawn as asked.
    press(&mut a, "+");
    assert_eq!(zoom_of(&a), ImageZoom::Percent(100));
    assert_eq!(drawn(&mut a), 2);
    assert_eq!(counts(), [(1, 1), (2, 0)]);

    // A hit over all of the first page has its box drawn into it from what is
    // kept, on a copy: drawn plain again, it is as white as before.
    press(&mut a, "/scan");
    feed(&mut a, [enter()]);
    let found = [hit(&a, 1, 0, 4), done(&a, 1, None)];
    feed(&mut a, found);
    assert_eq!(drawn(&mut a), 1);
    assert_eq!(top_page_paints(&mut a), BTreeSet::from([[0, 0, 0]]));
    feed(&mut a, [key_event(KeyEvent::alt('u'))]);
    assert_eq!(drawn(&mut a), 1);
    assert_eq!(top_page_paints(&mut a), BTreeSet::from([[100, 100, 100]]));
    assert_eq!(counts(), [(1, 1), (2, 0)]);

    // The next zoom, and the fit again, draw the first from it; the second is
    // drawn as asked each time.
    press(&mut a, "+");
    assert_eq!(drawn(&mut a), 2);
    assert_eq!(counts(), [(1, 1), (3, 0)]);
    press(&mut a, "0");
    assert_eq!(drawn(&mut a), 2);
    assert_eq!(counts(), [(1, 1), (4, 0)]);

    // Another file shown lets go of it: zoomed again, the first is decoded
    // whole again.
    press(&mut a, ":n");
    frame(&mut a);
    press(&mut a, ":p");
    drawn(&mut a);
    press(&mut a, "+");
    assert_eq!(drawn(&mut a), 2);
    assert_eq!(counts(), [(1, 2), (5, 0)]);

    // So does the other view shown: zoomed again, the first is decoded whole
    // again. And so does the file read anew: its pages drawn again at the
    // zoom, the first whole.
    press(&mut a, "v");
    drawn(&mut a);
    press(&mut a, "v");
    drawn(&mut a);
    press(&mut a, "+");
    assert_eq!(drawn(&mut a), 2);
    assert_eq!(counts(), [(1, 3), (6, 0)]);
    press(&mut a, "r");
    assert_eq!(drawn(&mut a), 2);
    assert_eq!(counts(), [(1, 4), (7, 0)]);

    // A page whose decode whole fails is drawn as asked instead, and no later
    // zoom asks for it whole.
    let refusing = [TestImage::failing_whole((400, 100))];
    let view = pages_view("refusing.pdf", &refusing);
    let mut a = shown_with(
        Some(Protocol::Sixel),
        App::new(vec![view], opts, (40, 24)),
    );
    let tries = || (refusing[0].renders(), refusing[0].decodes());
    assert_eq!(drawn(&mut a), 1);
    assert_eq!(tries(), (1, 0));
    press(&mut a, "+");
    assert_eq!(drawn(&mut a), 1);
    assert_eq!(tries(), (2, 1));
    assert_eq!(top_page_paints(&mut a), BTreeSet::from([[100, 100, 100]]));
    press(&mut a, "+");
    assert_eq!(drawn(&mut a), 1);
    assert_eq!(tries(), (3, 1));
}

/// `doc.pdf` of `count` pages of 400×100 px drawn from their vectors, so
/// at the size shown, at 40×24 (23 text rows) in a kitty terminal with
/// 10×20 px cells, taken to hold 1,000,000 bytes of pictures and asked
/// with a blank picture of four bytes, which no step fits.
fn holding(count: usize) -> (App, Vec<Arc<TestImage>>) {
    let pages: Vec<_> = (0..count)
        .map(|_| TestImage::drawn_from_vectors((400, 100)))
        .collect();
    let opts = Options {
        scrollbar: false,
        animation: false,
        ..opts_for(Preset::Default)
    };
    let app = App::new(vec![pages_view("doc.pdf", &pages)], opts, (40, 24));
    let mut a = shown_with(Some(Protocol::Kitty), app);
    a.set_store(1_000_000, (1, 1));
    (a, pages)
}

#[test]
fn a_page_zoom_stops_where_two_pages_at_a_break_no_longer_fit() {
    // A page is stored padded to its cells. At 100%, 40×5 cells, 400×100 px
    // (160,000 bytes), in 7 rows with its margins: at most
    // ceil(23 / 7) + 1 = 5 pages show, 800,000. At 110%, 44×6 cells,
    // 440×120 px (211,200), in 8 rows: 4 pages, 844,800. At 125%, 50×7
    // cells, 500×140 px (280,000), in 9 rows: 4 pages, 1,120,000.
    let (mut a, _) = holding(8);
    drawn(&mut a);
    for percent in [100, 110] {
        press(&mut a, "+");
        assert_eq!(a.message(), None, "{percent}%");
        assert_eq!(zoom_of(&a), ImageZoom::Percent(percent));
        drawn(&mut a);
    }
    press(&mut a, "+");
    assert_eq!(a.message(), Some("Can't zoom in further"));
    assert_eq!(zoom_of(&a), ImageZoom::Percent(110));
    assert!(!row_text(&frame(&mut a), 3).contains("no room"));

    // Of two pages, no more than two show. At 150%, 60×8 cells, 600×160 px
    // (384,000): 768,000. At 175%, 70×9 cells, 700×180 px (504,000):
    // 1,008,000.
    let (mut a, _) = holding(2);
    drawn(&mut a);
    for percent in [100, 110, 125, 150] {
        press(&mut a, "+");
        assert_eq!(a.message(), None, "{percent}%");
        assert_eq!(zoom_of(&a), ImageZoom::Percent(percent));
        drawn(&mut a);
    }
    press(&mut a, "+");
    assert_eq!(a.message(), Some("Can't zoom in further"));
}
