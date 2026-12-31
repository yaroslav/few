//! Images on screen: how the terminal draws them (asked of it when its
//! environment does not say), what each file's image is to look like, its
//! decoding on a worker, the graphics commands frames carry, and what is
//! deleted when a file is left, the shell gets the terminal, or few quits.
//!
//! Three protocols are spoken. kitty's (kitty, Ghostty, iTerm2 3.7): an
//! image is sent once, under ids of its own, and then drawn as placeholder
//! cells, which scroll like any text; inside tmux every command goes
//! through it to the terminal outside. iTerm2's (older iTerm2, WezTerm): a
//! picture drawn over the cells, which the frame gives it
//! (`Frame::pictures`); the output stage cuts and draws only the rows the
//! screen does not show yet, so a scroll draws the rows it brings in.
//! Sixel (foot, xterm, Konsole, zellij): a picture drawn over the cells
//! too, its colours quantized once on the worker, kept over the cells
//! ([`Layer::Overlay`]), so it is drawn whole at each step. Neither
//! picture is drawn inside tmux, which draws over them. Where the terminal
//! shows no images, or a picture fails, its place says so, and a tall
//! picture takes one screen: there is nothing of it to scroll through.
//!
//! A kitty terminal that reads pictures from files (asked with the first
//! picture row, never over SSH; see [`crate::picture_files`]) is sent
//! each picture's pixels raw in files the worker writes after drawing,
//! not compressed through the terminal. A picture or page keeps its
//! drawing: sent again (back from the shell, or from another file), and a
//! page drawn ahead once it shows, it is written to new files on a worker,
//! its place blank until they are, so files wait for no frame but the next.
//! Any error the terminal answers to a file sends pictures through it from
//! then on, and the picture or page it names is drawn again. Every file
//! few writes is handed to the terminal, which deletes it, or deleted by
//! few (also when the frame that handed it over never reached the
//! terminal).
//!
//! A picture whose drawings decode it whole keeps what it decoded while its
//! view shows (up to [`KEPT_BYTES`]): every zoom after the first draws from
//! those pixels, decoding nothing, and a picture sent again through files
//! is drawn again from them rather than holding a drawing; a source that
//! decodes at a size of its own does so for the first view and decodes
//! whole on the first zoom. Leaving the view, or the file read anew, lets
//! go of them. A view's scanned pages keep theirs the same way, from their
//! first zoom on, together within the same cap (see `drawings`).
//!
//! One decode runs at a time, whatever file it is for (a reading of a
//! moving picture's frames counts as one), and what it makes is kept only
//! for the file shown; pictures stay prepared for the file shown and the
//! one shown before it, and any other is decoded again when shown.
//!
//! A zoom draws the picture again at the size asked while the picture on
//! screen stays there, the screen laid out at its size: once drawn, the new
//! size takes its place in one frame. A zoom back to the size shown, and a
//! drawing that fails, keep it; a change of what it is shown as (the
//! window, the cell size, the protocol) drops it. A still kitty picture of
//! one image, one tile at the size asked too (see [`one_kitty_image`]), is
//! placed anew at that size at once instead (its placements deleted, its
//! pixels kept, a placement that large made: the terminal fits the pixels
//! into it), the screen laid out at the size asked, when the terminal's
//! fit lands the picture within a cell of where the new drawing will be
//! (see [`lands_within_a_cell`]); a drawing that fails then leaves it so,
//! said once, until it can't stay so (the file left, the window changed),
//! when it goes back to the last zoom it was drawn at.
//!
//! A moving picture (an animated GIF, WebP or PNG) shows its first frame
//! first, like any picture; its frames are read afterwards, on a worker,
//! one picture at a time, and only the current file's are held. kitty gets
//! them all with their delays, once, each frame a command of its own made
//! as it is read, at most [`FRAMES_CAP`] of them (past it the picture
//! shows still), and plays them itself; with iTerm2's protocol the terminal
//! gets the file itself to play, sized for it, drawn only while all of the
//! picture shows (the first frame stands in otherwise). Sixel, a picture of
//! several kitty tiles, terminals known not to play kitty's frames and
//! `--no-animation` keep to the first frame.

use std::borrow::Cow;
use std::fmt;
use std::ops::{ControlFlow, Range};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use few_doc::{
    BlockId, Cancel, Decoded, Decoding, Document, FALLBACK_CELL_PX,
    FrameSink, ImageBlock, ImageFit, ImageKind, ImageSource, ImageZoom,
    LayoutOpts, PageRect, RgbaImage, image_fit, zoomed_fit,
};
use few_fmt_image::draw_from;
use few_graphics::{
    FileSize, Iterm2Image, KITTY_FILE_QUERY_ID, KittyCells, KittyImage,
    Protocol, RawPixels, SendError, SixelImage, Transfer, iterm2_file,
    iterm2_file_len, kitty_delete, kitty_file_query, kitty_query,
    kitty_query_ok, kitty_reply, kitty_store_query, tmux_wrap,
};
use few_term::{
    CELL_SIZE_QUERY, DEVICE_ATTRIBUTES_QUERY, Frame, Graphic, Layer, Picture,
    Reply, Slicer, XTVERSION_QUERY,
};
use ratatui_core::layout::Rect;

use super::compose::Placement;
use super::drawings::BlockDrawings;
use super::marks::Spot;
use super::pages::mark;
use super::zoom::ZoomStep;
use super::{App, AppEvent, FileView};
use crate::origin::BookKind;
use crate::picture_files::{PictureFile, PictureFiles, Sending};
use crate::ui::{Cannot, ImageLook, ImageRows, draw_image, draw_unshown};

/// The largest kitty image id: placeholder cells carry ids as 24-bit
/// colours.
const MAX_ID: u32 = 0xFF_FFFF;

/// How long an asked terminal's answers are waited for: before its images
/// are taken to be none, and before the editor gets the terminal. A local
/// terminal answers within a millisecond or two, and the place stays blank
/// meanwhile.
pub(super) const ANSWER_WAIT: Duration = Duration::from_millis(100);

/// What a terminal drawing kitty's pictures is taken to hold of them
/// together until it is asked: 128 MiB, as Rex holds (kitty and Ghostty
/// hold more).
pub(super) const SMALL_STORE: u64 = 128 << 20;

/// Why a picture or a page isn't drawn when kitty's terminal can't hold it
/// beside what shows with it.
pub(super) const NO_ROOM: &str = "the terminal has no room for it";

/// The size of the blank picture the terminal is asked to hold, once, the
/// first time a zoom needs more than [`SMALL_STORE`]: 320,000,000 bytes of
/// RGBA, what Ghostty holds (kitty holds a little more).
const STORE_QUERY: (u32, u32) = (10_000, 8_000);

/// How long the terminal's answer about the blank picture is waited for:
/// the question is a few hundred kilobytes, which a terminal on the same
/// machine answers within tens of milliseconds; a slow link takes longer,
/// and a later answer still counts.
const STORE_WAIT: Duration = Duration::from_secs(2);

/// The most a picture's decoded pixels may take to be kept while its file
/// shows (about 64 megapixels), and the pages of a view decoded whole (its
/// scans) together: a larger one is decoded for each drawing.
const KEPT_BYTES: u64 = 256 << 20;

/// Where the generations of every picture come from, whatever file or view
/// of a file it is in: a result is matched with its picture by generation,
/// so no two pictures may ever share one.
static GENERATIONS: AtomicU64 = AtomicU64::new(0);

/// A generation no picture had before (never 0, which no picture asked
/// for has).
pub(super) fn new_generation() -> u64 {
    GENERATIONS.fetch_add(1, Ordering::Relaxed) + 1
}

/// How images are drawn, as few starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Graphics {
    /// Through this protocol, or not at all (`None`): an image's place
    /// says so.
    Known(Option<Protocol>),
    /// As the terminal answers when asked, the first time an image is
    /// shown.
    Ask,
}

/// How the terminal draws images, or where finding out stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Detect {
    /// Through this protocol, or not at all.
    Known(Option<Protocol>),
    /// The terminal is to be asked, when an image is first drawn.
    Ask,
    /// Asked: images wait, blank, for its answer until `until`.
    Asking { until: Instant },
}

/// Where asking the terminal for its cell size stands. Sixel pictures are
/// drawn only at a size the terminal told: it paints their pixels as they
/// are, so at a guessed one a picture overruns its place, and one that
/// reaches the bottom row makes the terminal scroll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellQuestion {
    /// Not asked.
    NotAsked,
    /// Asked: a sixel picture waits, blank, for the answer until `until`.
    Asking { until: Instant },
    /// Answered, or no answer is coming: the wait is over, or the device
    /// attributes, asked after it and answered in order, came first. An
    /// answer that comes after all still counts.
    Over,
}

/// Where asking the terminal whether it reads pictures from files stands:
/// asked once, with the first picture row, by having it read a picture of
/// one pixel from a file it is to delete.
#[derive(Debug)]
enum FileQuestion {
    /// Not asked.
    NotAsked,
    /// Asked: its answer is waited for until `until`. The file it is to
    /// read goes once the question is over, if the terminal left it.
    Asking { until: Instant, test: PictureFile },
    /// Answered, or no answer is coming.
    Over,
}

/// What a terminal drawing kitty's pictures holds of them, or where asking
/// it stands. It keeps every image few sends, up to a total of bytes: an
/// image past it is refused, and a new one that doesn't fit beside the
/// others makes it drop the oldest, even while they show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Store {
    /// Not asked: taken to hold the small store.
    Unasked,
    /// Asked, by having it hold a blank picture under id `test` (never
    /// shown), until `until`: the zoom key waiting for the answer, its step
    /// and count, goes on once it comes, while file `file` shows.
    Asking {
        until: Instant,
        test: u32,
        file: usize,
        waiting: Option<(ZoomStep, Option<u64>)>,
    },
    /// It holds `bytes`. `late`: the blank picture's id while its answer
    /// may still come, after the wait for it was over.
    Known { bytes: u64, late: Option<u32> },
}

/// What a terminal drawing kitty's pictures holds of them together, and
/// what it may hold once it answers the question about them (as much, once
/// it has).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Room {
    /// The bytes it holds.
    pub(super) holds: u64,
    /// The bytes it may hold, asked.
    pub(super) may_hold: u64,
}

/// The answer a terminal gives last to a question few asked it: the
/// terminal answers in order, so once it comes, nothing more is owed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastAnswer {
    /// The device attributes, asked last of the question about images.
    DeviceAttributes,
    /// The cell size, asked alone.
    CellSize,
}

impl LastAnswer {
    /// Whether `reply` is this answer.
    fn is(self, reply: &Reply) -> bool {
        matches!(
            (self, reply),
            (LastAnswer::DeviceAttributes, Reply::DeviceAttributes(_))
                | (LastAnswer::CellSize, Reply::CellSize { .. })
        )
    }
}

/// How images are drawn now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Drawing {
    /// As kitty's placeholder cells.
    Kitty,
    /// As iTerm2's pictures over the cells.
    Iterm2,
    /// As sixel pictures over the cells.
    Sixel,
    /// Not yet: the terminal is to be asked, or is being asked.
    Waiting,
    /// Not at all, and why.
    Not(Cannot),
}

impl Drawing {
    /// The protocol, when images are drawn.
    pub(super) fn protocol(self) -> Option<Protocol> {
        match self {
            Drawing::Kitty => Some(Protocol::Kitty),
            Drawing::Iterm2 => Some(Protocol::Iterm2),
            Drawing::Sixel => Some(Protocol::Sixel),
            Drawing::Waiting | Drawing::Not(_) => None,
        }
    }
}

/// What few knows of the terminal's images, for every file.
pub(super) struct Images {
    /// How the terminal shows images, or where finding out stands.
    detect: Detect,
    /// The terminal was asked: its answers count whenever they come.
    asked: bool,
    /// Something came back since it was asked: inside tmux, tmux lets
    /// things through.
    answered: bool,
    /// The terminal's name, as it answered (XTVERSION): it counts only
    /// for the terminals known to say yes to kitty's query without drawing
    /// its placeholders (see [`says_yes_without_placeholders`]).
    name: Option<String>,
    /// The most bytes kitty is sent of one picture's frames.
    frames_cap: u64,
    /// It said yes to kitty's graphics query.
    kitty_ok: bool,
    /// Inside tmux: every graphics command goes through it to the terminal
    /// outside.
    tmux: bool,
    /// The terminal's attributes listed sixel graphics.
    sixel: bool,
    /// The question for the terminal, until the runtime takes it.
    question: Option<Vec<u8>>,
    /// A cell's size in pixels, assumed when the terminal does not tell.
    cell_px: (u16, u16),
    /// A cell's size as the terminal told it (its window size in pixels).
    told_cell_px: Option<(u16, u16)>,
    /// A cell's size as the terminal answered when asked.
    answered_cell_px: Option<(u16, u16)>,
    /// Asking the terminal for its cell size.
    cell_question: CellQuestion,
    /// The answers to the last question asked are still to come: the last
    /// of them, and until when they are waited for.
    owed: Option<(LastAnswer, Instant)>,
    /// The display's pixels per point, or where it comes from.
    display: DisplayScale,
    /// How many times its size in pixels an image is shown.
    scale: u8,
    /// Where the next kitty ids are looked for.
    next_id: u32,
    /// The decode the last frame asked for, until the runtime takes it.
    pub(super) job: Option<DecodeJob>,
    /// The decode, or reading of a moving picture's frames, on its way:
    /// one at a time, whatever file it is for, so paging through large
    /// pictures holds one decode's memory.
    pub(super) running: Option<Running>,
    /// Deletions of images no longer shown, for the next frame, with the
    /// ids each deletes.
    pub(super) deletes: Vec<(Range<u32>, Arc<[u8]>)>,
    /// The ids of the images whose cells the last frame drew.
    pub(super) on_screen: Vec<Range<u32>>,
    /// The pictures this frame shows over the cells, until the frame knows
    /// what is drawn over them.
    pub(super) showing: Vec<Showing>,
    /// The id the next picture drawn over the cells takes.
    next_picture: u64,
    /// The most bytes a view's block drawings held beyond those on screen
    /// may take (see [`HELD_BYTES`](super::drawings::HELD_BYTES)).
    pub(super) page_bytes: u64,
    /// Where kitty's pictures are written for the terminal to read, and
    /// whether they go that way; `None` where they never do (over SSH).
    pub(super) files: Option<PictureFiles>,
    /// Asking the terminal whether it reads pictures from files.
    file_question: FileQuestion,
    /// The most a picture's decoded pixels may take to be kept.
    kept_cap: u64,
    /// The files the last frame handed to the terminal: deleted should the
    /// frame never reach it.
    handed: Vec<PathBuf>,
    /// Kitty images the frame places anew (see [`place_kitty`]): sent
    /// after its transmissions, so an image sent with it is placed too.
    pub(super) places: Vec<Arc<[u8]>>,
    /// What the terminal holds of kitty's pictures, or where asking it
    /// stands.
    store: Store,
    /// What the terminal is taken to hold of kitty's pictures until it is
    /// asked.
    small_store: u64,
    /// The size of the blank picture it is asked with, in pixels.
    store_query: (u32, u32),
    /// The kitty ids of the image the terminal refused last (see
    /// [`App::refused`]): what it answers about its other tiles changes
    /// nothing more, and no other image takes them meanwhile.
    refused: Range<u32>,
}

/// A decode on its way.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Running {
    /// For which file, and which of its image's generations.
    file: usize,
    generation: u64,
    /// It reads the picture's frames, not the picture.
    frames: bool,
    /// The kitty ids the picture takes.
    ids: Range<u32>,
}

impl Default for Images {
    fn default() -> Self {
        Images {
            detect: Detect::Known(None),
            asked: false,
            answered: false,
            name: None,
            frames_cap: FRAMES_CAP,
            kitty_ok: false,
            tmux: false,
            sixel: false,
            question: None,
            cell_px: FALLBACK_CELL_PX,
            told_cell_px: None,
            answered_cell_px: None,
            cell_question: CellQuestion::NotAsked,
            owed: None,
            display: DisplayScale::Known(None),
            scale: 1,
            next_id: 1,
            job: None,
            running: None,
            deletes: Vec::new(),
            on_screen: Vec::new(),
            showing: Vec::new(),
            next_picture: 1,
            page_bytes: super::drawings::HELD_BYTES,
            files: None,
            file_question: FileQuestion::NotAsked,
            kept_cap: KEPT_BYTES,
            handed: Vec::new(),
            places: Vec::new(),
            store: Store::Unasked,
            small_store: SMALL_STORE,
            store_query: STORE_QUERY,
            refused: 0..0,
        }
    }
}

impl Images {
    /// The most a picture's decoded pixels may take to be kept, and a
    /// view's pages' together.
    pub(super) fn kept_cap(&self) -> u64 {
        self.kept_cap
    }

    #[cfg(test)]
    pub(super) fn set_kept_cap(&mut self, bytes: u64) {
        self.kept_cap = bytes;
    }

    /// How images are drawn now.
    pub(super) fn drawing(&self) -> Drawing {
        match self.detect {
            Detect::Known(Some(Protocol::Kitty)) => Drawing::Kitty,
            // tmux draws its panes over pictures it does not know of.
            Detect::Known(Some(Protocol::Iterm2 | Protocol::Sixel))
                if self.tmux =>
            {
                Drawing::Not(Cannot::InsideTmux)
            }
            Detect::Known(Some(Protocol::Iterm2)) => Drawing::Iterm2,
            Detect::Known(Some(Protocol::Sixel)) if self.cell_size_told() => {
                Drawing::Sixel
            }
            Detect::Known(Some(Protocol::Sixel)) => {
                match self.cell_question {
                    CellQuestion::Over => Drawing::Not(Cannot::CellSize),
                    CellQuestion::NotAsked | CellQuestion::Asking { .. } => {
                        Drawing::Waiting
                    }
                }
            }
            // Asked through tmux, nothing came back: tmux let nothing
            // through, or the terminal outside could not have drawn there.
            Detect::Known(_) if self.asked && self.tmux && !self.answered => {
                Drawing::Not(Cannot::ThroughTmux)
            }
            Detect::Known(_) => Drawing::Not(Cannot::Here),
            Detect::Ask | Detect::Asking { .. } => Drawing::Waiting,
        }
    }

    /// The size of a cell in pixels.
    pub(super) fn cell_px(&self) -> (u16, u16) {
        self.cell_px
    }

    /// How many times its size in pixels a picture is shown at 100%, as a
    /// browser shows it on this display.
    pub(super) fn scale(&self) -> u8 {
        self.scale
    }

    /// The protocol pictures are drawn through now, if any.
    pub(super) fn protocol(&self) -> Option<Protocol> {
        self.drawing().protocol()
    }

    /// The protocol whose limits a picture's size keeps to: the one
    /// pictures are drawn through, or, while that is still being found out,
    /// sixel's, the strictest (it renders the size shown, never less), so
    /// an answer never brings a drawing that fails; none where nothing
    /// draws them.
    pub(super) fn limiting_protocol(&self) -> Option<Protocol> {
        let waiting = self.drawing() == Drawing::Waiting;
        self.protocol()
            .or_else(|| waiting.then_some(Protocol::Sixel))
    }

