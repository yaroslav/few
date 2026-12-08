use super::*;
use proptest::prelude::*;

/// Everything `b` decodes to, with any pending input flushed at the end.
fn dec(b: &[u8]) -> Vec<Input> {
    let mut d = Decoder::new();
    let mut o = vec![];
    d.feed(b, &mut o);
    d.flush_pending(&mut o);
    o
}

fn key(k: KeyEvent) -> Input {
    Input::Key(k)
}

fn reply(r: Reply) -> Input {
    Input::Reply(r)
}

fn wheel(m: MouseEvent) -> Input {
    Input::Mouse(m)
}

fn esc_seq(s: &str) -> Vec<u8> {
    let mut v = vec![0x1b];
    v.extend_from_slice(s.as_bytes());
    v
}

const fn mods(shift: bool, alt: bool, ctrl: bool) -> Mods {
    Mods { shift, alt, ctrl }
}

/// The xterm modifier parameter and the modifiers it stands for.
const XTERM_MODS: [(u32, Mods); 8] = [
    (1, mods(false, false, false)),
    (2, mods(true, false, false)),
    (3, mods(false, true, false)),
    (4, mods(true, true, false)),
    (5, mods(false, false, true)),
    (6, mods(true, false, true)),
    (7, mods(false, true, true)),
    (8, mods(true, true, true)),
];

/// `(final byte, key)` for the CSI/SS3 cursor group.
const CURSOR_KEYS: [(char, KeyCode); 6] = [
    ('A', KeyCode::Up),
    ('B', KeyCode::Down),
    ('C', KeyCode::Right),
    ('D', KeyCode::Left),
    ('H', KeyCode::Home),
    ('F', KeyCode::End),
];

const TILDE_KEYS: [(u32, KeyCode); 9] = [
    (1, KeyCode::Home),
    (2, KeyCode::Insert),
    (3, KeyCode::Delete),
    (4, KeyCode::End),
    (5, KeyCode::PageUp),
    (6, KeyCode::PageDown),
    (11, KeyCode::F(1)),
    (17, KeyCode::F(6)),
    (24, KeyCode::F(12)),
];

