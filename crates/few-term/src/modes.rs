//! Escape sequences that put the terminal into the pager's modes and back,
//! plus the OSC 9;4 progress bar and the title stack.

use crate::links::LINK_CLOSE;
use crate::seq::{
    HIDE_CURSOR, RESET_SCROLL_REGION, SGR_RESET, SHOW_CURSOR, push_decimal,
};

/// Switches to the alternate screen.
const ALT_SCREEN_ON: &[u8] = b"\x1b[?1049h";
/// Switches back to the main screen.
const ALT_SCREEN_OFF: &[u8] = b"\x1b[?1049l";
/// Stops the cursor wrapping to the next line at the right margin.
const AUTOWRAP_OFF: &[u8] = b"\x1b[?7l";
/// Lets the cursor wrap at the right margin again.
const AUTOWRAP_ON: &[u8] = b"\x1b[?7h";
/// Pushes the kitty keyboard protocol's "disambiguate escape codes" flag.
const KITTY_KEYS_PUSH: &[u8] = b"\x1b[>1u";
/// Pops the kitty keyboard protocol flags.
const KITTY_KEYS_POP: &[u8] = b"\x1b[<u";
/// Saves the window title on the terminal's title stack.
const TITLE_PUSH: &[u8] = b"\x1b[22;2t";
/// Restores the window title from the terminal's title stack.
const TITLE_POP: &[u8] = b"\x1b[23;2t";
/// Puts the terminal's own title back (pop) and saves it again (push), so a
/// title set since is gone and the saved one stays on the stack for the exit.
pub const TITLE_RESTORE: &[u8] = b"\x1b[23;2t\x1b[22;2t";
/// Removes the OSC 9;4 progress bar.
const PROGRESS_CLEAR: &[u8] = b"\x1b]9;4;0\x07";
/// The OSC 9;4 progress bar in its indeterminate state.
const PROGRESS_BUSY: &[u8] = b"\x1b]9;4;3;\x07";
/// Turns insert mode (IRM) off: text written replaces what is there.
const INSERT_MODE_OFF: &[u8] = b"\x1b[4l";
/// Puts ASCII back in G0, the character set text is drawn with.
const G0_ASCII: &[u8] = b"\x1b(B";
/// Shift in (SI): text is drawn from G0 again, after a shift-out (SO) to G1
/// that `cat` of a binary file often leaves behind.
const SHIFT_IN: &[u8] = b"\x0f";
/// Turns origin mode (DECOM) off: rows count from the top of the screen,
/// not of a scroll region.
const ORIGIN_MODE_OFF: &[u8] = b"\x1b[?6l";
/// Saves the cursor position.
const SAVE_CURSOR: &[u8] = b"\x1b7";
/// Moves the cursor back to the saved position.
const RESTORE_CURSOR: &[u8] = b"\x1b8";

/// How the mouse wheel is delivered to the pager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseMode {
    /// The terminal keeps the wheel for itself.
    Off,
    /// Alternate-scroll (`?1007`): the terminal turns the wheel into arrow
    /// keys on the alternate screen.
    AlternateScroll,
    /// Wheel reporting (`?1000` + SGR `?1006`), used where alternate scroll
    /// is not honoured (tmux).
    WheelReporting,
}

impl MouseMode {
    /// Wheel reporting under tmux, alternate scroll elsewhere, none when
    /// disabled.
    #[must_use]
    pub const fn select(enabled: bool, in_tmux: bool) -> MouseMode {
        match (enabled, in_tmux) {
            (false, _) => MouseMode::Off,
            (true, true) => MouseMode::WheelReporting,
            (true, false) => MouseMode::AlternateScroll,
        }
    }

    /// The bytes that turn this mode on.
    const fn enable(self) -> &'static [u8] {
        match self {
            MouseMode::Off => b"",
            MouseMode::AlternateScroll => b"\x1b[?1007h",
            MouseMode::WheelReporting => b"\x1b[?1000h\x1b[?1006h",
        }
    }

    /// The bytes that turn this mode off, in the reverse order of `enable`.
    const fn disable(self) -> &'static [u8] {
        match self {
            MouseMode::Off => b"",
            MouseMode::AlternateScroll => b"\x1b[?1007l",
            MouseMode::WheelReporting => b"\x1b[?1006l\x1b[?1000l",
        }
    }
}

