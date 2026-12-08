//! Searching a PDF: its pages are searched through their text, a hit lands at
//! its height on its page, with its box drawn into the page, inverted, until
//! the highlight goes; its text is searched as any text; a scan has nothing
//! to search.

use std::sync::{Arc, Mutex};

use few_doc::{
    Anchor, Block, BlockId, Cancel, Document, Flow, LineNumber, Match, Query,
    Refresh, RgbaImage, StyledLine,
};
use few_fmt_pdf::test_support::PdfBuilder;
use few_graphics::Protocol;
use ratatui_core::style::Style;

use super::colours::Dir;
use super::images::placeholder;
use super::pdf::{app_of, draw_pages, lettered, opened, rows, still};
use super::stdin::run;
use super::*;
use crate::app::Graphics;

const KITTY: Graphics = Graphics::Known(Some(Protocol::Kitty));

/// Searches for `pattern` as typed after `/`, running the search as the
/// runtime would.
fn find(a: &mut App, pattern: &str) {
    press(a, &format!("/{pattern}"));
    let out = feed(a, [enter()]);
    run(a, out);
}

/// `n`, its search run.
fn next(a: &mut App) {
    let out = press(a, "n");
    run(a, out);
}

/// The block on top: a page's number from 1, in the pages.
fn top_page(a: &App) -> u64 {
    a.file().viewport.top().block.0 + 1
}

#[test]
fn a_hit_in_the_pages_lands_at_its_height_and_its_box_is_drawn_inverted() {
    // US Letter pages in 40×8: 360×465 px, 24 rows. Page 2 says `needle`
    // alone, 24 pt large, its baseline 300 pt up: its line's top about 0.59
    // of the way down the page.
    let dir = Dir::new("pdf-hit");
    let pdf = PdfBuilder::new()
        .page(612.0, 792.0)
        .text(72.0, 700.0, 10.0, "first page")
        .page(612.0, 792.0)
        .text(72.0, 300.0, 24.0, "needle");
    let mut a = app_of(opened(&dir, "paper.pdf", &pdf), (40, 8), KITTY);
    draw_pages(&mut a);
    find(&mut a, "needle");

    // The page's row holding the top of the line, its 15th of 24, on top; no
    // flash: the box drawn into the page marks it.
    assert_eq!(top_page(&a), 2);
    frame(&mut a);
    let job = a
        .take_decode()
        .expect("the page with the hit is drawn again");
    let (plain, marked) = job.drawings();
    let job_event = job.run();
    feed(&mut a, [job_event]);
    draw_pages(&mut a);
    let f = frame(&mut a);
    assert_eq!(symbol(&f, 2, 0), placeholder(14, 0));
    assert!(a.pending_pulse.is_none());

    // The drawing differs from the page's only in a box, every pixel there
    // inverted, and the box holds the word's ink and little more.
    let ink = ink_box(&plain).expect("the word is drawn");
    let changed = changed_box(&plain, &marked).expect("the hit is marked");
    for y in 0..plain.height {
        for x in 0..plain.width {
            let (p, m) = (pixel(&plain, x, y), pixel(&marked, x, y));
            if inside(changed, x, y) {
                assert_eq!(
                    m,
                    [255 - p[0], 255 - p[1], 255 - p[2], p[3]],
                    "({x}, {y})"
                );
            } else {
                assert_eq!(m, p, "({x}, {y})");
            }
        }
    }
    let (ix0, iy0, ix1, iy1) = ink;
    let (cx0, cy0, cx1, cy1) = changed;
    assert!(
        cx0 <= ix0 && cy0 <= iy0 && cx1 >= ix1 && cy1 >= iy1,
        "{changed:?} {ink:?}"
    );
    let slack = (iy1 - iy0).max(4);
    assert!(
        ix0 - cx0 <= slack
            && cx1 - ix1 <= slack
            && iy0 - cy0 <= slack
            && cy1 - iy1 <= slack,
        "{changed:?} round {ink:?}"
    );
}

