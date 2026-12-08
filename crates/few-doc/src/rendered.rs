//! A document few makes from a source it can also show as text: where its
//! blocks came from in that source, what it says of itself, and the state of
//! its tables and pictures, which its viewer sets.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use crate::block::Block;
use crate::formed::Lead;
use crate::ids::BlockId;
use crate::image::{ImageBlock, ImageKind, ImageSource};
use crate::look::DocLooks;
use crate::search::Direction;

/// A document few makes from a source it can also show as text (an HTML
/// page now; markdown and EPUB later): where its blocks came from in that
/// source, what it says of itself, and the state of its tables and pictures,
/// which its viewer sets.
///
/// The setters change what [`Document::block`](crate::Document::block) hands
/// out (a picture becomes a line). Only the viewer calls them, on its own
/// thread, and lays the document's blocks out anew right after; a search
/// reads the document's own text, which they never change.
pub trait Rendered: Send + Sync {
    /// The source's byte where the line holding block `id`'s element starts.
    /// Blocks go forward through the source: a later block never maps before
    /// an earlier one.
    fn source_byte(&self, id: BlockId) -> u64;

    /// The 1-based source line of block `id` (for an editor).
    fn source_line(&self, id: BlockId) -> u64;

    /// The block holding source byte `byte`: of the blocks whose elements
    /// start on the last line at or before `byte`'s that starts any, the
    /// first (so a block's own byte maps back to it, or to an earlier block
    /// from the same line); the first block for bytes before any. `None` for
    /// a document of no blocks.
    fn block_at_byte(&self, byte: u64) -> Option<BlockId>;

    /// Where its main content starts, which it opens at (a page's `<main>`),
    /// when it marks one. None by default.
    fn start_block(&self) -> Option<BlockId> {
        None
    }

    /// What the info box tells, in order: `Format`, `Title` when set,
    /// `Encoding` when not UTF-8.
    fn facts(&self) -> Vec<(&'static str, String)>;

    /// Whether its tables show at their widest, never wrapping their cells
    /// (panned to see the rest), or fitted to the width; whether that changed
    /// it.
    fn set_tables_widest(&self, widest: bool) -> bool;

    /// Whether it has pictures among its lines.
    fn has_pictures(&self) -> bool;

    /// Every picture shows as its one line (the terminal draws none), or as a
    /// picture; whether that changed any block.
    fn pictures_as_lines(&self, lines: bool) -> bool;

    /// Picture block `id` can't be drawn, for `reason`: from now on it is its
    /// one line saying so. Whether that changed it.
    fn picture_failed(&self, id: BlockId, reason: &str) -> bool;

    /// The nearest picture block past `id` going `dir`, if any (pictures
    /// planned ahead).
    fn picture_near(&self, id: BlockId, dir: Direction) -> Option<BlockId>;

    /// What goes before each row of picture block `id`, as before each row of
    /// a line where the picture stands (a quote's bar, a list's indent);
    /// `None` when nothing does, or for any other block. Shared, so a
    /// document made of others (a book's parts) lends one of theirs. None by
    /// default.
    fn picture_lead(&self, id: BlockId) -> Option<Arc<Lead>> {
        let _ = id;
        None
    }
}

/// A picture among a document's lines (a page's, a book's part's): what
/// [`LinePictures`] asks of it to show it as itself or as its line.
pub trait LinePicture: Send + Sync {
    /// Its source, read as what it is, or why it can't be shown.
    fn source(&self) -> Result<&Arc<dyn ImageSource>, &str>;

    /// What it is among the blocks around it when it shows as itself: a
    /// picture among the lines from its indent, or a book's cover.
    fn kind(&self) -> ImageKind;

    /// What goes before each of its rows: the lead of the line it stands in.
    fn lead(&self) -> &Arc<Lead>;

