//! RAII owner of the terminal: raw mode plus the pager's modes, undone on
//! drop and on panic.

mod hook;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::modes::ModeConfig;
use crate::platform::Tty;
use hook::{HOOK, HookState};
pub use hook::{
    mark_thread_recoverable, recover_caught_panics, restore_before_aborts,
    take_recovered_panics,
};

/// Whether a guard exists; only one may at a time.
static LIVE: AtomicBool = AtomicBool::new(false);

/// Owns the terminal for the pager's lifetime. Only one guard may exist at a
/// time (the panic hook state is process-wide); creating a second is a bug
/// and trips a `debug_assert!`.
#[derive(Debug)]
pub struct TerminalGuard {
    tty: Tty,
    cfg: ModeConfig,
    active: bool,
    /// Left for a program few runs ([`TerminalGuard::hand_over`]): the
    /// mode it leaves is not saved as the one to restore.
    handed_over: bool,
}

impl TerminalGuard {
    /// Opens `/dev/tty`, enters raw mode and the pager's modes, and arms a
    /// panic hook that undoes them before the previous hook runs.
    ///
    /// # Errors
    ///
    /// When `/dev/tty` cannot be opened, raw mode cannot be entered, or the
    /// enter sequence cannot be written (raw mode is then undone and the exit
    /// sequence written best-effort).
    pub fn enter(cfg: ModeConfig) -> io::Result<Self> {
        Self::enter_on(Tty::open()?, cfg)
    }

    pub(crate) fn enter_on(tty: Tty, cfg: ModeConfig) -> io::Result<Self> {
        let already = LIVE.swap(true, Ordering::SeqCst);
        debug_assert!(!already, "only one TerminalGuard may exist at a time");
        // From here `Drop` clears `LIVE`, including on the error path.
        let mut g = Self {
            tty,
            cfg,
            active: false,
            handed_over: false,
        };
        g.activate()?;
        Ok(g)
    }

    fn activate(&mut self) -> io::Result<()> {
        // Whatever happened before, this activation starts un-restored.
        HOOK.clear_restored();
        // Back from the shell, the mode it left is the one to restore (`stty`
        // there was meant); back from a program few ran, the mode saved
        // before it stays.
        if std::mem::take(&mut self.handed_over) {
            self.tty.enable_raw_as_saved()?;
        } else {
            self.tty.enable_raw()?;
        }
        if let Err(e) = self.tty.write_all(&self.cfg.enter_sequence()) {
            // Part of the enter sequence may have been sent: undo it
            // best-effort.
            let _ = self.tty.write_all(&self.cfg.exit_sequence());
            let _ = self.tty.restore();
            return Err(e);
        }
        // Without a restorer the hook cannot help; Drop still restores.
        if let Ok(Some(restorer)) = self.tty.restorer() {
            HOOK.arm(HookState {
                restorer,
                exit: self.cfg.exit_sequence(),
            });
        }
        self.active = true;
        Ok(())
    }

    /// The terminal the guard owns.
    #[must_use]
    pub fn tty(&self) -> &Tty {
        &self.tty
    }

    /// True if a panic hook already put the terminal back (the guard then
    /// skips writing the exit sequence again). Reset by `resume`.
    #[must_use]
    pub fn was_restored_by_hook(&self) -> bool {
        HOOK.was_restored()
    }

    /// Leaves the pager's modes and cooked mode, e.g. before stopping the
    /// process.
    ///
    /// # Errors
    ///
    /// The first error of writing the exit sequence and restoring the saved
    /// mode; the mode is restored even when the write fails.
    pub fn suspend(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.deactivate(Leaving::DropInput)
    }

    /// Leaves the pager's modes and cooked mode for a program run on the
    /// terminal (an editor): as [`suspend`](Self::suspend), but what was
    /// typed and not read yet stays, for the program to read.
    ///
    /// # Errors
    ///
    /// As for [`suspend`](Self::suspend).
    pub fn hand_over(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.deactivate(Leaving::KeepInput)
    }

    /// Re-enters raw mode and the pager's modes after
    /// [`suspend`](Self::suspend) or [`hand_over`](Self::hand_over). After a
    /// suspend the mode the shell left is saved as the one to restore
    /// (changes made there with `stty` survive); after a hand-over the mode
    /// saved before it stays, whatever the program left.
    ///
    /// # Errors
    ///
    /// As for [`enter`](Self::enter), when raw mode cannot be entered or the
    /// enter sequence cannot be written.
    pub fn resume(&mut self) -> io::Result<()> {
        if self.active {
            return Ok(());
        }
        self.activate()
    }

    fn deactivate(&mut self, leaving: Leaving) -> io::Result<()> {
        HOOK.disarm();
        self.active = false;
        self.handed_over = matches!(leaving, Leaving::KeepInput);
        let written = if self.was_restored_by_hook() {
            Ok(())
        } else {
            self.tty.write_all(&self.cfg.exit_sequence())
        };
        // Restore even if the write failed; report the first error.
        let restored = match leaving {
            Leaving::DropInput => self.tty.restore(),
            Leaving::KeepInput => self.tty.restore_keeping_input(),
        };
        written.and(restored)
    }
}

/// What becomes of input not read yet when the guard leaves the terminal.
#[derive(Clone, Copy)]
enum Leaving {
    /// Dropped: answers to few's questions and wheel reports never reach
    /// the shell.
    DropInput,
    /// Kept for a program few runs, which it was typed for.
    KeepInput,
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = self.deactivate(Leaving::DropInput);
        }
        LIVE.store(false, Ordering::SeqCst);
    }
}

#[cfg(all(test, unix))]
mod tests;
