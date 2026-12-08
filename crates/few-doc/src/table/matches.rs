//! The matches of a search in a table row: each cell searched as a text of
//! its own.

use crate::search::{Flow, Query};

/// Calls `each(start, end)` (positions in `text`) for the matches of `q` in
/// a table row's text, cell by cell, in order, until it says
/// [`Flow::Stop`]; whether it did. `ends` says where each cell ends (cell
/// `i` runs from the end of the one before it). No match runs across
/// cells: `^`, `$` and `\b` see the cell, as they see a line, and its
/// matches are the ones the regex crate's `find_iter` finds in it alone.
pub fn cell_matches(
    q: &Query,
    text: &str,
    ends: &[u32],
    mut each: impl FnMut(u32, u32) -> Flow,
) -> Flow {
    let re = q.regex();
    let mut start = 0;
    for &end in ends {
        let end = end as usize;
        let Some(cell) = text.get(start..end) else {
            break;
        };
        for m in re.find_iter(cell) {
            if each((start + m.start()) as u32, (start + m.end()) as u32)
                == Flow::Stop
            {
                return Flow::Stop;
            }
        }
        start = end;
    }
    Flow::Continue
}
