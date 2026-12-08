use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use regex::{Regex, RegexBuilder};

use crate::ids::Anchor;

/// Whether a search tells upper and lower case apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseMode {
    /// Case matters.
    Sensitive,
    /// Case-insensitive unless the pattern contains an uppercase character.
    Smart,
    /// Case never matters.
    Insensitive,
}

/// A search pattern and the regex compiled from it under a case mode.
#[derive(Clone, Debug)]
pub struct Query {
    pattern: String,
    regex: Regex,
}

impl Query {
    /// Compiles `pattern` under `case`.
    ///
    /// # Errors
    ///
    /// When `pattern` is not a valid regex.
    pub fn new(pattern: &str, case: CaseMode) -> Result<Query, regex::Error> {
        let insensitive = match case {
            CaseMode::Sensitive => false,
            CaseMode::Insensitive => true,
            CaseMode::Smart => !pattern.chars().any(char::is_uppercase),
        };
        let regex = RegexBuilder::new(pattern)
            .case_insensitive(insensitive)
            .build()?;
        Ok(Query {
            pattern: pattern.to_string(),
            regex,
        })
    }

    /// The pattern as the user typed it.
    #[must_use]
    #[inline]
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// The compiled pattern.
    #[must_use]
    #[inline]
    pub fn regex(&self) -> &Regex {
        &self.regex
    }
}

/// Which way a search or a walk over rows goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Toward the end of the document.
    Forward,
    /// Toward the start of the document.
    Backward,
}

impl Direction {
    /// The opposite direction.
    #[must_use]
    pub const fn reversed(self) -> Direction {
        match self {
            Direction::Forward => Direction::Backward,
            Direction::Backward => Direction::Forward,
        }
    }

    /// Whether a scan in this direction that ends at `bound` covers `pos`:
    /// going forward, positions before `bound`; going backward, positions at
    /// or after it.
    #[must_use]
    #[inline]
    pub fn within(self, pos: Anchor, bound: Anchor) -> bool {
        match self {
            Direction::Forward => pos < bound,
            Direction::Backward => pos >= bound,
        }
    }
}

/// A search hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    /// Where the match starts.
    pub anchor: Anchor,
    /// Its length in bytes of display text.
    pub len: u32,
}

/// What a search callback asks for next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Keep searching.
    Continue,
    /// End the search.
    Stop,
}

/// Cancellation by generation: trips once the shared counter changes.
#[derive(Clone, Debug)]
pub struct Cancel {
    generation: Arc<AtomicU64>,
    snapshot: u64,
}

impl Cancel {
    /// A token for the counter's current value.
    #[must_use]
    pub fn new(generation: Arc<AtomicU64>) -> Cancel {
        let snapshot = generation.load(Ordering::SeqCst);
        Cancel {
            generation,
            snapshot,
        }
    }

    /// Whether the counter has moved on since the token was made.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.generation.load(Ordering::SeqCst) != self.snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn smart_case_ignores_case_for_lowercase_and_a_new_generation_cancels() {
        let matches = |pattern, mode| {
            Query::new(pattern, mode).unwrap().regex().is_match("FOO")
        };
        assert!(matches("foo", CaseMode::Smart));
        assert!(!matches("Foo", CaseMode::Smart));
        assert!(matches("Foo", CaseMode::Insensitive));
        assert!(!matches("foo", CaseMode::Sensitive));

        {
            let generation = Arc::new(AtomicU64::new(7));
            let c = Cancel::new(generation.clone());
            assert!(!c.is_cancelled());
            generation.fetch_add(1, Ordering::SeqCst);
            assert!(c.is_cancelled());
        }
    }
}
