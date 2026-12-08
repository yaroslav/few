//! Unix backend: `/dev/tty` through rustix, signals through signal-hook.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::Timespec;
use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, getpgid, getpgrp, getppid, getsid,
    kill_current_process_group,
};
use rustix::termios::{
    OptionalActions, QueueSelector, Termios, Winsize, tcflush, tcgetattr,
    tcgetwinsize, tcsetattr,
};
use signal_hook::SigId;
use signal_hook::consts::{
    SIGHUP, SIGINT, SIGQUIT, SIGSTOP, SIGTERM, SIGTSTP, SIGWINCH,
};
use signal_hook::iterator::Signals;

use super::PlatformSignal;

/// Longest single wait handed to the kernel, in seconds.
const MAX_WAIT_SECS: i64 = 100_000_000;

fn io_err(e: Errno) -> io::Error {
    io::Error::from_raw_os_error(e.raw_os_error())
}

/// The kernel wait for `remaining`, capped at [`MAX_WAIT_SECS`]: `select(2)`
/// rejects longer timeouts (EINVAL on macOS), so a longer wait ends early and
/// the caller re-arms it.
fn wait_timespec(remaining: Duration) -> Timespec {
    Timespec {
        tv_sec: i64::try_from(remaining.as_secs())
            .map_or(MAX_WAIT_SECS, |s| s.min(MAX_WAIT_SECS)),
        tv_nsec: if remaining.as_secs() >= MAX_WAIT_SECS as u64 {
            0
        } else {
            i64::from(remaining.subsec_nanos())
        },
    }
}

/// The controlling terminal: a read side, a write side and the saved cooked
/// mode while raw mode is on.
#[derive(Debug)]
pub struct Tty {
    read: OwnedFd,
    write: OwnedFd,
    /// The mode found when raw mode was last enabled.
    original: Option<Termios>,
    raw: bool,
    /// Shared by every clone: what pauses their reading.
    gate: Arc<Gate>,
}

/// What a panic hook needs to put the terminal back without borrowing the
/// [`Tty`]: its own dup of the descriptor and the original mode.
#[derive(Debug)]
pub(crate) struct Restorer {
    fd: OwnedFd,
    original: Termios,
}

impl Restorer {
    /// Best effort: writes `exit`, restores the saved mode and drops queued
    /// input (late mouse reports must not reach the shell), ignoring errors
    /// (this runs while panicking).
    pub(crate) fn restore(&self, exit: &[u8]) {
        let _ = write_all_fd(&self.fd, exit);
        let _ = tcsetattr(&self.fd, OptionalActions::Now, &self.original);
        let _ = tcflush(&self.fd, QueueSelector::IFlush);
    }
}

fn write_all_fd(fd: &OwnedFd, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        match rustix::io::write(fd, bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(Errno::INTR) => {}
            Err(e) => return Err(io_err(e)),
        }
    }
    Ok(())
}

/// What ended a wait on the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Woke {
    /// The time ran out.
    TimedOut,
    /// The terminal has input, or hung up.
    Input,
    /// A pause began ([`Tty::pause_input`]).
    Paused,
}

/// Waits until `fd` is readable (or hung up), or `wake` is: a pause began.
/// macOS: `poll(2)` reports POLLNVAL for `/dev/tty`, so it uses `select(2)`
/// there.
#[cfg(target_os = "macos")]
fn wait_readable(
    fd: &OwnedFd,
    wake: &OwnedFd,
    timeout: Option<&Timespec>,
) -> Result<Woke, Errno> {
    use rustix::event::{
        FdSetElement, FdSetIter, fd_set_insert, fd_set_num_elements, select,
    };
    use std::os::fd::AsRawFd;
    let (raw, wake) = (fd.as_raw_fd(), wake.as_raw_fd());
    let nfds = raw.max(wake) + 1;
    let mut set = vec![FdSetElement::default(); fd_set_num_elements(2, nfds)];
    fd_set_insert(&mut set, raw);
    fd_set_insert(&mut set, wake);
    // SAFETY: both are live descriptors borrowed from `OwnedFd`s.
    if unsafe { select(nfds, Some(&mut set), None, None, timeout)? } == 0 {
        return Ok(Woke::TimedOut);
    }
    if FdSetIter::new(&set).any(|ready| ready == wake) {
        Ok(Woke::Paused)
    } else {
        Ok(Woke::Input)
    }
}

#[cfg(not(target_os = "macos"))]
fn wait_readable(
    fd: &OwnedFd,
    wake: &OwnedFd,
    timeout: Option<&Timespec>,
) -> Result<Woke, Errno> {
    use rustix::event::{PollFd, PollFlags, poll};
    let mut fds = [
        PollFd::new(fd, PollFlags::IN),
        PollFd::new(wake, PollFlags::IN),
    ];
    if poll(&mut fds, timeout)? == 0 {
        return Ok(Woke::TimedOut);
    }
    if !fds[1].revents().is_empty() {
        return Ok(Woke::Paused);
    }
    let revents = fds[0].revents();
    if revents.contains(PollFlags::NVAL) {
        return Err(Errno::BADF);
    }
    if revents.contains(PollFlags::ERR) && !revents.contains(PollFlags::IN) {
        return Err(Errno::IO);
    }
    Ok(Woke::Input)
}

/// Stops the reading of every handle on one terminal: a pause waits until
/// no reader is inside a wait or a read, and readers wait until the last
/// pause ends.
#[derive(Debug)]
struct Gate {
    state: Mutex<GateState>,
    /// Told when the last pause ends, and when the last reader leaves
    /// while paused.
    changed: Condvar,
    /// Every wait watches this pipe beside the terminal, and a pause writes
    /// a byte to it to end the waits in progress. It holds a byte only
    /// while paused (the last pause to end empties it), so a wait it ends
    /// always finds the gate shut.
    wake_read: OwnedFd,
    wake_write: OwnedFd,
}

#[derive(Debug, Default)]
struct GateState {
    /// Pauses held.
    paused: usize,
    /// Readers inside a wait or a read.
    reading: usize,
    /// Times reading resumed: the last pause held ended.
    ended: u64,
}

