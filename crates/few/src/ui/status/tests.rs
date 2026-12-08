use super::*;
use crate::ui::test_support::*;
use few_doc::LineNumber;
use few_term::Frame;
use proptest::prelude::*;
use ratatui_core::buffer::CellWidth;

/// `notes.txt`, lines 1–48 of 1 203, at 12%.
fn info() -> StatusInfo {
    StatusInfo {
        name: "notes.txt".into(),
        encoding: None,
        first_line: LineNumber::Known(1),
        last_line: LineNumber::Known(48),
        total: Some(1203),
        digits: 4,
        percent: Some(12),
        at_end: false,
        following: false,
        detail: Detail::Lines,
    }
}

fn drawn(i: &StatusInfo, hints: &str, w: u16) -> Frame {
    let mut f = Frame::new(w, 1);
    draw_status(&mut f, 0, &status_segments(i, hints, w), i.percent);
    f
}
fn text(i: &StatusInfo, hints: &str, w: u16) -> String {
    row_text(&drawn(i, hints, w), 0)
}

/// Names and hints of any characters, often wide ones.
fn arb_text(max: usize) -> impl Strategy<Value = String> {
    let regex = |r: String| proptest::string::string_regex(&r).unwrap();
    prop_oneof![
        regex(format!("\\PC{{0,{max}}}")),
        regex(format!("[界a-z ·]{{0,{max}}}")),
    ]
}

proptest! {
    #[test]
    fn status_row_always_fills_the_width_and_shows_the_percentage(
        name in arb_text(40), hints in arb_text(30), w in 0u16..150,
        pct in proptest::option::of(0u8..=100), end: bool, follow: bool,
    ) {
        let mut i = info();
        i.name = name;
        i.percent = pct;
        i.at_end = end;
        i.following = follow;
        let s = text(&i, &hints, w);
        prop_assert_eq!(usize::from(s.cell_width()), usize::from(w));
        match pct {
            Some(pct) => {
                let p = format!("{pct}%");
                let shown =
                    s.contains(&p) || (follow && s.contains("following"));
                if usize::from(w) >= p.len() {
                    prop_assert!(shown, "{:?}", s);
                }
            }
            // No position: no rule, only what the name and hints hold.
            None => {
                let in_texts = (i.name.clone() + &hints).matches('─').count();
                prop_assert!(s.matches('─').count() <= in_texts, "{:?}", s);
            }
        }
        // The last column is never covered by text.
        if w >= 12 {
            let last = s.chars().last().unwrap();
            prop_assert!(last == ' ' || last == '─', "{:?}", s);
        }
    }

}
