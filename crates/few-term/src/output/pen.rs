//! The terminal's graphic rendition (SGR) state and minimal changes to it.

use ratatui_core::buffer::Cell;
use ratatui_core::style::{Color, Modifier};

use crate::seq::push_csi;

/// Colours and modifiers the terminal draws the next character with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pen {
    fg: Color,
    bg: Color,
    modifier: Modifier,
}

impl Pen {
    /// The pen `cell` is drawn with.
    #[must_use]
    pub(crate) fn of(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            modifier: cell.modifier,
        }
    }

    /// Appends one SGR sequence that changes the terminal's pen from this
    /// one to `next`, or nothing when they are equal.
    ///
    /// Modifiers are turned off with their specific codes (22 bold/dim,
    /// 23 italic, 24 underline, 25 blink, 27 reverse, 28 hidden,
    /// 29 crossed-out), unless resetting with `0` and re-setting what `next`
    /// keeps needs fewer parameters; on a tie the specific codes win.
    pub(crate) fn write_sgr_to(&self, next: &Pen, out: &mut Vec<u8>) {
        if self == next {
            return;
        }
        let delta = SgrParams::delta(self, next);
        if delta.len == 0 {
            // Only modifier bits without an SGR code differ; `ESC[m` would
            // reset.
            return;
        }
        let reset = SgrParams::reset_to(next);
        if reset.len < delta.len {
            reset.write(out);
        } else {
            delta.write(out);
        }
    }
}

/// SGR code that turns each modifier on, in emission order.
const ON: [(Modifier, u8); 9] = [
    (Modifier::BOLD, 1),
    (Modifier::DIM, 2),
    (Modifier::ITALIC, 3),
    (Modifier::UNDERLINED, 4),
    (Modifier::SLOW_BLINK, 5),
    (Modifier::RAPID_BLINK, 6),
    (Modifier::REVERSED, 7),
    (Modifier::HIDDEN, 8),
    (Modifier::CROSSED_OUT, 9),
];

/// SGR code that turns a group of modifiers off: 22 ends both bold and dim,
/// 25 both blinks.
const OFF: [(Modifier, u8); 7] = [
    (Modifier::BOLD.union(Modifier::DIM), 22),
    (Modifier::ITALIC, 23),
    (Modifier::UNDERLINED, 24),
    (Modifier::SLOW_BLINK.union(Modifier::RAPID_BLINK), 25),
    (Modifier::REVERSED, 27),
    (Modifier::HIDDEN, 28),
    (Modifier::CROSSED_OUT, 29),
];

/// SGR parameters of one sequence, on the stack. The longest delta is
/// 7 off + 9 on + 5 fg + 5 bg = 26 parameters.
struct SgrParams {
    list: [u8; 32],
    len: usize,
}

impl SgrParams {
    fn new() -> Self {
        Self {
            list: [0; 32],
            len: 0,
        }
    }

    fn push(&mut self, p: u8) {
        self.list[self.len] = p;
        self.len += 1;
    }

    fn modifiers_on(&mut self, m: Modifier) {
        for (flag, code) in ON {
            if m.contains(flag) {
                self.push(code);
            }
        }
    }

    fn extend(&mut self, ps: &[u8]) {
        for &p in ps {
            self.push(p);
        }
    }

    /// `base` is 30 for the foreground, 40 for the background.
    fn colour(&mut self, c: Color, base: u8) {
        match c {
            Color::Reset => self.push(base + 9),
            Color::Rgb(r, g, b) => self.extend(&[base + 8, 2, r, g, b]),
            Color::Black => self.push(base),
            Color::Red => self.push(base + 1),
            Color::Green => self.push(base + 2),
            Color::Yellow => self.push(base + 3),
            Color::Blue => self.push(base + 4),
            Color::Magenta => self.push(base + 5),
            Color::Cyan => self.push(base + 6),
            Color::Gray => self.push(base + 7),
            Color::DarkGray => self.push(base + 60),
            Color::LightRed => self.push(base + 61),
            Color::LightGreen => self.push(base + 62),
            Color::LightYellow => self.push(base + 63),
            Color::LightBlue => self.push(base + 64),
            Color::LightMagenta => self.push(base + 65),
            Color::LightCyan => self.push(base + 66),
            Color::White => self.push(base + 67),
            Color::Indexed(i @ 0..=7) => self.push(base + i),
            Color::Indexed(i @ 8..=15) => self.push(base + 60 + (i - 8)),
            Color::Indexed(i) => self.extend(&[base + 8, 5, i]),
        }
    }