impl Gate {
    fn new() -> io::Result<Gate> {
        let (read, write) = io::pipe()?;
        let (wake_read, wake_write) =
            (OwnedFd::from(read), OwnedFd::from(write));
        // Neither end ever blocks: a pause writes at most one byte, and
        // emptying the pipe stops at its end.
        rustix::io::ioctl_fionbio(&wake_read, true).map_err(io_err)?;
        rustix::io::ioctl_fionbio(&wake_write, true).map_err(io_err)?;
        Ok(Gate {
            state: Mutex::default(),
            changed: Condvar::new(),
            wake_read,
            wake_write,
        })
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(
        &self,
        state: MutexGuard<'a, GateState>,
    ) -> MutexGuard<'a, GateState> {
        self.changed
            .wait(state)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Counts a reader in once no pause is held. Time spent waiting for the
    /// pauses to end moves `deadline` on by as long: a timeout counts only
    /// time spent waiting for input.
    fn enter(&self, deadline: &mut Option<Instant>) -> Reading<'_> {
        let mut state = self.lock();
        if state.paused > 0 {
            let parked = Instant::now();
            while state.paused > 0 {
                state = self.wait(state);
            }
            if let Some(d) = deadline.as_mut() {
                *d = d.checked_add(parked.elapsed()).unwrap_or(*d);
            }
        }
        state.reading += 1;
        Reading(self)
    }

    fn is_paused(&self) -> bool {
        self.lock().paused > 0
    }
}

/// A reader [`Gate::enter`] counted in, counted out when dropped.
struct Reading<'a>(&'a Gate);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.reading -= 1;
        if state.paused > 0 && state.reading == 0 {
            self.0.changed.notify_all();
        }
    }
}

/// Reading paused on every handle of a terminal by [`Tty::pause_input`];
/// it resumes when this is dropped.
#[derive(Debug)]
#[must_use = "reading resumes as soon as this is dropped"]
pub struct InputPaused {
    gate: Arc<Gate>,
}

impl Drop for InputPaused {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        state.paused -= 1;
        if state.paused == 0 {
            state.ended += 1;
            // Empties the pipe: it holds a byte if the pause ended a wait.
            let (wake, mut buf) = (&self.gate.wake_read, [0u8; 16]);
            while let Ok(1..) | Err(Errno::INTR) =
                rustix::io::read(wake, &mut buf)
            {}
            self.gate.changed.notify_all();
        }
    }
}

impl Tty {
    /// Opens `/dev/tty` for reading and writing.
    ///
    /// # Errors
    ///
    /// When the process has no controlling terminal or it cannot be opened.
    pub fn open() -> io::Result<Self> {
        let file =
            OpenOptions::new().read(true).write(true).open("/dev/tty")?;
        let read = OwnedFd::from(file);
        let write = read.try_clone()?;
        Tty::from_fds(read, write)
    }

    /// Wraps arbitrary descriptors (a pipe or a pty in tests).
    pub(crate) fn from_fds(read: OwnedFd, write: OwnedFd) -> io::Result<Tty> {
        Ok(Tty::with_gate(read, write, Arc::new(Gate::new()?)))
    }

    fn with_gate(read: OwnedFd, write: OwnedFd, gate: Arc<Gate>) -> Tty {
        Tty {
            read,
            write,
            original: None,
            raw: false,
            gate,
        }
    }

    /// Saves the current mode as the one to restore and switches to raw mode.
    /// Every enable from cooked mode re-captures the mode, so changes made
    /// while suspended survive; enabling while already raw does nothing.
    pub(crate) fn enable_raw(&mut self) -> io::Result<()> {
        if self.raw {
            return Ok(());
        }
        let current = tcgetattr(&self.read).map_err(io_err)?;
        let mut raw = current.clone();
        raw.make_raw();
        tcsetattr(&self.read, OptionalActions::Now, &raw).map_err(io_err)?;
        self.original = Some(current);
        self.raw = true;
        Ok(())
    }

    /// Raw mode again after a program few ran had the terminal, made from
    /// the mode saved before it, which stays the one to restore: whatever
    /// the program left (an editor killed in raw mode leaves raw mode) is
    /// not the shell's. As [`Tty::enable_raw`] when no mode is saved;
    /// enabling while already raw does nothing.
    pub(crate) fn enable_raw_as_saved(&mut self) -> io::Result<()> {
        if self.raw {
            return Ok(());
        }
        let Some(original) = &self.original else {
            return self.enable_raw();
        };
        let mut raw = original.clone();
        raw.make_raw();
        tcsetattr(&self.read, OptionalActions::Now, &raw).map_err(io_err)?;
        self.raw = true;
        Ok(())
    }

    /// Puts the saved mode back and drops queued input. Idempotent; a no-op
    /// if raw mode is off.
    pub(crate) fn restore(&mut self) -> io::Result<()> {
        if !self.raw {
            return Ok(());
        }
        self.restore_keeping_input()?;
        // Wheel reports that arrived after mouse reporting was turned off
        // must not reach the shell.
        tcflush(&self.read, QueueSelector::IFlush).map_err(io_err)
    }

    /// Puts the saved mode back, leaving queued input for whoever reads the
    /// terminal next (a program few runs on it). Idempotent; a no-op if
    /// raw mode is off.
    pub(crate) fn restore_keeping_input(&mut self) -> io::Result<()> {
        if !self.raw {
            return Ok(());
        }
        if let Some(original) = &self.original {
            tcsetattr(&self.read, OptionalActions::Now, original)
                .map_err(io_err)?;
        }
        self.raw = false;
        Ok(())
    }

    /// A handle for restoring from a panic hook; `None` until raw mode was
    /// enabled.
    pub(crate) fn restorer(&self) -> io::Result<Option<Restorer>> {
        match &self.original {
            Some(original) => Ok(Some(Restorer {
                fd: self.write.try_clone()?,
                original: original.clone(),
            })),
            None => Ok(None),
        }
    }

