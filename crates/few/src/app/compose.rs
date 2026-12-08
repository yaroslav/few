//! Drawing a frame: content, edge fade, highlights, scrollbar, the bottom
//! row and overlays, plus whether the frame is a pure vertical shift.

use std::mem::Discriminant;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use few_doc::book::{Unit, split};
use few_doc::{
    Anchor, Direction, ImageZoom, LayoutOpts, LineNumber, PageMargins, Pane,
    TableOpts, Viewport, VisibleRow, Wrap, fraction_before,
};
use few_term::{Frame, Shift};
use ratatui_core::layout::Rect;

use super::estimate::block_bytes;
use super::file::ViewParts;
use super::motion::Landing;
use super::table::TableView;
use super::{
    App, Message, Mode, Progress, PromptState, ShownRow, Stream, View,
};
use crate::anim::SlideOffset;
use crate::effects::Effects;
use crate::keymap::KeysFor;
use crate::origin::LESSOPEN_OUTPUT;
use crate::ui::{
    Bottom, ContentStyle, Detail, Edges, ImageRows, LeftColumns, Marker,
    StatusInfo, apply_edge_fade, count_digits, draw_content_with,
    draw_contents, draw_help, draw_highlights, draw_info, draw_keys,
    draw_lone_message, draw_message, draw_prompt, draw_scrollbar,
    draw_status, draw_table_header, draw_table_header_highlights,
    fade_framed_tables, fade_sides, gutter_columns, percent, span_cells,
    status_segments, stripe_colour, text_after_lead, thumb_len, thumb_top,
};

/// Where the current file is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Placement {
    /// The rows the text is laid out in (every row above the bottom lines,
    /// every row without the status line; below a table's pinned header),
    /// minus the scrollbar column; includes the mark column and the gutter.
    pub area: Rect,
    /// The mark column (none while the file has no marks) and the gutter.
    pub left: LeftColumns,
    pub opts: LayoutOpts,
    pub scrollbar: bool,
    /// The rows a table's pinned header takes, its rule included, above
    /// `area`; `None` for text, and while the header isn't pinned.
    pub header: Option<Rect>,
}

/// Everything besides the vertical position that decides where cells land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geometry {
    size: (u16, u16),
    file: usize,
    place: Placement,
    hscroll: u32,
    mode: Discriminant<Mode>,
    marks_slide: Option<SlideOffset>,
    gutter_slide: Option<SlideOffset>,
    /// A table's first column shown and the generation of its columns'
    /// widths: a table whose columns moved or widened is drawn anew.
    table: Option<(usize, u32)>,
    /// Moves on with every pan of a page's tables: a frame of another pan is
    /// drawn anew.
    pans: u32,
}

/// What a compose drew, for the next one to compare against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Drawn {
    geometry: Geometry,
    top: Anchor,
    /// The first and the last row on screen; `None` for an empty file.
    edges: Option<(VisibleRow, VisibleRow)>,
    /// Rows holding document content (not the bottom row while a message
    /// or a prompt is drawn over it).
    pub content_rows: u16,
    /// The first row under the text: the status line's, or a message's or
    /// a prompt's drawn over the text's bottom row; the frame's height when
    /// the text takes every row.
    under_text: u16,
}

impl Drawn {
    /// Whether the frame showed a block of file `file` that starts in
    /// `bytes` (or may: blocks between the first and the last shown count).
    pub(super) fn shows_blocks_in(
        &self,
        file: usize,
        bytes: Range<u64>,
    ) -> bool {
        self.geometry.file == file
            && !bytes.is_empty()
            && self.edges.is_some_and(|(first, last)| {
                first.block.0 < bytes.end && bytes.start <= last.block.0
            })
    }

    /// The file drawn.
    pub(super) fn file(&self) -> usize {
        self.geometry.file
    }

    /// The first and the last row drawn; `None` for an empty file.
    pub(super) fn edges(&self) -> Option<(VisibleRow, VisibleRow)> {
        self.edges
    }

    /// The options the text was laid out with.
    pub(super) fn opts(&self) -> LayoutOpts {
        self.geometry.place.opts
    }

    /// The rows the text was laid out in.
    pub(super) fn height(&self) -> u16 {
        self.geometry.place.area.height
    }

    /// The rows a table's pinned header took at the top, its rule included;
    /// the document's rows come below them.
    pub(super) fn header_rows(&self) -> u16 {
        self.geometry.place.area.y.min(self.content_rows)
    }
}