/// Every known key encoding with the key it must decode to.
fn key_table() -> Vec<(Vec<u8>, KeyEvent)> {
    let ev = |code, mods| KeyEvent { code, mods };
    let mut t: Vec<(Vec<u8>, KeyEvent)> = vec![];
    // Cursor keys: SS3, plain CSI, and CSI 1;m with every modifier.
    for (f, code) in CURSOR_KEYS {
        t.push((esc_seq(&format!("O{f}")), KeyEvent::plain(code)));
        for (m, mods) in XTERM_MODS {
            let s = if m == 1 {
                format!("[{f}")
            } else {
                format!("[1;{m}{f}")
            };
            t.push((esc_seq(&s), ev(code, mods)));
        }
        t.push((esc_seq(&format!("[1;1{f}")), KeyEvent::plain(code)));
    }
    // F1-F4: SS3, and CSI 1;m with modifiers (except F3, whose CSI form
    // collides with cursor position reports).
    for (f, code) in [
        ('P', KeyCode::F(1)),
        ('Q', KeyCode::F(2)),
        ('R', KeyCode::F(3)),
        ('S', KeyCode::F(4)),
    ] {
        t.push((esc_seq(&format!("O{f}")), KeyEvent::plain(code)));
        if f != 'R' {
            for (m, mods) in &XTERM_MODS[1..] {
                t.push((esc_seq(&format!("[1;{m}{f}")), ev(code, *mods)));
            }
        }
    }
    for (n, code) in TILDE_KEYS {
        for (m, mods) in XTERM_MODS {
            let s = if m == 1 {
                format!("[{n}~")
            } else {
                format!("[{n};{m}~")
            };
            t.push((esc_seq(&s), ev(code, mods)));
        }
    }
    // Kitty keys that have a code of their own.
    for (n, code) in [
        (27, KeyCode::Esc),
        (13, KeyCode::Enter),
        (9, KeyCode::Tab),
        (127, KeyCode::Backspace),
        (32, KeyCode::Char(' ')),
    ] {
        for (m, mods) in XTERM_MODS {
            let s = if m == 1 {
                format!("[{n}u")
            } else {
                format!("[{n};{m}u")
            };
            t.push((esc_seq(&s), ev(code, mods)));
        }
    }
    // Kitty's keypad, reported by codes of its own: the characters its
    // keys type, alone and with Ctrl, and the keys that move, with every
    // modifier.
    for (n, c) in [
        (57399, '0'),
        (57408, '9'),
        (57409, '.'),
        (57413, '+'),
        (57415, '='),
        (57416, ','),
    ] {
        t.push((esc_seq(&format!("[{n}u")), KeyEvent::char(c)));
        t.push((esc_seq(&format!("[{n};5u")), KeyEvent::ctrl(c)));
        t.push((esc_seq(&format!("[{n};3u")), KeyEvent::alt(c)));
    }
    for (n, code) in [
        (57414, KeyCode::Enter),
        (57417, KeyCode::Left),
        (57421, KeyCode::PageUp),
        (57426, KeyCode::Delete),
    ] {
        for (m, mods) in XTERM_MODS {
            let s = if m == 1 {
                format!("[{n}u")
            } else {
                format!("[{n};{m}u")
            };
            t.push((esc_seq(&s), ev(code, mods)));
        }
    }
    // Kitty letters keep their lowercase base with Alt or Ctrl; Shift alone
    // gives the uppercase letter.
    for (c, upper) in ('a'..='z').zip('A'..='Z') {
        for (m, mods) in &XTERM_MODS[2..] {
            t.push((
                esc_seq(&format!("[{};{m}u", c as u32)),
                ev(KeyCode::Char(c), *mods),
            ));
        }
        t.push((
            esc_seq(&format!("[{};2u", c as u32)),
            KeyEvent::char(upper),
        ));
    }
    // Printable ASCII, alone and after ESC (Alt), except the bytes that
    // start a sequence after ESC.
    for b in 0x20u8..0x7f {
        let c = b as char;
        if !"[OP_]".contains(c) {
            t.push((vec![0x1b, b], KeyEvent::alt(c)));
        }
        t.push((vec![b], KeyEvent::char(c)));
    }
    // Ctrl+letter bytes, except those that are Backspace, Tab and Enter.
    for (b, c) in (1u8..=26).zip('a'..='z') {
        if !"hijm".contains(c) {
            t.push((vec![b], KeyEvent::ctrl(c)));
        }
    }
    let alt_ctrl_c = ev(KeyCode::Char('c'), mods(false, true, true));
    let rows: Vec<(&[u8], KeyEvent)> = vec![
        (b"\x00", KeyEvent::ctrl(' ')),
        (b"\x08", KeyEvent::plain(KeyCode::Backspace)),
        (b"\x7f", KeyEvent::plain(KeyCode::Backspace)),
        (b"\t", KeyEvent::plain(KeyCode::Tab)),
        (b"\r", KeyEvent::plain(KeyCode::Enter)),
        (b"\n", KeyEvent::plain(KeyCode::Enter)),
        (b"\x1c", KeyEvent::ctrl('\\')),
        (b"\x1f", KeyEvent::ctrl('_')),
        ("é".as_bytes(), KeyEvent::char('é')),
        ("😀".as_bytes(), KeyEvent::char('😀')),
        ("\u{a0}".as_bytes(), KeyEvent::char('\u{a0}')),
        // Alt with a multibyte character or a control byte.
        ("\x1bé".as_bytes(), KeyEvent::alt('é')),
        (b"\x1b\r", ev(KeyCode::Enter, mods(false, true, false))),
        (
            b"\x1b\x7f",
            ev(KeyCode::Backspace, mods(false, true, false)),
        ),
        (b"\x1b\x03", alt_ctrl_c),
        // SS3 with a modifier parameter; F13 and beyond; back-tab.
        (b"\x1bO1;5P", ev(KeyCode::F(1), mods(false, false, true))),
        (b"\x1b[34~", KeyEvent::plain(KeyCode::F(20))),
        (b"\x1b[Z", KeyEvent::shift(KeyCode::Tab)),
        // Caps lock (64) and num lock (128) are ignored.
        (b"\x1b[99;69u", KeyEvent::ctrl('c')),
        (b"\x1b[1;129A", KeyEvent::plain(KeyCode::Up)),
        // Kitty: the shifted-key field wins, the base-layout field and the
        // text field are ignored, a shifted digit stays a digit without it.
        (b"\x1b[49:33;2u", KeyEvent::char('!')),
        (b"\x1b[103:71:103;2u", KeyEvent::char('G')),
        (b"\x1b[49;2u", KeyEvent::char('1')),
        (b"\x1b[97;1;97u", KeyEvent::char('a')),
        ("\x1b[1073;2u".as_bytes(), KeyEvent::char('Б')),
        // Kitty press (1) and repeat (2) events are keys.
        (b"\x1b[99;5:1u", KeyEvent::ctrl('c')),
        (b"\x1b[1;1:2A", KeyEvent::plain(KeyCode::Up)),
    ];
    t.extend(rows.into_iter().map(|(b, k)| (b.to_vec(), k)));
    t
}

