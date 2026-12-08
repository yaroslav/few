//! Colours and links from other programs: SGR sequences styled as a terminal
//! shows them, OSC 8 sequences linking the text after them, every other
//! escape sequence removed from the text, and the colours and links carried
//! from line to line.
//!
//! The git fixtures are this repository's own history in git's default
//! colours (the `-c` settings put those back over any personal colour
//! configuration), with the commits' author named
//! `Anonymous <anonymous@example.net>` by a mailmap (`neutral.mailmap`, one
//! line mapping the author's email to that name), made with:
//!
//! ```text
//! git -c color.diff.meta=bold -c color.diff.frag=cyan \
//!     -c color.diff.old=red -c color.diff.new=green \
//!     -c mailmap.file=neutral.mailmap \
//!     log --use-mailmap -p --color=always -n 3 90dcbee \
//!     > tests/fixtures/git-log-p.ansi
//! git -c color.diff.meta=bold -c color.diff.frag=cyan \
//!     -c color.diff.old=red -c color.diff.new=green \
//!     diff --color=always 485d33f~1 485d33f > tests/fixtures/git-diff.ansi
//! ```

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use few_doc::{
    Anchor, BlockId, Cancel, CaseMode, Direction, Document, Flow, Query,
    StyledLine, Styler, check_walk_display,
};
use few_fmt_text::ansi::{Hyperlink, Piece, cut_short, hyperlink, pieces};
use few_fmt_text::{AnsiFormat, AnsiStyler, PlainStyler, TextFormat};
use few_format::{
    Confidence, Format, Input, OpenCx, OpenError, Probe, Registry,
};
use few_stream::MemStore;
use proptest::prelude::*;
use ratatui_core::style::{Color, Modifier, Style};

/// Text no sequence has styled, as plain text has it: no colour set, no
/// attribute.
const PLAIN: Style = Style::new();

/// A control character or an invalid byte: reverse video, as plain text shows
/// it.
const MARKER: Style = Style::new().add_modifier(Modifier::REVERSED);

fn with(modifier: Modifier) -> Style {
    PLAIN.add_modifier(modifier)
}

fn fg(colour: Color) -> Style {
    PLAIN.fg(colour)
}

fn bg(colour: Color) -> Style {
    PLAIN.bg(colour)
}

/// The CPU time this thread has run for: the work it has done. Other programs
/// keeping the machine busy hold a thread back, which stretches the time on
/// the clock and never this.
fn cpu_time() -> Duration {
    #[cfg(unix)]
    {
        let now =
            rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Duration::try_from(now).expect("a time since the thread started")
    }
    #[cfg(not(unix))]
    {
        // No clock of the thread's own here: the time since the first look.
        static FIRST: std::sync::OnceLock<std::time::Instant> =
            std::sync::OnceLock::new();
        FIRST.get_or_init(std::time::Instant::now).elapsed()
    }
}

/// `lines` styled one after another, each from the state the ones before it
/// left.
fn style_lines(styler: &AnsiStyler, lines: &[&[u8]]) -> Vec<StyledLine> {
    let mut st = styler.initial();
    lines
        .iter()
        .map(|line| {
            let mut out = StyledLine::default();
            styler.style(line, &mut st, &mut out);
            out
        })
        .collect()
}

fn style_line(line: &[u8]) -> StyledLine {
    style_lines(&AnsiStyler, &[line]).remove(0)
}

/// A styled line's runs of text and their styles.
fn runs(line: &StyledLine) -> Vec<(String, Style)> {
    line.spans()
        .iter()
        .map(|s| {
            let text =
                &line.text()[s.range.start as usize..s.range.end as usize];
            (text.to_owned(), s.style)
        })
        .collect()
}

/// A run, as the tests write them.
fn run(text: &str, style: Style) -> (String, Style) {
    (text.to_owned(), style)
}

/// The look of `x` after `sequences`.
fn look(sequences: &str) -> Style {
    let line = style_line(format!("{sequences}x").as_bytes());
    assert_eq!(line.text(), "x", "{sequences:?}");
    line.style_at(0).0
}

fn stream(bytes: &[u8]) -> Input {
    Input::Stream {
        store: Arc::new(MemStore::new(bytes.to_vec())),
        name: "stdin".to_owned(),
        hint: None,
    }
}