    /// Window size as `(columns, rows)`.
    ///
    /// # Errors
    ///
    /// When the descriptor is not a terminal, and `InvalidData` when the
    /// terminal reports zero in either dimension (not a usable size).
    pub fn size(&self) -> io::Result<(u16, u16)> {
        let Winsize { ws_row, ws_col, .. } =
            tcgetwinsize(&self.read).map_err(io_err)?;
        if ws_row == 0 || ws_col == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "terminal reports a zero window size",
            ));
        }
        Ok((ws_col, ws_row))
    }

    /// The size of one cell in pixels, `(width, height)`: the window's size
    /// in pixels over its size in cells, whole pixels only. `None` when the
    /// terminal does not tell its size in pixels (it says 0), when that is
    /// under a pixel a cell, or when this is not a terminal.
    #[must_use]
    pub fn cell_px(&self) -> Option<(u16, u16)> {
        let Winsize {
            ws_row,
            ws_col,
            ws_xpixel,
            ws_ypixel,
        } = tcgetwinsize(&self.read).ok()?;
        let w = ws_xpixel.checked_div(ws_col)?;
        let h = ws_ypixel.checked_div(ws_row)?;
        (w > 0 && h > 0).then_some((w, h))
    }

    /// Writes all of `bytes`, carrying on after interrupted writes.
    ///
    /// # Errors
    ///
    /// When a write fails (`BrokenPipe` once the terminal is gone), or
    /// `WriteZero` when the terminal accepts nothing.
    pub fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        write_all_fd(&self.write, bytes)
    }

    /// Reads what is available, waiting at most `timeout` (`None` blocks).
    /// `Ok(0)` means the timeout expired. An empty `buf` returns `Ok(0)` at
    /// once. While the input is paused ([`Tty::pause_input`]) it waits for
    /// the pause to end, and that time doesn't count against `timeout`.
    ///
    /// # Errors
    ///
    /// `UnexpectedEof` at end of input, and any error from waiting or
    /// reading other than an interruption (which is retried).
    pub fn read_timeout(
        &self,
        buf: &mut [u8],
        timeout: Option<Duration>,
    ) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        // A timeout too large to represent as an instant means "forever".
        let mut deadline =
            timeout.and_then(|t| Instant::now().checked_add(t));
        loop {
            // Counted out at the end of each round, so a pause waits for
            // nothing but a wait or a read in progress.
            let _reading = self.gate.enter(&mut deadline);
            let ts = deadline.map(|d| {
                wait_timespec(d.saturating_duration_since(Instant::now()))
            });
            match wait_readable(&self.read, &self.gate.wake_read, ts.as_ref())
            {
                Ok(Woke::TimedOut) => match deadline {
                    // A capped wait may end before the real deadline.
                    Some(d) if Instant::now() < d => continue,
                    _ => return Ok(0),
                },
                Ok(Woke::Paused) => continue,
                Ok(Woke::Input) => {}
                Err(Errno::INTR) => continue,
                Err(e) => return Err(io_err(e)),
            }
            // A pause that began as the wait ended leaves the input to
            // whoever reads the terminal next.
            if self.gate.is_paused() {
                continue;
            }
            match rustix::io::read(&self.read, &mut *buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => return Ok(n),
                Err(Errno::INTR) => {}
                Err(e) => return Err(io_err(e)),
            }
        }
    }

    /// Stops this handle and its clones from reading the terminal until the
    /// returned guard is dropped, so whatever is typed meanwhile stays for
    /// whoever reads it next (a program run on it with [`run_editor`]).
    /// Returns once none of them is inside [`Tty::read_timeout`]'s wait or
    /// read, ending the waits in progress; from then on they wait for the
    /// pause to end. Pauses may overlap: reading resumes when the last ends.
    ///
    /// It assumes one reader (few's input thread), and must come before
    /// the terminal is left (its mode restored, what was typed dropped): a
    /// reader past its wait finishes its read, which only the pause's own
    /// byte or typed input ends. A second reader taking that input, or the
    /// input dropped as the terminal is left, would keep the read, and so
    /// the pause, waiting for the next key, which would then go to few.
    ///
    /// # Errors
    ///
    /// When the waits in progress can't be ended.
    pub fn pause_input(&self) -> io::Result<InputPaused> {
        let gate = &self.gate;
        let mut state = gate.lock();
        state.paused += 1;
        // A pause already held wrote the byte (or nobody was reading).
        if state.paused == 1 && state.reading > 0 {
            loop {
                match rustix::io::write(&gate.wake_write, &[0]) {
                    // A full pipe ends the waits as well as a byte would.
                    Ok(_) | Err(Errno::AGAIN) => break,
                    Err(Errno::INTR) => {}
                    Err(e) => {
                        state.paused -= 1;
                        return Err(io_err(e));
                    }
                }
            }
        }
        while state.reading > 0 {
            state = gate.wait(state);
        }
        Ok(InputPaused {
            gate: Arc::clone(gate),
        })
    }

    /// How many times reading this terminal resumed after a pause
    /// ([`Tty::pause_input`]; pauses that overlap count once, when the last
    /// ends), on any of its handles. A reader that sees it change across a
    /// read knows the input went to a program meanwhile: what it held back
    /// of a sequence it read before was typed for that program.
    #[must_use]
    pub fn pauses_ended(&self) -> u64 {
        self.gate.lock().ended
    }

    /// A second handle on the same terminal (for the input thread). It does
    /// not carry the saved mode: restoring stays with the original. Pausing
    /// either pauses both ([`Tty::pause_input`]).
    ///
    /// # Errors
    ///
    /// When a descriptor cannot be duplicated.
    pub fn try_clone(&self) -> io::Result<Tty> {
        Ok(Tty::with_gate(
            self.read.try_clone()?,
            self.write.try_clone()?,
            Arc::clone(&self.gate),
        ))
    }
}

/// Starts a thread that forwards `SIGWINCH`, `SIGTSTP`, `SIGTERM`, `SIGHUP`
/// and `SIGINT` to `tx`. With the tty in raw mode the keyboard produces
/// bytes, not signals, so these cover external `kill` and window resizes. The
/// `SIGTSTP` [`suspend_self`] sends few's job is not forwarded.
///
/// A second `SIGTERM`/`SIGHUP`/`SIGINT` after the first was forwarded takes
/// the default action (terminates the process), so a pager that stopped
/// responding can still be killed.
///
/// While a program runs on the terminal ([`run_editor`]), the keyboard's
/// signals are the program's: a `SIGINT` that came meanwhile is dropped
/// (neither forwarded nor counted as a first), and a `SIGTSTP` stops few
/// at once, as it stops the program, rather than asking to suspend.
///
/// # Errors
///
/// When the signal handlers cannot be registered or the thread cannot be
/// started.
pub fn spawn_signal_thread(
    tx: impl Fn(PlatformSignal) + Send + 'static,
) -> io::Result<()> {
    let mut armed = Vec::new();
    for sig in [SIGTERM, SIGHUP, SIGINT] {
        let flag = Arc::new(AtomicBool::new(false));
        // Registered before `Signals`, so it sees the signal first and does
        // nothing until the flag is set by the first delivery.
        signal_hook::flag::register_conditional_default(
            sig,
            Arc::clone(&flag),
        )?;
        armed.push((sig, flag));
    }
    let mut signals =
        Signals::new([SIGWINCH, SIGTSTP, SIGTERM, SIGHUP, SIGINT])?;
    CATCHING_TSTP.store(true, Ordering::SeqCst);
    thread::Builder::new()
        .name("few-signals".into())
        .spawn(move || {
            for sig in signals.forever() {
                match sig {
                    SIGWINCH => tx(PlatformSignal::Resize),
                    // The one that few sent its job as it stopped it is no
                    // request to stop again.
                    SIGTSTP if took_own_stop() => {}
                    // The program on the terminal is being stopped (it
                    // puts the terminal back itself): few stops with it,
                    // leaving the terminal alone, and `fg` continues both.
                    SIGTSTP if EDITING.load(Ordering::SeqCst) => {
                        let _ = signal_hook::low_level::raise(SIGSTOP);
                    }
                    SIGTSTP => tx(PlatformSignal::Suspend),
                    SIGINT if interrupted_while_editing() => {}
                    SIGTERM | SIGHUP | SIGINT => {
                        if let Some((_, flag)) =
                            armed.iter().find(|(s, _)| *s == sig)
                        {
                            flag.store(true, Ordering::SeqCst);
                        }
                        tx(PlatformSignal::Terminate);
                    }
                    _ => {}
                }
            }
        })?;
    Ok(())
}

