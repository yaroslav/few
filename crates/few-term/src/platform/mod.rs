//! The only module that touches OS APIs: the controlling terminal, reading
//! with timeouts (and pausing it), window size and signals, running a program
//! on the terminal, standard input's own handle and whether a path names its
//! pipe, waiting on a pipe and how many bytes wait in it, killing a process
//! group and waiting for a child's end without reaping it (not on OpenBSD or
//! Cygwin), the machine's name, and the display's scale (macOS). Unix is
//! implemented; Windows is a stub that compiles and reports `Unsupported`,
//! though it runs a program.

/// Process-level events the pager reacts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformSignal {
    /// The terminal window changed size.
    Resize,
    /// The user (or `kill -TSTP`) asked to suspend.
    Suspend,
    /// The process was asked to terminate (`SIGTERM`, `SIGHUP`, `SIGINT`).
    Terminate,
}

mod display;
pub use display::display_scale;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::Restorer;
#[cfg(all(unix, test))]
pub(crate) use unix::testing;
#[cfg(unix)]
pub use unix::{
    InputPaused, Tty, can_suspend, hostname, is_same_pipe,
    kill_process_group, readable_within, run_editor, spawn_signal_thread,
    stderr_is_tty, stdin_file, stdin_is_tty, stdout_is_tty, suspend_self,
    unread_bytes, wait_until_readable,
};
// The systems rustix can't wait on without reaping have none.
#[cfg(all(unix, not(any(target_os = "openbsd", target_os = "cygwin"))))]
pub use unix::wait_until_exited;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::Restorer;
#[cfg(windows)]
pub use windows::{
    InputPaused, Tty, can_suspend, hostname, is_same_pipe,
    kill_process_group, readable_within, run_editor, spawn_signal_thread,
    stderr_is_tty, stdin_file, stdin_is_tty, stdout_is_tty, suspend_self,
    unread_bytes, wait_until_exited, wait_until_readable,
};
