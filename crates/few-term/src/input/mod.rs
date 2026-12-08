//! Input decoder: turns raw tty bytes into keys, mouse-wheel events and
//! terminal replies.
//!
//! Terminal replies (DA1, XTVERSION, kitty graphics, cell size, OSC, keyboard
//! flags) are recognised as whole sequences and are never emitted as keys.
//! Unknown or malformed sequences are dropped whole.

mod csi;
mod keys;

use std::time::Duration;

use csi::CsiParams;
pub use keys::{KeyCode, KeyEvent, Mods};

/// How long the caller waits after a lone `ESC` before calling
/// [`Decoder::flush_pending`].
pub const ESC_TIMEOUT: Duration = Duration::from_millis(30);

/// How long the caller waits before calling [`Decoder::flush_pending`] when
/// the decoder sits in the middle of any other incomplete sequence.
pub const STALE_TIMEOUT: Duration = Duration::from_millis(250);

/// Mouse events few cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseEvent {
    /// The wheel turned up over a cell.
    WheelUp {
        /// Column, 0-based.
        x: u16,
        /// Row, 0-based.
        y: u16,
    },
    /// The wheel turned down over a cell.
    WheelDown {
        /// Column, 0-based.
        x: u16,
        /// Row, 0-based.
        y: u16,
    },
}

/// Replies to queries few sends to the terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Primary device attributes (`CSI ? a;b;… c`): the codes the terminal
    /// lists, empty for a bare `CSI ? c`.
    DeviceAttributes(Vec<u16>),
    /// XTVERSION: the terminal's name and version.
    XtVersion(String),
    /// A kitty graphics protocol response: the payload after its `G`.
    KittyGraphics(Vec<u8>),
    /// The size of one character cell in pixels (`CSI 6;h;w t`, height
    /// first on the wire).
    CellSize {
        /// Width in pixels.
        w: u16,
        /// Height in pixels.
        h: u16,
    },
    /// The size of the text area in pixels (`CSI 4;h;w t`, height first on
    /// the wire).
    WindowSizePx {
        /// Width in pixels.
        w: u16,
        /// Height in pixels.
        h: u16,
    },
    /// An OSC reply, `Osc(code, text)`: the command number and the text after
    /// its `;` (empty when there is none).
    Osc(u16, String),
    /// The kitty keyboard protocol flags in effect (`CSI ? flags u`).
    KeyboardFlags(u16),
}

/// One decoded input item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// A key press.
    Key(KeyEvent),
    /// A mouse-wheel event.
    Mouse(MouseEvent),
    /// A reply to a query few sent.
    Reply(Reply),
}

/// Longest escape sequence body (bytes after the introducer) we keep.
/// Longer sequences are dropped whole.
const MAX_SEQ: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrKind {
    Dcs,
    Apc,
    Osc,
}

impl StrKind {
    /// The reply a complete string payload carries, or `None` when it is not
    /// one that few asked for.
    fn reply(self, payload: &[u8]) -> Option<Reply> {
        match self {
            StrKind::Dcs => payload.strip_prefix(b">|").map(|t| {
                Reply::XtVersion(String::from_utf8_lossy(t).into_owned())
            }),
            StrKind::Apc => payload
                .strip_prefix(b"G")
                .map(|t| Reply::KittyGraphics(t.to_vec())),
            StrKind::Osc => {
                let end = payload
                    .iter()
                    .position(|&c| c == b';')
                    .unwrap_or(payload.len());
                let (num, rest) = payload.split_at(end);
                if num.is_empty() || !num.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                let n: u16 = std::str::from_utf8(num).ok()?.parse().ok()?;
                let text = rest.strip_prefix(b";").unwrap_or(rest);
                Some(Reply::Osc(
                    n,
                    String::from_utf8_lossy(text).into_owned(),
                ))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Ground,
    /// After `ESC`.
    Esc,
    /// After `ESC [`, collecting parameter and intermediate bytes.
    Csi,
    /// After `ESC O`.
    Ss3,
    /// Inside DCS / APC / OSC payload.
    Str(StrKind),
    /// `ESC` seen inside a string payload (possible `ST`).
    StrEsc(StrKind),
    /// Collecting a multi-byte UTF-8 character of `need` bytes.
    Utf8 {
        need: usize,
        alt: bool,
    },
}

/// The byte after `ESC` that opens each sequence, and the state it opens.
const INTRODUCERS: [(u8, State); 5] = [
    (b'[', State::Csi),
    (b'O', State::Ss3),
    (b'P', State::Str(StrKind::Dcs)),
    (b'_', State::Str(StrKind::Apc)),
    (b']', State::Str(StrKind::Osc)),
];

impl State {
    /// The state that `b` opens when it follows `ESC`, or `None` when `b`
    /// introduces no sequence.
    fn after_introducer(b: u8) -> Option<State> {
        INTRODUCERS
            .iter()
            .find(|&&(introducer, _)| introducer == b)
            .map(|&(_, state)| state)
    }

    /// The byte after `ESC` that opened this state, or `None` for states no
    /// introducer opens.
    fn introducer(self) -> Option<u8> {
        INTRODUCERS
            .iter()
            .find(|&&(_, state)| state == self)
            .map(|&(introducer, _)| introducer)
    }
}

/// Incremental decoder for bytes read from the tty.
///
/// A byte-at-a-time state machine, so the way input is split across reads
/// never changes the result. Incomplete input is resolved on a timer
/// (see [`Decoder::pending_timeout`]).
#[derive(Debug)]
pub struct Decoder {
    state: State,
    buf: Vec<u8>,
    overflow: bool,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// A decoder with nothing pending.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::Ground,
            buf: Vec::new(),
            overflow: false,
        }
    }

    /// Decode `bytes`, appending completed items to `out`.
    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<Input>) {
        for &b in bytes {
            while self.step(b, out) {}
        }
    }

