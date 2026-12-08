//! The one rule for how many terminal columns a text takes.

use unicode_width::UnicodeWidthStr;

/// Display columns of `text` the way a terminal draws it.
///
/// This is `unicode-width` plus one column for each halfwidth voiced and
/// semi-voiced sound mark (U+FF9E, U+FF9F). `unicode-width` gives them no
/// width because they extend the preceding character, but terminals put each
/// in a cell of its own, and so does the frame buffer. Every measure of text
/// that reaches the screen goes through this function, so layout, drawing and
/// the status row cannot disagree.
#[must_use]
pub fn cell_width(text: &str) -> usize {
    let width = text.width();
    if text.is_ascii() {
        return width;
    }
    width
        + text
            .chars()
            .filter(|c| matches!(c, '\u{FF9E}' | '\u{FF9F}'))
            .count()
}