fn ids(doc: &dyn Document) -> Vec<BlockId> {
    std::iter::successors(doc.first(), |&id| doc.next(id)).collect()
}

/// Every block of `doc`, first to last, as its runs.
fn blocks(doc: &dyn Document) -> Vec<Vec<(String, Style)>> {
    ids(doc)
        .into_iter()
        .map(|id| runs(doc.block(id).as_line().expect("a line of text")))
        .collect()
}

fn text(runs: &[(String, Style)]) -> String {
    runs.iter().map(|(text, _)| text.as_str()).collect()
}

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn opened(bytes: &[u8]) -> Arc<dyn Document> {
    Registry::new()
        .with(AnsiFormat)
        .with(TextFormat)
        .open(stream(bytes), &OpenCx::default(), None)
        .unwrap()
}

#[test]
fn sgr_sets_and_resets_every_attribute_and_colour() {
    use Color::*;
    const BOLD: Modifier = Modifier::BOLD;
    const DIM: Modifier = Modifier::DIM;
    const ITALIC: Modifier = Modifier::ITALIC;
    const UNDERLINED: Modifier = Modifier::UNDERLINED;
    const REVERSED: Modifier = Modifier::REVERSED;
    const HIDDEN: Modifier = Modifier::HIDDEN;
    const CROSSED_OUT: Modifier = Modifier::CROSSED_OUT;
    let table: &[(&str, Style)] = &[
        // Each attribute on its own; blinking is not shown.
        ("\x1b[8m", with(HIDDEN)),
        ("\x1b[5m\x1b[6m", PLAIN),
        // Each reset ends its own attributes and no others: 21 ends bold, 22
        // bold and dim, 25 blinking (so nothing shown).
        (
            "\x1b[1;2;3;4;7;8;9;21m",
            with(DIM | ITALIC | UNDERLINED | REVERSED | HIDDEN | CROSSED_OUT),
        ),
        (
            "\x1b[1;2;3;4;7;8;9;22m",
            with(ITALIC | UNDERLINED | REVERSED | HIDDEN | CROSSED_OUT),
        ),
        (
            "\x1b[1;2;3;4;7;8;9;25m",
            with(
                BOLD | DIM
                    | ITALIC
                    | UNDERLINED
                    | REVERSED
                    | HIDDEN
                    | CROSSED_OUT,
            ),
        ),
        // The others each end their own attribute: bold stays.
        ("\x1b[1;3;4;7;8;9;23;24;27;28;29m", with(BOLD)),
        // 0, an empty parameter and an empty sequence reset everything,
        // colours too.
        ("\x1b[1;4;31;42;0m", PLAIN),
        ("\x1b[1;4;31;42m\x1b[m", PLAIN),
        ("\x1b[;1m", with(BOLD)),
        // Underline styles, written with colons, show as a plain underline;
        // 4:0 ends it.
        ("\x1b[4:3m", with(UNDERLINED)),
        ("\x1b[4m\x1b[4:0m", PLAIN),
        // 256 colours: the first sixteen by name, the others by number.
        ("\x1b[38;5;8m", fg(DarkGray)),
        ("\x1b[48;5;16m", bg(Indexed(16))),
        ("\x1b[38:5:208m", fg(Indexed(208))),
        // Truecolour: with semicolons, or with colons and with or without a
        // colour space.
        ("\x1b[48;2;255;128;0m", bg(Rgb(255, 128, 0))),
        ("\x1b[38:2::10:20:30m", fg(Rgb(10, 20, 30))),
        ("\x1b[38:2:10:20:30m", fg(Rgb(10, 20, 30))),
        // 39 and 49 bring back the terminal's own colour, one side each.
        ("\x1b[31;42;39m", bg(Green)),
        ("\x1b[31;42;49m", fg(Red)),
        // All of it in one sequence.
        (
            "\x1b[1;3;38;5;196;48;2;0;0;95m",
            PLAIN
                .fg(Indexed(196))
                .bg(Rgb(0, 0, 95))
                .add_modifier(BOLD | ITALIC),
        ),
        // The underline colour is read, so what follows it counts, and not
        // shown.
        ("\x1b[58;2;1;2;3;3m", with(ITALIC)),
        // Malformed or unknown parameters are skipped and the rest still
        // applies.
        ("\x1b[31m\x1b[38;5;256;1m", fg(Red).add_modifier(BOLD)),
        ("\x1b[38;9;1m", with(BOLD)),
        ("\x1b[38;2;1;2m", PLAIN),
        ("\x1b[38:2:1:2m", PLAIN),
        ("\x1b[38:9:1;3m", with(ITALIC)),
        ("\x1b[38:2::256:0:0;3m", with(ITALIC)),
        ("\x1b[4:9;3m", with(ITALIC)),
        ("\x1b[99999999999999999999;1m", with(BOLD)),
        // Sequences ending in `m` that are not SGR change nothing.
        ("\x1b[>4;1m", PLAIN),
    ];
    for &(sequences, want) in table {
        assert_eq!(look(sequences), want, "{sequences:?}");
    }

    let palette = [
        (30, Black),
        (31, Red),
        (32, Green),
        (33, Yellow),
        (34, Blue),
        (35, Magenta),
        (36, Cyan),
        (37, Gray),
        (90, DarkGray),
        (91, LightRed),
        (92, LightGreen),
        (93, LightYellow),
        (94, LightBlue),
        (95, LightMagenta),
        (96, LightCyan),
        (97, White),
    ];
    for (code, colour) in palette {
        assert_eq!(look(&format!("\x1b[{code}m")), fg(colour), "{code}");
        let behind = code + 10;
        assert_eq!(look(&format!("\x1b[{behind}m")), bg(colour), "{behind}");
    }
}