#[test]
fn every_key_decodes_alone_and_anything_else_is_dropped_whole() {
    for (bytes, k) in key_table() {
        assert_eq!(
            dec(&bytes),
            [key(k)],
            "{:?}",
            String::from_utf8_lossy(&bytes)
        );
    }

    let mut junk: Vec<Vec<u8>> = [
        // Cursor keys with a first parameter other than 1; super, hyper and
        // meta, which are not bindable.
        &b"\x1b[2A"[..],
        b"\x1b[1;9A",
        // Kitty release events.
        b"\x1b[99;5:3u",
        // Kitty codes with no character: the keypad's Begin, modifier keys
        // (private use), beyond Unicode, surrogates, controls.
        b"\x1b[57427u",
        b"\x1b[57441;2u",
        b"\x1b[1114112u",
        b"\x1b[55296u",
        b"\x1b[8u",
        // C1 controls and invalid UTF-8.
        "\u{9b}".as_bytes(),
        &[0xff],
        &[0xed, 0xa0, 0x80],
        // Bracketed paste markers, focus events, cursor reports and other
        // sequences few does not use.
        b"\x1b[200~",
        b"\x1b[I",
        b"\x1b[12;40R",
        b"\x1b[?1;2$y",
        b"\x1bOz",
        // Malformed parameters.
        b"\x1b[1;;;;A",
        b"\x1b[99999999999999999999u",
        // Wheel releases and coordinates past 65535.
        b"\x1b[<64;5;6m",
        b"\x1b[<64;65536;1M",
        // Other strings: DCS other than XTVERSION, APC other than graphics,
        // OSC without a number.
        b"\x1bP1+r\x1b\\",
        b"\x1b_Xhello\x1b\\",
        b"\x1b]x;y\x07",
    ]
    .iter()
    .map(|s| s.to_vec())
    .collect();
    // Mouse buttons other than the wheel, pressed and released.
    for b in [0, 35] {
        junk.push(format!("\x1b[<{b};5;6M").into_bytes());
        junk.push(format!("\x1b[<{b};5;6m").into_bytes());
    }
    for j in junk {
        let mut bytes = b"a".to_vec();
        bytes.extend(&j);
        bytes.push(b'b');
        assert_eq!(
            dec(&bytes),
            [key(KeyEvent::char('a')), key(KeyEvent::char('b'))],
            "{:?}",
            String::from_utf8_lossy(&j)
        );
    }
}

