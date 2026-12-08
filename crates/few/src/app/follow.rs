//! Follow mode: showing the end of a file as it grows, looking at the file
//! on ticks; text still arriving (standard input) says itself when it grows.
//! `G` on such text keeps the view at its end the same way.

use std::time::{Duration, Instant};

use few_doc::{Refresh, Viewport};

use super::reload::{Change, Found, ReloadCause, past_the_end};
use super::{App, Command};

/// How often follow mode checks whether the file changed.
const FOLLOW_POLL: Duration = Duration::from_millis(250);

/// Follow mode's state: on or off, and the time of its last poll.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Follow {
    on: bool,
    /// The view stays at the end of text still arriving (`G` there), as in
    /// follow mode, until it is moved away.
    pinned: bool,
    /// When the file was last looked at; `None` before the first poll.
    polled: Option<Instant>,
}

impl Follow {
    /// Turns follow mode on; its first poll is due at once.
    pub(super) fn start(&mut self) {
        self.on = true;
        self.polled = None;
    }

    /// Keeps the view at the end of text still arriving, until [`stop`].
    ///
    /// [`stop`]: Follow::stop
    pub(super) fn pin(&mut self) {
        self.pinned = true;
    }

    /// Turns follow mode off, and lets the view leave the end.
    pub(super) fn stop(&mut self) {
        self.on = false;
        self.pinned = false;
        self.polled = None;
    }

    /// Whether the view moves to each new end: following, or `G` on text
    /// still arriving.
    #[must_use]
    pub(super) fn keeps_the_end(&self) -> bool {
        self.on || self.pinned
    }

    /// Whether follow mode is on.
    #[must_use]
    pub(super) fn is_on(&self) -> bool {
        self.on
    }

    /// When the next poll is due: [`FOLLOW_POLL`] after the last one, or
    /// `now()` before the first. `None` while follow mode is off.
    #[must_use]
    pub(super) fn next_poll(
        &self,
        now: impl FnOnce() -> Instant,
    ) -> Option<Instant> {
        self.on
            .then(|| self.polled.map_or_else(now, |t| t + FOLLOW_POLL))
    }

    /// Whether a poll is due at `now` (at most every [`FOLLOW_POLL`]); one
    /// that is counts as done at `now`.
    pub(super) fn poll_due(&mut self, now: Instant) -> bool {
        if !self.on || self.polled.is_some_and(|t| now < t + FOLLOW_POLL) {
            return false;
        }
        self.polled = Some(now);
        true
    }
}

impl App {
    /// `F`: shows the end and follows the file as it grows. Text that came
    /// through a pipe and ended can't grow: `F` just shows its end.
    pub(super) fn follow(&mut self) {
        self.pending_line = None;
        if self.arrived_in_full() {
            self.follow.stop();
        } else {
            self.follow.start();
        }
        self.jump(Viewport::to_bottom);
    }

    /// A tick: the next animation frame, and a follow poll when due.
    pub(super) fn on_tick(&mut self, now: Instant, out: &mut Vec<Command>) {
        self.tick_animation(now);
        self.poll_follow(now, out);
        self.answer_overdue(now);
        self.ahead_overdue(now);
        self.prefer_text_without_graphics(out);
    }

    /// Polls the followed file when a poll is due and shows its end: lines
    /// added are taken in quietly, anything else reads the file anew (so no
    /// old text is ever shown with new) and says so. Text still arriving is
    /// never polled: it says when it grows.
    fn poll_follow(&mut self, now: Instant, out: &mut Vec<Command>) {
        if self.arriving() || !self.follow.poll_due(now) {
            return;
        }
        // Before reading: a write in between is taken in by the next look.
        let look = self.look();
        let found = self.look_at_the_file(look.as_ref());
        let dropped = match (found, look) {
            (Found::Nothing, _) => return,
            (Found::Appended, _) => {
                // The glide's rows and anchor belong to the text as it was.
                self.finish_scroll();
                self.reloaded(Change::Appended, out);
                self.show_the_end();
                return;
            }
            (Found::Retold, _) => {
                self.retold(out);
                self.show_the_end();
                return;
            }
            (Found::ReadAnew(change), _) => {
                self.finish_scroll();
                let dropped = self.taken_anew(out);
                if change == Refresh::Shrank {
                    self.notice(format!(
                        "The file got shorter, reloaded{}",
                        past_the_end(&dropped)
                    ));
                    return;
                }
                dropped
            }
            (Found::Reopen, Some(look)) => {
                match self.take_in(look, ReloadCause::Check, out) {
                    Some(dropped) => dropped,
                    None => return,
                }
            }
            // Only a look by name finds a file to open again.
            (Found::Reopen, None) => return,
        };
        self.notice(format!(
            "The file changed on disk, reloaded{}",
            past_the_end(&dropped)
        ));
    }
}
