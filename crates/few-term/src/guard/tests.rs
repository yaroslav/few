use super::hook::HOOK_INSTALLED;
use super::*;
use crate::frame::Frame;
use crate::modes::MouseMode;
use crate::output::{OutputStage, Shift};
use crate::platform::testing::{
    drain, has_input, is_cooked, pty, set_termios, termios_of,
};
use ratatui_core::style::Style;
use std::os::fd::OwnedFd;
use std::panic::{self, catch_unwind};
use std::sync::Mutex as StdMutex;
use std::time::Duration;

/// The panic-hook slot is process-global; keep guard tests apart under
/// runners that share a process between tests.
static SERIAL: StdMutex<()> = StdMutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn cfg() -> ModeConfig {
    ModeConfig {
        alt_screen: true,
        mouse: MouseMode::AlternateScroll,
        kitty_keyboard: true,
        progress: true,
        program_status: true,
        title: true,
    }
}

fn guard() -> (OwnedFd, TerminalGuard) {
    let (master, tty) = pty();
    let g = TerminalGuard::enter_on(tty, cfg()).unwrap();
    (master, g)
}

#[test]
fn input_left_unread_never_reaches_the_shell() {
    // A terminal's answer to a question (or a wheel report) that came in
    // as few gave the terminal back is dropped: on quitting, on
    // suspending, and when a panic elsewhere puts the terminal back.
    let _s = serial();
    for how in ["drop", "suspend", "panic"] {
        let (master, tty) = pty();
        let shell = tty.try_clone().unwrap();
        let mut g = TerminalGuard::enter_on(tty, cfg()).unwrap();
        let _ = drain(&master);
        // A whole line, so the shell's cooked mode could read it too.
        rustix::io::write(&master, b"\x1b[?62;22c\n").unwrap();
        assert!(has_input(&shell, Duration::from_secs(1)), "{how}");
        match how {
            "drop" => drop(g),
            "suspend" => g.suspend().unwrap(),
            _ => assert!(
                std::thread::spawn(|| panic!("elsewhere")).join().is_err()
            ),
        }
        assert!(is_cooked(&shell), "{how}");
        assert!(!has_input(&shell, Duration::from_millis(100)), "{how}");
    }
}

#[test]
fn the_mode_few_found_is_the_one_it_leaves_whatever_a_program_left() {
    // An editor killed in raw mode leaves raw mode behind: taking the
    // terminal back keeps the mode saved before the hand-over, so the
    // shell gets back the mode few found. After the shell had it
    // (suspended), what the shell set is kept: `stty -echoe` there stays.
    use rustix::termios::LocalModes;
    let _s = serial();
    let flags = |t: &rustix::termios::Termios| {
        (t.input_modes, t.output_modes, t.local_modes)
    };
    let (_master, tty) = pty();
    let program = tty.try_clone().unwrap();
    let found = termios_of(&program);
    let mut g = TerminalGuard::enter_on(tty, cfg()).unwrap();
    g.hand_over().unwrap();
    let mut raw = termios_of(&program);
    raw.make_raw();
    set_termios(&program, &raw);
    g.resume().unwrap();
    assert!(!is_cooked(g.tty()));
    g.suspend().unwrap();
    assert_eq!(flags(&termios_of(&program)), flags(&found), "suspended");
    let mut changed = termios_of(&program);
    changed.local_modes.remove(LocalModes::ECHOE);
    set_termios(&program, &changed);
    g.resume().unwrap();
    drop(g);
    assert_eq!(flags(&termios_of(&program)), flags(&changed), "quit");
    assert!(is_cooked(&program));
}

#[test]
fn handing_the_terminal_to_a_program_leaves_it_what_was_typed() {
    // An editor few runs gets the keys typed as few handed the terminal
    // over, where suspending drops them for the shell.
    let _s = serial();
    let (master, tty) = pty();
    let program = tty.try_clone().unwrap();
    let mut g = TerminalGuard::enter_on(tty, cfg()).unwrap();
    let _ = drain(&master);
    rustix::io::write(&master, b"ihello\x1b").unwrap();
    assert!(has_input(&program, Duration::from_secs(1)));
    g.hand_over().unwrap();
    assert_eq!(drain(&master), cfg().exit_sequence());
    assert!(is_cooked(&program));
    g.hand_over().unwrap();
    assert_eq!(drain(&master), b"", "a second hand-over does nothing");
    // A line end gives the program what cooked mode holds back.
    rustix::io::write(&master, b"\n").unwrap();
    let mut typed = Vec::new();
    while !typed.ends_with(b"\n") {
        let mut buf = [0u8; 16];
        let n = program
            .read_timeout(&mut buf, Some(Duration::from_secs(1)))
            .unwrap();
        assert!(n > 0, "the line never came: {typed:?}");
        typed.extend_from_slice(&buf[..n]);
    }
    assert_eq!(typed, b"ihello\x1b\n");
    g.resume().unwrap();
    // After what the terminal echoed of the line.
    assert!(drain(&master).ends_with(&cfg().enter_sequence()));
    assert!(!is_cooked(g.tty()));
}

