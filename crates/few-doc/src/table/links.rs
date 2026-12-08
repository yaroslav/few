//! The links in a table row: found in each cell's text on its own, so none
//! runs from one cell into the next.

use std::ops::Range;

use super::TableRow;
use crate::links::{
    FoundLink, FoundTarget, MAX_LINKS_PER_BLOCK, find_links,
    may_go_on_past_the_end,
};

impl TableRow {
    /// Finds the links in the row's cells into `out`, which it clears
    /// first: each cell's own, looked for in its text alone as a line's are
    /// ([`find_links`]), their bytes counted in the row's text; in order,
    /// and at most [`MAX_LINKS_PER_BLOCK`] in all, the first ones. In a row
    /// its source holds more of ([`TableRow::set_cut`]), a link with only
    /// what its end leaves out after it in the last cell is left out: it
    /// may go on in what the row doesn't hold.
    pub(crate) fn find_links(&self, out: &mut Vec<FoundLink>) {
        out.clear();
        let text = self.text();
        let cells = self.cells();
        // Each cell's, reused from cell to cell.
        let mut own = Vec::new();
        for c in 0..cells {
            let room = MAX_LINKS_PER_BLOCK - out.len();
            if room == 0 {
                break;
            }
            let bytes = self.cell(c);
            let cell = &text[bytes.start as usize..bytes.end as usize];
            if cell.is_empty() {
                continue;
            }
            find_links(cell, &mut own);
            let goes_on = self.is_cut() && c + 1 == cells;
            let kept = own
                .drain(..)
                .filter(|link| {
                    !(goes_on && may_go_on_past_the_end(cell, link))
                })
                .take(room);
            out.extend(kept.map(|link| moved(link, bytes.start)));
        }
    }
}

/// `link`, found in a cell's text, with its bytes counted in the row's: the
/// cell starts at byte `by` of it.
fn moved(link: FoundLink, by: u32) -> FoundLink {
    let at = |bytes: Range<u32>| bytes.start + by..bytes.end + by;
    let target = match link.target {
        FoundTarget::Web { www } => FoundTarget::Web { www },
        FoundTarget::FileUrl { host, path } => FoundTarget::FileUrl {
            host: at(host),
            path: at(path),
        },
        FoundTarget::File { path, line, column } => FoundTarget::File {
            path: at(path),
            line,
            column,
        },
    };
    FoundLink {
        at: at(link.at),
        target,
    }
}