#[test]
fn a_sequence_too_long_to_be_real_shows_as_text() {
    // The bytes between `ESC [` and the final byte are read up to 256 of
    // them.
    let params = |n: usize| format!("{}1", "0".repeat(n - 1));
    let at_limit = style_line(format!("\x1b[{}mx", params(256)).as_bytes());
    assert_eq!(runs(&at_limit), [run("x", with(Modifier::BOLD))]);
    let past = style_line(format!("\x1b[{}mx", params(257)).as_bytes());
    assert_eq!(
        runs(&past),
        [
            run("^[", MARKER),
            run(&format!("[{}mx", params(257)), PLAIN)
        ]
    );

    // An OSC's text is read up to 4 KiB.
    let title = |n: usize| format!("\x1b]0;{}\x07x", "t".repeat(n - 2));
    assert_eq!(runs(&style_line(title(4096).as_bytes())), [run("x", PLAIN)]);
    let long = title(4097);
    assert_eq!(
        runs(&style_line(long.as_bytes())),
        [
            run("^[", MARKER),
            run(&long[1..long.len() - 2], PLAIN),
            run("^G", MARKER),
            run("x", PLAIN),
        ]
    );

    // So are the other strings' (device control, string, privacy message,
    // application command), which only `ESC \` ends; past that the ESC is
    // text and `ESC \` a short escape.
    for opener in ['P', '_'] {
        let string =
            |n: usize| format!("\x1b{opener}{}\x1b\\x", "t".repeat(n));
        assert_eq!(
            runs(&style_line(string(4096).as_bytes())),
            [run("x", PLAIN)],
            "{opener}"
        );
        assert_eq!(
            runs(&style_line(string(4097).as_bytes())),
            [
                run("^[", MARKER),
                run(&format!("{opener}{}x", "t".repeat(4097)), PLAIN)
            ],
            "{opener}"
        );
    }

    // A short escape's intermediate bytes are read up to 256 of them.
    let short = |n: usize| format!("\x1b{}Bx", " ".repeat(n));
    assert_eq!(runs(&style_line(short(256).as_bytes())), [run("x", PLAIN)]);
    assert_eq!(
        runs(&style_line(short(257).as_bytes())),
        [
            run("^[", MARKER),
            run(&format!("{}Bx", " ".repeat(257)), PLAIN)
        ]
    );
}

