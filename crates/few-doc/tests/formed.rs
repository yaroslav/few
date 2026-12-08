//! Formed lines: a line of text with a lead drawn before each of its rows
//! (a list's marker, a quote's bar), or set preformatted: how they lay out.
//! What they draw is shown through the document look (`tests/look.rs`) and
//! the viewer's frames.

use few_doc::{
    FormedLine, ImageZoom, LayoutOpts, Lead, MIN_TEXT_COLS, PageMargins,
    RowPlace, StyledLine, TableOpts, Wrap, cell_width,
};
use proptest::prelude::*;
use ratatui_core::style::Style;
use unicode_segmentation::UnicodeSegmentation;

fn opts(width: u16, wrap: Wrap) -> LayoutOpts {
    LayoutOpts {
        width,
        wrap,
        tab_width: 4,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts::NONE,
        page_margins: PageMargins::default(),
    }
}

fn plain(text: &str) -> StyledLine {
    let mut line = StyledLine::default();
    line.push(text, Style::new());
    line
}

/// A lead of `first` on the first row and `rest` on the others, plain.
fn lead(first: &str, rest: &str) -> Lead {
    Lead::new(&[(first, Style::new())], &[(rest, Style::new())])
}

/// Text of words, wide characters, combining marks and tabs.
fn text_strategy() -> impl Strategy<Value = String> {
    "[a-c 界é\u{301}\t]{0,80}"
}

/// A lead's pieces: bars, markers, digits, wide characters, and control
/// characters a document may hold.
fn lead_strategy() -> impl Strategy<Value = (String, String)> {
    ("[│•◦▪0-9. 界\x1b\t]{0,24}", "[│ 界\x07]{0,24}")
}

proptest! {
    #[test]
    fn rows_partition_the_text_and_no_row_with_its_lead_passes_the_width(
        text in text_strategy(),
        (first, rest) in lead_strategy(),
        hang in 0u16..4,
        width in 0u16..50,
        words: bool,
        preformatted: bool,
        skip in 0u16..30,
        soft in proptest::collection::vec(0u32..90, 0..6),
    ) {
        let o = opts(width, if words { Wrap::Words } else { Wrap::Anywhere });
        let lead = lead(&first, &rest).hanging(hang);
        let formed = if preformatted {
            FormedLine::preformatted(plain(&text), lead.clone())
        } else {
            FormedLine::new(plain(&text), lead.clone())
        };
        // Soft breaks anywhere in the text, some of them left out as unfit.
        let mut soft = soft;
        soft.sort_unstable();
        let formed = formed.with_soft_breaks(soft);
        let layout = formed.layout(o);
        let (first_cols, later_cols) =
            (formed.lead_cols_on(0, &o), formed.lead_cols_on(1, &o));
        let text_opts = formed.text_opts(o);
        prop_assert!(first_cols <= lead.cols());
        prop_assert!(text_opts.width >= 1);
        prop_assert_eq!(
            u32::from(later_cols) + u32::from(text_opts.width),
            u32::from(width.max(1))
        );
        // The later rows hang that much further in, unless the lead is cut to
        // leave the text its columns.
        prop_assert!(
            later_cols >= first_cols && later_cols - first_cols <= hang
        );
        if lead.cols() + hang + MIN_TEXT_COLS <= width {
            prop_assert_eq!(later_cols - first_cols, hang);
        }
        prop_assert_eq!(layout.rows.first().map(|r| r.start), Some(0));
        prop_assert_eq!(
            layout.rows.last().map(|r| r.end),
            Some(text.len() as u32)
        );
        for pair in layout.rows.windows(2) {
            prop_assert_eq!(pair[0].end, pair[1].start);
        }
        for (i, row) in layout.rows.iter().enumerate() {
            let lead_drawn: u32 = formed
                .lead_glyphs(i, &o, 0)
                .map(|g| u32::from(g.width))
                .sum();
            prop_assert_eq!(
                lead_drawn,
                u32::from(formed.lead_cols_on(i, &o)),
                "row {}",
                i
            );
            let text_cols: u32 = formed
                .line()
                .glyphs(*row, text_opts)
                .map(|g| u32::from(g.width))
                .sum();
            // A lone grapheme wider than the text's columns overflows alone
            // (with any that take no column).
            let lone = text[row.start as usize..row.end as usize]
                .graphemes(true)
                .filter(|g| cell_width(g) > 0)
                .count()
                == 1;
            prop_assert!(
                lead_drawn + text_cols <= u32::from(width.max(1)) || lone,
                "row {} of {:?}: {} + {} past {}",
                i,
                text,
                lead_drawn,
                text_cols,
                width
            );
        }
        // Another wrap gives the same text in rows of its own.
        let joined: String = layout
            .rows
            .iter()
            .map(|r| &text[r.start as usize..r.end as usize])
            .collect();
        prop_assert_eq!(joined, text);
        // Scrolled sideways, each row's lead takes the columns left of it:
        // each glyph as wide as it is, or a blank for the part of one cut; a
        // control character never shows.
        for row in 0..3 {
            let widths: u32 =
                lead.row(row, skip).map(|g| u32::from(g.width)).sum();
            let cols = if row == 0 {
                lead.cols()
            } else {
                lead.cols() + hang
            };
            prop_assert_eq!(widths, u32::from(cols.saturating_sub(skip)));
            for g in lead.row(row, skip) {
                prop_assert!(g.width > 0);
                prop_assert!(
                    !g.symbol.chars().any(char::is_control),
                    "{:?}",
                    g.symbol
                );
                prop_assert!(
                    g.symbol == " "
                        || usize::from(g.width) == cell_width(g.symbol),
                    "{:?}",
                    g.symbol
                );
            }
        }
    }

    #[test]
    fn under_chop_a_walk_from_a_place_goes_on_as_the_walk_from_the_row_start(
        text in "[a-c界é\t \u{301}]{0,900}",
        (first, rest) in lead_strategy(),
        col in 0u32..1500,
    ) {
        let formed = FormedLine::new(plain(&text), lead(&first, &rest));
        let o = opts(30, Wrap::Chop);
        let layout = formed.layout(o);
        let text_opts = formed.text_opts(o);
        prop_assert_eq!(layout.rows.len(), 1);
        let row = layout.rows[0];
        let walked = |from: RowPlace| {
            let mut c = from.col;
            formed
                .line()
                .glyphs_from(row, from, text_opts)
                .map(|g| {
                    let start = c;
                    c += u32::from(g.width);
                    (g.offset, g.width, start)
                })
                .collect::<Vec<_>>()
        };
        let all = walked(RowPlace { offset: 0, col: 0 });
        let place = layout.place_before_column(0, col);
        let tail: Vec<_> = all
            .into_iter()
            .filter(|(offset, ..)| *offset >= place.offset)
            .collect();
        prop_assert_eq!(walked(place), tail);
    }
}