#[test]
fn a_hit_whose_text_moved_is_forgotten_and_one_still_there_is_kept() {
    // 10 columns: a line of up to 20 characters takes two rows.
    let mut lines = vec!["top", "a needle b needle"];
    lines.extend(["filler"; 20]);
    let doc = Remaking::new(&lines);
    let view =
        FileView::new("t".to_owned(), Arc::clone(&doc) as Arc<dyn Document>);
    let mut a = App::new(vec![view], still(), (10, 6));
    find(&mut a, "needle");
    assert_eq!(rows(&mut a)[0], "a needle b");

    // Still where it was: `n` goes on past it.
    doc.set(1, "a needle b needle c");
    feed(
        &mut a,
        [AppEvent::Remade {
            file: 0,
            blocks: 1..2,
        }],
    );
    next(&mut a);
    assert_eq!(rows(&mut a)[0], " needle c");

    // Moved: forgotten, so `n` goes on from the top of the screen, never from
    // where the old hit was.
    press(&mut a, "g");
    find(&mut a, "needle");
    assert_eq!(rows(&mut a)[0], "a needle b");
    doc.set(1, "needle a b needle");
    feed(
        &mut a,
        [AppEvent::Remade {
            file: 0,
            blocks: 1..2,
        }],
    );
    next(&mut a);
    assert_eq!(rows(&mut a)[0], "needle a b");

    // A hit near the end, the page after it still to come (`…`): it lands as
    // low as the end lets it. Once that page's text comes, it goes on top, as
    // a hit lands, unless the reader moved since.
    for moved in [false, true] {
        let mut lines = vec!["top"];
        lines.extend(["filler"; 10]);
        lines.extend(["a needle", "…"]);
        let doc = Remaking::new(&lines);
        let view = FileView::new(
            "t".to_owned(),
            Arc::clone(&doc) as Arc<dyn Document>,
        );
        let mut a = App::new(vec![view], still(), (10, 6));
        find(&mut a, "needle");
        assert_eq!(
            rows(&mut a),
            ["filler", "filler", "filler", "a needle", "…"]
        );
        if moved {
            press(&mut a, "k");
        }
        let before = rows(&mut a);
        doc.set(12, "more 1");
        for n in 2..=5 {
            doc.push(&format!("more {n}"));
        }
        feed(
            &mut a,
            [AppEvent::Remade {
                file: 0,
                blocks: 12..17,
            }],
        );
        if moved {
            assert_eq!(rows(&mut a), before);
        } else {
            assert_eq!(
                rows(&mut a),
                ["a needle", "more 1", "more 2", "more 3", "more 4"]
            );
        }
    }
}

#[test]
fn a_search_of_the_pages_never_stops_on_a_page_rule() {
    // `── page 3 ──` names a page in the text view only: no page says it.
    let dir = Dir::new("pdf-rules");
    let mut a =
        app_of(opened(&dir, "paper.pdf", &lettered(3)), (40, 8), KITTY);
    draw_pages(&mut a);
    let top = a.file().viewport.top();
    find(&mut a, "page 3");
    assert_eq!(a.message(), Some("No matches for \"page 3\""));
    assert_eq!(a.file().viewport.top(), top);
    // A word the pages say is still found past the rules of the pages before
    // it.
    find(&mut a, "page|charlie 2");
    assert_eq!(a.message(), None);
    assert_eq!(top_page(&a), 2);

    // The text view finds the rule, as the text it shows.
    press(&mut a, "gv");
    find(&mut a, "page 3");
    assert_eq!(a.message(), None);
    let hit = a.search.shown_match().expect("a hit");
    assert_eq!(hit.anchor.block, BlockId(2 << 32), "page 3's rule");
}

#[test]
fn the_find_prompts_count_never_pushes_the_text_shown_out() {
    // 300 pages, more than the text kept holds, each saying `goes on`:
    // counting a pattern as it is typed reads them all, and the text on
    // screen stays.
    let bytes = lettered(300).build();
    let file = few_fmt_pdf::PdfFile::open(few_stream::HeldBytes::Memory(
        bytes.into(),
    ))
    .unwrap();
    file.text().read(&file, 0, true);
    let doc: Arc<dyn Document> =
        Arc::new(few_fmt_pdf::PdfTextDocument::new(file));
    let view = FileView::new("paper.pdf".to_owned(), doc);
    let mut a = App::new(vec![view], still(), (40, 8));
    let before = rows(&mut a);
    assert_eq!(before[4], "alpha 1 goes on");
    let out = press(&mut a, "/goes");
    let mut counted = 0;
    for command in out {
        let Command::Search {
            job: SearchJob::Count { query },
            ..
        } = command
        else {
            continue;
        };
        // As the runtime's worker counts.
        let doc = Arc::clone(a.file().search_doc());
        let cancel =
            Cancel::new(Arc::new(std::sync::atomic::AtomicU64::new(0)));
        let first = Anchor::start(doc.first().unwrap());
        doc.search(&query, first, Direction::Forward, &cancel, &mut |_| {
            counted += 1;
            Flow::Continue
        });
    }
    assert!(counted >= 300, "{counted}");
    assert_eq!(rows(&mut a)[..5], before[..5]);
}

type Box4 = (u32, u32, u32, u32);