    /// Whether the terminal told the size of a cell in pixels (with its
    /// window size, or when asked).
    fn cell_size_told(&self) -> bool {
        self.told_cell_px.or(self.answered_cell_px).is_some()
    }

    /// The most bytes of kitty's pictures the terminal holds together:
    /// what it answered, else the small store.
    pub(super) fn store_budget(&self) -> u64 {
        match self.store {
            Store::Known { bytes, .. } => bytes,
            Store::Unasked | Store::Asking { .. } => self.small_store,
        }
    }

    /// The most bytes of kitty's pictures the terminal holds together,
    /// while it draws them: what zooms keep to; `None` under any other
    /// protocol.
    pub(super) fn kitty_store(&self) -> Option<u64> {
        (self.drawing() == Drawing::Kitty).then(|| self.store_budget())
    }

    /// The most bytes of kitty's pictures the terminal may hold together
    /// once it answers the question about them: as many as the blank
    /// picture it is asked with, while it is not asked or its answer is
    /// awaited; what it holds, once known.
    fn store_may_hold(&self) -> u64 {
        match self.store {
            Store::Known { bytes, .. } => bytes,
            Store::Unasked | Store::Asking { .. } => {
                self.store_query_bytes().max(self.small_store)
            }
        }
    }

    /// What the terminal holds of kitty's pictures, and what it may hold
    /// once asked, while it draws them; `None` under any other protocol.
    pub(super) fn kitty_room(&self) -> Option<Room> {
        (self.drawing() == Drawing::Kitty).then(|| Room {
            holds: self.store_budget(),
            may_hold: self.store_may_hold(),
        })
    }

    /// The most the drawings of a view's blocks may hold while blocks ahead
    /// are planned (see [`Images::page_bytes`]): for kitty's, no more than
    /// the terminal holds.
    pub(super) fn plan_budget(&self) -> u64 {
        let held = self.page_bytes;
        self.kitty_store().map_or(held, |store| held.min(store))
    }

    /// The bytes of the blank picture the terminal is asked to hold.
    fn store_query_bytes(&self) -> u64 {
        let (w, h) = self.store_query;
        u64::from(w) * u64::from(h) * 4
    }

    /// The blank picture's id, while its answer may still come.
    fn store_test(&self) -> Option<u32> {
        match self.store {
            Store::Asking { test, .. }
            | Store::Known {
                late: Some(test), ..
            } => Some(test),
            Store::Unasked | Store::Known { late: None, .. } => None,
        }
    }

    /// Until when the terminal's answer about the blank picture is waited
    /// for, while it is.
    fn store_until(&self) -> Option<Instant> {
        match self.store {
            Store::Asking { until, .. } => Some(until),
            Store::Unasked | Store::Known { .. } => None,
        }
    }

    /// The blank picture `test` leaves the terminal with the next frame.
    fn delete_store_test(&mut self, test: u32) {
        let delete = self.passed_on([&kitty_delete(test)[..]]);
        self.deletes.push((test..test + 1, delete.into()));
    }

    /// `seqs` join what is asked of the terminal after the next frame.
    fn ask(&mut self, seqs: Vec<u8>) {
        match &mut self.question {
            Some(question) => question.extend_from_slice(&seqs),
            None => self.question = Some(seqs),
        }
    }

    /// The question whether the terminal reads pictures from files, when
    /// it is to be asked now (pictures may go through files, and it is not
    /// asked yet): `kitty_file_query` about a new test file, asked until
    /// `until`. Where the test file can't be written, pictures go through
    /// the terminal, and nothing is asked.
    fn file_question_for(&mut self, until: Instant) -> Option<Vec<u8>> {
        let files = self.files.as_ref()?;
        if !matches!(self.file_question, FileQuestion::NotAsked) {
            return None;
        }
        // One clear pixel, RGBA.
        match files.write_bytes(&[0; 4]) {
            Ok(test) => {
                let question = kitty_file_query(test.path_bytes());
                self.file_question = FileQuestion::Asking { until, test };
                Some(question)
            }
            Err(_) => {
                files.direct();
                self.file_question = FileQuestion::Over;
                None
            }
        }
    }

    /// `seqs` one after another as they go to the terminal: each through
    /// tmux on its own, inside it.
    fn passed_on<'a>(
        &self,
        seqs: impl IntoIterator<Item = &'a [u8]>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        for seq in seqs {
            if self.tmux {
                out.extend_from_slice(&tmux_wrap(seq));
            } else {
                out.extend_from_slice(seq);
            }
        }
        out
    }

    /// The file question is over: `files` the answer decides, and the
    /// test file goes if the terminal left it.
    fn file_question_over(&mut self, files: bool) {
        if let Some(sending) = &self.files {
            if files {
                sending.files_confirmed();
            } else {
                sending.direct();
            }
        }
        self.file_question = FileQuestion::Over;
    }

    /// Whether the terminal is to be asked its cell size alone, for sixel
    /// pictures: told to draw them, not told the size, and not asked yet.
    fn cell_size_wanted(&self) -> bool {
        self.detect == Detect::Known(Some(Protocol::Sixel))
            && !self.tmux
            && !self.cell_size_told()
            && self.cell_question == CellQuestion::NotAsked
    }

    /// `count` ids in a row from the next free one on, between 1 and
    /// 2^24 - 1 and none of them in `in_use`; past the last id it starts
    /// again from 1. `None` when there is no such run.
    pub(super) fn take_ids(
        &mut self,
        count: u32,
        in_use: &[Range<u32>],
    ) -> Option<u32> {
        if count == 0 || count > MAX_ID {
            return None;
        }
        let last_start = MAX_ID - count + 1;
        let mut first = self.next_id;
        let mut wrapped = false;
        loop {
            if first == 0 || first > last_start {
                if wrapped {
                    return None;
                }
                (first, wrapped) = (1, true);
            }
            let run = first..first + count;
            match in_use
                .iter()
                .find(|r| r.start < run.end && run.start < r.end)
            {
                Some(taken) => first = taken.end,
                None => {
                    self.next_id = run.end;
                    return Some(first);
                }
            }
        }
    }

    /// Starts drawing the picture `source` of `file`, its image's
    /// `generation`, shown `(protocol, fit)`, under kitty's `ids` (none for
    /// the other protocols): the runtime takes the job, and no other starts
    /// until it is over.
    pub(super) fn start_picture(
        &mut self,
        file: usize,
        generation: u64,
        source: Arc<dyn ImageSource>,
        (protocol, fit): (Protocol, ImageFit),
        ids: Range<u32>,
    ) {
        self.running = Some(Running {
            file,
            generation,
            frames: false,
            ids: ids.clone(),
        });
        let picture = self.next_picture;
        self.next_picture += 1;
        self.job = Some(DecodeJob {
            file,
            generation,
            source,
            protocol,
            fit,
            cell_px: self.cell_px,
            first_id: ids.start,
            picture,
            tmux: self.tmux,
            work: Work::Picture,
            marks: None,
            files: self.files.clone(),
            pixels: PixelsFrom::Render,
            of_block: false,
            send_now: true,
        });
    }

    /// Starts writing `image`, `file`'s picture of `source` shown as `fit`,
    /// to new files on a worker, to send it again: the terminal deleted the
    /// files it read. Nothing is decoded: it is written from the drawing it
    /// keeps, or drawn again from `pixels`. No other job starts until it is
    /// over.
    pub(super) fn start_writing(
        &mut self,
        file: usize,
        image: ReadyImage,
        (source, fit): (Arc<dyn ImageSource>, ImageFit),
        pixels: PixelsFrom,
    ) {
        let Some(k) = image.kitty() else {
            return;
        };
        let generation = new_generation();
        let first_id = k.ids.start;
        self.running = Some(Running {
            file,
            generation,
            frames: false,
            ids: k.ids.clone(),
        });
        self.job = Some(DecodeJob {
            file,
            generation,
            source,
            protocol: Protocol::Kitty,
            fit,
            cell_px: self.cell_px,
            first_id,
            picture: 0,
            tmux: self.tmux,
            work: Work::Write { image },
            marks: None,
            files: self.files.clone(),
            pixels,
            of_block: false,
            send_now: true,
        });
    }
}

/// The display's pixels per point (see [`App::set_display_scale`]), or
/// where it comes from: asking the system takes tens of milliseconds, which
/// a text never waits for.
pub enum DisplayScale {
    /// Told (`None`: there is nothing to ask, as over SSH).
    Known(Option<u8>),
    /// Being asked on another thread: taken before anything is laid out
    /// (the start commands, the first frame).
    Asking(JoinHandle<Option<u8>>),
    /// Asked the first time an image document is about to be laid out.
    OnFirstImage(Box<dyn FnOnce() -> Option<u8> + Send>),
}

impl DisplayScale {
    /// The scale, when told.
    fn known(&self) -> Option<u8> {
        match self {
            DisplayScale::Known(scale) => *scale,
            DisplayScale::Asking(_) | DisplayScale::OnFirstImage(_) => None,
        }
    }
}

/// One file's image as far as the terminal goes.
#[derive(Default)]
pub(super) struct FileImage {
    /// What the image is decoded for; another one starts a new generation.
    wanted: Option<Wanted>,
    generation: u64,
    /// What came of decoding the wanted generation.
    outcome: Outcome,
    /// The failure said last, so the same one is said once.
    said: Option<String>,
    /// The picture's size in pixels when the document is an image (its
    /// first block is one), once looked at; `Some(None)` when it is not.
    picture_px: Option<Option<(u32, u32)>>,
    /// Moves on with each generation: a reading of an older one's frames
    /// stops.
    cancel: Arc<AtomicU64>,
    /// How large its picture is asked to show.
    zoom: ImageZoom,
    /// How large it is laid out and drawn on screen: the zoom asked, but
    /// while a picture is kept and not placed anew, that picture's.
    shown: ImageZoom,
    /// The picture on screen while the one asked is drawn at another
    /// size: the screen is laid out at its zoom until then, or, placed
    /// anew, at the zoom asked.
    kept: Option<Box<Kept>>,
    /// What places the picture taken back from a placement made anew at
    /// its own size again, for the next frame.
    place_back: Option<Arc<[u8]>>,
    /// Where a mark (or the place before a jump) gone to while a zoom is
    /// drawn lands once the zoom shows, instead of the middle being kept: a
    /// picture's view, at its zoom; a place on a page of a PDF's pages. A
    /// move, another zoom asked, a drawing that fails, the picture or pages
    /// set aside or read anew drop it.
    pub(super) landing: Option<Spot>,
    /// Deletions of kitty images the terminal holds of a document no
    /// longer shown (the pages of one read anew), for the next frame.
    pub(super) stale: Vec<(Range<u32>, Arc<[u8]>)>,
    /// The picture decoded whole, kept while its file shows, and the block
    /// it is the picture of (never drawn for another one, say after a
    /// reload): every drawing after the first is drawn from it.
    decoded: Option<(ImageBlock, Arc<Decoded>)>,
}

/// A picture kept on screen while the picture is drawn at the zoom asked:
/// at its own zoom, or, a kitty image of one tile, placed anew at the zoom
/// asked.
struct Kept {
    wanted: Wanted,
    image: ReadyImage,
    sent: bool,
    moving: Moving,
    /// The zoom it was drawn at.
    zoom: ImageZoom,
    /// It is placed anew at the zoom asked, the screen laid out at that.
    anew: bool,
    /// The drawing at the zoom asked failed: it shows placed anew while it
    /// can, then goes back to its own zoom (see [`App::show_zoom_asked`]).
    failed: bool,
    /// The placement made anew it shows through, while it shows at another
    /// size than its own.
    placed: Option<Placed>,
}

/// A kitty image of one tile placed anew over more or fewer cells than it
/// was drawn for: the terminal fits the pixels it holds into them, keeping
/// their shape.
pub(super) struct Placed {
    /// The cells it is placed over: columns and rows.
    over: (u16, u32),
    /// Its placeholder cells over them.
    cells: KittyCells,
}

/// What kitty's image `k` shows as, filling `over` cells (columns, rows):
/// its own cells at its own size; at another, those of a placement made
/// anew that large, `placed`, whose command joins `places` when the
/// terminal does not place it so yet. One not `sent` goes with this frame,
/// placed at its own size, the command after it. Back at its own size, a
/// placement made anew is undone the same way. An image of more than one
/// tile shows its own cells: a placement made anew would show one tile
/// over the cells meant for all of them.
pub(super) fn place_kitty<'a>(
    k: &'a ForKitty,
    placed: &'a mut Option<Placed>,
    over: (u16, u32),
    sent: bool,
    places: &mut Vec<Arc<[u8]>>,
) -> ImageLook<'a> {
    let own = k.kitty.cells();
    if over == own {
        if placed.take().is_some() && sent {
            places.extend(k.kitty.replaced(own.0, own.1));
        }
        return ImageLook::Kitty(&k.kitty);
    }
    let fresh = placed.as_ref().is_none_or(|p| p.over != over);
    if fresh || !sent {
        let Some(command) = k.kitty.replaced(over.0, over.1) else {
            return ImageLook::Kitty(&k.kitty);
        };
        places.push(command);
    }
    if fresh {
        let rows = u16::try_from(over.1).unwrap_or(u16::MAX);
        let cells = KittyCells::new(k.ids.start, over.0, rows);
        *placed = Some(Placed { over, cells });
    }
    match placed {
        Some(p) => ImageLook::Placed(&p.cells),
        None => ImageLook::Kitty(&k.kitty),
    }
}

/// Whether a kitty image `cols` by `rows` cells of `cell_px` large is one
/// image, which a placement made anew shows whole: one tile (see
/// [`KittyImage::tile_cells`]).
pub(super) fn one_kitty_image(
    cols: u16,
    rows: u32,
    cell_px: (u16, u16),
) -> bool {
    KittyImage::ids_for(cols, rows, cell_px) == 1
}

/// Whether a kitty image drawn over `from` cells (columns, rows), showing
/// a picture `shown` pixels large from its top left corner, placed anew
/// over the cells of `to` shows the picture within a cell, each edge, of
/// where `to` draws it. The terminal fits the whole image, its cells' box
/// with the padding past the picture, into the new cells keeping its
/// shape, centred the way it has room (as Ghostty's `renderPlacement`
/// does): where the padding is a large share of a side (a picture a few
/// cells thin) the picture comes out smaller and shifted by several cells.
pub(super) fn lands_within_a_cell(
    from: (u16, u32),
    shown: (u32, u32),
    to: &ImageFit,
    cell_px: (u16, u16),
) -> bool {
    let (cw, ch) = (f64::from(cell_px.0.max(1)), f64::from(cell_px.1.max(1)));
    let (box_w, box_h) =
        (f64::from(from.0.max(1)) * cw, f64::from(from.1.max(1)) * ch);
    let (grid_w, grid_h) = (f64::from(to.cols) * cw, f64::from(to.rows) * ch);
    let scale = (grid_w / box_w).min(grid_h / box_h);
    // Centred on the side it has room on, from the edge on the other.
    let (x0, y0) = (
        (grid_w - box_w * scale) / 2.0,
        (grid_h - box_h * scale) / 2.0,
    );
    let (x1, y1) = (
        x0 + f64::from(shown.0) * scale,
        y0 + f64::from(shown.1) * scale,
    );
    let (w, h) = (f64::from(to.shown.0), f64::from(to.shown.1));
    x0.abs() <= cw
        && y0.abs() <= ch
        && (x1 - w).abs() <= cw
        && (y1 - h).abs() <= ch
}

impl FileImage {
    /// The file was read again: whether it is an image is looked at anew,
    /// and the pixels kept of the picture it held go.
    pub(super) fn document_changed(&mut self) {
        self.picture_px = None;
        self.decoded = None;
        self.landing = None;
    }

    /// The pixels kept of `image`, when they are.
    fn kept_of(&self, image: &ImageBlock) -> Option<Arc<Decoded>> {
        let (block, decoded) = self.decoded.as_ref()?;
        (block == image).then(|| Arc::clone(decoded))
    }

    /// Whether the document was looked at and is a picture. One never
    /// looked at was never shown, so it was never panned either.
    pub(super) fn seen_as_picture(&self) -> bool {
        matches!(self.picture_px, Some(Some(_)))
    }

    /// How large the picture is asked to show.
    pub(super) fn zoom(&self) -> ImageZoom {
        self.zoom
    }

    /// How large the picture is laid out and drawn on screen: the zoom of
    /// the picture kept on screen while the one asked is drawn, else (and
    /// while that picture is placed anew) the zoom asked.
    pub(super) fn layout_zoom(&self) -> ImageZoom {
        self.shown
    }

    /// Whether the picture on screen can be placed anew over `to`'s cells:
    /// it is one kitty image, shows still (a moving one plays its frames at
    /// its own size), and lands within a cell of where `to` draws it (see
    /// [`Wanted::lands`]).
    fn can_re_place(&self, to: &ImageFit) -> bool {
        let wanted = match &self.kept {
            Some(kept) => Some(&kept.wanted),
            None => self.wanted.as_ref(),
        };
        let lands = wanted.is_some_and(|w| w.lands(to));
        lands
            && self.shown().is_some_and(|(image, moving)| {
                let one = image.kitty().is_some_and(|k| k.ids.len() == 1);
                one && matches!(
                    moving,
                    Moving::Still | Moving::TooLarge { .. }
                )
            })
    }

    /// Whether the picture kept on screen shows placed anew, at the zoom
    /// asked.
    fn kept_re_placed(&self) -> bool {
        self.kept.as_ref().is_some_and(|kept| kept.anew)
    }

    /// Whether the picture kept on screen shows placed anew at a zoom whose
    /// drawing failed.
    pub(super) fn kept_failed(&self) -> bool {
        self.kept.as_ref().is_some_and(|kept| kept.failed)
    }

    /// Asks the picture to show as large as `zoom` says, whatever is on
    /// screen: a picture kept there stays until the next frame finds it is
    /// not what that frame shows.
    pub(super) fn set_zoom(&mut self, zoom: ImageZoom) {
        if let Some(kept) = self.kept.as_mut().filter(|_| zoom != self.zoom) {
            // Another size is asked: the one that failed no longer is.
            kept.failed = false;
        }
        self.zoom = zoom;
        if self.kept.is_none() {
            self.shown = zoom;
        }
    }