#[test]
fn hostile_lines_style_in_time_linear_in_their_length() {
    // A megabyte of each: sequences that never end, one that runs on and on,
    // OSCs cut off by the next. Each takes well under a second of work even
    // unoptimised; looking for an end from every ESC to the end of the line
    // would take hours. The work is the thread's CPU time, which a busy
    // machine doesn't stretch as it does the time on the clock.
    let mib = 1 << 20;
    let openers: [&[u8]; 6] = [
        b"\x1b[",
        b"\x1b]",
        b"\x1bP",
        b"\x1b[1;",
        b"\x1b]8;;",
        b"\x1b ",
    ];
    let mut lines: Vec<Vec<u8>> =
        openers.iter().map(|o| o.repeat(mib / o.len())).collect();
    lines.push([&b"\x1b["[..], &b"1;".repeat(mib / 2)].concat());
    lines.push([&b"\x1b]0;"[..], &b"t".repeat(mib)].concat());
    let unended = [&b"\x1b]0;"[..], &b"t".repeat(4000)].concat();
    lines.push(unended.repeat(mib / unended.len()));
    let styler = AnsiStyler;
    for line in &lines {
        let start = cpu_time();
        let mut out = StyledLine::default();
        styler.style(line, &mut styler.initial(), &mut out);
        let mut plain = String::new();
        styler.plain_text(line, &mut plain);
        let mut st = styler.initial();
        styler.advance(line, &mut st);
        let took = cpu_time() - start;
        assert!(
            took < Duration::from_secs(5),
            "{took:?} of work for a line of {:?}",
            &line[..8]
        );
        assert_eq!(plain, out.text());
    }
}

/// Bytes like a coloured line's: escape sequences whole, cut short or in
/// pieces, controls, invalid UTF-8 and text.
fn line() -> impl Strategy<Value = Vec<u8>> {
    let pieces = prop::sample::select(vec![
        "\x1b[31m",
        "\x1b[1;4m",
        "\x1b[m",
        "\x1b[38;5;200m",
        "\x1b[48:2::1:2:3m",
        "\x1b[22m",
        "\x1b[K",
        "\x1b]8;;http://x\x1b\\",
        "\x1b]8;id=1;http://y\x07",
        "\x1b]8;;\x1b\\",
        "\x1b]0;t\x07",
        "\x1b(B",
        "\x1b",
        // Openers of the other strings, a lone string terminator, `ESC SP`
        // and `ESC (` short escapes waiting for their final byte, private
        // markers.
        "\x1bP",
        "\x1bX",
        "\x1b^",
        "\x1b_",
        "\x1b\\",
        "\x1b ",
        "\x1b(",
        "?",
        ">",
        "[",
        "]",
        ";",
        ":",
        "m",
        "\x07",
        "\\",
        "0",
        "38",
        "5",
        "2",
        "word ",
        "\u{e9}",
        "\t",
        "\r",
        "\x08",
    ])
    .prop_map(|s| s.as_bytes().to_vec());
    let piece = prop_oneof![
        4 => pieces,
        1 => any::<u8>().prop_map(|b| vec![b]),
    ];
    prop::collection::vec(piece, 0..60).prop_map(|p| p.concat())
}

fn plain_text<S: Styler>(styler: &S, line: &[u8]) -> String {
    let mut text = String::new();
    styler.plain_text(line, &mut text);
    text
}

proptest! {
    /// Lines styled one after another, coloured or plain, show their plain
    /// text with no control character but a tab; the places the walk finds go
    /// forward a piece at a time, the bytes up to each show as the text up to
    /// it, and the last is the whole line. Advanced over instead of styled,
    /// they leave the same state.
    #[test]
    fn the_text_shown_is_the_plain_text_and_the_walk_finds_its_bytes(
        lines in prop::collection::vec(line(), 1..6),
    ) {
        let lines: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
        for (line, coloured) in
            lines.iter().zip(style_lines(&AnsiStyler, &lines))
        {
            let mut plain = StyledLine::default();
            PlainStyler.style(line, &mut (), &mut plain);
            for (text, shown) in [
                (plain_text(&AnsiStyler, line), coloured.text()),
                (plain_text(&PlainStyler, line), plain.text()),
            ] {
                prop_assert_eq!(text.as_str(), shown);
                prop_assert!(
                    !text.chars().any(|c| c.is_control() && c != '\t'),
                    "{:?}",
                    text
                );
            }
            prop_assert_eq!(check_walk_display(&AnsiStyler, line), Ok(()));
            prop_assert_eq!(check_walk_display(&PlainStyler, line), Ok(()));
        }
        let (mut styled, mut advanced) =
            (AnsiStyler.initial(), AnsiStyler.initial());
        for line in &lines {
            AnsiStyler.style(line, &mut styled, &mut StyledLine::default());
            AnsiStyler.advance(line, &mut advanced);
            prop_assert_eq!(&advanced, &styled);
        }
    }
}

