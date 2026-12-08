//! Keys and the wheel: what each action does, in the text and while the help
//! is open.

use std::sync::Arc;
use std::time::Duration;

use few_doc::{Anchor, Book, BookView, Direction, LineNumber, Viewport};
use few_opts::Toggle;
use few_term::{KeyEvent, MouseEvent};

use super::stream::waiting_for_line;
use super::zoom::ZoomStep;
use super::{App, Command, Mode, Original, PromptKind, Stream};
use crate::anim::MoveKind;
use crate::keymap::{Action, Resolved};
use crate::origin::{BookKind, names_standard_input};
use crate::ui::box_max_scroll;

/// Rows one wheel notch scrolls.
const WHEEL_ROWS: i64 = 3;

/// A count as a row or column distance.
fn amount(count: Option<u64>, default: i64) -> i64 {
    count.map_or(default, |c| i64::try_from(c).unwrap_or(i64::MAX))
}

/// The rows a scrolling action moves (negative: up) given `count`, a page
/// being `page` rows; `None` for other actions.
fn scroll_rows(
    action: Action,
    count: Option<u64>,
    page: i64,
) -> Option<(MoveKind, i64)> {
    let half = (page / 2).max(1);
    Some(match action {
        Action::LineDown => (MoveKind::Line, amount(count, 1)),
        Action::LineUp => (MoveKind::Line, -amount(count, 1)),
        Action::PageDown => (MoveKind::Page, amount(count, page)),
        Action::PageUp => (MoveKind::Page, -amount(count, page)),
        Action::HalfDown => (MoveKind::HalfPage, amount(count, half)),
        Action::HalfUp => (MoveKind::HalfPage, -amount(count, half)),
        _ => return None,
    })
}

impl App {
    pub(super) fn on_key(&mut self, k: KeyEvent, out: &mut Vec<Command>) {
        match self.mode {
            Mode::Prompt(_) => self.prompt_key(k, out),
            // Any key closes the info box.
            Mode::Info => self.set_mode(Mode::Normal),
            Mode::Contents { .. } => self.contents_key(k),
            Mode::Help { .. } | Mode::Normal => {
                let picture = self.picture_keys();
                let Resolved::Action { action, count, arg } =
                    self.resolver.feed(&self.keymap, k, picture)
                else {
                    return;
                };
                if matches!(self.mode, Mode::Help { .. }) {
                    self.help_action(action, count);
                } else {
                    self.perform(action, count, arg, out);
                }
            }
        }
    }

    pub(super) fn on_wheel(&mut self, m: MouseEvent) {
        let rows = match m {
            MouseEvent::WheelDown { .. } => WHEEL_ROWS,
            MouseEvent::WheelUp { .. } => -WHEEL_ROWS,
        };
        match self.mode {
            Mode::Help { scroll } => {
                self.scroll_help(i64::from(scroll) + rows)
            }
            Mode::Contents { .. } => self.contents_wheel(rows),
            Mode::Info => {}
            Mode::Normal | Mode::Prompt(_) => {
                self.move_rows(MoveKind::Line, rows)
            }
        }
    }

