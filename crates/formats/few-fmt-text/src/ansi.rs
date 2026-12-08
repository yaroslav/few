//! Escape sequences in text another program wrote for a terminal: splitting a
//! line into the text it shows and the sequences in it ([`pieces`]), reading
//! SGR sequences, which set colours and attributes ([`apply`], [`style_of`]),
//! and OSC 8 sequences, which link text ([`hyperlink`]).
//!
//! Each sequence is read only so far: at most 256 bytes between `ESC [` and a
//! CSI's final byte (or between ESC and the final byte of a shorter escape),
//! and at most 4 KiB of an OSC's or another control string's text. So a line
//! costs time linear in its length, whatever it holds. A sequence that runs
//! past that, holds a byte it can't, or is cut short by the end of the line
//! is no sequence: its ESC is text, which shows as `^[`, and so is what
//! follows it. An ESC before any other printable character starts a short
//! escape (ESC, intermediates, a final byte), which takes them with it (`ESC
//! b` shows nothing), as in a terminal. Before `[`, `]`, `P`, `X`, `^` or `_`
//! it opens a longer sequence, and a broken one shows `^[`.

use memchr::memchr;
use ratatui_core::style::{Color, Modifier, Style};

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// The most bytes read between `ESC [` and a CSI's final byte, or between ESC
/// and the final byte of a shorter escape. Real sequences take a few dozen.
const MAX_SEQUENCE: usize = 256;

/// The most bytes of an OSC's or another control string's text read before
/// its terminator: room for a long link.
const MAX_STRING: usize = 4096;

/// The look SGR sequences have set so far: the colours (`None` while the
/// terminal's own) and the attributes. The default is the look of text no
/// sequence has styled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sgr {
    fg: Option<Color>,
    bg: Option<Color>,
    modifier: Modifier,
}

/// Applies an SGR sequence's parameters (the bytes between `ESC [` and `m`)
/// to `st`, as a terminal does.
///
/// Parameters are separated by `;`, and an empty one is 0. Every attribute
/// and its reset is read: bold 1, dim 2, italic 3, underline 4 (with its
/// styles `4:1` to `4:5`, shown as one underline, and `4:0`), reverse 7,
/// hidden 8, strikethrough 9; 0 resets everything, 21 ends bold, 22 bold and
/// dim, 23 to 29 the others. Colours: 30–37 and 90–97 in front, 40–47 and
/// 100–107 behind, 39 and 49 the terminal's own, and 38 and 48 with `5;N`
/// (256 colours) or `2;R;G;B` (truecolour), also written with colons
/// (`38:5:N`, `38:2::R:G:B`, `38:2:R:G:B`). The underline colour (58, 59) is
/// read and not shown, and blinking (5, 6, 25) is not shown. A parameter that
/// is malformed, out of range or unknown is skipped, and the rest still
/// apply.
pub fn apply(params: &[u8], st: &mut Sgr) {
    let mut groups = params.split(|&b| b == b';');
    while let Some(group) = groups.next() {
        if group.contains(&b':') {
            st.apply_colon_form(group);
            continue;
        }
        match number(group) {
            Some(code @ (38 | 48 | 58)) => {
                let colour = colour_after(&mut groups);
                st.set_colour(code, colour);
            }
            Some(code) => st.apply_code(code),
            None => {}
        }
    }
}

/// The look `st` gives text: its colours and attributes. A colour that is the
/// terminal's own is left unset, so text no sequence has styled has the plain
/// styler's style ([`Style::new()`]) and whatever is drawn behind plain text
/// shows through it alike.
#[must_use]
pub fn style_of(st: &Sgr) -> Style {
    Style {
        fg: st.fg,
        bg: st.bg,
        add_modifier: st.modifier,
        ..Style::new()
    }
}