    /// Asks the picture to show as large as `zoom` says, `fit_of` saying
    /// how each zoom lays it out now. A picture on screen stays there,
    /// kept, while the new size is drawn: placed anew at that size at once
    /// when it can be (`re_place`, see [`App::re_places`]), the screen laid
    /// out at it; otherwise at its own, the screen keeping its layout, or,
    /// placed anew already and no longer drawn as its own zoom lays it out
    /// (the window changed since), where it is placed. Asked back to the
    /// size it was drawn at, and drawn as that lays it out now, it is the
    /// picture wanted again, placed back at its own size, and nothing is
    /// drawn. Whatever is on its way for a size asked before comes to
    /// nothing, also when it ends before the next frame. Gives the zoom
    /// laid out before and the one laid out now, when they differ.
    pub(super) fn ask_zoom(
        &mut self,
        zoom: ImageZoom,
        fit_of: &dyn Fn(ImageZoom) -> ImageFit,
        re_place: bool,
    ) -> Option<(ImageZoom, ImageZoom)> {
        let laid_out = self.shown;
        let moved = |st: &FileImage| {
            (st.shown != laid_out).then_some((laid_out, st.shown))
        };
        match &self.kept {
            Some(kept)
                if kept.zoom == zoom && kept.wanted.fits(&fit_of(zoom)) =>
            {
                self.take_back();
                return moved(self);
            }
            Some(_) => {
                if zoom != self.zoom {
                    self.next_generation();
                }
            }
            None => {
                match (std::mem::take(&mut self.outcome), self.wanted.take())
                {
                    (
                        Outcome::Ready {
                            image,
                            sent,
                            moving,
                        },
                        Some(wanted),
                    ) => {
                        self.kept = Some(Box::new(Kept {
                            wanted,
                            image,
                            sent,
                            moving: moving.kept(),
                            zoom: self.shown,
                            anew: false,
                            failed: false,
                            placed: None,
                        }));
                        // What is on its way for it, its frames, stops.
                        self.next_generation();
                    }
                    (outcome, wanted) => {
                        (self.outcome, self.wanted) = (outcome, wanted);
                        (self.zoom, self.shown) = (zoom, zoom);
                        return moved(self);
                    }
                }
            }
        }
        let another = zoom != self.zoom;
        self.zoom = zoom;
        self.shown = match &mut self.kept {
            Some(kept) => {
                // Another size is drawn: the one that failed is no longer
                // asked.
                kept.failed &= !another;
                if re_place {
                    kept.anew = true;
                    zoom
                } else if !kept.anew || kept.wanted.fits(&fit_of(kept.zoom)) {
                    kept.anew = false;
                    kept.zoom
                } else {
                    self.shown
                }
            }
            None => zoom,
        };
        moved(self)
    }

    /// Asks a document's pages to show as large as `zoom` says. While the
    /// terminal draws them (`drawn`), the pages on screen stay at the zoom
    /// shown, and the screen keeps its layout, until the pages the zoom
    /// asked shows are drawn; asked back to the zoom shown, nothing more is
    /// asked. Says whether the zoom asked is laid out at once: where the
    /// terminal draws none.
    pub(super) fn ask_page_zoom(
        &mut self,
        zoom: ImageZoom,
        drawn: bool,
    ) -> bool {
        self.zoom = zoom;
        if !drawn {
            self.shown = zoom;
        }
        !drawn
    }

    /// Whether a zoom is asked that isn't shown yet.
    pub(super) fn asks_zoom(&self) -> bool {
        self.zoom != self.shown
    }

    /// A new generation: what is on its way for the one before (a picture,
    /// a reading of its frames) comes to nothing.
    fn next_generation(&mut self) {
        self.generation = new_generation();
        self.cancel.fetch_add(1, Ordering::SeqCst);
    }

    /// The picture kept on screen is the one wanted again, at its zoom,
    /// laid out at it, under a new generation: what is on its way for the
    /// size asked comes to nothing. Placed anew in the terminal, it is
    /// placed back at its own size with the next frame. Says whether one
    /// was kept.
    fn take_back(&mut self) -> bool {
        let Some(kept) = self.kept.take().map(|kept| *kept) else {
            return false;
        };
        self.next_generation();
        if let Some(k) = kept.image.kitty()
            && kept.sent
            && kept.placed.is_some()
        {
            let (cols, rows) = k.kitty.cells();
            self.place_back = k.kitty.replaced(cols, rows);
        }
        self.wanted = Some(kept.wanted);
        self.outcome = Outcome::Ready {
            image: kept.image,
            sent: kept.sent,
            moving: kept.moving,
        };
        (self.zoom, self.shown) = (kept.zoom, kept.zoom);
        true
    }

    /// The picture kept on screen goes (a kitty image the terminal holds
    /// is deleted with the next frame): the zoom asked is laid out from now
    /// on. The zoom it was shown at, when one was kept.
    fn drop_kept(
        &mut self,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) -> Option<ImageZoom> {
        let kept = self.kept.take()?;
        if let Some(k) = kept.image.kitty().filter(|_| kept.sent) {
            deletes.push((k.ids.clone(), Arc::clone(&k.delete)));
        }
        Some(std::mem::replace(&mut self.shown, self.zoom))
    }

    /// The picture on screen, and its moving: the one kept while another
    /// size is drawn, else the one ready.
    fn shown(&self) -> Option<(&ReadyImage, &Moving)> {
        match (&self.kept, &self.outcome) {
            (Some(kept), _) => Some((&kept.image, &kept.moving)),
            (None, Outcome::Ready { image, moving, .. }) => {
                Some((image, moving))
            }
            (None, Outcome::Pending | Outcome::Failed(_)) => None,
        }
    }

    /// Whether the picture on screen went to the terminal, or goes with the
    /// next frame: one whose files are being written anew does not.
    fn shown_can_show(&self) -> bool {
        match (&self.kept, &self.outcome) {
            (Some(kept), _) => kept.image.can_show(kept.sent),
            (None, Outcome::Ready { image, sent, .. }) => {
                image.can_show(*sent)
            }
            (None, Outcome::Pending | Outcome::Failed(_)) => false,
        }
    }

    /// The pictures it holds, the one kept on screen first: each with
    /// whether kitty's went to the terminal, and its moving.
    fn held(
        &mut self,
    ) -> impl Iterator<Item = (&ReadyImage, &mut bool, &mut Moving)> {
        let kept = self
            .kept
            .as_mut()
            .map(|k| (&k.image, &mut k.sent, &mut k.moving));
        let ready = match &mut self.outcome {
            Outcome::Ready {
                image,
                sent,
                moving,
            } => Some((&*image, sent, moving)),
            Outcome::Pending | Outcome::Failed(_) => None,
        };
        kept.into_iter().chain(ready)
    }

    /// The kitty ids its pictures take: the one kept on screen, the one
    /// ready.
    fn ids(&self) -> impl Iterator<Item = Range<u32>> + '_ {
        let kept = self.kept.as_ref().map(|k| &k.image);
        let ready = match &self.outcome {
            Outcome::Ready { image, .. } => Some(image),
            Outcome::Pending | Outcome::Failed(_) => None,
        };
        let images = kept.into_iter().chain(ready);
        images.filter_map(|image| image.kitty().map(|k| k.ids.clone()))
    }

    /// Which of its pictures holds kitty image `id`, when its pixels went
    /// through the terminal (not through files): the one kept on screen
    /// while another size is drawn, or the one ready; and all the ids it
    /// takes.
    fn sent_directly(&self, id: u32) -> Option<(Held, Range<u32>)> {
        let direct = |image: &ReadyImage| {
            let k = image.kitty()?;
            (k.files.is_none() && k.ids.contains(&id)).then(|| k.ids.clone())
        };
        if let Some(ids) = self.kept.as_ref().and_then(|k| direct(&k.image)) {
            return Some((Held::Kept, ids));
        }
        match &self.outcome {
            Outcome::Ready { image, .. } => {
                direct(image).map(|ids| (Held::Ready, ids))
            }
            Outcome::Pending | Outcome::Failed(_) => None,
        }
    }

    /// The picture ready fails, for `reason`, which its place says: a kitty
    /// image the terminal holds is deleted with the next frame, and a
    /// reading of its frames stops. It is not drawn again while it is
    /// wanted as it is.
    fn fail_ready(
        &mut self,
        reason: String,
        deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>,
    ) {
        let failed = Outcome::Failed(reason);
        if let Outcome::Ready {
            image, sent: true, ..
        } = std::mem::replace(&mut self.outcome, failed)
            && let Some(k) = image.kitty()
        {
            deletes.push((k.ids.clone(), Arc::clone(&k.delete)));
        }
        self.place_back = None;
        self.cancel.fetch_add(1, Ordering::SeqCst);
    }

    /// A picture that failed for want of room in kitty's terminal is wanted
    /// again, under a new generation: the terminal holds more now. One
    /// placed anew at the zoom asked is drawn at it again.
    fn wanted_with_room(&mut self) {
        if !matches!(&self.outcome, Outcome::Failed(why) if why == NO_ROOM) {
            return;
        }
        self.outcome = Outcome::Pending;
        self.next_generation();
        if let Some(kept) = &mut self.kept {
            kept.failed = false;
        }
    }

    /// What was made of its image goes: a picture prepared (and its frames)
    /// or a failure, and a picture kept on screen. It is decoded again when
    /// it is shown again. A kitty image the terminal still holds is deleted
    /// with the next frame.
    fn forget(&mut self, deletes: &mut Vec<(Range<u32>, Arc<[u8]>)>) {
        self.landing = None;
        self.drop_kept(deletes);
        self.place_back = None;
        self.decoded = None;
        match std::mem::take(&mut self.outcome) {
            Outcome::Pending => return,
            Outcome::Ready { image, sent, .. } => {
                if let Some(k) = image.kitty().filter(|_| sent) {
                    deletes.push((k.ids.clone(), Arc::clone(&k.delete)));
                }
            }
            Outcome::Failed(_) => {}
        }
        // Another generation: what is on its way for this one is dropped.
        self.wanted = None;
        self.cancel.fetch_add(1, Ordering::SeqCst);
    }
}

/// Which of a file's pictures holds a kitty image (see
/// [`FileImage::sent_directly`]).
enum Held {
    /// The one kept on screen while another size is drawn.
    Kept,
    /// The one ready.
    Ready,
}

/// Which image waits for a decode's result (see [`App::waiting_image`]).
enum Waiting<'a> {
    /// The current file's, as shown.
    Shown,
    /// The picture its file's other view shows, set aside.
    Parked(&'a mut FileImage),
}

/// What came of decoding an image.
#[derive(Default)]
pub(super) enum Outcome {
    /// Nothing yet.
    #[default]
    Pending,
    /// Ready, and `sent` once kitty's went to the terminal; and, as far as
    /// it goes, the picture moving.
    Ready {
        image: ReadyImage,
        sent: bool,
        moving: Moving,
    },
    /// It can't be shown, for this reason.
    Failed(String),
}

impl Outcome {
    /// Whether it is done: ready to show (through files, written too, so
    /// the frame that shows it sends it), or it can't be drawn.
    pub(super) fn shows_or_failed(&self) -> bool {
        match self {
            Outcome::Pending => false,
            Outcome::Ready { image, sent, .. } => image.can_show(*sent),
            Outcome::Failed(_) => true,
        }
    }
}

/// Where a ready picture's moving stands.
#[derive(Default)]
pub(super) enum Moving {
    /// Its frames are not asked for yet.
    #[default]
    Unasked,
    /// Its frames are being read.
    Reading,
    /// It plays: kitty's frames `sent` once they went to the terminal.
    Plays {
        animation: ReadyAnimation,
        sent: bool,
    },
    /// It moves, but its frames take more than kitty may be sent of them:
    /// it shows its first frame.
    TooLarge { frames: u32 },
    /// It shows its first frame only: it does not move, or can't here, or
    /// is not to.
    Still,
}

impl Moving {
    /// What the status row and the info box say of its frames: how many it
    /// plays, or that they are too many to play.
    fn said(&self) -> Option<String> {
        match self {
            Moving::Plays { animation, .. } => {
                Some(format!("{} frames", animation.frames()))
            }
            Moving::TooLarge { frames } => {
                Some(format!("{frames} frames, shown still"))
            }
            Moving::Unasked | Moving::Reading | Moving::Still => None,
        }
    }

    /// What it is once its picture is kept on screen while another size is
    /// drawn: a reading of its frames stops, and they are asked for again
    /// should that picture be wanted again; frames that play go on.
    fn kept(self) -> Moving {
        match self {
            Moving::Reading => Moving::Unasked,
            moving => moving,
        }
    }
}

/// What an image is decoded for: any change needs another decode.
#[derive(Clone, PartialEq)]
struct Wanted {
    protocol: Protocol,
    image: ImageBlock,
    block: BlockId,
    cols: u16,
    rows: u32,
    px: (u32, u32),
    shown: (u32, u32),
    cell_px: (u16, u16),
}

impl Wanted {
    /// What the image of `rows` is decoded for, shown as `fit` through
    /// `protocol` in cells of `cell_px`.
    fn new(
        protocol: Protocol,
        rows: &ImageRows,
        fit: ImageFit,
        cell_px: (u16, u16),
    ) -> Wanted {
        Wanted {
            protocol,
            image: rows.image.clone(),
            block: rows.block,
            cols: fit.cols,
            rows: fit.rows,
            px: fit.px,
            shown: fit.shown,
            cell_px,
        }
    }

    /// Whether a drawing for it, kitty's, placed anew over `to`'s cells
    /// shows as `to` draws it, within a cell: `to` is one image and the
    /// terminal's fit of the drawing lands there (see
    /// [`lands_within_a_cell`]).
    fn lands(&self, to: &ImageFit) -> bool {
        let from = (self.cols, self.rows);
        one_kitty_image(to.cols, to.rows, self.cell_px)
            && lands_within_a_cell(from, self.shown, to, self.cell_px)
    }

    /// Whether it is drawn as large as `fit` lays it out.
    fn fits(&self, fit: &ImageFit) -> bool {
        (self.cols, self.rows, self.px, self.shown)
            == (fit.cols, fit.rows, fit.px, fit.shown)
    }

    /// Whether `other` is for the same picture, drawn through the same
    /// protocol in cells of the same size, whatever its size.
    fn same_picture(&self, other: &Wanted) -> bool {
        (self.protocol, self.block, self.cell_px)
            == (other.protocol, other.block, other.cell_px)
            && self.image == other.image
    }
}

/// An image decoded on a worker and prepared for the terminal's protocol.
#[derive(Clone)]
pub struct ReadyImage(Arc<Prepared>);

enum Prepared {
    /// Sent once, shown by placeholder cells.
    Kitty(ForKitty),
    /// Drawn over the cells, the rows on screen at a time (iTerm2's,
    /// sixel).
    Picture(ForPicture),
}

/// A picture drawn over the cells.
pub(super) struct ForPicture {
    /// Names its pixels for the output stage: another decode, another id.
    pub(super) id: u64,
    /// Where the terminal keeps them.
    pub(super) layer: Layer,
    /// Draws its cells.
    pub(super) slicer: Arc<dyn Slicer>,
    /// Its size in cells, columns and rows.
    pub(super) cells: (u16, u32),
}

/// An image's pixels as iTerm2's inline images draw them, which the output
/// stage asks for the cells it draws.
struct InlinePixels(Iterm2Image);

impl Slicer for InlinePixels {
    fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Cow<'_, [u8]> {
        Cow::Owned(self.0.slice(cols, rows))
    }
}

/// An image's pixels as sixel draws them.
struct SixelPixels(SixelImage);

impl Slicer for SixelPixels {
    fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Cow<'_, [u8]> {
        Cow::Owned(self.0.slice(cols, rows))
    }
}

/// An image encoded for kitty, ready to send.
pub(super) struct ForKitty {
    /// Its cells, and each tile's transmission.
    pub(super) kitty: KittyImage,
    /// Deletes every tile.
    pub(super) delete: Arc<[u8]>,
    /// The ids of its tiles.
    pub(super) ids: Range<u32>,
    /// Its pixels go through files the terminal reads, not through the
    /// terminal (its transmissions name files).
    pub(super) files: Option<KittyFiles>,
}

/// Files written for a send, each with the transmission that names it.
type Written = Vec<(PictureFile, Arc<[u8]>)>;

/// The files a kitty image's pixels go to the terminal through.
pub(super) struct KittyFiles {
    /// The picture as drawn, to write it again for a later send (the
    /// terminal deleted the files it read); `None` for a picture whose
    /// pixels are kept, drawn again from them.
    drawing: Option<Arc<RgbaImage>>,
    /// The size it was drawn at.
    size: (u32, u32),
    /// The files written for the next send, and the transmission that
    /// names each; `None` once they went, until written again. Files never
    /// sent are deleted as they go.
    next: Mutex<Option<Written>>,
}

impl KittyFiles {
    /// The files for the next send.
    fn next(&self) -> std::sync::MutexGuard<'_, Option<Written>> {
        self.next.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A moving picture's frames, prepared on a worker for the terminal to
/// play.
#[derive(Clone)]
pub struct ReadyAnimation(Arc<Animated>);

enum Animated {
    /// kitty's: each frame's command, with its delay, then the command
    /// that plays them, sent after the image; and the command that stops
    /// them on the last frame.
    Kitty {
        sent: Vec<Arc<[u8]>>,
        play: Arc<[u8]>,
        stop: Arc<[u8]>,
        frames: u32,
    },
    /// The file itself, which the terminal decodes and plays: drawn over
    /// all of the picture's box as another picture (`id`), when all of it
    /// shows.
    File {
        id: u64,
        slicer: Arc<dyn Slicer>,
        frames: u32,
    },
    /// Frames whose commands would take more than kitty may be sent: the
    /// picture shows its first frame.
    TooLarge { frames: u32 },
}

impl ReadyAnimation {
    /// How many frames it plays.
    fn frames(&self) -> u32 {
        match &*self.0 {
            Animated::Kitty { frames, .. }
            | Animated::File { frames, .. }
            | Animated::TooLarge { frames } => *frames,
        }
    }
}

/// The same frames when they are the same preparation.
impl PartialEq for ReadyAnimation {
    fn eq(&self, other: &ReadyAnimation) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for ReadyAnimation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &*self.0 {
            Animated::Kitty { frames, .. } => {
                f.debug_tuple("Kitty").field(frames).finish()
            }
            Animated::File { id, frames, .. } => {
                f.debug_tuple("File").field(id).field(frames).finish()
            }
            Animated::TooLarge { frames } => {
                f.debug_tuple("TooLarge").field(frames).finish()
            }
        }
    }
}

/// A moving picture's file drawn over all of its box; any part of it, its
/// first frame's part.
struct PlayingFile {
    /// The file drawn over all of the picture's cells.
    drawn: Arc<[u8]>,
    /// Its size in cells, columns and rows.
    cells: (u16, u32),
    /// Draws parts of the first frame.
    first: Arc<dyn Slicer>,
}

impl Slicer for PlayingFile {
    fn slice(&self, cols: Range<u16>, rows: Range<u32>) -> Cow<'_, [u8]> {
        if (cols.clone(), rows.clone()) == (0..self.cells.0, 0..self.cells.1)
        {
            Cow::Borrowed(&self.drawn)
        } else {
            self.first.slice(cols, rows)
        }
    }
}

/// The picture a frame shows over the cells, and the file to draw instead
/// while all of it shows, when it moves.
pub(super) struct Showing {
    pub(super) picture: Picture,
    pub(super) cells: (u16, u32),
    pub(super) playing: Option<(u64, Arc<dyn Slicer>)>,
    /// Cells of its box the picture leaves to words drawn over it: why a part
    /// of it is blank. Empty (no allocation) for nearly every picture.
    pub(super) words: Vec<Rect>,
}

impl ReadyImage {
    /// The image as kitty's, when it is.
    pub(super) fn kitty(&self) -> Option<&ForKitty> {
        match &*self.0 {
            Prepared::Kitty(k) => Some(k),
            Prepared::Picture(_) => None,
        }
    }

