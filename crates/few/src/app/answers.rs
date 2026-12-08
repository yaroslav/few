//! Answers the terminal owes few: to the colour query after the first
//! frame, and to the question about its images. Before the editor gets the
//! terminal, the runtime takes in what comes while they are waited for: an
//! answer that comes once the editor has the terminal is read by it as
//! typing. An answer slower than the wait still reaches the editor.

use std::time::{Duration, Instant};

use super::App;
use super::images::ANSWER_WAIT;

impl App {
    /// The runtime asked the terminal for its colours (OSC 10, then 11):
    /// their answers are waited for from now.
    pub fn asked_colours(&mut self) {
        self.colours_owed = Some(self.anim.now() + ANSWER_WAIT);
    }

    /// The terminal's colour `code` (OSC 10 or 11) came: the background's,
    /// asked last, is the last answer owed.
    pub(super) fn colour_answered(&mut self, code: u16) {
        if code == 11 {
            self.colours_owed = None;
        }
    }

    /// How much longer answers the terminal still owes few are waited
    /// for: each question's for as long as a picture waits for them, from
    /// when it was asked, or until its last answer came. `None` when
    /// nothing is owed, or every wait is over.
    pub fn answers_owed(&self) -> Option<Duration> {
        let now = self.anim.now();
        [self.colours_owed, self.image_answers_owed()]
            .into_iter()
            .flatten()
            .filter(|&until: &Instant| until > now)
            .max()
            .map(|until| until - now)
    }
}
