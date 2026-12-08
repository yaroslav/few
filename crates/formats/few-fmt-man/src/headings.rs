//! A manual page's sections as its headings: each line whose first visible
//! character is bold and half or more of them too (a word in italic or roman
//! may stand among the bold ones), read as the page shows it, and which
//! starts at the left edge (a section, `.SH`, mandoc's `.Sh`: level 1) or
//! three columns in (a subsection, `.SS`, `.Ss`: level 2), as groff and
//! mandoc set them. The title line and the footer are not bold, and neither
//! is the body, indented further, whose lines are passed over by their first
//! bytes alone.
//!
//! The list grows as the page arrives: each look reads on over the whole
//! lines that came since the last (a last line with no line end once all of
//! the page is there). A page is looked through no further than its first
//! [`MOST_LOOKED`] bytes, at most [`ON_ASKER`] of them on the thread that
//! asks, a viewer's; the rest is read on a thread beside it, and what that
//! finds is in the list at the next look.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use few_doc::book::titled;
use few_doc::{Anchor, BlockId, Heading, HeadingAt, Headings, catch_panic};
use few_fmt_text::ansi::Sgr;
use few_fmt_text::decoded::decode_line;
use few_format::TextEncoding;
use few_stream::ByteStore;
use memchr::memchr;
use ratatui_core::style::Modifier;

use crate::looks::{ManLooks, Shown, page_looks};

/// How far into a page its headings are looked for: a manual page is far
/// smaller, and a huge file that only starts like one is looked through no
/// further.
const MOST_LOOKED: u64 = 16 << 20;

/// The most bytes one look reads on the thread that asks; the thread beside
/// it reads this much at a time too, so what it finds comes in as it goes.
const ON_ASKER: u64 = 1 << 20;

/// The bytes read at a time.
const PIECE: usize = 64 << 10;

/// The longest line that may be a heading: a section's name is a few words.
const LONGEST: usize = 4 << 10;

/// The most headings a page keeps.
const MOST_HEADINGS: usize = 1 << 16;

/// The headings of the manual page a store holds, found as it arrives (see
/// the module).
pub(crate) struct ManHeadings {
    looking: Arc<Looking>,
}

/// What looks through a page for its headings, shared with the thread that
/// reads on beside the one asking.
struct Looking {
    store: Arc<dyn ByteStore>,
    /// What the page is in when it isn't UTF-8: each line that may be a
    /// heading is decoded.
    encoding: Option<TextEncoding>,
    state: Mutex<State>,
}

/// How far the looking got, and what it found.
#[derive(Default)]
struct State {
    /// Moved on whenever the text is read anew: what a look that started
    /// before finds is not kept.
    generation: u64,
    /// Where the first line not looked at for good starts; inside a line too
    /// long to be a heading while `in_line`.
    upto: u64,
    in_line: bool,
    /// The store's length, and whether all of it was there, when the looking
    /// last caught up with it: there is nothing new to read while they stay
    /// so.
    seen: Option<(u64, bool)>,
    /// A look is reading on: the one asking, or the thread beside it.
    reading: bool,
    /// Nothing more is looked at: the page passed its bounds.
    done: bool,
    /// The headings found, what `list` hands out: made anew from the list
    /// before and what a look found, the only copy kept.
    list: Arc<[Heading]>,
    /// Whether the list's last heading is the page's last line, which has no
    /// line end (all of the page is there): looked at again should more come
    /// after it.
    tail: bool,
}

impl State {
    /// Forgets all it found: the text is looked through again from its start.
    fn start_over(&mut self) {
        *self = State {
            generation: self.generation + 1,
            reading: self.reading,
            ..State::default()
        };
    }

    /// Keeps what a look found: `found`, the headings of the lines it looked
    /// at for good, and `last`, the heading the page's last line is when it
    /// was looked at as one (with no line end). The list is made anew only
    /// when it changes.
    fn keep(&mut self, mut found: Vec<Heading>, last: Option<Heading>) {
        let kept = self.list.len() - usize::from(self.tail);
        let room = MOST_HEADINGS.saturating_sub(kept);
        if found.len() >= room && !found.is_empty() {
            found.truncate(room);
            self.done = true;
        }
        let tail = self.tail.then(|| self.list.last()).flatten();
        if found.is_empty() && tail == last.as_ref() {
            return;
        }
        self.tail = last.is_some();
        self.list = (self.list[..kept].iter().cloned())
            .chain(found)
            .chain(last)
            .collect();
    }
}