#[test]
fn the_git_fixtures_look_like_less_r_and_search_finds_only_the_text_shown() {
    use Color::*;
    let log_doc = opened(&fixture("git-log-p.ansi"));
    let log = blocks(&*log_doc);
    let diff = blocks(&*opened(&fixture("git-diff.ansi")));
    let line = |lines: &[Vec<(String, Style)>], start: &str| {
        lines
            .iter()
            .find(|l| text(l).starts_with(start))
            .unwrap_or_else(|| panic!("no line starts with {start:?}"))
            .clone()
    };

    // `git log -p`: the commit line yellow, the file header bold, the hunk
    // header cyan and the function after it plain, removed lines red, added
    // green and context plain.
    assert_eq!(
        line(&log, "commit 90dcbee"),
        [run(
            "commit 90dcbeeb0608d6019b732ca671e7845549787432",
            fg(Yellow)
        )]
    );
    let commits: Vec<_> = log
        .iter()
        .filter(|l| text(l).starts_with("commit "))
        .collect();
    assert_eq!(commits.len(), 3);
    assert!(commits.iter().all(|l| l.len() == 1 && l[0].1 == fg(Yellow)));
    assert_eq!(
        line(&log, "Author: "),
        [run("Author: Anonymous <anonymous@example.net>", PLAIN)]
    );
    assert_eq!(
        line(&log, "diff --git a/README.md"),
        [run(
            "diff --git a/README.md b/README.md",
            with(Modifier::BOLD)
        )]
    );
    assert_eq!(
        line(&log, "@@ -177,7 +177,8 @@"),
        [
            run("@@ -177,7 +177,8 @@", fg(Cyan)),
            run(
                " turns that off, and `--scrollbar` adds a scrollbar for \
                 long files.",
                PLAIN
            ),
        ]
    );
    assert_eq!(
        line(&log, "-said why"),
        [run(
            "-said why when it happened) and the colours are no longer kept \
             right.",
            fg(Red)
        )]
    );
    assert_eq!(
        line(&log, "+said why"),
        [run(
            "+said why when it happened) and the colours are no longer kept \
             right, until it \
             starts again or the",
            fg(Green)
        )]
    );

    // `git diff`: source text that spells escapes out stays as it is written.
    assert_eq!(
        line(&diff, "@@ -21,6 +21,8 @@"),
        [
            run("@@ -21,6 +21,8 @@", fg(Cyan)),
            run(r#" const TITLE_PUSH: &[u8] = b"\x1b[22;2t";"#, PLAIN),
        ]
    );
    assert_eq!(
        line(&diff, "+const PROGRESS_BUSY"),
        [run(
            r#"+const PROGRESS_BUSY: &[u8] = b"\x1b]9;4;3;\x1b\\";"#,
            fg(Green)
        )]
    );

    // few understands every sequence git wrote: none is left to show as
    // `^[`.
    for lines in [&log, &diff] {
        assert!(lines.iter().flatten().all(|(_, style)| *style != MARKER));
    }

    // Search finds the text shown, never the escapes.
    let first = log_doc.first().unwrap();
    let hits = |pattern: &str| {
        let query = Query::new(pattern, CaseMode::Sensitive).unwrap();
        let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
        let mut hits = Vec::new();
        log_doc.search(
            &query,
            Anchor::start(first),
            Direction::Forward,
            &cancel,
            &mut |m| {
                hits.push(m);
                Flow::Continue
            },
        );
        hits
    };
    let commits = hits("^commit [0-9a-f]{40}$");
    assert_eq!(commits.len(), 3);
    assert!(commits.iter().all(|m| m.anchor.offset == 0 && m.len == 47));
    assert!(hits("\\[3[0-9]m").is_empty());
    assert!(hits("\x1b").is_empty());
}

/// Claims every file by its name.
struct ByName;

impl Format for ByName {
    fn name(&self) -> &'static str {
        "by-name"
    }
    fn detect(&self, _: &Probe) -> Option<Confidence> {
        Some(Confidence::Extension)
    }
    fn open(
        &self,
        _: Input,
        _: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        Err(OpenError::NoFormat)
    }
}

/// Counts what a highlighter reports.
fn counting() -> (few_doc::Notify, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    (
        Arc::new(move |_| {
            seen.fetch_add(1, Ordering::Relaxed);
        }),
        count,
    )
}