    /// The picture drawn over the cells.
    pub(super) fn picture(&self) -> Option<&ForPicture> {
        match &*self.0 {
            Prepared::Picture(p) => Some(p),
            Prepared::Kitty(_) => None,
        }
    }

    /// Its files, when its pixels go through files.
    fn files(&self) -> Option<&KittyFiles> {
        self.kitty()?.files.as_ref()
    }

    /// Whether it can't be sent as it is: its pixels go through files and
    /// those it had went (the terminal read them), so new ones are to be
    /// written first.
    pub(super) fn waits_for_files(&self) -> bool {
        self.files().is_some_and(|files| files.next().is_none())
    }

    /// Whether it shows once the frame is drawn: sent before, or sent with
    /// it.
    pub(super) fn can_show(&self, sent: bool) -> bool {
        sent || !self.waits_for_files()
    }

    /// Whether it can still be sent as it is (`sent`: it was): through the
    /// terminal, or, while pictures go through files (`files`), from the
    /// files written for it, or from files written anew from the drawing it
    /// keeps. Otherwise it is to be drawn again.
    pub(super) fn sendable(&self, sent: bool, files: bool) -> bool {
        let Some(kitty_files) = self.files().filter(|_| !sent) else {
            return true;
        };
        files
            && (kitty_files.next().is_some() || kitty_files.drawing.is_some())
    }

    /// Its files not sent yet go: it is not about to be sent. They are
    /// written again, from its drawing or its pixels kept, when it is.
    pub(super) fn drop_unsent_files(&self) {
        if let Some(files) = self.files() {
            files.next().take();
        }
    }
}

impl fmt::Debug for ReadyImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &*self.0 {
            Prepared::Kitty(k) => {
                f.debug_tuple("Kitty").field(&k.ids).finish()
            }
            Prepared::Picture(p) => f
                .debug_tuple("Picture")
                .field(&p.id)
                .field(&p.layer)
                .field(&p.cells)
                .finish(),
        }
    }
}

/// The same image when it is the same preparation.
impl PartialEq for ReadyImage {
    fn eq(&self, other: &ReadyImage) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Where a drawing's pixels come from.
pub(super) enum PixelsFrom {
    /// Drawn from the pixels kept.
    Kept(Arc<Decoded>),
    /// Decoded whole, drawn from that, and the decode handed back to be
    /// kept as the pixels of this block.
    DecodeAndKeep(ImageBlock),
    /// Rendered by the source at the size drawn, nothing kept.
    Render,
}

/// What a decode job makes.
enum Work {
    /// The picture: a moving one's first frame.
    Picture,
    /// New files of a picture or page not sent yet (or whose files the
    /// terminal read and deleted), from the drawing it keeps or its pixels
    /// kept: nothing is decoded.
    Write { image: ReadyImage },
    /// The frames of the picture prepared as `first` (kitty's, read at
    /// its size, their commands at most `cap` bytes together), or its file
    /// (for iTerm2's protocol, drawn `size` large), unless `cancel` trips.
    Frames {
        first: ReadyImage,
        cancel: Cancel,
        cap: u64,
        size: FileSize,
    },
}

/// What the terminal is sent of a picture's frames, at most: kitty's
/// commands, or the drawing of the file iTerm2's protocol plays, which are
/// written to the terminal again whenever the picture comes back (over SSH
/// too). Past it, the picture shows its first frame.
const FRAMES_CAP: u64 = 16 << 20;

/// An image to decode and encode off the UI thread.
pub struct DecodeJob {
    /// Which open file, by its place in [`App::files`].
    pub file: usize,
    /// The file's image generation the job is for; a result for an older
    /// one is dropped.
    pub generation: u64,
    source: Arc<dyn ImageSource>,
    /// The protocol it is prepared for.
    pub(crate) protocol: Protocol,
    /// Where and how large it is shown.
    pub(crate) fit: ImageFit,
    cell_px: (u16, u16),
    /// The first of its kitty ids (pictures over the cells take none).
    pub(crate) first_id: u32,
    /// The id of its picture over the cells (iTerm2's, sixel).
    picture: u64,
    /// Its commands go through tmux: wrapped once, here.
    tmux: bool,
    /// The picture, or its frames.
    work: Work,
    /// Boxes inverted in the drawing (fractions of the picture): a search
    /// hit's on a page.
    pub(super) marks: Option<Arc<[PageRect]>>,
    /// Where kitty's pixels go when the terminal reads files.
    files: Option<PictureFiles>,
    /// Where its pixels come from.
    pub(super) pixels: PixelsFrom,
    /// It draws a block of a document whose blocks are drawn many at a time
    /// (a page): through files it keeps its drawing to write it again,
    /// wherever its pixels come from (those kept may go before it does), and
    /// one it can't decode whole is drawn at its size instead.
    pub(super) of_block: bool,
    /// Through files, it is written as it is drawn: it shows now (else, a
    /// page drawn ahead, it is written once it shows).
    pub(super) send_now: bool,
}

impl DecodeJob {
    /// Renders the image at the size it is shown at (for sixel, which
    /// paints the drawing as it is, and for a picture drawn from vectors),
    /// or at no more than its own size, which the terminal enlarges, and
    /// prepares it for its protocol: kitty's transmissions (through tmux
    /// when inside it), iTerm2's picture (its pixels kept to cut parts
    /// from), or a sixel picture (its colours quantized, its palette
    /// indices kept).
    /// [`AppEvent::ImageReady`], else [`AppEvent::ImageFailed`] with the
    /// reason. For a moving picture's frames, [`AppEvent::Animated`] with
    /// what plays them. kitty's pixels go to files the terminal reads, once
    /// it said it reads them: written here, after drawing; a file that
    /// can't be written sends the picture through the terminal, as every
    /// picture from then on. For a picture sent again, the files written
    /// anew from its drawing, [`AppEvent::ImageWritten`].
    pub fn run(&self) -> AppEvent {
        match &self.work {
            Work::Picture => self.picture(),
            Work::Write { image } => AppEvent::ImageWritten {
                file: self.file,
                generation: self.generation,
                image: image.clone(),
                written: self.write_again(image),
            },
            Work::Frames {
                first,
                cancel,
                cap,
                size,
            } => AppEvent::Animated {
                file: self.file,
                generation: self.generation,
                animation: self.frames(first, cancel, *cap, *size),
            },
        }
    }

    /// The picture, prepared for its protocol.
    fn picture(&self) -> AppEvent {
        let fit = self.fit;
        let (cell_px, cols, rows) = (self.cell_px, fit.cols, fit.rows);
        let picture = |layer, slicer| {
            Prepared::Picture(ForPicture {
                id: self.picture,
                layer,
                slicer,
                cells: (cols, rows),
            })
        };
        let (img, decoded) = match self.drawing() {
            Ok(drawn) => drawn,
            Err(reason) => return self.failed(reason),
        };
        // The pixels decoded whole are handed back to be kept, whatever
        // comes of the drawing: they are the picture's.
        let decoded = match (&self.pixels, decoded) {
            (PixelsFrom::DecodeAndKeep(block), Some(decoded)) => {
                Some((block.clone(), decoded))
            }
            _ => None,
        };
        let prepared = match self.protocol {
            Protocol::Iterm2 => {
                Iterm2Image::new(img, fit.shown, cell_px, cols, rows)
                    .map(|image| {
                        picture(Layer::Cells, Arc::new(InlinePixels(image)))
                    })
                    .map_err(|e| e.to_string())
            }
            Protocol::Sixel => SixelImage::new(img, cell_px, cols, rows)
                .map(|image| {
                    picture(Layer::Overlay, Arc::new(SixelPixels(image)))
                })
                .map_err(|e| e.to_string()),
            Protocol::Kitty => self.for_kitty(img).map(Prepared::Kitty),
        };
        match prepared {
            Ok(prepared) => AppEvent::ImageReady {
                file: self.file,
                generation: self.generation,
                image: ReadyImage(Arc::new(prepared)),
                decoded,
            },
            Err(reason) => self.failed(reason),
        }
    }

    /// Whether it is drawn again from its picture's pixels, kept or to be
    /// kept, rather than keeping a drawing of its own (as a block's does).
    fn keeps_pixels(&self) -> bool {
        !self.of_block && !matches!(self.pixels, PixelsFrom::Render)
    }

    /// The drawing `img` prepared for kitty: its tiles written to files the
    /// terminal reads when it said it reads them (a page drawn ahead once
    /// it shows, see [`DecodeJob::send_now`]), else (or when a file can't
    /// be written, and then for the rest of the session) sent through the
    /// terminal; through tmux inside it. Going through files, it keeps its
    /// drawing, to be written again for a later send, unless its pixels are
    /// kept: it is drawn again from them then.
    fn for_kitty(&self, img: Arc<RgbaImage>) -> Result<ForKitty, String> {
        let (fit, cell_px) = (self.fit, self.cell_px);
        let prepare = |transfer: Transfer<'_>| {
            KittyImage::scaled_by(
                self.first_id,
                &img,
                fit.shown,
                cell_px,
                fit.cols,
                fit.rows,
                transfer,
            )
        };
        let direct = || prepare(Transfer::Direct).map_err(|e| e.to_string());
        let files = (self.files.as_ref())
            .filter(|files| files.sending() == Sending::Files);
        // The kitty image, and, when its pixels go through files, those
        // written for it now.
        let (kitty, through_files) = match files {
            Some(_) if !self.send_now => {
                let later =
                    prepare(Transfer::Later).map_err(|e| e.to_string())?;
                (later, Some(None))
            }
            Some(files) => {
                let mut written = Vec::new();
                let sent = {
                    let mut write = |px: &RawPixels<'_>| {
                        let file = files.write(px)?;
                        let path = file.path_bytes().to_vec();
                        written.push(file);
                        Ok(path)
                    };
                    prepare(Transfer::Files(&mut write))
                };
                match sent {
                    Ok(kitty) => (kitty, Some(Some(written))),
                    Err(SendError::Kitty(e)) => return Err(e.to_string()),
                    Err(SendError::Io(_)) => {
                        // The files written go with `written`.
                        files.direct();
                        (direct()?, None)
                    }
                }
            }
            None => (direct()?, None),
        };
        let kitty = if self.tmux {
            kitty.through_tmux()
        } else {
            kitty
        };
        let size = (img.width, img.height);
        let files = through_files.map(|written| KittyFiles {
            drawing: (!self.keeps_pixels()).then_some(img),
            size,
            next: Mutex::new(written.map(|written| {
                written.into_iter().zip(kitty.transmissions()).collect()
            })),
        });
        Ok(ForKitty {
            delete: kitty.delete().into(),
            kitty,
            ids: self.ids(),
            files,
        })
    }

    /// Writes `image`'s drawing to new files for its next send, when
    /// pictures still go through files; says whether it did. A file that
    /// can't be written sends pictures through the terminal from then on.
    fn write_again(&self, image: &ReadyImage) -> bool {
        let Some(k) = image.kitty() else {
            return false;
        };
        let (Some(kitty_files), Some(files)) = (&k.files, &self.files) else {
            return false;
        };
        if files.sending() != Sending::Files {
            return false;
        }
        // The drawing it kept, or the same drawn again from the pixels kept.
        let drawing = match (&kitty_files.drawing, &self.pixels) {
            (Some(drawing), _) => Arc::clone(drawing),
            (None, PixelsFrom::Kept(decoded)) => {
                match draw_from(decoded, kitty_files.size) {
                    Ok(drawing) => drawing,
                    Err(_) => return false,
                }
            }
            (None, PixelsFrom::DecodeAndKeep(_) | PixelsFrom::Render) => {
                return false;
            }
        };
        let drawing = &*drawing;
        let mut written = Vec::new();
        let sent = {
            let mut write = |px: &RawPixels<'_>| {
                let file = files.write(px)?;
                let path = file.path_bytes().to_vec();
                written.push(file);
                Ok(path)
            };
            k.kitty.transmissions_through_files(drawing, &mut write)
        };
        match sent {
            Ok(sent) => {
                *kitty_files.next() =
                    Some(written.into_iter().zip(sent).collect());
                true
            }
            Err(_) => {
                files.direct();
                false
            }
        }
    }

    /// The frames of the picture prepared as `first`, ready to play: for
    /// kitty, each read at the size it was rendered at and made into its
    /// command under its id as soon as it is read, its pixels dropped (it
    /// plays in one image only, see [`frames_can_play`]), the commands at
    /// most `cap` bytes together, else it shows still; for iTerm2's
    /// protocol, the file, drawn `size` large. `None` when it does not move
    /// (or not within the limits), and once `cancel` trips.
    fn frames(
        &self,
        first: &ReadyImage,
        cancel: &Cancel,
        cap: u64,
        size: FileSize,
    ) -> Option<ReadyAnimation> {
        let animated = match &*first.0 {
            Prepared::Kitty(k) => {
                let kept = Arc::new(Mutex::new(KittyFrames::default()));
                let sink = kitty_sink(first.clone(), Arc::clone(&kept), cap);
                let animation =
                    self.source.frames(self.render_size(), cancel, sink)?;
                let kept = std::mem::take(
                    &mut *kept.lock().unwrap_or_else(PoisonError::into_inner),
                );
                if kept.failed
                    || kept.frames.len() as u32 != animation.frames
                        && !kept.over
                {
                    return None;
                }
                if kept.over {
                    Animated::TooLarge {
                        frames: animation.frames,
                    }
                } else {
                    Animated::Kitty {
                        sent: kept.frames,
                        play: k.kitty.play(animation.loops).into(),
                        stop: k.kitty.stop_at(animation.frames).into(),
                        frames: animation.frames,
                    }
                }
            }
            Prepared::Picture(p) if p.layer == Layer::Cells => {
                // A file whose drawing would take more than `cap` bytes is
                // neither decoded nor held: the picture shows still.
                let takes = |len: u64| iterm2_file_len(len, size) <= cap;
                let file = self.source.animated_file(cancel, &takes)?;
                let drawn = file.bytes.map(|bytes| iterm2_file(&bytes, size));
                match drawn.filter(|drawn| drawn.len() as u64 <= cap) {
                    Some(drawn) => Animated::File {
                        id: self.picture,
                        slicer: Arc::new(PlayingFile {
                            drawn,
                            cells: p.cells,
                            first: Arc::clone(&p.slicer),
                        }),
                        frames: file.frames,
                    },
                    None => Animated::TooLarge {
                        frames: file.frames,
                    },
                }
            }
            Prepared::Picture(_) => return None,
        };
        Some(ReadyAnimation(Arc::new(animated)))
    }

    /// Says the job failed for `reason`: the picture can't be shown, or
    /// (for its frames) it shows its first frame only.
    pub fn failed(&self, reason: String) -> AppEvent {
        match &self.work {
            Work::Picture => AppEvent::ImageFailed {
                file: self.file,
                generation: self.generation,
                reason,
            },
            Work::Write { image } => AppEvent::ImageWritten {
                file: self.file,
                generation: self.generation,
                image: image.clone(),
                written: false,
            },
            Work::Frames { .. } => AppEvent::Animated {
                file: self.file,
                generation: self.generation,
                animation: None,
            },
        }
    }

    /// The size its picture, and a moving one's frames, are rendered at.
    fn render_size(&self) -> (u32, u32) {
        render_px(self.fit, Some(self.protocol), self.source.scalable())
    }

    /// The picture drawn for its protocol: from the pixels kept, from a
    /// decode of it whole (handed back to be kept; a block's that can't be
    /// decoded whole is rendered), or rendered by its source; its marks (a
    /// page's) inverted in it, on a copy: never in the pixels kept.
    fn drawing(
        &self,
    ) -> Result<(Arc<RgbaImage>, Option<Arc<Decoded>>), String> {
        let target = self.render_size();
        let reason = |e: few_doc::ImageError| e.to_string();
        let (mut img, decoded) = match &self.pixels {
            PixelsFrom::Kept(decoded) => {
                (draw_from(decoded, target).map_err(reason)?, None)
            }
            PixelsFrom::DecodeAndKeep(_) => {
                match self.source.decode_whole() {
                    Ok(decoded) => {
                        let decoded = Arc::new(decoded);
                        (
                            draw_from(&decoded, target).map_err(reason)?,
                            Some(decoded),
                        )
                    }
                    Err(_) if self.of_block => (
                        Arc::new(self.source.render(target).map_err(reason)?),
                        None,
                    ),
                    Err(e) => return Err(reason(e)),
                }
            }
            PixelsFrom::Render => {
                (Arc::new(self.source.render(target).map_err(reason)?), None)
            }
        };
        if let Some(marks) = &self.marks {
            mark(Arc::make_mut(&mut img), marks);
        }
        Ok((img, decoded))
    }

    /// The picture as rendered, and as drawn with its marks.
    #[cfg(test)]
    pub(crate) fn drawings(&self) -> (RgbaImage, RgbaImage) {
        let plain =
            self.source.render(self.render_size()).expect("it renders");
        let (drawn, _) = self.drawing().expect("it renders");
        (plain, Arc::unwrap_or_clone(drawn))
    }

    /// The ids its tiles take.
    fn ids(&self) -> Range<u32> {
        self.first_id
            ..self.first_id
                + KittyImage::ids_for(
                    self.fit.cols,
                    self.fit.rows,
                    self.cell_px,
                )
    }
}

/// What kitty's frames of one picture come to, as they are read.
#[derive(Default)]
struct KittyFrames {
    /// Each frame's command, in order.
    frames: Vec<Arc<[u8]>>,
    /// Their bytes together.
    bytes: u64,
    /// They went past the cap: none is kept.
    over: bool,
    /// A frame could not be made into a command.
    failed: bool,
}

/// Takes the frames of the picture prepared as `first` for kitty: each made
/// into its command at once and kept in `kept`, its pixels dropped, until
/// the commands would take more than `cap` bytes together: then none is
/// kept, and no other frame is read. Says what it keeps of each.
fn kitty_sink(
    first: ReadyImage,
    kept: Arc<Mutex<KittyFrames>>,
    cap: u64,
) -> FrameSink {
    let mut n = 0;
    Box::new(move |frame| {
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(k) = first.kitty().filter(|_| !kept.over && !kept.failed)
        else {
            return ControlFlow::Break(());
        };
        let Ok(command) = k.kitty.frame(n, &frame) else {
            kept.failed = true;
            return ControlFlow::Break(());
        };
        drop(frame);
        n += 1;
        let len = command.len() as u64;
        if kept.bytes.saturating_add(len) > cap {
            kept.over = true;
            kept.frames = Vec::new();
            return ControlFlow::Break(());
        }
        kept.bytes += len;
        kept.frames.push(command);
        ControlFlow::Continue(len)
    })
}

/// Whether the terminal named `name`, as XTVERSION answers, is one known
/// to say yes to kitty's query without drawing its Unicode placeholders,
/// which kitty's protocol has no question for: Konsole, zellij (which
/// draws only pictures placed directly) and WezTerm. These are the only
/// terminals told by name; any other goes by what it answers.
fn says_yes_without_placeholders(name: &str) -> bool {
    const KNOWN: [&str; 3] = ["Konsole ", "Zellij(", "WezTerm "];
    KNOWN.iter().any(|prefix| name.starts_with(prefix))
}

