//! Bounded cache of per-block layouts near the viewport.

use std::num::NonZeroUsize;
use std::sync::Arc;

use lru::LruCache;

use crate::block::Block;
use crate::document::Document;
use crate::ids::BlockId;
use crate::image;
use crate::layout::{Layout, LayoutOpts};
use crate::links::{find_links, may_go_on_past_the_end};
use crate::styled::StyledLine;

/// A block and its layout options, normalized so that options giving the
/// same layout share an entry.
type Key = (BlockId, LayoutOpts);

/// The most bytes the layouts of table rows kept may take from the heap: a
/// row lays out in a few bytes a cell, so a row of many cells takes
/// megabytes.
const TABLE_LAYOUT_BYTES: usize = 64 << 20;

/// The layouts of recently shown blocks, least recently used first out.
/// Table rows' layouts are kept within 64 MiB besides.
pub struct LayoutCache {
    entries: LruCache<Key, Arc<Layout>>,
    /// The bytes the table rows' layouts kept take from the heap.
    table_bytes: usize,
    rows_laid_out: u64,
    /// Whether an image is kept under options that normalizing changes.
    chopped_images: bool,
    /// Whether the layouts of text and table rows carry the links found in
    /// them.
    links: bool,
    /// The first block laid out from a table row made from a guess, since
    /// the guesses were last forgotten.
    first_guess: Option<BlockId>,
}