#[test]
fn replies_and_wheel_turns_decode_whole_and_a_cut_sequence_starts_over() {
    let da = |v: &[u16]| reply(Reply::DeviceAttributes(v.to_vec()));
    let osc = |n, s: &str| reply(Reply::Osc(n, s.into()));
    let graphics = |b: &[u8]| reply(Reply::KittyGraphics(b.to_vec()));
    let (up, down) = (
        |x, y| wheel(MouseEvent::WheelUp { x, y }),
        |x, y| wheel(MouseEvent::WheelDown { x, y }),
    );
    let (k, alt, char) = (
        key(KeyEvent::plain(KeyCode::Up)),
        |c| key(KeyEvent::alt(c)),
        |c| key(KeyEvent::char(c)),
    );
    let version = reply(Reply::XtVersion("kitty(0.35.2)".into()));
    let table: Vec<(&[u8], Vec<Input>)> = vec![
        (b"\x1b[?1;2;4;6c", vec![da(&[1, 2, 4, 6])]),
        (b"\x1bP>|kitty(0.35.2)\x1b\\", vec![version]),
        (b"\x1b_Gi=31;OK\x1b\\", vec![graphics(b"i=31;OK")]),
        // BEL ends only an OSC; elsewhere it is payload.
        (b"\x1b_Ga\x07b\x1b\\", vec![graphics(b"a\x07b")]),
        (
            b"\x1b[6;18;9t",
            vec![reply(Reply::CellSize { w: 9, h: 18 })],
        ),
        (
            b"\x1b[4;1080;1920t",
            vec![reply(Reply::WindowSizePx { w: 1920, h: 1080 })],
        ),
        (
            b"\x1b]11;rgb:0000/0000/0000\x07",
            vec![osc(11, "rgb:0000/0000/0000")],
        ),
        (
            b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\",
            vec![osc(11, "rgb:ffff/ffff/ffff")],
        ),
        (b"\x1b]0;a;b;c\x07", vec![osc(0, "a;b;c")]),
        (b"\x1b[?1u", vec![reply(Reply::KeyboardFlags(1))]),
        // In kitty mode Esc is CSI 27 u, so a reply may follow it at once.
        (
            b"\x1b[27u\x1b[?62c",
            vec![key(KeyEvent::plain(KeyCode::Esc)), da(&[62])],
        ),
        // Wheel coordinates are 1-based on the wire, 0-based here; shift
        // (+4), alt (+8) and ctrl (+16) do not change the event.
        (b"\x1b[<64;10;20M", vec![up(9, 19)]),
        (b"\x1b[<64;0;0M", vec![up(0, 0)]),
        (b"\x1b[<64;65535;65535M", vec![up(65534, 65534)]),
        (b"\x1b[<92;5;6M", vec![up(4, 5)]),
        (b"j\x1b[<65;1;1Mk", vec![char('j'), down(0, 0), char('k')]),
        // A truncated UTF-8 character is dropped.
        (&[0xf0, 0x9f, b'b'], vec![char('b')]),
        (&[0xe6, 0x1b, b'[', b'A'], vec![k.clone()]),
        // ESC aborts a CSI or SS3 and starts afresh.
        (b"\x1b[1\x1bx", vec![alt('x')]),
        (b"\x1bO\x1b[A", vec![k.clone()]),
        // A control byte aborts a CSI and is then a key; CAN and SUB just
        // cancel.
        (b"\x1b[1\x03", vec![key(KeyEvent::ctrl('c'))]),
        (b"\x1b[1\x18", vec![]),
        // In a string, ESC not followed by `\` aborts it; CAN and SUB cancel
        // it.
        (b"\x1b_Gabc\x1bx", vec![alt('x')]),
        (b"\x1b]0;t\x1b[A", vec![k]),
        (b"\x1b_Gabc\x18", vec![]),
        (b"\x1b]0;t\x1ax", vec![char('x')]),
    ];
    for (bytes, want) in table {
        assert_eq!(dec(bytes), want, "{:?}", String::from_utf8_lossy(bytes));
    }
}

