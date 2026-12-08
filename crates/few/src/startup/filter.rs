//! What few prints to a terminal itself: `-F` printing what fits on one
//! screen, `-F -X` printing piped output as it comes, and the rest of a line
//! it cut that emulated `-X` prints on quitting. Bytes go out as few shows
//! them, so nothing another program wrote acts on the terminal (a title, the
//! clipboard, the screen erased):
//!
//! - With other programs' colours shown, their SGR sequences pass, and so do
//!   their links (OSC 8), as few's own view keeps them (and less `-R`):
//!   each link's target with every byte that isn't printable ASCII written
//!   `%XX`, the link closed before each line feed and opened again after
//!   it, and closed where nothing more comes, so the shell's prompt is never
//!   part of one. Every other escape sequence is left out, as few's view
//!   leaves it out. Without them (`-r`, `--format text`, `-l`), every ESC
//!   shows as `^[`, as few's view shows it then.
//! - Control characters, invalid UTF-8, C1 code points and an ESC that
//!   starts no sequence show as few shows them (`^A`, `<FF>`, `<U+0085>`,
//!   `^[`), in reverse video, which few's own SGR sequences turn on and
//!   off around each.
//! - A line feed, a tab, a backspace (an overstrike shows its last letter)
//!   and a carriage return ending a line pass.
//!
//! Output comes in pieces: the end of what came is held back while more
//! bytes could change how it shows (an escape sequence or a character cut
//! short, a carriage return that a line feed may follow), until they come or
//! [`Filtered::finish`] says none will.

use std::io::{self, Write};

use few_fmt_text::ansi::{self, Hyperlink, Piece, Sgr};
use few_fmt_text::walk_bytes;
use few_term::{LINK_CLOSE, link_open};
use ratatui_core::style::Modifier;

/// A writer to a terminal that puts out what is written through it as few
/// shows it (see the module's documentation).
pub(super) struct Filtered<W> {
    out: W,
    /// Whether other programs' colours show: their SGR sequences pass.
    colours: bool,
    /// The look the SGR sequences that passed set: a marker stands out from
    /// it.
    look: Sgr,
    /// The target of the link the text is in, as the program wrote it.
    link: Option<Vec<u8>>,
    /// Whether that link is open on the terminal now.
    link_open: bool,
    /// The end of what came, which more bytes could change.
    held: Vec<u8>,
    /// What one write puts out (scratch).
    shown: Vec<u8>,
}

impl<W: Write> Filtered<W> {
    /// Puts out to `out`, other programs' colours shown or not (`colours`).
    pub(super) fn new(out: W, colours: bool) -> Filtered<W> {
        Filtered {
            out,
            colours,
            look: Sgr::default(),
            link: None,
            link_open: false,
            held: Vec::new(),
            shown: Vec::new(),
        }
    }

    /// Goes on after bytes whose SGR sequences set `look`, and that left
    /// open the link to `link`, if any (see [`Filtered::end_link`]).
    pub(super) fn after(
        mut self,
        look: Sgr,
        link: Option<Vec<u8>>,
    ) -> Filtered<W> {
        self.look = look;
        self.link = link;
        self
    }

    /// Closes the link the text is in on the terminal, if it is open there,
    /// keeping its target: nothing written while few waits for more lands
    /// in it, and the next text that shows opens it again.
    pub(super) fn pause_link(&mut self) -> io::Result<()> {
        self.shown.clear();
        self.close_on_terminal();
        self.out.write_all(&self.shown)
    }

    /// Closes the link the text is in on the terminal, if it is open there,
    /// for what few writes next; returns its target, which
    /// [`Filtered::after`] takes to go on in it.
    pub(super) fn end_link(&mut self) -> io::Result<Option<Vec<u8>>> {
        self.pause_link()?;
        Ok(self.link.take())
    }

    /// Whether other programs' colours show.
    pub(super) fn shows_colours(&self) -> bool {
        self.colours
    }

    /// The look the SGR sequences that passed set so far.
    pub(super) fn look(&self) -> Sgr {
        self.look
    }

    /// How many bytes at the end of what came are held back.
    pub(super) fn held(&self) -> usize {
        self.held.len()
    }

    /// Where it puts out.
    pub(super) fn get_ref(&self) -> &W {
        &self.out
    }

    /// Where it puts out.
    pub(super) fn get_mut(&mut self) -> &mut W {
        &mut self.out
    }

