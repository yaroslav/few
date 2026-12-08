//! The reading position over a lazily navigated document.
//!
//! `top.offset` is a reading position: only scrolling, the jumps and
//! `settle_on` rewrite it, to the start byte of the new top row, except that
//! a jump or `settle_on` whose target lands on the top row keeps the target
//! itself. Resizes and wrap changes never touch it; the top row is always
//! derived from the current layout, so narrowing and re-widening the window
//! round-trips exactly.

use crate::document::Document;
use crate::ids::{Anchor, BlockId};
use crate::pane::{Pane, VisibleRow};
use crate::search::Direction;

/// The share of the document before row `at` (0 to 1): where its block
/// starts, and the share of the block's span its rows above take, every row
/// of a block counted alike (a wrapped paragraph's, a picture's, a page's).
#[must_use]
pub fn fraction_before(p: &mut Pane, at: VisibleRow) -> f64 {
    let span = p.doc.fraction_span(at.block);
    if at.row == 0 {
        return span.0;
    }
    let rows = p.layout(at.block).rows.len();
    share_before(span, at.row, rows)
}

/// The share of a document before row `row` of a block spanning `span`
/// and laid out in `rows` rows.
fn share_before((start, end): (f64, f64), row: usize, rows: usize) -> f64 {
    start + (end - start) * (row as f64 / rows.max(1) as f64)
}

/// The part of a document on the screen: a reading position and a height in
/// rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    top: Anchor,
    height: u16,
}

impl Viewport {
    /// A viewport at the start of `doc`.
    #[must_use]
    pub fn new(doc: &dyn Document, height: u16) -> Viewport {
        Viewport {
            top: Anchor::start(doc.first().unwrap_or(BlockId(0))),
            height,
        }
    }

    /// A viewport whose reading position is `top`.
    #[must_use]
    pub const fn at(top: Anchor, height: u16) -> Viewport {
        Viewport { top, height }
    }

    /// The reading position: the top row is the row holding it.
    #[must_use]
    pub const fn top(&self) -> Anchor {
        self.top
    }

    /// Rows on the screen.
    #[must_use]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// Changes the height; the reading position stays.
    pub fn set_height(&mut self, h: u16) {
        self.height = h;
    }

    /// Puts the reading position exactly on `a` when `a` lies in the top
    /// row; whether it did.
    pub fn settle_on(&mut self, p: &mut Pane, a: Anchor) -> bool {
        let on_top = self.distance_to(p, a, 1) == Some(0);
        if on_top {
            self.top = a;
        }
        on_top
    }

    /// Rows between the top row and the bottom row of the screen.
    fn span(&self) -> u64 {
        self.height.max(1) as u64 - 1
    }

    fn top_row(&self, p: &mut Pane) -> Option<VisibleRow> {
        p.doc.first()?;
        Some(p.row_of(self.top))
    }

    /// Moves down by `rows` (negative: up). Returns the rows actually moved.
    pub fn scroll(&mut self, p: &mut Pane, rows: i64) -> i64 {
        let Some(top) = self.top_row(p) else {
            return 0;
        };
        let n = rows.unsigned_abs();
        let (to, moved) = if rows >= 0 {
            // Only move while a row remains below the bottom screen row.
            let (bottom, visible) =
                p.walk(top, self.span(), Direction::Forward);
            if visible < self.span() {
                return 0;
            }
            let (_, room) = p.walk(bottom, n, Direction::Forward);
            p.walk(top, room, Direction::Forward)
        } else {
            p.walk(top, n, Direction::Backward)
        };
        if moved > 0 {
            self.top = p.anchor_of(to);
        }
        if rows >= 0 {
            moved as i64
        } else {
            -(moved as i64)
        }
    }

    /// This view one row further down, even where that leaves blank rows
    /// below the end of the document. `None` when the top row is the
    /// document's last row, or the document is empty.
    #[must_use]
    pub fn one_row_down(&self, p: &mut Pane) -> Option<Viewport> {
        let top = self.top_row(p)?;
        let next = p.step_down(top)?;
        Some(Viewport {
            top: p.anchor_of(next),
            height: self.height,
        })
    }