    /// How long to wait for more bytes before calling
    /// [`Decoder::flush_pending`]; `None` when nothing is pending.
    ///
    /// [`ESC_TIMEOUT`] after a lone `ESC` (or an `ESC` inside a string, which
    /// may be the user's Esc key); [`STALE_TIMEOUT`] in every other
    /// incomplete state. The input thread calls `flush_pending` when this
    /// elapses with no new bytes. A reply split across reads completes
    /// normally as long as its pieces arrive within the timeout.
    #[must_use]
    pub fn pending_timeout(&self) -> Option<Duration> {
        match self.state {
            State::Ground => None,
            State::Esc | State::StrEsc(_) => Some(ESC_TIMEOUT),
            _ => Some(STALE_TIMEOUT),
        }
    }

    /// Resolve whatever is pending after its timeout elapsed, then return to
    /// the ground state with an empty buffer:
    /// - lone `ESC`: an `Esc` key;
    /// - `ESC` inside a string: the string is dropped, then an `Esc` key;
    /// - `CSI`/`SS3`/`DCS`/`APC`/`OSC` with only the introducer seen: the
    ///   legacy Alt+`[` / `O` / `P` / `_` / `]` key (a real sequence never
    ///   pauses right after its introducer, so this resolves the legacy
    ///   Alt+Shift+P style collisions);
    /// - any other partial sequence or partial UTF-8: dropped, no output.
    pub fn flush_pending(&mut self, out: &mut Vec<Input>) {
        let empty = self.buf.is_empty() && !self.overflow;
        let key = match self.state {
            State::Esc | State::StrEsc(_) => {
                Some(KeyEvent::plain(KeyCode::Esc))
            }
            state => state
                .introducer()
                .filter(|_| empty)
                .map(|b| KeyEvent::alt(char::from(b))),
        };
        self.state = State::Ground;
        self.buf.clear();
        self.overflow = false;
        out.extend(key.map(Input::Key));
    }

    #[cfg(test)]
    fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    fn begin(&mut self, state: State) {
        self.buf.clear();
        self.overflow = false;
        self.state = state;
    }

    fn collect(&mut self, b: u8) {
        if self.buf.len() < MAX_SEQ {
            self.buf.push(b);
        } else {
            self.overflow = true;
        }
    }

    /// Process one byte. Returns true when the byte must be processed again
    /// in the (changed) state.
    fn step(&mut self, b: u8, out: &mut Vec<Input>) -> bool {
        match self.state {
            State::Ground => self.ground(b, out),
            State::Esc => self.after_esc(b, out),
            State::Str(kind) => self.string_byte(kind, b, out),
            State::Csi | State::Ss3 => return self.csi_byte(b, out),
            State::StrEsc(kind) => return self.string_esc_byte(kind, b, out),
            State::Utf8 { need, alt } => {
                return self.utf8_byte(b, need, alt, out);
            }
        }
        false
    }

    fn ground(&mut self, b: u8, out: &mut Vec<Input>) {
        match b {
            0x1b => self.state = State::Esc,
            0x20..=0x7e => out.push(Input::Key(KeyEvent::char(b as char))),
            0x80..=0xff => self.start_utf8(b, false),
            _ => {
                if let Some(k) = KeyEvent::from_control_byte(b) {
                    out.push(Input::Key(k));
                }
            }
        }
    }

