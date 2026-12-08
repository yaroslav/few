//! Text in other encodings than UTF-8 in the app: a file or standard input
//! shows as its text, told from its start or named by `--encoding`, and says
//! which encoding it is in.
//!
//! The fixtures in `tests/fixtures/encodings` are made-up text in UTF-8
//! (`ru.txt`, `ja.txt`, `zh.txt`, `ko.txt`, `ru.md`) and their twins, made
//! with macOS's `iconv`:
//!
//! ```sh
//! iconv -f UTF-8 -t WINDOWS-1251 ru.txt > ru-cp1251.txt
//! iconv -f UTF-8 -t KOI8-R ru.txt > ru-koi8r.txt
//! { printf '\377\376'; iconv -f UTF-8 -t UTF-16LE ru.txt; } > ru-utf16le.txt
//! { printf '\376\377'; iconv -f UTF-8 -t UTF-16BE ru.txt; } > ru-utf16be.txt
//! iconv -f UTF-8 -t SHIFT_JIS ja.txt > ja-sjis.txt
//! iconv -f UTF-8 -t EUC-JP ja.txt > ja-eucjp.txt
//! iconv -f UTF-8 -t GB18030 zh.txt > zh-gb18030.txt
//! iconv -f UTF-8 -t BIG5 zh.txt > zh-big5.txt
//! iconv -f UTF-8 -t EUC-KR ko.txt > ko-euckr.txt
//! iconv -f UTF-8 -t WINDOWS-1251 ru.md > ru-cp1251.md
//! { printf '\377\376'; printf 'город,жители\nМосква,13000000\n'\
//! 'Казань,1300000\nТверь,400000\n' \
//!     | iconv -f UTF-8 -t UTF-16LE; } > ru-utf16le.csv
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use encoding_rs::{SHIFT_JIS, WINDOWS_1251};

use super::super::marks::Spot;
use super::colours::{Dir, options};
use super::stdin::{Piped, rows, run};
use super::table::find;
use super::*;
use crate::origin::{FileOrigin, Highlighting};

/// The fixture called `name`.
fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/encodings")
        .join(name)
}

/// The file at `path` as few opens one named on the command line with
/// `opts`, at `size`, its lines counted.
fn showing(path: &Path, opts: Options, size: (u16, u16)) -> App {
    let origin = FileOrigin::new(path.to_owned())
        .with_highlighting(Highlighting::of(&opts));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let view = FileView::open(name, Arc::new(origin)).unwrap();
    let mut a = App::new(vec![view], opts, size);
    let mut out = Vec::new();
    a.start_commands(&mut out);
    out.push(Command::RestartIndexing { file: 0 });
    run(&mut a, out);
    a
}

/// The text rows of a frame of `a` (all but the bottom row), trailing blanks
/// cut.
fn text_rows(a: &mut App) -> Vec<String> {
    let f = frame(a);
    (0..f.height() - 1)
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect()
}

/// What the info box says after `label`, up to its border.
fn info(a: &mut App, label: &str) -> Option<String> {
    press(a, "=");
    let found = rows(a).into_iter().find_map(|row| {
        let after =
            &row[row.find(&format!(" {label}  "))? + 1 + label.len()..];
        Some(after[..after.find('│')?].trim().to_owned())
    });
    feed(a, [esc()]);
    found
}

/// The name segment of `a`'s status line: what it shows before the gap of
/// three blanks.
fn name_shown(a: &mut App) -> String {
    let status = status(a);
    let name = status.trim_start();
    name[..name.find("   ").unwrap_or(name.len())].to_owned()
}