    fn perform(
        &mut self,
        action: Action,
        count: Option<u64>,
        arg: Option<char>,
        out: &mut Vec<Command>,
    ) {
        if action.reads_position() {
            self.finish_scroll();
        }
        // A comic's page keys turn a spread at a time, whatever its height.
        let turn = match action {
            Action::PageDown => Some(Direction::Forward),
            Action::PageUp => Some(Direction::Backward),
            _ => None,
        };
        if let Some(way) = turn.filter(|_| count.is_none())
            && self.turns_spreads()
        {
            self.turn_spread(way);
            return;
        }
        let page = i64::from(self.view_height().max(1));
        if let Some((kind, rows)) = scroll_rows(action, count, page) {
            self.move_rows(kind, rows);
            return;
        }
        match action {
            // Moved by the scroll table above.
            Action::LineDown
            | Action::LineUp
            | Action::PageDown
            | Action::PageUp
            | Action::HalfDown
            | Action::HalfUp => {}
            Action::Top => _ = self.move_jump(Viewport::to_top),
            Action::Bottom => {
                let top = self.move_jump(Viewport::to_bottom);
                self.stay_at_the_end();
                // A book's last parts not read yet: the end is shown again as
                // they come.
                self.landed_at_the_end(top);
            }
            Action::GotoLine => {
                self.stop_waiting();
                let n = count.unwrap_or(1);
                // Past what came of text still arriving: it waits for the
                // line to come, reading on.
                if self.arriving()
                    && self.file().doc.block_for_line(n.max(1)).is_none()
                {
                    self.notice(waiting_for_line(n));
                    self.await_line(n);
                } else {
                    self.goto_line(n);
                }
            }
            Action::GotoPercent => {
                let pct = count.unwrap_or(0).min(100);
                let f = pct as f64 / 100.0;
                // A share of text still arriving is known only at its end.
                if self.arriving() && pct > 0 {
                    self.stop_waiting();
                    self.await_share(f);
                } else if self.turns_spreads()
                    && let Some(spread) = self.file().doc.seek_fraction(f)
                {
                    // A comic at the fit: the spread holding that share of
                    // its pages, whole.
                    self.move_jump(|v, p| v.goto(p, Anchor::start(spread)));
                } else {
                    let top = self.move_jump(|v, p| v.to_fraction(p, f));
                    // A book's part not read yet is shown from its start
                    // meanwhile.
                    self.landed_on_share(f, top);
                }
            }
            Action::LinePrompt => {
                if let Some(c) = arg {
                    self.open_prompt(PromptKind::Line, &c.to_string());
                }
            }
            Action::Left => self.sideways(Direction::Backward, count),
            Action::Right => self.sideways(Direction::Forward, count),
            Action::Find
            | Action::FindBackward
            | Action::FindNext
            | Action::FindPrev
                if let Some(called) = self.has_no_text() =>
            {
                self.notice(format!("This {called} has no text to search"));
            }
            Action::Find => self.open_prompt(PromptKind::Find, ""),
            Action::FindBackward => {
                self.open_prompt(PromptKind::FindBackward, "")
            }
            Action::FindNext => self.find_next(false, out),
            Action::FindPrev => self.find_next(true, out),
            Action::ClearHighlight => self.search.clear_highlight(),
            Action::ToggleWrap => self.toggle(Toggle::Chop),
            Action::ToggleLineNumbers => self.toggle(Toggle::LineNumbers),
            Action::OptionPrompt => self.open_prompt(PromptKind::Option, ""),
            Action::SetMark => {
                if let Some(c) = arg {
                    self.set_mark(c);
                }
            }
            Action::GotoMark => {
                let Some(c) = arg else { return };
                match self.file().marks.get(c) {
                    Some(spot) => {
                        self.stop_waiting();
                        if !self.await_spot(spot, Some(c)) {
                            self.go_to_spot(spot);
                        }
                    }
                    None => self.error(format!("No mark '{c}'")),
                }
            }
            Action::PrevPosition => {
                if let Some(spot) = self.file().prev_pos {
                    self.stop_waiting();
                    if !self.await_spot(spot, None) {
                        self.go_to_spot(spot);
                    }
                }
            }
            Action::NextFile => self.switch_file(Direction::Forward, out),
            Action::PrevFile => self.switch_file(Direction::Backward, out),
            Action::SwitchView => self.switch_view(out),
            Action::ArticleView => self.article_view(out),
            Action::Follow => self.follow(),
            Action::Redraw => {
                self.redraw = true;
                out.push(Command::FullRedraw);
            }
            Action::Reload => self.reload_now(out),
            Action::Edit => self.edit(out),
            Action::Info => self.set_mode(Mode::Info),
            Action::Help => {
                // The help lists the keys of headings where there are any.
                self.file_mut().headings();
                self.set_mode(Mode::Help { scroll: 0 });
            }
            Action::Quit => self.quit(out),
            Action::Esc => {
                if !self.cancel_work() {
                    self.quit(out);
                }
            }
            Action::CtrlC => {
                if !self.cancel_work() && self.keymap.ctrl_c_quits() {
                    self.quit(out);
                }
            }
            Action::Suspend => out.push(Command::Suspend),
            Action::ZoomIn => self.zoom(ZoomStep::In, count),
            Action::ZoomOut => self.zoom(ZoomStep::Out, count),
            Action::ZoomReset => self.zoom(ZoomStep::Reset, count),
            Action::FlipReading => self.flip_reading(),
            Action::NextHeading => {
                self.go_by_headings(Direction::Forward, count)
            }
            Action::PreviousHeading => {
                self.go_by_headings(Direction::Backward, count)
            }
            Action::Contents => self.open_contents(),
        }
    }

