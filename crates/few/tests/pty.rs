#![cfg(unix)]
//! End-to-end tests of the `few` binary. Interactive tests run it in a
//! pseudo-terminal and replay its output through a vt100 emulator; the rest
//! run it with pipes. Every wait polls the output against a deadline (no
//! fixed sleeps decide an outcome), and a failing test kills its child.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use portable_pty::{
    Child, CommandBuilder, MasterPty, PtySize, native_pty_system,
};

const BIN: &str = env!("CARGO_BIN_EXE_few");
const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
const SYNC_END: &[u8] = b"\x1b[?2026l";
/// The longest any single wait may take before the test fails. Every wait is
/// on a condition and returns as soon as it holds, so this only guards
/// against a hang; it is long enough for a machine under heavy load.
const DEADLINE: Duration = Duration::from_secs(30);
/// Environment that changes few's behaviour; cleared unless a test sets it.
const CLEARED: [&str; 18] = [
    "NO_COLOR",
    "LESS",
    "FEW",
    "LESSOPEN",
    "LESSCLOSE",
    "LESSSECURE",
    "VISUAL",
    "EDITOR",
    "LESS_TERMCAP_md",
    "LESS_TERMCAP_us",
    "TMUX",
    "ZELLIJ",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "KITTY_WINDOW_ID",
    "WT_SESSION",
    "SSH_CONNECTION",
    "SSH_TTY",
];
/// Parts of the exit sequence every exit path must write, in this order.
const RESTORE: [&[u8]; 5] = [
    b"\x1b[?1007l",
    b"\x1b[<u",
    b"\x1b[?7h",
    b"\x1b[?25h",
    b"\x1b[?1049l",
];
/// few runs under this shell script, which stays the session leader: when
/// few exits it prints the end marker with few's exit code and waits, so
/// the terminal is never revoked (macOS revokes it when the session leader
/// exits, which can drop the last output) and everything few wrote comes
/// before the marker.
const WRAPPER: &str =
    r#""$@"; code=$?; printf '<<few-pty-end %d>>' "$code"; read _"#;
const END_MARKER: &[u8] = b"<<few-pty-end ";

// ---- helpers ----

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle).is_some()
}

/// Whether `parts` appear in `hay` in this order.
fn in_order(hay: &[u8], parts: &[&[u8]]) -> bool {
    let mut rest = hay;
    parts.iter().all(|p| match find(rest, p) {
        Some(i) => {
            rest = &rest[i + p.len()..];
            true
        }
        None => false,
    })
}

/// Whether the terminal was put back after the last frame.
fn restored(out: &[u8]) -> bool {
    let after = rfind(out, SYNC_END).map_or(0, |i| i + SYNC_END.len());
    in_order(&out[after..], &RESTORE)
}

/// `line 1\n` … `line n\n`.
fn lines(n: usize) -> Vec<u8> {
    (1..=n)
        .map(|i| format!("line {i}\n"))
        .collect::<String>()
        .into_bytes()
}

fn row(s: &vt100::Screen, y: u16) -> String {
    s.rows(0, s.size().1.get())
        .nth(usize::from(y))
        .unwrap_or_default()
}

/// A temporary directory, removed on drop. few runs inside it, so file
/// names (and the status line) stay short.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!("few-pty-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A named pipe in a test's directory that a producer waits on with
/// `read _ < NAME` until the test lets it go on: a producer's later part
/// comes when the test has seen what the first part did, however long few
/// took to start.
struct Gate(PathBuf);

impl Gate {
    fn new(dir: &Dir, name: &str) -> Gate {
        let path = dir.0.join(name);
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success(), "mkfifo {}", path.display());
        Gate(path)
    }

    /// Lets the producer waiting on it go on.
    fn release(&self) {
        let mut pipe = OpenOptions::new().write(true).open(&self.0).unwrap();
        pipe.write_all(b"\n").unwrap();
    }
}

/// A side of a vt100 screen, which is never 0 cells long.
fn side(cells: u16) -> NonZeroU16 {
    NonZeroU16::new(cells).expect("a screen has rows and columns")
}

/// few running in a pty (under [`WRAPPER`]), with everything it wrote so
/// far.
struct Term {
    /// The wrapper shell.
    shell: Box<dyn Child + Send + Sync>,
    /// few's own process id, once looked up.
    few_pid: Option<u32>,
    /// Held so the terminal stays open while few runs.
    _master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    rx: Receiver<Vec<u8>>,
    out: Vec<u8>,
    /// How much of `out` the emulator has seen.
    fed: usize,
    parser: vt100::Parser,
    exit_code: Option<u32>,
}

fn spawn(
    dir: &Dir,
    args: &[&str],
    env: &[(&str, &str)],
    w: u16,
    h: u16,
) -> Term {
    spawn_px(dir, args, env, (w, h), (0, 0))
}

/// [`spawn`] in a terminal `w`×`h` cells, `px` pixels in all (`(0, 0)`:
/// not told).
fn spawn_px(
    dir: &Dir,
    args: &[&str],
    env: &[(&str, &str)],
    size: (u16, u16),
    px: (u16, u16),
) -> Term {
    spawn_script(dir, WRAPPER, args, env, size, px)
}

/// [`spawn`] with standard input coming from the shell command `producer`
/// (`producer | few ARGS`). The end marker comes as few exits, whatever
/// the producer still does.
fn spawn_piped(
    dir: &Dir,
    producer: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> Term {
    spawn_piped_in(dir, producer, args, env, (80, 24))
}

/// [`spawn_piped`] in a terminal `w`×`h` cells.
fn spawn_piped_in(
    dir: &Dir,
    producer: &str,
    args: &[&str],
    env: &[(&str, &str)],
    size: (u16, u16),
) -> Term {
    let script = format!(
        "{producer} | {{ \"$@\"; code=$?; printf '<<few-pty-end %d>>' \
         \"$code\"; read _ </dev/tty; }}"
    );
    spawn_script(dir, &script, args, env, size, (0, 0))
}

/// [`spawn_piped`] where `Ctrl+C` reaches few but not the shell that
/// reports its exit (which ignores it), so a death by `SIGINT` is told as
/// exit code 130.
fn spawn_piped_reporting_ctrl_c(
    dir: &Dir,
    producer: &str,
    args: &[&str],
) -> Term {
    let script = format!(
        "{producer} | {{ trap ':' INT; \"$@\"; code=$?; printf \
         '<<few-pty-end %d>>' \"$code\"; read _ </dev/tty; }}"
    );
    spawn_script(dir, &script, args, &[], (80, 24), (0, 0))
}

/// What the tests run few with before their own arguments: one bottom row,
/// the status row with its hints, which their screens were written for. The
/// keys line under the status line has tests of its own
/// ([`spawn_as_given`]).
const ONE_BOTTOM_ROW: &str = "--no-keys-line";

/// few run by the shell `script` (which runs it as `"$@"` and prints the
/// end marker as [`WRAPPER`] does) in a `w`×`h` terminal, with one bottom
/// row ([`ONE_BOTTOM_ROW`]) unless `args` say otherwise.
fn spawn_script(
    dir: &Dir,
    script: &str,
    args: &[&str],
    env: &[(&str, &str)],
    size: (u16, u16),
    px: (u16, u16),
) -> Term {
    let args = [&[ONE_BOTTOM_ROW], args].concat();
    spawn_few(dir, script, &args, env, size, px)
}

/// few run by the shell `script` with exactly `args`, in a `w`×`h`
/// terminal of `px` pixels.
fn spawn_few(
    dir: &Dir,
    script: &str,
    args: &[&str],
    env: &[(&str, &str)],
    (w, h): (u16, u16),
    (pixel_width, pixel_height): (u16, u16),
) -> Term {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows: h,
            cols: w,
            pixel_width,
            pixel_height,
        })
        .unwrap();
    let mut cmd = CommandBuilder::new("/bin/sh");
    cmd.args(["-c", script, "sh", BIN]);
    cmd.args(args);
    cmd.cwd(&dir.0);
    for k in CLEARED {
        cmd.env_remove(k);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("XDG_CONFIG_HOME", no_config_home());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let shell = pair.slave.spawn_command(cmd).unwrap();
    let mut reader = pair.master.try_clone_reader().unwrap();
    let writer = pair.master.take_writer().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    });
    Term {
        shell,
        few_pid: None,
        _master: pair.master,
        writer,
        rx,
        out: Vec::new(),
        fed: 0,
        parser: vt100::Parser::new(side(h), side(w), 0),
        exit_code: None,
    }
}

/// few showing `content` as `t.txt` in a `w`×`h` terminal, after `args`.
fn few(
    args: &[&str],
    env: &[(&str, &str)],
    content: &[u8],
    w: u16,
    h: u16,
) -> (Term, Dir) {
    let dir = Dir::new();
    dir.file("t.txt", content);
    let mut all = args.to_vec();
    all.push("t.txt");
    (spawn(&dir, &all, env, w, h), dir)
}

fn spawn_few_with_file(content: &[u8], w: u16, h: u16) -> (Term, Dir) {
    few(&[], &[], content, w, h)
}

fn spawn_few_with_args(
    args: &[&str],
    content: &[u8],
    w: u16,
    h: u16,
) -> (Term, Dir) {
    few(args, &[], content, w, h)
}

impl Term {
    /// Waits until `until` for more output; false when none came.
    fn pump(&mut self, until: Instant) -> bool {
        let wait = until.saturating_duration_since(Instant::now());
        match self.rx.recv_timeout(wait) {
            Ok(chunk) => {
                self.out.extend_from_slice(&chunk);
                true
            }
            Err(
                RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected,
            ) => false,
        }
    }

    fn feed_to(&mut self, end: usize) {
        self.parser.process(&self.out[self.fed..end]);
        self.fed = end;
    }

    fn feed_all(&mut self) {
        self.feed_to(self.out.len());
    }

    /// Inside a synchronized update that has not ended yet.
    fn mid_frame(&self) -> bool {
        rfind(&self.out, SYNC_BEGIN) > rfind(&self.out, SYNC_END)
    }