/// Which terminal modes the pager enables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeConfig {
    /// Page on the alternate screen, so the shell's screen comes back intact.
    pub alt_screen: bool,
    /// How the mouse wheel reaches the pager.
    pub mouse: MouseMode,
    /// Ask for the kitty keyboard protocol's unambiguous key reports.
    pub kitty_keyboard: bool,
    /// The pager may show an OSC 9;4 progress bar, so leaving removes it.
    pub progress: bool,
    /// The pager may say what it is doing with OSC 7501, the program status
    /// protocol (whether piped input it shows has finished).
    pub program_status: bool,
    /// Save the terminal's title on entering and restore it on leaving, since
    /// the pager sets its own meanwhile.
    pub title: bool,
}

impl ModeConfig {
    /// Bytes that enter the pager's terminal modes, in order.
    pub(crate) fn enter_sequence(&self) -> Vec<u8> {
        [
            only_if(self.title, TITLE_PUSH),
            only_if(self.alt_screen, ALT_SCREEN_ON),
            HIDE_CURSOR,
            // A program run while few was suspended may leave these on;
            // the frames assume them off.
            INSERT_MODE_OFF,
            G0_ASCII,
            SHIFT_IN,
            ORIGIN_MODE_OFF,
            // With autowrap off, a glyph-width disagreement with the terminal
            // can never scroll the screen.
            AUTOWRAP_OFF,
            only_if(self.kitty_keyboard, KITTY_KEYS_PUSH),
            self.mouse.enable(),
        ]
        .concat()
    }

    /// Bytes that undo [`ModeConfig::enter_sequence`] and leave the terminal
    /// clean for the shell. A link a frame left open (its write failed part
    /// way) ends first, so nothing written after few is part of it.
    pub(crate) fn exit_sequence(&self) -> Vec<u8> {
        let main_screen = !self.alt_screen;
        [
            LINK_CLOSE,
            only_if(self.progress, PROGRESS_CLEAR),
            only_if(self.title, TITLE_POP),
            self.mouse.disable(),
            KITTY_KEYS_POP,
            SGR_RESET,
            // No scroll region is left behind for the shell. Resetting the
            // region homes the cursor; on the alternate screen that is
            // harmless (it is left right after), on the main screen the
            // cursor is saved around it.
            only_if(main_screen, SAVE_CURSOR),
            RESET_SCROLL_REGION,
            only_if(main_screen, RESTORE_CURSOR),
            AUTOWRAP_ON,
            SHOW_CURSOR,
            only_if(self.alt_screen, ALT_SCREEN_OFF),
        ]
        .concat()
    }
}

/// `seq` when `on`, otherwise nothing.
fn only_if(on: bool, seq: &'static [u8]) -> &'static [u8] {
    if on { seq } else { b"" }
}

/// Whether the terminal is known to understand OSC 9;4 and nothing sits
/// between it and us (tmux swallows it).
#[must_use]
pub fn progress_supported(env: &dyn Fn(&str) -> Option<String>) -> bool {
    if env("TMUX").is_some() {
        return false;
    }
    let known_program = matches!(
        env("TERM_PROGRAM").as_deref(),
        Some("ghostty" | "WezTerm" | "iTerm.app")
    );
    known_program || env("WT_SESSION").is_some()
}

/// Appends the "progress is `percent`%" sequence; `percent` is clamped
/// to 100.
pub fn progress_sequence(percent: u8, out: &mut Vec<u8>) {
    out.extend_from_slice(b"\x1b]9;4;1;");
    push_decimal(out, u32::from(percent.min(100)));
    out.push(0x07);
}

/// Appends the "no progress bar" sequence (the one written at exit).
pub fn progress_clear_sequence(out: &mut Vec<u8>) {
    out.extend_from_slice(PROGRESS_CLEAR);
}

/// Appends the "busy, with no end in sight" sequence: a bar that moves
/// without showing how far.
pub fn progress_busy_sequence(out: &mut Vec<u8>) {
    out.extend_from_slice(PROGRESS_BUSY);
}

/// What a program says it is doing in the program status protocol (OSC 7501).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramState {
    /// At rest, waiting for the user.
    Idle,
    /// Running, with no end known.
    Working,
    /// Finished, with a result the user has not seen yet.
    Done,
    /// Failed and stopped.
    Error,
}