#[test]
fn a_session_on_a_pty_draws_frames_and_leaves_the_main_screen_clean() {
    let _s = serial();
    let (w, h) = (20, 5);
    let side = |n| std::num::NonZeroU16::new(n).unwrap();
    let mut term = vt100::Parser::new(side(h), side(w), 0);
    term.process(b"$ ls\r\n");
    let (master, tty) = pty();
    let _keep = tty.try_clone().unwrap();
    let g = TerminalGuard::enter_on(tty, cfg()).unwrap();
    term.process(&drain(&master));
    assert!(term.screen().alternate_screen());
    assert!(term.screen().hide_cursor());

    // Document lines above a status line; the document scrolls by one.
    let page = |top: u16| {
        let mut f = Frame::new(w, h);
        for y in 0..h - 1 {
            f.buf.set_string(
                0,
                y,
                format!("line{}", top + y),
                Style::default(),
            );
        }
        f.buf.set_string(0, h - 1, "STATUS", Style::default());
        f
    };
    let mut stage = OutputStage::new();
    let mut draw =
        |f: &Frame, shift: Option<Shift>, term: &mut vt100::Parser| {
            let mut out = Vec::new();
            stage.render(f, shift, &mut out);
            g.tty().write_all(&out).unwrap();
            term.process(&drain(&master));
        };
    draw(&page(0), None, &mut term);
    assert_eq!(
        term.screen().contents(),
        "line0\nline1\nline2\nline3\nSTATUS"
    );
    let scrolled = Shift {
        top: 0,
        bottom: h - 1,
        rows: 1,
    };
    draw(&page(1), Some(scrolled), &mut term);
    assert_eq!(
        term.screen().contents(),
        "line1\nline2\nline3\nline4\nSTATUS"
    );
    // The shift's scroll region is gone: a line feed on the bottom row
    // scrolls the whole screen.
    term.process(b"\x1b[5;1H\n");
    assert_eq!(term.screen().contents(), "line2\nline3\nline4\nSTATUS");

    drop(g);
    term.process(&drain(&master));
    let screen = term.screen();
    assert!(!screen.alternate_screen());
    assert!(!screen.hide_cursor());
    assert_eq!(screen.contents(), "$ ls");
    assert_eq!(screen.cursor_position(), (1, 0));
}

#[test]
fn coming_back_from_the_shell_puts_back_what_another_program_left() {
    // While few is suspended, a program (`cat` of a binary file, say) may
    // leave insert mode on, the line-drawing set in G0, a shift-out to G1,
    // or origin mode on. Back, few turns them off before it draws: its
    // text would be pushed right, drawn as line-drawing glyphs, or kept
    // inside a scroll region.
    let _s = serial();
    let c = ModeConfig {
        alt_screen: false,
        ..cfg()
    };
    let (master, tty) = pty();
    let mut g = TerminalGuard::enter_on(tty, c).unwrap();
    g.suspend().unwrap();
    let _ = drain(&master);
    g.resume().unwrap();
    let resumed = drain(&master);
    for (mode, off) in [
        ("insert mode", &b"\x1b[4l"[..]),
        ("the line-drawing set", b"\x1b(B"),
        ("a shift-out", b"\x0f"),
        ("origin mode", b"\x1b[?6l"),
    ] {
        let shown = String::from_utf8_lossy(&resumed);
        assert!(
            resumed.windows(off.len()).any(|bytes| bytes == off),
            "{mode} stays on: {shown:?}"
        );
    }
}

#[test]
fn hook_restore_does_not_deadlock_when_the_lock_is_held() {
    let _s = serial();
    let (master, g) = guard();
    let _ = drain(&master);
    let held = HOOK.state.lock().unwrap();
    HOOK.restore(); // must return, not block
    drop(held);
    assert_eq!(drain(&master), b"");
    assert!(!is_cooked(g.tty()));
}