fn pixel(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * img.width + x) * 4) as usize;
    img.pixels[at..at + 4].try_into().unwrap()
}

fn inside((x0, y0, x1, y1): Box4, x: u32, y: u32) -> bool {
    (x0..=x1).contains(&x) && (y0..=y1).contains(&y)
}

/// The smallest box (inclusive) holding every pixel `keep` picks.
fn bounding(
    img: &RgbaImage,
    keep: impl Fn(u32, u32) -> bool,
) -> Option<Box4> {
    let mut found: Option<Box4> = None;
    for y in 0..img.height {
        for x in 0..img.width {
            if keep(x, y) {
                found = Some(match found {
                    None => (x, y, x, y),
                    Some((x0, y0, x1, y1)) => {
                        (x0.min(x), y0.min(y), x1.max(x), y1.max(y))
                    }
                });
            }
        }
    }
    found
}

/// Where the page is inked: its dark pixels.
fn ink_box(img: &RgbaImage) -> Option<Box4> {
    bounding(img, |x, y| pixel(img, x, y)[0] < 128)
}

/// Where `marked` differs from `plain`.
fn changed_box(plain: &RgbaImage, marked: &RgbaImage) -> Option<Box4> {
    bounding(plain, |x, y| pixel(plain, x, y) != pixel(marked, x, y))
}

/// Lines of text the test changes as a PDF's pages change when their text
/// comes, telling the app then.
struct Remaking {
    lines: Mutex<Vec<String>>,
}

impl Remaking {
    fn new(lines: &[&str]) -> Arc<Remaking> {
        Arc::new(Remaking {
            lines: Mutex::new(
                lines.iter().map(|l| (*l).to_owned()).collect(),
            ),
        })
    }

    fn set(&self, n: usize, text: &str) {
        self.lines.lock().unwrap()[n] = text.to_owned();
    }

    fn push(&self, text: &str) {
        self.lines.lock().unwrap().push(text.to_owned());
    }

    fn count(&self) -> u64 {
        self.lines.lock().unwrap().len() as u64
    }
}

impl Document for Remaking {
    fn first(&self) -> Option<BlockId> {
        (self.count() > 0).then_some(BlockId(0))
    }
    fn last(&self) -> Option<BlockId> {
        self.count().checked_sub(1).map(BlockId)
    }
    fn next(&self, id: BlockId) -> Option<BlockId> {
        (id.0 + 1 < self.count()).then_some(BlockId(id.0 + 1))
    }
    fn prev(&self, id: BlockId) -> Option<BlockId> {
        id.0.checked_sub(1).map(BlockId)
    }
    fn block(&self, id: BlockId) -> Arc<Block> {
        let mut line = StyledLine::default();
        if let Some(text) = self.lines.lock().unwrap().get(id.0 as usize) {
            line.push(text, Style::new());
        }
        Arc::new(Block::Line(line))
    }
    fn seek_fraction(&self, _: f64) -> Option<BlockId> {
        self.first()
    }
    fn fraction(&self, id: BlockId) -> f64 {
        (id.0 + 1) as f64 / self.count() as f64
    }
    fn line_number(&self, id: BlockId) -> LineNumber {
        LineNumber::Known(id.0 + 1)
    }
    fn block_for_line(&self, line: u64) -> Option<BlockId> {
        let id = line.checked_sub(1)?;
        (id < self.count()).then_some(BlockId(id))
    }
    fn total_lines(&self) -> Option<u64> {
        Some(self.count())
    }
    fn len_bytes(&self) -> u64 {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .map(|l| l.len() as u64 + 1)
            .sum()
    }
    fn is_complete(&self) -> bool {
        true
    }
    fn refresh(&self) -> Refresh {
        Refresh::Unchanged
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    /// Forward only, which is all `/` and `n` ask of it here.
    fn search(
        &self,
        q: &Query,
        from: Anchor,
        _: few_doc::Direction,
        _: &Cancel,
        on_hit: &mut dyn FnMut(Match) -> Flow,
    ) {
        let lines = self.lines.lock().unwrap().clone();
        for (n, line) in lines.iter().enumerate().skip(from.block.0 as usize)
        {
            let start = if n as u64 == from.block.0 {
                from.offset as usize
            } else {
                0
            };
            for m in q.regex().find_iter(&line[start.min(line.len())..]) {
                let hit = Match {
                    anchor: Anchor {
                        block: BlockId(n as u64),
                        offset: (start + m.start()) as u32,
                    },
                    len: m.len() as u32,
                };
                if on_hit(hit) == Flow::Stop {
                    return;
                }
            }
        }
    }
}
