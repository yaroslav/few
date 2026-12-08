//! Key vocabulary produced by the input decoder.

/// A logical key, independent of modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyCode {
    /// A character key. Shift as the only modifier shows in the character
    /// (`A`, not Shift + `a`).
    Char(char),
    /// Enter (Return).
    Enter,
    /// Tab; Shift+Tab is this with `shift` set.
    Tab,
    /// Backspace.
    Backspace,
    /// Escape.
    Esc,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Arrow left.
    Left,
    /// Arrow right.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Insert.
    Insert,
    /// Delete (forward delete).
    Delete,
    /// Function key, 1-based (`F(1)` is F1).
    F(u8),
}

/// Modifier state of a key press.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    /// Shift is held.
    pub shift: bool,
    /// Alt is held (in the legacy encoding, the key came after an `ESC`).
    pub alt: bool,
    /// Ctrl is held.
    pub ctrl: bool,
}

/// A key press with its modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyEvent {
    /// The key.
    pub code: KeyCode,
    /// The modifiers held with it.
    pub mods: Mods,
}

impl KeyEvent {
    /// Key with no modifiers.
    #[must_use]
    pub fn plain(code: KeyCode) -> Self {
        Self {
            code,
            mods: Mods::default(),
        }
    }

    /// Plain character key.
    #[must_use]
    pub fn char(c: char) -> Self {
        Self::plain(KeyCode::Char(c))
    }

    /// Ctrl + character.
    #[must_use]
    pub fn ctrl(c: char) -> Self {
        Self {
            code: KeyCode::Char(c),
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        }
    }

    /// Alt + character.
    #[must_use]
    pub fn alt(c: char) -> Self {
        Self {
            code: KeyCode::Char(c),
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        }
    }

    /// Shift + key.
    #[must_use]
    pub fn shift(code: KeyCode) -> Self {
        Self {
            code,
            mods: Mods {
                shift: true,
                ..Mods::default()
            },
        }
    }

    /// The key a legacy single-byte control character stands for, or `None`
    /// for control bytes no key sends.
    #[must_use]
    pub(super) fn from_control_byte(b: u8) -> Option<KeyEvent> {
        Some(match b {
            0x00 => KeyEvent::ctrl(' '),
            0x08 | 0x7f => KeyEvent::plain(KeyCode::Backspace),
            0x09 => KeyEvent::plain(KeyCode::Tab),
            0x0a | 0x0d => KeyEvent::plain(KeyCode::Enter),
            0x01..=0x1a => KeyEvent::ctrl((b'a' + b - 1) as char),
            0x1c => KeyEvent::ctrl('\\'),
            0x1d => KeyEvent::ctrl(']'),
            0x1e => KeyEvent::ctrl('^'),
            0x1f => KeyEvent::ctrl('_'),
            _ => return None,
        })
    }
}