/// Whether `SIGTSTP` is caught (and forwarded by the signal thread): then it
/// no longer stops few by itself.
static CATCHING_TSTP: AtomicBool = AtomicBool::new(false);

/// `SIGTSTP`s few sent its own process group to stop its job that the
/// signal thread has not seen yet.
static OWN_STOPS: AtomicUsize = AtomicUsize::new(0);

/// Whether a `SIGTSTP` the signal thread sees is one that few sent its job
/// (counted off once seen).
fn took_own_stop() -> bool {
    OWN_STOPS
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

/// Whether a program runs on the terminal ([`run_editor`]): set only there.
static EDITING: AtomicBool = AtomicBool::new(false);

/// Set by each `SIGINT` that comes while a program runs on the terminal, as
/// it comes: the signal thread may see it only after the program exited
/// (one the interrupt ended).
///
/// signal-hook wakes the signal thread before it sets this, so the thread
/// may take a `SIGINT` while the program still runs, before the mark is
/// set; the mark then outlives the run, and the next `SIGINT` from outside
/// after it is dropped too, neither forwarded nor counted. The window is the
/// few nanoseconds between the two, and the keyboard sends no `SIGINT`
/// while few has it.
static INTERRUPTED: LazyLock<Arc<AtomicBool>> = LazyLock::new(Arc::default);

/// Whether a `SIGINT` the signal thread sees came while a program ran on
/// the terminal.
fn interrupted_while_editing() -> bool {
    let marked = INTERRUPTED.swap(false, Ordering::SeqCst);
    marked || EDITING.load(Ordering::SeqCst)
}

/// False while a program runs on the terminal: `SIGQUIT` takes its default
/// action only when this is true.
static QUIT_TAKES_DEFAULT: LazyLock<Arc<AtomicBool>> =
    LazyLock::new(|| Arc::new(AtomicBool::new(true)));

/// Whether `SIGQUIT` goes through [`QUIT_TAKES_DEFAULT`] yet.
static QUIT_HELD: Mutex<bool> = Mutex::new(false);

/// The keyboard's signals left to a program running on the terminal; few
/// takes them back when this is dropped.
struct Editing {
    /// Marks each `SIGINT` meanwhile ([`INTERRUPTED`]).
    interrupt: SigId,
}

impl Editing {
    fn start() -> io::Result<Editing> {
        let interrupt =
            signal_hook::flag::register(SIGINT, Arc::clone(&INTERRUPTED))?;
        // From here on, dropping it undoes all of this.
        let editing = Editing { interrupt };
        EDITING.store(true, Ordering::SeqCst);
        let mut held =
            QUIT_HELD.lock().unwrap_or_else(PoisonError::into_inner);
        if !*held {
            // Kept for good, never unregistered: with no action left,
            // signal-hook would leave `SIGQUIT` ignored.
            signal_hook::flag::register_conditional_default(
                SIGQUIT,
                Arc::clone(&QUIT_TAKES_DEFAULT),
            )?;
            *held = true;
        }
        QUIT_TAKES_DEFAULT.store(false, Ordering::SeqCst);
        Ok(editing)
    }
}

impl Drop for Editing {
    fn drop(&mut self) {
        QUIT_TAKES_DEFAULT.store(true, Ordering::SeqCst);
        EDITING.store(false, Ordering::SeqCst);
        signal_hook::low_level::unregister(self.interrupt);
    }
}

/// Runs `program` with `args` on the terminal and waits for it to exit,
/// returning its exit status. Its standard input, output and error are
/// `tty` (never few's own standard input, which may be a pipe), and it
/// stays in few's process group, few's job, as a shell would run it:
/// the keyboard's signals reach it. They leave few alone meanwhile:
/// `SIGINT` is neither forwarded nor counted as a first by the signal
/// thread ([`spawn_signal_thread`]), `SIGQUIT` does nothing, and `SIGTSTP`
/// stops few at once, with the program, instead of asking it to suspend.
/// Resizes, `SIGTERM` and `SIGHUP` are forwarded as ever. Pause the input
/// first ([`Tty::pause_input`]), so that every key typed reaches the
/// program. One program at a time.
///
/// Call it only once [`spawn_signal_thread`] runs: what marks a `SIGINT`
/// meanwhile is the last handler of `SIGINT` without it, and signal-hook
/// leaves a signal ignored once its last handler goes.
///
/// # Errors
///
/// When the program can't be started (missing, not executable), or the
/// terminal's descriptors can't be duplicated for it.
pub fn run_editor(
    tty: &Tty,
    program: &OsStr,
    args: &[OsString],
) -> io::Result<ExitStatus> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(tty.read.try_clone()?)
        .stdout(tty.write.try_clone()?)
        .stderr(tty.write.try_clone()?);
    // Before it starts: the keyboard's signals are the program's from its
    // first instant.
    let _editing = Editing::start()?;
    command.spawn()?.wait()
}

/// Stops few's job until it is continued, as `^Z` does in a shell: the
/// terminal sends `SIGTSTP` to its whole foreground process group, so with
/// the keyboard's signals off this sends it there itself. Whatever runs
/// few and waits for it (git, man, `xargs`, a script's shell) or feeds it
/// (a pipeline) stops too, and the shell gets the terminal back; its `fg`
/// continues them all.
///
/// few itself catches `SIGTSTP`, so it drops the copy it sent itself and
/// stops with `SIGSTOP` (the default action `SIGTSTP` would take). Returns
/// once few is continued; ask [`can_suspend`] first, as nothing continues
/// a stopped few whose process group is orphaned.
pub fn suspend_self() {
    let caught = CATCHING_TSTP.load(Ordering::SeqCst);
    if caught {
        OWN_STOPS.fetch_add(1, Ordering::SeqCst);
    }
    let sent = kill_current_process_group(Signal::TSTP).is_ok();
    if caught && !sent {
        took_own_stop();
    }
    // Uncaught, the signal few sent itself stopped it already.
    if caught || !sent {
        let _ = signal_hook::low_level::raise(signal_hook::consts::SIGSTOP);
    }
}

