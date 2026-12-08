//! Telling an input's text encoding from its first bytes. The heads are
//! made-up text, encoded here by encoding_rs.

use encoding_rs::{
    Encoding, ISO_2022_JP, KOI8_R, SHIFT_JIS, UTF_8, WINDOWS_1251,
};
use few_format::{EncodingSetting, PROBE_LEN, TextEncoding, Told};

/// A ferry crossing a river at dusk.
const RUSSIAN: &str = "Паром медленно пересекал широкую реку в сумерках, и \
                       огни дальнего \
    берега дрожали на тёмной воде. Старый лодочник молча курил у борта, \
                       глядя в туман.\n";
const FRENCH: &str = "Le bac traversait lentement la rivière au crépuscule, \
                      et les lumières de \
    l'autre rive tremblaient sur l'eau sombre. Le vieux passeur fumait en \
                      silence, à l'écart.\n";
const JAPANESE: &str = "夕暮れの川を渡し船がゆっくりと進んでいく。向こう岸の灯りが暗い水面に揺れていた。\
    年老いた船頭は黙って霧の中を見つめている。\n";

/// `text` said `times` over, in `encoding`.
fn text_in(text: &str, times: usize, encoding: &'static Encoding) -> Vec<u8> {
    let text = text.repeat(times);
    let (bytes, _, unmappable) = encoding.encode(&text);
    assert!(!unmappable, "{} holds the text", encoding.name());
    bytes.into_owned()
}

/// `text` in UTF-16, in either byte order, which encoding_rs doesn't encode
/// to.
fn utf16(text: &str, big_endian: bool) -> Vec<u8> {
    text.encode_utf16()
        .flat_map(|unit| {
            if big_endian {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            }
        })
        .collect()
}

/// xorshift64*: bytes that are no text, with no NUL among them (that alone
/// would tell), so a guess at them must be turned down for reading them as no
/// text does.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    (0..len)
        .map(|_| {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            ((state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8).max(1)
        })
        .collect()
}