impl ManHeadings {
    /// The headings of the page `store` holds, in `encoding`; `None` for an
    /// encoding whose lines, spaces and backspaces are not ASCII's bytes
    /// (UTF-16).
    pub(crate) fn of(
        store: Arc<dyn ByteStore>,
        encoding: TextEncoding,
    ) -> Option<ManHeadings> {
        let encoding = match encoding {
            e if e.is_utf8() => None,
            e if e.encoding().is_ascii_compatible() => Some(e),
            _ => return None,
        };
        Some(ManHeadings {
            looking: Arc::new(Looking {
                store,
                encoding,
                state: Mutex::new(State::default()),
            }),
        })
    }

    /// Reads on beside the asking thread until the looking caught up with the
    /// page; false when no thread could be started.
    fn read_beside(&self) -> bool {
        let looking = Arc::downgrade(&self.looking);
        std::thread::Builder::new()
            .name("few-man-headings".to_owned())
            .spawn(move || read_until_caught_up(&looking))
            .is_ok()
    }
}

/// What the thread beside the asking one does: looks a piece at a time while
/// the headings are wanted and there is more to read.
fn read_until_caught_up(wanted: &Weak<Looking>) {
    while let Some(looking) = wanted.upgrade() {
        match catch_panic(|| looking.read_on(ON_ASKER)) {
            Ok(true) => {}
            Ok(false) => {
                looking.lock().reading = false;
                return;
            }
            Err(_) => {
                looking.give_up();
                return;
            }
        }
    }
}

impl Headings for ManHeadings {
    /// Reads on over what came since the last look: up to [`ON_ASKER`] bytes
    /// here, the rest beside this thread.
    fn list(&self) -> Arc<[Heading]> {
        let looking = &self.looking;
        if looking.take_turn() {
            match catch_panic(|| looking.read_on(ON_ASKER)) {
                Ok(true) if self.read_beside() => {}
                Ok(_) => looking.lock().reading = false,
                Err(_) => looking.give_up(),
            }
        }
        Arc::clone(&looking.lock().list)
    }

    fn read_anew(&self) {
        self.looking.lock().start_over();
    }
}

impl Looking {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether this look reads on: nobody else is, the page is within its
    /// bounds and something came since the looking last caught up.
    fn take_turn(&self) -> bool {
        let mut state = self.lock();
        let now = (self.store.len(), self.store.is_complete());
        if state.reading || state.done || state.seen == Some(now) {
            return false;
        }
        state.reading = true;
        true
    }

    /// Looking failed (a panic while reading): no more is looked for, and
    /// what was found stays.
    fn give_up(&self) {
        let mut state = self.lock();
        state.done = true;
        state.reading = false;
    }

    /// Looks at the lines that came since the looking last stood, reading
    /// `most` bytes at most, and keeps the headings found; returns whether it
    /// stopped short of what there is to read now.
    fn read_on(&self, most: u64) -> bool {
        let (generation, mut at, mut in_line, len, complete) = {
            let mut state = self.lock();
            let len = self.store.len();
            // Shorter than what was looked at: written anew, though not told
            // yet.
            if len < state.upto {
                state.start_over();
            }
            let complete = self.store.is_complete();
            (state.generation, state.upto, state.in_line, len, complete)
        };
        let end = len.min(MOST_LOOKED);
        // The bytes to read reach the page's end, and all of it is there: its
        // last line is a line, line end or not.
        let to_the_end = complete && end == len;
        let mut buf = vec![
            0;
            usize::try_from(end.saturating_sub(at))
                .map_or(PIECE, |n| n.min(PIECE))
        ];
        let mut scratch = Scratch::default();
        let mut found = Vec::new();
        let mut last = None;
        let mut read = 0;
        let mut short = false;
        while at < end {
            if read >= most {
                short = true;
                break;
            }
            let want = usize::try_from((end - at).min(most - read))
                .map_or(PIECE, |n| n.min(PIECE));
            let Ok(n) = fill(&*self.store, at, &mut buf[..want]) else {
                // A read that failed: what came before stays, and nothing is
                // read again until the store changes.
                break;
            };
            read += n as u64;
            let bytes = &buf[..n];
            // Nothing past these bytes can be read now.
            let reached = n < want || at + n as u64 == end;
            let mut from = 0;
            if in_line {
                let Some(i) = memchr(b'\n', bytes) else {
                    at += n as u64;
                    if reached {
                        break;
                    }
                    continue;
                };
                in_line = false;
                from = i + 1;
            }
            while let Some(i) = memchr(b'\n', &bytes[from..]) {
                found.extend(self.heading(
                    &bytes[from..from + i],
                    at + from as u64,
                    &mut scratch,
                ));
                from += i + 1;
            }
            let rest = n - from;
            if rest > LONGEST {
                // No heading: passed over to its end.
                in_line = true;
                from = n;
            } else if rest > 0 && reached && n == want && to_the_end {
                // The page's last line: looked at as it is, and again if more
                // comes.
                last = self.heading(
                    &bytes[from..],
                    at + from as u64,
                    &mut scratch,
                );
            }
            at += from as u64;
            if reached {
                break;
            }
            if from == 0 {
                // A line that may be a heading, not ended within what this
                // look may read.
                short = true;
                break;
            }
        }
        let mut state = self.lock();
        if state.generation != generation {
            // Read anew meanwhile: looked through again from its start.
            return true;
        }
        state.upto = at;
        state.in_line = in_line;
        state.keep(found, last);
        if !short {
            state.seen = Some((len, complete));
            state.done |= len >= MOST_LOOKED;
        }
        short && !state.done
    }