    /// Moves to the start of the document.
    pub fn to_top(&mut self, p: &mut Pane) {
        if let Some(first) = p.doc.first() {
            self.top = Anchor::start(first);
        }
    }

    /// Moves so that the last row of the document is the bottom screen row.
    pub fn to_bottom(&mut self, p: &mut Pane) {
        let Some(last) = p.doc.last() else {
            return;
        };
        let rows = p.layout(last).rows.len();
        let end = VisibleRow {
            block: last,
            row: rows.saturating_sub(1),
        };
        let (top, _) = p.walk(end, self.span(), Direction::Backward);
        self.top = p.anchor_of(top);
    }

    /// Goes to fraction `f` (0 to 1) of the document: puts on top the first
    /// row whose share before it ([`fraction_before`]) is `f` or more, so
    /// the place reads as what was asked. That is a row of the block holding
    /// `f`, counted in proportion, or else the start of the block after it.
    /// A table's record is one place: it is gone to whole.
    pub fn to_fraction(&mut self, p: &mut Pane, f: f64) {
        let Some(id) = p.doc.seek_fraction(f) else {
            return;
        };
        let span = p.doc.fraction_span(id);
        let layout = p.layout(id);
        let rows = layout.rows.len().max(1);
        let last = if layout.table().is_some() {
            0
        } else {
            rows - 1
        };
        let (start, end) = span;
        // The row in proportion (`as` saturates and maps NaN to 0), then a
        // row either way where rounding put it off.
        let mut row = if end > start {
            (((f - start) / (end - start)) * rows as f64).ceil() as usize
        } else {
            0
        }
        .min(last + 1);
        while row > 0 && share_before(span, row - 1, rows) >= f {
            row -= 1;
        }
        while row <= last && share_before(span, row, rows) < f {
            row += 1;
        }
        let at = if row <= last {
            p.anchor_of(VisibleRow { block: id, row })
        } else if let Some(next) = p.doc.next(id) {
            Anchor::start(next)
        } else {
            // Past the last block's rows: the end shows.
            p.anchor_of(VisibleRow {
                block: id,
                row: rows - 1,
            })
        };
        self.goto(p, at);
    }

    /// Puts the row holding `a` on top, or shows the last full screen when
    /// that would leave blank rows below the end.
    pub fn goto(&mut self, p: &mut Pane, a: Anchor) {
        let top = p.row_of(a);
        let (_, visible) = p.walk(top, self.span(), Direction::Forward);
        let (top, moved) =
            p.walk(top, self.span() - visible, Direction::Backward);
        // The jump target stays the reading position (a search match keeps
        // its row across resizes); only a clamp to another row normalizes.
        self.top = if moved == 0 { a } else { p.anchor_of(top) };
    }

    /// The rows on the screen, top first; fewer than the height at the end of
    /// the document.
    #[must_use]
    pub fn visible_rows(&self, p: &mut Pane) -> Vec<VisibleRow> {
        let mut out = Vec::new();
        let Some(mut row) = self.top_row(p) else {
            return out;
        };
        while out.len() < self.height as usize {
            out.push(row);
            match p.step_down(row) {
                Some(next) => row = next,
                None => break,
            }
        }
        out
    }

    /// Calls `each` with every row [`Viewport::visible_rows`] gives, top to
    /// bottom, holding none of them: allocates nothing.
    pub fn each_visible_row(
        &self,
        p: &mut Pane,
        mut each: impl FnMut(&mut Pane, VisibleRow),
    ) {
        let Some(mut row) = self.top_row(p) else {
            return;
        };
        for _ in 0..self.height {
            each(p, row);
            match p.step_down(row) {
                Some(next) => row = next,
                None => return,
            }
        }
    }