/// How large the file of a picture shown as `fit` is drawn, so it never
/// runs past the picture's box: stretched over the box, whatever the
/// terminal.
fn file_size(fit: ImageFit) -> Option<FileSize> {
    Some(FileSize::Cells {
        cols: fit.cols,
        rows: u16::try_from(fit.rows).ok()?,
        keep_shape: false,
    })
}

/// How many times its size in pixels an image is shown, as a browser shows
/// it: the display's pixels per point when the system tells (`display`),
/// else a guess from the cell height (cells are about 15 to 20 points
/// tall), else 1.
pub(super) fn image_scale(
    display: Option<u8>,
    cell_px: Option<(u16, u16)>,
) -> u8 {
    display.unwrap_or_else(|| {
        // Rounded to the nearest whole scale, 18 points a cell.
        cell_px
            .map_or(1, |(_, h)| ((u32::from(h) + 9) / 18).clamp(1, 3) as u8)
    })
}

/// The size few renders a picture shown as `fit` at: the size it is
/// shown at for sixel, which paints the drawing as it is, and for a picture
/// drawn from vectors (`scalable`), as sharp at any size; otherwise
/// `fit.px`, never above its own size, which the terminal enlarges (also
/// where nothing draws it, `protocol` `None`).
pub(super) fn render_px(
    fit: ImageFit,
    protocol: Option<Protocol>,
    scalable: bool,
) -> (u32, u32) {
    if scalable || protocol == Some(Protocol::Sixel) {
        fit.shown
    } else {
        fit.px
    }
}

/// What the terminal said, `message`, as words to show: its control
/// characters left out.
fn terminal_words(message: &[u8]) -> String {
    String::from_utf8_lossy(message)
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

/// The bytes kitty's terminal holds for a picture shown as `fit` says, in
/// cells of `cell_px` (see [`KittyImage::stored_bytes_for`]).
pub(super) fn kitty_bytes(
    fit: ImageFit,
    scalable: bool,
    cell_px: (u16, u16),
) -> u64 {
    let drawn = render_px(fit, Some(Protocol::Kitty), scalable);
    KittyImage::stored_bytes_for(
        drawn, fit.shown, cell_px, fit.cols, fit.rows,
    )
}

/// The picture of a picture document: its first block, when that is a
/// picture (a page is one of many).
pub(super) fn picture_block(doc: &dyn Document) -> Option<ImageBlock> {
    let block = doc.block(doc.first()?);
    let image = block.as_image()?;
    (image.kind == ImageKind::Picture).then(|| image.clone())
}

/// Whether a picture's frames are to be read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FramesWanted {
    /// Yes: they can play.
    Yes,
    /// Not while the window is this small: all of the picture can't show
    /// at once.
    NotNow,
    /// Never: the picture shows its first frame.
    Never,
}

/// Whether a picture shown as `fit` through `protocol` in cells of
/// `cell_px`, in a text area `text` (columns, rows) large, can play its
/// frames (unless `animation` is off, `--no-animation`): kitty plays them
/// in one image, so in a picture of one tile (see [`one_kitty_image`]);
/// with iTerm2's protocol the terminal plays
/// the file while all of the picture shows (see [`App::show_picture`]), so
/// only in a text area as wide and as tall as the picture; sixel shows the
/// first frame only.
fn frames_can_play(
    animation: bool,
    protocol: Protocol,
    fit: ImageFit,
    cell_px: (u16, u16),
    (text_cols, text_rows): (u16, u16),
) -> FramesWanted {
    let shows_whole =
        fit.cols <= text_cols && fit.rows <= u32::from(text_rows);
    let plays = match protocol {
        _ if !animation => false,
        Protocol::Kitty => one_kitty_image(fit.cols, fit.rows, cell_px),
        Protocol::Iterm2 if !shows_whole => return FramesWanted::NotNow,
        Protocol::Iterm2 => true,
        Protocol::Sixel => false,
    };
    if plays {
        FramesWanted::Yes
    } else {
        FramesWanted::Never
    }
}

/// The image's format and size: `PNG · 1920×1080 px`.
fn about(image: &ImageBlock) -> String {
    format!("{} · {}", image.source.format(), size_said(&*image.source))
}

/// What is said of a picture's size: `1920×1080 px`, or for one past the
/// limits, the size its file claims, `too large to show (100000×100000
/// px)`.
pub(super) fn size_said(source: &dyn ImageSource) -> String {
    match source.claimed_px() {
        Some((w, h)) => format!("too large to show ({w}×{h} px)"),
        None => {
            let (w, h) = source.size_px();
            format!("{w}×{h} px")
        }
    }
}

impl App {
    /// Tells how images are drawn: through a protocol, not at all, or as
    /// the terminal answers when asked.
    pub fn set_graphics(&mut self, graphics: Graphics) {
        self.images.detect = match graphics {
            Graphics::Known(protocol) => Detect::Known(protocol),
            Graphics::Ask => Detect::Ask,
        };
        self.dirty = true;
    }

    /// Caps what kitty may be sent of one picture's frames at `bytes`.
    #[cfg(test)]
    pub(crate) fn set_frames_cap(&mut self, bytes: u64) {
        self.images.frames_cap = bytes;
    }

    /// Tells what the terminal is taken to hold of kitty's pictures until
    /// it is asked, `small` bytes, and the size of the blank picture it is
    /// asked with.
    #[cfg(test)]
    pub(crate) fn set_store(&mut self, small: u64, query: (u32, u32)) {
        self.images.small_store = small;
        self.images.store_query = query;
    }

    /// Whether a zoom key, `step` taken `count` times, waits: while the
    /// terminal is asked what it holds, a step up waits for its answer, in
    /// place of any waiting before it; a step down, or back to the size the
    /// picture opened at, goes at once, and none waits from then on.
    pub(super) fn zoom_waits(
        &mut self,
        step: ZoomStep,
        count: Option<u64>,
    ) -> bool {
        let current = self.current;
        let Store::Asking { file, waiting, .. } = &mut self.images.store
        else {
            return false;
        };
        if step == ZoomStep::In {
            (*file, *waiting) = (current, Some((step, count)));
            true
        } else {
            *waiting = None;
            false
        }
    }

    /// Something to be drawn needs `bytes` of kitty's pictures held, more
    /// than the terminal is known to hold: a zoom key, `waiting`, reached a
    /// size that large, or a picture or a block's drawing is that large (or
    /// is, beside those shown with it). When the terminal was never asked
    /// and the blank picture is no smaller, it is asked now, once, by
    /// having it hold that picture (`a=t`, so it never shows, answered
    /// whatever it says), and the zoom key waits for its answer, as does
    /// the drawing (see [`App::store_answered`]). Says whether the answer
    /// is awaited: asked now, or before, for a drawing (a zoom key asked
    /// meanwhile waits in place, see [`App::zoom_waits`]). With no id free
    /// for the blank picture, the terminal is taken to hold the small
    /// store, and nothing is asked.
    pub(super) fn ask_the_store(
        &mut self,
        bytes: u64,
        waiting: Option<(ZoomStep, Option<u64>)>,
    ) -> bool {
        let im = &self.images;
        if bytes > im.store_query_bytes() {
            return false;
        }
        match im.store {
            Store::Unasked => {}
            Store::Asking { .. } => return waiting.is_none(),
            Store::Known { .. } => return false,
        }
        let in_use = self.ids_in_use();
        let until = self.anim.now() + STORE_WAIT;
        let file = self.current;
        let im = &mut self.images;
        let Some(test) = im.take_ids(1, &in_use) else {
            im.store = Store::Known {
                bytes: im.small_store,
                late: None,
            };
            return false;
        };
        let question = kitty_store_query(test, im.store_query);
        let question = im.passed_on([&question[..]]);
        im.ask(question);
        im.store = Store::Asking {
            until,
            test,
            file,
            waiting,
        };
        true
    }

    /// Tells that few runs inside tmux: what is sent for images, and the
    /// question about them, go through tmux to the terminal outside (it
    /// passes them on when its `allow-passthrough` is on).
    pub fn set_tmux(&mut self, tmux: bool) {
        self.images.tmux = tmux;
    }

    /// Tells where kitty's pictures may be written for the terminal to
    /// read (`None`: never, as over SSH, where the terminal can't find
    /// them). The first picture row then asks the terminal whether it
    /// reads them.
    pub fn set_picture_files(&mut self, files: Option<PictureFiles>) {
        self.images.files = files;
    }

    /// How pictures go to the terminal; `None` where they never go through
    /// files.
    #[cfg(test)]
    pub(crate) fn sending(&self) -> Option<Sending> {
        self.images.files.as_ref().map(PictureFiles::sending)
    }

    /// The question for the terminal about its images that the last frame
    /// asked, once: its name and version (XTVERSION), kitty's graphics query,
    /// the cell size when the terminal did not tell it, and last its device
    /// attributes, which every terminal answers, after the others. The
    /// runtime writes it after the frame; the answers come back as
    /// [`Input::Reply`](few_term::Input).
    pub fn take_probe(&mut self) -> Option<Vec<u8>> {
        self.images.question.take()
    }

    /// Whether the terminal's attributes, when asked, listed sixel
    /// graphics.
    pub fn terminal_lists_sixel(&self) -> bool {
        self.images.sixel
    }

    /// When the wait for the terminal's answer, or for its cell size,
    /// ends, while one lasts.
    pub(super) fn answer_deadline(&self) -> Option<Instant> {
        let im = &self.images;
        let answer = match im.detect {
            Detect::Asking { until } => Some(until),
            Detect::Known(_) | Detect::Ask => None,
        };
        let cell = match im.cell_question {
            CellQuestion::Asking { until } => Some(until),
            CellQuestion::NotAsked | CellQuestion::Over => None,
        };
        let files = match im.file_question {
            FileQuestion::Asking { until, .. } => Some(until),
            FileQuestion::NotAsked | FileQuestion::Over => None,
        };
        let waits = [answer, cell, files, im.store_until()];
        waits.into_iter().flatten().min()
    }

    /// Until when answers to the questions about images are waited for,
    /// while the last of them has not come: the question about what draws
    /// them, and the one about what kitty's terminal holds of them.
    pub(super) fn image_answers_owed(&self) -> Option<Instant> {
        let im = &self.images;
        let owed = im.owed.map(|(_, until)| until);
        owed.into_iter().chain(im.store_until()).max()
    }

    /// The waits over by `now` end: a terminal that did not answer shows no
    /// images, one that did not tell its cell size no sixel, one that did
    /// not say it read the test file gets pictures through itself, and one
    /// that did not say it holds the blank picture is taken to hold the
    /// small store (see [`App::store_answered`]).
    pub(super) fn answer_overdue(&mut self, now: Instant) {
        if let Store::Asking { until, test, .. } = self.images.store
            && until <= now
        {
            self.store_answered(test, None);
        }
        let im = &mut self.images;
        if let FileQuestion::Asking { until, .. } = im.file_question
            && until <= now
        {
            im.file_question_over(false);
        }
        if let Detect::Asking { until } = im.detect
            && until <= now
        {
            im.detect = Detect::Known(None);
            self.dirty = true;
        }
        if let CellQuestion::Asking { until } = im.cell_question
            && until <= now
        {
            im.cell_question = CellQuestion::Over;
            self.dirty = true;
        }
    }

    /// Takes in the terminal's answer to the question about its images:
    /// what it says it can do decides, never what it is called. kitty's
    /// yes means placeholder cells, whenever it comes (a slow link), from
    /// any terminal but those known to say yes without drawing them, the
    /// only ones told by name (see [`says_yes_without_placeholders`]),
    /// which come first, in order; WezTerm then draws iTerm2's pictures.
    /// The device attributes, answered last, end the wait with what
    /// nothing before them decided: sixel when they list it, else none;
    /// late, after the wait gave up, they still count. The cell size sizes
    /// images, and lets sixel be drawn. Answers to questions few did not
    /// ask change nothing. The answer about the blank picture is taken in
    /// before anything else, and goes nowhere else (see
    /// [`App::on_store_reply`]); then an error about a picture sent through
    /// the terminal, which goes nowhere else either (see
    /// [`App::on_refusal`]); answers about files are taken in next (see
    /// [`App::on_files_reply`]).
    pub(super) fn on_reply(&mut self, reply: &Reply) {
        if self.on_store_reply(reply) || self.on_refusal(reply) {
            return;
        }
        let im = &mut self.images;
        if im.owed.is_some_and(|(last, _)| last.is(reply)) {
            im.owed = None;
        }
        self.on_files_reply(reply);
        let im = &mut self.images;
        let cell_asked = im.cell_question != CellQuestion::NotAsked;
        if !im.asked
            && !(cell_asked && matches!(reply, Reply::CellSize { .. }))
        {
            return;
        }
        if matches!(
            reply,
            Reply::XtVersion(_)
                | Reply::KittyGraphics(_)
                | Reply::DeviceAttributes(_)
                | Reply::CellSize { .. }
        ) {
            im.answered = true;
        }
        match reply {
            Reply::XtVersion(name) => {
                im.name = Some(name.clone());
                self.name_decided();
                self.kitty_decided();
            }
            Reply::KittyGraphics(payload) if kitty_query_ok(payload) => {
                im.kitty_ok = true;
                self.kitty_decided();
            }
            Reply::DeviceAttributes(codes) => {
                // The first code is the terminal's class; 4 among the rest
                // is sixel.
                im.sixel = codes.iter().skip(1).any(|&code| code == 4);
                // Answers come in order: the cell size, asked before the
                // attributes, is not coming.
                if let CellQuestion::Asking { .. } = im.cell_question {
                    im.cell_question = CellQuestion::Over;
                    self.dirty = true;
                }
                let sixel = im.sixel.then_some(Protocol::Sixel);
                let decided = match im.detect {
                    Detect::Asking { .. } => Detect::Known(sixel),
                    Detect::Known(None) if sixel.is_some() => {
                        Detect::Known(sixel)
                    }
                    Detect::Known(_) | Detect::Ask => return,
                };
                if im.detect != decided {
                    im.detect = decided;
                    self.dirty = true;
                }
            }
            &Reply::CellSize { w, h } if w > 0 && h > 0 => {
                im.answered_cell_px = Some((w, h));
                im.cell_question = CellQuestion::Over;
                self.dirty = true;
                self.image_sizes_changed();
            }
            _ => {}
        }
    }

    /// Takes in the terminal's error about a kitty image, when `reply` is
    /// one about a picture or a block's drawing whose pixels went through
    /// the terminal (see [`App::refused`]), or about another tile of the
    /// image it refused last, which changes nothing more; says whether it
    /// was. An error about the file question's picture, or about an image
    /// sent through files or held by nothing, is left to
    /// [`App::on_files_reply`].
    fn on_refusal(&mut self, reply: &Reply) -> bool {
        let Reply::KittyGraphics(payload) = reply else {
            return false;
        };
        let Some(answer) = kitty_reply(payload) else {
            return false;
        };
        let im = &self.images;
        let about_files = answer.id == KITTY_FILE_QUERY_ID
            && matches!(im.file_question, FileQuestion::Asking { .. });
        if answer.ok || about_files {
            return false;
        }
        if im.refused.contains(&answer.id) {
            return true;
        }
        let said = terminal_words(answer.message);
        self.refused(answer.id, format!("the terminal refused it ({said})"))
    }

    /// The terminal refused kitty image `id`: the current view's block
    /// drawing holding it, or its picture, whose pixels went through the
    /// terminal, fails with `reason` (see [`BlockDrawings::refused`]). A
    /// picture ready says why in its place, said once (see
    /// [`App::say_image_failure`]), and is not drawn again while it is
    /// wanted as it is; a picture kept on screen while another zoom is
    /// drawn goes, the zoom asked laid out from now on, and why is said.
    /// The tiles the terminal holds of it are deleted with the next frame.
    /// Says whether one failed.
    fn refused(&mut self, id: u32, reason: String) -> bool {
        let current = self.current;
        let im = &mut self.images;
        let fv = &mut self.files[current];
        if let Some(drawings) = fv.block_drawings_mut() {
            let ids = drawings.ids().find(|ids| ids.contains(&id));
            if let Some(ids) = ids
                && drawings.refused(id, &reason, &mut im.deletes)
            {
                im.refused = ids;
                self.dirty = true;
                return true;
            }
        }
        let Some((held, ids)) = fv.image.sent_directly(id) else {
            return false;
        };
        im.refused = ids;
        self.dirty = true;
        match held {
            Held::Ready => fv.image.fail_ready(reason, &mut im.deletes),
            Held::Kept => {
                // The rows a glide or a flash was set on belong to the size
                // it showed at.
                self.finish_scroll();
                self.cancel_pulse();
                let FileView {
                    image: st, name, ..
                } = &mut self.files[current];
                let shown = st.drop_kept(&mut self.images.deletes);
                let asked = st.zoom();
                if st.said.as_ref() != Some(&reason) {
                    let said = format!("Can't show {name}: {reason}");
                    st.said = Some(reason);
                    self.error(said);
                }
                if let Some(shown) = shown {
                    self.refit_zoom(shown, asked);
                }
            }
        }
        true
    }

    /// Takes in the terminal's answer about the blank picture asked to hold
    /// (see [`App::ask_the_store`]), when `reply` is one; says whether it
    /// was. It is no answer about a file or a picture.
    fn on_store_reply(&mut self, reply: &Reply) -> bool {
        let Reply::KittyGraphics(payload) = reply else {
            return false;
        };
        let Some(answer) = kitty_reply(payload) else {
            return false;
        };
        if self.images.store_test() != Some(answer.id) {
            return false;
        }
        self.store_answered(answer.id, Some(answer.ok));
        true
    }

    /// What the terminal answered about the blank picture `test`: that it
    /// holds it (`Some(true)`), not (`Some(false)`), or nothing in time
    /// (`None`). Holding it, it holds that much; and as it may have dropped
    /// what few sent before to make room, what shows is sent again, and a
    /// picture that had no room is tried again. Else it holds the small
    /// store. Answered in time or not, the blank picture leaves the
    /// terminal with the next frame; the drawings waiting for the answer
    /// are drawn, or say they have no room, from the next frame on; and
    /// the zoom key waiting for it goes on, from the zoom asked, while its
    /// file shows and the keys still zoom there (a book's cover may have
    /// been scrolled away meanwhile). A yes that comes later raises what
    /// it holds all the same, sends again what shows and tries again what
    /// had no room; the zoom given up on stays so.
    fn store_answered(&mut self, test: u32, holds: Option<bool>) {
        let im = &mut self.images;
        let held = im.store_query_bytes().max(im.small_store);
        let waiting = match im.store {
            Store::Asking { file, waiting, .. } => {
                im.delete_store_test(test);
                waiting.filter(|_| file == self.current)
            }
            Store::Unasked | Store::Known { .. } => None,
        };
        im.store = match (holds, im.store) {
            (Some(true), _) => Store::Known {
                bytes: held,
                late: None,
            },
            (Some(false), Store::Known { bytes, .. }) => {
                Store::Known { bytes, late: None }
            }
            (Some(false), _) => Store::Known {
                bytes: im.small_store,
                late: None,
            },
            (None, _) => Store::Known {
                bytes: im.small_store,
                late: Some(test),
            },
        };
        if holds == Some(true) {
            self.resend_image();
            self.files[self.current].image.wanted_with_room();
        }
        self.dirty = true;
        if let Some((step, count)) = waiting
            && self.picture_keys()
        {
            self.zoom(step, count);
        }
    }