/// Whether something would continue few once [`suspend_self`] stopped it:
/// a shell with job control, in few's session but outside its process
/// group. Run as its session's leader (by tmux, `ssh -t host few f`, a
/// terminal profile), few's process group is orphaned: the terminal's
/// stop signals are discarded there, and few, stopped anyway, would
/// stay stopped for good.
///
/// few's parent tells. In another group of few's session, it is the
/// shell that started the job; in another session (or gone), there is no
/// such shell. A parent in few's own group (a `sh -c` running few, git,
/// man) is taken to have one around it, though that group may be orphaned
/// too.
#[must_use]
pub fn can_suspend() -> bool {
    let Some(parent) = getppid() else {
        return false;
    };
    if getpgid(Some(parent)).is_ok_and(|group| group == getpgrp()) {
        return true;
    }
    matches!(
        (getsid(Some(parent)), getsid(None)),
        (Ok(theirs), Ok(ours)) if theirs == ours
    )
}

/// Whether standard output is a terminal.
#[must_use]
pub fn stdout_is_tty() -> bool {
    io::stdout().is_terminal()
}

/// Whether standard input is a terminal.
#[must_use]
pub fn stdin_is_tty() -> bool {
    io::stdin().is_terminal()
}

/// Whether standard error is a terminal.
#[must_use]
pub fn stderr_is_tty() -> bool {
    io::stderr().is_terminal()
}

/// A file of its own on standard input (a duplicate of its descriptor), to
/// read it, or look at what it is, apart from `io::stdin()`.
///
/// # Errors
///
/// When the descriptor can't be duplicated (standard input is closed, say).
pub fn stdin_file() -> io::Result<File> {
    Ok(File::from(io::stdin().as_fd().try_clone_to_owned()?))
}

/// Whether `path` names the pipe `file` is an end of, reached by another
/// path or descriptor (`/dev/stdin`, `/dev/fd/0`): the same device and
/// inode as `file`'s own entry in `/dev/fd` (macOS gives a pipe there an
/// identity of its own, unlike `fstat`). Only looks: a named pipe is never
/// opened, so nothing waits for its writer.
#[must_use]
pub fn is_same_pipe(path: &Path, file: &File) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let pipe = |at: &Path| {
        std::fs::metadata(at)
            .ok()
            .filter(|meta| meta.file_type().is_fifo())
            .map(|meta| (meta.dev(), meta.ino()))
    };
    let Some(named) = pipe(path) else {
        return false;
    };
    pipe(Path::new(&format!("/dev/fd/{}", file.as_raw_fd()))) == Some(named)
}