/// What the bottom row shows: an open prompt, else a one-shot message, else
/// the status line; without the status line, the text.
pub(super) enum BottomRow<'a> {
    Prompt(&'a PromptState),
    Message(&'a Message),
    Status,
    Text,
}

/// What the content pass learned for the rest of the frame.
struct Content {
    rows: Vec<VisibleRow>,
    at_end: bool,
    /// The whole document is on screen: its first row and its end.
    whole: bool,
    shift: Option<Shift>,
    /// The reading position the text was drawn from.
    top: Anchor,
    /// The cells of the pending search hit, once the view stands still.
    hit_cells: Option<Vec<Rect>>,
    /// Where the text is drawn.
    text: Rect,
    /// The status percentage: how far the top of the screen has come, 100
    /// once the end shows.
    percent: u8,
}

/// The most characters of a document's own title the terminal's title shows:
/// room is left for the file's place and the position (` (2/3) - 42%`) within
/// the 128 a title holds.
const MOST_TITLE: usize = 100;

/// Whether `c` steers how text runs or joins rather than showing: the marks,
/// embeddings, overrides and isolates of the writing's direction, and the
/// spaces and joiners of no width that hide where words break (the joiners
/// scripts and emoji build with stay).
fn steers_text(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

impl App {
    pub(super) fn wrap(&self) -> Wrap {
        // A page's preview never moves sideways: its lines wrap between
        // words.
        if self.file().rendered.is_some() {
            Wrap::Words
        } else if self.opts.chop {
            Wrap::Chop
        } else if self.opts.wordwrap || self.file().words {
            Wrap::Words
        } else {
            Wrap::Anywhere
        }
    }

    /// The line count the gutter is sized for, unknown until the current
    /// file's count or an estimate of it is.
    fn gutter_lines(&self) -> Option<u64> {
        let fv = self.file();
        fv.estimate.for_gutter(&*fv.doc)
    }

    /// The columns the gutter takes in `place` whether or not line numbers
    /// are on (a gutter sliding out keeps its width).
    pub(super) fn gutter_at(&self, place: &Placement) -> u16 {
        let gutter = gutter_columns(self.gutter_lines());
        LeftColumns::fit(place.area.width, place.left.marks() > 0, gutter)
            .gutter()
    }

    /// Lets the current file's estimate see the screen about to be drawn
    /// (the gutter and the status row's `lines` slot are sized from it).
    fn track_line_count(&mut self) {
        let height = self.content_height();
        let fv = self.file_mut();
        fv.estimate
            .observe(&*fv.doc, fv.viewport.top().block, height);
    }

    /// The text is what the mark column (while the file has marks) and the
    /// gutter (while line numbers are on) leave of `width`; a table is laid
    /// out as [`App::place_table`] says.
    pub(super) fn place_at(
        &mut self,
        width: u16,
        scrollbar: bool,
    ) -> Placement {
        let lines = self.gutter_lines();
        let gutter = if self.opts.line_numbers {
            gutter_columns(lines)
        } else {
            0
        };
        let left =
            LeftColumns::fit(width, !self.file().marks.is_empty(), gutter);
        let text_width = width - left.width();
        // A picture's fit may be shown smaller than the display's scale
        // (sixel draws it whole only so); a percentage is the display's.
        let image_zoom = self.file().image.layout_zoom();
        let image_scale = match image_zoom {
            ImageZoom::Fit => self.picture_scale(text_width),
            ImageZoom::Percent(_) => self.images.scale(),
        };
        // A book's cover fits the text rows whole, as does each of a comic's
        // spreads.
        let rows = self.content_height();
        let fv = self.file();
        let whole = fv.cover.is_some()
            || fv.paged.as_ref().is_some_and(|p| p.fits_screen);
        let cover_rows = if whole { rows } else { 0 };
        let mut place = Placement {
            area: Rect::new(0, 0, width, rows),
            left,
            opts: LayoutOpts {
                width: text_width,
                wrap: self.wrap(),
                tab_width: self.opts.tab_width,
                cell_px: self.images.cell_px(),
                image_scale,
                image_zoom,
                table: TableOpts::NONE,
                page_margins: PageMargins::new(
                    self.opts.page_margin_rows,
                    self.opts.page_margin_cols,
                )
                .with_screen_rows(cover_rows),
            },
            scrollbar,
            header: None,
        };
        if self.file().table.is_some() {
            self.place_table(&mut place);
        }
        place
    }

    /// The layout of the current file: with `--scrollbar`, the scrollbar
    /// takes the last column unless the document fits one screen at the full
    /// width (its first row is visible and nothing lies below the screen).
    /// A picture that isn't drawn takes one screen (see
    /// [`App::hold_picture`]).
    pub(super) fn placement(&mut self) -> Placement {
        // An image is laid out at the display's scale, whatever lays it out
        // first: a start command, a key, a frame; a page's pictures as
        // pictures only where the terminal draws them.
        self.settle_display_scale();
        self.settle_pictures();
        let w = self.size.0;
        self.track_line_count();
        let full = self.place_at(w, false);
        let place = if !self.opts.scrollbar || w < 2 || full.area.height == 0
        {
            full
        } else {
            let fv = self.file_mut();
            let (v, mut p) = fv.parts(full.opts);
            if shows_first_row(v, &mut p) && v.at_end(&mut p) {
                full
            } else {
                self.place_at(w - 1, true)
            }
        };
        self.hold_picture(place)
    }

    pub(super) fn layout_opts(&mut self) -> LayoutOpts {
        self.placement().opts
    }

    /// What each content row of the last frame showed, in order, below a
    /// table's pinned header: laid out again from its top as it was drawn
    /// (the layouts are cached). The rule row a ruled table leaves blank
    /// under its last row shows nothing of it, and is left out; whether it
    /// was.
    pub(super) fn shown_rows(&mut self) -> (Vec<ShownRow>, bool) {
        let Some(drawn) = self.drawn else {
            return (Vec::new(), false);
        };
        let Some(fv) = self.files.get_mut(drawn.geometry.file) else {
            return (Vec::new(), false);
        };
        let (_, mut p) = fv.parts(drawn.geometry.place.opts);
        let doc = p.doc;
        // A table's pinned header is no row of its document.
        let view =
            Viewport::at(drawn.top, drawn.content_rows - drawn.header_rows());
        let mut rows = view.visible_rows(&mut p);
        let blank_rule = rows.last().is_some_and(|last| {
            let rule = (p.layout(last.block).table())
                .is_some_and(|row| row.ruled() && last.row == row.height());
            rule && doc.next(last.block).is_none()
        });
        if blank_rule {
            rows.pop();
        }
        let shown = rows
            .iter()
            .map(|r| {
                let layout = p.layout(r.block);
                let block_end =
                    doc.next(r.block).map_or(doc.len_bytes(), |next| next.0);
                // Where the row's text ends, in the bytes its document
                // shows it from (escape codes and overstrikes show as
                // nothing or less than their bytes); nowhere when the
                // document does not say (a picture). A table's row shows
                // its cells side by side, no run of its record's bytes: only
                // its last line of cells (and the rule under it) ends
                // somewhere, with the record.
                let goes_on_after = match layout.table() {
                    Some(row) => {
                        (r.row + 1 >= row.height()).then_some(block_end)
                    }
                    None => layout.rows.get(r.row).and_then(|row| {
                        let end = Anchor {
                            block: r.block,
                            offset: row.end,
                        };
                        let byte = doc.byte_at(end)?;
                        let last = r.row + 1 == layout.rows.len();
                        Some(if last { block_end } else { byte })
                    }),
                };
                ShownRow {
                    block: r.block.0,
                    row: r.row,
                    block_end,
                    goes_on_after,
                }
            })
            .collect();
        (shown, blank_rule)
    }

    /// Runs `f` on the current file's viewport and a pane over it, laid out
    /// as the screen is.
    pub(super) fn with_view<R>(
        &mut self,
        f: impl FnOnce(&mut Viewport, &mut Pane<'_>) -> R,
    ) -> R {
        let opts = self.layout_opts();
        let (v, mut p) = self.file_mut().parts(opts);
        f(v, &mut p)
    }

    /// Draws the whole frame. Returns a shift of the content rows when only
    /// vertical scrolling happened since the previous compose. Blocks are
    /// styled within the budget [`App::start_frame`] gave the frame, if it
    /// was called; a frame drawn to show what an idle turn styled styles
    /// nothing more. The frame's budget ends with it.
    pub fn compose(&mut self, f: &mut Frame) -> Option<Shift> {
        self.links.next_frame();
        let idle = std::mem::take(&mut self.idle_redraw);
        if idle {
            few_doc::style_within(Some(Duration::ZERO));
        }
        // Only what this frame draws plain counts.
        let _ = few_doc::take_styling_deferred();
        let shift = self.compose_frame(f);
        few_doc::style_within(None);
        let left_plain = few_doc::take_styling_deferred();
        // What a frame after an idle turn leaves plain, idle turns are
        // already styling, one by one.
        if !idle {
            self.left_plain = left_plain;
        }
        shift
    }

    fn compose_frame(&mut self, f: &mut Frame) -> Option<Shift> {
        let (w, h) = (f.width(), f.height());
        if (w, h) != self.size {
            self.resize(w, h);
        }
        // A part a landing waits for may have come with no word of it.
        self.settle_book_landing();
        self.cursor = None;
        if w == 0 || h == 0 {
            // Nothing to draw: effects must not keep waking the loop.
            self.anim.halt();
            self.pending_pulse = None;
            self.pending_flash = None;
            self.pending_overlay = false;
            self.drawn = None;
            self.dirty = false;
            return None;
        }
        // A table's columns widen to what this frame draws before it is
        // laid out; a hit still to flash then shows its column whole in
        // those widths (its row may have widened a column before it).
        if self.file().table.is_some() {
            self.settle_table();
            if let Some(m) = self.pending_pulse {
                self.show_hit_column(m);
            }
        }
        // A zoom asked of a document's pages shows once they are drawn; of a
        // book's cover, once it is.
        if self.file().paged.is_some() {
            self.settle_page_zoom();
        }
        if self.file().cover.is_some() {
            self.settle_cover_zoom();
        }
        // A picture stretched to a zoom it can't be drawn at goes back to
        // the last zoom drawn once it can't stay stretched.
        if self.file().image.kept_failed() {
            self.settle_failed_zoom();
        }
        let place = self.placement();
        // The line count landed (or its estimate was corrected) and the
        // gutter changed width: the sliding one is stale, show the end.
        if let Some(s) = self.anim.gutter_slide()
            && s.width != self.gutter_at(&place)
        {
            self.anim.finish_gutter_slide();
        }
        let geometry = Geometry {
            size: (w, h),
            file: self.current,
            place,
            hscroll: self.file().hscroll,
            mode: std::mem::discriminant(&self.mode),
            marks_slide: self.anim.marks_slide(),
            gutter_slide: self.anim.gutter_slide(),
            table: (self.file().table.as_ref()).map(|table| {
                (table.first_column, table.columns().generation())
            }),
            pans: self.file().pans_moved,
        };
        // The rows of each image the text pass leaves blank, in a list the
        // app keeps.
        let mut images = std::mem::take(&mut self.image_rows);
        let landing = self.covered_landing();
        let content =
            self.draw_document(f, place, geometry, landing, &mut images);
        // Text still arriving is read ahead of what is shown (a block id of
        // such text is its first byte).
        if let (Some(stream), Some(last)) =
            (&self.file().stream, content.rows.last())
        {
            stream.want(last.block.0);
        }
        self.draw_image_rows(f, content.text, &place.opts, &images);
        let info = self.status_info(&content, &images);
        self.image_rows = images;
        let info_rows = matches!(self.mode, Mode::Info)
            .then(|| self.info_rows(info.percent));
        // Every read of this frame is done: show a failure in this very
        // frame. A frame without errors lets a recurring error be shown
        // again.
        if !self.collect_read_errors() {
            self.file_mut().last_error = None;
        }
        // The bottom lines, and a message or a prompt drawn over the text's
        // bottom row, stay out of the shift and out of the rows that hold
        // text.
        let covered = !self.opts.status_line
            && !matches!(self.bottom_row(), BottomRow::Text);
        let shown_rows = self.content_height() - u16::from(covered);
        let shift = content.shift.and_then(|s| {
            (s.rows.unsigned_abs() < shown_rows.saturating_sub(s.top))
                .then_some(Shift {
                    bottom: shown_rows,
                    ..s
                })
        });

        let area = self.content_area();
        let contents = self.contents_shown();
        let overlay = match (&self.mode, info_rows, contents) {
            (Mode::Help { scroll }, ..) => {
                Some(draw_help(f, area, self.help(), *scroll))
            }
            (Mode::Info, Some(rows), _) => Some(draw_info(f, area, &rows)),
            (
                Mode::Contents { .. },
                _,
                Some((list, widest, selected, scroll)),
            ) => {
                Some(draw_contents(f, area, &list, selected, scroll, widest))
            }
            _ => None,
        };
        match overlay {
            Some(rect) if std::mem::take(&mut self.pending_overlay) => {
                self.anim.start_effect(
                    self.colors.both(),
                    rect,
                    Effects::overlay_opened,
                );
            }
            Some(_) => {}
            None => self.pending_overlay = false,
        }
        if let Some(cells) = content.hit_cells.filter(|c| !c.is_empty()) {
            self.anim.pulse(&cells);
        }
        self.start_pending_flash(content.top);
        self.anim.draw_effects(f, area);
        // After the effects, so none of them reaches a message or a prompt
        // drawn over the text.
        self.draw_bottom_row(f, &info);
        let stats = self.opts.debug_stats.then(|| self.draw_frame_stats(f));
        // What is drawn over the text leaves no link under it, and a
        // picture over the cells leaves it alone.
        let message = (shown_rows < h)
            .then(|| Rect::new(0, shown_rows, w, h - shown_rows));
        let covers = [overlay, message, stats];
        for cover in covers.into_iter().flatten() {
            f.links.unlink(cover);
        }
        self.add_graphics(f, &covers);

        self.progress.set(match info.percent {
            // Text still arriving, held back until the reader reads on:
            // nothing goes on, and there is no position to show.
            None if self
                .file()
                .stream
                .as_ref()
                .is_some_and(Stream::holds_back) =>
            {
                Progress::Clear
            }
            // Text still arriving: busy, going nowhere in particular.
            None => Progress::Busy,
            Some(_) if content.whole => Progress::Clear,
            Some(pct) => Progress::At(pct),
        });
        let title = self.title_text(&info);
        self.title.set(title);
        self.set_program_status();
        self.drawn = Some(Drawn {
            geometry,
            top: content.top,
            edges: content
                .rows
                .first()
                .copied()
                .zip(content.rows.last().copied()),
            // A table's pinned header counts, above its rows.
            content_rows: (place.area.y + content.rows.len() as u16)
                .min(shown_rows),
            under_text: shown_rows,
        });
        // A book's parts on screen stay kept while they show, whatever they
        // hold.
        let fv = self.file();
        if let (Some(book), None, Some(first), Some(last)) = (
            &fv.book,
            &fv.paged,
            content.rows.first(),
            content.rows.last(),
        ) {
            book.showing(split(first.block).0..=split(last.block).0);
        }
        self.redraw = false;
        self.dirty = false;
        shift
    }

    /// The page the last frame before quitting showed, drawn again to be
    /// printed into the shell's screen (emulated `-X`): its text as it
    /// showed, with the mark column, the line numbers, the links and the
    /// search highlights (less leaves those too), without what speaks only
    /// while paging: no edge fade, scrollbar, flash, overlay or bottom row,
    /// and an image's place left blank. A column still sliding in or out is
    /// printed where it was heading. A table's pinned header is printed above
    /// its rows. The rows that count are
    /// [`QuitOutcome::last_frame_rows`](super::QuitOutcome), which leave out
    /// the rule row a ruled table leaves blank under its last row; nothing
    /// is drawn before quitting, or when no frame was.
    pub fn page_to_print(&mut self) -> Frame {
        let Some(drawn) = self.quit.as_ref().and_then(|q| q.drawn) else {
            return Frame::new(0, 0);
        };
        let Geometry {
            size: (w, h),
            file,
            place,
            hscroll,
            ..
        } = drawn.geometry;
        let mut f = Frame::new(w, h);
        let highlight = self.highlight_query();
        if file >= self.files.len() {
            return f;
        }
        self.place_marks(file, &place.opts);
        let fv = &mut self.files[file];
        if let Some(table) = &mut fv.table {
            table.take_widths(place.opts.table.column_cap);
        }
        let ViewParts {
            pane: mut p,
            refs,
            base,
            table,
            pans,
            ..
        } = fv.parts_mut(place.opts);
        let columns = table.map(|table| table.view(place.opts.width));
        let header = place.header.zip(table.and_then(TableView::header));
        let mut links = self.links.printed(file, refs, base);
        let view = Viewport::at(drawn.top, place.area.height);
        let style = ContentStyle {
            marks: &self.marks_shown,
            gutter: place.left.gutter(),
            marks_hidden: 0,
            gutter_hidden: 0,
            hscroll: if place.opts.wrap == Wrap::Chop {
                hscroll
            } else {
                0
            },
            highlight: None,
            table: columns.as_ref(),
            pans,
            // Of the terminal's colours as they are now: left on the screen,
            // stripes would stay after its colours change.
            stripe: None,
        };
        // An image's place is left blank.
        let images = &mut Vec::new();
        draw_content_with(
            &mut f, place.area, &view, &mut p, &style, &mut links, images,
        );
        if let Some((area, id)) = header {
            draw_table_header(&mut f, area, &mut p, id, &style, &mut links);
        }
        let style = ContentStyle {
            highlight: highlight.as_ref(),
            ..style
        };
        draw_highlights(&mut f, place.area, &view, &mut p, &style);
        if let Some((area, id)) = header {
            draw_table_header_highlights(&mut f, area, &mut p, id, &style);
        }
        f
    }

    /// Whether what is drawn blends toward the terminal's own colours, which
    /// only the terminal can tell: the edge fade, the animations' fades and
    /// a table's stripes.
    pub fn uses_terminal_colours(&self) -> bool {
        self.opts.fades_edges()
            || self.opts.animation
            || self.opts.table_stripes
    }

    /// Whether the last frame drawn shows text in its bottom row: only
    /// without the status line, while no message or prompt is drawn there.
    pub fn text_in_bottom_row(&self) -> bool {
        self.drawn
            .is_some_and(|d| d.content_rows == d.geometry.size.1)
    }

    /// The rows the last frame drew under the text: the status line and the
    /// keys line under it, or a message or a prompt over the text's bottom
    /// row; empty when the text took every row, `None` before any frame.
    pub fn bottom_rows_drawn(&self) -> Option<Range<u16>> {
        self.drawn.map(|d| d.under_text..d.geometry.size.1)
    }

    /// Draws the previous frame's cost over the right end of the top row,
    /// after everything else, one blank cell apart from what it covers, and
    /// returns where. In a terminal too narrow for that, the text starts at
    /// the left edge.
    fn draw_frame_stats(&self, f: &mut Frame) -> Rect {
        let s = self.frame_stats;
        let text =
            format!("{} bytes · {} µs · {} rows", s.bytes, s.micros, s.rows);
        let style = ratatui_core::style::Style::default();
        // Every character is one cell wide.
        let (x, end) = match f
            .width()
            .checked_sub(text.chars().count() as u16 + 1)
        {
            Some(x) => (
                x,
                f.buf.set_stringn(
                    x,
                    0,
                    format!(" {text}"),
                    usize::MAX,
                    style,
                ),
            ),
            None => (0, f.buf.set_stringn(0, 0, &text, usize::MAX, style)),
        };
        Rect::new(x, 0, end.0 - x, 1)
    }

    /// What the status line says about the frame just drawn. Text still
    /// arriving has no end yet: no percentage and no line total.
    fn status_info(
        &self,
        content: &Content,
        images: &[ImageRows],
    ) -> StatusInfo {
        let fv = self.file();
        let arriving = self.arriving();
        // A later segment of a long line counts as the line it goes on
        // with, so the lines stay put while scrolling through it.
        let line = |r: Option<&VisibleRow>| {
            r.map_or(LineNumber::Known(0), |r| fv.doc.line_holding(r.block))
        };
        let first_line = line(content.rows.first());
        // A document without lines (an empty file, a picture) leaves them
        // out; an image says what it is in their place; a table counts rows,
        // a document of pages its pages.
        let detail = match images.first() {
            // A PDF or a page opening beside the viewer, or one that turned
            // out unreadable: nothing to show yet.
            _ if let Some(opening) = &fv.opening => {
                Detail::Text(format!("{} · opening…", opening.called()))
            }
            _ if let Some((called, _)) = &fv.opening_failed => {
                Detail::Text(format!("{called} · can't be shown"))
            }
            // A book of one part has none to count; a PDF counts even its one
            // page.
            _ if fv.book.is_some()
                && fv.unit == Unit::Part
                && fv.doc.total_lines() == Some(1) =>
            {
                Detail::Nothing
            }
            // A book counts its units (its text, a page's preview too, before
            // it counts as one); a page's preview counts its lines, its
            // pictures among them.
            _ if fv.book.is_some() => Detail::Units {
                unit: fv.unit,
                // The pages' zoom, or the cover's while it shows.
                zoom: match fv.image.zoom() {
                    ImageZoom::Percent(percent)
                        if fv.paged.is_some()
                            || content
                                .rows
                                .iter()
                                .any(|r| Some(r.block) == fv.cover) =>
                    {
                        Some(percent)
                    }
                    _ => None,
                },
            },
            _ if fv.rendered.is_some() => Detail::Lines,
            Some(rows) => Detail::Text(self.image_detail(rows)),
            None if content.rows.is_empty()
                || first_line == LineNumber::NotApplicable =>
            {
                Detail::Nothing
            }
            None if fv.table.is_some() => Detail::Rows,
            None => Detail::Lines,
        };
        StatusInfo {
            name: fv.name.clone(),
            encoding: (fv.encoding())
                .filter(|encoding| !encoding.is_utf8())
                .map(|encoding| encoding.encoding().name()),
            first_line,
            // A comic's spread of two pages ends at the second.
            last_line: content
                .rows
                .last()
                .map_or(LineNumber::Known(0), |r| {
                    fv.doc.last_line_holding(r.block)
                }),
            total: fv.doc.total_lines().filter(|_| !arriving),
            digits: count_digits(self.gutter_lines()),
            percent: (!arriving).then_some(content.percent),
            at_end: content.at_end,
            following: self.follow.is_on(),
            detail,
        }
    }

    /// The terminal title, none for standard input or a pipe: the file's own
    /// title, else its name (with its place among several open files), and
    /// where the reader is in it (nothing while the text is still arriving).
    fn title_text(&mut self, info: &StatusInfo) -> Option<String> {
        if !self.file().shows_a_file() {
            return None;
        }
        // Nothing that steers how text runs (an override, an isolate) reaches
        // the terminal's title, where it would turn what comes after it
        // around.
        let shown = |text: &str| -> String {
            text.chars().filter(|&c| !steers_text(c)).collect()
        };
        let name = match self.file_title().map(shown) {
            // Cut, so where the reader is still shows within what a terminal
            // takes.
            Some(title) if title.chars().count() > MOST_TITLE => {
                let kept: String =
                    title.chars().take(MOST_TITLE - 1).collect();
                format!("{}…", kept.trim_end())
            }
            Some(title) => title,
            None => {
                let path = &self.file().name;
                let name = Path::new(path).file_name().map_or_else(
                    || path.clone(),
                    |n| n.to_string_lossy().into_owned(),
                );
                shown(&name)
            }
        };
        let place = match self.files.len() {
            1 => String::new(),
            n => format!(" ({}/{n})", self.current + 1),
        };
        let position = match (info.marker(), info.percent) {
            (Marker::Following, _) => "following".to_owned(),
            (Marker::End, _) => "END".to_owned(),
            (Marker::None, Some(pct)) => format!("{pct}%"),
            (Marker::None, None) => return Some(format!("{name}{place}")),
        };
        Some(format!("{name}{place} - {position}"))
    }

    /// Content, edge fade, highlights and scrollbar (in that order).
    fn draw_document(
        &mut self,
        f: &mut Frame,
        place: Placement,
        geometry: Geometry,
        landing: Option<Landing>,
        images: &mut Vec<ImageRows>,
    ) -> Content {
        let fade = self.opts.fades_edges();
        let colors = self.colors.both();
        // A table's stripes come from the terminal's colours: none until it
        // tells them.
        let stripe = colors
            .filter(|_| self.opts.table_stripes)
            .map(stripe_colour);
        let chop = place.opts.wrap == Wrap::Chop;
        let highlight = self.highlight_query();
        // Under an overlay a shift would scroll the box along with the
        // content; while a column slides, the rows move sideways too.
        let overlay = self.mode.has_overlay();
        let sliding =
            geometry.marks_slide.is_some() || geometry.gutter_slide.is_some();
        let previous =
            self.drawn.filter(|_| !self.redraw && !overlay && !sliding);
        // Its cells are right only once the text stands still.
        let hit = self
            .pending_pulse
            .filter(|_| !self.anim.gliding() && !self.anim.sliding());
        self.pending_pulse = self.pending_pulse.filter(|_| hit.is_none());
        let file = self.current;
        self.place_marks(file, &place.opts);
        let fv = &mut self.files[file];
        let hscroll = if chop { fv.hscroll } else { 0 };
        let preview = fv.rendered.is_some();
        // A table's columns, in the widths its rows were laid out in, and
        // some of them shown.
        if let Some(table) = &mut fv.table {
            table.take_widths(place.opts.table.column_cap);
            table.show_a_column(place.opts.width);
        }
        let ViewParts {
            viewport: v,
            pane: mut p,
            estimate,
            refs,
            base,
            table,
            pans,
        } = fv.parts_mut(place.opts);
        let columns = table.map(|table| table.view(place.opts.width));
        let header = place.header.zip(table.and_then(TableView::header));
        let mut links = self.links.frame(file, refs, base);
        // A jump's target in the covered bottom row is drawn a row higher:
        // the text is drawn from a row further down, past the end of the
        // file if need be. The view itself stays, so the next frame without
        // the cover settles back.
        let screen = u32::from(place.area.height);
        let lifted = landing
            .filter(|l| {
                screen > 1
                    && v.distance_to(&mut p, l.target, screen)
                        == Some(i64::from(screen) - 1)
            })
            .and_then(|_| v.one_row_down(&mut p));
        let shown = lifted.unwrap_or(*v);
        let v = &shown;
        // A gutter sliding out is drawn although line numbers are off, so
        // its width comes from the slide.
        let style = ContentStyle {
            marks: &self.marks_shown,
            gutter: geometry
                .gutter_slide
                .map_or(place.left.gutter(), |s| s.width),
            marks_hidden: geometry.marks_slide.map_or(0, |s| s.hidden),
            gutter_hidden: geometry.gutter_slide.map_or(0, |s| s.hidden),
            hscroll,
            highlight: None,
            table: columns.as_ref(),
            pans,
            stripe,
        };
        draw_content_with(
            f, place.area, v, &mut p, &style, &mut links, images,
        );
        if let Some((area, id)) = header {
            draw_table_header(f, area, &mut p, id, &style, &mut links);
        }
        let rows = v.visible_rows(&mut p);
        let at_end = v.at_end(&mut p);
        let whole = at_end && shows_first_row(v, &mut p);
        // The share of the document above the top row (a screen with no
        // rows: above its block), the end once it shows.
        let pct = match rows.first() {
            _ if at_end => 100,
            Some(top) => percent(fraction_before(&mut p, *top)),
            None => percent(fraction_before(
                &mut p,
                VisibleRow {
                    block: v.top().block,
                    row: 0,
                },
            )),
        };
        let text = style.text_area(place.area, place.opts.width);

        if fade {
            // A table's columns go on to the left of its first one shown,
            // and to the right of the last that fits.
            let (left, right) = match &columns {
                Some(view) => (view.first > 0, view.goes_on_right()),
                None => (
                    chop && hscroll > 0,
                    chop && extends_past(&rows, &mut p, hscroll, text.width),
                ),
            };
            let edges = Edges {
                top: !shows_first_row(v, &mut p),
                bottom: !at_end,
                left,
                right,
            };
            // The mark column and the gutter are outside the faded area: they
            // never fade.
            apply_edge_fade(f, text, edges, colors);
            // A page's tables fade at their sides where they go on.
            if preview {
                fade_framed_tables(f, place.area, v, &mut p, &style, colors);
            }
            // A pinned header fades only at its sides.
            if let Some((area, _)) = header {
                fade_sides(
                    f,
                    style.text_area(area, place.opts.width),
                    left,
                    right,
                    colors,
                );
            }
        }
        let style = ContentStyle {
            highlight: highlight.as_ref(),
            ..style
        };
        draw_highlights(f, place.area, v, &mut p, &style);
        if let Some((area, id)) = header {
            draw_table_header_highlights(f, area, &mut p, id, &style);
        }
        let hit_cells = hit.map(|m| {
            let end = m.anchor.offset + m.len;
            span_cells(
                place.area,
                v,
                &mut p,
                &style,
                m.anchor.block,
                (m.anchor.offset, end),
            )
        });

        if place.scrollbar {
            let height = place.area.height;
            let lines = estimate.for_scrollbar(p.doc, v.top().block, height);
            let len = thumb_len(height, lines);
            let top = thumb_top(height, len, reading_position(&rows, &mut p));
            let bar = Rect::new(place.area.right(), place.area.y, 1, height);
            draw_scrollbar(f, bar, top, len);
        }

        // Only the rows below a table's pinned header move.
        let shift = previous
            .filter(|d| d.geometry == geometry && d.top != v.top())
            .and_then(|d| {
                let height = place.area.height;
                let old = Viewport::at(d.top, height);
                let rows =
                    old.distance_to(&mut p, v.top(), u32::from(height))?;
                let rows = i16::try_from(rows).ok()?;
                (rows != 0 && rows.unsigned_abs() < height).then_some(Shift {
                    top: place.area.y,
                    bottom: place.area.bottom(),
                    rows,
                })
            });
        Content {
            rows,
            at_end,
            whole,
            shift,
            top: v.top(),
            hit_cells,
            text,
            percent: pct,
        }
    }

    /// The last jump's landing, while the view is still where that jump put
    /// it and a message or a prompt covers the text's bottom row.
    fn covered_landing(&self) -> Option<Landing> {
        let covered = !self.opts.status_line
            && !matches!(self.bottom_row(), BottomRow::Text);
        self.landing
            .filter(|l| covered && l.top == self.file().viewport.top())
    }

    /// What the bottom row shows now.
    pub(super) fn bottom_row(&self) -> BottomRow<'_> {
        match (&self.mode, &self.message) {
            (Mode::Prompt(prompt), _) => BottomRow::Prompt(prompt),
            (_, Some(msg)) => BottomRow::Message(msg),
            _ if self.opts.status_line => BottomRow::Status,
            _ => BottomRow::Text,
        }
    }

    /// What the keys line gives the keys for: what the current file shows.
    fn keys_for(&mut self) -> KeysFor {
        let fv = self.file();
        let other = fv.views().map(|views| views.other);
        let beside = other.is_some();
        let (opening, paged, book) =
            (fv.opening.is_some(), fv.paged.is_some(), fv.book.is_some());
        let (table, edit) = (fv.table.is_some(), fv.editable);
        // One that couldn't be opened has nothing more to offer than one
        // still opening.
        if opening || fv.opening_failed.is_some() {
            KeysFor::Opening
        } else if paged {
            // A scan's pages have no text to find or to show.
            let find = !self.file_mut().pages_without_text();
            let reading =
                self.file().paged.as_ref().is_some_and(|p| p.fits_screen);
            KeysFor::Pages {
                text: beside && find,
                find,
                reading,
            }
        } else if book {
            KeysFor::BookText {
                pages: beside,
                cover: self.cover_on_screen(),
            }
        } else if fv.is_article {
            KeysFor::Article { source: beside }
        } else if fv.rendered.is_some() {
            KeysFor::Page {
                source: beside,
                article: fv.has_article_view(),
            }
        } else if table {
            KeysFor::Table { text: beside }
        } else if self.current_is_image() || self.picture_arriving() {
            KeysFor::Picture { source: beside }
        } else {
            KeysFor::Text {
                edit,
                preview: other == Some(View::Preview),
            }
        }
    }

    /// Draws what [`App::bottom_row`] says. With the keys line, the status
    /// line stays above it and a message or a prompt takes the keys line's
    /// place; without it, a message stands in the status row (or alone in
    /// the row, without the status line).
    fn draw_bottom_row(&mut self, f: &mut Frame, info: &StatusInfo) {
        let y = f.height() - 1;
        let two_lines = self.bottom() == Bottom::TwoLines;
        if two_lines {
            draw_status(
                f,
                y - 1,
                &status_segments(info, "", f.width()),
                info.percent,
            );
        }
        let hints = match (self.opts.hints, two_lines) {
            (false, _) => "",
            (true, true) => {
                let shows = self.keys_for();
                let headings = self.file().has_headings();
                self.keymap.keys_line(shows, headings)
            }
            (true, false) => {
                let picture = self.current_is_image();
                let fv = self.file();
                let other = fv.views().map(|views| views.other);
                let article = if fv.is_article {
                    Some(true)
                } else {
                    (fv.rendered.is_some() && fv.has_article_view())
                        .then_some(false)
                };
                self.keymap.hints(picture, other, article)
            }
        };
        let cursor = match self.bottom_row() {
            BottomRow::Prompt(prompt) => {
                let kind = prompt.kind;
                let count = kind.direction().and(self.search.count());
                let col = draw_prompt(
                    f,
                    y,
                    kind.label(),
                    &prompt.input,
                    kind.hint(),
                    count,
                );
                Some((col, y))
            }
            BottomRow::Message(msg)
                if self.opts.status_line && !two_lines =>
            {
                draw_message(f, y, &msg.text, msg.kind, info, hints);
                None
            }
            BottomRow::Message(msg) => {
                draw_lone_message(f, y, &msg.text, msg.kind);
                None
            }
            BottomRow::Status if two_lines => {
                draw_keys(f, y, hints);
                None
            }
            BottomRow::Status => {
                draw_status(
                    f,
                    y,
                    &status_segments(info, hints, f.width()),
                    info.percent,
                );
                None
            }
            BottomRow::Text => None,
        };
        self.cursor = cursor;
    }

    fn info_rows(&mut self, pct: Option<u8>) -> Vec<(&'static str, String)> {
        let graphics = self.graphics_said();
        let pages = self.book_info();
        let image = self.image_info();
        let arriving = self.arriving();
        let so_far = if arriving { " so far" } else { "" };
        let fv = self.file();
        // The program writing it waits until the reader reads on.
        let held = fv.stream.as_ref().is_some_and(Stream::holds_back);
        let waiting = if held {
            " (waiting for you to read on)"
        } else {
            ""
        };
        let mut rows = vec![("Name", fv.name.clone())];
        if self.files.len() > 1 {
            rows.push((
                "File",
                format!("{} of {}", self.current + 1, self.files.len()),
            ));
        }
        rows.push((
            "Size",
            format!("{} bytes{so_far}{waiting}", fv.doc.len_bytes()),
        ));
        // What is unpacked as it is read: how, and how large it is packed
        // (a file's size on disk; what came of a pipe so far).
        if let Some(stream) = &fv.stream
            && let Some((kind, size)) = stream.compressed()
        {
            let so_far = if stream.is_compressed_file() {
                ""
            } else {
                so_far
            };
            let size = decimal_size(size);
            rows.push((
                "Compressed",
                format!("{}, {size}{so_far}", kind.name()),
            ));
        }
        let counted = |n: Option<u64>| {
            n.map_or_else(
                || "counting…".to_owned(),
                |n| format!("{n}{so_far}"),
            )
        };
        if let Some(opening) = &fv.opening {
            rows.push((opening.called(), "opening…".to_owned()));
        } else if let Some((called, reason)) = &fv.opening_failed {
            rows.push((called, "can't be shown".to_owned()));
            rows.push(("Reason", reason.clone()));
        } else if let Some(pages) = pages {
            // A book tells what it is (before a page's preview, which its
            // text is too), and what draws its pages or its pictures.
            rows.extend(pages);
        } else if let Some(rendered) = &fv.rendered {
            // A page tells what it is: its format, title and encoding; and
            // what draws its pictures.
            rows.push(("Lines", counted(fv.doc.total_lines())));
            rows.extend(rendered.facts());
            if fv.pictures.is_some() {
                rows.push(("Graphics", graphics.to_owned()));
            }
        } else if let Some(image) = image {
            // An image has no lines and no syntax: what it is, and what
            // draws it, instead (a piped one: whether it is coming, or why
            // it can't be shown).
            rows.extend(image);
        } else if let Some(table) = &fv.table {
            // A table has rows, and what it tells of itself: its format,
            // columns, separator and header. What the preprocessor made is
            // said to be that, in the table's format.
            rows.push(("Rows", counted(fv.doc.total_lines())));
            let made = fv.made_from.is_some();
            rows.extend(table.facts().into_iter().map(|(label, value)| {
                match label {
                    "Format" if made => {
                        (label, format!("{LESSOPEN_OUTPUT} ({value})"))
                    }
                    _ => (label, value),
                }
            }));
            rows.extend(
                fv.encoding().map(|encoding| ("Encoding", encoding.said())),
            );
        } else {
            rows.push(("Lines", counted(fv.doc.total_lines())));
            // After a failure, until a highlighter is started again, the
            // colours are no longer kept right.
            let stopped = |name: String| {
                if fv.styling_stopped {
                    format!("{name} (stopped)")
                } else {
                    name
                }
            };
            let (language, format) = match &fv.stream {
                Some(stream) => {
                    (stream.language().map(str::to_owned), stream.format())
                }
                None => fv.on_disk.as_ref().map_or((None, None), |on_disk| {
                    (on_disk.language(), on_disk.format())
                }),
            };
            // Text that brings its own looks has no syntax: its format says
            // what it is. What the preprocessor made is said to be that.
            let format = fv
                .made_from
                .as_ref()
                .map_or(format, |_| Some(LESSOPEN_OUTPUT));
            rows.push(match (format, language) {
                (Some(format), _) => ("Format", stopped(format.to_owned())),
                (None, Some(name)) => ("Syntax", stopped(name)),
                (None, None) => ("Syntax", "plain text".to_owned()),
            });
            rows.extend(
                fv.encoding().map(|encoding| ("Encoding", encoding.said())),
            );
        }
        // Text still arriving has no end to measure the position by.
        if let Some(pct) = pct {
            rows.push(("Position", format!("{pct}%")));
        }
        let config = self.config_file.as_deref().unwrap_or("none");
        rows.push(("Config", config.to_owned()));
        rows
    }

    /// Lays out the next screen in the direction of travel, so paging there
    /// finds it ready. Uses the layout of the last frame.
    pub(super) fn lay_out_next_screen(&mut self) {
        let Some(drawn) = self.drawn else {
            return;
        };
        let height = i64::from(drawn.height());
        let rows = match self.travel {
            Direction::Forward => height,
            Direction::Backward => -height,
        };
        let fv = &mut self.files[self.current];
        let mut ahead = fv.viewport;
        let (_, mut p) = fv.parts(drawn.geometry.place.opts);
        ahead.scroll(&mut p, rows);
        // Only the layouts this leaves in the cache matter, and how far it
        // read: text still arriving is read ahead of that too.
        let last = ahead.visible_rows(&mut p).last().map(|r| r.block.0);
        if let (Some(stream), Some(last)) = (&fv.stream, last) {
            stream.want(last);
        }
        self.collect_read_errors();
        self.collect_styling_failures();
    }
}

/// `bytes` as people read a size: under 1000 as `N bytes`, else in kB, MB,
/// GB or TB (powers of 1000) with one decimal.
fn decimal_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let units = ["kB", "MB", "GB", "TB"];
    let mut scale = 1000u128;
    for (i, unit) in units.iter().enumerate() {
        // In tenths, rounded: a size that rounds to 1000 goes to the next
        // unit.
        let tenths = (u128::from(bytes) * 10 + scale / 2) / scale;
        if tenths < 10_000 || i == units.len() - 1 {
            return format!("{}.{} {unit}", tenths / 10, tenths % 10);
        }
        scale *= 1000;
    }
    unreachable!("the last unit takes any size")
}

/// Whether the viewport's top row is the document's first row.
fn shows_first_row(v: &Viewport, p: &mut Pane) -> bool {
    let Some(first) = p.doc.first() else {
        return true;
    };
    let top = v.top();
    top.block == first && p.layout(first).row_containing(top.offset) == 0
}

/// Whether any visible chopped line continues past the right edge of text
/// shown `width` columns wide, a formed line's lead counted before its
/// text. Each row is walked from near that edge to the first glyph past it.
fn extends_past(
    rows: &[VisibleRow],
    p: &mut Pane,
    hscroll: u32,
    width: u16,
) -> bool {
    let limit = hscroll.saturating_add(u32::from(width));
    rows.iter().any(|r| {
        let block = p.doc.block(r.block);
        let layout = p.layout(r.block);
        let (Some(line), Some(row)) =
            (block.as_line(), layout.rows.get(r.row))
        else {
            return false;
        };
        let (lead, opts) = text_after_lead(&block, r.row, p.opts);
        let from =
            layout.place_before_column(r.row, limit.saturating_sub(lead));
        let mut cols = from.col + lead;
        line.glyphs_from(*row, from, opts).any(|g| {
            cols += u32::from(g.width);
            cols > limit
        })
    })
}

/// The bytes a visible row stands for: its block's bytes, split in
/// proportion to the row's share of the block's text.
fn row_bytes(r: &VisibleRow, p: &mut Pane) -> (f64, f64) {
    let (start, end) = block_bytes(p.doc, r.block);
    let layout = p.layout(r.block);
    let text = layout.rows.last().map_or(0, |row| row.end);
    match layout.rows.get(r.row) {
        Some(row) if text > 0 => {
            let at = |offset: u32| {
                start + (end - start) * f64::from(offset) / f64::from(text)
            };
            (at(row.start), at(row.end))
        }
        _ => (start, end),
    }
}

/// Where the screen is, 0 at the start to 1 at the end: the
/// bytes above its top row over all the bytes not on it.
fn reading_position(rows: &[VisibleRow], p: &mut Pane) -> f64 {
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
        return 0.0;
    };
    let above = row_bytes(first, p).0;
    let below = p.doc.len_bytes() as f64 - row_bytes(last, p).1;
    let off_screen = above + below.max(0.0);
    if off_screen <= 0.0 {
        0.0
    } else {
        above / off_screen
    }
}