impl LayoutCache {
    /// `capacity` is a number of entries (at least one is kept). The layouts
    /// of table rows kept take at most 64 MiB besides: the layouts used
    /// longest ago go to make room, and one larger than that is handed out
    /// but not kept.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        LayoutCache {
            entries: LruCache::new(
                NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN),
            ),
            table_bytes: 0,
            rows_laid_out: 0,
            chopped_images: false,
            links: false,
            first_guess: None,
        }
    }

    /// Whether the layouts of text blocks carry the links found in their
    /// line ([`Layout::links`]), and those of table rows the links found in
    /// their cells, each cell looked at alone; off at first. Links are
    /// looked for only when a block is laid out, so a change drops every
    /// layout. In a block of a longer line, a link at the block's start
    /// (the line goes on before it) or end (it goes on after) is left out:
    /// it may go on past the cut. So is one with only what its end leaves
    /// out after it (`index.` before a cut that `html` follows), and in a
    /// table row its source holds more of, such a link at its end.
    pub fn detect_links(&mut self, on: bool) {
        if self.links != on {
            self.links = on;
            self.clear();
        }
    }

    /// The layout of block `id` of `doc` under `opts`: from the cache, or
    /// laid out now and kept.
    pub fn get(
        &mut self,
        doc: &dyn Document,
        id: BlockId,
        opts: LayoutOpts,
    ) -> Arc<Layout> {
        let key = (id, opts.normalized());
        if let Some(hit) = self.entries.get(&key) {
            return Arc::clone(hit);
        }
        // An image under `Chop` is kept under the options as given: it still
        // fits the width, which normalizing would drop. Only look for one
        // once an image has been laid out.
        let raw = (id, opts);
        if self.chopped_images
            && raw != key
            && let Some(hit) = self.entries.get(&raw)
        {
            return Arc::clone(hit);
        }
        self.miss(doc, id, key, raw)
    }

    /// Lays block `id` out and keeps the layout.
    #[cold]
    fn miss(
        &mut self,
        doc: &dyn Document,
        id: BlockId,
        key: Key,
        raw: Key,
    ) -> Arc<Layout> {
        let opts = raw.1;
        let block = doc.block(id);
        // Exhaustive on purpose: a new block kind must decide how it lays
        // out.
        let (key, laid) = match &*block {
            Block::Line(line) => {
                (key, self.with_links(line, line.layout(opts)))
            }
            // Its rows are its text's, in the columns its lead leaves; the
            // lead is no text, so no link is looked for in it.
            Block::Formed(formed) => {
                (key, self.with_links(formed.line(), formed.layout(opts)))
            }
            Block::Image(image) => {
                self.chopped_images |= raw != key;
                (raw, image::layout(image, &opts))
            }
            // A row ignores the text's width, which normalizing drops under
            // `Chop`; its links are looked for cell by cell.
            Block::TableRow(row) => {
                if row.is_guess() {
                    self.first_guess = Some(
                        self.first_guess.map_or(id, |first| first.min(id)),
                    );
                }
                let mut laid = row.layout(opts);
                if self.links {
                    row.find_links(&mut laid.links);
                }
                let laid = Arc::new(laid);
                self.rows_laid_out += laid.rows.len() as u64;
                self.keep_table_row(key, &laid);
                return laid;
            }
        };
        self.rows_laid_out += laid.rows.len() as u64;
        let laid = Arc::new(laid);
        let gone = self.entries.push(key, Arc::clone(&laid));
        self.forget(gone);
        laid
    }

    /// `laid`, the layout of `line`, with the links found in its text when
    /// links are looked for.
    fn with_links(&self, line: &StyledLine, mut laid: Layout) -> Layout {
        if self.links {
            find_links(line.text(), &mut laid.links);
            let cuts = line.cuts();
            if cuts.any() {
                // A link touching a cut in a long line, or apart from it
                // only by what its end leaves out, may go on in the block
                // beyond it: what shows here is no link.
                let text = line.text();
                laid.links.retain(|link| {
                    !(cuts.before && link.at.start == 0
                        || cuts.after && may_go_on_past_the_end(text, link))
                });
            }
        }
        laid
    }

    /// Keeps `laid`, a table row's layout, within [`TABLE_LAYOUT_BYTES`]:
    /// the layouts used longest ago go to make room for it, and one larger
    /// than all of that is not kept.
    fn keep_table_row(&mut self, key: Key, laid: &Arc<Layout>) {
        let bytes = laid.table_bytes().unwrap_or(0);
        if bytes > TABLE_LAYOUT_BYTES {
            return;
        }
        // In the cache's own order, which in a table is its rows': taking a
        // layout out by its key instead has every lookup compile slower.
        while self.table_bytes + bytes > TABLE_LAYOUT_BYTES {
            let Some(gone) = self.entries.pop_lru() else {
                break;
            };
            self.forget(Some(gone));
        }
        let gone = self.entries.push(key, Arc::clone(laid));
        self.forget(gone);
        self.table_bytes += bytes;
    }

    /// Takes a layout no longer kept off the bytes the table rows' layouts
    /// take, when it is one of them.
    fn forget(&mut self, gone: Option<(Key, Arc<Layout>)>) {
        if let Some(bytes) = gone.and_then(|(_, layout)| layout.table_bytes())
        {
            self.table_bytes -= bytes;
        }
    }

    /// Drops every layout, for when the blocks' text may have changed. The
    /// count of rows laid out is kept.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.table_bytes = 0;
        self.chopped_images = false;
    }

    /// The first block, in the order of their ids, laid out from a table
    /// row made from a guess about where its record starts
    /// ([`TableRow::is_guess`](crate::table::TableRow::is_guess)) since
    /// [`forget_guesses`](LayoutCache::forget_guesses); `None` when there is
    /// none. Once the document finds the records there for sure, such a
    /// layout may no longer be its row's (a row may start or end elsewhere),
    /// and what was placed in it may be no row's start. Layouts dropped
    /// since count all the same: a block laid out again may come from no
    /// guess, only because the records were found meanwhile.
    #[must_use]
    pub fn first_guess(&self) -> Option<BlockId> {
        self.first_guess
    }

    /// Forgets which blocks were laid out from a guess, for a viewer that
    /// found where their records are for sure.
    pub fn forget_guesses(&mut self) {
        self.first_guess = None;
    }

    /// Rows produced by actual (non-cached) layouts, for `--debug-stats`.
    #[must_use]
    pub fn rows_laid_out(&self) -> u64 {
        self.rows_laid_out
    }

    /// Layouts held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no layout is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PageMargins;
    use crate::image::ImageZoom;
    use crate::layout::{TableOpts, Wrap};
    use crate::test_support::VecDocument;

    fn o(width: u16, wrap: Wrap, tab_width: u8) -> LayoutOpts {
        LayoutOpts {
            width,
            wrap,
            tab_width,
            cell_px: (10, 20),
            image_scale: 1,
            image_zoom: ImageZoom::Fit,
            table: TableOpts::NONE,
            page_margins: PageMargins::default(),
        }
    }

    #[test]
    fn another_key_lays_out_again_and_the_few_recently_used_goes_first() {
        use Wrap::{Anywhere, Chop, Words};
        let doc = VecDocument::new(&["abcdefgh", "abcdef"]);
        let mut cache = LayoutCache::new(16);
        // (block, options, served from the cache, rows of the layout,
        //  rows laid out so far, blocks fetched so far)
        let steps = [
            (0, o(3, Anywhere, 8), false, 3, 3, 1),
            (0, o(3, Anywhere, 8), true, 3, 3, 1),
            (0, o(4, Anywhere, 8), false, 2, 5, 2),
            (0, o(4, Words, 8), false, 2, 7, 3),
            (0, o(4, Words, 4), false, 2, 9, 4),
            // Another block under the same options has its own entry.
            (1, o(3, Anywhere, 8), false, 2, 11, 5),
            // Chop ignores the width.
            (0, o(3, Chop, 8), false, 1, 12, 6),
            (0, o(40, Chop, 8), true, 1, 12, 6),
            // Width 0 lays out as width 1.
            (1, o(0, Anywhere, 8), false, 6, 18, 7),
            (1, o(1, Anywhere, 8), true, 6, 18, 7),
        ];
        let mut previous: Option<Arc<Layout>> = None;
        for (step, (block, opts, hit, rows, laid, fetched)) in
            steps.into_iter().enumerate()
        {
            let got = cache.get(&doc, BlockId(block), opts);
            assert_eq!(got.rows.len(), rows, "step {step}: rows");
            assert_eq!(
                cache.rows_laid_out(),
                laid,
                "step {step}: rows laid out"
            );
            assert_eq!(doc.fetches(), fetched, "step {step}: blocks fetched");
            if hit {
                let previous = previous.as_ref().unwrap();
                assert!(
                    Arc::ptr_eq(&got, previous),
                    "step {step}: the same layout"
                );
            }
            previous = Some(got);
        }
        assert_eq!(cache.len(), 7);

        {
            let doc = VecDocument::new(&["a", "b", "c", "abcdef"]);
            let op = o(5, Wrap::Anywhere, 8);
            let mut c = LayoutCache::new(2);
            c.get(&doc, BlockId(0), op);
            c.get(&doc, BlockId(1), op);
            c.get(&doc, BlockId(0), op); // 1 is now least recently used
            c.get(&doc, BlockId(2), op); // evicts 1
            assert_eq!(c.len(), 2);
            assert_eq!(c.rows_laid_out(), 3);
            c.get(&doc, BlockId(0), op);
            assert_eq!(c.rows_laid_out(), 3, "0 stayed cached");
            c.get(&doc, BlockId(1), op);
            assert_eq!(c.rows_laid_out(), 4, "1 was evicted");

            // Clearing empties the cache and forces a new layout, but the
            // counter keeps its total.
            c.get(&doc, BlockId(3), o(2, Wrap::Anywhere, 8));
            assert_eq!(c.rows_laid_out(), 7);
            assert!(!c.is_empty());
            c.clear();
            assert!(c.is_empty());
            assert_eq!(c.rows_laid_out(), 7);
            c.get(&doc, BlockId(3), o(2, Wrap::Anywhere, 8));
            assert_eq!(c.rows_laid_out(), 10);

            // A capacity of 0 still keeps one entry.
            let mut c = LayoutCache::new(0);
            c.get(&doc, BlockId(0), op);
            c.get(&doc, BlockId(1), op);
            assert_eq!(c.len(), 1);
        }
    }

    #[test]
    fn links_are_found_on_a_miss_when_asked_and_one_at_a_cut_is_left_out() {
        use crate::links::{FoundLink, FoundTarget};
        use crate::test_support::BlockDocument;
        let doc = VecDocument::new(&["see https://a.example", "plain"]);
        let mut cache = LayoutCache::new(16);
        let op = o(80, Wrap::Words, 8);
        assert!(
            cache.get(&doc, BlockId(0), op).links.is_empty(),
            "off by default"
        );

        cache.detect_links(true);
        let found = cache.get(&doc, BlockId(0), op);
        let address = FoundLink {
            at: 4..21,
            target: FoundTarget::Web { www: false },
        };
        assert_eq!(found.links, vec![address]);
        assert!(cache.get(&doc, BlockId(1), op).links.is_empty());
        // Asking again changes nothing: the layouts stay.
        cache.detect_links(true);
        let again = cache.get(&doc, BlockId(0), op);
        assert!(Arc::ptr_eq(&again, &found), "the same layout");

        let pictures = BlockDocument::mixed(&[Some((100, 50))]);
        let mut images = LayoutCache::new(4);
        images.detect_links(true);
        assert!(images.get(&pictures, BlockId(0), op).links.is_empty());

        cache.detect_links(false);
        assert!(
            cache.get(&doc, BlockId(0), op).links.is_empty(),
            "off again"
        );

        {
            use crate::line_text::Cuts;
            use crate::links::{FoundLink, FoundTarget};
            use crate::styled::StyledLine;
            use crate::test_support::BlockDocument;
            use ratatui_core::style::Style;
            // Three blocks of one long line, and a line of its own.
            let pieces = [
                ("see https://exam", false, true),
                ("ple.com/a b.rs c.rs", true, true),
                ("d.rs see https://example.com", true, false),
                ("x.rs y.rs", false, false),
            ];
            let blocks = pieces
                .iter()
                .map(|&(text, before, after)| {
                    let mut line = StyledLine::default();
                    line.push(text, Style::new());
                    line.set_cuts(Cuts { before, after });
                    Arc::new(Block::Line(line))
                })
                .collect();
            let doc = BlockDocument(blocks);
            let mut cache = LayoutCache::new(16);
            cache.detect_links(true);
            let op = o(200, Wrap::Words, 8);
            let kept = |cache: &mut LayoutCache,
                        block|
             -> Vec<(u32, u32, bool)> {
                let laid = cache.get(&doc, BlockId(block), op);
                let web = |l: &FoundLink| {
                    matches!(l.target, FoundTarget::Web { .. })
                };
                let kept =
                    laid.links.iter().map(|l| (l.at.start, l.at.end, web(l)));
                kept.collect()
            };
            // What may go on past a cut is no link; what lies within the
            // block is.
            assert_eq!(kept(&mut cache, 0), vec![]);
            assert_eq!(kept(&mut cache, 1), vec![(10, 14, false)]);
            assert_eq!(kept(&mut cache, 2), vec![(9, 28, true)]);
            assert_eq!(
                kept(&mut cache, 3),
                vec![(0, 4, false), (5, 9, false)]
            );
        }

        {
            // Between a link and the cut lies only what a link's end leaves
            // out, so it may go on: `index.` + `html`, `a)` + `b)`, `q=a,` +
            // `b`, a host's dot, a name's dot (`notes.txt.` + `bak`), a
            // line's colon (`main.rs:` + `42`). Anything else ends the link,
            // and it stays.
            let rows: &[(&str, &[(u32, u32)])] = &[
                ("see https://example.com/index.", &[]),
                ("see https://example.com/a)", &[]),
                ("see https://example.com/?q=a,", &[]),
                ("see notes.txt.", &[]),
                ("see src/main.rs:", &[]),
                ("\"https://example.com/a\"", &[(1, 22)]),
                ("see https://example.com/a. Then", &[(4, 25)]),
                ("see main.rs:12 and", &[(4, 14)]),
            ];
            for &(text, want) in rows {
                let kept: Vec<(u32, u32)> = links_before_a_cut(text)
                    .iter()
                    .map(|l| (l.at.start, l.at.end))
                    .collect();
                assert_eq!(kept, want, "{text:?}");
            }
        }
    }

    /// The links laid out in a block of `text` that its long line goes on
    /// after.
    fn links_before_a_cut(text: &str) -> Vec<crate::links::FoundLink> {
        use crate::line_text::Cuts;
        use crate::styled::StyledLine;
        use crate::test_support::BlockDocument;
        use ratatui_core::style::Style;
        let mut line = StyledLine::default();
        line.push(text, Style::new());
        line.set_cuts(Cuts {
            before: false,
            after: true,
        });
        let doc = BlockDocument(vec![Arc::new(Block::Line(line))]);
        let mut cache = LayoutCache::new(1);
        cache.detect_links(true);
        cache
            .get(&doc, BlockId(0), o(200, Wrap::Words, 8))
            .links
            .clone()
    }

    /// Pieces of text that make the link finder's every decision at an
    /// address's or a name's end.
    const PIECES: &[&str] = &[
        "https://", "www.", "x", "é", "\u{301}", "/", ".", ",", ":", "12",
        "(", ")", "[", "]", " ", "\"", "<", ">", "rs", "~", "_", "'", "*",
        "?", "=", "&", "!", "file://", "mailto:", "@",
    ];

    proptest::proptest! {
        /// A line of `pieces` cut before a character: no link kept in the
        /// block before the cut starts where one of the whole line starts
        /// and ends sooner.
        #[test]
        fn a_link_kept_before_a_cut_is_never_cut_short(
            pieces in proptest::collection::vec(
                proptest::sample::select(PIECES),
                1..=30,
            ),
            cut in proptest::prelude::any::<proptest::sample::Index>(),
        ) {
            let text = pieces.concat();
            let cuts: Vec<usize> =
                text.char_indices().map(|(at, _)| at).skip(1).collect();
            proptest::prop_assume!(!cuts.is_empty());
            let at = cuts[cut.index(cuts.len())];
            let mut whole = Vec::new();
            find_links(&text, &mut whole);
            for link in links_before_a_cut(&text[..at]) {
                let (start, end) = (link.at.start, link.at.end);
                let longer = whole
                    .iter()
                    .find(|w| w.at.start == start && w.at.end > end);
                let (before, after) = text.split_at(at);
                proptest::prop_assert!(
                    longer.is_none(),
                    "{link:?} in {before:?} | {after:?}"
                );
            }
        }
    }
}