    /// Takes in the terminal's answer to the file question: an `OK` about
    /// its picture, with the test file gone (read and deleted, as asked),
    /// sends pictures through files from then on. Anything else ends it
    /// with pictures sent through the terminal for the session: an error,
    /// an `OK` that left the file (a terminal that reads files but keeps
    /// them would fill the directory), or the device attributes, asked
    /// after it and answered in order, coming first. A late answer changes
    /// nothing. Any error answered about a picture sent from a file (its
    /// file left to the terminal), the first or any after it, sends
    /// pictures through the terminal for the rest of the session, and the
    /// picture it names is drawn again (see [`App::redraw_directly`]): an
    /// error about an image the current view holds (one whose pixels went
    /// through the terminal failed before it got here, see
    /// [`App::on_refusal`]), or, while pictures go through files, about one
    /// it no longer holds. Any other changes nothing.
    fn on_files_reply(&mut self, reply: &Reply) {
        let im = &mut self.images;
        let Some(files) = &im.files else {
            return;
        };
        let asking = match &im.file_question {
            FileQuestion::Asking { test, .. } => Some(test.path()),
            FileQuestion::NotAsked | FileQuestion::Over => None,
        };
        match reply {
            Reply::KittyGraphics(payload) => {
                let Some(answer) = kitty_reply(payload) else {
                    return;
                };
                if let Some(test) =
                    asking.filter(|_| answer.id == KITTY_FILE_QUERY_ID)
                {
                    let gone = matches!(
                        std::fs::symlink_metadata(test),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound
                    );
                    im.file_question_over(answer.ok && gone);
                } else if !answer.ok {
                    let files = files.clone();
                    // Every error counts, those that come after the first
                    // too: each names a picture the terminal never loaded.
                    if files.sending() == Sending::Files
                        || self.holds_image(answer.id)
                    {
                        files.direct();
                        self.redraw_directly(answer.id);
                    }
                }
            }
            Reply::DeviceAttributes(_) if asking.is_some() => {
                im.file_question_over(false)
            }
            _ => {}
        }
    }

    /// What WezTerm's name decides, whenever it comes and whatever it
    /// answered kitty: it says yes to kitty's query without drawing its
    /// placeholders, and draws iTerm2's pictures (not inside tmux, see
    /// [`Images::drawing`]).
    fn name_decided(&mut self) {
        let im = &mut self.images;
        if !im
            .name
            .as_deref()
            .is_some_and(|n| n.starts_with("WezTerm "))
        {
            return;
        }
        let decided = Detect::Known(Some(Protocol::Iterm2));
        if im.detect != decided {
            im.detect = decided;
            self.dirty = true;
        }
    }

    /// What kitty's yes decides: kitty placeholders, unless the terminal
    /// named itself as one known to say yes without drawing them (see
    /// [`says_yes_without_placeholders`]); then its name or the attributes
    /// decide.
    fn kitty_decided(&mut self) {
        let im = &mut self.images;
        let refused = im
            .name
            .as_deref()
            .is_some_and(says_yes_without_placeholders);
        if !im.kitty_ok || refused {
            return;
        }
        let decided = Detect::Known(Some(Protocol::Kitty));
        if im.detect != decided {
            im.detect = decided;
            self.dirty = true;
        }
    }

    /// Asks the terminal how it draws images (see [`App::take_probe`]);
    /// images wait, blank, for the answer.
    fn ask_the_terminal(&mut self) {
        let until = self.anim.now() + ANSWER_WAIT;
        let im = &mut self.images;
        let cell_size = im.told_cell_px.is_none();
        if cell_size {
            im.cell_question = CellQuestion::Asking { until };
        }
        // Whether it reads pictures from files, should it draw kitty's.
        let files = im.file_question_for(until);
        let seqs = [
            Some(XTVERSION_QUERY),
            Some(kitty_query()),
            cell_size.then_some(CELL_SIZE_QUERY),
            files.as_deref(),
            Some(DEVICE_ATTRIBUTES_QUERY),
        ];
        let question = im.passed_on(seqs.into_iter().flatten());
        im.ask(question);
        im.asked = true;
        im.detect = Detect::Asking { until };
        im.owed = Some((LastAnswer::DeviceAttributes, until));
    }

    /// Asks a terminal known to draw kitty's pictures whether it reads them
    /// from files (see [`Images::file_question_for`]), then its device
    /// attributes, which it answers after, so silence is known in order.
    fn ask_about_files(&mut self) {
        let until = self.anim.now() + ANSWER_WAIT;
        let im = &mut self.images;
        let Some(files) = im.file_question_for(until) else {
            return;
        };
        let question = im.passed_on([&files[..], DEVICE_ATTRIBUTES_QUERY]);
        im.ask(question);
        im.owed = Some((LastAnswer::DeviceAttributes, until));
    }

    /// Asks the terminal its cell size alone, for sixel pictures, which
    /// wait for it, blank.
    fn ask_cell_size(&mut self) {
        let until = self.anim.now() + ANSWER_WAIT;
        let im = &mut self.images;
        im.ask(CELL_SIZE_QUERY.to_vec());
        im.cell_question = CellQuestion::Asking { until };
        im.owed = Some((LastAnswer::CellSize, until));
    }

    /// Tells the size of a cell in pixels, when the terminal tells it;
    /// images are sized by it, by [`FALLBACK_CELL_PX`] when it doesn't
    /// (but sixel, which waits for the terminal to answer it when asked).
    pub fn set_cell_px(&mut self, cell_px: Option<(u16, u16)>) {
        self.images.told_cell_px = cell_px;
        self.image_sizes_changed();
    }

    /// Tells where the display's pixels per point come from (on the
    /// machine whose display shows the terminal); images are shown that
    /// many times their size in pixels, as a browser shows them. Until it is
    /// known, the scale is guessed from the cell size.
    pub fn set_display_scale(&mut self, scale: DisplayScale) {
        self.images.display = scale;
        self.image_sizes_changed();
    }

    /// The cell size or the scale may have changed: images are laid out
    /// anew when they did. A cell size the terminal answered stands while
    /// the window does not tell one.
    fn image_sizes_changed(&mut self) {
        let im = &mut self.images;
        let told = im.told_cell_px.or(im.answered_cell_px);
        let cell_px = told.unwrap_or(FALLBACK_CELL_PX);
        let scale = image_scale(im.display.known(), told);
        if (cell_px, scale) != (im.cell_px, im.scale) {
            (im.cell_px, im.scale) = (cell_px, scale);
            self.dirty = true;
            self.redraw = true;
        }
    }

    /// Before the current file is laid out, when it is a picture or pages:
    /// the display's scale being asked on another thread is waited for, or
    /// one waiting for an image is asked now. Text, and a PDF still opening,
    /// wait for nothing and ask nothing.
    pub(super) fn settle_display_scale(&mut self) {
        let display = &self.images.display;
        let unknown = matches!(
            display,
            DisplayScale::Asking(_) | DisplayScale::OnFirstImage(_)
        );
        let fv = self.file();
        let pictures = fv.paged.is_some() || fv.pictures.is_some();
        if !unknown || !(pictures || self.current_is_image()) {
            return;
        }
        let scale = match std::mem::replace(
            &mut self.images.display,
            DisplayScale::Known(None),
        ) {
            DisplayScale::Asking(handle) => handle.join().ok().flatten(),
            DisplayScale::OnFirstImage(ask) => ask(),
            DisplayScale::Known(scale) => scale,
        };
        self.images.display = DisplayScale::Known(scale);
        self.image_sizes_changed();
    }

    /// How many times its size in pixels the current file's picture is
    /// shown, laid out `width` columns wide: the display's scale; but sixel
    /// paints the drawing as it is, so it shows a picture at the largest
    /// scale down from that whose drawing fits the memory a drawing may
    /// take ([`ImageSource::draws_smoothly`]), at its own size when none
    /// does.
    pub(super) fn picture_scale(&mut self, width: u16) -> u8 {
        let scale = self.images.scale;
        if self.images.drawing() != Drawing::Sixel || !self.current_is_image()
        {
            return scale;
        }
        let Some(image) = picture_block(&*self.file().doc) else {
            return scale;
        };
        let cell_px = self.images.cell_px;
        (2..=scale)
            .rev()
            .find(|&scale| {
                let fit =
                    image_fit(image.source.size_px(), cell_px, width, scale);
                image.source.draws_smoothly(fit.shown)
            })
            .unwrap_or(1)
    }

    /// Whether the current file is an image document (its first block is
    /// one), looked at once per document.
    pub(super) fn current_is_image(&mut self) -> bool {
        self.current_picture_px().is_some()
    }

    /// The size in pixels of the current file's picture when it is an
    /// image document (its first block is one), looked at once per
    /// document.
    pub(super) fn current_picture_px(&mut self) -> Option<(u32, u32)> {
        let fv = &mut self.files[self.current];
        let doc = &fv.doc;
        *fv.image.picture_px.get_or_insert_with(|| {
            Some(picture_block(&**doc)?.source.size_px())
        })
    }

    /// Whether the current file's picture is drawn, or on its way to be:
    /// the terminal draws pictures, and this one did not fail.
    pub(super) fn picture_is_drawn(&self) -> bool {
        let st = &self.file().image;
        self.images.drawing().protocol().is_some()
            && (!matches!(st.outcome, Outcome::Failed(_))
                || st.kept.is_some())
    }

    /// Whether the current file's picture on screen shows at once as `fit`
    /// says, the zoom asked: kitty draws it, it is one kitty image showing
    /// still, `fit` is one image too, and the terminal's fit of the pixels
    /// it holds into `fit`'s cells lands the picture within a cell of where
    /// `fit` draws it, so a placement made anew shows it there.
    pub(super) fn re_places(&self, fit: ImageFit) -> bool {
        self.images.drawing() == Drawing::Kitty
            && self.file().image.can_re_place(&fit)
    }

    /// `place`, for an image document whose picture isn't drawn (the
    /// terminal draws none, or the picture failed) and is taller than the
    /// text rows: the picture laid out in cells just tall enough for all of
    /// it to fit them, shown from its top, without the scrollbar. Its place
    /// says why it isn't drawn in the middle of the screen, and nothing
    /// scrolls: a reader would only move blank rows, and the terminal's
    /// progress bar would follow them. While the terminal is asked, it is
    /// held too: the answer can then only let it grow from its top, never
    /// take a reader who moved meanwhile back up. It keeps the columns it
    /// is drawn in, the scrollbar's left empty, so a picture that failed is
    /// not decoded again for being held, and one that turns out to be drawn
    /// takes its full height where its place was. Text, and a picture that
    /// is drawn or on its way, keep `place` as it is.
    pub(super) fn hold_picture(&mut self, mut place: Placement) -> Placement {
        let height = place.area.height;
        if height == 0 || self.picture_is_drawn() {
            return place;
        }
        let Some(size) = self.current_picture_px() else {
            return place;
        };
        let LayoutOpts {
            width,
            cell_px,
            image_scale,
            image_zoom,
            ..
        } = place.opts;
        let shown = zoomed_fit(size, cell_px, width, image_scale, image_zoom)
            .shown
            .1;
        // The least cell height at which its rows fit the screen. Every
        // format's limits keep it within what a cell size can say.
        let tall = shown.div_ceil(u32::from(height));
        if tall <= u32::from(cell_px.1) {
            return place;
        }
        place.opts.cell_px.1 = u16::try_from(tall).unwrap_or(u16::MAX);
        place.scrollbar = false;
        let (v, mut p) = self.file_mut().parts(place.opts);
        v.to_top(&mut p);
        place
    }

    /// Whether `opts` lay the current file's picture out held to one
    /// screen (see [`App::hold_picture`]): in cells taller than the
    /// terminal's.
    fn holds_picture(&self, opts: &LayoutOpts) -> bool {
        opts.cell_px.1 > self.images.cell_px.1
    }

    /// The decode the last frame asked for, once: the runtime runs it on a
    /// worker and hands its result back as an event.
    pub fn take_decode(&mut self) -> Option<DecodeJob> {
        self.images.job.take()
    }

    /// The last frame never reached the terminal (its write failed): the
    /// files it handed over are deleted, as the terminal never read them,
    /// and the current view's pictures are sent again with the next frame.
    pub fn frame_lost(&mut self) {
        for path in self.images.handed.drain(..) {
            let _ = std::fs::remove_file(path);
        }
        self.resend_image();
        self.dirty = true;
    }

    /// The bytes that delete the images the terminal holds, for quitting
    /// or handing the terminal to the shell: every one (its frames with
    /// it), or with `keep_shown` all but the one whose cells the last frame
    /// drew (left on the screen with the last page), whose frames, when
    /// they play, stop on the last one. After this, those deleted no longer
    /// count as sent.
    pub fn take_image_cleanup(&mut self, keep_shown: bool) -> Vec<u8> {
        self.gather_stale_deletes();
        // The blank picture the terminal was asked to hold, should it hold
        // it still.
        if let Store::Asking { test, .. } = self.images.store {
            self.images.delete_store_test(test);
        }
        let Images {
            deletes, on_screen, ..
        } = &mut self.images;
        let kept: &[Range<u32>] = if keep_shown { on_screen } else { &[] };
        let stays = |ids: &Range<u32>| kept.contains(ids);
        let mut out = Vec::new();
        // A deletion kept back is written with the next frame, should
        // there be one (the shell had the terminal a while).
        deletes.retain(|(ids, bytes)| {
            if !stays(ids) {
                out.extend_from_slice(bytes);
            }
            stays(ids)
        });
        for fv in &mut self.files {
            for (image, sent) in
                fv.block_drawings_mut().into_iter().flat_map(|d| d.ready())
            {
                if let Some(k) =
                    image.kitty().filter(|k| *sent && !stays(&k.ids))
                {
                    out.extend_from_slice(&k.delete);
                    *sent = false;
                }
            }
            for (image, sent, moving) in fv.image.held() {
                let Some(k) = image.kitty().filter(|_| *sent) else {
                    continue;
                };
                if !stays(&k.ids) {
                    out.extend_from_slice(&k.delete);
                    *sent = false;
                } else if let Moving::Plays {
                    animation,
                    sent: true,
                } = moving
                    && let Animated::Kitty { stop, .. } = &*animation.0
                {
                    out.extend_from_slice(stop);
                }
            }
        }
        out
    }

    /// The current file is left for file `to`: its image leaves the
    /// terminal with the next frame (its frames with it), and is sent again
    /// when the file is shown again. A picture kept on screen while another
    /// size is drawn goes: the file shows the size asked when it is shown
    /// again. Pictures stay prepared for these two files only, so going
    /// back is at once; every other file's is dropped, and decoded again
    /// when it is shown. A decode asked for the file left and not started
    /// is dropped too, and a failure is forgotten, to be tried again when
    /// the file is shown again.
    pub(super) fn leave_image(&mut self, to: usize) {
        let left = self.current;
        let im = &mut self.images;
        for (i, fv) in self.files.iter_mut().enumerate() {
            if i != left && i != to {
                let mut forget = |view: &mut FileView| {
                    view.image.forget(&mut im.deletes);
                    if let Some(drawings) = view.block_drawings_mut() {
                        drawings.forget(&mut im.deletes);
                    }
                };
                forget(fv);
                fv.each_aside_mut(&mut forget);
            }
        }
        self.set_image_aside();
    }

