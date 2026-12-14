//! References to local files, and what is known of each: a reference is a
//! link only once a worker found its file. Where it is looked for is
//! decided here; the worker only looks.
//!
//! A reference is looked up when a glyph of it is drawn. What one frame
//! does is bounded, so a screen of more references than a file keeps never
//! makes the frame forget what it found itself, and looking for files
//! never piles up: a frame looks up at most [`LOOKUPS_PER_FRAME`]
//! references and queues at most [`CHECKS_PER_FRAME`], and no more than
//! [`CHECKS_IN_FLIGHT`] wait for their answers at once.

use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use lru::LruCache;

use super::{
    CHECKS_IN_FLIGHT, CHECKS_PER_FRAME, LOOKUPS_PER_FRAME, REF_CACHE,
    candidates, encoded_path, on_another_machine, percent_decode,
};

/// What is known of a reference to a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefState {
    /// It is being looked for; it was last met drawing frame `seen`.
    Checking {
        /// The frame that last drew it.
        seen: u64,
    },
    /// It is a regular file, linked as `uri` (its canonical path's).
    File {
        /// The `file:` URI the link leads to.
        uri: Box<str>,
    },
    /// Nothing few links to: no regular file, or nowhere to look.
    Nothing,
}

/// What one file's references are known to be, by their text: the
/// references met last, at most [`REF_CACHE`] of them.
pub struct RefStates {
    states: LruCache<Box<str>, RefState>,
    /// How many times everything was forgotten: a check carries it, and
    /// an answer to one made before is no answer.
    generation: u64,
}

impl Default for RefStates {
    fn default() -> RefStates {
        RefStates::new()
    }
}

impl RefStates {
    /// Nothing known yet; no room is taken before a reference is met.
    pub fn new() -> RefStates {
        const ROOM: NonZeroUsize = NonZeroUsize::new(REF_CACHE).unwrap();
        RefStates {
            states: LruCache::sparse(ROOM),
            generation: 0,
        }
    }

    /// What is known of the reference `text`, leaving its place among the
    /// ones met last alone.
    pub fn peek(&self, text: &str) -> Option<&RefState> {
        self.states.peek(text)
    }

    /// The reference `text` was looked for by a check made in `generation`,
    /// and the file `found` there (on the machine `host`), if any. Returns
    /// the frame that last drew it while it was looked for; `None` when it
    /// wasn't being looked for. An answer for a reference forgotten since
    /// (for room), or to a check made before the file was read again,
    /// counts for nothing: the reference is looked for again when met.
    pub fn answer(
        &mut self,
        text: &str,
        generation: u64,
        found: Option<PathBuf>,
        host: Option<&str>,
    ) -> Option<u64> {
        if generation != self.generation {
            return None;
        }
        let state = self.states.peek_mut(text)?;
        let seen = match *state {
            RefState::Checking { seen } => Some(seen),
            RefState::File { .. } | RefState::Nothing => None,
        };
        *state = match found {
            Some(path) => RefState::File {
                uri: format!(
                    "file://{}{}",
                    host.unwrap_or_default(),
                    encoded_path(&path)
                )
                .into(),
            },
            None => RefState::Nothing,
        };
        seen
    }

    /// Forgets everything: the file was read again. The answers to checks
    /// made before count for nothing.
    pub fn clear(&mut self) {
        self.states.clear();
        self.generation += 1;
    }
}

/// A reference to look for: the first of `candidates` that is a regular
/// file is the one `text` in open file `file` names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkCheck {
    /// Which open file the reference is in, by its place among them.
    pub file: usize,
    /// How many times the file was read again before it was made: the
    /// answer to a check made before the last time counts for nothing.
    pub generation: u64,
    /// The reference: a path as written, or a whole `file:` URL.
    pub text: Box<str>,
    /// Where to look, in order.
    pub candidates: Vec<PathBuf>,
}

/// What a frame may still do with the references to files it draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Room {
    /// References it may still look up.
    pub lookups: usize,
    /// References it may still queue to be looked for.
    pub checks: usize,
    /// It met a reference to look for that it had no room to queue.
    pub deferred: bool,
}