    /// Changes only what differs: specific off codes (re-adding a modifier
    /// that shares an off code but stays on), then on codes, then colours.
    fn delta(from: &Pen, to: &Pen) -> Self {
        let mut p = Self::new();
        let removed = from.modifier - to.modifier;
        let mut cleared = Modifier::empty();
        for (group, code) in OFF {
            if removed.intersects(group) {
                p.push(code);
                cleared |= group;
            }
        }
        p.modifiers_on(to.modifier - (from.modifier - cleared));
        if from.fg != to.fg {
            p.colour(to.fg, 30);
        }
        if from.bg != to.bg {
            p.colour(to.bg, 40);
        }
        p
    }

    /// Resets everything, then sets what `to` needs.
    fn reset_to(to: &Pen) -> Self {
        let mut p = Self::new();
        p.push(0);
        p.modifiers_on(to.modifier);
        if to.fg != Color::Reset {
            p.colour(to.fg, 30);
        }
        if to.bg != Color::Reset {
            p.colour(to.bg, 40);
        }
        p
    }

    fn write(&self, out: &mut Vec<u8>) {
        let params = self.list[..self.len].iter().map(|&p| u32::from(p));
        push_csi(out, params, b'm');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn delta(from: Pen, to: Pen) -> Vec<u8> {
        let mut o = vec![];
        from.write_sgr_to(&to, &mut o);
        o
    }

    /// One SGR sequence with `params`, or nothing for "".
    fn csi(params: &str) -> Vec<u8> {
        if params.is_empty() {
            return vec![];
        }
        format!("\x1b[{params}m").into_bytes()
    }

    fn pen(fg: Color, bg: Color, modifier: Modifier) -> Pen {
        Pen { fg, bg, modifier }
    }

    fn fg(c: Color) -> Pen {
        pen(c, Color::Reset, Modifier::empty())
    }

    /// Asserts each change of pen is written as exactly that SGR sequence.
    fn assert_deltas(table: &[(Pen, Pen, &str)]) {
        for &(from, to, params) in table {
            assert_eq!(delta(from, to), csi(params), "{from:?} to {to:?}");
        }
    }

    /// The named colours, in palette order.
    const NAMED: [Color; 16] = [
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::Gray,
        Color::DarkGray,
        Color::LightRed,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightBlue,
        Color::LightMagenta,
        Color::LightCyan,
        Color::White,
    ];

    #[test]
    fn modifier_bits_without_an_sgr_code_write_nothing() {
        // `ESC[m` would reset everything; the proptests' pens carry no such
        // bits.
        use Modifier as M;
        let unknown = M::from_bits_retain(0x8000);
        let red_bold_unknown =
            pen(Color::Red, Color::Reset, M::BOLD | unknown);
        let red_bold = pen(Color::Red, Color::Reset, M::BOLD);
        assert_deltas(&[
            (red_bold_unknown, red_bold, ""),
            (red_bold, red_bold_unknown, ""),
            (red_bold_unknown, fg(Color::Red), "22"),
        ]);
    }

    /// Applies SGR parameters with xterm semantics, producing a pen whose
    /// palette colours are normalized to `Indexed`.
    fn apply(pen: &mut Pen, params: &[u16]) {
        let mut i = 0;
        let colour = |p: &[u16], i: &mut usize| -> Color {
            match p[*i + 1] {
                5 => {
                    *i += 2;
                    Color::Indexed(p[*i] as u8)
                }
                2 => {
                    *i += 4;
                    Color::Rgb(p[*i - 2] as u8, p[*i - 1] as u8, p[*i] as u8)
                }
                other => panic!("bad colour introducer {other}"),
            }
        };
        while i < params.len() {
            let p = params[i];
            match p {
                0 => *pen = Pen::default(),
                1..=9 => pen.modifier.insert(MODS[usize::from(p) - 1]),
                22 => pen.modifier.remove(Modifier::BOLD | Modifier::DIM),
                23 => pen.modifier.remove(Modifier::ITALIC),
                24 => pen.modifier.remove(Modifier::UNDERLINED),
                25 => pen
                    .modifier
                    .remove(Modifier::SLOW_BLINK | Modifier::RAPID_BLINK),
                27 => pen.modifier.remove(Modifier::REVERSED),
                28 => pen.modifier.remove(Modifier::HIDDEN),
                29 => pen.modifier.remove(Modifier::CROSSED_OUT),
                30..=37 => pen.fg = Color::Indexed((p - 30) as u8),
                38 => pen.fg = colour(params, &mut i),
                39 => pen.fg = Color::Reset,
                40..=47 => pen.bg = Color::Indexed((p - 40) as u8),
                48 => pen.bg = colour(params, &mut i),
                49 => pen.bg = Color::Reset,
                90..=97 => pen.fg = Color::Indexed((p - 90 + 8) as u8),
                100..=107 => pen.bg = Color::Indexed((p - 100 + 8) as u8),
                other => panic!("unexpected SGR parameter {other}"),
            }
            i += 1;
        }
    }

    const MODS: [Modifier; 9] = [
        Modifier::BOLD,
        Modifier::DIM,
        Modifier::ITALIC,
        Modifier::UNDERLINED,
        Modifier::SLOW_BLINK,
        Modifier::RAPID_BLINK,
        Modifier::REVERSED,
        Modifier::HIDDEN,
        Modifier::CROSSED_OUT,
    ];

    fn normalized(c: Color) -> Color {
        match c {
            Color::Reset | Color::Rgb(..) | Color::Indexed(_) => c,
            named => Color::Indexed(
                NAMED
                    .iter()
                    .position(|n| *n == named)
                    .expect("named colour") as u8,
            ),
        }
    }

    fn normalized_pen(p: Pen) -> Pen {
        Pen {
            fg: normalized(p.fg),
            bg: normalized(p.bg),
            modifier: p.modifier,
        }
    }

    /// Parses exactly one `ESC [ params m` sequence.
    fn parse_one_csi(bytes: &[u8]) -> Vec<u16> {
        let body = bytes
            .strip_prefix(b"\x1b[")
            .and_then(|b| b.strip_suffix(b"m"))
            .unwrap_or_else(|| panic!("not one SGR: {bytes:?}"));
        assert!(!body.contains(&0x1b), "more than one sequence: {bytes:?}");
        std::str::from_utf8(body)
            .unwrap()
            .split(';')
            .map(|p| p.parse().unwrap())
            .collect()
    }

    fn arb_colour() -> impl Strategy<Value = Color> {
        prop_oneof![
            Just(Color::Reset),
            (0..16usize).prop_map(|i| NAMED[i]),
            any::<u8>().prop_map(Color::Indexed),
            any::<(u8, u8, u8)>().prop_map(|(r, g, b)| Color::Rgb(r, g, b)),
        ]
    }

    fn arb_pen() -> impl Strategy<Value = Pen> {
        (arb_colour(), arb_colour(), any::<u16>()).prop_map(|(fg, bg, m)| {
            Pen {
                fg,
                bg,
                modifier: Modifier::from_bits_truncate(m),
            }
        })
    }

    proptest! {
        /// One sequence takes the pen from any look to any other, with no
        /// more parameters than a reset would take, and from the default pen
        /// never resets.
        #[test]
        fn the_delta_reaches_the_target_in_no_more_than_a_reset(
            from in arb_pen(),
            to in arb_pen(),
        ) {
            let out = delta(from, to);
            if from == to {
                prop_assert!(out.is_empty());
            }
            let mut model = normalized_pen(from);
            if !out.is_empty() {
                apply(&mut model, &parse_one_csi(&out));
            }
            prop_assert_eq!(model, normalized_pen(to));
            let mut reset = Vec::new();
            Pen::default().write_sgr_to(&to, &mut reset);
            let reset_params = 1 + if reset.is_empty() {
                0
            } else {
                parse_one_csi(&reset).len()
            };
            if !out.is_empty() {
                prop_assert!(parse_one_csi(&out).len() <= reset_params);
            }
            let fresh = delta(Pen::default(), to);
            if !fresh.is_empty() {
                prop_assert_ne!(parse_one_csi(&fresh)[0], 0);
            }
        }
    }
}