#[test]
fn coloured_input_opens_in_colour_and_plain_input_stays_plain_text() {
    let named = Registry::new()
        .with(ByName)
        .with(AnsiFormat)
        .with(TextFormat);
    let path = std::path::Path::new("main.rs");
    let detect = |head: &[u8]| {
        named
            .detect(&Probe {
                path: Some(path),
                head,
            })
            .map(|f| f.name())
    };
    // Colours in the content beat a name; without them the name decides.
    assert_eq!(detect(b"\x1b[32mok\x1b[m\n"), Some("ansi"));
    assert_eq!(detect(b"fn main() {}\n"), Some("by-name"));

    // A coloured stream gets a highlighter to carry its colours; plain text
    // has none to run.
    let coloured = opened(b"\x1b[31mred\nstill red\n");
    let (notify, _) = counting();
    assert!(coloured.start_styling(notify).is_some());
    let mut head = b"plain\n".repeat(64 * 1024 / 6 + 1);
    head.extend_from_slice(b"\x1b[31mtoo late to count\n");
    let plain = opened(&head);
    let (notify, reports) = counting();
    assert!(plain.start_styling(notify).is_none());
    assert_eq!(reports.load(Ordering::Relaxed), 0);
    let last = blocks(&*plain).pop().unwrap();
    assert_eq!(text(&last), "^[[31mtoo late to count");
}

// ---- links ----

#[test]
fn hyperlink_table() {
    let rows: &[(&[u8], Option<Hyperlink>)] = &[
        // A target opens a link, whatever the parameters before it.
        (b"8;;https://x", Some(Hyperlink::Open(b"https://x"))),
        (b"8;id=a:b;https://x", Some(Hyperlink::Open(b"https://x"))),
        // Only the first two semicolons separate: the target keeps the ones
        // it holds.
        (
            b"8;;https://x/a;b?c=d;e",
            Some(Hyperlink::Open(b"https://x/a;b?c=d;e")),
        ),
        // No target closes the link open, with parameters or without.
        (b"8;id=1;", Some(Hyperlink::Close)),
        // Any other OSC is no link: a title, a number that starts with 8, an
        // OSC 8 without its target part.
        (b"0;title", None),
        (b"8", None),
        (b"80;x", None),
        (b"8;id=1", None),
    ];
    for &(osc, want) in rows {
        assert_eq!(
            hyperlink(osc),
            want,
            "{:?}",
            String::from_utf8_lossy(osc)
        );
    }
}

// ---- the bytes behind the text shown ----

#[test]
fn a_place_in_the_text_shown_is_found_in_the_bytes_and_back() {
    // `commit 123`, coloured: `commit` yellow, `3` red.
    let bytes = b"\x1b[33mcommit\x1b[m 12\x1b[31m3\x1b[m\nnext\n";
    let doc = opened(bytes);
    let [first, second] = ids(&*doc)[..] else {
        panic!("two lines")
    };
    assert_eq!(second, BlockId(27));
    let at = |block, offset| Anchor { block, offset };
    // Where the text shown reaches an offset, in the bytes: past the
    // sequences that end there (they show nothing), up to the line's end at
    // most.
    for (offset, byte) in [(0, 5), (6, 14), (9, 22), (10, 26), (99, 26)] {
        assert_eq!(
            doc.byte_at(at(first, offset)),
            Some(byte),
            "offset {offset}"
        );
    }
    assert_eq!(doc.byte_at(at(second, 2)), Some(29));
    // And back: where a byte shows; a byte inside a sequence where the text
    // goes on after it; the new line where its line's text ends.
    for (byte, anchor) in [
        (3, at(first, 0)),
        (12, at(first, 6)),
        (25, at(first, 10)),
        (26, at(first, 10)),
        (27, at(second, 0)),
    ] {
        assert_eq!(doc.anchor_at(byte), Some(anchor), "byte {byte}");
    }
    // The end itself is where the last line's text ends; past it is nothing.
    let end = bytes.len() as u64;
    assert_eq!(doc.anchor_at(end), Some(at(second, 4)));
    assert_eq!(doc.anchor_at(end + 1), None, "past the end");
    // So is the end of text without a last new line, after a colour code.
    let doc = opened(b"\x1b[31mred");
    assert_eq!(doc.anchor_at(8), Some(at(BlockId(0), 3)));
    assert_eq!(opened(b"").anchor_at(0), None, "nothing there");

    // A line longer than a block goes on in the next one, which has its own
    // offsets.
    let doc = opened(&[b'x'; 70_000]);
    let blocks = ids(&*doc);
    assert!(blocks.len() > 1, "a long line is cut into blocks");
    let cut = blocks[1];
    assert_eq!(doc.anchor_at(cut.0 + 10), Some(at(cut, 10)));
    let before = u32::try_from(cut.0 - 1).unwrap();
    assert_eq!(doc.anchor_at(cut.0 - 1), Some(at(blocks[0], before)));
    assert_eq!(doc.byte_at(at(cut, 10)), Some(cut.0 + 10));
}