    fn dump(&self) -> String {
        format!(
            "screen:\n{}\nlast output: {:?}",
            self.parser.screen().contents(),
            String::from_utf8_lossy(
                &self.out[self.out.len().saturating_sub(400)..]
            )
        )
    }

    /// The bytes of the next complete frame not yet given to the emulator
    /// (from the last fed byte to its `SYNC_END`), after feeding them.
    fn read_until_frame_raw(&mut self) -> Vec<u8> {
        let deadline = Instant::now() + DEADLINE;
        let start = self.fed;
        loop {
            if let Some(i) = find(&self.out[start..], SYNC_END) {
                let end = start + i + SYNC_END.len();
                self.feed_to(end);
                return self.out[start..end].to_vec();
            }
            if !self.pump(deadline) {
                panic!("timed out waiting for a frame; {}", self.dump());
            }
        }
    }

    fn screen_after_frame(&mut self) -> vt100::Screen {
        self.read_until_frame_raw();
        self.parser.screen().clone()
    }

    /// Feeds output until `pred` holds on a screen that is not mid-frame.
    fn wait_screen(
        &mut self,
        what: &str,
        pred: impl Fn(&vt100::Screen) -> bool,
    ) -> vt100::Screen {
        self.wait_screen_within(DEADLINE, what, pred)
    }

    /// [`Term::wait_screen`], waiting up to `limit`.
    fn wait_screen_within(
        &mut self,
        limit: Duration,
        what: &str,
        pred: impl Fn(&vt100::Screen) -> bool,
    ) -> vt100::Screen {
        let deadline = Instant::now() + limit;
        loop {
            self.feed_all();
            if !self.mid_frame() && pred(self.parser.screen()) {
                return self.parser.screen().clone();
            }
            if !self.pump(deadline) {
                panic!("timed out waiting for {what}; {}", self.dump());
            }
        }
    }

    /// Reads output until `pred` holds on all of it.
    fn wait_output(&mut self, what: &str, pred: impl Fn(&[u8]) -> bool) {
        self.wait_output_within(DEADLINE, what, pred);
    }

    /// [`Term::wait_output`], waiting up to `limit`.
    fn wait_output_within(
        &mut self,
        limit: Duration,
        what: &str,
        pred: impl Fn(&[u8]) -> bool,
    ) {
        let deadline = Instant::now() + limit;
        while !pred(&self.out) {
            if !self.pump(deadline) {
                panic!("timed out waiting for {what}; {}", self.dump());
            }
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).unwrap();
        self.writer.flush().unwrap();
    }

    /// Waits until few itself runs (its program, not a shell about to
    /// start it) anywhere below the wrapper shell, however deep a pipeline
    /// puts it.
    fn wait_few_runs(&mut self) {
        let deadline = Instant::now() + DEADLINE;
        let shell = self.shell.process_id().expect("a running shell");
        loop {
            let is_few = |comm: &str| {
                std::path::Path::new(comm)
                    .file_name()
                    .is_some_and(|name| name == "few")
            };
            if descendants(shell).iter().any(|(_, comm)| is_few(comm)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "few never started; {}",
                self.dump()
            );
            self.pump(Instant::now() + Duration::from_millis(10));
        }
    }

    /// Waits until few itself, anywhere below the wrapper shell, is
    /// stopped (job control), as `ps` reports it.
    fn wait_few_stopped(&mut self) {
        let deadline = Instant::now() + DEADLINE;
        let shell = self.shell.process_id().expect("a running shell");
        loop {
            let few = descendants(shell).into_iter().find(|(_, comm)| {
                std::path::Path::new(comm)
                    .file_name()
                    .is_some_and(|name| name == "few")
            });
            if let Some((pid, _)) = few {
                let ps = Command::new("ps")
                    .args(["-o", "stat=", "-p", &pid.to_string()])
                    .output()
                    .unwrap();
                if String::from_utf8_lossy(&ps.stdout)
                    .trim_start()
                    .starts_with('T')
                {
                    return;
                }
            }
            assert!(
                Instant::now() < deadline,
                "few never stopped; {}",
                self.dump()
            );
            self.pump(Instant::now() + Duration::from_millis(20));
        }
    }

    /// few's process id: the wrapper shell's child.
    fn pid(&mut self) -> u32 {
        if let Some(pid) = self.few_pid {
            return pid;
        }
        let deadline = Instant::now() + DEADLINE;
        let shell = self.shell.process_id().expect("a running shell");
        loop {
            let found = Command::new("pgrep")
                .args(["-P", &shell.to_string()])
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&found.stdout);
            if let Some(pid) = text.split_whitespace().next() {
                let pid = pid.parse().unwrap();
                self.few_pid = Some(pid);
                return pid;
            }
            assert!(
                Instant::now() < deadline,
                "few never started; {}",
                self.dump()
            );
            self.pump(Instant::now() + Duration::from_millis(10));
        }
    }

    fn signal(&mut self, name: &str) {
        let pid = self.pid();
        let ok = Command::new("kill")
            .arg(format!("-{name}"))
            .arg(pid.to_string())
            .status()
            .unwrap()
            .success();
        assert!(ok, "kill -{name}");
    }

    /// Waits for few to exit and returns everything it wrote.
    fn wait_exit(&mut self) -> Vec<u8> {
        let deadline = Instant::now() + DEADLINE;
        loop {
            if let Some(at) = find(&self.out, END_MARKER) {
                let rest = &self.out[at + END_MARKER.len()..];
                if let Some(close) = find(rest, b">>") {
                    let code = std::str::from_utf8(&rest[..close])
                        .unwrap()
                        .parse()
                        .unwrap();
                    self.exit_code = Some(code);
                    self.out.truncate(at);
                    break;
                }
            }
            if !self.pump(deadline) {
                // The screen as few left it, not as the last wait saw it.
                self.feed_all();
                panic!("few did not exit; {}", self.dump());
            }
        }
        self.feed_all();
        self.out.clone()
    }

    fn exit_code(&self) -> u32 {
        self.exit_code.expect("wait_exit first")
    }

    fn screen(&self) -> vt100::Screen {
        self.parser.screen().clone()
    }

    fn quit(&mut self) -> Vec<u8> {
        self.send(b"q");
        let out = self.wait_exit();
        assert_eq!(self.exit_code(), 0, "q quits cleanly");
        out
    }
}

/// The processes below `root`, however deep (a pipeline, a shell running
/// few as a job), with their programs.
fn descendants(root: u32) -> Vec<(u32, String)> {
    let ps = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,comm="])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&ps.stdout);
    // (process, parent, program)
    let procs: Vec<(u32, u32, &str)> = text
        .lines()
        .filter_map(|line| {
            let (pid, rest) =
                line.trim_start().split_once(char::is_whitespace)?;
            let (ppid, comm) =
                rest.trim_start().split_once(char::is_whitespace)?;
            Some((pid.parse().ok()?, ppid.parse().ok()?, comm.trim()))
        })
        .collect();
    let mut below = vec![root];
    let mut next = 0;
    while let Some(&parent) = below.get(next) {
        below.extend(procs.iter().filter(|p| p.1 == parent).map(|p| p.0));
        next += 1;
    }
    procs
        .iter()
        .filter(|(pid, ..)| *pid != root && below.contains(pid))
        .map(|&(pid, _, comm)| (pid, comm.to_owned()))
        .collect()
}

impl Drop for Term {
    fn drop(&mut self) {
        // Everything below the shell, few too when a failed test stopped
        // it.
        if self.exit_code.is_none()
            && let Some(shell) = self.shell.process_id()
        {
            for (pid, _) in descendants(shell) {
                let _ = Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .stderr(Stdio::null())
                    .status();
            }
        }
        let _ = self.shell.kill();
        let _ = self.shell.wait();
    }
}

/// The status line shows the line range once the lines are counted.
fn wait_status(t: &mut Term, text: &str) -> vt100::Screen {
    t.wait_screen(&format!("status {text:?}"), |s| {
        row(s, s.size().0.get() - 1).contains(text)
    })
}

fn few_cmd() -> Command {
    let mut c = Command::new(BIN);
    for k in CLEARED {
        c.env_remove(k);
    }
    c.env("XDG_CONFIG_HOME", no_config_home());
    c
}

/// A configuration directory that does not exist, so the settings file of
/// whoever runs the tests never reaches them; a test that wants a file sets
/// `XDG_CONFIG_HOME` itself.
fn no_config_home() -> PathBuf {
    std::env::temp_dir()
        .join(format!("few-pty-{}-no-config", std::process::id()))
}

// ---- end-to-end behaviour ----

#[test]
fn a_quit_key_right_after_the_start_quits_at_once() {
    // This terminal answers no question few asks (the colours, after the
    // first frame), and few would wait up to 100 ms for an answer. A quit
    // key right after that frame must not wait: it ends few about as fast as
    // the same key pressed once any wait is long over. The two are compared,
    // not timed against a clock, so a slow machine slows both alike; each is
    // the fastest of three tries.
    for quit in [&b"q"[..], b"\x1b", b"\x03"] {
        let soon = fastest_quit(quit, Duration::from_millis(10));
        let late = fastest_quit(quit, Duration::from_millis(400));
        assert!(
            soon < late + Duration::from_millis(50),
            "{quit:?}: {soon:?} right after the start, {late:?} later"
        );
    }
}

/// The fastest of three tries at quitting with `quit` sent `after` the
/// first frame, timed from the key to few's exit.
fn fastest_quit(quit: &[u8], after: Duration) -> Duration {
    let mut fastest = Duration::MAX;
    for _ in 0..3 {
        let (mut t, _dir) = spawn_few_with_file(&lines(3), 80, 24);
        t.screen_after_frame();
        std::thread::sleep(after);
        let pressed = Instant::now();
        t.send(quit);
        t.wait_exit();
        fastest = fastest.min(pressed.elapsed());
        assert_eq!(t.exit_code(), 0);
    }
    fastest
}

