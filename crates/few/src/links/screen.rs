//! The links of the blocks the viewport draws: each block's resolved as it
//! is met, and each link put in the frame's table when a glyph of it is
//! drawn (a reference to a file looked up then, and queued to be looked
//! for when it is new), so a link that doesn't show costs the frame
//! nothing.

use std::ops::Range;

use few_doc::{BlockId, Layout, LinkId, StyledLine};
use few_term::{Frame, LinkRef};

use super::{Checks, LinkTo, ShownLink, place_of, resolve, text};
use crate::ui::{LinkLook, LinkSource};

/// Room for the links of the block being drawn, kept from frame to frame,
/// so drawing links allocates nothing once it has grown.
#[derive(Debug, Default)]
pub struct LinkScratch {
    /// The block's links, in order. A reference to a file that is text in
    /// this frame ends where it starts, from its first glyph on.
    shown: Vec<ShownLink>,
    /// Each link's place in the frame's table, once a glyph of it is drawn.
    refs: Vec<Option<LinkRef>>,
    /// The editor's link being written, kept for its room.
    editor: String,
}

/// The links of a file as its blocks are drawn into a frame.
pub struct ScreenLinks<'a> {
    scratch: &'a mut LinkScratch,
    /// The file's references to files, and where to queue new ones.
    checks: Checks<'a>,
    /// The block being drawn.
    block: BlockId,
    /// The first link of the block that does not end before the glyph last
    /// asked about.
    cursor: usize,
    /// The bytes that link covers; past every glyph when there is none.
    next: Range<u32>,
}

/// Where no link is.
const NOWHERE: Range<u32> = u32::MAX..u32::MAX;

impl<'a> ScreenLinks<'a> {
    /// The links of the file `checks` are for, using `scratch` for each
    /// block's.
    pub fn new(
        scratch: &'a mut LinkScratch,
        checks: Checks<'a>,
    ) -> ScreenLinks<'a> {
        ScreenLinks {
            scratch,
            checks,
            block: BlockId(0),
            cursor: 0,
            next: NOWHERE,
        }
    }

    /// Points at link `cursor` of the block.
    fn seek(&mut self, cursor: usize) {
        self.cursor = cursor;
        self.next = self
            .scratch
            .shown
            .get(cursor)
            .map_or(NOWHERE, |link| link.at.clone());
    }

    /// A first glyph of link `i` of the block, which is `line`, is drawn:
    /// it goes in `f`'s table, named by where it starts; `None` for a
    /// reference to a file not found (yet), which is text.
    fn first_glyph(
        &mut self,
        f: &mut Frame,
        line: &StyledLine,
        i: usize,
    ) -> Option<LinkRef> {
        let LinkScratch {
            shown,
            editor: scratch,
            ..
        } = &mut *self.scratch;
        let link = &shown[i];
        let place = place_of(self.checks.file, self.block, link.at.start);
        let written = text(line, &link.at);
        Some(match &link.to {
            LinkTo::Input(target) => f
                .links
                .add(place, &[line.link_target(*target).unwrap_or_default()]),
            LinkTo::Web { www: true } => {
                f.links.add(place, &["http://", written])
            }
            LinkTo::Web { www: false } | LinkTo::RemoteFile => {
                f.links.add(place, &[written])
            }
            LinkTo::File {
                key,
                url_path,
                line: at_line,
                column,
            } => {
                let url_path = url_path.as_ref().map(|path| text(line, path));
                let editor = self.checks.editor;
                let host = self.checks.host.unwrap_or_default();
                let path = self.checks.look(text(line, key), url_path)?;
                match (editor, at_line) {
                    (Some(links), Some(at_line)) => {
                        scratch.clear();
                        links.write(scratch, path, *at_line, *column);
                        f.links.add(place, &[scratch])
                    }
                    _ => f.links.add(place, &["file://", host, path]),
                }
            }
        })
    }
}

// `enter_block` is asked for every block drawn and `at` for every glyph of a
// row with links. Once a table's rows asked too, the compiler stopped
// putting them inside the text's loop, and a screen of text with links took
// about 3% longer to draw (the `frame/compose_200x60_links` bench); kept
// inline, it takes what it took before, within the bench's noise.
impl LinkSource for ScreenLinks<'_> {
    #[inline]
    fn enter_block(
        &mut self,
        id: BlockId,
        line: &StyledLine,
        layout: &Layout,
    ) -> bool {
        // Most blocks hold no link at all: nothing to resolve.
        if layout.links.is_empty() && line.link_target(LinkId(0)).is_none() {
            return false;
        }
        let LinkScratch { shown, refs, .. } = &mut *self.scratch;
        resolve(line, &layout.links, self.checks.host, shown);
        refs.clear();
        refs.resize(shown.len(), None);
        let any = !shown.is_empty();
        self.block = id;
        self.seek(0);
        any
    }

    fn row(&mut self, shows: Range<u32>) -> bool {
        let cursor = self
            .scratch
            .shown
            .partition_point(|link| link.at.end <= shows.start);
        self.seek(cursor);
        self.next.start < shows.end
    }

    #[inline(always)]
    fn at(
        &mut self,
        f: &mut Frame,
        line: &StyledLine,
        offset: u32,
    ) -> Option<LinkLook> {
        while offset >= self.next.end
            && self.cursor < self.scratch.shown.len()
        {
            self.seek(self.cursor + 1);
        }
        if offset < self.next.start {
            return None;
        }
        let i = self.cursor;
        let link = match self.scratch.refs[i] {
            Some(link) => link,
            None => {
                let Some(link) = self.first_glyph(f, line, i) else {
                    // Text in this frame: it ends where it starts, so no
                    // glyph asks again.
                    let at = &mut self.scratch.shown[i].at;
                    at.end = at.start;
                    self.next = at.clone();
                    return None;
                };
                self.scratch.refs[i] = Some(link);
                link
            }
        };
        Some(LinkLook {
            link,
            own_colours: matches!(self.scratch.shown[i].to, LinkTo::Input(_)),
        })
    }
}
