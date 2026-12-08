//! How much time a thread may spend styling blocks for the frame it is
//! making. Once that is spent, a document hands out a block it has not styled
//! yet as plain text (its display text, unstyled) and keeps nothing of it, so
//! a screen of costly lines is drawn at once; the block is styled when there
//! is time again.
//!
//! What counts is the time a document takes over styling a block, reading it
//! and any replay included; laying out, drawing and waiting (for a thread to
//! end, or while few is suspended) don't. The budget is the calling
//! thread's own: a document styling on another thread (its highlighter) is
//! never held to it.

use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    /// The styling this thread may do; `None`: as much as it takes.
    static BUDGET: Cell<Option<Duration>> = const { Cell::new(None) };
    /// The styling done since the budget was given.
    static SPENT: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    /// A block was handed out plain since the last [`take_styling_deferred`].
    static DEFERRED: Cell<bool> = const { Cell::new(false) };
    /// Blocks styled on this thread through [`spend_styling`].
    static STYLED: Cell<u64> = const { Cell::new(0) };
}

/// From now on, documents style blocks on this thread for `budget` in all,
/// none of it spent yet; with `None` (as on every thread to begin with), for
/// as long as it takes.
pub fn style_within(budget: Option<Duration>) {
    BUDGET.set(budget);
    SPENT.set(Duration::ZERO);
}

/// Runs `style`, a document styling a block on this thread (reading it and
/// any replay included), unless this thread's budget is spent, and adds the
/// time it takes to what is spent.
/// `None` when the budget is spent: the document then hands the block out
/// plain and keeps nothing of it, and the block counts as deferred
/// ([`take_styling_deferred`]). Styling that starts is never cut short, so a
/// frame takes at most its budget and one block's styling.
pub fn spend_styling<R>(style: impl FnOnce() -> R) -> Option<R> {
    let Some(budget) = BUDGET.get() else {
        STYLED.set(STYLED.get().wrapping_add(1));
        return Some(style());
    };
    if SPENT.get() >= budget {
        DEFERRED.set(true);
        return None;
    }
    STYLED.set(STYLED.get().wrapping_add(1));
    let started = Instant::now();
    let styled = style();
    SPENT.set(SPENT.get().saturating_add(started.elapsed()));
    Some(styled)
}

/// Whether a block was handed out plain on this thread, for want of time,
/// since the last call.
#[must_use]
pub fn take_styling_deferred() -> bool {
    DEFERRED.replace(false)
}

/// How many blocks documents have styled on this thread so far (wrapping);
/// a block served from a document's cache does not count.
#[must_use]
pub fn blocks_styled() -> u64 {
    STYLED.get()
}
