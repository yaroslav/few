//! The process-wide panic hook: it restores the terminal on a panic, queues
//! the message of a panic on a thread whose panics the runtime recovers from,
//! or leaves a panic caught where it happens to the code that catches it;
//! but a panic that will abort the process always restores the terminal.

use std::cell::Cell;
use std::panic::{self, PanicHookInfo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, Once, OnceLock, TryLockError};

use crate::platform::Restorer;

/// What the panic hook needs, independent of any borrow of the guard.
pub(super) struct HookState {
    pub(super) restorer: Restorer,
    pub(super) exit: Vec<u8>,
}

/// The terminal the panic hook restores, armed while a guard is active.
pub(super) struct HookSlot {
    /// What the hook restores; `None` while no guard is active.
    pub(super) state: Mutex<Option<HookState>>,
    /// Set when the panic hook wrote the exit sequence, so the guard's own
    /// teardown does not write it a second time (a second `ESC[r` would home
    /// the cursor and the shell prompt would overwrite the panic message).
    pub(super) restored: AtomicBool,
}

impl HookSlot {
    const fn new() -> HookSlot {
        HookSlot {
            state: Mutex::new(None),
            restored: AtomicBool::new(false),
        }
    }

    /// Gives the hook what it needs to restore the terminal, installing the
    /// hook on first use.
    pub(super) fn arm(&self, state: HookState) {
        *lock(&self.state) = Some(state);
        install_hook();
    }

    /// Leaves the hook nothing to restore.
    pub(super) fn disarm(&self) {
        *lock(&self.state) = None;
    }

    /// Restores from the panic hook. Never blocks: if the slot is held (the
    /// panic happened while it was locked) there is nothing safe to do.
    pub(super) fn restore(&self) {
        let mut slot = match self.state.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        if let Some(state) = slot.take() {
            state.restorer.restore(&state.exit);
            self.restored.store(true, Ordering::SeqCst);
        }
    }

    /// Whether the hook has put the terminal back since the last
    /// [`clear_restored`](Self::clear_restored).
    pub(super) fn was_restored(&self) -> bool {
        self.restored.load(Ordering::SeqCst)
    }

    /// Forgets any earlier restore by the hook, as the guard takes the
    /// terminal.
    pub(super) fn clear_restored(&self) {
        self.restored.store(false, Ordering::SeqCst);
    }
}

pub(super) static HOOK: HookSlot = HookSlot::new();
pub(super) static HOOK_INSTALLED: Once = Once::new();

thread_local! {
    /// Set by [`mark_thread_recoverable`]: panics on this thread are caught
    /// by the runtime, so the hook must not touch the terminal.
    static RECOVERABLE: Cell<bool> = const { Cell::new(false) };
}

/// Bound on the recovered-panic queue, so a panic loop cannot grow it without
/// limit.
pub(super) const MAX_RECOVERED: usize = 64;

/// Messages of panics on recoverable threads, oldest first.
struct RecoveredPanics(Mutex<Vec<String>>);

impl RecoveredPanics {
    const fn new() -> RecoveredPanics {
        RecoveredPanics(Mutex::new(Vec::new()))
    }

    /// Queues the panic's message, unless the queue is full.
    fn record(&self, info: &PanicHookInfo<'_>) {
        let text = panic_message(info);
        let mut queue = lock(&self.0);
        if queue.len() < MAX_RECOVERED {
            queue.push(text);
        }
    }

    /// Empties the queue, returning its messages oldest first.
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.0))
    }
}

static RECOVERED: RecoveredPanics = RecoveredPanics::new();

/// Declares the calling thread's panics recoverable (call once at the start
/// of a worker thread whose panics the runtime catches with `catch_unwind`).
/// For such a thread the panic hook neither restores the terminal nor runs
/// the previous hook (which would print into the frame); the message is
/// queued for [`take_recovered_panics`] instead.
pub fn mark_thread_recoverable() {
    install_hook();
    RECOVERABLE.with(|r| r.set(true));
}

/// Whether the panicking thread catches the panic where it happens, as set
/// by [`recover_caught_panics`].
static CAUGHT: OnceLock<fn() -> bool> = OnceLock::new();

/// Lets the panic hook ask `caught`, on the panicking thread, whether the
/// panic is caught where it happens, by code that reports it itself (a
/// document styling a block catches its styler's panics). For such a panic
/// the hook neither restores the terminal nor runs the previous hook, and
/// records nothing; every other panic on the thread is handled as before.
/// This is how the pager's own thread, which is not recoverable, survives a
/// panic in a narrow, known place. Only the first call counts.
pub fn recover_caught_panics(caught: fn() -> bool) {
    let _ = CAUGHT.set(caught);
    install_hook();
}

/// Whether the panicking thread is in code a panic can't unwind out of, as
/// set by [`restore_before_aborts`].
static ABORTS: OnceLock<fn() -> bool> = OnceLock::new();

/// Lets the panic hook ask `aborts`, on the panicking thread, whether the
/// panic will end the process: it happens in code it can't unwind out of (a
/// call through a C interface). For such a panic the hook restores the
/// terminal and runs the previous hook, on any thread, recoverable or not,
/// and even where [`recover_caught_panics`]'s check says the panic is
/// caught: nothing will catch it. Only the first call counts.
pub fn restore_before_aborts(aborts: fn() -> bool) {
    let _ = ABORTS.set(aborts);
    install_hook();
}

/// Takes the messages (payload and location) of panics recorded on
/// recoverable threads since the last call.
pub fn take_recovered_panics() -> Vec<String> {
    RECOVERED.take()
}

/// The panic's payload and, when known, its location.
fn panic_message(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let msg = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic with a non-string payload".to_owned());
    match info.location() {
        Some(l) => {
            format!("{msg} at {}:{}:{}", l.file(), l.line(), l.column())
        }
        None => msg,
    }
}

/// Locks `m`, carrying on past poison: the hook state stays usable after a
/// panic while it was held.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn install_hook() {
    HOOK_INSTALLED.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if ABORTS.get().is_some_and(|aborts| aborts()) {
                HOOK.restore();
                previous(info);
                return;
            }
            if CAUGHT.get().is_some_and(|caught| caught()) {
                return;
            }
            if RECOVERABLE.try_with(Cell::get).unwrap_or(false) {
                RECOVERED.record(info);
                return;
            }
            HOOK.restore();
            previous(info);
        }));
    });
}