#[test]
fn panic_test_restores_terminal() {
    let (mut t, _dir) =
        spawn_few_with_args(&["--panic-test"], &lines(50), 80, 24);
    let out = t.wait_exit();
    assert!(restored(&out), "{}", t.dump());
    let tail = &out[rfind(&out, b"\x1b[?1049l").unwrap()..];
    assert!(
        contains(tail, b"panicked"),
        "the message follows the restore"
    );
    assert_eq!(t.exit_code(), 101);
}

// ---- quitting and the terminal ----

#[test]
fn terminate_signals_restore_the_terminal() {
    for sig in ["TERM", "HUP", "INT"] {
        let (mut t, _dir) = spawn_few_with_file(&lines(200), 80, 24);
        wait_status(&mut t, " 1–23/200");
        t.signal(sig);
        let out = t.wait_exit();
        assert!(restored(&out), "SIG{sig}: {}", t.dump());
        assert_eq!(t.exit_code(), 0);
    }
}

#[test]
fn closing_the_terminal_ends_few() {
    let (mut t, _dir) = spawn_few_with_file(&lines(200), 80, 24);
    wait_status(&mut t, " 1–23/200");
    let few = t.pid().to_string();
    // The session leader dying hangs the terminal up for few.
    let shell = t.shell.process_id().unwrap().to_string();
    assert!(
        Command::new("kill")
            .args(["-KILL", &shell])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + DEADLINE;
    let alive = || {
        let mut probe = Command::new("kill");
        probe.args(["-0", &few]).stderr(Stdio::null());
        probe.status().unwrap().success()
    };
    while alive() {
        assert!(Instant::now() < deadline, "few outlived its terminal");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// What the job-control shell of [`spawn_as_a_job`] prints when few's job
/// stopped and it has the terminal back.
const JOB_STOPPED: &[u8] = b"<<job stopped>>";

/// few run by `job` (a shell command running it as `"$@"`) as a job of an
/// interactive shell, as at a prompt: when the job stops, the shell takes
/// the terminal back and runs its next command, which says so
/// ([`JOB_STOPPED`]), then waits for `gate`, as a person takes a moment to
/// type, and continues the job in the foreground (`fg`).
fn spawn_as_a_job(dir: &Dir, job: &str, args: &[&str], gate: &Gate) -> Term {
    let gate = gate.0.display();
    let commands = format!(
        "{job}; printf '<<job stopped>>'; until read _ < '{gate}'; do :; \
         done; fg >/dev/null"
    );
    let script = concat!(
        r#"/bin/sh -i -c "$FEW_JOB" sh "$@"; code=$?; printf "#,
        r#"'<<few-pty-end %d>>' "$code"; read _"#,
    );
    spawn_script(
        dir,
        script,
        args,
        &[("FEW_JOB", &commands), ("ENV", "")],
        (80, 24),
        (0, 0),
    )
}

#[test]
fn ctrl_z_stops_the_whole_job_and_fg_brings_few_back() {
    // few as git, man or a script runs it: a child of another program of
    // the same job, which waits for it; and at the end of a pipeline whose
    // producer still runs. The job stops as a whole, so the shell gets the
    // terminal back.
    let dir = Dir::new();
    dir.file("t.txt", &lines(200));
    let jobs = [
        (
            r#"sh -c '"$@"; echo "few exited $?"' sh "$@""#,
            &["t.txt"][..],
            " 1–23/200",
        ),
        (
            r#"(while :; do echo produced; sleep 0.05; done) | "$@""#,
            &[][..],
            " stdin ",
        ),
    ];
    for (job, args, status) in jobs {
        let gate = Gate::new(&dir, "typed");
        let mut t = spawn_as_a_job(&dir, job, args, &gate);
        wait_status(&mut t, status);
        let before = t.out.len();
        t.send(b"\x1a");
        t.wait_output("the shell back after Ctrl+Z", |o| {
            contains(&o[before..], JOB_STOPPED)
        });
        let stopped = before + find(&t.out[before..], JOB_STOPPED).unwrap();
        assert!(restored(&t.out[..stopped]), "{job}: {}", t.dump());
        assert!(
            !contains(&t.out[before..], b"few exited 0"),
            "{job}: the job waits, stopped"
        );
        // few stops itself last; then `fg` continues the whole job, and
        // few draws everything.
        t.wait_few_stopped();
        gate.release();
        let at_fg = stopped + JOB_STOPPED.len();
        t.wait_output("few back with a full frame", |o| {
            in_order(&o[at_fg..], &[b"\x1b[?1049h", b"\x1b[2J", SYNC_END])
        });
        t.feed_all();
        wait_status(&mut t, status);
        t.send(b"q");
        let out = t.wait_exit();
        assert!(restored(&out), "{job}");
        let _ = fs::remove_file(&gate.0);
        if job.starts_with("sh -c") {
            // The shell that ran few goes on once few is done.
            let quit = rfind(&out, b"\x1b[?1049l").unwrap();
            assert!(contains(&out[quit..], b"few exited 0"), "{}", t.dump());
        }
    }
}

// ---- the editor ----

/// An editor for `e` in `dir`: a script called `vi` (so it is told the line
/// as vi is) that writes its arguments to `args`, one a line, then runs
/// `then`. Its path, for `EDITOR`.
fn editor(dir: &Dir, then: &str) -> String {
    let path = dir.file(
        "vi",
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > \
             args\n{then}\n"
        )
        .as_bytes(),
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

/// few's alternate screen left, for the shell or a program it runs.
const LEFT: &[u8] = b"\x1b[?1049l";

#[test]
fn e_opens_the_editor_and_few_shows_the_edited_file() {
    let dir = Dir::new();
    dir.file("t.txt", &lines(200));
    // Saved as many editors save: a new file renamed over the old one.
    let vi = editor(
        &dir,
        "{ echo EDITED; cat t.txt; } > t.new && mv t.new t.txt",
    );
    let mut t = spawn(&dir, &["t.txt"], &[("EDITOR", &vi)], 80, 24);
    wait_status(&mut t, " 1–23/200");
    t.send(b"e");
    let s = t.wait_screen("the edited file", |s| row(s, 0) == "EDITED");
    assert_eq!(row(&s, 1), "line 1");
    assert!(
        row(&s, 23).contains("The file changed on disk, reloaded"),
        "{}",
        t.dump()
    );
    // The line in the middle of the 23 rows of text, then the file.
    let args = fs::read_to_string(dir.0.join("args")).unwrap();
    assert_eq!(args, "+12\nt.txt\n");
    t.quit();
}

#[test]
fn ctrl_z_in_the_editor_stops_few_with_it() {
    let dir = Dir::new();
    dir.file("t.txt", &lines(3));
    // A stop of the editor's whole process group, few's job, as the
    // keyboard's Ctrl+Z sends it.
    let vi = editor(&dir, "kill -TSTP 0; echo EDITED >> t.txt");
    let gate = Gate::new(&dir, "typed");
    let job = format!(r#"EDITOR='{vi}' "$@""#);
    let mut t = spawn_as_a_job(&dir, &job, &["t.txt"], &gate);
    wait_status(&mut t, " 1–3/3");
    let before = t.out.len();
    t.send(b"e");
    t.wait_output("the shell back after the editor stopped", |o| {
        contains(&o[before..], JOB_STOPPED)
    });
    let stopped = before + find(&t.out[before..], JOB_STOPPED).unwrap();
    let left = before
        + find(&t.out[before..stopped], LEFT).expect("the screen left");
    assert!(
        !contains(&t.out[left..stopped], SYNC_BEGIN),
        "few drew over the editor: {}",
        t.dump()
    );
    t.wait_few_stopped();
    // `fg` continues both: the editor finishes, then few shows its edit.
    gate.release();
    t.wait_screen("the edit", |s| row(s, 3) == "EDITED");
    let out = t.quit();
    assert!(restored(&out), "{}", t.dump());
}

#[test]
fn keys_typed_in_the_editor_reach_the_editor() {
    let dir = Dir::new();
    dir.file("t.txt", &lines(3));
    // Slow to read once it runs, as editors can be: a line typed before it
    // reads waits for it (few, which would read it at once, reads nothing
    // meanwhile), and so does one typed as it reads.
    let vi = editor(
        &dir,
        "printf 'started> '; sleep 0.3; read -r first; printf 'type> '; read \
         -r second; \
         echo \"$first $second\" >> t.txt",
    );
    let mut t = spawn(&dir, &["t.txt"], &[("EDITOR", &vi)], 80, 24);
    wait_status(&mut t, " 1–3/3");
    let before = t.out.len();
    t.send(b"e");
    // Typed once the editor runs: the terminal is in the mode it reads in.
    t.wait_output("the editor running", |o| {
        contains(&o[before..], b"started> ")
    });
    t.send(b"hello\r");
    t.wait_output("the editor reading", |o| {
        contains(&o[before..], b"type> ")
    });
    t.send(b"world\r");
    t.wait_screen("what was typed, in few", |s| row(s, 3) == "hello world");
    let text = fs::read_to_string(dir.0.join("t.txt")).unwrap();
    assert_eq!(text, "line 1\nline 2\nline 3\nhello world\n");
    t.quit();
}

#[test]
fn an_editor_that_dies_in_raw_mode_leaves_the_terminal_as_few_found_it() {
    let dir = Dir::new();
    dir.file("t.txt", &lines(3));
    let vi = editor(&dir, "stty raw -echo; kill -KILL $$");
    // The terminal's mode as the shell finds it before few, and after.
    let script = concat!(
        r#"printf '<<before '; stty -a; printf '>>'; "$@"; code=$?; printf "#,
        r#"'<<after '; stty -a; printf '>>'; printf '<<few-pty-end %d>>' "#,
        r#""$code"; read _"#,
    );
    let env = [("EDITOR", vi.as_str())];
    let mut t =
        spawn_script(&dir, script, &["t.txt"], &env, (80, 24), (0, 0));
    wait_status(&mut t, " 1–3/3");
    let before = t.out.len();
    t.send(b"e");
    t.wait_output("few back after the editor died", |o| {
        let left = find(&o[before..], LEFT);
        left.is_some_and(|at| contains(&o[before + at..], b"\x1b[?1049h"))
    });
    let out = t.quit();
    let out = String::from_utf8_lossy(&out);
    let modes = |tag: &str| -> std::collections::BTreeSet<String> {
        let start =
            out.find(&format!("<<{tag} ")).expect(tag) + tag.len() + 3;
        let end = start + out[start..].find(">>").expect(tag);
        out[start..end]
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    };
    let (found, left) = (modes("before"), modes("after"));
    assert!(
        found.contains("icanon") && found.contains("echo"),
        "{found:?}"
    );
    assert_eq!(left, found);
}

// ---- keys ----

// ---- standard input ----

/// A big CSV file `scripts/gen-big-csv.sh` wrote, `big.csv` in a directory
/// of its own that goes with it. Tests holding one take turns (the script
/// is locked while one is held), so one such file is on the disk at a time.
struct BigCsv {
    dir: Dir,
    /// Dropped after the directory.
    _turn: fs::File,
}

impl BigCsv {
    /// Waits for its turn, then has the script write a file of about
    /// `size` (as the script takes it, `100M`).
    fn new(size: &str) -> BigCsv {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/gen-big-csv.sh");
        let turn = fs::File::open(&script).unwrap();
        turn.lock().unwrap();
        let dir = Dir::new();
        let made = Command::new("sh")
            .arg(&script)
            .arg(size)
            .arg(dir.0.join("big.csv"))
            .status()
            .unwrap();
        assert!(made.success(), "{} {size}", script.display());
        BigCsv { dir, _turn: turn }
    }

    /// `len` bytes of the file from `at`, fewer at its end.
    fn bytes(&self, at: u64, len: u64) -> Vec<u8> {
        use std::io::{Seek, SeekFrom};
        let mut file = fs::File::open(self.dir.0.join("big.csv")).unwrap();
        file.seek(SeekFrom::Start(at)).unwrap();
        let mut out = Vec::new();
        file.take(len).read_to_end(&mut out).unwrap();
        out
    }

    fn len(&self) -> u64 {
        fs::metadata(self.dir.0.join("big.csv")).unwrap().len()
    }

    /// Where the line holding byte `at` starts (the script's lines are far
    /// shorter than 4 KiB).
    fn line_start(&self, at: u64) -> u64 {
        let from = at.saturating_sub(4096);
        let before = self.bytes(from, at - from);
        before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(from, |i| from + i as u64 + 1)
    }

    /// `n` lines from the one starting at byte `start`, each with where it
    /// starts, without their line feeds.
    fn lines_from(&self, start: u64, n: usize) -> Vec<(u64, String)> {
        let bytes = self.bytes(start, 4096 * n as u64);
        let mut at = 0;
        (0..n)
            .map(|_| {
                let end = at
                    + bytes[at..].iter().position(|&b| b == b'\n').unwrap();
                let line =
                    String::from_utf8(bytes[at..end].to_vec()).unwrap();
                let here = start + at as u64;
                at = end + 1;
                (here, line)
            })
            .collect()
    }

    /// The id of the record holding byte `at`, and where its first line
    /// starts. The script starts each record's first line with its id and a
    /// comma; a record goes on past that line only in a quoted note, whose
    /// second line starts with a letter.
    fn record_at(&self, at: u64) -> (u64, u64) {
        let mut start = self.line_start(at);
        loop {
            let (_, line) = &self.lines_from(start, 1)[0];
            if let Some(id) =
                line.split_once(',').and_then(|(id, _)| id.parse().ok())
            {
                return (id, start);
            }
            assert!(start > 0, "byte {at} is in no record");
            start = self.line_start(start - 1);
        }
    }
}

/// Where the column separators of a table's screen row are, in cells.
fn bars(row: &str) -> Vec<usize> {
    row.chars()
        .enumerate()
        .filter(|&(_, c)| c == '│')
        .map(|(x, _)| x)
        .collect()
}

/// The first cell of screen row `y`, as a number: a record's id.
fn id_on(s: &vt100::Screen, y: u16) -> Option<u64> {
    row(s, y).split('│').next()?.trim().parse().ok()
}

/// few started on `args` in a terminal `size` cells large, the screen its
/// first frame drew, and how long it took to draw it: from a mark the shell
/// writes right before it runs few to the end of that frame.
fn first_frame_of(
    dir: &Dir,
    args: &[&str],
    size: (u16, u16),
) -> (Term, vt100::Screen, Duration) {
    const STARTED: &[u8] = b"<<few-started>>";
    let script = format!("printf '<<few-started>>'; {WRAPPER}");
    let mut t = spawn_script(dir, &script, args, &[], size, (0, 0));
    let deadline = Instant::now() + DEADLINE;
    while !contains(&t.out, STARTED) {
        assert!(t.pump(deadline), "few never started; {}", t.dump());
    }
    let started = Instant::now();
    let s = t.screen_after_frame();
    (t, s, started.elapsed())
}

#[test]
fn a_mark_past_the_end_of_a_file_truncated_on_disk_is_dropped() {
    let (mut t, dir) = spawn_few_with_file(&lines(200), 80, 24);
    wait_status(&mut t, " 1–23/200");
    t.send(b"100gmag");
    t.wait_screen("back at the top", |s| row(s, 0).starts_with("   line 1"));
    fs::write(dir.0.join("t.txt"), lines(20)).unwrap();
    t.send(b"j");
    // Whole on 80 columns: the last hint item makes room.
    let notice =
        "The file changed on disk, reloaded; mark a was past the end";
    let s = wait_status(&mut t, notice);
    assert!(row(&s, 0).starts_with("line 1"), "{}", t.dump());
    t.send(b"'a");
    wait_status(&mut t, "No mark 'a'");
    t.quit();
}

#[test]
fn a_big_csv_opens_at_once_and_jumps_to_its_middle() {
    // About 100 MB, which the script writes in a few seconds: reading it
    // through would take longer than the first frame may, and the walk
    // through it takes long enough that the jump lands where it hasn't been.
    let big = BigCsv::new("100M");
    let header = |s: &vt100::Screen| {
        row(s, 0).trim_start().starts_with("id │ date       │ city")
    };
    // The first frame shows the table within 50 ms, the fastest of three
    // starts: the system may check a program the first time it runs (macOS
    // does), and a busy machine may hold up any one. A build without
    // optimisations takes about 100 ms; walking the file through before the
    // first frame would take far longer in either.
    let mut fastest = Duration::MAX;
    for _ in 0..3 {
        let (mut t, s, took) =
            first_frame_of(&big.dir, &["big.csv"], (80, 24));
        assert!(header(&s), "the first frame shows the table; {}", t.dump());
        fastest = fastest.min(took);
        t.quit();
    }
    let bound =
        Duration::from_millis(if cfg!(debug_assertions) { 300 } else { 50 });
    assert!(fastest < bound, "the first frame took {fastest:?}");

    let mut t = spawn(&big.dir, &["big.csv"], &[], 80, 24);
    t.wait_screen("the table", header);
    // `50%` shows on top, under the header, the first record starting at or
    // past the file's middle byte: the one holding it, or else the next.
    let half = big.len() / 2;
    let (holding, start) = big.record_at(half);
    let middle = if 2 * start >= big.len() {
        holding
    } else {
        holding + 1
    };
    t.send(b"50%");
    t.wait_screen("the middle record on top", |s| {
        id_on(s, 2) == Some(middle)
    });
    // Once the walk has counted every record, the rows on screen are whole
    // records in order, each cell under its column's header.
    let counted = format!("/{} ", big.record_at(big.len() - 1).0);
    let s = t.wait_screen("every record counted", |s| {
        row(s, 23).contains(&counted) && id_on(s, 2) == Some(middle)
    });
    let columns = bars(&row(&s, 0));
    assert!(columns.len() >= 4, "{}", t.dump());
    let ids: Vec<u64> = (2..23).filter_map(|y| id_on(&s, y)).collect();
    let in_order: Vec<u64> = (middle..).take(ids.len()).collect();
    assert_eq!(ids, in_order, "{}", t.dump());
    for y in 2..23 {
        assert_eq!(bars(&row(&s, y)), columns, "row {y}; {}", t.dump());
    }
    t.quit();
}

/// A big file of numbered Cyrillic lines (`строка 000001 …`) the test writes
/// twice, in a directory of its own that goes with it: in windows-1251
/// (`big-cp1251.txt`, about 100 MB) and in UTF-16LE after its byte-order mark
/// (`big-utf16le.txt`). It takes turns with the big CSV, so one big file is
/// on the disk at a time.
struct BigEncoded {
    dir: Dir,
    /// How many lines each file holds.
    lines: u64,
    /// Dropped after the directory.
    _turn: fs::File,
}

impl BigEncoded {
    /// Waits for its turn, then writes both files.
    fn new() -> BigEncoded {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/gen-big-csv.sh");
        let turn = fs::File::open(&script).unwrap();
        turn.lock().unwrap();
        let dir = Dir::new();
        // Every line is this one, its number in place of the zeros.
        let line = "строка 000000 паром медленно пересекал широкую реку в \
                    сумерках, \
                    и огни дальнего берега дрожали на воде\n";
        let (cp1251, _, unmappable) = encoding_rs::WINDOWS_1251.encode(line);
        assert!(!unmappable, "windows-1251 holds the line");
        let cp1251 = cp1251.into_owned();
        let utf16: Vec<u8> =
            line.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let digits = "строка ".chars().count();
        let mut files = [
            (
                fs::File::create(dir.0.join("big-cp1251.txt")).unwrap(),
                cp1251,
                1,
            ),
            (
                fs::File::create(dir.0.join("big-utf16le.txt")).unwrap(),
                utf16,
                2,
            ),
        ];
        files[1].0.write_all(&[0xFF, 0xFE]).unwrap();
        let lines = 100_000_000 / files[0].1.len() as u64;
        for (file, line, unit) in &mut files {
            let mut out = Vec::with_capacity(1 << 20);
            for n in 1..=lines {
                let at = out.len() + digits * *unit;
                out.extend_from_slice(line);
                for (i, digit) in format!("{n:06}").bytes().enumerate() {
                    out[at + i * *unit] = digit;
                }
                if out.len() >= 1 << 20 {
                    file.write_all(&out).unwrap();
                    out.clear();
                }
            }
            file.write_all(&out).unwrap();
        }
        BigEncoded {
            dir,
            lines,
            _turn: turn,
        }
    }
}

/// The number of the `строка N` line on screen row `y`.
fn numbered_on(s: &vt100::Screen, y: u16) -> Option<u64> {
    row(s, y)
        .trim_start()
        .strip_prefix("строка ")?
        .get(..6)?
        .parse()
        .ok()
}

#[test]
fn a_big_file_in_another_encoding_opens_at_once_and_jumps_to_its_middle() {
    let big = BigEncoded::new();
    for (name, said) in [
        ("big-cp1251.txt", " · windows-1251 "),
        ("big-utf16le.txt", " · UTF-16LE "),
    ] {
        // The fastest of three starts, as for a big table: the encoding is
        // told from the file's start, and nothing else is read before the
        // first frame. Its lines, of 102 characters, fit the window's width.
        let mut fastest = Duration::MAX;
        for _ in 0..3 {
            let (mut t, s, took) =
                first_frame_of(&big.dir, &[name], (120, 24));
            assert_eq!(numbered_on(&s, 0), Some(1), "{name}; {}", t.dump());
            assert!(row(&s, 23).contains(said), "{name}; {}", t.dump());
            fastest = fastest.min(took);
            t.quit();
        }
        let bound = Duration::from_millis(if cfg!(debug_assertions) {
            300
        } else {
            50
        });
        assert!(fastest < bound, "{name}: the first frame took {fastest:?}");

        // `50%` shows a line from the middle of the file.
        let mut t = spawn(&big.dir, &[name], &[], 120, 24);
        t.wait_screen("the first line", |s| numbered_on(s, 0) == Some(1));
        t.send(b"50%");
        let middle = big.lines * 45 / 100..=big.lines * 55 / 100;
        t.wait_screen("the middle", |s| {
            numbered_on(s, 0).is_some_and(|n| middle.contains(&n))
        });
        t.quit();
    }
}

#[test]
fn a_huge_stream_stays_responsive_and_leaves_no_temporary_file() {
    let dir = Dir::new();
    let tmp = dir.0.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let tmpdir = tmp.display().to_string();
    // Past the 64 MiB (67.1 MB) memory keeps, the rest goes to a temporary
    // file, so a little more than that is all this needs. The waits are
    // hang guards for a loaded machine, not expectations.
    const GUARD: Duration = Duration::from_secs(60);
    let env = [("TMPDIR", tmpdir.as_str())];
    // Each key is timed from its send to the screen answering it: few's
    // own reaction while the stream goes on arriving. The fastest of three
    // starts: a busy machine may hold up any one.
    let (mut to_the_end, mut to_the_top) = (Duration::MAX, Duration::MAX);
    for _ in 0..3 {
        let mut t = spawn_piped(&dir, "yes | head -c 80000000", &[], &env);
        t.wait_screen_within(GUARD, "the first page", |s| {
            row(s, 23).contains(" 1–23/")
        });
        let pressed = Instant::now();
        t.send(b"G");
        t.wait_screen_within(GUARD, "the end", |s| {
            !row(s, 23).contains(" 1–23/")
        });
        to_the_end = to_the_end.min(pressed.elapsed());
        let pressed = Instant::now();
        t.send(b"g");
        t.wait_screen_within(GUARD, "the top", |s| {
            row(s, 23).contains(" 1–23/")
        });
        to_the_top = to_the_top.min(pressed.elapsed());
        t.quit();
    }
    assert!(
        to_the_end < Duration::from_secs(1)
            && to_the_top < Duration::from_secs(1),
        "G took {to_the_end:?}, then g {to_the_top:?}"
    );
    // `G` stays at the end, reading on: all of it arrives (a percentage only
    // shows at the end), far past what memory keeps, the rest in a temporary
    // file there.
    let mut t = spawn_piped(&dir, "yes | head -c 80000000", &[], &env);
    t.wait_screen_within(GUARD, "the first page", |s| {
        row(s, 23).contains(" 1–23/")
    });
    t.send(b"G");
    let s =
        t.wait_screen_within(GUARD, "the end", |s| row(s, 23).contains('%'));
    assert!(!row(&s, 23).contains("stopped"), "{}", t.dump());
    t.send(b"=");
    t.wait_screen_within(GUARD, "the size", |s| {
        s.contents().contains("80000000 bytes")
    });
    // Any key closes the box.
    t.send(b"j");
    t.wait_screen_within(GUARD, "the box closed", |s| {
        !s.contents().contains("bytes")
    });
    t.quit();
    let left: Vec<_> = fs::read_dir(&tmp).unwrap().collect();
    assert!(left.is_empty(), "{left:?} left behind");

    // The rest goes where TMPDIR says: with no such directory, reading
    // stops past what memory keeps, and few says where it could not
    // write.
    let missing = dir.0.join("missing").display().to_string();
    let env = [("TMPDIR", missing.as_str())];
    let mut t =
        spawn_piped_in(&dir, "yes | head -c 80000000", &[], &env, (200, 24));
    t.wait_screen_within(GUARD, "the first page", |s| row(s, 0) == "y");
    // Reading stops by itself just past what memory keeps. No key is sent:
    // any key takes the message off the screen, and one handled in the same
    // turn as the stop would keep it from ever being drawn.
    let said =
        format!("Reading standard input stopped: can't write to {missing}: ");
    t.wait_output_within(GUARD, "the stop", |out| {
        contains(out, said.as_bytes())
    });
    t.quit();
    assert!(!dir.0.join("missing").exists());
}

#[test]
fn f_x_pages_in_the_alternate_screen_its_last_page_after_what_it_printed() {
    let dir = Dir::new();
    let gate = Gate::new(&dir, "go");
    let numbers = |from: usize, to: usize| (from..=to).map(|n| n.to_string());
    let lines = |parts: &[&[String]]| parts.concat();
    let seq = |from, to| numbers(from, to).collect::<Vec<_>>();
    let words =
        |w: &[&str]| w.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    // Whole lines before the gate; or line 20 cut: `twen` before it, `ty`
    // in one write with all that follows.
    // What follows the gate is a file written before the run and sent with
    // one `cat`, so it arrives in one piece however loaded the machine is.
    let text = |parts: &[&[String]]| {
        lines(parts)
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>()
    };
    let whole = ("seq 1 20", text(&[&seq(21, 60)]), seq(1, 20));
    let cut = (
        "seq 1 19; printf twen",
        format!("ty\n{}", text(&[&seq(21, 60)])),
        lines(&[&seq(1, 19), &words(&["twen"])]),
    );
    // Line 38 red, 200 x: 50 before the gate, the rest after it. As it
    // shows, its codes take no room: the page ends after its 160th x.
    let x = |n: usize| "x".repeat(n);
    let red = format!(r"seq 1 37; printf '\033[31m{}'", x(50));
    let rest = format!("{}\x1b[0m\n{}", x(150), text(&[&seq(39, 60)]));
    let coloured = (red.as_str(), rest, lines(&[&seq(1, 37), &[x(50)]]));
    // (what is piped in, the keys before quitting and the top row they
    // show, what the main screen holds after quitting)
    let cases = [
        // Quitting at once: what was printed, then the rest of the page.
        (&whole, "", "1", seq(1, 39)),
        // The page past what was printed, a dim `…` for line 21 between.
        (
            &whole,
            "G",
            "22",
            lines(&[&seq(1, 20), &words(&["…"]), &seq(22, 60)]),
        ),
        // A line cut short goes on where it stopped.
        (
            &cut,
            "",
            "1",
            lines(&[&seq(1, 19), &words(&["twenty"]), &seq(21, 39)]),
        ),
        // A coloured line cut short goes on to where the page ends.
        (&coloured, "", "1", lines(&[&seq(1, 37), &[x(80), x(80)]])),
    ];
    for (n, ((before, after, early), keys, top, want)) in
        cases.into_iter().enumerate()
    {
        let rest_file = dir.0.join(format!("rest-{n}"));
        std::fs::write(&rest_file, after).unwrap();
        let producer = format!(
            "({before}; until read _ < go; do :; done; cat {})",
            rest_file.display()
        );
        let ctx = format!("{producer}, then {keys:?}");
        let mut t = spawn_piped_in(
            &dir,
            &producer,
            &[],
            &[("LESS", "FRX")],
            (80, 40),
        );
        // What came first shows as it came...
        t.wait_screen("what came first, as it came", |s| {
            let rows = u16::try_from(early.len()).unwrap();
            (0..rows).all(|y| row(s, y) == early[usize::from(y)])
                && row(s, rows).is_empty()
        });
        gate.release();
        // ...then few pages all of it in the alternate screen, where the
        // terminal turns the wheel into arrow keys and selection works as
        // ever.
        let s = wait_status(&mut t, "/60 ");
        assert!(s.alternate_screen(), "{ctx}");
        assert_eq!(row(&s, 0).trim_end(), "1");
        assert!(
            contains(&t.out, b"\x1b[?1049h")
                && contains(&t.out, b"\x1b[?1007h")
        );
        assert!(
            !contains(&t.out, b"\x1b[?1000h")
                && !contains(&t.out, b"\x1b[?1006h")
        );
        if keys == "G" {
            // A wheel turn down, as the terminal sends it there.
            t.send(b"\x1b[B\x1b[B\x1b[B");
            t.wait_screen("three lines down", |s| {
                row(s, 0).trim_end() == "4"
            });
        }
        t.send(keys.as_bytes());
        t.wait_screen("the page to quit on", |s| row(s, 0).trim_end() == top);
        let out = t.quit();
        // The main screen holds each line once.
        assert_eq!(main_screen_lines(&out, (80, 40)), want, "{ctx}");
    }
}

/// Every row the main screen of a terminal `w`×`h` cells holds once `out`
/// is written to it, oldest first (its history, then the screen), without
/// the blank rows at the end; the alternate screen's rows are not among
/// them.
fn main_screen_lines(out: &[u8], (w, h): (u16, u16)) -> Vec<String> {
    let mut vt = vt100::Parser::new(side(h), side(w), 10_000);
    vt.process(out);
    vt.screen_mut().set_scrollback(usize::MAX);
    let back = vt.screen().scrollback();
    let mut lines = Vec::new();
    for offset in (1..=back).rev() {
        vt.screen_mut().set_scrollback(offset);
        lines.push(row(vt.screen(), 0).trim_end().to_owned());
    }
    vt.screen_mut().set_scrollback(0);
    lines.extend((0..h).map(|y| row(vt.screen(), y).trim_end().to_owned()));
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

#[test]
fn ctrl_c_ends_few_while_f_waits_for_piped_output() {
    let dir = Dir::new();
    // The program goes on (it ignores Ctrl+C): few stops by itself.
    for args in [&["-F"][..], &["-FX"]] {
        let producer = r"(trap '' INT; printf 'a\n'; sleep 30)";
        let mut t = spawn_piped_reporting_ctrl_c(&dir, producer, args);
        t.wait_few_runs();
        if args == ["-FX"] {
            t.wait_screen("what came", |s| row(s, 0) == "a");
        }
        t.send(b"\x03");
        let out = t.wait_exit();
        assert_eq!(t.exit_code(), 130, "{args:?}: {}", t.dump());
        assert!(
            !out.contains(&0x1b),
            "{args:?}: the terminal was never set up: {:?}",
            String::from_utf8_lossy(&out)
        );
    }
}

/// less as it comes: no history file, no preprocessor, no key bindings of
/// whoever runs the tests, UTF-8 whatever the locale.
const PLAIN_LESS: [(&str, &str); 5] = [
    ("LESSHISTFILE", "-"),
    ("LESSOPEN", ""),
    ("LESSCLOSE", ""),
    ("LESSKEYIN", "/dev/null"),
    ("LESSCHARSET", "utf-8"),
];

/// What `less ARGS` writes for the shell command `producer` piped to it in
/// a terminal of `size`, and the screen it leaves.
fn less_prints(
    dir: &Dir,
    producer: &str,
    args: &str,
    size: (u16, u16),
) -> (Vec<u8>, vt100::Screen) {
    let script = format!(
        "{producer} | {{ less {args}; code=$?; printf '<<few-pty-end %d>>' \
         \"$code\"; read _ </dev/tty; }}"
    );
    let mut less = spawn_script(dir, &script, &[], &PLAIN_LESS, size, (0, 0));
    let out = less.wait_exit();
    (out, less.screen())
}

#[test]
fn f_prints_nothing_that_acts_on_the_terminal_as_less_r_does() {
    let dir = Dir::new();
    // A title, a clipboard write, the screen erased and the cursor moved.
    dir.file(
        "evil.txt",
        b"hello \x1b]0;EVIL\x07 \x1b[2J\x1b[Hspoof \x1b]52;c;ZXZpbA==\x07 \
          end\n",
    );
    let acts: [&[u8]; 4] = [b"\x1b]0;", b"\x1b]52;", b"\x1b[2J", b"\x1b[H"];
    let less = less_version();
    if less.is_none() {
        eprintln!(
            "skipped: the comparison with less (less can't be started)"
        );
    }
    for (producer, args) in [
        ("true", &["-FRX", "evil.txt"][..]),
        ("cat evil.txt", &["-FRX"]),
        ("cat evil.txt", &["-FR"]),
    ] {
        let ctx = format!("{producer} | few {args:?}");
        let mut t = spawn_piped_in(&dir, producer, args, &[], (80, 24));
        let out = t.wait_exit();
        assert_eq!(t.exit_code(), 0, "{ctx}");
        for seq in acts {
            assert!(
                !contains(&out, seq),
                "{ctx}: {:?} in {out:?}",
                String::from_utf8_lossy(seq)
            );
        }
        // Printed as few shows it: the words, the codes left out.
        assert_eq!(row(&t.screen(), 0), "hello  spoof  end", "{ctx}");
        // less lets none of them through either.
        if let Some(version) = &less {
            let piped = if args.len() == 2 {
                "cat evil.txt"
            } else {
                producer
            };
            let (out, _) = less_prints(&dir, piped, args[0], (80, 24));
            for seq in &acts[..3] {
                assert!(!contains(&out, seq), "{version}: {out:?}");
            }
        }
    }
    // Binary data as few shows it, the same as less shows it: every control
    // byte but the tab, the line end, the backspace, the carriage return and
    // Esc, then DEL and bytes that are no UTF-8. The test writes them, so
    // every system reads the same bytes.
    let binary = concat!(
        r"printf '\000\000\001\002\003\004\005\006\007\013\014\016\017",
        r"\020\021\022\023\024\025\026\027\030\031\032\034\035\036\037",
        r"\177\200\201\376\377'"
    );
    let mut t = spawn_piped_in(&dir, binary, &["-FRX"], &[], (80, 24));
    let out = t.wait_exit();
    assert_eq!(t.exit_code(), 0);
    let raw_controls = out
        .iter()
        .filter(|&&b| {
            (b < 0x20 && !matches!(b, b'\r' | b'\n' | 0x1b)) || b == 0x7f
        })
        .count();
    assert_eq!(raw_controls, 0, "{out:?}");
    let shown = t.screen().contents();
    assert!(shown.contains("^@^@"), "{shown}");
    if let Some(version) = &less {
        // The same text, though less moves a code to the next row where it
        // would be cut at the right edge.
        let (_, s) = less_prints(&dir, binary, "-FRX", (80, 24));
        let text = |s: &str| {
            s.replace('\n', "").chars().take(400).collect::<String>()
        };
        assert_eq!(text(&shown), text(&s.contents()), "against {version}");
    }
}

// ---- without a terminal ----

#[test]
fn the_command_line_answers_without_a_terminal() {
    let version = format!("few {}\n", env!("CARGO_PKG_VERSION"));
    // (arguments, exit code, stdout's start, stderr)
    for (args, code, out, err) in [
        (vec!["--help"], 0, "Usage: few [OPTIONS] [FILE...]\n", ""),
        (vec!["-V"], 0, version.as_str(), ""),
        (vec!["--nope", "f"], 2, "", "few: unknown option --nope\n"),
        // Names few doesn't know.
        (
            vec!["-l", "klingon", "/dev/null"],
            2,
            "",
            "few: unknown language \"klingon\" (few --list-languages \
             shows them)\n",
        ),
        (
            vec!["--syntax-theme", "Neon", "/dev/null"],
            2,
            "",
            "few: unknown syntax theme \"Neon\" (few \
             --list-syntax-themes shows them)\n",
        ),
        (
            vec!["--format", "pretty", "/dev/null"],
            2,
            "",
            "few: unknown format \"pretty\" (text, syntax, ansi, man, csv, \
             pdf, djvu, comic, html, markdown, epub, fb2 or mobi)\n",
        ),
        // Without a file, standard input (empty here) is copied.
        (vec![], 0, "", ""),
    ] {
        let done = few_cmd().args(&args).output().unwrap();
        let stdout = String::from_utf8_lossy(&done.stdout);
        assert_eq!(done.status.code(), Some(code), "{args:?}");
        assert!(
            stdout.starts_with(out) && (out.is_empty() == stdout.is_empty()),
            "{args:?}: {stdout:?}"
        );
        assert_eq!(String::from_utf8_lossy(&done.stderr), err, "{args:?}");
    }
    // The usage goes on to name each option, and ends with where options
    // come from.
    let help = few_cmd().arg("--help").output().unwrap();
    let help = String::from_utf8_lossy(&help.stdout);
    let no_mouse = "      --no-mouse                 Leave the mouse wheel \
                    to the terminal";
    assert!(help.lines().any(|l| l == no_mouse), "{help}");
    let last = "Options are read from $LESS, few.toml, $FEW, then the \
                command line.";
    assert!(help.lines().any(|l| l == last), "{help}");
    let config = no_config_home().join("few/few.toml");
    assert_eq!(
        help.lines().last(),
        Some(format!("Config file: {}", config.display()).as_str())
    );
    // The lists print the names, sorted, and nothing else.
    let out = few_cmd().arg("--list-languages").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let names = String::from_utf8(out.stdout).unwrap();
    assert!(names.lines().any(|line| line == "Rust"), "{names}");
    let sorted: Vec<String> = names.lines().map(str::to_lowercase).collect();
    assert!(sorted.windows(2).all(|w| w[0] <= w[1]), "sorted: {names}");
    assert!(!names.lines().any(|line| line == "Plain Text"), "{names}");
    let out = few_cmd().arg("--list-syntax-themes").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let names = String::from_utf8(out.stdout).unwrap();
    assert!(names.lines().any(|line| line == "ansi"), "{names}");
}

#[test]
fn cat_mode_exits_quietly_when_the_reader_goes_away() {
    let dir = Dir::new();
    let big = dir.file("big.txt", &lines(200_000));
    let mut child = few_cmd()
        .arg(&big)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut head = [0u8; 10];
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_exact(&mut head).unwrap();
    drop(stdout);
    let out = child.wait_with_output().unwrap();
    assert_eq!(&head, b"line 1\nlin");
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---- compressed files ----

/// `bytes` packed as gzip.
fn gzipped(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    );
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// The fixture `name` of the format crate `krate`, packed as gzip.
fn gzipped_fixture(krate: &str, name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../formats/{krate}/tests/fixtures/{name}"));
    gzipped(&fs::read(path).unwrap())
}

#[test]
fn compressed_files_and_pipes_open_as_what_is_inside() {
    let dir = Dir::new();
    dir.file(
        "cities.csv.gz",
        &gzipped_fixture("few-fmt-csv", "simple.csv"),
    );
    dir.file("page.gz", &gzipped_fixture("few-fmt-man", "lsdemo.man"));

    // A table, told by the name the file has without its suffix.
    let mut t = spawn(&dir, &["cities.csv.gz"], &[], 80, 24);
    let s = t.wait_screen("the table", |s| {
        bars(&row(s, 0)).len() == 4 && row(s, 2).starts_with("Lisbon")
    });
    assert!(row(&s, 0).starts_with("city"), "{}", t.dump());
    t.quit();

    // A man page arriving through a pipe, told by what it holds.
    let mut t = spawn_piped(&dir, "cat page.gz", &[], &[]);
    let s = t.wait_screen("the man page", |s| row(s, 2) == "NAME");
    assert!(s.cell(2, 0).unwrap().bold(), "{}", t.dump());
    t.quit();

    // `-F -X` prints a short one as it prints the file it holds: code in its
    // colours, markdown and a page as their preview (or markdown's source,
    // where the setting says so).
    let twins: [(&[&str], &str, &[u8]); 4] = [
        (&[], "main.rs", b"fn main() {\n    let x = 1;\n}\n"),
        (&[], "notes.md", b"# Notes\n\nSome *words* and `code`.\n"),
        (
            &["--markdown-opens=source"],
            "notes.md",
            b"# Notes\n\nSome *words* and `code`.\n",
        ),
        (
            &[],
            "page.html",
            b"<!doctype html><h1>Notes</h1><p>Some words.</p>\n",
        ),
    ];
    for (args, name, bytes) in twins {
        dir.file(name, bytes);
        dir.file(&format!("{name}.gz"), &gzipped(bytes));
        let printed = |name: &str| {
            let mut t =
                spawn(&dir, &[args, &["-FX", name]].concat(), &[], 80, 24);
            t.wait_exit();
            looks(&t.screen(), 0..3)
        };
        let plain = printed(name);
        assert!(
            !plain[0].starts_with(
                "(Default, Default, false, false, false, false, false)"
            ),
            "{name} {args:?}: {plain:?}"
        );
        assert_eq!(printed(&format!("{name}.gz")), plain, "{name} {args:?}");
    }

    // A pipe whose first byte may start a compressed stream, then waits: it
    // shows as text without waiting for more.
    let gate = Gate::new(&dir, "gate");
    let producer = "{ printf S; read _ < gate; printf 'tarting\\n'; }";
    let mut t = spawn_piped(&dir, producer, &[], &[]);
    t.wait_screen("what came", |s| row(s, 0) == "S");
    gate.release();
    t.wait_screen("the rest", |s| row(s, 0) == "Starting");
    t.quit();
    // And copied to what isn't a terminal: written while the producer
    // waits, as cat writes it.
    let gate = Gate::new(&dir, "cat-gate");
    let script =
        r#"{ printf S; read _ < cat-gate; printf 'tarting\n'; } | "$1""#;
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", script, "sh", BIN]).current_dir(&dir.0);
    for k in CLEARED {
        shell.env_remove(k);
    }
    shell.env("XDG_CONFIG_HOME", no_config_home());
    let mut child = shell.stdout(Stdio::piped()).spawn().unwrap();
    let mut copied = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0; 64];
        while let Ok(n @ 1..) = copied.read(&mut buf) {
            if tx.send(buf[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    let first = rx.recv_timeout(DEADLINE).ok();
    gate.release();
    assert_eq!(first.as_deref(), Some(&b"S"[..]), "written while it waits");
    let rest: Vec<u8> = rx.iter().flatten().collect();
    assert_eq!(rest, b"tarting\n");
    assert!(child.wait().unwrap().success());

    // Copied to what isn't a terminal as the text it holds.
    let done = few_cmd()
        .current_dir(&dir.0)
        .arg("cities.csv.gz")
        .output()
        .unwrap();
    let csv = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-csv/tests/fixtures/simple.csv");
    assert_eq!(done.stdout, fs::read(csv).unwrap());
    assert_eq!(done.status.code(), Some(0));
    assert!(
        done.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
}

// ---- LESSOPEN ----

/// A shell script `name` in `dir` that runs `body`, ready to run; its path.
fn executable(dir: &Dir, name: &str, body: &str) -> String {
    let path = dir.file(name, format!("#!/bin/sh\n{body}\n").as_bytes());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

#[test]
fn lessopen_pages_what_lesspipe_prints() {
    let dir = Dir::new();
    dir.file("data.bin", &[0; 64]);
    let lesspipe = executable(
        &dir,
        "lesspipe",
        r#"printf 'listing of %s\n' "$1"; printf 'entry %s\n' 1 2 3"#,
    );
    let lessclose =
        executable(&dir, "lessclose", r#"echo "$1 $2" >> closed"#);
    let lessopen = format!("|{lesspipe} %s");
    let lessclose = format!("{lessclose} %s %s");
    let env = [("LESSOPEN", lessopen.as_str()), ("LESSCLOSE", &lessclose)];
    let mut t = spawn(&dir, &["data.bin"], &env, 80, 24);
    let s = t.wait_screen("lesspipe's listing", |s| {
        row(s, 0) == "listing of data.bin" && row(s, 23).contains("100%")
    });
    assert_eq!(row(&s, 3), "entry 3");
    assert!(row(&s, 23).starts_with(" data.bin "), "{}", t.dump());
    t.send(b"=");
    t.wait_screen("the info box", |s| {
        (0..24).any(|y| {
            let words: Vec<String> =
                row(s, y).split_whitespace().map(str::to_owned).collect();
            words
                .windows(3)
                .any(|w| w == ["Format", "LESSOPEN", "output"])
        })
    });
    t.send(b"=");
    t.wait_screen("the box closed", |s| {
        !(0..24).any(|y| row(s, y).contains("LESSOPEN output"))
    });
    let closed = dir.0.join("closed");
    assert!(!closed.exists(), "LESSCLOSE ran while few showed it");
    t.quit();
    assert_eq!(fs::read_to_string(closed).unwrap(), "data.bin -\n");
}

#[test]
fn ctrl_c_quits_while_the_preprocessor_holds_back_its_first_byte() {
    let dir = Dir::new();
    dir.file("data.bin", &[0; 64]);
    // Never let go.
    let _never = Gate::new(&dir, "never");
    let lesspipe =
        executable(&dir, "lesspipe", "touch started; read _ < never");
    let lessopen = format!("|{lesspipe} %s");
    // The shell running few ignores `Ctrl+C`, so it tells few's exit.
    let script = concat!(
        r#"trap ':' INT; "$@"; code=$?; printf '<<few-pty-end %d>>' "#,
        r#""$code"; read _"#,
    );
    let env = [("LESSOPEN", lessopen.as_str())];
    let mut t =
        spawn_script(&dir, script, &["data.bin"], &env, (80, 24), (0, 0));
    let deadline = Instant::now() + DEADLINE;
    while !dir.0.join("started").exists() {
        assert!(Instant::now() < deadline, "the preprocessor never ran");
        t.pump(Instant::now() + Duration::from_millis(10));
    }
    t.send(b"\x03");
    let out = t.wait_exit();
    assert_eq!(t.exit_code(), 130, "{}", t.dump());
    assert!(!contains(&out, b"\x1b[?1049h"), "few took the terminal");
}

/// The memory process `pid` holds, in KiB, once it stops growing.
fn settled_memory(pid: u32) -> u64 {
    let rss = || {
        let ps = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&ps.stdout)
            .trim()
            .parse::<u64>()
            .unwrap()
    };
    let deadline = Instant::now() + DEADLINE;
    let mut last = rss();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let now = rss();
        if now.abs_diff(last) < 2048 || Instant::now() > deadline {
            return now;
        }
        last = now;
    }
}

// ---- colours from other programs ----

/// The first line `less --version` prints, or `None` when less can't be
/// started.
fn less_version() -> Option<String> {
    let done = Command::new("less").arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&done.stdout).into_owned();
    text.lines().next().map(str::to_owned)
}

/// Each of `rows` of `s`, its cells in runs of one look, each run after its
/// look: what a row shows and how, so two screens compare cell by cell.
fn looks(s: &vt100::Screen, rows: std::ops::Range<u16>) -> Vec<String> {
    let w = s.size().1.get();
    rows.map(|y| {
        let mut out = String::new();
        let mut last = None;
        for x in 0..w {
            let cell = s.cell(y, x).unwrap();
            if cell.is_wide_continuation() {
                continue;
            }
            let look = (
                cell.fgcolor(),
                cell.bgcolor(),
                cell.bold(),
                cell.dim(),
                cell.italic(),
                cell.underline(),
                cell.inverse(),
            );
            if last != Some(look) {
                out.push_str(&format!("{look:?}"));
                last = Some(look);
            }
            out.push_str(if cell.has_contents() {
                cell.contents()
            } else {
                " "
            });
        }
        out.trim_end().to_owned()
    })
    .collect()
}

/// `git log -p --color=always -n 5` of this repository (how it was made is
/// in the test that uses it).
fn git_log_p() -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/git-log-p.ansi");
    fs::read(&path).unwrap()
}

#[test]
fn git_log_p_shows_as_less_r_shows_it() {
    // The fixture is this repository's history in git's default colours,
    // its author named by a mailmap that maps every author to `Anonymous
    // <anonymous@example.net>`:
    //   git -c color.diff.meta=bold -c color.diff.frag=cyan \
    //       -c color.diff.old=red -c color.diff.new=green \
    //       -c mailmap.file=neutral.mailmap \
    //       log --use-mailmap -p --color=always -n 5 fbec3c8 > git-log-p.ansi
    let Some(version) = less_version() else {
        eprintln!(
            "skipped: the comparison with less -R (less can't be started)"
        );
        return;
    };
    let dir = Dir::new();
    dir.file("log.ansi", &git_log_p());
    let size = (120, 40);
    // The content rows: every row but the status row (few) or the prompt
    // (less). Without the fade at the edges and the glides, few draws the
    // text alone.
    let content = 0..39;
    let mut few = spawn_piped_in(
        &dir,
        "cat log.ansi",
        &["--no-edge-fade", "--no-animation"],
        &[],
        size,
    );
    let script = concat!(
        r#"cat log.ansi | { less -R; code=$?; printf '<<few-pty-end "#,
        r#"%d>>' "$code"; read _ </dev/tty; }"#,
    );
    // less as it comes: no history file, no preprocessor, no key bindings
    // of whoever runs the tests, UTF-8 whatever the locale.
    let plain_less = [
        ("LESSHISTFILE", "-"),
        ("LESSOPEN", ""),
        ("LESSCLOSE", ""),
        ("LESSKEYIN", "/dev/null"),
        ("LESSCHARSET", "utf-8"),
    ];
    let mut less = spawn_script(&dir, script, &[], &plain_less, size, (0, 0));
    // The first page, then two pages further on, as a space shows them in
    // both.
    for (page, status) in
        [(0, " 1–39/452 "), (1, " 40–78/452 "), (2, " 79–117/452 ")]
    {
        if page > 0 {
            few.send(b" ");
            less.send(b" ");
        }
        let shown = wait_status(&mut few, status);
        let want = looks(&shown, content.clone());
        // less draws its page in parts: wait for all of it.
        let deadline = Instant::now() + DEADLINE;
        loop {
            less.feed_all();
            let s = less.screen();
            let prompt = row(&s, 39);
            if prompt.starts_with(':') && looks(&s, content.clone()) == want {
                break;
            }
            if !less.pump(deadline) {
                let got = looks(&less.screen(), content.clone());
                for (y, (got, want)) in got.iter().zip(&want).enumerate() {
                    assert_eq!(
                        got, want,
                        "page {page}, row {y}: less ({version}) against few"
                    );
                }
                panic!(
                    "page {page}: less ({version}) shows no prompt; {}",
                    less.dump()
                );
            }
        }
    }
    few.quit();
    less.send(b"q");
    less.wait_exit();
}

// ---- images ----

/// A PDF `scripts/gen-big-pdf.sh` wrote, `big.pdf` in a directory of its own
/// that goes with it. Tests holding one take turns (the script is locked
/// while one is held), so one such file is on the disk at a time.
struct BigPdf {
    dir: Dir,
    /// Dropped after the directory.
    _turn: fs::File,
}

impl BigPdf {
    /// Waits for its turn, then has the script write `pages` pages padded
    /// with `pad_mib` mebibytes.
    fn new(pages: u32, pad_mib: u32) -> BigPdf {
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/gen-big-pdf.sh");
        let turn = fs::File::open(&script).unwrap();
        turn.lock().unwrap();
        let dir = Dir::new();
        let made = Command::new("sh")
            .arg(&script)
            .arg(pages.to_string())
            .arg(pad_mib.to_string())
            .arg(dir.0.join("big.pdf"))
            .status()
            .unwrap();
        assert!(made.success(), "{} {pages} {pad_mib}", script.display());
        BigPdf { dir, _turn: turn }
    }

    fn len(&self) -> u64 {
        fs::metadata(self.dir.0.join("big.pdf")).unwrap().len()
    }
}

#[test]
fn a_big_pdf_opens_at_once() {
    // 100,000 pages, padded to just past 256 MiB: never read into memory,
    // but held by a snapshot where the disk makes one, else read where it
    // lies.
    let big = BigPdf::new(100_000, 230);
    assert!(big.len() > 256 << 20, "{}", big.len());
    let counted = |s: &vt100::Screen| row(s, 23).contains("/100000");
    // The fastest of three starts, as for a big table. Opening a PDF lists
    // its pages from its page tree (no page is read), which takes longer
    // the more pages it has: that is done beside the first frame, which
    // shows a blank page area saying the PDF is opening, and the pages come
    // in once listed.
    let mut fastest = Duration::MAX;
    for _ in 0..3 {
        let args = ["--images", "off", "big.pdf"];
        let (mut t, s, took) = first_frame_of(&big.dir, &args, (80, 24));
        assert!(
            row(&s, 23).contains("opening") || counted(&s),
            "the first frame says it opens; {}",
            t.dump()
        );
        t.wait_screen("the pages listed", |s| counted(s));
        fastest = fastest.min(took);
        t.quit();
    }
    eprintln!("the first frame of a 100,000-page PDF took {fastest:?}");
    let bound =
        Duration::from_millis(if cfg!(debug_assertions) { 300 } else { 50 });
    assert!(fastest < bound, "the first frame took {fastest:?}");

    // The last page is a key away, its text read alone.
    let mut t = spawn(&big.dir, &["--images", "off", "big.pdf"], &[], 80, 24);
    t.wait_screen("the first page's text", |s| row(s, 0) == "── page 1 ──");
    let few = t.pid();
    let rss = settled_memory(few);
    t.send(b"G");
    t.wait_screen("the last page", |s| {
        row(s, 23).contains("100000/100000")
            && (0..23).any(|y| row(s, y) == "Page 100000")
    });
    let after = settled_memory(few);
    eprintln!(
        "a 100,000-page PDF holds {} MiB, {} MiB at its end",
        rss / 1024,
        after / 1024
    );
    assert!(after < 1 << 20, "{after} KiB held");
    t.quit();
}

// ---- HTML pages ----

// ---- Markdown ----

/// A PDF of `pages` US Letter pages, each with two paragraphs: `Page N`
/// and `the text of page N`.
fn pdf_of(pages: u32) -> Vec<u8> {
    use few_fmt_pdf::test_support::PdfBuilder;
    (1..=pages)
        .fold(PdfBuilder::new(), |pdf, n| {
            pdf.page(612.0, 792.0)
                .text(72.0, 700.0, 24.0, &format!("Page {n}"))
                .text(72.0, 500.0, 12.0, &format!("the text of page {n}"))
        })
        .build()
}

#[test]
fn a_pdf_rewritten_while_shown_never_crashes_few() {
    // Another program cuts the file to nothing and writes it whole again,
    // two PDFs in turn, over and over, while few shows it, scrolls, zooms
    // and flips views: few reads what it holds of the file, never the
    // file being written.
    let dir = Dir::new();
    dir.file("one.pdf", &pdf_of(3));
    dir.file("two.pdf", &pdf_of(5));
    fs::copy(dir.0.join("one.pdf"), dir.0.join("paper.pdf")).unwrap();
    // The writing starts once few shows the file: one caught half written
    // as few starts is damaged, and few says so and ends.
    let script = concat!(
        r#"( while [ ! -e go ]; do sleep 0.01; done; while :; do : > "#,
        r#"paper.pdf; cat two.pdf > paper.pdf; : > paper.pdf; cat one.pdf "#,
        r#"> paper.pdf; done ) & writer=$!; "$@"; code=$?; kill $writer; "#,
        r#"printf '<<few-pty-end %d>>' "$code"; read _"#,
    );
    let env = [("SSH_TTY", "/dev/ttys099")];
    let mut t = spawn_script(
        &dir,
        script,
        &["--images", "kitty", "paper.pdf"],
        &env,
        (80, 24),
        (800, 480),
    );
    t.wait_screen("its pages", |s| row(s, 23).contains("paper.pdf"));
    dir.file("go", b"");
    let keys: [&[u8]; 8] = [b"j", b"G", b"g", b"+", b"v", b"jj", b"v", b"-"];
    let until = Instant::now() + Duration::from_secs(3);
    for key in keys.iter().cycle() {
        if Instant::now() > until {
            break;
        }
        t.send(key);
        t.pump(Instant::now() + Duration::from_millis(30));
    }
    // A `-` that came while no pages showed (the file caught half written
    // shows as text; one opening again has none yet) opened the option
    // prompt, which would take the `q`: Ctrl+C closes it, or quits when none
    // is open. Not Esc: an Esc with the `q` right behind it is Alt+q, as a
    // terminal sends that.
    t.send(b"\x03");
    t.quit();
}

/// The columns of row `y` of `s` that show a kitty placeholder.
fn placeholder_columns(s: &vt100::Screen, y: u16) -> Vec<u16> {
    (0..s.size().1.get())
        .filter(|&x| {
            s.cell(y, x)
                .is_some_and(|cell| cell.contents().starts_with('\u{10EEEE}'))
        })
        .collect()
}

#[test]
fn an_epub_opens_at_its_cover_in_a_kitty_terminal_and_searches_to_its_end() {
    // A made-up guide to twenty lighthouses (its fixture's commands in
    // few-fmt-book's tests), its cover an 80×120 px picture: in 23 text
    // rows of 20 px it is 460 px tall, 306 px wide, 31 columns from column
    // (80 − 31) / 2 = 24.
    let dir = Dir::new();
    let book = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-book/tests/fixtures/guide.epub");
    dir.file("guide.epub", &fs::read(book).unwrap());
    let env = [("SSH_TTY", "/dev/ttys099")];
    let args = ["--images", "kitty", "guide.epub"];
    let mut t = spawn_px(&dir, &args, &env, (80, 24), (800, 480));
    let cover = |s: &vt100::Screen, cols: std::ops::Range<u16>| {
        (0..23).all(|y| {
            placeholder_columns(s, y) == cols.clone().collect::<Vec<_>>()
        })
    };
    t.wait_screen("the cover filling the text rows", |s| cover(s, 24..55));
    let status = row(&t.screen(), 23);
    assert!(
        status.contains(" part ") && status.contains(" 1–1/21 "),
        "{status}"
    );
    // `+` draws it larger: the fit is 383% of its size, the next stop 400%,
    // 32 columns.
    t.send(b"+");
    t.wait_screen("the cover larger", |s| {
        row(s, 23).contains("· 400%")
            && placeholder_columns(s, 1) == (24..56).collect::<Vec<_>>()
    });
    // The last part, and a word only it says found from the top.
    t.send(b"G");
    t.wait_screen("the last part", |s| row(s, 23).contains("/21"));
    t.send(b"g/albatross\r");
    t.wait_screen("the word found", |s| {
        (0..23).any(|y| row(s, y).contains("albatross"))
    });
    t.quit();
}