    /// Where it puts out, what is held back dropped.
    #[cfg(test)]
    pub(super) fn into_inner(self) -> W {
        self.out
    }

    /// Nothing more comes: what is held back is put out as it shows now (a
    /// sequence cut short there is none), and a link left open is closed.
    pub(super) fn finish(&mut self) -> io::Result<()> {
        let held = std::mem::take(&mut self.held);
        self.shown.clear();
        self.show(&held);
        self.close_on_terminal();
        self.out.write_all(&self.shown)
    }

    /// How much of `data`, the end of what came, shows as it will whatever
    /// comes after it.
    fn settled(&self, data: &[u8]) -> usize {
        let mut end = data.len();
        if self.colours
            && let Some(at) = ansi::cut_short(data)
        {
            end = at;
        }
        end -= cut_character(&data[..end]);
        if data[..end].ends_with(b"\r") {
            end -= 1;
        }
        end
    }

    /// Adds `bytes` to what is put out as they show.
    fn show(&mut self, bytes: &[u8]) {
        if !self.colours {
            self.text(bytes);
            return;
        }
        let mut pieces = ansi::pieces(bytes);
        let mut from = 0;
        while let Some(piece) = pieces.next() {
            let to = pieces.offset();
            match piece {
                Piece::Sgr(params) => {
                    self.shown.extend_from_slice(&bytes[from..to]);
                    ansi::apply(params, &mut self.look);
                }
                Piece::Osc(osc) => match ansi::hyperlink(osc) {
                    Some(Hyperlink::Open(target)) => self.open(target),
                    Some(Hyperlink::Close) => self.close(),
                    // Shown as nothing, as few's view shows it.
                    None => {}
                },
                // Shown as nothing, as few's view shows them.
                Piece::Other(_) => {}
                Piece::Text(text) => self.text(text),
            }
            from = to;
        }
    }

    /// The text after this is in a link to `target`, opened on the terminal
    /// before the text that shows.
    fn open(&mut self, target: &[u8]) {
        self.close();
        self.link = Some(target.to_vec());
    }

    /// The text after this is in no link.
    fn close(&mut self) {
        self.close_on_terminal();
        self.link = None;
    }

    /// Ends the link on the terminal, if it is open there.
    fn close_on_terminal(&mut self) {
        if std::mem::take(&mut self.link_open) {
            self.shown.extend_from_slice(LINK_CLOSE);
        }
    }

    /// Before a line feed (`line_feed`) the link ends on the terminal; before
    /// anything else that shows, the link the text is in is open there, its
    /// target written safely (see [`few_term::link_open`]).
    fn link_before(&mut self, line_feed: bool) {
        if line_feed {
            self.close_on_terminal();
        } else if let Some(target) =
            self.link.as_deref().filter(|_| !self.link_open)
        {
            link_open(target, &mut self.shown);
            self.link_open = true;
        }
    }

    /// Adds `text`, no escape sequence, as plain text shows it.
    fn text(&mut self, text: &[u8]) {
        let mut return_before = false;
        walk_bytes(text, |piece, is_marker, bytes| {
            // What a carriage return shows depends on what follows it.
            if bytes != b"\r" {
                self.link_before(bytes == b"\n");
            }
            if std::mem::take(&mut return_before) {
                if bytes == b"\n" {
                    self.shown.extend_from_slice(b"\r");
                } else {
                    // Another carriage return opens no link itself.
                    self.link_before(false);
                    self.marker("^M");
                }
            }
            match bytes {
                _ if !is_marker => self.shown.extend_from_slice(bytes),
                b"\n" | b"\x08" => self.shown.extend_from_slice(bytes),
                b"\r" => return_before = true,
                _ => self.marker(piece),
            }
        });
        // A carriage return the text ends with: an escape sequence comes
        // next, or nothing does (one at the end of what came is held back).
        if return_before {
            self.link_before(false);
            self.marker("^M");
        }
    }

    /// Adds `marker` in reverse video, against the look around it.
    fn marker(&mut self, marker: &str) {
        let reversed = ansi::style_of(&self.look)
            .add_modifier
            .contains(Modifier::REVERSED);
        let (on, off): (&[u8], &[u8]) = if reversed {
            (b"\x1b[27m", b"\x1b[7m")
        } else {
            (b"\x1b[7m", b"\x1b[27m")
        };
        self.shown.extend_from_slice(on);
        self.shown.extend_from_slice(marker.as_bytes());
        self.shown.extend_from_slice(off);
    }
}

