//! Formed lines drawn: the lead on every row beside the mark column and the
//! gutter (a hanging line's later rows further in), scrolled sideways with
//! the text, never matched, flashed or linked; a rule after its lead.

use few_doc::{FormedLine, LayoutCache, LayoutOpts, Lead, cell_width};
use ratatui_core::style::Style;

use super::*;

fn text(s: &str) -> StyledLine {
    let mut line = StyledLine::default();
    line.push(s, Style::new());
    line
}

fn lead(first: &str, rest: &str) -> Lead {
    Lead::new(&[(first, Style::new())], &[(rest, Style::new())])
}

/// `s` with `first` before its first row and `rest` before the others, those
/// `hang` columns further in.
fn formed(s: &str, first: &str, rest: &str, hang: u16) -> Block {
    Block::Formed(Box::new(FormedLine::new(
        text(s),
        lead(first, rest).hanging(hang),
    )))
}

fn opts(width: u16, wrap: Wrap) -> LayoutOpts {
    LayoutOpts {
        width,
        wrap,
        tab_width: 8,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts::NONE,
        page_margins: PageMargins::default(),
    }
}

/// The cells showing bytes `span` of block `block` of `doc`, drawn into
/// `area` from the document's first block.
fn flashed(
    doc: &VecDoc,
    s: &ContentStyle,
    (width, wrap): (u16, Wrap),
    area: Rect,
    block: u64,
    span: (u32, u32),
) -> Vec<Rect> {
    let mut layouts = LayoutCache::new(16);
    let mut p = Pane {
        doc,
        layouts: &mut layouts,
        opts: opts(width, wrap),
    };
    let v = Viewport::at(few_doc::Anchor::start(BlockId(0)), area.height);
    span_cells(area, &v, &mut p, s, BlockId(block), span)
}

proptest! {
    #[test]
    fn the_lead_shows_on_every_row_and_matches_and_flashes_are_texts_alone(
        blocks in proptest::collection::vec(
            ("[a-c 界\t]{0,30}", "[│•0-9.a-c 界]{0,6}", 0u16..3),
            1..5,
        ),
        width in 1u16..16,
        chop: bool,
        hscroll in 0u32..20,
        gutter in prop_oneof![Just(0u16), 4u16..6],
        pat in "[a-c]{1,2}",
    ) {
        let doc = VecDoc::of_blocks(
            blocks
                .iter()
                .map(|(s, first, hang)| {
                    formed(s, first, &" ".repeat(cell_width(first)), *hang)
                })
                .collect(),
        );
        let query = q(&pat);
        let wrap = if chop { Wrap::Chop } else { Wrap::Words };
        let s = ContentStyle {
            gutter,
            hscroll,
            highlight: Some(&query),
            ..plain()
        };
        let area = Rect::new(0, 0, gutter + width, 8);
        let mut f = Frame::new(area.width, area.height);
        draw_doc(&mut f, area, &doc, &s, width, wrap);
        let shifted = if chop { hscroll } else { 0 };
        let o = opts(width, wrap);

        // Each row starts with its lead, never lit.
        let mut layouts = LayoutCache::new(16);
        let mut p = Pane {
            doc: &doc,
            layouts: &mut layouts,
            opts: o,
        };
        let v =
            Viewport::at(few_doc::Anchor::start(BlockId(0)), area.height);
        for (y, vr) in v.visible_rows(&mut p).iter().enumerate() {
            let block = doc.block(vr.block);
            let formed = block.formed().unwrap();
            let mut x = 0u16;
            for g in formed.lead_glyphs(vr.row, &o, shifted) {
                if x >= width {
                    break;
                }
                let cell = f.buf.cell((gutter + x, y as u16)).unwrap();
                let whole = x + u16::from(g.width) <= width;
                prop_assert_eq!(
                    cell.symbol(),
                    if whole { g.symbol } else { " " },
                    "row {}",
                    y
                );
                prop_assert!(
                    !cell.modifier.contains(Modifier::REVERSED),
                    "lead lit on row {}",
                    y
                );
                x += u16::from(g.width);
            }
        }

        // The cells lit are those a hit on each match would flash.
        let mut covered = std::collections::BTreeSet::new();
        for (i, (s_text, _, _)) in blocks.iter().enumerate() {
            for m in query
                .regex()
                .find_iter(s_text)
                .filter(|m| m.start() < m.end())
            {
                let span = (m.start() as u32, m.end() as u32);
                for r in
                    flashed(&doc, &s, (width, wrap), area, i as u64, span)
                {
                    for x in r.x..r.right() {
                        covered.insert((x, r.y));
                    }
                }
            }
        }
        let lit: std::collections::BTreeSet<(u16, u16)> = (0..area.height)
            .flat_map(|y| (0..area.width).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                f.buf
                    .cell((x, y))
                    .unwrap()
                    .modifier
                    .contains(Modifier::REVERSED)
            })
            .collect();
        prop_assert_eq!(covered, lit);
    }
}
