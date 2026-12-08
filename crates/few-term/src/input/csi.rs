//! CSI and SS3 parameters, and the keys, wheel events and replies they
//! carry.

use super::{KeyCode, KeyEvent, Mods, MouseEvent, Reply};

/// kitty's code for the keypad's Enter.
const KP_ENTER: u32 = 57414;

/// The character a keypad key kitty reports by a code of its own types:
/// `0`–`9`, `.`, `/`, `*`, `-`, `+`, `=` and `,`.
fn keypad_char(code: u32) -> Option<char> {
    Some(match code {
        57399..=57408 => char::from_digit(code - 57399, 10)?,
        57409 => '.',
        57410 => '/',
        57411 => '*',
        57412 => '-',
        57413 => '+',
        57415 => '=',
        57416 => ',',
        _ => return None,
    })
}

/// The key a keypad key kitty reports by a code of its own moves with:
/// the arrows, PgUp, PgDn, Home, End, Insert and Delete (the keypad's
/// Begin moves with none).
fn keypad_key(code: u32) -> Option<KeyCode> {
    Some(match code {
        57417 => KeyCode::Left,
        57418 => KeyCode::Right,
        57419 => KeyCode::Up,
        57420 => KeyCode::Down,
        57421 => KeyCode::PageUp,
        57422 => KeyCode::PageDown,
        57423 => KeyCode::Home,
        57424 => KeyCode::End,
        57425 => KeyCode::Insert,
        57426 => KeyCode::Delete,
        _ => return None,
    })
}

/// `;`-separated groups of `:`-separated sub-values; empty fields are
/// `None`. Never empty: an empty body is one group holding one `None`.
pub(super) struct CsiParams(Vec<Vec<Option<u32>>>);

impl CsiParams {
    /// Parses `a;b:c;...`. Only digits, `;` and `:` are allowed, and values
    /// must fit a `u32`; anything else is `None`.
    pub(super) fn parse(body: &[u8]) -> Option<CsiParams> {
        let mut groups: Vec<Vec<Option<u32>>> = vec![vec![None]];
        // The field being read; it goes into its slot when the field ends.
        let mut field: Option<u32> = None;
        for &c in body {
            match c {
                b'0'..=b'9' => {
                    let d = u32::from(c - b'0');
                    field = Some(
                        field.unwrap_or(0).checked_mul(10)?.checked_add(d)?,
                    );
                }
                b';' => {
                    *groups.last_mut()?.last_mut()? = field.take();
                    groups.push(vec![None]);
                }
                b':' => {
                    let group = groups.last_mut()?;
                    *group.last_mut()? = field.take();
                    group.push(None);
                }
                _ => return None,
            }
        }
        *groups.last_mut()?.last_mut()? = field;
        Some(CsiParams(groups))
    }

    /// The field of group `i` when the group has exactly one sub-value.
    fn single(&self, i: usize) -> Option<Option<u32>> {
        match self.0.get(i)?.as_slice() {
            [v] => Some(*v),
            _ => None,
        }
    }

    /// The value of group `i` when the group has exactly one sub-value and
    /// it is not empty.
    fn value(&self, i: usize) -> Option<u32> {
        self.single(i)?
    }

    /// Decodes the kitty modifier group `i`, `mods[:event]`. `None` drops the
    /// key: a release event, an unsupported modifier, or a malformed group.
    /// A missing group means "no modifiers, press".
    fn mods(&self, i: usize) -> Option<Mods> {
        let Some(group) = self.0.get(i) else {
            return Some(Mods::default());
        };
        let (mods, event) = match group.as_slice() {
            [m] => (*m, None),
            [m, e] => (*m, *e),
            _ => return None,
        };
        if let Some(e) = event
            && !(1..=2).contains(&e)
        {
            return None; // release (3) or garbage
        }
        let Some(m) = mods else {
            return Some(Mods::default());
        };
        let bits = m.checked_sub(1)?;
        // 8/16/32 = super/hyper/meta: not bindable. 64/128 = lock state:
        // ignored.
        if bits & !(1 | 2 | 4 | 64 | 128) != 0 {
            return None;
        }
        Some(Mods {
            shift: bits & 1 != 0,
            alt: bits & 2 != 0,
            ctrl: bits & 4 != 0,
        })
    }

    /// `CSI ? a;b;... c`: the terminal's primary device attributes. A bare
    /// `CSI ? c` lists none.
    pub(super) fn device_attributes(&self) -> Option<Reply> {
        let mut v = Vec::with_capacity(self.0.len());
        for i in 0..self.0.len() {
            v.push(u16::try_from(self.single(i)?.unwrap_or(0)).ok()?);
        }
        if self.0 == [[None]] {
            v.clear();
        }
        Some(Reply::DeviceAttributes(v))
    }

    /// `CSI ? flags u`: the kitty keyboard flags in effect.
    pub(super) fn keyboard_flags(&self) -> Option<Reply> {
        if self.0.len() != 1 {
            return None;
        }
        let f = self.single(0)?.unwrap_or(0);
        Some(Reply::KeyboardFlags(u16::try_from(f).ok()?))
    }