#[test]
fn pending_input_resolves_on_flush_and_an_oversized_sequence_is_dropped() {
    let (esc, stale) = (Some(ESC_TIMEOUT), Some(STALE_TIMEOUT));
    let (e, up) = (
        key(KeyEvent::plain(KeyCode::Esc)),
        key(KeyEvent::plain(KeyCode::Up)),
    );
    let alt = |c| key(KeyEvent::alt(c));
    let mut overflowed = b"\x1b]0;".to_vec();
    overflowed.extend([b'a'; 5000]);
    // The pieces read, what comes of them, what is still pending, what the
    // flush gives.
    type Row<'a> = (Vec<&'a [u8]>, Vec<Input>, Option<Duration>, Vec<Input>);
    let table: Vec<Row> = vec![
        // A lone ESC is the Esc key only once its timeout passes; more bytes
        // in time make it Alt or a sequence.
        (vec![b"\x1b"], vec![], esc, vec![e.clone()]),
        (vec![b"\x1b", b"u"], vec![alt('u')], None, vec![]),
        (vec![b"\x1b", b"[", b"A"], vec![up.clone()], None, vec![]),
        // ESC ESC is Esc, then the second ESC starts over.
        (vec![b"\x1b\x1b"], vec![e.clone()], esc, vec![e.clone()]),
        (vec![b"\x1b\x1b[A"], vec![e.clone(), up], None, vec![]),
        // A reply split across reads completes without a flush.
        (
            vec![b"\x1b_Gi=1;O", b"K\x1b\\"],
            vec![reply(Reply::KittyGraphics(b"i=1;OK".to_vec()))],
            None,
            vec![],
        ),
        // ESC inside a string may be the user's Esc key.
        (vec![b"\x1b]0;x\x1b"], vec![], esc, vec![e]),
        // Partial sequences with a payload, and partial UTF-8, are dropped.
        (vec![b"\x1b_Gi=1;O"], vec![], stale, vec![]),
        (vec![&[0xe6, 0x97]], vec![], stale, vec![]),
        (vec![&overflowed], vec![], stale, vec![]),
        // A bare introducer is the legacy Alt key: a real sequence never
        // pauses right after it.
        (vec![b"\x1b["], vec![], stale, vec![alt('[')]),
        (vec![b"\x1b]"], vec![], stale, vec![alt(']')]),
    ];
    for (chunks, before, pending, flushed) in table {
        let what = format!("{chunks:?}");
        let mut d = Decoder::new();
        let mut o = vec![];
        for chunk in &chunks {
            d.feed(chunk, &mut o);
        }
        assert_eq!(o, before, "{what}: before the flush");
        assert_eq!(d.pending_timeout(), pending, "{what}");
        o.clear();
        d.flush_pending(&mut o);
        assert_eq!(o, flushed, "{what}: the flush");
        o.clear();
        d.flush_pending(&mut o);
        assert!(
            o.is_empty() && d.pending_timeout().is_none(),
            "{what}: a second flush"
        );
        d.feed(b"q", &mut o);
        assert_eq!(o, [key(KeyEvent::char('q'))], "{what}: afterwards");
    }

    let long = |intro: &[u8], fill: u8, n: usize, end: &[u8]| {
        let mut s = intro.to_vec();
        s.extend(std::iter::repeat_n(fill, n));
        s.extend_from_slice(end);
        s
    };
    let q = [key(KeyEvent::char('q'))];
    assert_eq!(dec(&long(b"\x1b[", b'1', 5000, b"~q")), q);
    assert!(dec(&long(b"\x1b_G", b'a', 5000, b"\x1b\\")).is_empty());
    // The limit is 4096 bytes after the introducer: "0;" plus 4094.
    let at_limit = dec(&long(b"\x1b]0;", b'a', 4094, b"\x07"));
    assert_eq!(at_limit, [reply(Reply::Osc(0, "a".repeat(4094)))]);
    assert!(dec(&long(b"\x1b]0;", b'a', 4095, b"\x07")).is_empty());
    // However long a sequence runs, the decoder keeps at most the limit.
    let mut d = Decoder::new();
    let mut o = vec![];
    d.feed(b"\x1b]0;", &mut o);
    for _ in 0..100 {
        d.feed(&[b'a'; 1000], &mut o);
    }
    assert!(d.buffered_len() <= 4096);
    d.feed(b"\x07", &mut o);
    assert!(o.is_empty());
}

// ------------------------------------------------------------ proptests