/// This machine's name, as `uname -n` gives it: what a `file:` URL names
/// for a file here. `None` when it is empty or not text.
#[must_use]
pub fn hostname() -> Option<String> {
    let name = rustix::system::uname();
    let name = name.nodename().to_str().ok()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// Waits until the pipe `file` reads from has bytes to read, or none can
/// come any more (every writer closed it).
///
/// # Errors
///
/// When the system can't wait on it.
pub fn wait_until_readable(file: &File) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, poll};
    let mut fds = [PollFd::new(file, PollFlags::IN)];
    loop {
        match poll(&mut fds, None) {
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// Waits at most `wait` until the pipe `file` reads from has bytes to read,
/// or none can come any more; whether either came to pass.
///
/// # Errors
///
/// When the system can't wait on it.
pub fn readable_within(file: &File, wait: Duration) -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let until = Instant::now() + wait;
    let mut fds = [PollFd::new(file, PollFlags::IN)];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let timeout = Timespec::try_from(left)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        match poll(&mut fds, Some(&timeout)) {
            Ok(ready) => return Ok(ready > 0),
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// How many bytes wait in the pipe `file` reads from: a read of at most
/// that many returns at once.
///
/// # Errors
///
/// When the system doesn't tell.
pub fn unread_bytes(file: &File) -> io::Result<u64> {
    Ok(rustix::io::ioctl_fionread(file)?)
}

/// Kills every process in the group `leader` leads (a program few
/// started in a group of its own), the processes it started included, with
/// `SIGKILL`. Only while the leader is not reaped yet: its group's number is
/// its own until then, and may be another's after.
///
/// # Errors
///
/// When there is no such group, or it can't be signalled.
pub fn kill_process_group(leader: u32) -> io::Result<()> {
    Ok(rustix::process::kill_process_group(
        pid_of(leader)?,
        Signal::KILL,
    )?)
}

/// Waits until `child`, a process few started, has ended, without
/// reaping it: it is still to be waited for, so its process ID (and its
/// group's) stays its own meanwhile. Interrupted waits are tried again.
///
/// # Errors
///
/// When the system can't wait so, or `child` is no unreaped child of few.
#[cfg(not(any(target_os = "openbsd", target_os = "cygwin")))]
pub fn wait_until_exited(child: u32) -> io::Result<()> {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    let pid = pid_of(child)?;
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// `id` as a process ID.
fn pid_of(id: u32) -> io::Result<Pid> {
    i32::try_from(id)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use std::os::fd::AsFd;

    /// A real pty pair: the master (the "terminal emulator" side) and a `Tty`
    /// on the slave.
    pub(crate) fn pty() -> (OwnedFd, Tty) {
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let slave = rustix::fs::open(
            name.as_c_str(),
            OFlags::RDWR | OFlags::NOCTTY,
            Mode::empty(),
        )
        .unwrap();
        let write = slave.try_clone().unwrap();
        (master, Tty::from_fds(slave, write).unwrap())
    }

    pub(crate) fn set_size(master: &OwnedFd, cols: u16, rows: u16) {
        set_size_px(master, cols, rows, (0, 0));
    }

    /// The window size in cells, and in pixels (`(0, 0)`: not told).
    pub(crate) fn set_size_px(
        master: &OwnedFd,
        cols: u16,
        rows: u16,
        (w, h): (u16, u16),
    ) {
        rustix::termios::tcsetwinsize(
            master,
            Winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: w,
                ws_ypixel: h,
            },
        )
        .unwrap();
    }

    /// Everything readable from `fd` right now (waits up to 200 ms for the
    /// first byte, then until the stream goes quiet for 50 ms).
    pub(crate) fn drain(fd: &OwnedFd) -> Vec<u8> {
        let mut out = Vec::new();
        let mut wait = Duration::from_millis(200);
        loop {
            let ts = Timespec {
                tv_sec: 0,
                tv_nsec: i64::try_from(wait.as_nanos()).unwrap(),
            };
            let mut fds = [PollFd::new(fd, PollFlags::IN)];
            if poll(&mut fds, Some(&ts)).unwrap() == 0 {
                return out;
            }
            let mut buf = [0u8; 4096];
            // EOF, or EIO once every slave fd is closed (Linux): end of
            // stream; any other error is a bug in the test.
            let n = match rustix::io::read(fd, &mut buf[..]) {
                Ok(n) => n,
                Err(Errno::IO) => 0,
                Err(e) => panic!("drain: {e}"),
            };
            if n == 0 {
                return out;
            }
            out.extend_from_slice(&buf[..n]);
            wait = Duration::from_millis(50);
        }
    }

    /// A `Tty` over two pipes: it reads `r1` and writes `w2`. Returns the
    /// test's feeding end `w1`, the draining end `r2` and the `Tty`.
    pub(crate) fn pipe_tty() -> (OwnedFd, OwnedFd, Tty) {
        let (r1, w1) = rustix::pipe::pipe().unwrap();
        let (r2, w2) = rustix::pipe::pipe().unwrap();
        (w1, r2, Tty::from_fds(r1, w2).unwrap())
    }

    pub(crate) fn termios_of(tty: &Tty) -> Termios {
        tcgetattr(tty.read.as_fd()).unwrap()
    }

    /// Sets `tty`'s mode to `t`, as another program on the terminal would.
    pub(crate) fn set_termios(tty: &Tty, t: &Termios) {
        tcsetattr(tty.read.as_fd(), OptionalActions::Now, t).unwrap();
    }

    /// Whether `tty` has input to read within `within`, without reading it.
    pub(crate) fn has_input(tty: &Tty, within: Duration) -> bool {
        let woke = wait_readable(
            &tty.read,
            &tty.gate.wake_read,
            Some(&wait_timespec(within)),
        );
        woke.unwrap() == Woke::Input
    }

    pub(crate) fn is_cooked(tty: &Tty) -> bool {
        use rustix::termios::LocalModes;
        let t = termios_of(tty);
        t.local_modes.contains(LocalModes::ICANON)
            && t.local_modes.contains(LocalModes::ECHO)
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use std::sync::mpsc;

    /// Reads into a `len`-byte buffer; returns the bytes read and the time
    /// taken.
    fn read(
        tty: &Tty,
        len: usize,
        timeout: Option<Duration>,
    ) -> (Vec<u8>, Duration) {
        let mut buf = vec![0u8; len];
        let t0 = Instant::now();
        let n = tty.read_timeout(&mut buf, timeout).unwrap();
        buf.truncate(n);
        (buf, t0.elapsed())
    }

    #[test]
    fn a_child_is_left_to_be_reaped_and_its_group_killed_whole() {
        #[cfg(not(any(target_os = "openbsd", target_os = "cygwin")))]
        {
            // Waited for, a child that ended is left to be reaped.
            let mut child = std::process::Command::new("sh")
                .args(["-c", "exit 3"])
                .spawn()
                .unwrap();
            wait_until_exited(child.id()).unwrap();
            // Not reaped: its status is still there to take.
            let status = child.try_wait().unwrap().expect("ended");
            assert_eq!(status.code(), Some(3));
            // Reaped, there is nothing left to wait for.
            assert!(wait_until_exited(child.id()).is_err());
        }
        use std::io::BufRead;
        use std::os::unix::process::CommandExt;
        // A leader in a group of its own, with a child that would outlive
        // it.
        let mut leader = std::process::Command::new("sh")
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut said = String::new();
        let out = leader.stdout.take().unwrap();
        io::BufReader::new(out).read_line(&mut said).unwrap();
        let child = Pid::from_raw(said.trim().parse().unwrap()).unwrap();
        assert!(rustix::process::test_kill_process(child).is_ok());
        kill_process_group(leader.id()).unwrap();
        assert!(!leader.wait().unwrap().success());
        // The child is gone, once its new parent reaped it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while rustix::process::test_kill_process(child).is_ok() {
            assert!(Instant::now() < deadline, "the child still runs");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_read_returns_data_when_it_comes_or_is_there_and_the_end_at_once() {
        for timeout in [Some(Duration::from_secs(5)), None] {
            let (w1, _r2, tty) = pipe_tty();
            let writer = thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                rustix::io::write(&w1, b"late").unwrap();
                w1
            });
            let (got, took) = read(&tty, 8, timeout);
            assert_eq!(got, b"late", "{timeout:?}");
            assert!(
                took >= Duration::from_millis(40),
                "{timeout:?}: {took:?}"
            );
            assert!(
                took < Duration::from_secs(4),
                "{timeout:?}: returned at the data, not at the deadline"
            );
            drop(writer.join().unwrap());
        }

        // `Duration::MAX` cannot be an instant, so it waits like `None`; 1e9
        // s is above the 1e8 s limit of select(2) on macOS; 1e8 s is at it.
        for timeout in [
            Duration::MAX,
            Duration::from_secs(1_000_000_000),
            Duration::from_secs(100_000_000),
        ] {
            let (w1, _r2, tty) = pipe_tty();
            rustix::io::write(&w1, b"ok").unwrap();
            let (got, took) = read(&tty, 4, Some(timeout));
            assert_eq!(got, b"ok", "{timeout:?}");
            assert!(took < Duration::from_secs(5), "{timeout:?}: {took:?}");
        }

        let (w1, _r2, tty) = pipe_tty();
        drop(w1);
        let mut buf = [0u8; 4];
        let t0 = Instant::now();
        let err = tty
            .read_timeout(&mut buf, Some(Duration::from_secs(5)))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert!(t0.elapsed() < Duration::from_secs(1));
    }

    extern "C" fn noop_handler(_: i32) {}

    #[test]
    fn read_timeout_survives_eintr_and_still_honours_the_deadline() {
        use nix::sys::signal::{
            SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction,
        };
        use std::os::unix::thread::JoinHandleExt;
        // SIGUSR2 gets a handler installed without SA_RESTART, and is sent to
        // the polling thread itself, so its wait really returns EINTR.
        let action = SigAction::new(
            SigHandler::Handler(noop_handler),
            SaFlags::empty(),
            SigSet::empty(),
        );
        // SAFETY: the handler does nothing, so it is async-signal-safe.
        unsafe { sigaction(Signal::SIGUSR2, &action) }.unwrap();
        let (_w1, _r2, tty) = pipe_tty();
        let poller = thread::spawn(move || {
            let mut buf = [0u8; 4];
            let t0 = Instant::now();
            let r =
                tty.read_timeout(&mut buf, Some(Duration::from_millis(300)));
            (r, t0.elapsed(), tty)
        });
        let target = poller.as_pthread_t();
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(20));
            // The poller is still running (it waits 300 ms).
            nix::sys::pthread::pthread_kill(target, Signal::SIGUSR2).unwrap();
        }
        let (r, elapsed, _tty) = poller.join().unwrap();
        assert_eq!(r.unwrap(), 0);
        assert!(elapsed >= Duration::from_millis(290), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    }

    /// Re-runs the named test of this binary as a child process (with
    /// `FEW_CHILD=1`), optionally with `slave` as its controlling terminal
    /// and stdin. Kills it after 20 s.
    fn run_child(
        test: &str,
        slave: Option<&OwnedFd>,
    ) -> std::process::ExitStatus {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        let name = format!(
            "{}::{test}",
            module_path!().split_once("::").map_or("", |(_, rest)| rest)
        );
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", &name, "--nocapture", "--test-threads=1"])
            .env("FEW_CHILD", "1");
        if let Some(slave) = slave {
            // Only stdin is the pty: output written to a pty nobody reads
            // would make the child's exit wait for it to drain.
            cmd.stdin(Stdio::from(slave.try_clone().unwrap()));
            // SAFETY: only plain system calls between fork and exec
            // (`setsid` and an `ioctl`).
            unsafe {
                cmd.pre_exec(|| {
                    rustix::process::setsid()?;
                    rustix::process::ioctl_tiocsctty(std::io::stdin())?;
                    Ok(())
                });
            }
        }
        let mut child = cmd.spawn().unwrap();
        let t0 = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if t0.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("child {name} hung (killed after 20 s)");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// Exit code a child test uses to prove it ran to the end.
    const CHILD_OK: i32 = 42;

    fn in_child() -> bool {
        std::env::var_os("FEW_CHILD").is_some()
    }

    /// Child half of `open_dev_tty_read_timeout_really_times_out`; a no-op in
    /// a normal run.
    #[test]
    fn child_open_dev_tty_read_timeout() {
        if !in_child() {
            return;
        }
        let tty = Tty::open().expect("child has a controlling terminal");
        let mut buf = [0u8; 8];
        let t0 = Instant::now();
        let n = tty
            .read_timeout(&mut buf, Some(Duration::from_millis(30)))
            .unwrap();
        assert_eq!(n, 0);
        assert!(
            t0.elapsed() >= Duration::from_millis(25),
            "{:?}",
            t0.elapsed()
        );
        assert!(t0.elapsed() < Duration::from_secs(5));
        // Distinct from 0, which a child that ran no test at all also gives.
        std::process::exit(CHILD_OK);
    }

    #[test]
    fn open_dev_tty_read_timeout_really_times_out() {
        if in_child() {
            return;
        }
        // macOS `poll(2)` flags /dev/tty as invalid; this is the regression
        // test.
        let (master, tty) = pty();
        let status =
            run_child("child_open_dev_tty_read_timeout", Some(&tty.read));
        drop(master);
        assert_eq!(status.code(), Some(CHILD_OK), "{status:?}");
    }

    #[test]
    fn signals_are_forwarded_in_order_and_a_burst_of_resizes_is_never_lost() {
        let _s = signals_to_myself();
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        spawn_signal_thread(move |s| {
            let _ = tx.lock().unwrap().send(s);
        })
        .unwrap();
        let cases = [
            (SIGWINCH, PlatformSignal::Resize),
            (SIGTSTP, PlatformSignal::Suspend),
            (SIGTERM, PlatformSignal::Terminate),
        ];
        for (sig, expect) in cases {
            signal_hook::low_level::raise(sig).unwrap();
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                expect,
                "signal {sig}"
            );
        }
        // Resizes in a burst are each told or taken together, never lost.
        for _ in 0..10 {
            signal_hook::low_level::raise(SIGWINCH).unwrap();
        }
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            PlatformSignal::Resize
        );
    }

    // ---- pausing the input, and running a program on the terminal ----

    /// Reads `tty` on a thread of its own, `timeout` at a time, sending what
    /// each read brings, until the terminal goes away.
    fn reader(
        tty: Tty,
        timeout: Option<Duration>,
    ) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = [0u8; 64];
            while let Ok(n) = tty.read_timeout(&mut buf, timeout) {
                if n > 0 && tx.send(buf[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        rx
    }

    /// What `read` sends until `len` bytes came, giving up after 5 s.
    fn received(read: &mpsc::Receiver<Vec<u8>>, len: usize) -> Vec<u8> {
        let give_up = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < len {
            match read.recv_timeout(
                give_up.saturating_duration_since(Instant::now()),
            ) {
                Ok(bytes) => got.extend(bytes),
                Err(_) => break,
            }
        }
        got
    }

    /// Waits until a reader of `tty` (or of a clone) is inside a read,
    /// giving up after 5 s.
    fn wait_until_reading(tty: &Tty) {
        let give_up = Instant::now() + Duration::from_secs(5);
        while tty.gate.lock().reading == 0 {
            assert!(Instant::now() < give_up, "no reader came");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// A raw pty whose input a reader on a clone reads, `timeout` at a
    /// time, shown to be reading.
    fn read_on_a_thread(
        timeout: Option<Duration>,
    ) -> (OwnedFd, Tty, mpsc::Receiver<Vec<u8>>) {
        let (master, mut tty) = pty();
        tty.enable_raw().unwrap();
        let read = reader(tty.try_clone().unwrap(), timeout);
        rustix::io::write(&master, b"x").unwrap();
        assert_eq!(received(&read, 1), b"x", "the reader reads");
        (master, tty, read)
    }

    #[test]
    fn a_pause_waits_for_a_reader_and_the_reader_waits_out_its_timeout() {
        let (master, tty, read) = read_on_a_thread(None);
        // The reader is back in a wait that has no end but input.
        wait_until_reading(&tty);
        let (done, pausing) = mpsc::channel();
        let pauser = tty.try_clone().unwrap();
        thread::spawn(move || {
            let _ = done.send(pauser.pause_input().unwrap());
        });
        let paused = pausing
            .recv_timeout(Duration::from_secs(5))
            .expect("the pause ends the reader's wait");
        rustix::io::write(&master, b"abc").unwrap();
        assert!(
            read.recv_timeout(Duration::from_millis(200)).is_err(),
            "read while paused"
        );
        drop(paused);
        assert_eq!(received(&read, 3), b"abc");

        let (_master, tty) = pty();
        let timeout = Duration::from_millis(500);
        let clone = tty.try_clone().unwrap();
        let (done, ended) = mpsc::channel();
        thread::spawn(move || {
            let mut buf = [0u8; 8];
            let t0 = Instant::now();
            let got = clone.read_timeout(&mut buf, Some(timeout)).unwrap();
            let _ = done.send((got, t0, Instant::now()));
        });
        wait_until_reading(&tty);
        let paused = tty.pause_input().unwrap();
        let paused_at = Instant::now();
        // Longer than the whole timeout.
        thread::sleep(timeout + Duration::from_millis(200));
        assert!(ended.try_recv().is_err(), "timed out while paused");
        let resumed_at = Instant::now();
        drop(paused);
        let (got, t0, end) =
            ended.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got, 0);
        // What was left of the timeout when the pause began is waited out
        // after it (a little less: the reader parked just after the pause
        // returned at the latest).
        let left = (t0 + timeout).saturating_duration_since(paused_at);
        assert!(
            end + Duration::from_millis(50) >= resumed_at + left,
            "ended {:?} after resuming, {left:?} was left",
            end - resumed_at
        );
        assert!(end < resumed_at + timeout + Duration::from_secs(2));
    }

    /// Signals and the state of a program running on the terminal belong to
    /// the process: tests that raise signals or run a program take turns
    /// when tests share a process.
    static PROCESS_SIGNALS: Mutex<()> = Mutex::new(());

    fn signals_to_myself() -> MutexGuard<'static, ()> {
        PROCESS_SIGNALS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// A file of this test's own in the temporary directory.
    fn scratch(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("few-term-{name}-{}", std::process::id()))
    }

    /// The arguments of `sh -c script`, with `args` as `$1`, `$2`, ...
    fn sh(script: &str, args: &[&OsStr]) -> Vec<OsString> {
        let mut all: Vec<OsString> =
            vec!["-c".into(), script.into(), "sh".into()];
        all.extend(args.iter().map(|&arg| arg.to_owned()));
        all
    }

    #[test]
    fn run_editor_gives_the_program_the_terminal() {
        let _s = signals_to_myself();
        let (master, tty) = pty();
        let slave = rustix::pty::ptsname(&master, Vec::new()).unwrap();
        let out = scratch("terminal");
        // Each answer on a line of its own, whether the tool ends it with
        // a line end or not (some builds of tty don't).
        let script = "echo \"$(tty)\" > \"$1\"; \
             echo \"$(ps -o pgid= -p $$)\" >> \"$1\"; echo shown; \
             echo said >&2
read line; echo \"$line\" >> \"$1\"";
        let (done, finished) = mpsc::channel();
        let editor = tty.try_clone().unwrap();
        let args = sh(script, &[out.as_os_str()]);
        thread::spawn(move || {
            let _ = done.send(run_editor(&editor, OsStr::new("sh"), &args));
        });
        rustix::io::write(&master, b"typed\n").unwrap();
        let status = finished
            .recv_timeout(Duration::from_secs(10))
            .expect("the program reads its line from the terminal")
            .unwrap();
        assert!(status.success(), "{status:?}");
        let written = std::fs::read_to_string(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        let lines: Vec<&str> = written.lines().map(str::trim).collect();
        let group = getpgrp().as_raw_nonzero().to_string();
        assert_eq!(
            lines,
            [slave.to_str().unwrap(), group.as_str(), "typed"],
            "its terminal, its process group (few's), its line"
        );
        let shown = String::from_utf8_lossy(&drain(&master)).into_owned();
        assert!(
            shown.contains("shown") && shown.contains("said"),
            "output and errors on the terminal: {shown:?}"
        );
    }

    /// Forwards the signal thread's signals to a channel.
    fn told_signals() -> mpsc::Receiver<PlatformSignal> {
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        spawn_signal_thread(move |s| {
            let _ = tx.lock().unwrap().send(s);
        })
        .unwrap();
        rx
    }

    /// Child half of
    /// `a_stop_while_a_program_runs_stops_few_with_it_and_is_no_suspend`;
    /// a no-op in a normal run.
    #[test]
    fn child_stop_while_a_program_runs() {
        if !in_child() {
            return;
        }
        let told = told_signals();
        let (_master, tty) = pty();
        let state = scratch("stopped");
        // The program stops few as the keyboard's stop would, waits until
        // it is stopped, writes down its state and continues it, as `fg`
        // would.
        let script = r#"kill -TSTP $PPID
i=0
while [ $i -lt 100 ]; do
  state=$(ps -o stat= -p $PPID)
  case $state in T*) break ;; esac
  sleep 0.05; i=$((i + 1))
done
echo "$state" > "$1"; kill -CONT $PPID"#;
        let status = run_editor(
            &tty,
            OsStr::new("sh"),
            &sh(script, &[state.as_os_str()]),
        )
        .unwrap();
        assert!(status.success(), "{status:?}");
        let seen = std::fs::read_to_string(&state).unwrap();
        let _ = std::fs::remove_file(&state);
        assert!(seen.trim_start().starts_with('T'), "few was {seen:?}");
        assert_eq!(
            told.recv_timeout(Duration::from_millis(200)).ok(),
            None,
            "nothing told"
        );
        // A program that can't start leaves the stop as it was: told, and
        // few goes on.
        let err = run_editor(&tty, OsStr::new("few-no-such-program"), &[])
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
        signal_hook::low_level::raise(SIGTSTP).unwrap();
        assert_eq!(
            told.recv_timeout(Duration::from_secs(5)).unwrap(),
            PlatformSignal::Suspend
        );
        std::process::exit(CHILD_OK);
    }

    #[test]
    fn a_stop_while_a_program_runs_stops_few_with_it_and_is_no_suspend() {
        if in_child() {
            return;
        }
        let status = run_child("child_stop_while_a_program_runs", None);
        assert_eq!(status.code(), Some(CHILD_OK), "{status:?}");
    }

    #[test]
    fn the_window_size_is_its_cells_and_the_cell_size_its_pixels_over_them() {
        let (master, tty) = pty();
        for (cols, rows) in [(100, 40), (65535, 65535)] {
            set_size(&master, cols, rows);
            assert_eq!(tty.size().unwrap(), (cols, rows));
        }
        // A zero in either dimension is not a usable size.
        for (cols, rows) in [(80, 0), (0, 24)] {
            set_size(&master, cols, rows);
            let err = tty.size().unwrap_err();
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "{cols}x{rows}"
            );
        }
        // A pipe has no size at all.
        let (_w1, _r2, pipe) = pipe_tty();
        assert!(pipe.size().is_err());

        let (master, tty) = pty();
        // (columns, rows, window pixels, cell pixels)
        let table = [
            (100, 40, (1000, 800), Some((10, 20))),
            // Padding pixels that do not make a whole cell are dropped.
            (80, 24, (1283, 409), Some((16, 17))),
            // A terminal that does not tell its pixels says 0.
            (80, 24, (0, 0), None),
            (80, 24, (800, 0), None),
            // Less than a pixel a cell is no size at all.
            (80, 24, (40, 480), None),
            // Nor is a window of no cells.
            (0, 24, (800, 480), None),
        ];
        for (cols, rows, px, want) in table {
            set_size_px(&master, cols, rows, px);
            assert_eq!(tty.cell_px(), want, "{cols}x{rows} cells, {px:?} px");
        }
        let (_w1, _r2, pipe) = pipe_tty();
        assert_eq!(pipe.cell_px(), None, "a pipe has no cells");
    }
}