    /// Enter in the line prompt: `$` does what `G` does, a number what
    /// `<n>g` does (one too big to hold is past the end); an empty prompt
    /// goes nowhere.
    pub(super) fn goto_typed_line(
        &mut self,
        input: &str,
        out: &mut Vec<Command>,
    ) {
        match input {
            "" => {}
            "$" => self.perform(Action::Bottom, None, None, out),
            digits => {
                let n = digits.parse().unwrap_or(u64::MAX);
                self.perform(Action::GotoLine, Some(n), None, out);
            }
        }
    }

    /// `e` (`v` in the less preset): the file opened by path goes to the
    /// editor, at the line being read; standard input and pipes can't, nor
    /// a file opened by a path to standard input (`/dev/stdin`). For what
    /// the `LESSOPEN` preprocessor made, the file it was given goes (never
    /// a file it named in its place).
    fn edit(&mut self, out: &mut Vec<Command>) {
        let fv = self.file();
        // Only a book of both views, its pages and its text, is a file an
        // editor shows (a PDF's file is still edited): neither a book of text
        // nor a comic, nor one that couldn't be opened.
        let failed_book = (fv.opening_failed.as_ref())
            .is_some_and(|(called, _)| BookKind::no_editor_shows(called));
        let one_view = |book: &Arc<dyn Book>| {
            !(book.has(BookView::Pages) && book.has(BookView::Text))
        };
        if failed_book || fv.book.as_ref().is_some_and(one_view) {
            self.error(format!("Can't edit {}", fv.name));
            return;
        }
        let path = fv.edited_path();
        let Some(path) = path else {
            // An editor would show the compressed bytes.
            if fv.made_from.is_none()
                && fv.stream.as_ref().is_some_and(Stream::is_compressed_file)
            {
                self.error("Can't edit a compressed file");
                return;
            }
            let name = match (&fv.made_from, &fv.stream) {
                (Some(Original::StandardInput), _) => {
                    "standard input".to_owned()
                }
                (_, Some(stream)) => stream.called(&fv.name),
                (_, None) => fv.name.clone(),
            };
            self.error(format!("Can't edit {name}"));
            return;
        };
        if names_standard_input(path) {
            self.error("Can't edit standard input");
            return;
        }
        let path = path.to_owned();
        let line = self.line_being_read();
        out.push(Command::Edit { path, line });
    }

    /// `o`: a comic's pages read the other way, right to left or left to
    /// right, which it says; each spread on screen is drawn anew, its drawing
    /// the other way showing until then (the drawings wanted read as the book
    /// does, see [`DrawingWanted`]). The way asked stays through a reload.
    /// Anywhere else it does nothing and says nothing.
    ///
    /// [`DrawingWanted`]: super::drawings::DrawingWanted
    fn flip_reading(&mut self) {
        let fv = self.file();
        let Some(book) = fv.book.clone().filter(|_| fv.paged.is_some())
        else {
            return;
        };
        let Some(reading) = book.reading() else {
            return;
        };
        let other = reading.flipped();
        book.set_reading(other);
        let fv = self.file_mut();
        fv.reading_asked = Some(other);
        if let Some(pages) = fv.paged.as_deref_mut() {
            pages.read = Some(other);
        }
        self.notice(format!("Reading {}", other.name()));
    }