#[test]
fn the_encoding_is_told_by_name_mark_text_or_guess() {
    let ascii = "The ferry crossed the river at dusk.\n".repeat(1800);
    let marked = |mark: &[u8], text: Vec<u8>| [mark, &text].concat();
    let marked_utf8 =
        marked(&[0xEF, 0xBB, 0xBF], RUSSIAN.as_bytes().to_vec());
    let marked_le = marked(&[0xFF, 0xFE], utf16(RUSSIAN, false));
    let marked_be = marked(&[0xFE, 0xFF], utf16(RUSSIAN, true));
    // A UTF-8 head cut inside its last character.
    let russian = RUSSIAN.repeat(30);
    let inside = (4000..).find(|&i| !russian.is_char_boundary(i)).unwrap();
    let cut_utf8 = &russian.as_bytes()[..inside];
    // UTF-8 with a byte that is no character's after every kilobyte or so.
    // French reads clean in windows-1252 too, which a guess would take: the
    // stray bytes keep it UTF-8.
    let stray = |text: &str| {
        let mut bytes = vec![];
        while bytes.len() < PROBE_LEN {
            let start = bytes.len();
            while bytes.len() < start + 1024 {
                bytes.extend_from_slice(text.as_bytes());
            }
            bytes.push(0xFF);
        }
        bytes.truncate(PROBE_LEN);
        bytes
    };
    let binary = marked(b"\x7fELF\0", text_in(RUSSIAN, 10, WINDOWS_1251));
    let late = marked(
        &ascii.as_bytes()[..60 * 1024],
        text_in(RUSSIAN, 30, WINDOWS_1251)[..4 * 1024].to_vec(),
    );
    let cyrillic = text_in(RUSSIAN, 15, WINDOWS_1251);
    // Coloured ASCII as `tput sgr0` ends a colour: `ESC ( B` only switches
    // back to ASCII, which ASCII is in already.
    let coloured = "\x1b[1mbold\x1b(B\x1b[m plain text line\n".repeat(600);
    let jis_after_colours =
        marked(coloured.as_bytes(), text_in(JAPANESE, 10, ISO_2022_JP));
    assert!(coloured.len() > 18 * 1024);

    // Build logs in UTF-8: a tick on every fifth line, and a name in Latin-1
    // (`caf\xe9`, a byte that is no UTF-8 character's) on every tenth; an
    // arrow on every line, and a stray `FF` on every third. Two and three
    // characters to a stray byte: UTF-8 with stray bytes.
    let log = |line: &dyn Fn(usize) -> Vec<u8>| {
        let mut bytes = vec![];
        let mut n = 1;
        while bytes.len() < PROBE_LEN {
            bytes.extend(line(n));
            n += 1;
        }
        bytes.truncate(PROBE_LEN);
        bytes
    };
    let ticks = log(&|n| {
        let mut line =
            format!("[{n:05}] compiling unit {n} of the build").into_bytes();
        if n % 5 == 0 {
            line.extend(" \u{2713}".as_bytes());
        }
        if n % 10 == 0 {
            line.extend(b" caf\xe9");
        }
        line.push(b'\n');
        line
    });
    let arrows = log(&|n| {
        let mut line = format!("step {n} \u{2192} done").into_bytes();
        if n % 3 == 0 {
            line.push(0xFF);
        }
        line.push(b'\n');
        line
    });

    let auto = EncodingSetting::Auto;
    let rows: [(EncodingSetting, &[u8], bool, &str, Told); 21] = [
        (
            EncodingSetting::Named(KOI8_R),
            &marked_le,
            true,
            "KOI8-R",
            Told::Named,
        ),
        (auto, &marked_utf8, true, "UTF-8", Told::ByteOrderMark),
        (auto, &marked_le, true, "UTF-16LE", Told::ByteOrderMark),
        (auto, &marked_be, true, "UTF-16BE", Told::ByteOrderMark),
        (auto, ascii.as_bytes(), true, "UTF-8", Told::Utf8),
        (auto, b"", true, "UTF-8", Told::Utf8),
        (auto, cut_utf8, false, "UTF-8", Told::Utf8),
        (auto, &stray(RUSSIAN), false, "UTF-8", Told::Utf8),
        (auto, &stray(FRENCH), false, "UTF-8", Told::Utf8),
        (auto, &ticks, false, "UTF-8", Told::Utf8),
        (auto, &arrows, false, "UTF-8", Told::Utf8),
        (
            auto,
            &text_in(JAPANESE, 40, ISO_2022_JP),
            true,
            "ISO-2022-JP",
            Told::Guessed,
        ),
        (auto, &cyrillic, true, "windows-1251", Told::Guessed),
        (
            auto,
            &text_in(RUSSIAN, 15, KOI8_R),
            true,
            "KOI8-U",
            Told::Guessed,
        ),
        (
            auto,
            &text_in(JAPANESE, 15, SHIFT_JIS),
            true,
            "Shift_JIS",
            Told::Guessed,
        ),
        (auto, &binary, true, "UTF-8", Told::Utf8),
        (auto, &noise(PROBE_LEN), false, "UTF-8", Told::Utf8),
        (auto, &late, false, "windows-1251", Told::Guessed),
        (auto, coloured.as_bytes(), true, "UTF-8", Told::Utf8),
        (auto, b"hello\x1b(B world\n", true, "UTF-8", Told::Utf8),
        (auto, &jis_after_colours, true, "ISO-2022-JP", Told::Guessed),
    ];
    for (i, (setting, bytes, whole, name, told)) in
        rows.into_iter().enumerate()
    {
        let encoding = TextEncoding::tell(setting, bytes, whole);
        assert_eq!(
            (encoding.encoding().name(), encoding.told()),
            (name, told),
            "row {i}"
        );
        assert_eq!(encoding.is_utf8(), name == "UTF-8", "row {i}");
        assert_eq!(
            encoding.reads_tables(),
            !name.starts_with("UTF-16"),
            "row {i}"
        );
    }

    let said = |setting, bytes: &[u8]| {
        TextEncoding::tell(setting, bytes, true).said()
    };
    assert_eq!(said(auto, &cyrillic), "windows-1251 (guessed)");
    assert_eq!(said(auto, &marked_le), "UTF-16LE");
    assert_eq!(said(auto, ascii.as_bytes()), "UTF-8");
    assert_eq!(said(EncodingSetting::Named(KOI8_R), &cyrillic), "KOI8-R");
    assert_eq!(TextEncoding::default(), TextEncoding::UTF_8);
    assert_eq!(TextEncoding::UTF_8.encoding(), UTF_8);

    // A UTF-16 head read for detection: its text in UTF-8, the mark as
    // U+FEFF, as much as a head holds of it, whole characters only.
    let mut long = vec![0xFF, 0xFE];
    while long.len() < PROBE_LEN {
        long.extend(utf16(JAPANESE, false));
        long.extend(utf16(RUSSIAN, false));
    }
    long.truncate(PROBE_LEN - 1);
    let whole_text: String = char::decode_utf16(
        long.as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair)),
    )
    .map(Result::unwrap)
    .collect();
    let le = TextEncoding::tell(auto, &long, false);
    let text_head = le.text_head(&long);
    let text = std::str::from_utf8(&text_head).expect("UTF-8 to its end");
    assert!(text.len() <= PROBE_LEN);
    assert!(text.starts_with('\u{feff}'));
    assert!(whole_text.starts_with(text));
    assert!(
        text.len() > PROBE_LEN - 4 || text.len() == whole_text.len(),
        "{} bytes of {}",
        text.len(),
        whole_text.len()
    );
    assert!(matches!(
        TextEncoding::UTF_8.text_head(ascii.as_bytes()),
        std::borrow::Cow::Borrowed(_)
    ));
}