impl Sgr {
    fn apply_code(&mut self, code: u32) {
        // Every code few knows fits a byte; a larger one is unknown.
        let Ok(code) = u8::try_from(code) else {
            return;
        };
        let m = &mut self.modifier;
        match code {
            0 => *self = Sgr::default(),
            1 => m.insert(Modifier::BOLD),
            2 => m.insert(Modifier::DIM),
            3 => m.insert(Modifier::ITALIC),
            4 => m.insert(Modifier::UNDERLINED),
            7 => m.insert(Modifier::REVERSED),
            8 => m.insert(Modifier::HIDDEN),
            9 => m.insert(Modifier::CROSSED_OUT),
            // Double underline in ECMA-48, but "bold off" in some terminals
            // and in less.
            21 => m.remove(Modifier::BOLD),
            22 => m.remove(Modifier::BOLD | Modifier::DIM),
            23 => m.remove(Modifier::ITALIC),
            24 => m.remove(Modifier::UNDERLINED),
            27 => m.remove(Modifier::REVERSED),
            28 => m.remove(Modifier::HIDDEN),
            29 => m.remove(Modifier::CROSSED_OUT),
            30..=37 => self.fg = Some(palette(code - 30)),
            39 => self.fg = None,
            40..=47 => self.bg = Some(palette(code - 40)),
            49 => self.bg = None,
            90..=97 => self.fg = Some(palette(code - 90 + 8)),
            100..=107 => self.bg = Some(palette(code - 100 + 8)),
            // Blinking, fonts, frames, overlines, the underline colour's
            // default and anything unknown.
            _ => {}
        }
    }

    /// A parameter with sub-parameters, `4:STYLE` or a colour such as
    /// `38:2::R:G:B`; any other is skipped.
    fn apply_colon_form(&mut self, group: &[u8]) {
        let mut subs = group.split(|&b| b == b':');
        match subs.next().and_then(number) {
            Some(4) => match subs.next().and_then(number) {
                Some(0) => self.modifier.remove(Modifier::UNDERLINED),
                Some(1..=5) => self.modifier.insert(Modifier::UNDERLINED),
                _ => {}
            },
            Some(code @ (38 | 48 | 58)) => {
                let colour = match subs.next().and_then(number) {
                    Some(5) => subs.next().and_then(channel).map(palette),
                    // With the colour space before the channels, or without
                    // it.
                    Some(2) => match [
                        subs.next(),
                        subs.next(),
                        subs.next(),
                        subs.next(),
                    ] {
                        [Some(_), Some(r), Some(g), Some(b)]
                        | [Some(r), Some(g), Some(b), None] => rgb(r, g, b),
                        _ => None,
                    },
                    _ => None,
                };
                self.set_colour(code, colour);
            }
            _ => {}
        }
    }

    /// Sets the colour `code` (38, 48 or 58) chooses, when there is one. The
    /// underline colour is not shown.
    fn set_colour(&mut self, code: u32, colour: Option<Color>) {
        match (code, colour) {
            (38, Some(c)) => self.fg = Some(c),
            (48, Some(c)) => self.bg = Some(c),
            _ => {}
        }
    }
}

/// The colour the parameters after a 38, 48 or 58 name, `5;N` or `2;R;G;B`,
/// taking them from `groups` even when they are out of range. `None` when
/// they are missing, malformed or out of range, or name a kind of colour
/// few doesn't know (then only that kind is taken).
fn colour_after<'a>(
    groups: &mut impl Iterator<Item = &'a [u8]>,
) -> Option<Color> {
    match number(groups.next()?)? {
        5 => channel(groups.next()?).map(palette),
        2 => {
            let [r, g, b] = [groups.next(), groups.next(), groups.next()];
            rgb(r?, g?, b?)
        }
        _ => None,
    }
}

fn rgb(r: &[u8], g: &[u8], b: &[u8]) -> Option<Color> {
    Some(Color::Rgb(channel(r)?, channel(g)?, channel(b)?))
}

