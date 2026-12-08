//! Fitting text into a number of display columns.

use unicode_segmentation::UnicodeSegmentation;

/// Display columns of a text by [`few_doc::cell_width`], the rule layout
/// uses and the frame buffer follows.
pub(super) trait Cols {
    fn cols(&self) -> usize;
}

impl Cols for str {
    fn cols(&self) -> usize {
        few_doc::cell_width(self)
    }
}

/// How an over-long text is cut.
#[derive(Clone, Copy)]
pub(super) enum Cut {
    /// `ab…yz`: for names.
    Middle,
    /// `abcd…`: for messages.
    End,
}

/// `text` cut to at most `budget` display columns.
pub(super) fn shorten(text: &str, budget: usize, cut: Cut) -> String {
    if text.cols() <= budget {
        return text.to_owned();
    }
    if budget <= 1 {
        return "…".repeat(budget);
    }
    let keep = budget - 1;
    let (head_cols, tail_cols) = match cut {
        Cut::Middle => (keep / 2, keep.div_ceil(2)),
        Cut::End => (keep, 0),
    };
    let mut out = String::new();
    let mut used = 0;
    for g in text.graphemes(true) {
        if used + g.cols() > head_cols {
            break;
        }
        used += g.cols();
        out.push_str(g);
    }
    out.push('…');
    out.push_str(tail_fitting(text, tail_cols));
    out
}

/// The longest suffix of `text` that fits in `cols` display columns.
pub(super) fn tail_fitting(text: &str, cols: usize) -> &str {
    let mut used = 0;
    let mut start = text.len();
    for (i, g) in text.grapheme_indices(true).rev() {
        used += g.cols();
        if used > cols {
            break;
        }
        start = i;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use ratatui_core::buffer::CellWidth;

    /// Pieces that stress the width rule: the halfwidth sound marks,
    /// combining marks, wide CJK, emoji joined by ZWJ, and ASCII.
    fn piece() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => Just("\u{FF9E}".to_owned()),
            4 => Just("\u{FF9F}".to_owned()),
            2 => Just("\u{FF76}".to_owned()),
            2 => Just("\u{0301}".to_owned()),
            2 => Just("\u{3099}".to_owned()),
            2 => Just("\u{309A}".to_owned()),
            2 => Just("界".to_owned()),
            2 => Just("か".to_owned()),
            1 => Just("👨\u{200d}👩\u{200d}👧".to_owned()),
            1 => Just("🇯🇵".to_owned()),
            1 => Just("\u{200d}".to_owned()),
            1 => Just("\u{FE0F}".to_owned()),
            4 => "[ -~]{1,5}",
            1 => "\\PC{1,3}",
        ]
    }

    proptest! {
        #[test]
        fn one_width_rule_for_few_and_the_frame_buffer(
            pieces in prop::collection::vec(piece(), 0..12),
        ) {
            let s: String = pieces.concat();
            // The buffer leaves a single control byte undefined.
            prop_assume!(
                !(s.len() == 1 && s.as_bytes()[0].is_ascii_control())
            );
            prop_assert_eq!(
                few_doc::cell_width(&s),
                usize::from(s.as_str().cell_width()),
                "{:?}",
                s
            );
        }
    }
}