    /// The current view's image leaves the screen, as [`App::leave_image`]
    /// says, and stays prepared for when the view shows again: what a file
    /// switch does to the file left, and a view switch to the view left.
    pub(super) fn set_image_aside(&mut self) {
        // A mark's view is landed on only while its picture shows.
        self.files[self.current].image.landing = None;
        self.show_zoom_asked();
        self.gather_stale_deletes();
        let left = self.current;
        let im = &mut self.images;
        if im.job.as_ref().is_some_and(|job| job.file == left) {
            im.job = None;
            im.running = None;
        }
        if let Some(drawings) = self.files[left].block_drawings_mut() {
            drawings.set_aside(&mut im.deletes);
        }
        let st = &mut self.files[left].image;
        // The pixels kept go with the view: they are decoded again when it
        // is drawn at another size. Its picture is sent anew when the view
        // shows again, at its own size.
        st.decoded = None;
        st.place_back = None;
        if let Outcome::Failed(_) = st.outcome {
            st.forget(&mut im.deletes);
            return;
        }
        let Outcome::Ready {
            image,
            sent,
            moving,
        } = &mut st.outcome
        else {
            return;
        };
        if let Some(k) = image.kitty()
            && *sent
        {
            im.deletes.push((k.ids.clone(), Arc::clone(&k.delete)));
            *sent = false;
        }
        // Files written for a send that won't come now go: new ones are
        // written when it shows again.
        image.drop_unsent_files();
        // One picture's frames are held at a time: they are read again
        // when the file is shown again, and a reading of them stops.
        if matches!(moving, Moving::Plays { .. } | Moving::Reading) {
            *moving = Moving::Unasked;
            st.cancel.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// The terminal was the shell's for a while: the current file's images
    /// (the one ready, one kept on screen while another size is drawn) were
    /// deleted for it, or the terminal may have dropped them since, so they
    /// are sent again with the next frame (their frames after them).
    pub(super) fn resend_image(&mut self) {
        let fv = &mut self.files[self.current];
        for (_, sent, _) in fv.image.held() {
            *sent = false;
        }
        for (_, sent) in
            fv.block_drawings_mut().into_iter().flat_map(|d| d.ready())
        {
            *sent = false;
        }
    }

    /// Whether moves land at once: in an image document whose picture is
    /// drawn over the cells, each step of a glide would draw the rows it
    /// brings in (a sixel picture all of its rows), and a page brings in
    /// all of them.
    pub(super) fn moves_land_at_once(&mut self) -> bool {
        matches!(self.images.drawing(), Drawing::Iterm2 | Drawing::Sixel)
            && (self.file().paged.is_some()
                || (self.file().pictures.is_some()
                    && !self.images.showing.is_empty())
                || self.current_is_image())
    }

    /// Numbers images from `id` on (1 unless told): a run starts where an
    /// earlier run's images, left on the screen, are unlikely to be.
    pub fn start_image_ids_at(&mut self, id: u32) {
        self.images.next_id = id;
    }

    /// What the status row says in place of the lines: the image's format
    /// and size, how many frames it plays when it moves, its zoom when it
    /// is not the size it opened at, and what shows it, once that is known.
    pub(super) fn image_detail(&self, rows: &ImageRows) -> String {
        let mut about = about(&rows.image);
        if let Some(frames) = self.frames_said() {
            about = format!("{about} · {frames}");
        }
        if let ImageZoom::Percent(percent) = self.file().image.zoom() {
            about = format!("{about} · {percent}%");
        }
        match self.images.drawing() {
            Drawing::Waiting => about,
            drawing => {
                let shown_by =
                    drawing.protocol().map_or("no graphics", Protocol::name);
                format!("{about} · {shown_by}")
            }
        }
    }

    /// What is said of the frames of the current file's picture on screen,
    /// once they are read: how many it plays, or that they are too many to
    /// play.
    fn frames_said(&self) -> Option<String> {
        let (_, moving) = self.file().image.shown()?;
        moving.said()
    }

    /// The info box's rows for an image document: what the image is
    /// (`PNG, 1920×1080 px`, then `12 frames` when it moves), what draws it
    /// (`kitty`, `iTerm2`, `sixel`, `none`) and its zoom; for a picture
    /// coming through a stream, that it is on its way, or that it can't be
    /// shown and why. `None` for any other document.
    pub(super) fn image_info(
        &mut self,
    ) -> Option<Vec<(&'static str, String)>> {
        if !self.current_is_image() {
            let stream = self.file().stream.as_ref()?;
            let what = stream.picture_called();
            if stream.awaits_picture() {
                return Some(vec![(what, stream.awaited_said().to_owned())]);
            }
            let reason = stream.unshown()?;
            return Some(vec![
                (what, "can't be shown".to_owned()),
                ("Reason", reason.to_owned()),
            ]);
        }
        let source = picture_block(&*self.file().doc)?.source;
        let mut image =
            format!("{}, {}", source.format(), size_said(&*source));
        if let Some(frames) = self.frames_said() {
            image = format!("{image}, {frames}");
        }
        let graphics = self.graphics_said().to_owned();
        let mut rows = vec![("Image", image), ("Graphics", graphics)];
        rows.extend(self.zoom_said().map(|zoom| ("Zoom", zoom)));
        Some(rows)
    }

    /// What `=` says draws pictures: the protocol, `none`, or `asking…`
    /// while the terminal is asked.
    pub(super) fn graphics_said(&self) -> &'static str {
        match self.images.drawing() {
            Drawing::Waiting => "asking…",
            drawing => drawing.protocol().map_or("none", Protocol::name),
        }
    }

    /// Draws the current file's image into the rows the text pass left
    /// blank (`None`: the frame shows no image), in the text area `text`
    /// laid out as `opts` say. A picture wider than the text shows from the
    /// column it is panned to (the file's sideways scroll, kept within its
    /// edges here). The first image drawn asks the
    /// terminal how it draws them, if that is to be asked. An image not yet
    /// decoded for the size asked is asked for; while it is drawn, a
    /// picture kept on screen at another size shows (see
    /// [`App::fit_asked`]). A picture over the cells (iTerm2's, sixel)
    /// leaves them blank, to be drawn over them (see
    /// [`App::add_graphics`]). A picture held to one screen (see
    /// [`App::hold_picture`]), and one that came through a stream and can't
    /// be shown, say why in the middle of the text area.
    pub(super) fn draw_image_rows(
        &mut self,
        f: &mut Frame,
        text: Rect,
        opts: &LayoutOpts,
        rows: &[ImageRows],
    ) {
        self.images.on_screen.clear();
        self.images.handed.clear();
        self.images.showing.clear();
        if rows.is_empty() {
            let fv = self.file();
            let unshown = (fv.stream.as_ref()).and_then(|stream| {
                Some((stream.picture_called(), stream.unshown()?))
            });
            let failed = (fv.opening_failed.as_ref())
                .map(|(called, reason)| (*called, reason.as_str()));
            if let Some((called, reason)) = unshown.or(failed) {
                // A book is told as one.
                let what = if BookKind::no_editor_shows(called) {
                    "book"
                } else {
                    "image"
                };
                draw_unshown(f, text, what, &fv.name, reason);
            }
            return;
        }
        if self.file().paged.is_some() {
            self.draw_page_rows(f, text, opts, rows);
            return;
        }
        if self.file().pictures.is_some() {
            self.draw_picture_rows(f, text, opts, rows);
            return;
        }
        let rows = &rows[0];
        // A picture held to one screen says why it isn't drawn in the
        // middle of the screen, below its last row too.
        let held = self.holds_picture(opts).then(|| ImageRows {
            y: text.y,
            first: 0,
            count: text.height,
            ..rows.clone()
        });
        let rows = held.as_ref().unwrap_or(rows);
        self.ask_about_images();
        let size = rows.image.source.size_px();
        let fit = zoomed_fit(
            size,
            self.images.cell_px,
            opts.width,
            opts.image_scale,
            opts.image_zoom,
        );
        // It pans no further than its edges: a resize may have left less
        // of it past the text's width. Text frames never get here.
        let most = self.pan_room(fit, opts.width);
        let fv = self.file_mut();
        fv.hscroll = fv.hscroll.min(most);
        let pan = fv.hscroll;
        let drawing = self.images.drawing();
        let asked = self.fit_asked(rows, fit, drawing.protocol());
        let Some(protocol) = drawing.protocol() else {
            let about = about(&rows.image);
            let look = match drawing {
                Drawing::Not(why) => ImageLook::Note {
                    name: &self.file().name,
                    about: &about,
                    why,
                },
                Drawing::Kitty
                | Drawing::Iterm2
                | Drawing::Sixel
                | Drawing::Waiting => ImageLook::Blank,
            };
            draw_image(f, text, rows, fit, pan, &look);
            return;
        };
        self.want_decode(rows, asked, protocol, text);
        self.ready_to_send(&rows.image, fit);
        self.say_image_failure();
        self.send_kept(f);
        let file = self.current;
        let FileView {
            image: st, name, ..
        } = &mut self.files[file];
        let im = &mut self.images;
        // Waiting for its files to be written anew: blank until they are.
        let can_show = st.shown_can_show();
        let look = match (&mut st.kept, &st.outcome) {
            (Some(kept), _) => {
                let Kept {
                    image,
                    sent,
                    placed,
                    ..
                } = &mut **kept;
                match image.kitty() {
                    Some(k) if can_show => {
                        im.on_screen.push(k.ids.clone());
                        // Placed anew while laid out at the zoom asked.
                        let over = (fit.cols, fit.rows);
                        place_kitty(k, placed, over, *sent, &mut im.places)
                    }
                    Some(_) | None => ImageLook::Blank,
                }
            }
            (None, Outcome::Ready { image, .. }) => match image.kitty() {
                Some(k) if can_show => {
                    im.on_screen.push(k.ids.clone());
                    // Taken back from a placement made anew.
                    im.places.extend(st.place_back.take());
                    ImageLook::Kitty(&k.kitty)
                }
                Some(_) | None => ImageLook::Blank,
            },
            (None, Outcome::Failed(reason)) => ImageLook::Failed {
                name: name.as_str(),
                reason,
            },
            (None, Outcome::Pending) => ImageLook::Blank,
        };
        let area = draw_image(f, text, rows, fit, pan, &look);
        let fv = &self.files[file];
        if let Some((image, moving)) = fv.image.shown()
            && let Some(picture) = image.picture()
        {
            let playing = match moving {
                Moving::Plays { animation, .. } => match &*animation.0 {
                    Animated::File { id, slicer, .. } => {
                        Some((*id, Arc::clone(slicer)))
                    }
                    Animated::Kitty { .. } | Animated::TooLarge { .. } => {
                        None
                    }
                },
                Moving::Unasked
                | Moving::Reading
                | Moving::TooLarge { .. }
                | Moving::Still => None,
            };
            self.images.showing.push(Showing {
                picture: Picture {
                    id: picture.id,
                    area,
                    first_row: rows.first,
                    first_col: u16::try_from(pan).unwrap_or(u16::MAX),
                    parts: Vec::new(),
                    layer: picture.layer,
                    slicer: Arc::clone(&picture.slicer),
                },
                cells: picture.cells,
                playing,
                words: Vec::new(),
            });
        }
    }

    /// Asks the terminal how it draws images, the first time an image shows
    /// and that is to be asked; or its cell size alone, for sixel; or, when
    /// it is known to draw kitty's, whether it reads them from files.
    pub(super) fn ask_about_images(&mut self) {
        let im = &self.images;
        if im.detect == Detect::Ask {
            self.ask_the_terminal();
        } else if im.cell_size_wanted() {
            self.ask_cell_size();
        } else if im.files.is_some()
            && im.detect == Detect::Known(Some(Protocol::Kitty))
        {
            self.ask_about_files();
        }
    }

    /// The deletions of images of documents read anew, every view's (a view
    /// set aside too), join those the next frame or quitting writes: the
    /// terminal holds none of them once few is gone.
    fn gather_stale_deletes(&mut self) {
        let deletes = &mut self.images.deletes;
        for fv in &mut self.files {
            deletes.append(&mut fv.image.stale);
            fv.each_aside_mut(&mut |aside| {
                deletes.append(&mut aside.image.stale)
            });
        }
    }

    /// The kitty ids every image takes, held, kept or on its way: every
    /// file's picture and pages, those of views set aside too.
    pub(super) fn ids_in_use(&self) -> Vec<Range<u32>> {
        let mut in_use = Vec::new();
        let mut held = |fv: &FileView| {
            in_use.extend(fv.image.ids());
            in_use.extend(
                fv.block_drawings().into_iter().flat_map(|d| d.ids()),
            );
        };
        for fv in &self.files {
            held(fv);
            fv.each_aside(&mut held);
        }
        // The blank picture the terminal was asked to hold, while its answer
        // may still come; the image it refused last.
        in_use.extend(self.images.store_test().map(|id| id..id + 1));
        in_use.push(self.images.refused.clone());
        in_use
    }

    /// Where and how large the current file's picture is to be drawn, laid
    /// out as `fit` at the zoom shown and drawn through `protocol`: as
    /// `fit`, but while a picture is kept on screen and another zoom is
    /// drawn, as that zoom shows it. The picture kept stays only while it
    /// is what the screen wants at its zoom (the same picture, protocol,
    /// cell size and box), or, placed anew at the zoom asked, while it is
    /// the same picture through the same protocol in cells of the same
    /// size, and placed anew over `fit`'s cells it lands where `fit` draws
    /// it (see [`Wanted::lands`]); otherwise it goes (see
    /// [`App::show_zoom_asked`]), and the zoom asked is laid out from the
    /// next frame on.
    fn fit_asked(
        &mut self,
        rows: &ImageRows,
        fit: ImageFit,
        protocol: Option<Protocol>,
    ) -> ImageFit {
        let st = &self.files[self.current].image;
        let Some(kept) = &st.kept else {
            return fit;
        };
        let cell_px = self.images.cell_px;
        let stays = protocol.is_some_and(|p| {
            let now = Wanted::new(p, rows, fit, cell_px);
            if st.kept_re_placed() {
                kept.wanted.same_picture(&now) && kept.wanted.lands(&fit)
            } else {
                kept.wanted == now
            }
        });
        if !stays {
            self.show_zoom_asked();
        }
        let zoom = self.file().image.zoom();
        self.fit_at(zoom).unwrap_or(fit)
    }

    /// The picture kept on screen while the zoom asked was drawn goes, if
    /// there is one (a kitty image the terminal holds is deleted with the
    /// next frame): the zoom asked is laid out from now on, the view
    /// keeping the middle of what showed where it was (see
    /// [`App::refit_zoom`]). For a document's pages, the pages kept on
    /// screen give way the same way to the zoom asked (see
    /// [`App::refit_pages`]); the next frame plans them no more, so they
    /// are deleted with it. A book's cover gives way the same way (see
    /// [`App::show_cover_zoom`]).
    pub(super) fn show_zoom_asked(&mut self) {
        if self.file().cover.is_some() {
            if self.file().image.asks_zoom() {
                self.finish_scroll();
                self.cancel_pulse();
                self.show_cover_zoom();
                self.redraw = true;
            }
            return;
        }
        if self.file().paged.is_some() {
            if !self.file().image.asks_zoom() {
                return;
            }
            self.finish_scroll();
            self.cancel_pulse();
            let st = &mut self.files[self.current].image;
            let (shown, asked) = (st.layout_zoom(), st.zoom());
            let landing = st.landing.take();
            self.refit_pages(shown, asked);
            self.files[self.current].image.set_zoom(asked);
            // A page mark gone to meanwhile shows on top, not the middle.
            if let Some(Spot::Page { place, .. }) = landing {
                self.show_on_page(place);
            }
            self.redraw = true;
            return;
        }
        let Some(kept) = &self.file().image.kept else {
            return;
        };
        let failed = kept.failed;
        // The rows a glide or a flash was set on belong to the old size.
        self.finish_scroll();
        self.cancel_pulse();
        let st = &mut self.files[self.current].image;
        if failed {
            // The zoom asked can't be drawn, and its place would only say
            // why: the picture goes back to the last zoom it was drawn at,
            // where nothing is landed on.
            let shown = st.layout_zoom();
            st.landing = None;
            st.take_back();
            let back = st.layout_zoom();
            self.refit_zoom(shown, back);
            return;
        }
        let (shown, asked) =
            (st.drop_kept(&mut self.images.deletes), st.zoom());
        if let Some(shown) = shown {
            self.refit_zoom(shown, asked);
        }
    }

    /// Before a frame of a picture placed anew whose drawing at the zoom
    /// asked failed: when it can no longer show placed anew (another
    /// picture, protocol or cell size, or a size its placement can't show
    /// where the zoom asked draws it), it goes back to the last zoom it was
    /// drawn at, laid out at that from this frame on.
    pub(super) fn settle_failed_zoom(&mut self) {
        let protocol = self.images.drawing().protocol();
        let cell_px = self.images.cell_px;
        let zoom = self.file().image.zoom();
        let fit = self.fit_at(zoom);
        let picture = picture_block(&*self.file().doc);
        let Some(kept) = &self.file().image.kept else {
            return;
        };
        let w = &kept.wanted;
        let stays = Some(w.protocol) == protocol
            && w.cell_px == cell_px
            && picture.is_some_and(|image| image == w.image)
            && fit.is_some_and(|fit| w.lands(&fit));
        if !stays {
            self.show_zoom_asked();
        }
    }

    /// The current file's picture can't be drawn at the zoom asked, for
    /// `reason`: a picture kept on screen at another zoom shows on, that
    /// zoom asked again, and the reason is said; with none, its place says
    /// why. One placed anew at the zoom asked stays as the terminal fits
    /// it there, the zoom asked stays, and the reason is said once: that
    /// size is not drawn again (it goes back to the last zoom drawn once it
    /// can't stay so, see [`App::show_zoom_asked`]). One placed anew at
    /// another zoom stays there, that zoom asked again, drawn next.
    fn picture_failed(&mut self, reason: String) {
        let st = &mut self.files[self.current].image;
        // A mark gone to at the zoom asked lands nowhere.
        st.landing = None;
        let asked = st.zoom();
        let shown = st.layout_zoom();
        if let Some(kept) = st.kept.as_mut().filter(|kept| kept.anew) {
            let said = if shown == asked {
                kept.failed = true;
                st.said = Some(reason.clone());
                st.outcome = Outcome::Failed(reason.clone());
                match self.zoom_percent(asked) {
                    Some(percent) => {
                        format!(
                            "Can't draw a sharper picture \
                             at {percent}%: {reason}"
                        )
                    }
                    None => format!("Can't draw a sharper picture: {reason}"),
                }
            } else {
                st.zoom = shown;
                match self.zoom_percent(asked) {
                    Some(percent) => {
                        format!("Can't zoom to {percent}%: {reason}")
                    }
                    None => format!("Can't zoom: {reason}"),
                }
            };
            self.error(said);
            return;
        }
        if !st.take_back() {
            st.outcome = Outcome::Failed(reason);
            return;
        }
        let said = match self.zoom_percent(asked) {
            Some(percent) => format!("Can't zoom to {percent}%: {reason}"),
            None => format!("Can't zoom: {reason}"),
        };
        self.error(said);
    }

    /// The current file's image is to be shown as `fit` says, through
    /// `protocol`: a change starts a new generation (a kitty image sent for
    /// the old one is deleted, its frames' reading told to stop), and one
    /// not decoded yet is asked for, unless a decode is on its way. Once
    /// it is ready, its frames are asked for, where they can play and no
    /// other picture's are being read.
    fn want_decode(
        &mut self,
        rows: &ImageRows,
        fit: ImageFit,
        protocol: Protocol,
        text: Rect,
    ) {
        let wanted = Wanted::new(protocol, rows, fit, self.images.cell_px);
        let file = self.current;
        let st = &mut self.files[file].image;
        if st.wanted.as_ref() != Some(&wanted) {
            st.generation = new_generation();
            st.wanted = Some(wanted);
            st.cancel.fetch_add(1, Ordering::SeqCst);
            st.place_back = None;
            if let Outcome::Ready {
                image, sent: true, ..
            } = std::mem::take(&mut st.outcome)
                && let Some(k) = image.kitty()
            {
                let delete = Arc::clone(&k.delete);
                self.images.deletes.push((k.ids.clone(), delete));
            }
        }
        // A picture whose files are being written anew is sent first: its
        // frames are read once it shows.
        if let Outcome::Ready {
            image,
            moving,
            sent,
        } = &mut st.outcome
            && matches!(moving, Moving::Unasked)
            && image.can_show(*sent)
        {
            let wanted = if rows.image.source.can_move() {
                let text = (text.width, text.height);
                let cell_px = self.images.cell_px;
                let animation = self.opts.animation;
                frames_can_play(animation, protocol, fit, cell_px, text)
            } else {
                FramesWanted::Never
            };
            let size = file_size(fit);
            if wanted == FramesWanted::Never || size.is_none() {
                *moving = Moving::Still;
            } else if wanted == FramesWanted::Yes
                && let Some(size) = size
                && self.images.running.is_none()
            {
                *moving = Moving::Reading;
                self.images.running = Some(Running {
                    file,
                    generation: st.generation,
                    frames: true,
                    ids: 0..0,
                });
                let picture = self.images.next_picture;
                self.images.next_picture += 1;
                self.images.job = Some(DecodeJob {
                    file,
                    generation: st.generation,
                    source: Arc::clone(&rows.image.source),
                    protocol,
                    fit,
                    cell_px: self.images.cell_px,
                    first_id: 0,
                    picture,
                    tmux: self.images.tmux,
                    marks: None,
                    work: Work::Frames {
                        first: image.clone(),
                        cancel: Cancel::new(Arc::clone(&st.cancel)),
                        cap: self.images.frames_cap,
                        size,
                    },
                    // Frames go through the terminal, each a command.
                    files: None,
                    pixels: PixelsFrom::Render,
                    of_block: false,
                    send_now: true,
                });
            }
            return;
        }
        if !matches!(st.outcome, Outcome::Pending)
            || self.images.running.is_some()
        {
            return;
        }
        // A kitty picture the terminal can't hold is never sent: the zoom's
        // gate doesn't see the window or the cells change, and the size it
        // opens at passes no gate. One the terminal may hold, asked, waits
        // for its answer, blank.
        let scalable = rows.image.source.scalable();
        if protocol == Protocol::Kitty {
            let bytes = kitty_bytes(fit, scalable, self.images.cell_px);
            if bytes > self.images.store_budget() {
                if !self.ask_the_store(bytes, None) {
                    self.picture_failed(NO_ROOM.to_owned());
                }
                return;
            }
        }
        // Only kitty's images take ids.
        let count = match protocol {
            Protocol::Kitty => {
                let cell_px = self.images.cell_px;
                KittyImage::ids_for(fit.cols, fit.rows, cell_px)
            }
            Protocol::Iterm2 | Protocol::Sixel => 0,
        };
        let first_id = if count == 0 {
            Some(0)
        } else {
            // A view not shown keeps its pictures' ids, to be sent again.
            let in_use = self.ids_in_use();
            self.images.take_ids(count, &in_use)
        };
        let Some(first_id) = first_id else {
            self.picture_failed("too large to show".to_owned());
            return;
        };
        let target = render_px(fit, Some(protocol), scalable);
        let pixels = self.pixels_for(file, &rows.image, target);
        let st = &mut self.files[file].image;
        self.images.running = Some(Running {
            file,
            generation: st.generation,
            frames: false,
            ids: first_id..first_id + count,
        });
        let picture = self.images.next_picture;
        self.images.next_picture += 1;
        self.images.job = Some(DecodeJob {
            file,
            generation: st.generation,
            source: Arc::clone(&rows.image.source),
            protocol,
            fit,
            cell_px: self.images.cell_px,
            first_id,
            picture,
            tmux: self.images.tmux,
            work: Work::Picture,
            marks: None,
            files: self.images.files.clone(),
            pixels,
            of_block: false,
            send_now: true,
        });
    }

    /// Where a drawing `target` large of `file`'s picture `image` takes its
    /// pixels from: the pixels kept of it; else, when they may be kept (no
    /// more than the cap, and drawable at its own size), a decode of it
    /// whole, kept, when its drawing would decode it whole anyway, or, for
    /// a source that decodes at a size of its own, from the first zoom on;
    /// else the source renders it, keeping nothing.
    fn pixels_for(
        &self,
        file: usize,
        image: &ImageBlock,
        target: (u32, u32),
    ) -> PixelsFrom {
        let st = &self.files[file].image;
        if let Some(decoded) = st.kept_of(image) {
            return PixelsFrom::Kept(decoded);
        }
        let source = &image.source;
        let (w, h) = source.whole_px();
        let fits = u64::from(w) * u64::from(h) * 4 <= self.images.kept_cap
            && source.can_draw_at((w, h));
        let zoomed = matches!(st.zoom(), ImageZoom::Percent(_));
        match source.decoding(target) {
            Decoding::Whole if fits => {
                PixelsFrom::DecodeAndKeep(image.clone())
            }
            Decoding::Smaller if fits && zoomed => {
                PixelsFrom::DecodeAndKeep(image.clone())
            }
            Decoding::Whole | Decoding::Smaller | Decoding::Drawn => {
                PixelsFrom::Render
            }
        }
    }

    /// The current view's picture of `block`, shown as `fit`, is to be
    /// sent and the terminal read its files before (it was sent, then
    /// deleted for the shell or for another file): it is written to new
    /// files on a worker, never here, from the drawing it keeps or drawn
    /// again there from the pixels kept, and its place stays blank until
    /// they are (see [`App::on_image_written`]). Where pictures no longer
    /// go through files, or there is nothing to write it from, it is drawn
    /// again instead.
    fn ready_to_send(&mut self, block: &ImageBlock, fit: ImageFit) {
        let files = self.images.files.as_ref();
        let st = &mut self.files[self.current].image;
        let kept = st.kept_of(block);
        let files_ok = files.is_some_and(|f| f.sending() == Sending::Files);
        let mut wanted = None;
        let mut again = false;
        for (image, sent, _) in st.held() {
            if *sent || image.files().is_none() {
                continue;
            }
            // Its files, written or not, can't go once pictures go through
            // the terminal; or there is nothing to write them from.
            let from_kept =
                files_ok && kept.is_some() && image.waits_for_files();
            if !(image.sendable(false, files_ok) || from_kept) {
                again = true;
            } else if image.waits_for_files() {
                wanted.get_or_insert_with(|| image.clone());
            }
        }
        if again {
            st.forget(&mut self.images.deletes);
            self.dirty = true;
            return;
        }
        let im = &mut self.images;
        if let Some(image) = wanted
            && im.running.is_none()
            && im.job.is_none()
        {
            let pixels = kept.map_or(PixelsFrom::Render, PixelsFrom::Kept);
            let source = (Arc::clone(&block.source), fit);
            im.start_writing(self.current, image, source, pixels);
        }
    }

    /// A worker wrote `image`, `file`'s picture, to new files (`written`)
    /// to send it again, or could not: the next job may start. The picture
    /// on screen waiting for them is sent with the next frame; files for a
    /// picture no longer on screen go at once (it is written again when it
    /// shows again). One that could not be written is drawn again, through
    /// the terminal when pictures no longer go through files.
    pub(super) fn on_image_written(
        &mut self,
        file: usize,
        generation: u64,
        image: &ReadyImage,
        written: bool,
    ) {
        self.decode_over(file, generation, false);
        let current = file == self.current;
        let fv = &mut self.files[file];
        let picture = current
            && (fv.image.held())
                .any(|(held, sent, _)| held == image && !*sent);
        let page = current
            && (fv.block_drawings()).is_some_and(|d| d.holds_unsent(image));
        match (picture || page, written) {
            (true, true) => self.dirty = true,
            (true, false) => {
                let deletes = &mut self.images.deletes;
                if picture {
                    fv.image.forget(deletes);
                }
                if let Some(drawings) = fv.block_drawings_mut() {
                    drawings.forget_image(image, deletes);
                }
                self.dirty = true;
            }
            (false, _) => image.drop_unsent_files(),
        }
    }

    /// Whether the current view's picture or one of its block drawings
    /// holds kitty image `id`.
    fn holds_image(&self, id: u32) -> bool {
        let fv = self.file();
        let mut ids = fv.image.ids().chain(
            fv.block_drawings().into_iter().flat_map(BlockDrawings::ids),
        );
        ids.any(|ids| ids.contains(&id))
    }

    /// The terminal could not take image `id`'s pixels from a file (it
    /// answered an error): pictures go through the terminal from now on,
    /// and the current view's picture or page holding `id` is drawn again,
    /// through it.
    fn redraw_directly(&mut self, id: u32) {
        let im = &mut self.images;
        let fv = &mut self.files[self.current];
        if fv.image.ids().any(|ids| ids.contains(&id)) {
            fv.image.forget(&mut im.deletes);
        }
        if let Some(drawings) = fv.block_drawings_mut() {
            drawings.forget_holding(id, &mut im.deletes);
        }
        self.dirty = true;
    }

    /// Adds the frame's graphics: deletions of images no longer shown, then
    /// the current file's kitty image if it has not been sent yet (kitty
    /// draws through placeholder cells, so where the cursor is does not
    /// matter) and its frames after it, once read and not sent yet, or its
    /// picture over the cells, around what `covers` take (see
    /// [`App::show_picture`]). A picture kept on screen while another size
    /// is drawn is sent by the image pass (see [`App::send_kept`]).
    pub(super) fn add_graphics(
        &mut self,
        f: &mut Frame,
        covers: &[Option<Rect>],
    ) {
        let im = &mut self.images;
        let fv = &mut self.files[self.current];
        im.deletes.append(&mut fv.image.stale);
        for (_, bytes) in im.deletes.drain(..) {
            f.graphics.push(Graphic { at: (0, 0), bytes });
        }
        for (image, sent) in
            fv.block_drawings_mut().into_iter().flat_map(|d| d.ready())
        {
            if let Some(k) = image.kitty()
                && im.on_screen.contains(&k.ids)
            {
                send_kitty(f, k, (sent, &mut Moving::Still), &mut im.handed);
            }
        }
        if let Outcome::Ready {
            image,
            sent,
            moving,
        } = &mut self.files[self.current].image.outcome
            && let Some(k) = image.kitty()
        {
            send_kitty(f, k, (sent, moving), &mut self.images.handed);
        }
        // After every transmission: an image sent with this frame is
        // placed at its own size, then anew. Only the image pass places
        // any, so a text frame checks an empty list.
        if !self.images.places.is_empty() {
            let places = self.images.places.drain(..);
            f.graphics
                .extend(places.map(|bytes| Graphic { at: (0, 0), bytes }));
        }
        self.show_picture(f, covers);
    }

    /// The picture kept on screen while another size is drawn, when the
    /// terminal no longer holds it (it was the shell's a while), is sent
    /// again, and its frames when they are not sent yet, after the
    /// deletions the frame makes.
    fn send_kept(&mut self, f: &mut Frame) {
        let Some(kept) = &mut self.files[self.current].image.kept else {
            return;
        };
        let frames_unsent =
            matches!(kept.moving, Moving::Plays { sent: false, .. });
        if !kept.sent {
            // Sent, it is placed at its own size: placed anew after that.
            kept.placed = None;
        }
        let Some(k) =
            kept.image.kitty().filter(|_| !kept.sent || frames_unsent)
        else {
            return;
        };
        for (_, bytes) in self.images.deletes.drain(..) {
            f.graphics.push(Graphic { at: (0, 0), bytes });
        }
        let handed = &mut self.images.handed;
        send_kitty(f, k, (&mut kept.sent, &mut kept.moving), handed);
    }

    /// The picture the frame shows over the cells, if any, owning all of
    /// its box but the cells `covers` take (a box, a message, the frame
    /// stats drawn over it). The output stage draws what of it the screen
    /// does not show yet. A moving picture whose whole box shows, nothing
    /// over it, is its file, which the terminal plays; covered in part or
    /// shown in part, it is its first frame, drawn in parts (a part of the
    /// file would play on its own, out of step with the rest, or not at
    /// all).
    fn show_picture(&mut self, f: &mut Frame, covers: &[Option<Rect>]) {
        for Showing {
            mut picture,
            cells,
            playing,
            words,
        } in self.images.showing.drain(..)
        {
            let mut parts = vec![picture.area];
            for cover in covers.iter().flatten().chain(&words) {
                parts = parts
                    .into_iter()
                    .flat_map(|part| uncovered(part, *cover))
                    .collect();
            }
            let area = picture.area;
            let whole = (picture.first_row, picture.first_col) == (0, 0)
                && (area.width, u32::from(area.height)) == cells
                && parts == [area];
            if let Some((id, slicer)) = playing.filter(|_| whole) {
                (picture.id, picture.slicer) = (id, slicer);
            }
            picture.parts = parts;
            f.pictures.push(picture);
        }
    }

    /// A worker prepared `file`'s image of `generation`: kept when that is
    /// still the image wanted and the file is shown, dropped otherwise (the
    /// frame that follows asks for the one wanted now; a file left behind is
    /// decoded again when it is shown again; a picture left for its file's
    /// other view keeps it, see [`App::waiting_image`]). Kept, it takes the
    /// place of a picture kept on screen at another zoom, in the next frame.
    /// What a page was decoded to whole is kept by its view, while it shows.
    pub(super) fn on_image_ready(
        &mut self,
        file: usize,
        generation: u64,
        image: ReadyImage,
        decoded: Option<(ImageBlock, Arc<Decoded>)>,
    ) {
        self.decode_over(file, generation, false);
        if let Some((block, decoded)) = decoded {
            let cap = self.images.kept_cap;
            let shown =
                (self.files.get_mut(file)).filter(|_| file == self.current);
            match shown.and_then(|fv| fv.paged.as_deref_mut()) {
                Some(pages) => {
                    pages.drawings.keep_whole(generation, decoded, cap)
                }
                None => self.keep_pixels(file, block, decoded),
            }
        }
        let shown = file == self.current
            && (self.files[file].block_drawings_mut()).is_some_and(
                |drawings| drawings.waiting(generation).is_some(),
            );
        if let Some(page) = self.waiting_drawing(file, generation) {
            // A page of a view set aside is written again once it shows: its
            // files don't wait for it. (One of the view shown that doesn't
            // show lets go of them with the next frame.)
            if !shown {
                image.drop_unsent_files();
            }
            page.outcome = Outcome::Ready {
                image,
                sent: false,
                moving: Moving::Still,
            };
            // The next frame starts the next page, and shows this one.
            self.dirty = true;
            return;
        }
        let ready = Outcome::Ready {
            image,
            sent: false,
            moving: Moving::Unasked,
        };
        match self.waiting_image(file, generation) {
            Some(Waiting::Shown) => {
                self.files[file].image.outcome = ready;
                self.show_zoom_asked();
            }
            Some(Waiting::Parked(st)) => {
                // Not sent until its view shows again: its files are
                // written again then.
                if let Outcome::Ready { image, .. } = &ready {
                    image.drop_unsent_files();
                }
                st.outcome = ready;
            }
            None => {}
        }
    }

    /// `decoded`, a decode of `block` whole, is kept by `file`'s view (or
    /// its other view set aside) whose document's picture `block` still is
    /// (not once the file was read anew), whatever became of the drawing it
    /// was decoded for: drawings of it are drawn from it from now on. A
    /// file no longer shown keeps nothing.
    fn keep_pixels(
        &mut self,
        file: usize,
        block: ImageBlock,
        decoded: Arc<Decoded>,
    ) {
        let Some(fv) =
            self.files.get_mut(file).filter(|_| file == self.current)
        else {
            return;
        };
        let shows = |doc: &dyn Document| {
            picture_block(doc).is_some_and(|b| b == block)
        };
        if shows(&*fv.doc) {
            fv.image.decoded = Some((block, decoded));
        } else if let Some(parked) =
            fv.parked_mut().filter(|view| shows(&*view.doc))
        {
            parked.image.decoded = Some((block, decoded));
        }
    }

    /// The image of `file` a result of `generation` is for: the current
    /// file's, when it is still waiting for it; or, when the picture was
    /// left for the file's other view meanwhile, that view's, which shows
    /// it when it shows again. Any other file's is drawn again when shown.
    fn waiting_image(
        &mut self,
        file: usize,
        generation: u64,
    ) -> Option<Waiting<'_>> {
        let waits = |st: &FileImage| {
            generation == st.generation
                && matches!(st.outcome, Outcome::Pending)
        };
        let fv = self.files.get_mut(file).filter(|_| file == self.current)?;
        if waits(&fv.image) {
            return Some(Waiting::Shown);
        }
        let parked = fv.parked_mut().map(|view| &mut view.image)?;
        waits(parked).then_some(Waiting::Parked(parked))
    }