/// A parameter of 0 to 255.
fn channel(digits: &[u8]) -> Option<u8> {
    u8::try_from(number(digits)?).ok()
}

/// A parameter's value (an empty one is 0; one too large to hold stays too
/// large); `None` when it is not all digits.
fn number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0u32, |n, &d| {
        d.is_ascii_digit()
            .then(|| n.saturating_mul(10).saturating_add(u32::from(d - b'0')))
    })
}

/// The terminal's palette colour `n`: the first sixteen by name, which every
/// terminal knows (7 is [`Color::Gray`], 8 [`Color::DarkGray`], 15
/// [`Color::White`]), the others by number.
#[must_use]
pub fn palette(n: u8) -> Color {
    match n {
        0 => Color::Black,
        1 => Color::Red,
        2 => Color::Green,
        3 => Color::Yellow,
        4 => Color::Blue,
        5 => Color::Magenta,
        6 => Color::Cyan,
        7 => Color::Gray,
        8 => Color::DarkGray,
        9 => Color::LightRed,
        10 => Color::LightGreen,
        11 => Color::LightYellow,
        12 => Color::LightBlue,
        13 => Color::LightMagenta,
        14 => Color::LightCyan,
        15 => Color::White,
        n => Color::Indexed(n),
    }
}

/// A piece of a line: text, or an escape sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    /// Bytes shown as the plain styler shows them. An ESC among them starts
    /// no sequence; it shows as `^[`.
    Text(&'a [u8]),
    /// An SGR sequence's parameters: the bytes between `ESC [` and `m`, only
    /// digits, `;` and `:`. Pass them to [`apply`].
    Sgr(&'a [u8]),
    /// An OSC (a window title, an OSC 8 link, ...): its text, between `ESC ]`
    /// and the BEL or `ESC \` that ends it.
    Osc(&'a [u8]),
    /// Any other escape sequence, whole: a CSI that isn't SGR (cursor moves,
    /// erasing, modes), a device control or other string, or a short escape
    /// such as `ESC ( B`.
    Other(&'a [u8]),
}

/// What an OSC 8 sequence does to the link text is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hyperlink<'a> {
    /// The text after it links to this target, as written (bytes, not
    /// checked).
    Open(&'a [u8]),
    /// The text after it is in no link.
    Close,
}

/// What the text of an OSC ([`Piece::Osc`]) does to links: `8;PARAMS;URI`
/// opens a link to `URI` when it is not empty, and closes the link open when
/// it is. The parameters (`id=` among them) are ignored, and the target keeps
/// any semicolon after the second. Any other OSC is `None`.
#[must_use]
pub fn hyperlink(osc: &[u8]) -> Option<Hyperlink<'_>> {
    let rest = osc.strip_prefix(b"8;")?;
    let params = memchr(b';', rest)?;
    match &rest[params + 1..] {
        [] => Some(Hyperlink::Close),
        target => Some(Hyperlink::Open(target)),
    }
}

/// Moves `st` past `line`'s SGR sequences, as styling the line would.
pub fn advance_sgr(line: &[u8], st: &mut Sgr) {
    for piece in pieces(line) {
        if let Piece::Sgr(params) = piece {
            apply(params, st);
        }
    }
}

/// The pieces of a line, in order: see [`pieces`].
#[derive(Clone, Debug)]
pub struct Pieces<'a> {
    /// The line's length.
    len: usize,
    rest: &'a [u8],
    /// A sequence found at the start of `rest` while looking for the end of
    /// the text before it, and its length.
    ahead: Option<(Piece<'a>, usize)>,
}

impl<'a> Iterator for Pieces<'a> {
    type Item = Piece<'a>;

    fn next(&mut self) -> Option<Piece<'a>> {
        if let Some((piece, len)) = self.ahead.take() {
            self.rest = &self.rest[len..];
            return Some(piece);
        }
        let rest = self.rest;
        if rest.is_empty() {
            return None;
        }
        let mut from = 0;
        while let Some(found) = memchr(ESC, &rest[from..]) {
            let at = from + found;
            if let Ok((piece, len)) = sequence(&rest[at..]) {
                if at == 0 {
                    self.rest = &rest[len..];
                    return Some(piece);
                }
                self.rest = &rest[at..];
                self.ahead = Some((piece, len));
                return Some(Piece::Text(&rest[..at]));
            }
            from = at + 1;
        }
        self.rest = &[];
        Some(Piece::Text(rest))
    }
}

impl std::iter::FusedIterator for Pieces<'_> {}

impl Pieces<'_> {
    /// How far into the line the pieces handed out so far reach: the end of
    /// the last one.
    #[must_use]
    pub fn offset(&self) -> usize {
        self.len - self.rest.len()
    }
}