#[test]
fn a_panic_on_a_recoverable_thread_or_caught_leaves_the_terminal_alone() {
    let _s = serial();
    let (master, g) = guard();
    let _ = drain(&master);
    let _ = take_recovered_panics();
    let worker = std::thread::spawn(|| {
        mark_thread_recoverable();
        let r = catch_unwind(|| panic!("worker {}", 7));
        assert!(r.is_err());
        let r = catch_unwind(|| panic!("plain"));
        assert!(r.is_err());
        let r = catch_unwind(|| std::panic::panic_any(5u8));
        assert!(r.is_err());
    });
    worker.join().unwrap();
    assert!(!g.was_restored_by_hook());
    assert!(!is_cooked(g.tty()), "the guard stays active");
    assert_eq!(drain(&master), b"", "nothing written to the tty");
    let got = take_recovered_panics();
    assert_eq!(got.len(), 3, "{got:?}");
    // A formatted message (a `String` payload), a literal one (`&str`),
    // and anything else.
    assert!(got[0].starts_with("worker 7 at "), "{got:?}");
    assert!(got[0].contains(file!()), "{got:?}");
    assert!(got[1].starts_with("plain at "), "{got:?}");
    assert!(
        got[2].starts_with("panic with a non-string payload"),
        "{got:?}"
    );
    assert!(
        take_recovered_panics().is_empty(),
        "taking empties the queue"
    );

    use std::cell::Cell;
    thread_local! {
        static CATCHING: Cell<bool> = const { Cell::new(false) };
    }
    drop(g);
    recover_caught_panics(|| CATCHING.with(Cell::get));
    let (master, g) = guard();
    let _ = drain(&master);
    let _ = take_recovered_panics();
    // On this unmarked thread, while the check says the panic is caught where
    // it happens: the terminal stays as it is, and nothing is recorded, as
    // the code that catches it reports it.
    CATCHING.with(|c| c.set(true));
    assert!(catch_unwind(|| panic!("caught where it happens")).is_err());
    CATCHING.with(|c| c.set(false));
    assert!(!g.was_restored_by_hook());
    assert!(!is_cooked(g.tty()));
    assert_eq!(drain(&master), b"");
    assert!(take_recovered_panics().is_empty());
    // Once it says no, a panic here puts the terminal back as before.
    assert!(catch_unwind(|| panic!("not caught")).is_err());
    assert_eq!(drain(&master), cfg().exit_sequence());
    assert!(g.was_restored_by_hook());
}

#[test]
fn a_panic_that_will_abort_restores_the_terminal_whoever_would_catch_it() {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    thread_local! {
        static ABORTING: Cell<bool> = const { Cell::new(false) };
        static CATCHING: Cell<bool> = const { Cell::new(false) };
    }
    static PREVIOUS: AtomicUsize = AtomicUsize::new(0);
    let _s = serial();
    // The guard chains to whatever hook is current when it first installs
    // its own, once per process. With one process per test (nextest) that
    // is ours; in a shared process it may already be installed, in which
    // case there is nothing new to chain to.
    let fresh = !HOOK_INSTALLED.is_completed();
    if fresh {
        panic::set_hook(Box::new(|_| {
            PREVIOUS.fetch_add(1, Ordering::SeqCst);
        }));
    }
    restore_before_aborts(|| ABORTING.with(Cell::get));
    recover_caught_panics(|| CATCHING.with(Cell::get));
    let (master, g) = guard();
    let _ = drain(&master);
    let _ = take_recovered_panics();
    std::thread::spawn(|| {
        mark_thread_recoverable();
        // Outside the scope, a recoverable thread's panic is queued as ever.
        assert!(catch_unwind(|| panic!("recovered")).is_err());
        // Inside it, the process is about to end: on a recoverable thread,
        // and where the panic would otherwise count as caught, the terminal
        // is put back and the panic said.
        ABORTING.with(|a| a.set(true));
        CATCHING.with(|c| c.set(true));
        assert!(catch_unwind(|| panic!("aborts")).is_err());
    })
    .join()
    .unwrap();
    assert_eq!(drain(&master), cfg().exit_sequence());
    assert!(g.was_restored_by_hook());
    assert!(is_cooked(g.tty()));
    let recovered = take_recovered_panics();
    assert_eq!(recovered.len(), 1, "{recovered:?}");
    assert!(recovered[0].starts_with("recovered at "), "{recovered:?}");
    if fresh {
        assert_eq!(PREVIOUS.load(Ordering::SeqCst), 1, "said once");
    }
}