    /// What the current file is called (`PDF`, `DjVu`) when it is a book of
    /// pages known to have no text (a scan): nothing in it can be searched.
    /// Asked without waiting: while that isn't known yet, it is searched as
    /// any.
    fn has_no_text(&self) -> Option<&'static str> {
        let book = self.file().book.as_ref()?;
        // A book of text has text: only one of pages may be scans.
        (book.has(BookView::Pages)
            && book.has_text(Duration::ZERO) == Some(false))
        .then(|| book.called())
    }

    /// The line being read: the one holding the middle row of the text, or
    /// the last line shown when the text ends above it; in a table, whose
    /// rows are records numbered apart from the file's lines, the line the
    /// record on top starts on. `None` when its number is not counted yet
    /// (in a table, before the walk through the records got there), or for
    /// a picture, which has no lines, and for a PDF, whose numbers are its
    /// pages.
    fn line_being_read(&mut self) -> Option<u64> {
        let fv = self.file();
        // An article's blocks come from no line of the file.
        if fv.book.is_some() || fv.is_article {
            return None;
        }
        if let Some(table) = &fv.table {
            return match table.source_line(fv.viewport.top().block) {
                LineNumber::Known(n) => Some(n),
                LineNumber::Pending | LineNumber::NotApplicable => None,
            };
        }
        let middle = usize::from(self.view_height() / 2);
        let rows = self.with_view(|v, p| v.visible_rows(p));
        let row = rows.get(middle).or(rows.last())?;
        // A preview: the line of its source the row's block came from.
        if let Some(rendered) = &self.file().rendered {
            return Some(rendered.source_line(row.block));
        }
        match self.file().doc.line_holding(row.block) {
            LineNumber::Known(n) => Some(n),
            LineNumber::Pending | LineNumber::NotApplicable => None,
        }
    }

    /// Keys while the help is open: movement scrolls it, quit keys close it.
    fn help_action(&mut self, action: Action, count: Option<u64>) {
        let Mode::Help { scroll } = self.mode else {
            return;
        };
        let scroll = i64::from(scroll);
        let page = i64::from(self.content_height().saturating_sub(2).max(1));
        let to = match action {
            Action::Top => 0,
            Action::Bottom => i64::MAX,
            Action::Help | Action::Quit | Action::Esc | Action::CtrlC => {
                self.set_mode(Mode::Normal);
                return;
            }
            _ => match scroll_rows(action, count, page) {
                Some((_, rows)) => scroll.saturating_add(rows),
                None => return,
            },
        };
        self.scroll_help(to);
    }

    fn scroll_help(&mut self, to: i64) {
        let max =
            box_max_scroll(self.help().row_count(), self.content_height());
        let scroll =
            u16::try_from(to.clamp(0, i64::from(max))).unwrap_or(max);
        self.mode = Mode::Help { scroll };
    }

    /// Esc and Ctrl+C first: cancel a search, a wait (for line counting, or
    /// a start command's for text still arriving, which this very key
    /// stopped) or following. Returns whether there was any; only when
    /// there was none do they quit (Ctrl+C in the less preset only with
    /// `-K`).
    fn cancel_work(&mut self) -> bool {
        let searching = self.search.cancel_find();
        let start_waited = std::mem::take(&mut self.wait_stopped_by_key);
        let waiting = self.pending_line.take().is_some() || start_waited;
        let following = self.follow.is_on();
        self.follow.stop();
        let cancelled = searching || waiting || following;
        if cancelled {
            self.message = None;
        }
        cancelled
    }
}
