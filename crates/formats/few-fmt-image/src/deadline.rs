//! Drawing a picture on a thread of its own, waited for only so long.
//!
//! Drawing that may run on and on (an SVG's filters, a decode whose
//! decoder's own thread died, a PDF page) runs here: the caller waits up to
//! a deadline, then gives up on it and goes on, and a panic in the drawing
//! code ends there as an error, quietly, instead of taking the caller down.
//! Every format that draws this way shares one count of the drawings left
//! running, so together they never pile up.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, mpsc};
use std::time::Duration;

use few_doc::ImageError;

/// How long a drawing is waited for.
pub const DEADLINE: Duration = Duration::from_secs(8);

/// How many drawings that outlived their deadline are still running in this
/// process, of every format. Each is a thread working on until it is done
/// (or, stuck, for good); with [`MAX_ABANDONED`] of them about, a new
/// drawing waits for one to end before it starts, so reloading a hostile
/// file over and over cannot pile them up.
static ABANDONED: Mutex<usize> = Mutex::new(0);

/// Told each time an abandoned drawing ends.
static ONE_ENDED: Condvar = Condvar::new();

/// The most abandoned drawings that may still run while new ones start.
const MAX_ABANDONED: usize = 2;

const RUNNING: u8 = 0;
const ABANDONED_STATE: u8 = 1;
const FINISHED: u8 = 2;

/// The smallest drawing of a picture, by the area in pixels its work goes
/// with, that took longer than it is waited for; none at first. A drawing
/// at least that large is not tried again, whatever its shape: it would
/// take as long. A smaller one is, so the picture shown smaller still
/// draws, and if that one takes too long as well, the mark comes down to
/// it.
#[derive(Debug)]
pub struct Late(AtomicU64);

impl Late {
    /// No drawing has taken too long.
    #[must_use]
    pub const fn new() -> Late {
        // Larger than any drawing's area, which is below 2^64 - 1.
        Late(AtomicU64::new(u64::MAX))
    }

    /// Whether a drawing of `area` pixels is at least as large as one that
    /// took too long.
    #[must_use]
    pub fn covers(&self, area: u64) -> bool {
        area >= self.0.load(Ordering::Relaxed)
    }

    /// A drawing of `area` pixels took too long.
    fn record(&self, area: u64) {
        self.0.fetch_min(area, Ordering::Relaxed);
    }
}

impl Default for Late {
    fn default() -> Late {
        Late::new()
    }
}

/// The area of a drawing `size` large, in pixels.
#[must_use]
pub fn area((width, height): (u32, u32)) -> u64 {
    u64::from(width) * u64::from(height)
}

pub(crate) fn took_too_long() -> ImageError {
    ImageError("the picture took too long to draw".to_owned())
}

/// Why a picture wasn't drawn while too many drawings left running are still
/// at it: a passing reason, unlike any other (tried again later, the picture
/// may draw).
pub const BUSY: &str = "busy drawing other pictures, try again";

/// Too many drawings left running are still at it: tried again later, the
/// picture may draw.
fn busy() -> ImageError {
    ImageError(BUSY.to_owned())
}

/// How many abandoned drawings are running.
fn abandoned() -> std::sync::MutexGuard<'static, usize> {
    ABANDONED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `draw` on a new thread (with `stack_bytes` of stack, when given)
/// and waits `deadline` for what it makes. `area` is the pixels its work
/// goes with: those it draws, or, for a picture decoded whole whatever the
/// size drawn, its own. A panic in it is the error "the picture could not
/// be drawn". When it takes longer, it is left running, `late` records
/// its area and the picture took too long; a drawing `late` covers is not
/// started. While too many drawings are left running, it first waits up to
/// `deadline` for one of them to end, and says it is busy when none does
/// (`late` stays as it is: it may be tried again).
///
/// # Errors
/// What `draw` fails with, or why it was not waited for.
pub fn draw_within<T: Send + 'static>(
    deadline: Duration,
    stack_bytes: Option<usize>,
    late: &Late,
    area: u64,
    draw: impl FnOnce() -> Result<T, ImageError> + Send + 'static,
) -> Result<T, ImageError> {
    if late.covers(area) {
        return Err(took_too_long());
    }
    let (left, wait) = ONE_ENDED
        .wait_timeout_while(abandoned(), deadline, |running| {
            *running >= MAX_ABANDONED
        })
        .unwrap_or_else(PoisonError::into_inner);
    if wait.timed_out() && *left >= MAX_ABANDONED {
        return Err(busy());
    }
    drop(left);
    let (send, receive) = mpsc::channel();
    let state = Arc::new(AtomicU8::new(RUNNING));
    let thread_state = Arc::clone(&state);
    // Named, as a panic's message names its thread.
    let mut thread = std::thread::Builder::new().name("few-draw".to_owned());
    if let Some(bytes) = stack_bytes {
        thread = thread.stack_size(bytes);
    }
    thread
        .spawn(move || {
            let drawn = few_doc::catch_panic(draw).unwrap_or_else(|_| {
                Err(ImageError("the picture could not be drawn".to_owned()))
            });
            let _ = send.send(drawn);
            // Done: if nobody waits any more, it stops counting.
            if thread_state.swap(FINISHED, Ordering::AcqRel)
                == ABANDONED_STATE
            {
                *abandoned() -= 1;
                ONE_ENDED.notify_all();
            }
        })
        .map_err(|e| ImageError(e.to_string()))?;
    if let Ok(drawn) = receive.recv_timeout(deadline) {
        return drawn;
    }
    // Counted before it can be seen finished, so the count never goes below
    // zero.
    *abandoned() += 1;
    let left_running = state
        .compare_exchange(
            RUNNING,
            ABANDONED_STATE,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok();
    if left_running {
        late.record(area);
    } else {
        // It finished just now after all: the size took no longer than it
        // may.
        *abandoned() -= 1;
        ONE_ENDED.notify_all();
        if let Ok(drawn) = receive.try_recv() {
            return drawn;
        }
    }
    Err(took_too_long())
}