impl ProgramState {
    fn word(self) -> &'static str {
        match self {
            ProgramState::Idle => "idle",
            ProgramState::Working => "working",
            ProgramState::Done => "done",
            ProgramState::Error => "error",
        }
    }
}

/// The most bytes a message may hold, decoded, in the program status
/// protocol.
const MOST_MSG_BYTES: usize = 2048;

/// Appends the program status report that `app` (letters, digits and `_.+-`,
/// at most 32 of them) is in `state`, saying `msg` when given: `ESC ] 7501 ;
/// state=…:app=…[:msg=…] ESC \`. The message goes as standard base64 of its
/// text, its control characters left out (the protocol refuses a report
/// holding any), cut at a character's end to its 2048 bytes.
pub fn program_status_sequence(
    state: ProgramState,
    app: &str,
    msg: Option<&str>,
    out: &mut Vec<u8>,
) {
    use base64::Engine;
    out.extend_from_slice(b"\x1b]7501;state=");
    out.extend_from_slice(state.word().as_bytes());
    out.extend_from_slice(b":app=");
    out.extend_from_slice(app.as_bytes());
    if let Some(msg) = msg {
        let mut text = String::new();
        for c in msg.chars().filter(|c| !c.is_control()) {
            if text.len() + c.len_utf8() > MOST_MSG_BYTES {
                break;
            }
            text.push(c);
        }
        out.extend_from_slice(b":msg=");
        out.extend_from_slice(
            base64::engine::general_purpose::STANDARD
                .encode(text)
                .as_bytes(),
        );
    }
    out.extend_from_slice(b"\x1b\\");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(b: &[u8]) -> String {
        String::from_utf8_lossy(b).escape_debug().to_string()
    }

    fn cfg(
        alt: bool,
        mouse: MouseMode,
        kitty: bool,
        progress: bool,
    ) -> ModeConfig {
        ModeConfig {
            alt_screen: alt,
            mouse,
            kitty_keyboard: kitty,
            progress,
            program_status: false,
            title: false,
        }
    }

    const MICE: [MouseMode; 3] = [
        MouseMode::Off,
        MouseMode::AlternateScroll,
        MouseMode::WheelReporting,
    ];

    #[test]
    fn enter_and_exit_bytes_leave_the_cursor_and_title_as_few_found_them() {
        // Everything on: enter and exit mirror each other.
        let c = cfg(true, MouseMode::AlternateScroll, true, true);
        insta::assert_snapshot!(esc(&c.enter_sequence()),
            @"\\u{1b}[?1049h\\u{1b}[?25l\\u{1b}[4l\\u{1b}(B\\u{f}\\u{1b}[?6l\
              \\u{1b}[?7l\\u{1b}[>1u\\u{1b}[?1007h");
        insta::assert_snapshot!(esc(&c.exit_sequence()),
            @"\\u{1b}]8;;\\u{1b}\\\\\\u{1b}]9;4;0\\u{7}\\u{1b}[?1007l\
              \\u{1b}[<u\\u{1b}[0m\\u{1b}[r\\u{1b}[?7h\\u{1b}[?25h\
              \\u{1b}[?1049l");
        // Everything off: on the main screen the cursor is saved around the
        // scroll-region reset.
        let c = cfg(false, MouseMode::Off, false, false);
        insta::assert_snapshot!(esc(&c.enter_sequence()),
            @r"\u{1b}[?25l\u{1b}[4l\u{1b}(B\u{f}\u{1b}[?6l\u{1b}[?7l");
        insta::assert_snapshot!(esc(&c.exit_sequence()),
            @"\\u{1b}]8;;\\u{1b}\\\\\\u{1b}[<u\\u{1b}[0m\\u{1b}7\\u{1b}[r\
              \\u{1b}8\\u{1b}[?7h\\u{1b}[?25h");
        // Wheel reporting turns on two modes and off in reverse.
        let c = cfg(true, MouseMode::WheelReporting, false, false);
        insta::assert_snapshot!(esc(&c.enter_sequence()),
            @"\\u{1b}[?1049h\\u{1b}[?25l\\u{1b}[4l\\u{1b}(B\\u{f}\\u{1b}[?6l\
              \\u{1b}[?7l\\u{1b}[?1000h\\u{1b}[?1006h");
        insta::assert_snapshot!(esc(&c.exit_sequence()),
            @"\\u{1b}]8;;\\u{1b}\\\\\\u{1b}[?1006l\\u{1b}[?1000l\\u{1b}[<u\
              \\u{1b}[0m\\u{1b}[r\\u{1b}[?7h\\u{1b}[?25h\\u{1b}[?1049l");

        for mouse in MICE {
            let c = cfg(false, mouse, true, true);
            let mut p = vt100::Parser::default();
            p.process(b"\x1b[6;11Hprompt");
            let before = p.screen().cursor_position();
            p.process(&c.exit_sequence());
            assert_eq!(p.screen().cursor_position(), before, "{mouse:?}");
            assert!(!p.screen().hide_cursor());
        }

        let off = cfg(false, MouseMode::AlternateScroll, true, true);
        let on = ModeConfig { title: true, ..off };
        let (e, x) = (on.enter_sequence(), on.exit_sequence());
        assert!(e.starts_with(b"\x1b[22;2t"), "{on:?}");
        assert!(!has(&e, b"\x1b[23;2t") && !has(&x, b"\x1b[22;2t"), "{on:?}");
        // The title is restored before the terminal is handed back.
        assert!(
            pos(&x, b"\x1b[23;2t").unwrap() < pos(&x, b"\x1b[?25h").unwrap()
        );
        let (e, x) = (off.enter_sequence(), off.exit_sequence());
        assert!(!has(&e, b"\x1b[22;2t") && !has(&x, b"\x1b[23;2t"));
    }

    fn pos(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    fn has(hay: &[u8], needle: &[u8]) -> bool {
        pos(hay, needle).is_some()
    }

    #[test]
    fn the_progress_bar_is_for_known_terminals_outside_tmux() {
        let table: &[(&[(&str, &str)], bool)] = &[
            (&[], false),
            // Terminals known to draw it, by name or by Windows Terminal's
            // session variable (set even when empty).
            (&[("TERM_PROGRAM", "ghostty")], true),
            (&[("WT_SESSION", "")], true),
            // Names must match exactly.
            (&[("TERM_PROGRAM", "wezterm")], false),
            // tmux swallows it, whatever TMUX is set to.
            (&[("TERM_PROGRAM", "ghostty"), ("TMUX", "")], false),
        ];
        for &(vars, want) in table {
            let env = |k: &str| {
                vars.iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            };
            assert_eq!(progress_supported(&env), want, "{vars:?}");
        }

        let progress = |p: u8| {
            let mut o = vec![];
            progress_sequence(p, &mut o);
            o
        };
        assert_eq!(progress(42), b"\x1b]9;4;1;42\x07");
        assert_eq!(progress(101), b"\x1b]9;4;1;100\x07");

        // What a program says of itself (OSC 7501): its message one line,
        // base64, no control character in it, cut at a character's end to
        // 2048 bytes.
        let status = |state, msg| {
            let mut o = vec![];
            program_status_sequence(state, "few", msg, &mut o);
            o
        };
        assert_eq!(
            status(ProgramState::Working, None),
            b"\x1b]7501;state=working:app=few\x1b\\"
        );
        assert_eq!(
            status(ProgramState::Error, Some("a\tb\x1bc\u{85}d")),
            b"\x1b]7501;state=error:app=few:msg=YWJjZA==\x1b\\"
        );
        let long = status(ProgramState::Error, Some(&"é".repeat(1025)));
        let msg = &long
            [b"\x1b]7501;state=error:app=few:msg=".len()..long.len() - 2];
        let said = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            msg,
        );
        assert_eq!(said.unwrap(), "é".repeat(1024).into_bytes());
    }
}