#[test]
fn a_sequence_the_end_of_what_came_cuts_short_is_found_where_it_starts() {
    // (what came, where a sequence it cuts short starts)
    let rows: Vec<(Vec<u8>, Option<usize>)> = vec![
        (b"".to_vec(), None),
        // An ESC, a CSI, an OSC, another string or a short escape waiting for
        // its end.
        (b"\x1b".to_vec(), Some(0)),
        (b"\x1b[31mred\x1b[0".to_vec(), Some(8)),
        (b"x\x1b]0;a title".to_vec(), Some(1)),
        (b"\x1b]8;;http://x\x1b".to_vec(), Some(0)),
        (b"\x1bPdata".to_vec(), Some(0)),
        (b"\x1b(".to_vec(), Some(0)),
        // Complete: nothing more changes them.
        (b"a\x1b[1;31m".to_vec(), None),
        (b"\x1bPdata\x1b\\".to_vec(), None),
        // Broken already, by a byte no sequence holds, or a string's ESC not
        // followed by `\`.
        (b"\x1b[3\x01".to_vec(), None),
        (b"\x1b]0;t\x1bx".to_vec(), None),
        // The first broken by the next ESC, which is cut short itself.
        (b"\x1b[3\x1b[4".to_vec(), Some(3)),
    ];
    for (came, want) in rows {
        assert_eq!(
            cut_short(&came),
            want,
            "{:?}",
            String::from_utf8_lossy(&came)
        );
    }
}

/// What can end a sequence cut short: an SGR's (or a short escape's) final
/// byte, an OSC's BEL, a string terminator, the `\` a string's ESC waits for.
const ENDINGS: [&[u8]; 4] = [b"m", b"\x07", b"\x1b\\", b"\\"];

/// The escape sequences of `bytes`, each with where it starts and ends.
fn sequences(bytes: &[u8]) -> Vec<(usize, usize, Piece<'_>)> {
    let mut found = Vec::new();
    let mut pieces = pieces(bytes);
    let mut from = 0;
    while let Some(piece) = pieces.next() {
        let to = pieces.offset();
        if !matches!(piece, Piece::Text(_)) {
            found.push((from, to, piece));
        }
        from = to;
    }
    found
}

proptest! {
    /// Where nothing is cut short, more bytes never change the sequences of
    /// what came; where a sequence is cut short, they are all before it, and
    /// an ending makes one of what starts there.
    #[test]
    fn more_bytes_change_only_a_sequence_cut_short(
        came in line(),
        more in line(),
    ) {
        let cut = cut_short(&came);
        let settled = cut.unwrap_or(came.len());
        let before: Vec<_> = sequences(&came)
            .into_iter()
            .filter(|s| s.0 < settled)
            .collect();
        prop_assert!(sequences(&came).iter().all(|s| s.1 <= settled));
        for tail in ENDINGS.iter().copied().chain([more.as_slice()]) {
            let longer = [came.as_slice(), tail].concat();
            let after: Vec<_> = sequences(&longer)
                .into_iter()
                .filter(|s| s.0 < settled)
                .collect();
            prop_assert_eq!(&after, &before, "{:?}", tail);
        }
        if let Some(at) = cut {
            prop_assert_eq!(came[at], 0x1b);
            let completed = ENDINGS.iter().any(|ending| {
                let longer = [came.as_slice(), ending].concat();
                sequences(&longer)
                    .iter()
                    .any(|s| s.0 == at && s.1 == longer.len())
            });
            prop_assert!(completed, "nothing ends what starts at {}", at);
        }
    }
}