    /// True when no row lies below the bottom screen row (also for an empty
    /// document or one shorter than the screen).
    #[must_use]
    pub fn at_end(&self, p: &mut Pane) -> bool {
        let Some(top) = self.top_row(p) else {
            return true;
        };
        let (bottom, visible) = p.walk(top, self.span(), Direction::Forward);
        visible < self.span() || p.step_down(bottom).is_none()
    }

    /// The block of the bottom row on the screen.
    #[must_use]
    pub fn last_visible(&self, p: &mut Pane) -> Option<BlockId> {
        self.visible_rows(p).last().map(|r| r.block)
    }

    /// Signed rows from the top row to the row holding `target`, searching at
    /// most `limit` rows in each direction.
    #[must_use]
    pub fn distance_to(
        &self,
        p: &mut Pane,
        target: Anchor,
        limit: u32,
    ) -> Option<i64> {
        let top = self.top_row(p)?;
        let want = p.row_of(target);
        let mut down = top;
        let mut up = top;
        if top == want {
            return Some(0);
        }
        for d in 1..=limit as i64 {
            let next = p.step_down(down);
            if let Some(next) = next {
                down = next;
                if down == want {
                    return Some(d);
                }
            }
            let prev = p.step_up(up);
            if let Some(prev) = prev {
                up = prev;
                if up == want {
                    return Some(-d);
                }
            }
            if next.is_none() && prev.is_none() {
                break;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PageMargins;
    use crate::image::ImageZoom;
    use crate::layout::{LayoutOpts, TableOpts, Wrap};
    use crate::layout_cache::LayoutCache;
    use crate::test_support::VecDocument;
    use proptest::prelude::*;

    fn opts(width: u16) -> LayoutOpts {
        LayoutOpts {
            width,
            wrap: Wrap::Anywhere,
            tab_width: 8,
            cell_px: (10, 20),
            image_scale: 1,
            image_zoom: ImageZoom::Fit,
            table: TableOpts::NONE,
            page_margins: PageMargins::default(),
        }
    }
    fn pane<'a>(
        doc: &'a VecDocument,
        cache: &'a mut LayoutCache,
        width: u16,
    ) -> Pane<'a> {
        Pane {
            doc,
            layouts: cache,
            opts: opts(width),
        }
    }
    fn vr(block: u64, row: usize) -> VisibleRow {
        VisibleRow {
            block: BlockId(block),
            row,
        }
    }
    fn at(block: u64, offset: u32) -> Anchor {
        Anchor {
            block: BlockId(block),
            offset,
        }
    }
    fn lines_of(lens: &[usize]) -> VecDocument {
        VecDocument::from(
            lens.iter().map(|n| "w".repeat(*n)).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn whether_text_fits_and_where_it_goes_lays_out_only_rows_near_view() {
        let five = ["x"; 5];
        let long = "a".repeat(25);
        let wrapped = ["x", long.as_str()]; // 1 + 3 rows at width 10
        let table: [(&[&str], u16, bool); 7] = [
            (&five, 4, false),
            (&five, 5, true),
            (&five, 6, true),
            (&[], 0, true),
            (&five[..1], 0, false),
            (&wrapped, 4, true),
            (&wrapped, 3, false),
        ];
        for (lines, height, want) in table {
            let doc = VecDocument::new(lines);
            let mut cache = LayoutCache::new(64);
            let mut p = pane(&doc, &mut cache, 10);
            assert_eq!(
                p.fits_one_screen(height),
                want,
                "{lines:?}, height {height}"
            );
        }

        {
            let lines = vec!["x"; 100_000];
            let doc = VecDocument::new(&lines);
            let mut cache = LayoutCache::new(256);
            let mut p = pane(&doc, &mut cache, 10);
            assert!(!p.fits_one_screen(24));
            assert!(p.layouts.rows_laid_out() <= 25);
            let mut v = Viewport::new(&doc, 24);
            v.to_bottom(&mut p);
            v.to_fraction(&mut p, 0.5);
            v.scroll(&mut p, 100);
            v.scroll(&mut p, -50);
            v.goto(&mut p, Anchor::start(BlockId(70_000)));
            let _ = v.visible_rows(&mut p);
            let _ = v.at_end(&mut p);
            assert!(
                p.layouts.rows_laid_out() < 1000,
                "{}",
                p.layouts.rows_laid_out()
            );
        }
    }

    proptest! {
        #[test]
        fn visible_rows_bounded_and_contiguous(
            lens in proptest::collection::vec(0usize..200, 0..30),
            width in 1u16..100, height in 0u16..20, n in -20i64..80,
        ) {
            let doc = lines_of(&lens);
            let mut cache = LayoutCache::new(1024);
            let mut p = pane(&doc, &mut cache, width);
            let mut v = Viewport::new(&doc, height);
            v.scroll(&mut p, n);
            let rows = v.visible_rows(&mut p);
            prop_assert!(rows.len() <= height as usize);
            for pair in rows.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if a.block == b.block {
                    prop_assert_eq!(b.row, a.row + 1);
                } else {
                    let rows_a = p.layout(a.block).rows.len();
                    prop_assert_eq!(a.row + 1, rows_a);
                    prop_assert_eq!(b.block, BlockId(a.block.0 + 1));
                    prop_assert_eq!(b.row, 0);
                }
            }
        }
        #[test]
        fn scroll_never_overshoots_and_matches_row_model(
            lens in proptest::collection::vec(0usize..150, 1..25),
            width in 1u16..60, height in 1u16..12,
            moves in proptest::collection::vec(-30i64..30, 1..6),
        ) {
            let doc = lines_of(&lens);
            let mut cache = LayoutCache::new(1024);
            let mut p = pane(&doc, &mut cache, width);
            let total: i64 = lens
                .iter()
                .map(|n| (n.div_ceil(width as usize)).max(1) as i64)
                .sum();
            let max_top = (total - height as i64).max(0);
            let mut v = Viewport::new(&doc, height);
            let mut model = 0i64;
            for m in moves {
                let moved = v.scroll(&mut p, m);
                let want = (model + m).clamp(0, max_top);
                prop_assert_eq!(moved, want - model);
                model = want;
                let rows = v.visible_rows(&mut p);
                prop_assert_eq!(
                    rows.len() as i64,
                    (total - model).min(height as i64)
                );
                prop_assert_eq!(v.at_end(&mut p), model == max_top);
            }
            // Back up as far as it went, it is where it started.
            prop_assert_eq!(v.scroll(&mut p, -model), -model);
            prop_assert_eq!(v.top, Viewport::new(&doc, height).top);
            // The bottom is the last full screen, its last block the
            // document's; a row down from it there is while the top row is
            // not the last.
            v.to_bottom(&mut p);
            prop_assert_eq!(
                v.distance_to(
                    &mut p,
                    Viewport::new(&doc, height).top,
                    10_000
                ),
                Some(-max_top)
            );
            prop_assert_eq!(v.last_visible(&mut p), doc.last());
            prop_assert_eq!(
                v.one_row_down(&mut p).is_some(),
                total - max_top > 1
            );
        }
        #[test]
        fn distance_to_matches_scroll(
            lens in proptest::collection::vec(0usize..150, 1..25),
            n in 0i64..60,
        ) {
            let doc = lines_of(&lens);
            let mut cache = LayoutCache::new(1024);
            let mut p = pane(&doc, &mut cache, 30);
            let v0 = Viewport::new(&doc, 6);
            let mut v = Viewport::new(&doc, 6);
            let moved = v.scroll(&mut p, n);
            prop_assert_eq!(v0.distance_to(&mut p, v.top, 1000), Some(moved));
            prop_assert_eq!(
                v.distance_to(&mut p, v0.top, 1000),
                Some(-moved)
            );
            // Within a limit short of it, no answer.
            if moved != 0 {
                prop_assert_eq!(
                    v0.distance_to(
                        &mut p,
                        v.top,
                        moved.unsigned_abs() as u32 - 1
                    ),
                    None
                );
            }
        }
        #[test]
        fn goto_never_shows_blank_when_document_is_taller(
            lens in proptest::collection::vec(0usize..150, 1..25),
            block in 0u64..25, offset in 0u32..200, height in 1u16..12,
        ) {
            let doc = lines_of(&lens);
            let mut cache = LayoutCache::new(1024);
            let mut p = pane(&doc, &mut cache, 20);
            let mut v = Viewport::new(&doc, height);
            let block = BlockId(block % lens.len() as u64);
            v.goto(&mut p, Anchor { block, offset });
            let total =
                lens.iter().map(|n| n.div_ceil(20).max(1)).sum::<usize>();
            if total >= height as usize {
                prop_assert_eq!(
                    v.visible_rows(&mut p).len(),
                    height as usize
                );
            }
        }
    }

    #[test]
    fn a_tall_image_scrolls_and_seeks_by_its_rows() {
        use crate::test_support::BlockDocument;
        // 400 by 4000 px in 10 by 20 px cells: 200 rows, taller than the
        // view.
        let tall = BlockDocument::mixed(&[Some((400, 4000))]);
        let mut cache = LayoutCache::new(8);
        let mut p = Pane {
            doc: &tall,
            layouts: &mut cache,
            opts: opts(80),
        };
        let mut v = Viewport::new(&tall, 24);
        let rows = |v: &Viewport, p: &mut Pane| -> Vec<usize> {
            v.visible_rows(p).iter().map(|r| r.row).collect()
        };
        assert_eq!(v.scroll(&mut p, 5), 5);
        assert_eq!(rows(&v, &mut p), (5..29).collect::<Vec<_>>());
        assert_eq!(v.top(), at(0, 5), "the offset is the row index");
        v.to_bottom(&mut p);
        assert_eq!(rows(&v, &mut p), (176..200).collect::<Vec<_>>());
        assert!(v.at_end(&mut p));
        // Going to a row inside the image puts that row on top.
        v.goto(&mut p, at(0, 100));
        assert_eq!(rows(&v, &mut p), (100..124).collect::<Vec<_>>());

        // Seeking within it goes by its rows; like text, the end shows the
        // last full screen rather than blanks.
        let top_row = |v: &Viewport, p: &mut Pane| v.visible_rows(p)[0].row;
        v.to_fraction(&mut p, 0.5);
        assert_eq!(top_row(&v, &mut p), 100);
        v.to_fraction(&mut p, 0.95);
        assert_eq!(top_row(&v, &mut p), 176);

        {
            // Inside a document of several blocks, only the image's own share
            // of the fractions moves within it: text, 200-row image, text.
            let mixed =
                BlockDocument::mixed(&[None, Some((400, 4000)), None]);
            let mut cache = LayoutCache::new(8);
            let mut p = Pane {
                doc: &mixed,
                layouts: &mut cache,
                opts: opts(80),
            };
            let mut v = Viewport::new(&mixed, 24);
            v.to_fraction(&mut p, 0.5); // the middle of the second third
            assert_eq!(v.visible_rows(&mut p)[0], vr(1, 100));
        }

        {
            use crate::test_support::BlockDocument;
            let tall = BlockDocument::mixed(&[Some((400, 4000))]);
            let mut cache = LayoutCache::new(8);
            let mut p = Pane {
                doc: &tall,
                layouts: &mut cache,
                opts: opts(80),
            };
            assert!((fraction_before(&mut p, vr(0, 100)) - 0.5).abs() < 1e-9);

            // A block's first row has the blocks before it above.
            let doc = BlockDocument::mixed(&[None, None, None, None]);
            let mut cache = LayoutCache::new(8);
            let mut p = Pane {
                doc: &doc,
                layouts: &mut cache,
                opts: opts(80),
            };
            assert_eq!(fraction_before(&mut p, vr(2, 0)), 0.5);
        }
    }
}
