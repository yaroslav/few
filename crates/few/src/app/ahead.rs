//! Styling ahead while idle: after a frame of a highlighted file, the screens
//! above and below the view are styled and laid out a block at a time, the
//! direction of travel first, so paging and scrolling there find them ready.
//! When the frame drew blocks plain, out of time to style them, the blocks
//! on screen come first, each drawn again as soon as it is styled.
//!
//! It runs on the UI thread between events, a block per turn, so a key waits
//! at most for the block being styled. A highlighted document shares one warm
//! cursor between its readers: styling ahead on another thread would take it
//! from under the frame being drawn and make that frame replay instead. Any
//! other file styles in microseconds: an idle turn lays out the next screen
//! in the direction of travel in one go (long wrapped lines, reads from a
//! cold disk), and that is all.

use std::ops::Range;

use few_doc::{BlockId, Direction, LayoutOpts, Pane, VisibleRow};

use super::App;

/// What is still to style ahead of a view.
pub(super) struct Ahead {
    /// The view it is for.
    view: View,
    /// The next block on screen to look at, while the last frame drew some
    /// plain.
    shown: Option<BlockId>,
    down: Option<Walk>,
    up: Option<Walk>,
    /// The blocks styled ahead so far, and the ones drawn, start in here.
    reached: Range<u64>,
}

/// A view as drawn: what styling ahead goes out from.
#[derive(Clone, Copy, PartialEq, Eq)]
struct View {
    file: usize,
    /// The first and the last row on screen.
    first: VisibleRow,
    last: VisibleRow,
    opts: LayoutOpts,
    /// Rows of text on screen, and so in each screen ahead.
    height: usize,
}

/// One way out from the screen: the block reached last and the rows still
/// wanted past it.
#[derive(Clone, Copy)]
struct Walk {
    from: BlockId,
    rows: usize,
}

impl Walk {
    fn new(from: BlockId, rows: usize) -> Option<Walk> {
        (rows > 0).then_some(Walk { from, rows })
    }
}

impl Ahead {
    /// A screen each way from `view`.
    fn around(view: View, p: &mut Pane) -> Ahead {
        let View {
            first,
            last,
            height,
            ..
        } = view;
        let below =
            p.layout(last.block).rows.len().saturating_sub(last.row + 1);
        Ahead {
            view,
            shown: None,
            down: Walk::new(last.block, height.saturating_sub(below)),
            up: Walk::new(first.block, height.saturating_sub(first.row)),
            reached: first.block.0..last.block.0 + 1,
        }
    }

    /// The last frame drew blocks plain: the ones on screen are looked at
    /// again, from the top.
    fn restyle_shown(&mut self) {
        self.shown = Some(self.view.first.block);
    }

    /// Styles the next block on screen that is not styled yet; returns
    /// whether there was one.
    fn style_shown(&mut self, p: &mut Pane) -> bool {
        while let Some(id) = self.shown {
            self.shown = (id < self.view.last.block)
                .then(|| p.doc.next(id))
                .flatten();
            let styled = few_doc::blocks_styled();
            let _ = p.doc.block(id);
            if few_doc::blocks_styled() != styled {
                return true;
            }
        }
        false
    }

    /// Styles the next block on screen not styled yet, else styles and lays
    /// out the next block `first` way, or the other way once that is done.
    /// Returns whether a block on screen was styled, and whether any block is
    /// left.
    fn step(&mut self, p: &mut Pane, first: Direction) -> (bool, bool) {
        if self.style_shown(p) {
            return (true, true);
        }
        for dir in [first, first.reversed()] {
            let walk = match dir {
                Direction::Forward => &mut self.down,
                Direction::Backward => &mut self.up,
            };
            let Some(Walk { from, rows }) = *walk else {
                continue;
            };
            let next = match dir {
                Direction::Forward => p.doc.next(from),
                Direction::Backward => p.doc.prev(from),
            };
            *walk = next.and_then(|id| {
                // Into the document's cache, even when its layout is cached.
                let _ = p.doc.block(id);
                let laid = p.layout(id).rows.len();
                self.reached.start = self.reached.start.min(id.0);
                self.reached.end = self.reached.end.max(id.0 + 1);
                Walk::new(id, rows.saturating_sub(laid))
            });
            break;
        }
        (false, self.down.is_some() || self.up.is_some())
    }
}

impl App {
    /// One idle turn: styles and lays out the next block of the screens
    /// above and below the view of a highlighted file as last drawn, the
    /// direction of travel first. Returns whether any block is left to do;
    /// none is once both screens are done or reach an end of the file, until
    /// a frame shows another view, the text changes, or a highlighting report
    /// over them drops what was styled from a guess. When the last frame drew
    /// blocks plain (out of time to style them), the turn styles the next of
    /// those on screen instead, and the frame is drawn again; that frame
    /// styles nothing more, so a key waits for one block at most. A file
    /// without a highlighter has the next screen in the direction of travel
    /// laid out at once, with nothing left after. Shows a read error or a
    /// styling failure met on the way.
    pub fn prefetch(&mut self) -> bool {
        // Only a styler that carries state gets a highlighter, and not once
        // it has failed; one that fails while its highlighter runs keeps it,
        // and styling ahead the plain text it shows from then on is cheap.
        // Between a reload and the restart, a file has none either.
        if self.files[self.current].highlighter.is_none() {
            self.lay_out_next_screen();
            return false;
        }
        let Some(drawn) = self
            .drawn
            .filter(|d| !self.dirty && d.file() == self.current)
        else {
            return false;
        };
        let fv = &mut self.files[self.current];
        let Some((first, last)) = drawn.edges() else {
            return false;
        };
        let view = View {
            file: self.current,
            first,
            last,
            opts: drawn.opts(),
            height: usize::from(drawn.height()),
        };
        // A turn styles its block whatever the last frame spent.
        few_doc::style_within(None);
        let (_, mut p) = fv.parts(view.opts);
        let ahead = match &mut self.ahead {
            Some(ahead) if ahead.view == view => ahead,
            stale => stale.insert(Ahead::around(view, &mut p)),
        };
        if std::mem::take(&mut self.left_plain) {
            ahead.restyle_shown();
        }
        let (restyled, more) = ahead.step(&mut p, self.travel);
        // Text still arriving is read ahead of what was styled ahead too.
        if let Some(stream) = &fv.stream {
            stream.want(ahead.reached.end);
        }
        self.dirty |= restyled;
        self.collect_read_errors();
        self.collect_styling_failures();
        // The frame that shows what this turn did draws nothing else anew.
        self.idle_redraw = self.dirty;
        more
    }

    /// A highlighting report over blocks of the current file in `bytes`:
    /// those styled ahead from a guess were dropped, so they are styled
    /// again. (A frame drawn only to show the report does not do that: it
    /// shows the same view.)
    pub(super) fn restyle_ahead(&mut self, bytes: Range<u64>) {
        if !bytes.is_empty()
            && self.ahead.as_ref().is_some_and(|a| {
                a.reached.start < bytes.end && bytes.start < a.reached.end
            })
        {
            self.ahead = None;
        }
    }
}
