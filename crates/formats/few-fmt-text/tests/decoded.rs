//! Lines in other encodings, decoded for the styler that shows them: their
//! text is the text the encoding holds, a byte it can't read shows as its
//! marker, and places in the bytes and in the text shown map to each other.
//! Lines are made of pieces whose display is known: text (made-up words,
//! encoded by encoding_rs), control characters, the malformed bytes whose
//! outcome the WHATWG decoders fix, escape sequences and overstrikes; in
//! ISO-2022-JP also its own escapes, one right after another or left
//! unfinished, which it reads as malformed.

use encoding_rs::{
    BIG5, EUC_JP, EUC_KR, Encoding, GB18030, GBK, ISO_2022_JP, KOI8_R,
    SHIFT_JIS, UTF_16BE, UTF_16LE, WINDOWS_1251, WINDOWS_1253,
};
use few_doc::{StyledLine, Styler, check_walk_display};
use few_fmt_man::ManStyler;
use few_fmt_text::{AnsiStyler, Decoded, MARKER_STYLE, PlainStyler};
use proptest::prelude::*;
use proptest::strategy::BoxedStrategy;
use ratatui_core::style::{Color, Style};

/// An encoding, characters it holds, and bytes it reads as malformed, if it
/// has such bytes the WHATWG decoder reads as malformed whatever comes after
/// them (with what follows them, here a space, that reads as itself).
struct Case {
    encoding: &'static Encoding,
    alphabet: &'static str,
    malformed: Option<(&'static [u8], &'static str)>,
}

const CASES: [Case; 12] = [
    Case {
        encoding: WINDOWS_1251,
        alphabet: "Паром медленно пересекал реку ёЁ",
        malformed: None,
    },
    Case {
        encoding: WINDOWS_1253,
        alphabet: "Το πλοίο διέσχιζε αργά το ποτάμι Ά",
        malformed: Some((b"\xAA", "<AA>")),
    },
    Case {
        encoding: KOI8_R,
        alphabet: "Старый лодочник молча курил ёЁ",
        malformed: None,
    },
    Case {
        encoding: SHIFT_JIS,
        alphabet: "夕暮れの川を渡し船が進むｱｲｳ",
        malformed: Some((b"\x81 ", "<81> ")),
    },
    Case {
        encoding: EUC_JP,
        alphabet: "夕暮れの川を渡し船が進む",
        malformed: Some((b"\xFF", "<FF>")),
    },
    Case {
        encoding: GB18030,
        alphabet: "黄昏时渡船慢慢过河é😀",
        malformed: Some((b"\xFF", "<FF>")),
    },
    Case {
        encoding: GBK,
        alphabet: "黄昏时渡船慢慢过河",
        malformed: Some((b"\x81 ", "<81> ")),
    },
    Case {
        encoding: BIG5,
        alphabet: "黃昏時渡船慢慢過河",
        malformed: Some((b"\x81 ", "<81> ")),
    },
    Case {
        encoding: EUC_KR,
        alphabet: "해질녘 나룻배가 강을 건넌다",
        malformed: Some((b"\x81 ", "<81> ")),
    },
    Case {
        encoding: ISO_2022_JP,
        alphabet: "夕暮れの川を渡し船が進む",
        malformed: Some((b"\xA4", "<A4>")),
    },
    Case {
        encoding: UTF_16LE,
        alphabet: "Паром夕暮れé😀",
        malformed: Some((b"\x3D\xD8", "<3D><D8>")),
    },
    Case {
        encoding: UTF_16BE,
        alphabet: "Паром夕暮れé😀",
        malformed: Some((b"\xD8\x3D", "<D8><3D>")),
    },
];

/// `text` in `encoding`, which holds every character of it.
fn encoded(encoding: &'static Encoding, text: &str) -> Vec<u8> {
    let units = |big_endian: bool| {
        text.encode_utf16()
            .flat_map(|u| {
                if big_endian {
                    u.to_be_bytes()
                } else {
                    u.to_le_bytes()
                }
            })
            .collect()
    };
    if encoding == UTF_16LE {
        units(false)
    } else if encoding == UTF_16BE {
        units(true)
    } else {
        let (bytes, _, unmappable) = encoding.encode(text);
        assert!(!unmappable, "{} holds {text:?}", encoding.name());
        bytes.into_owned()
    }
}

