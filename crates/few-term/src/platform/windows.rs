//! Windows stub: same API as the Unix backend, every operation unsupported
//! but pausing the input (nothing reads it) and running a program. The real
//! backend arrives in a later milestone.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::PlatformSignal;

fn unsupported<T>() -> io::Result<T> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Placeholder for the console; cannot be constructed successfully yet.
#[derive(Debug)]
pub struct Tty {
    /// Its pauses, counted as the Unix backend counts them, so a reader
    /// knows when one ended.
    pauses: Arc<Mutex<Pauses>>,
}

/// The pauses of reading a console.
#[derive(Debug, Default)]
struct Pauses {
    /// Pauses held.
    held: usize,
    /// Times the last pause held ended.
    ended: u64,
}

/// Placeholder for the panic-hook restore handle.
#[derive(Debug)]
pub(crate) struct Restorer {
    _private: (),
}

impl Restorer {
    pub(crate) fn restore(&self, _exit: &[u8]) {}
}

impl Tty {
    /// Opens the console.
    ///
    /// # Errors
    ///
    /// Always `Unsupported`.
    pub fn open() -> io::Result<Self> {
        unsupported()
    }

    pub(crate) fn enable_raw(&mut self) -> io::Result<()> {
        unsupported()
    }

    pub(crate) fn restore(&mut self) -> io::Result<()> {
        unsupported()
    }

    pub(crate) fn restore_keeping_input(&mut self) -> io::Result<()> {
        unsupported()
    }

    pub(crate) fn enable_raw_as_saved(&mut self) -> io::Result<()> {
        unsupported()
    }

    pub(crate) fn restorer(&self) -> io::Result<Option<Restorer>> {
        unsupported()
    }

    /// Window size as `(columns, rows)`.
    ///
    /// # Errors
    ///
    /// Always `Unsupported`.
    pub fn size(&self) -> io::Result<(u16, u16)> {
        unsupported()
    }

    /// The size of one cell in pixels.
    ///
    /// Always `None`: not known here.
    #[must_use]
    pub fn cell_px(&self) -> Option<(u16, u16)> {
        None
    }

    /// Writes all of `bytes`.
    ///
    /// # Errors
    ///
    /// Always `Unsupported`.
    pub fn write_all(&self, _bytes: &[u8]) -> io::Result<()> {
        unsupported()
    }

    /// Reads what is available, waiting at most `timeout` (`None` blocks).
    ///
    /// # Errors
    ///
    /// Always `Unsupported`.
    pub fn read_timeout(
        &self,
        _buf: &mut [u8],
        _timeout: Option<Duration>,
    ) -> io::Result<usize> {
        unsupported()
    }

    /// Pauses reading the console until the returned guard is dropped;
    /// nothing reads it here, but the pause is counted.
    ///
    /// # Errors
    ///
    /// Never.
    pub fn pause_input(&self) -> io::Result<InputPaused> {
        let pauses = Arc::clone(&self.pauses);
        pauses.lock().unwrap_or_else(PoisonError::into_inner).held += 1;
        Ok(InputPaused { pauses })
    }

    /// How many times reading resumed after a pause (pauses that overlap
    /// count once, when the last ends).
    #[must_use]
    pub fn pauses_ended(&self) -> u64 {
        self.pauses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ended
    }

    /// A second handle on the same console.
    ///
    /// # Errors
    ///
    /// Always `Unsupported`.
    pub fn try_clone(&self) -> io::Result<Tty> {
        unsupported()
    }
}

/// Reading paused by [`Tty::pause_input`]; the pause ends when this is
/// dropped.
#[derive(Debug)]
#[must_use = "reading resumes as soon as this is dropped"]
pub struct InputPaused {
    pauses: Arc<Mutex<Pauses>>,
}

impl Drop for InputPaused {
    fn drop(&mut self) {
        let mut pauses =
            self.pauses.lock().unwrap_or_else(PoisonError::into_inner);
        pauses.held -= 1;
        if pauses.held == 0 {
            pauses.ended += 1;
        }
    }
}

/// Runs `program` with `args` in few's console and waits for it to exit,
/// returning its exit status.
///
/// # Errors
///
/// When the program can't be started.
pub fn run_editor(
    _tty: &Tty,
    program: &OsStr,
    args: &[OsString],
) -> io::Result<ExitStatus> {
    Command::new(program).args(args).status()
}

/// Starts forwarding process signals to `tx`.
///
/// # Errors
///
/// Always `Unsupported`.
pub fn spawn_signal_thread(
    _tx: impl Fn(PlatformSignal) + Send + 'static,
) -> io::Result<()> {
    unsupported()
}

/// Stops the process until it is continued; does nothing here.
pub fn suspend_self() {}

/// Whether something would continue few once stopped; never here, as
/// nothing stops it.
#[must_use]
pub fn can_suspend() -> bool {
    false
}

/// Whether standard output is a terminal; always `false` here.
#[must_use]
pub fn stdout_is_tty() -> bool {
    false
}

/// Whether standard input is a terminal (a console): then there is nothing
/// piped in to read.
#[must_use]
pub fn stdin_is_tty() -> bool {
    io::stdin().is_terminal()
}

/// Whether standard error is a terminal; always `false` here.
#[must_use]
pub fn stderr_is_tty() -> bool {
    false
}

/// A file of its own on standard input.
///
/// # Errors
///
/// Always `Unsupported`.
pub fn stdin_file() -> io::Result<File> {
    unsupported()
}

/// Whether `path` names the pipe `file` is an end of; never here.
#[must_use]
pub fn is_same_pipe(_path: &Path, _file: &File) -> bool {
    false
}

/// This machine's name, as Windows keeps it for its processes: what a
/// `file:` URL names for a file here. `None` when it is not set.
#[must_use]
pub fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .ok()
        .filter(|name| !name.is_empty())
}

/// Waits until the pipe `file` reads from has bytes to read.
///
/// # Errors
///
/// Always `Unsupported`.
pub fn wait_until_readable(_file: &File) -> io::Result<()> {
    unsupported()
}

/// Waits at most a while until the pipe `file` reads from has bytes to
/// read.
///
/// # Errors
///
/// Always `Unsupported`.
pub fn readable_within(
    _file: &File,
    _wait: std::time::Duration,
) -> io::Result<bool> {
    unsupported()
}

/// How many bytes wait in the pipe `file` reads from.
///
/// # Errors
///
/// Always `Unsupported`.
pub fn unread_bytes(_file: &File) -> io::Result<u64> {
    unsupported()
}

/// Kills every process in the group `leader` leads.
///
/// # Errors
///
/// Always `Unsupported`: a program is killed alone here.
pub fn kill_process_group(_leader: u32) -> io::Result<()> {
    unsupported()
}

/// Waits until `child` has ended, without reaping it.
///
/// # Errors
///
/// Always `Unsupported`.
pub fn wait_until_exited(_child: u32) -> io::Result<()> {
    unsupported()
}
