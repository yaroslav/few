//! View options and files: the toggles, the columns left of the text
//! sliding in and out, and switching to another file.

use few_doc::Direction;
use few_opts::Toggle;

use super::{App, Command, FileView};
use crate::anim::{AnimSpec, MoveKind};
use crate::effects::Effects;

impl App {
    /// `-S` / `-N` / `-i` (also `w` and `l`), with less's message for the
    /// new state. In a table, `-S` and `w` wrap its long cells or cut them
    /// (see [`App::toggle_table_wrap`]); in a page's preview, whose text
    /// always wraps, they show its tables at their widest or fitted (see
    /// [`App::toggle_tables_widest`]).
    pub(super) fn toggle(&mut self, toggle: Toggle) {
        self.finish_scroll();
        let page = toggle == Toggle::Chop && self.file().rendered.is_some();
        let table =
            toggle == Toggle::Chop && (self.file().table.is_some() || page);
        let message = if page {
            self.toggle_tables_widest()
        } else if table {
            self.toggle_table_wrap()
        } else {
            self.opts.toggle(toggle)
        };
        self.notice(message);
        self.redraw = true;
        if matches!(toggle, Toggle::Chop | Toggle::LineNumbers) {
            // The text reflows: cells and rows a flash was set on are stale.
            self.cancel_pulse();
        }
        match toggle {
            // A table's rows are kept laid out each way.
            Toggle::Chop if table => {}
            Toggle::Chop => {
                let mut reflow = |fv: &mut FileView| {
                    // A picture, and pages, pan whether lines are cut or
                    // not.
                    if !fv.image.seen_as_picture() && fv.paged.is_none() {
                        fv.hscroll = 0;
                    }
                    fv.layouts.clear();
                };
                // The view a file doesn't show too.
                for fv in &mut self.files {
                    reflow(fv);
                    fv.each_aside_mut(&mut reflow);
                }
            }
            Toggle::LineNumbers => self.slide_gutter(),
            Toggle::IgnoreCase => self.recompile_for_case(),
        }
    }

    /// Line numbers were just turned on or off: the text takes its new
    /// width at once, and the gutter slides in from its left edge (the
    /// area's, or the mark column's) or out past it, from wherever a slide
    /// still running has got to.
    fn slide_gutter(&mut self) {
        // Also sizes the gutter from an estimate when the count is pending.
        let place = self.placement();
        let gutter = self.gutter_at(&place);
        let on = self.opts.line_numbers;
        let from = match self.anim.gutter_slide() {
            Some(s) if s.width == gutter => s.hidden,
            _ if on => gutter,
            _ => 0,
        };
        let to = if on { 0 } else { gutter };
        let columns = if on {
            i64::from(gutter)
        } else {
            -i64::from(gutter)
        };
        match self.slide_spec(columns) {
            Some(spec) => self.anim.slide_gutter(gutter, from, to, spec),
            None => self.anim.finish_gutter_slide(),
        }
    }

    /// A file's first mark: the text takes its narrower width at once, and
    /// the mark column slides in from the area's left edge, pushing the
    /// gutter and the text along.
    pub(super) fn slide_marks_in(&mut self) {
        let width = self.placement().left.marks();
        if let Some(spec) = self.slide_spec(i64::from(width)) {
            self.anim.slide_marks(width, width, 0, spec);
        }
    }

    /// How a column `columns` wide slides in (out when negative), as the
    /// policy says; `None` when it changes at once.
    fn slide_spec(&self, columns: i64) -> Option<AnimSpec> {
        self.anim
            .spec(MoveKind::Gutter, columns, self.content_height())
    }

    pub(super) fn switch_file(
        &mut self,
        dir: Direction,
        out: &mut Vec<Command>,
    ) {
        let target = match dir {
            Direction::Forward => {
                Some(self.current + 1).filter(|t| *t < self.files.len())
            }
            Direction::Backward => self.current.checked_sub(1),
        };
        let Some(target) = target else {
            let msg = match dir {
                Direction::Forward => "This is the last file",
                Direction::Backward => "This is the first file",
            };
            self.notice(msg);
            return;
        };
        self.search.forget_position();
        self.stop_waiting();
        self.leave_given(out);
        self.finish_scroll();
        // What few unpacked of a compressed file goes once it is left.
        self.file_mut().let_go_of_unpacked();
        self.anim.finish_slides();
        self.cancel_pulse();
        self.landing = None;
        self.book_landing = None;
        // Only the file shown is highlighted: the one left stops (its thread
        // is joined), and takes up again from where it got to when shown.
        self.files[self.current].highlighter = None;
        self.leave_image(target);
        self.current = target;
        let first = !std::mem::replace(&mut self.files[target].shown, true);
        self.redraw = true;
        self.anim.start_effect(
            self.colors.both(),
            self.content_area(),
            Effects::file_switched,
        );
        // It may have changed while another file was shown: read again, it
        // is counted and highlighted anew already.
        let before = out.len();
        self.check_file(out);
        if first {
            self.open_at_main_content();
            self.open_as_the_article(out);
        }
        let reread = out[before..].iter().any(|c| {
            matches!(
                c,
                Command::RestartIndexing { file } if *file == target
            )
        });
        if !reread {
            out.push(if first {
                Command::RestartIndexing { file: target }
            } else {
                Command::RestartStyling { file: target }
            });
        }
        // The startup commands that waited for this file to open run now
        // that it shows opened.
        let fv = self.file();
        if self.start_waits == Some(target)
            && fv.opening.is_none()
            && fv.opening_failed.is_none()
        {
            self.start_commands(out);
            return;
        }
        // Decided once, whenever the file shows after the terminal told.
        self.prefer_text_without_graphics(out);
    }
}