    /// `CSI < button;x;y M`: an SGR mouse report, kept only for the wheel.
    pub(super) fn wheel(&self) -> Option<MouseEvent> {
        if self.0.len() != 3 {
            return None;
        }
        let b = self.value(0)?;
        let x = u16::try_from(self.value(1)?).ok()?.saturating_sub(1);
        let y = u16::try_from(self.value(2)?).ok()?.saturating_sub(1);
        // Ignore shift (4), alt (8) and ctrl (16) bits.
        match b & !(4 | 8 | 16) {
            64 => Some(MouseEvent::WheelUp { x, y }),
            65 => Some(MouseEvent::WheelDown { x, y }),
            _ => None,
        }
    }

    /// `CSI 6;h;w t` (cell size) and `CSI 4;h;w t` (window size in pixels).
    pub(super) fn size_reply(&self) -> Option<Reply> {
        if self.0.len() != 3 {
            return None;
        }
        let h = u16::try_from(self.value(1)?).ok()?;
        let w = u16::try_from(self.value(2)?).ok()?;
        match self.value(0)? {
            6 => Some(Reply::CellSize { w, h }),
            4 => Some(Reply::WindowSizePx { w, h }),
            _ => None,
        }
    }

    /// `CSI [1;mods] X` and `SS3 X` keys: arrows, Home, End, F1-F4, back-tab.
    pub(super) fn cursor_key(&self, fin: u8, ss3: bool) -> Option<KeyEvent> {
        let code = match (fin, ss3) {
            (b'A', _) => KeyCode::Up,
            (b'B', _) => KeyCode::Down,
            (b'C', _) => KeyCode::Right,
            (b'D', _) => KeyCode::Left,
            (b'H', _) => KeyCode::Home,
            (b'F', _) => KeyCode::End,
            (b'P', _) => KeyCode::F(1),
            (b'Q', _) => KeyCode::F(2),
            (b'R', true) => KeyCode::F(3),
            (b'S', _) => KeyCode::F(4),
            (b'Z', false) => KeyCode::Tab,
            _ => return None,
        };
        match self.0.as_slice() {
            [g] if g.as_slice() == [None] || g.as_slice() == [Some(1)] => {}
            [g, _] if g.as_slice() == [Some(1)] => {}
            _ => return None,
        }
        let mut mods = self.mods(1)?;
        if fin == b'Z' {
            mods.shift = true;
        }
        Some(KeyEvent { code, mods })
    }

    /// `CSI n[;mods] ~` keys.
    pub(super) fn tilde_key(&self) -> Option<KeyEvent> {
        if self.0.len() > 2 {
            return None;
        }
        let n = self.value(0)?;
        let code = match n {
            1 | 7 => KeyCode::Home,
            2 => KeyCode::Insert,
            3 => KeyCode::Delete,
            4 | 8 => KeyCode::End,
            5 => KeyCode::PageUp,
            6 => KeyCode::PageDown,
            11..=15 => KeyCode::F((n - 10) as u8),
            17..=21 => KeyCode::F((n - 11) as u8),
            23..=26 => KeyCode::F((n - 12) as u8),
            28 | 29 => KeyCode::F((n - 13) as u8),
            31..=34 => KeyCode::F((n - 14) as u8),
            _ => return None,
        };
        let mods = self.mods(1)?;
        Some(KeyEvent { code, mods })
    }

    /// Kitty `CSI code[:shifted[:base]][;mods[:event][;text]] u`.
    pub(super) fn kitty_key(&self) -> Option<KeyEvent> {
        if self.0.len() > 3 {
            return None;
        }
        let code_group = self.0.first()?;
        let code = (*code_group.first()?)?;
        let shifted = code_group.get(1).copied().flatten();
        let mods = self.mods(1)?;
        let special = match code {
            27 => Some(KeyCode::Esc),
            13 | KP_ENTER => Some(KeyCode::Enter),
            9 => Some(KeyCode::Tab),
            127 => Some(KeyCode::Backspace),
            32 => Some(KeyCode::Char(' ')),
            _ => keypad_key(code),
        };
        if let Some(code) = special {
            return Some(KeyEvent { code, mods });
        }
        // The keypad's keys type what the main keys do.
        let c = keypad_char(code).or_else(|| char::from_u32(code))?;
        // Controls, and the private-use block kitty uses for its other
        // keys: media, modifiers, the keypad's Begin.
        if c.is_control() || ('\u{e000}'..='\u{f8ff}').contains(&c) {
            return None;
        }
        let shift_only = mods.shift && !mods.alt && !mods.ctrl;
        if shift_only {
            let up = shifted
                .and_then(char::from_u32)
                .filter(|s| !s.is_control())
                .unwrap_or_else(|| {
                    let mut it = c.to_uppercase();
                    match (it.next(), it.next()) {
                        (Some(u), None) => u,
                        _ => c,
                    }
                });
            return Some(KeyEvent::char(up));
        }
        Some(KeyEvent {
            code: KeyCode::Char(c),
            mods,
        })
    }
}
