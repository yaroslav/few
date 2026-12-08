//! Options the pager flips while it runs.

use crate::{CaseOpt, Options};

/// An option the pager flips while it runs: `-S`, `-N` and `-i` typed after
/// `-`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toggle {
    /// `-S`: cut long lines, or wrap them again.
    Chop,
    /// `-N`: show or hide line numbers.
    LineNumbers,
    /// `-i`: ignore case unless the pattern has capitals, or make case
    /// significant again (also after `-I`).
    IgnoreCase,
}

impl Toggle {
    /// The toggle for a letter typed after `-`, or `None` for an option
    /// that cannot change while the pager runs.
    #[must_use]
    pub const fn from_letter(letter: char) -> Option<Toggle> {
        match letter {
            'S' => Some(Toggle::Chop),
            'N' => Some(Toggle::LineNumbers),
            'i' => Some(Toggle::IgnoreCase),
            _ => None,
        }
    }
}

impl Options {
    /// Flips `toggle`; less's message for the new state.
    pub fn toggle(&mut self, toggle: Toggle) -> &'static str {
        match toggle {
            Toggle::Chop => {
                self.chop = !self.chop;
                if self.chop {
                    "Wrapping off"
                } else {
                    "Wrapping on"
                }
            }
            Toggle::LineNumbers => {
                self.line_numbers = !self.line_numbers;
                if self.line_numbers {
                    "Line numbers on"
                } else {
                    "Line numbers off"
                }
            }
            Toggle::IgnoreCase => {
                if matches!(
                    self.case,
                    Some(CaseOpt::Smart | CaseOpt::Insensitive)
                ) {
                    self.case = None;
                    "Case is significant in searches"
                } else {
                    self.case = Some(CaseOpt::Smart);
                    "Ignore case in searches"
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_flip_one_setting_and_say_what_it_is_now() {
        let mut o = Options::default();
        let steps = [
            (Toggle::Chop, "Wrapping off"),
            (Toggle::Chop, "Wrapping on"),
            (Toggle::LineNumbers, "Line numbers on"),
            (Toggle::LineNumbers, "Line numbers off"),
            (Toggle::IgnoreCase, "Ignore case in searches"),
            (Toggle::IgnoreCase, "Case is significant in searches"),
        ];
        for (toggle, said) in steps {
            assert_eq!(o.toggle(toggle), said, "{toggle:?}");
        }
        assert_eq!(o, Options::default(), "two of each undo each other");
        // Only `-S`, `-N` and `-i` toggle while few runs.
        let letters: String = (0..=127u8)
            .map(char::from)
            .filter(|&c| Toggle::from_letter(c).is_some())
            .collect();
        assert_eq!(letters, "NSi");
    }
}