fn arb_char_input() -> impl Strategy<Value = (Vec<u8>, KeyEvent)> {
    any::<char>()
        .prop_filter("printable", |c| !c.is_control())
        .prop_map(|c| {
            let mut b = [0u8; 4];
            (c.encode_utf8(&mut b).as_bytes().to_vec(), KeyEvent::char(c))
        })
}

fn arb_key_input() -> impl Strategy<Value = (Vec<u8>, KeyEvent)> {
    prop_oneof![
        3 => prop::sample::select(key_table()),
        1 => arb_char_input(),
    ]
}

fn arb_text() -> impl Strategy<Value = String> {
    "[ -~]{0,40}"
}

fn arb_reply_one() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        prop::collection::vec(0u16..2000, 0..6).prop_map(|v| {
            let p: Vec<String> = v.iter().map(u16::to_string).collect();
            format!("\x1b[?{}c", p.join(";")).into_bytes()
        }),
        arb_text().prop_map(|t| format!("\x1bP>|{t}\x1b\\").into_bytes()),
        arb_text().prop_map(|t| format!("\x1b_G{t}\x1b\\").into_bytes()),
        (any::<u16>(), any::<u16>())
            .prop_map(|(h, w)| format!("\x1b[6;{h};{w}t").into_bytes()),
        (any::<u16>(), any::<u16>())
            .prop_map(|(h, w)| format!("\x1b[4;{h};{w}t").into_bytes()),
        (any::<u16>(), arb_text(), any::<bool>()).prop_map(|(n, t, bel)| {
            let end = if bel { "\x07" } else { "\x1b\\" };
            format!("\x1b]{n};{t}{end}").into_bytes()
        }),
        any::<u16>().prop_map(|f| format!("\x1b[?{f}u").into_bytes()),
    ]
}

fn arb_mouse_one() -> impl Strategy<Value = Vec<u8>> {
    (prop::sample::select(vec![64u8, 65]), 1u16.., 1u16..)
        .prop_map(|(b, x, y)| format!("\x1b[<{b};{x};{y}M").into_bytes())
}

fn arb_known_sequences() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(
        prop_oneof![
            3 => arb_key_input().prop_map(|(b, _)| b),
            2 => arb_reply_one(),
            1 => arb_mouse_one(),
        ],
        0..8,
    )
    .prop_map(|v| v.concat())
}

proptest! {
    #[test]
    fn any_split_of_the_input_decodes_the_same_and_a_flush_ends_on_the_ground(
        bytes in prop_oneof![
            arb_known_sequences(),
            proptest::collection::vec(any::<u8>(), 0..128)
        ],
        cut in any::<prop::sample::Index>(),
        byte_at_a_time in any::<bool>(),
    ) {
        let mut d = Decoder::new();
        let mut o = vec![];
        if byte_at_a_time {
            for b in &bytes {
                d.feed(&[*b], &mut o);
            }
        } else {
            let at = cut.index(bytes.len() + 1);
            d.feed(&bytes[..at], &mut o);
            d.feed(&bytes[at..], &mut o);
        }
        d.flush_pending(&mut o);
        prop_assert_eq!(o, dec(&bytes));
        // Flushed, it is back on the ground: nothing pending or held.
        prop_assert!(d.pending_timeout().is_none());
        prop_assert_eq!(d.buffered_len(), 0);
        let mut o = vec![];
        d.feed(b"q", &mut o);
        prop_assert_eq!(o, vec![Input::Key(KeyEvent::char('q'))]);
    }

    #[test]
    fn replies_between_keys_leave_keys_intact(
        before in arb_key_input(),
        reply in arb_reply_one(),
        after in arb_key_input(),
    ) {
        let mut bytes = before.0.clone();
        bytes.extend(&reply);
        bytes.extend(&after.0);
        let out = dec(&bytes);
        let got_keys: Vec<_> = out
            .iter()
            .filter_map(|i| match i {
                Input::Key(k) => Some(*k),
                _ => None,
            })
            .collect();
        prop_assert_eq!(got_keys, vec![before.1, after.1]);
        prop_assert_eq!(
            out.iter().filter(|i| matches!(i, Input::Reply(_))).count(),
            1
        );
    }

}