/// Splits `line` into runs of text and the escape sequences between them, in
/// order. A text piece is never empty, and two never follow each other.
#[must_use]
pub fn pieces(line: &[u8]) -> Pieces<'_> {
    Pieces {
        len: line.len(),
        rest: line,
        ahead: None,
    }
}

/// Hands `each` the pieces of `line` in order, the same ones [`pieces`] hands
/// out, in a loop of its own. Carrying the state over a line reads each OSC's
/// text, and in a loop over the iterator that slows the SGR sequences around
/// it by a quarter, on every line; here it costs them nothing.
pub(crate) fn each_piece<'a>(
    line: &'a [u8],
    mut each: impl FnMut(Piece<'a>),
) {
    let mut text = 0;
    let mut from = 0;
    while let Some(found) = memchr(ESC, &line[from..]) {
        let at = from + found;
        match sequence(&line[at..]) {
            Ok((piece, len)) => {
                if text < at {
                    each(Piece::Text(&line[text..at]));
                }
                each(piece);
                from = at + len;
                text = from;
            }
            Err(_) => from = at + 1,
        }
    }
    if text < line.len() {
        each(Piece::Text(&line[text..]));
    }
}

/// Whether `head`, the start of an input, has an SGR or OSC sequence: text
/// another program coloured or linked for a terminal. A head with a NUL byte
/// is binary data, whatever it holds.
#[must_use]
pub fn has_escapes(head: &[u8]) -> bool {
    pieces(head).any(|piece| matches!(piece, Piece::Sgr(_) | Piece::Osc(_)))
        && memchr(0, head).is_none()
}