#[test]
fn files_in_other_encodings_show_their_text_and_say_so() {
    let at = |name: &str| showing(&fixture(name), options(&[]), (60, 12));
    for (twin, source) in [
        ("ru-cp1251.txt", "ru.txt"),
        ("ru-koi8r.txt", "ru.txt"),
        ("ru-utf16le.txt", "ru.txt"),
        ("ru-utf16be.txt", "ru.txt"),
        ("ja-sjis.txt", "ja.txt"),
        ("ja-eucjp.txt", "ja.txt"),
        ("zh-gb18030.txt", "zh.txt"),
        ("zh-big5.txt", "zh.txt"),
        ("ko-euckr.txt", "ko.txt"),
    ] {
        assert_eq!(
            text_rows(&mut at(twin)),
            text_rows(&mut at(source)),
            "{twin}"
        );
    }
    for (name, shown, said) in [
        (
            "ru-cp1251.txt",
            "ru-cp1251.txt · windows-1251",
            "windows-1251 (guessed)",
        ),
        ("ru-utf16le.txt", "ru-utf16le.txt · UTF-16LE", "UTF-16LE"),
        (
            "ja-sjis.txt",
            "ja-sjis.txt · Shift_JIS",
            "Shift_JIS (guessed)",
        ),
        ("ru.txt", "ru.txt", "UTF-8"),
    ] {
        let mut a = at(name);
        assert_eq!(name_shown(&mut a), shown);
        assert_eq!(info(&mut a, "Encoding").as_deref(), Some(said), "{name}");
    }

    // A search finds the text, not the bytes.
    let tops = ["ru.txt", "ru-cp1251.txt"].map(|name| {
        let mut a = showing(&fixture(name), options(&[]), (60, 6));
        find(&mut a, "Москва");
        top_line(&a)
    });
    assert_eq!(tops[0], tops[1]);
    assert!(tops[0] > 1);

    // Named, it isn't guessed.
    let named = options(&["--encoding=windows-1251"]);
    let mut a = showing(&fixture("ru-cp1251.txt"), named, (60, 12));
    assert_eq!(info(&mut a, "Encoding").as_deref(), Some("windows-1251"));

    // A long name gives way in its middle; the encoding stays whole.
    let dir = Dir::new("encodings");
    let long = dir.file(
        "a-rather-long-file-name-for-a-text.txt",
        &std::fs::read(fixture("ru-cp1251.txt")).unwrap(),
    );
    let mut a = showing(&long, options(&[]), (40, 12));
    assert_eq!(name_shown(&mut a), "a-…xt · windows-1251");

    // Markdown in windows-1251 previews as its text.
    let mut a = at("ru-cp1251.md");
    assert_eq!(text_rows(&mut a)[0], "# Переправа");

    // A UTF-16 table is no table: its text, in lines.
    let mut a = showing(&fixture("ru-utf16le.csv"), options(&[]), (100, 12));
    assert!(a.file().table.is_none());
    assert_eq!(text_rows(&mut a)[0], "город,жители");
    assert!(status(&mut a).contains("lines 1–4/4"), "{}", status(&mut a));

    // A file opened shorter than a look reads tells its encoding again once
    // it has grown to that: windows-1251 after an ASCII start shows as its
    // text, the place kept.
    let ascii: Vec<u8> = (1..=20)
        .flat_map(|i| format!("a{i:03}\n").into_bytes())
        .collect();
    let grows = dir.file("grows.txt", &ascii);
    let mut a = showing(&grows, options(&[]), (60, 10));
    press_run(&mut a, "jj");
    assert_eq!(text_rows(&mut a)[0], "a003");
    assert_eq!(info(&mut a, "Encoding").as_deref(), Some("UTF-8"));
    let more = cyrillic(1, 7000);
    assert!(more.len() >= 64 * 1024);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&grows)
        .unwrap();
    std::io::Write::write_all(&mut file, &more).unwrap();
    press_run(&mut a, "j");
    assert_eq!(text_rows(&mut a)[0], "a004");
    assert_eq!(
        info(&mut a, "Encoding").as_deref(),
        Some("windows-1251 (guessed)")
    );
    press_run(&mut a, &"j".repeat(17));
    assert_eq!(text_rows(&mut a)[..2], ["строка 1", "строка 2"]);

    // Bytes with NULs are no text in any encoding: they show as they are.
    let nul = dir.file("nul.bin", b"one\0two\nthree\n");
    let mut a = showing(&nul, options(&[]), (60, 12));
    assert_eq!(text_rows(&mut a)[..2], ["one^@two", "three"]);
    assert_eq!(info(&mut a, "Encoding").as_deref(), Some("UTF-8"));
}

/// Presses `keys` and does what the runtime would of what they ask for.
fn press_run(a: &mut App, keys: &str) -> Vec<Command> {
    let out = press(a, keys);
    run(a, out)
}

/// `lines` lines of `строка N`, in windows-1251.
fn cyrillic(from: usize, lines: usize) -> Vec<u8> {
    let text: String = (from..from + lines)
        .map(|i| format!("строка {i}\n"))
        .collect();
    WINDOWS_1251.encode(&text).0.into_owned()
}