    /// `file`'s decode of `generation` (of its frames, with `frames`) is
    /// over: the next one may start, and the picture shown may be waiting
    /// for it.
    fn decode_over(&mut self, file: usize, generation: u64, frames: bool) {
        let im = &mut self.images;
        if im.running.as_ref().is_some_and(|r| {
            (r.file, r.generation, r.frames) == (file, generation, frames)
        }) {
            im.running = None;
            self.dirty = true;
        }
    }

    /// A worker read the frames of `file`'s picture of `generation`: it
    /// plays them from the next frame on (when that is still the picture
    /// wanted), or, with `None`, shows its first frame only. The next
    /// picture's frames may be read now.
    pub(super) fn on_animated(
        &mut self,
        file: usize,
        generation: u64,
        animation: Option<ReadyAnimation>,
    ) {
        self.decode_over(file, generation, true);
        let Some(st) = self.files.get_mut(file).map(|fv| &mut fv.image)
        else {
            return;
        };
        if generation == st.generation
            && let Outcome::Ready { moving, .. } = &mut st.outcome
            && matches!(moving, Moving::Reading)
        {
            *moving = match animation {
                Some(animation) => match &*animation.0 {
                    Animated::TooLarge { frames } => {
                        Moving::TooLarge { frames: *frames }
                    }
                    Animated::Kitty { .. } | Animated::File { .. } => {
                        Moving::Plays {
                            animation,
                            sent: false,
                        }
                    }
                },
                None => Moving::Still,
            };
            self.dirty |= file == self.current;
        }
    }

    /// `file`'s image of `generation` can't be shown: its place says why,
    /// and so does the status row, once per reason; a picture kept on
    /// screen at another zoom shows on (see [`App::picture_failed`]). Kept
    /// for the file shown only (and a picture left for its other view, said
    /// when it shows): a file left behind is tried again when it is shown.
    pub(super) fn on_image_failed(
        &mut self,
        file: usize,
        generation: u64,
        reason: String,
    ) {
        self.decode_over(file, generation, false);
        if let Some(page) = self.waiting_drawing(file, generation) {
            // Said in its place; it holds no image.
            page.outcome = Outcome::Failed(reason);
            page.ids = 0..0;
            self.dirty = true;
            return;
        }
        match self.waiting_image(file, generation) {
            Some(Waiting::Shown) => self.picture_failed(reason),
            // Said when it shows; it kept no picture on screen.
            Some(Waiting::Parked(st)) => st.outcome = Outcome::Failed(reason),
            None => {}
        }
    }

    /// Says why the current file's image can't be shown, unless that was
    /// said last for it.
    fn say_image_failure(&mut self) {
        let fv = &mut self.files[self.current];
        let Outcome::Failed(reason) = &fv.image.outcome else {
            return;
        };
        if fv.image.said.as_ref() != Some(reason) {
            let text = format!("Can't show {}: {reason}", fv.name);
            fv.image.said = Some(reason.clone());
            self.error(text);
        }
    }
}

/// Adds to `f` kitty's image `k` when it is not `sent` yet, and its
/// frames after it, once read (`moving`) and not sent yet: an image sent
/// again comes without the frames it had. An image whose pixels go
/// through files is sent with the files written for it, handed to the
/// terminal (which deletes them), their paths noted in `handed` until the
/// frame reaches the terminal; while new ones are written it waits,
/// unsent.
fn send_kitty(
    f: &mut Frame,
    k: &ForKitty,
    (sent, moving): (&mut bool, &mut Moving),
    handed: &mut Vec<PathBuf>,
) {
    if !*sent {
        match &k.files {
            Some(files) => {
                let Some(next) = files.next().take() else {
                    return;
                };
                for (file, bytes) in next {
                    f.graphics.push(Graphic { at: (0, 0), bytes });
                    handed.push(file.path().to_owned());
                    file.hand_over();
                }
            }
            None => {
                let tiles = k.kitty.transmissions();
                f.graphics
                    .extend(tiles.map(|bytes| Graphic { at: (0, 0), bytes }));
            }
        }
        *sent = true;
        if let Moving::Plays { sent, .. } = moving {
            *sent = false;
        }
    }
    if let Moving::Plays {
        animation,
        sent: sent @ false,
    } = moving
        && let Animated::Kitty {
            sent: frames, play, ..
        } = &*animation.0
    {
        let commands = frames.iter().chain([play]);
        f.graphics.extend(commands.map(|bytes| Graphic {
            at: (0, 0),
            bytes: Arc::clone(bytes),
        }));
        *sent = true;
    }
}

/// The parts of `area` around `cover`: above, below, left and right of
/// it; all of it when `cover` misses it, none when it covers all.
fn uncovered(area: Rect, cover: Rect) -> Vec<Rect> {
    let c = cover.intersection(area);
    let parts = if c.is_empty() {
        vec![area]
    } else {
        vec![
            Rect::new(area.x, area.y, area.width, c.y - area.y),
            Rect::new(
                area.x,
                c.bottom(),
                area.width,
                area.bottom() - c.bottom(),
            ),
            Rect::new(area.x, c.y, c.x - area.x, c.height),
            Rect::new(c.right(), c.y, area.right() - c.right(), c.height),
        ]
    };
    parts.into_iter().filter(|r| !r.is_empty()).collect()
}