/// Where an escape sequence that the end of `bytes` cuts short starts, when
/// one does: from that ESC on, `bytes` is the start of a sequence, within the
/// bounds it is read to, that more bytes could still complete. Text another
/// program writes as it goes can be shown as it comes up to there, and the
/// rest once more of it comes: every sequence before it is complete or broken
/// already, whatever follows.
#[must_use]
pub fn cut_short(bytes: &[u8]) -> Option<usize> {
    // No sequence read is longer than an ESC, an opener, a string's text and
    // the ESC of its terminator.
    let mut from = bytes.len().saturating_sub(MAX_STRING + 3);
    while let Some(found) = memchr(ESC, &bytes[from..]) {
        let at = from + found;
        if matches!(sequence(&bytes[at..]), Err(Unfinished::Cut)) {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

/// Why an ESC starts no sequence (yet).
enum Unfinished {
    /// The bytes ended before its end, within its bounds: more could complete
    /// it.
    Cut,
    /// A byte no such sequence holds, or more than its bounds before its end:
    /// it never will.
    Broken,
}

/// [`Unfinished::Cut`] when `len` bytes of a part read up to `bound` came
/// without its end, else [`Unfinished::Broken`].
fn unfinished(len: usize, bound: usize) -> Unfinished {
    if len <= bound {
        Unfinished::Cut
    } else {
        Unfinished::Broken
    }
}

/// The sequence `bytes`, which starts with ESC, starts with, and its length;
/// or why the ESC starts none.
fn sequence(bytes: &[u8]) -> Result<(Piece<'_>, usize), Unfinished> {
    let Some(&opener) = bytes.get(1) else {
        return Err(Unfinished::Cut);
    };
    match opener {
        b'[' => csi(bytes),
        b']' => {
            let (text, len) = control_string(bytes, true)?;
            Ok((Piece::Osc(text), len))
        }
        // A device control string, a string, a privacy message, an
        // application command.
        b'P' | b'X' | b'^' | b'_' => {
            let (_, len) = control_string(bytes, false)?;
            Ok((Piece::Other(&bytes[..len]), len))
        }
        0x20..=0x7e => escape(bytes),
        _ => Err(Unfinished::Broken),
    }
}

/// A CSI: `ESC [`, parameter bytes (0x30–0x3F), intermediate bytes
/// (0x20–0x2F) and a final byte (0x40–0x7E). It is SGR when the final byte is
/// `m` and the parameters are only digits, `;` and `:`, so no private marker
/// such as `?` or `>`.
fn csi(bytes: &[u8]) -> Result<(Piece<'_>, usize), Unfinished> {
    let body = &bytes[2..];
    let window = &body[..body.len().min(MAX_SEQUENCE + 1)];
    let params = window
        .iter()
        .position(|b| !(0x30..=0x3f).contains(b))
        .unwrap_or(window.len());
    let end = window[params..]
        .iter()
        .position(|b| !(0x20..=0x2f).contains(b))
        .map_or(window.len(), |n| params + n);
    // Past the window: too long, or the line ended first.
    let Some(&last) = window.get(end) else {
        return Err(unfinished(body.len(), MAX_SEQUENCE));
    };
    if !(0x40..=0x7e).contains(&last) {
        return Err(Unfinished::Broken);
    }
    let len = 2 + end + 1;
    let params = &body[..params];
    let sgr = last == b'm'
        && end == params.len()
        && params
            .iter()
            .all(|&b| b.is_ascii_digit() || b == b';' || b == b':');
    let piece = if sgr {
        Piece::Sgr(params)
    } else {
        Piece::Other(&bytes[..len])
    };
    Ok((piece, len))
}

/// An OSC (`osc`) or another control string: ESC, its opening byte, text
/// without control characters, then `ESC \` or (ending an OSC) BEL. The text
/// and the whole length.
fn control_string(
    bytes: &[u8],
    osc: bool,
) -> Result<(&[u8], usize), Unfinished> {
    let body = &bytes[2..];
    let window = &body[..body.len().min(MAX_STRING + 1)];
    let Some(end) = window.iter().position(|&b| b < 0x20) else {
        return Err(unfinished(body.len(), MAX_STRING));
    };
    let text = &body[..end];
    match (window[end], body.get(end + 1)) {
        (BEL, _) if osc => Ok((text, 2 + end + 1)),
        (ESC, Some(b'\\')) => Ok((text, 2 + end + 2)),
        (ESC, None) => Err(Unfinished::Cut),
        _ => Err(Unfinished::Broken),
    }
}

/// A short escape: ESC, intermediate bytes (0x20–0x2F) and a final byte
/// (0x30–0x7E), such as `ESC ( B` or `ESC 7`.
fn escape(bytes: &[u8]) -> Result<(Piece<'_>, usize), Unfinished> {
    let body = &bytes[1..];
    let window = &body[..body.len().min(MAX_SEQUENCE + 1)];
    let Some(end) = window.iter().position(|b| !(0x20..=0x2f).contains(b))
    else {
        return Err(unfinished(body.len(), MAX_SEQUENCE));
    };
    if !(0x30..=0x7e).contains(&window[end]) {
        return Err(Unfinished::Broken);
    }
    let len = 1 + end + 1;
    Ok((Piece::Other(&bytes[..len]), len))
}