impl<W: Write> Write for Filtered<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.shown.clear();
        if self.held.is_empty() {
            let settled = self.settled(buf);
            self.show(&buf[..settled]);
            self.held.extend_from_slice(&buf[settled..]);
        } else {
            let mut data = std::mem::take(&mut self.held);
            data.extend_from_slice(buf);
            let settled = self.settled(&data);
            self.show(&data[..settled]);
            data.drain(..settled);
            self.held = data;
        }
        self.out.write_all(&self.shown)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// How many bytes at the end of `bytes` start a UTF-8 character that more
/// bytes could complete.
fn cut_character(bytes: &[u8]) -> usize {
    // A character takes at most four bytes: one cut short starts among the
    // last three.
    let tail = &bytes[bytes.len().saturating_sub(3)..];
    let Some(lead) = tail.iter().rposition(|&b| b & 0xc0 != 0x80) else {
        return 0;
    };
    match std::str::from_utf8(&tail[lead..]) {
        Err(e) if e.valid_up_to() == 0 && e.error_len().is_none() => {
            tail.len() - lead
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use proptest::prelude::*;

    use super::*;

    /// What writing `bytes` at once through a filter, colours shown or not,
    /// puts out.
    fn shown(bytes: &[u8], colours: bool) -> Vec<u8> {
        let mut filter = Filtered::new(Vec::new(), colours);
        filter.write_all(bytes).unwrap();
        filter.finish().unwrap();
        filter.into_inner()
    }

    /// `text` in reverse video, as a marker shows.
    fn marker(text: &str) -> String {
        format!("\x1b[7m{text}\x1b[27m")
    }

    #[test]
    fn what_reaches_the_terminal_is_what_few_shows() {
        let r = marker;
        // (bytes, what is put out with colours shown, and without)
        let rows: Vec<(&[u8], String, String)> = vec![
            // Colours pass; without them, their codes show as few shows
            // them.
            (
                b"\x1b[31mred\x1b[0m\n",
                "\x1b[31mred\x1b[0m\n".into(),
                format!("{}[31mred{}[0m\n", r("^["), r("^[")),
            ),
            // A title, a clipboard write, a screen erased and the cursor
            // moved: left out, as few's own view leaves them out.
            (
                b"hello \x1b]0;EVIL\x07 \x1b[2J\x1b[Hspoof \
                  \x1b]52;c;ZXZpbA==\x07 end\n",
                "hello  spoof  end\n".into(),
                format!(
                    "hello {e}]0;EVIL{g} {e}[2J{e}[Hspoof {e}]52;c;ZXZpbA=\
                     ={g} end\n",
                    e = r("^["),
                    g = r("^G")
                ),
            ),
            // So is a device control string.
            (
                b"a \x1bPq#0\x1b\\.",
                "a .".into(),
                format!("a {e}Pq#0{e}\\.", e = r("^[")),
            ),
            // A link passes, as few's view keeps it: its target with
            // every byte that isn't printable ASCII written %XX, without the
            // program's id, ended the one way; one left open closes at the
            // end.
            (
                b"\x1b]8;id=7;http://x/\xc3\xa9 \x7f\x9c\x07link\x1b]8;;\x07 \
                  \x1b]8;;http://y\x1b\\.",
                "\x1b]8;;http://x/%C3%A9%20%7F%9C\x1b\\link\x1b]8;;\x1b\\ \
                 \x1b]8;;http://y\x1b\\.\x1b]8;;\x1b\\"
                    .into(),
                format!(
                    "{e}]8;id=7;http://x/\u{e9} {}{}{g}link{e}]8;;{g} {e}]8;;\
                     http://y{e}\\.",
                    r("^?"),
                    r("<9C>"),
                    e = r("^["),
                    g = r("^G")
                ),
            ),
            // A link goes on across a line feed, closed before it and opened
            // again for what shows after it: carriage returns shown too.
            (
                b"\x1b]8;;http://x\x1b\\a\n\r\rb\x1b]8;;\x1b\\",
                format!(
                    "\x1b]8;;http://x\x1b\\a\x1b]8;;\x1b\\\n\
                     \x1b]8;;http://x\x1b\\{m}{m}b\x1b]8;;\x1b\\",
                    m = r("^M")
                ),
                format!(
                    "{e}]8;;http://x{e}\\a\n{m}{m}b{e}]8;;{e}\\",
                    e = r("^["),
                    m = r("^M")
                ),
            ),
            // Control characters, invalid UTF-8 and C1 code points as few
            // shows them, either way.
            (
                b"a\x01b\x7fc\xffd\xc2\x85e\x00\n",
                format!(
                    "a{}b{}c{}d{}e{}\n",
                    r("^A"),
                    r("^?"),
                    r("<FF>"),
                    r("<U+0085>"),
                    r("^@")
                ),
                format!(
                    "a{}b{}c{}d{}e{}\n",
                    r("^A"),
                    r("^?"),
                    r("<FF>"),
                    r("<U+0085>"),
                    r("^@")
                ),
            ),
            // An ESC that starts no sequence, also one left at the end.
            (
                b"x\x1b\x01y\x1b",
                format!("x{}{}y{}", r("^["), r("^A"), r("^[")),
                format!("x{}{}y{}", r("^["), r("^A"), r("^[")),
            ),
            // A line feed, a tab, a backspace and a carriage return ending a
            // line pass; a carriage return anywhere else shows.
            (
                b"l\rm\r\nn\x08o\tp\r",
                format!("l{}m\r\nn\x08o\tp{}", r("^M"), r("^M")),
                format!("l{}m\r\nn\x08o\tp{}", r("^M"), r("^M")),
            ),
            // In reverse video, a marker stands out the other way, and the
            // text after it is reversed again.
            (
                b"\x1b[1;7mon\x01off\x1b[m\x01",
                format!("\x1b[1;7mon\x1b[27m^A\x1b[7moff\x1b[m{}", r("^A")),
                format!(
                    "{e}[1;7mon{}off{e}[m{}",
                    r("^A"),
                    r("^A"),
                    e = r("^[")
                ),
            ),
        ];
        for (bytes, with, without) in rows {
            let ctx = String::from_utf8_lossy(bytes);
            assert_eq!(
                String::from_utf8_lossy(&shown(bytes, true)),
                with,
                "{ctx:?}"
            );
            assert_eq!(
                String::from_utf8_lossy(&shown(bytes, false)),
                without,
                "{ctx:?}"
            );
        }
    }

    /// Bytes like other programs' output: escape sequences whole, cut short
    /// or in pieces, controls, invalid UTF-8, line ends and text.
    fn output() -> impl Strategy<Value = Vec<u8>> {
        let fragments = prop::sample::select(vec![
            "\x1b[31m",
            "\x1b[1;7m",
            "\x1b[m",
            "\x1b[38;5;200m",
            "\x1b[K",
            "\x1b[2J",
            "\x1b]8;;http://x\x1b\\",
            "\x1b]8;id=a;http://\u{e9} y\x07",
            "\x1b]8;;\x1b\\",
            "\x1b]0;t\x07",
            "\x1b]52;c;eA==\x07",
            "\x1b(B",
            "\x1b",
            "\x1bP",
            "\x1b\\",
            "\x1b(",
            "[",
            "]",
            ";",
            "m",
            "\x07",
            "\\",
            "0",
            "31",
            "word ",
            "\u{e9}",
            "\u{85}",
            "\t",
            "\r",
            "\n",
            "\r\n",
            "\x08",
            "\x7f",
            "\x00",
        ])
        .prop_map(|s| s.as_bytes().to_vec());
        let fragment = prop_oneof![
            4 => fragments,
            1 => any::<u8>().prop_map(|b| vec![b]),
        ];
        prop::collection::vec(fragment, 0..80).prop_map(|f| f.concat())
    }

    proptest! {
        /// However what comes is split into writes, the same is put out.
        #[test]
        fn what_is_put_out_does_not_depend_on_how_it_comes(
            bytes in output(),
            cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..8),
            colours: bool,
        ) {
            let mut at: Vec<usize> =
                cuts.iter().map(|i| i.index(bytes.len() + 1)).collect();
            at.sort_unstable();
            let mut filter = Filtered::new(Vec::new(), colours);
            let mut from = 0;
            for to in at.into_iter().chain([bytes.len()]) {
                filter.write_all(&bytes[from..to]).unwrap();
                from = to;
            }
            filter.finish().unwrap();
            prop_assert_eq!(filter.into_inner(), shown(&bytes, colours));
        }

    }
}