    /// Its line saying it can't be shown, for `reason`, in `looks`.
    fn line_saying(&self, reason: &str, looks: &DocLooks) -> Block;
}

/// A document's pictures among its lines, and what each shows as, which its
/// viewer sets: the picture itself, its line where pictures show as lines
/// (the terminal draws none), or its line saying why it can't be read or
/// drawn. What a [`Rendered`] with such pictures answers of them.
pub struct LinePictures<P> {
    pictures: Box<[P]>,
    /// The block each picture is, in order.
    ids: Box<[u64]>,
    /// What each shows as, made when first asked for.
    shown: Box<[Shown]>,
    /// Every picture shows as its line.
    as_lines: AtomicBool,
    /// The looks its lines are made in.
    looks: DocLooks,
}

/// What a picture shows as, made when first asked for.
#[derive(Default)]
struct Shown {
    /// The picture, or its line saying why it can't be read.
    resolved: OnceLock<Arc<Block>>,
    /// Its line saying why the viewer couldn't draw it.
    failed: OnceLock<Arc<Block>>,
}

impl<P> LinePictures<P> {
    /// What it holds for each picture besides the picture itself: what the
    /// picture shows as, and the block it is.
    pub const HELD_EACH: usize = size_of::<Shown>() + size_of::<u64>();
}

impl<P: LinePicture> LinePictures<P> {
    /// `pictures`, picture `i` being block `ids[i]` (in order), their lines
    /// made in `looks`.
    #[must_use]
    pub fn new(
        pictures: Vec<P>,
        ids: Vec<u64>,
        looks: DocLooks,
    ) -> LinePictures<P> {
        debug_assert_eq!(pictures.len(), ids.len());
        debug_assert!(ids.is_sorted());
        LinePictures {
            shown: pictures.iter().map(|_| Shown::default()).collect(),
            pictures: pictures.into_boxed_slice(),
            ids: ids.into_boxed_slice(),
            as_lines: AtomicBool::new(false),
            looks,
        }
    }

    /// The pictures, in order.
    #[must_use]
    pub fn pictures(&self) -> &[P] {
        &self.pictures
    }

    /// What picture `slot` shows as now, `line` being its line: its line
    /// saying why the viewer couldn't draw it, `line` where pictures show as
    /// lines, else the picture (or its line saying why it can't be read).
    /// `line` for a slot it hasn't.
    #[must_use]
    pub fn shown<'a>(
        &'a self,
        slot: u32,
        line: &'a Arc<Block>,
    ) -> &'a Arc<Block> {
        let (Some(picture), Some(shown)) = (
            self.pictures.get(slot as usize),
            self.shown.get(slot as usize),
        ) else {
            return line;
        };
        if let Some(failed) = shown.failed.get() {
            return failed;
        }
        if self.as_lines.load(Ordering::Acquire) && picture.source().is_ok() {
            return line;
        }
        shown.resolved.get_or_init(|| {
            Arc::new(match picture.source() {
                Ok(source) => Block::Image(ImageBlock {
                    source: Arc::clone(source),
                    kind: picture.kind(),
                }),
                Err(reason) => picture.line_saying(reason, &self.looks),
            })
        })
    }

    /// The bytes it holds on the heap besides what its pictures hold of their
    /// own.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        size_of_val(&*self.pictures)
            + size_of_val(&*self.ids)
            + size_of_val(&*self.shown)
    }

    /// Whether it has no pictures (see [`Rendered::has_pictures`]).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pictures.is_empty()
    }

    /// Every picture shows as its line, or as a picture; whether that changed
    /// any (see [`Rendered::pictures_as_lines`]).
    pub fn set_as_lines(&self, lines: bool) -> bool {
        self.as_lines.swap(lines, Ordering::AcqRel) != lines
            && !self.is_empty()
    }

    /// Picture block `id` can't be drawn, for `reason`: from now on it is its
    /// line saying so. Whether that changed it (see
    /// [`Rendered::picture_failed`]).
    pub fn failed(&self, id: BlockId, reason: &str) -> bool {
        let Some(slot) = self.slot_of(id) else {
            return false;
        };
        let line = self.pictures[slot].line_saying(reason, &self.looks);
        self.shown[slot].failed.set(Arc::new(line)).is_ok()
    }

    /// The nearest picture block past `id` going `dir` (see
    /// [`Rendered::picture_near`]).
    #[must_use]
    pub fn near(&self, id: BlockId, dir: Direction) -> Option<BlockId> {
        let ids = &self.ids;
        let at = match dir {
            Direction::Forward => {
                ids.get(ids.partition_point(|&p| p <= id.0))
            }
            Direction::Backward => ids
                .partition_point(|&p| p < id.0)
                .checked_sub(1)
                .and_then(|i| ids.get(i)),
        };
        at.map(|&p| BlockId(p))
    }

    /// What goes before each row of picture block `id`, when anything does
    /// (see [`Rendered::picture_lead`]).
    #[must_use]
    pub fn lead(&self, id: BlockId) -> Option<Arc<Lead>> {
        let lead = self.pictures[self.slot_of(id)?].lead();
        (!lead.is_empty()).then(|| Arc::clone(lead))
    }

    /// The slot of picture block `id`.
    fn slot_of(&self, id: BlockId) -> Option<usize> {
        self.ids.binary_search(&id.0).ok()
    }
}