#[test]
fn standard_input_tells_its_encoding_at_its_first_and_second_look() {
    // An ASCII start is UTF-8, for now.
    let ascii: Vec<u8> = (1..=20)
        .flat_map(|i| format!("a{i:03}\n").into_bytes())
        .collect();
    assert_eq!(ascii.len(), 100);
    let mut p = Piped::new(options(&[]), 60, 10);
    p.write(&ascii);
    assert_eq!(rows(&mut p.app)[..2], ["a001", "a002"]);
    assert_eq!(info(&mut p.app, "Encoding").as_deref(), Some("UTF-8"));
    press_run(&mut p.app, "jjma");
    assert_eq!(rows(&mut p.app)[0], "⚑a a003");
    // Once 64 KiB came, windows-1251 after it: its text, the place and the
    // mark kept.
    let more = cyrillic(1, 7000);
    assert!(more.len() >= 64 * 1024);
    p.write(&more);
    assert_eq!(rows(&mut p.app)[0], "⚑a a003");
    assert_eq!(
        info(&mut p.app, "Encoding").as_deref(),
        Some("windows-1251 (guessed)")
    );
    assert_eq!(name_shown(&mut p.app), "stdin · windows-1251");
    press_run(&mut p.app, &"j".repeat(18));
    assert_eq!(rows(&mut p.app)[..2], ["   строка 1", "   строка 2"]);
    press_run(&mut p.app, "'a");
    assert_eq!(rows(&mut p.app)[0], "⚑a a003");

    // Told from its first bytes: decoded at once, and still at its second
    // look.
    let first = cyrillic(1, 40)[..300].to_vec();
    let mut p = Piped::new(options(&[]), 60, 10);
    p.write(&first);
    assert_eq!(rows(&mut p.app)[0], "строка 1");
    p.write(&cyrillic(41, 7000));
    assert_eq!(rows(&mut p.app)[0], "строка 1");
    assert_eq!(
        info(&mut p.app, "Encoding").as_deref(),
        Some("windows-1251 (guessed)")
    );

    // Named UTF-8, the same bytes are no characters: their markers.
    let mut p = Piped::new(options(&["--encoding=utf-8"]), 60, 10);
    p.write(&first);
    assert_eq!(rows(&mut p.app)[0], "<F1><F2><F0><EE><EA><E0> 1");
    assert_eq!(info(&mut p.app, "Encoding").as_deref(), Some("UTF-8"));

    // A line of kana longer than a segment, in Shift_JIS: no byte in its
    // first segment past 64 KiB is one a cut may move to, so it is cut at 64
    // KiB for now. A space after it moves the cut there, and a place held in
    // the block it cut off (the top, a mark, the last match) stays at its
    // byte in the block that holds it now, the line's: the block cut off
    // started 32,768 kana into the line, which show in 98,304 bytes.
    let kana = SHIFT_JIS
        .encode("わたしぶねがゆっくりすすむ")
        .0
        .repeat(2600);
    assert!(kana.len() > 64 * 1024 && kana.iter().all(|&b| b >= 0x30));
    let mut p = Piped::new(options(&["--encoding=shift_jis"]), 60, 10);
    p.write(&kana);
    assert_eq!(info(&mut p.app, "Encoding").as_deref(), Some("Shift_JIS"));
    press_run(&mut p.app, "1100jma");
    let marked = p.app.files[0].viewport.top();
    assert_eq!(marked.block, BlockId(64 * 1024));
    find(&mut p.app, "ゆっくり");
    let (top, hit) = (
        p.app.files[0].viewport.top(),
        p.app.search.shown_match().expect("a hit"),
    );
    assert_eq!([top.block, hit.anchor.block], [BlockId(64 * 1024); 2]);
    p.write(&SHIFT_JIS.encode(" と渡った\n").0);
    let in_the_line = |offset| Anchor {
        block: BlockId(0),
        offset: 98_304 + offset,
    };
    assert_eq!(p.app.files[0].viewport.top(), in_the_line(top.offset));
    let mark = Spot::Text(in_the_line(marked.offset));
    assert_eq!(p.app.files[0].marks.as_slice(), [('a', mark)]);
    let moved = Match {
        anchor: in_the_line(hit.anchor.offset),
        len: hit.len,
    };
    assert_eq!(p.app.search.shown_match(), Some(moved));
}