/// A piece of a line.
#[derive(Clone, Debug)]
enum Piece {
    /// Characters of the case's alphabet.
    Text(String),
    /// A C0 control character (not a tab, a line feed, an escape, or
    /// ISO-2022-JP's shifts).
    Control(u8),
    /// The case's malformed bytes.
    Malformed,
    /// A colour, as SGR sets it.
    Sgr,
    /// Text linked by OSC 8.
    Link,
    /// A character struck over itself or underlined, as a manual page does
    /// it.
    Overstrike(char, bool),
    /// `x`, ISO-2022-JP's escapes ([`SWITCHES`]) one right after another and
    /// one back to ASCII, then `y`: an escape another follows at once
    /// switches nothing and is read as malformed.
    Switches(Vec<usize>),
    /// An ESC that starts none of ISO-2022-JP's escapes, perhaps with the `$`
    /// or `(` that would go on with one: the ESC is malformed, what follows
    /// it reads as itself.
    Unfinished(&'static [u8]),
    /// One of ISO-2022-JP's escapes ([`SWITCHES`]), a line of its own: it
    /// shows nothing.
    Alone(usize),
}

/// The escapes that switch ISO-2022-JP's mode: to ASCII, to JIS-Roman, to its
/// two-byte mode (the two of them).
const SWITCHES: [&[u8]; 4] = [b"\x1b(B", b"\x1b(J", b"\x1b$@", b"\x1b$B"];

impl Piece {
    /// The piece as written, before encoding.
    fn written(&self) -> String {
        match self {
            Piece::Text(text) => text.clone(),
            Piece::Control(c) => char::from(*c).to_string(),
            Piece::Malformed
            | Piece::Switches(_)
            | Piece::Unfinished(_)
            | Piece::Alone(_) => String::new(),
            Piece::Sgr => "\u{1b}[1;31m".to_owned(),
            Piece::Link => {
                "\u{1b}]8;;http://example.net/x\u{1b}\\link\u{1b}]8;;\u{1b}\\"
                    .to_owned()
            }
            Piece::Overstrike(c, false) => format!("{c}\u{8}{c}"),
            Piece::Overstrike(c, true) => format!("_\u{8}{c}"),
        }
    }

    /// The piece's bytes in `case`'s encoding.
    fn bytes(&self, case: &Case) -> Vec<u8> {
        match self {
            Piece::Malformed => case
                .malformed
                .expect("the case has malformed bytes")
                .0
                .to_vec(),
            Piece::Switches(switches) => {
                let escapes = switches.iter().map(|&i| SWITCHES[i]);
                [&b"x"[..]]
                    .into_iter()
                    .chain(escapes)
                    .chain([&b"\x1b(By"[..]])
                    .flatten()
                    .copied()
                    .collect()
            }
            Piece::Unfinished(escape) => escape.to_vec(),
            Piece::Alone(i) => SWITCHES[*i].to_vec(),
            // ISO-2022-JP can't encode an ESC: escape sequences go into it as
            // they are.
            Piece::Sgr | Piece::Link if case.encoding == ISO_2022_JP => {
                self.written().into_bytes()
            }
            _ => encoded(case.encoding, &self.written()),
        }
    }

    /// What plain text shows of it, each part with its style.
    fn shown(&self, case: &Case, each: &mut dyn FnMut(&str, Style)) {
        match self {
            Piece::Switches(switches) => {
                each("x", Style::new());
                for byte in switches.iter().flat_map(|&i| SWITCHES[i]) {
                    each(&format!("<{byte:02X}>"), MARKER_STYLE);
                }
                each("y", Style::new());
                return;
            }
            Piece::Alone(_) => return,
            Piece::Unfinished(escape) => {
                each("<1B>", MARKER_STYLE);
                let rest = std::str::from_utf8(&escape[1..]).unwrap();
                if !rest.is_empty() {
                    each(rest, Style::new());
                }
                return;
            }
            _ => {}
        }
        if let Piece::Malformed = self {
            let (_, shown) =
                case.malformed.expect("the case has malformed bytes");
            // A space after the malformed bytes reads as itself.
            let (markers, space) = shown
                .strip_suffix(' ')
                .map_or((shown, false), |m| (m, true));
            for marker in markers.split_inclusive('>') {
                each(marker, MARKER_STYLE);
            }
            if space {
                each(" ", Style::new());
            }
            return;
        }
        for c in self.written().chars() {
            if c == '\u{1b}' && case.encoding == ISO_2022_JP {
                // An ESC that starts none of ISO-2022-JP's escapes.
                each("<1B>", MARKER_STYLE);
            } else if c.is_control() && c != '\t' {
                let caret = char::from(c as u8 ^ 0x40);
                each(&format!("^{caret}"), MARKER_STYLE);
            } else {
                each(c.encode_utf8(&mut [0; 4]), Style::new());
            }
        }
    }
}

/// `pieces` with text next to text written as one: ISO-2022-JP reads an
/// escape right after another as malformed, so its encoder writes a run of
/// text with as few as it can.
fn joined(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match (out.last_mut(), piece) {
            (Some(Piece::Text(before)), Piece::Text(text)) => {
                before.push_str(&text)
            }
            (_, piece) => out.push(piece),
        }
    }
    out
}