    fn after_esc(&mut self, b: u8, out: &mut Vec<Input>) {
        if let Some(state) = State::after_introducer(b) {
            self.begin(state);
            return;
        }
        match b {
            0x1b => out.push(Input::Key(KeyEvent::plain(KeyCode::Esc))),
            0x20..=0x7e => {
                self.state = State::Ground;
                out.push(Input::Key(KeyEvent::alt(b as char)));
            }
            0x80..=0xff => self.start_utf8(b, true),
            _ => {
                self.state = State::Ground;
                if let Some(mut k) = KeyEvent::from_control_byte(b) {
                    k.mods.alt = true;
                    out.push(Input::Key(k));
                }
            }
        }
    }

    /// A byte after a CSI or SS3 introducer: parameter and intermediate
    /// bytes are collected, a final byte completes the sequence. Returns true
    /// when the byte aborted the sequence and must be processed afresh.
    fn csi_byte(&mut self, b: u8, out: &mut Vec<Input>) -> bool {
        match b {
            0x20..=0x3f => self.collect(b),
            0x40..=0x7e => {
                if !self.overflow
                    && let Some(i) =
                        self.dispatch_csi(b, self.state == State::Ss3)
                {
                    out.push(i);
                }
                self.state = State::Ground;
            }
            0x1b => self.state = State::Esc,
            0x18 | 0x1a => self.state = State::Ground,
            _ => {
                self.state = State::Ground;
                return true;
            }
        }
        false
    }

    /// A byte of a DCS, APC or OSC payload.
    fn string_byte(&mut self, kind: StrKind, b: u8, out: &mut Vec<Input>) {
        match b {
            0x1b => self.state = State::StrEsc(kind),
            0x07 if kind == StrKind::Osc => self.finish_string(kind, out),
            0x18 | 0x1a => self.state = State::Ground,
            _ => self.collect(b),
        }
    }

    /// The byte after an `ESC` inside a string payload: `\` completes the
    /// string terminator; anything else drops the string and starts a new
    /// escape, so the byte is processed again (returns true).
    fn string_esc_byte(
        &mut self,
        kind: StrKind,
        b: u8,
        out: &mut Vec<Input>,
    ) -> bool {
        if b == b'\\' {
            self.finish_string(kind, out);
            false
        } else {
            self.state = State::Esc;
            true
        }
    }

    /// A continuation byte of a multi-byte UTF-8 character. Returns true when
    /// the byte is not a continuation byte: the truncated character is
    /// dropped and the byte is processed afresh.
    fn utf8_byte(
        &mut self,
        b: u8,
        need: usize,
        alt: bool,
        out: &mut Vec<Input>,
    ) -> bool {
        if b & 0xc0 != 0x80 {
            self.state = State::Ground;
            return true;
        }
        self.buf.push(b);
        if self.buf.len() == need {
            self.state = State::Ground;
            if let Ok(s) = std::str::from_utf8(&self.buf)
                && let Some(c) = s.chars().next()
                && !('\u{80}'..='\u{9f}').contains(&c)
            {
                let mut k = KeyEvent::char(c);
                k.mods.alt = alt;
                out.push(Input::Key(k));
            }
        }
        false
    }

    fn start_utf8(&mut self, lead: u8, alt: bool) {
        let need = match lead {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => {
                self.state = State::Ground;
                return;
            }
        };
        self.buf.clear();
        self.buf.push(lead);
        self.state = State::Utf8 { need, alt };
    }

    fn finish_string(&mut self, kind: StrKind, out: &mut Vec<Input>) {
        self.state = State::Ground;
        if self.overflow {
            return;
        }
        out.extend(kind.reply(&self.buf).map(Input::Reply));
    }

    fn dispatch_csi(&self, fin: u8, ss3: bool) -> Option<Input> {
        let (prefix, body) = match self.buf.first() {
            Some(&p @ (b'<' | b'=' | b'>' | b'?')) => {
                (Some(p), &self.buf[1..])
            }
            _ => (None, &self.buf[..]),
        };
        let params = CsiParams::parse(body)?;
        match (prefix, fin) {
            _ if ss3 && prefix.is_some() => None,
            (Some(b'?'), b'c') => {
                params.device_attributes().map(Input::Reply)
            }
            (Some(b'?'), b'u') => params.keyboard_flags().map(Input::Reply),
            (Some(b'<'), b'M') => params.wheel().map(Input::Mouse),
            (None, b't') => params.size_reply().map(Input::Reply),
            (None, b'u') => params.kitty_key().map(Input::Key),
            (None, b'~') => params.tilde_key().map(Input::Key),
            (None, _) => params.cursor_key(fin, ss3).map(Input::Key),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