impl Room {
    /// The room of a frame drawn while `in_flight` checks wait for their
    /// answers.
    #[must_use]
    pub fn for_frame(in_flight: usize) -> Room {
        Room {
            lookups: LOOKUPS_PER_FRAME,
            checks: CHECKS_PER_FRAME
                .min(CHECKS_IN_FLIGHT.saturating_sub(in_flight)),
            deferred: false,
        }
    }

    /// The room of a page drawn to be printed: what is known shows,
    /// nothing is looked for.
    #[must_use]
    pub fn printing() -> Room {
        Room {
            checks: 0,
            ..Room::for_frame(0)
        }
    }
}

/// What a frame of file `file` needs to tell its references to files: what
/// is known of them, where to look for new ones, where to queue them, and
/// how much more it may do.
pub struct Checks<'a> {
    /// Which open file is drawn, by its place among them.
    pub file: usize,
    /// What is known of its references.
    pub states: &'a mut RefStates,
    /// The folder of the file read (`None` for standard input, or a file
    /// in the working directory).
    pub base: Option<&'a Path>,
    /// The home folder, for `~/` paths.
    pub home: Option<&'a Path>,
    /// This machine's name, which a `file:` URL may name.
    pub host: Option<&'a str>,
    /// The frame being drawn.
    pub frame: u64,
    /// The references to look for, as they are met.
    pub queue: &'a mut Vec<LinkCheck>,
    /// What the frame may still do.
    pub room: &'a mut Room,
}

impl Checks<'_> {
    /// The URI of the file the reference `key` names, when it was found,
    /// for a glyph of it about to be drawn; `url_path` is a `file:` URL's
    /// path, `None` for a path as written. Past the frame's lookups it is
    /// text. One met for the first time is queued to be looked for, when
    /// the frame has room (else it waits for a later frame), or is text at
    /// once when there is nowhere to look.
    pub(super) fn look(
        &mut self,
        key: &str,
        url_path: Option<&str>,
    ) -> Option<&str> {
        if self.room.lookups == 0 {
            return None;
        }
        self.room.lookups -= 1;
        match self.states.states.get_mut(key) {
            Some(RefState::Checking { seen }) => {
                *seen = self.frame;
                return None;
            }
            Some(RefState::Nothing) => return None,
            Some(RefState::File { .. }) => {}
            None => {
                self.meet(key, url_path);
                return None;
            }
        }
        match self.states.peek(key) {
            Some(RefState::File { uri, .. }) => Some(uri),
            _ => None,
        }
    }

    /// The reference `key` is met for the first time.
    fn meet(&mut self, key: &str, url_path: Option<&str>) {
        let candidates = match url_path {
            Some(path) => local_path(path).into_iter().collect(),
            None => candidates(key, self.base, self.home),
        };
        if candidates.is_empty() {
            self.states.states.put(key.into(), RefState::Nothing);
            return;
        }
        if self.room.checks == 0 {
            self.room.deferred = true;
            return;
        }
        self.room.checks -= 1;
        self.states
            .states
            .put(key.into(), RefState::Checking { seen: self.frame });
        self.queue.push(LinkCheck {
            file: self.file,
            generation: self.states.generation,
            text: key.into(),
            candidates,
        });
    }
}

/// Whether a `file:` URL's host, `host`, is this machine, named `this`:
/// none, `localhost`, or its name, in any case.
pub(super) fn names_this_machine(host: &str, this: Option<&str>) -> bool {
    host.is_empty()
        || host.eq_ignore_ascii_case("localhost")
        || this.is_some_and(|name| host.eq_ignore_ascii_case(name))
}

/// Where a `file:` URL on this machine whose path is written `path` is
/// looked for: that path, decoded, when it is absolute and names no other
/// machine (two slashes or backslashes start a network path on Windows).
fn local_path(path: &str) -> Option<PathBuf> {
    let path = percent_decode(path)?;
    if on_another_machine(&path) {
        return None;
    }
    Some(PathBuf::from(path)).filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_url_naming_a_network_path_is_never_looked_for() {
        // Two slashes or backslashes, as written or encoded, start a path
        // on another machine (on Windows): on every system, nowhere to
        // look. Neither is a path that is no text.
        for path in [
            "//server/share/x",
            "/%2Fserver/x",
            "%2F%2Fserver",
            "/%5Cserver/x",
            "%5C%5Cserver%5Cx",
            "%5C/server",
            "/%FF",
        ] {
            assert_eq!(local_path(path), None, "{path}");
        }
    }
}