    /// The heading `line` is (its line end left out), starting at byte
    /// `start`, if it is one; only a line whose first bytes may start one (a
    /// character other than a space, or three spaces and then one) is read
    /// further.
    fn heading(
        &self,
        line: &[u8],
        start: u64,
        scratch: &mut Scratch,
    ) -> Option<Heading> {
        let may = match line {
            [b' ', b' ', b' ', c, ..] => *c != b' ',
            [c, ..] => *c != b' ',
            [] => false,
        };
        if !may || line.len() > LONGEST {
            return None;
        }
        let Scratch {
            decoded,
            bad,
            shown,
        } = scratch;
        let line = match self.encoding {
            None => line,
            Some(encoding) => {
                decode_line(encoding.encoding(), line, decoded, bad);
                decoded.as_slice()
            }
        };
        let level = heading_level(line, shown)?;
        Some(Heading {
            level,
            at: HeadingAt::Text(Anchor::start(BlockId(start))),
            title: titled(shown),
        })
    }
}

/// What looking at lines reuses from one line to the next.
#[derive(Default)]
struct Scratch {
    /// A line decoded to UTF-8, and its bytes no character's.
    decoded: Vec<u8>,
    bad: Vec<u8>,
    /// The text a line shows.
    shown: String,
}

/// The level of the heading `line` (in UTF-8) is, if it is one, with the text
/// it shows in `shown`: of the characters it shows but spaces, the first is
/// bold and so are half or more (a word in italic or roman may stand among
/// the bold ones), as the page shows them (overstruck or in SGR bold, from no
/// look carried from the line before), none is a marker, and it shows its
/// first one at the left edge (1) or three columns in (2).
fn heading_level(line: &[u8], shown: &mut String) -> Option<u8> {
    shown.clear();
    // The characters shown but spaces, the bold ones among them, and whether
    // the first is bold; a marker makes the line none.
    let (mut visible, mut bold) = (0usize, 0usize);
    let mut first_bold = None;
    let mut marker = false;
    page_looks(
        line,
        &mut Sgr::default(),
        &ManLooks::default(),
        &mut |piece, look| {
            shown.push_str(piece);
            let Shown::Text(style) = look else {
                marker = true;
                return;
            };
            let count = piece.chars().filter(|c| !c.is_whitespace()).count();
            if count == 0 {
                return;
            }
            let is_bold = style.add_modifier.contains(Modifier::BOLD);
            first_bold.get_or_insert(is_bold);
            visible += count;
            bold += if is_bold { count } else { 0 };
        },
    );
    let indent = shown.len() - shown.trim_start_matches(' ').len();
    let first = shown[indent..].chars().next()?;
    if marker
        || first_bold != Some(true)
        || 2 * bold < visible
        || first.is_whitespace()
    {
        return None;
    }
    match indent {
        0 => Some(1),
        3 => Some(2),
        _ => None,
    }
}

/// Fills `buf` from `store` at `at`, as far as the store goes; how many bytes
/// it read.
fn fill(store: &dyn ByteStore, at: u64, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match store.read_direct(at + n as u64, &mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}