fn piece(case: usize) -> BoxedStrategy<Piece> {
    let alphabet: Vec<char> =
        CASES[case].alphabet.chars().chain('a'..='e').collect();
    let text = prop::collection::vec(prop::sample::select(alphabet), 1..8)
        .prop_map(|chars| Piece::Text(chars.into_iter().collect()));
    let controls: Vec<u8> = (0..0x20)
        .filter(|c| ![b'\t', b'\n', 0x0E, 0x0F, 0x1B].contains(c))
        .collect();
    let control = prop::sample::select(controls).prop_map(Piece::Control);
    let overstrike =
        (prop::sample::select(vec!['a', 'b', 'x']), any::<bool>())
            .prop_map(|(c, under)| Piece::Overstrike(c, under));
    let malformed = u32::from(CASES[case].malformed.is_some());
    let switches = prop::collection::vec(0..SWITCHES.len(), 0..4)
        .prop_map(Piece::Switches);
    let unfinished =
        prop::sample::select(vec![&b"\x1b"[..], b"\x1b$", b"\x1b("])
            .prop_map(Piece::Unfinished);
    let jis = u32::from(CASES[case].encoding == ISO_2022_JP);
    prop_oneof![
        6 => text,
        2 => control,
        2 * malformed => Just(Piece::Malformed),
        1 => Just(Piece::Sgr),
        1 => Just(Piece::Link),
        1 => overstrike,
        2 * jis => switches,
        2 * jis => unfinished,
    ]
    .boxed()
}

proptest! {
    #[test]
    fn decoded_lines_show_and_map_as_their_text(
        (case, pieces) in (0..CASES.len()).prop_flat_map(|case| {
            let jis = u32::from(CASES[case].encoding == ISO_2022_JP);
            let alone =
                (0..SWITCHES.len()).prop_map(|i| vec![Piece::Alone(i)]);
            let pieces = prop_oneof![
                12 => prop::collection::vec(piece(case), 0..12),
                jis => alone,
            ];
            (Just(case), pieces)
        }),
    ) {
        let case = &CASES[case];
        let pieces = joined(pieces);
        let line: Vec<u8> =
            pieces.iter().flat_map(|p| p.bytes(case)).collect();
        let mut expected = StyledLine::default();
        for p in &pieces {
            p.shown(case, &mut |text, style| expected.push(text, style));
        }

        let plain = Decoded::new(PlainStyler, case.encoding);
        let mut text = String::new();
        plain.plain_text(&line, &mut text);
        prop_assert_eq!(&text, expected.text(), "{}", case.encoding.name());
        let mut styled = StyledLine::default();
        plain.style(&line, &mut plain.initial(), &mut styled);
        prop_assert_eq!(&styled, &expected, "{}", case.encoding.name());

        let walks = [
            check_walk_display(&plain, &line),
            check_walk_display(
                &Decoded::new(AnsiStyler, case.encoding),
                &line,
            ),
            check_walk_display(
                &Decoded::new(ManStyler, case.encoding),
                &line,
            ),
        ];
        for walk in walks {
            prop_assert_eq!(
                walk,
                Ok(()),
                "{}: {:?}",
                case.encoding.name(),
                line
            );
        }

        // A colour opened on one line shows on the next, after the styler
        // went over the first (ISO-2022-JP reads ESC as its own).
        if case.encoding != ISO_2022_JP {
            let words: String = case.alphabet.chars().take(5).collect();
            let first = format!("{words}\u{1b}[31m");
            let ansi = Decoded::new(AnsiStyler, case.encoding);
            let mut state = ansi.initial();
            ansi.advance(&encoded(case.encoding, &first), &mut state);
            let mut second = StyledLine::default();
            ansi.style(
                &encoded(case.encoding, &words),
                &mut state,
                &mut second,
            );
            prop_assert_eq!(second.text(), words.as_str());
            prop_assert!(
                second
                    .spans()
                    .iter()
                    .all(|span| span.style.fg == Some(Color::Red)),
                "{}: {:?}",
                case.encoding.name(),
                second.spans()
            );
        }
    }
}
