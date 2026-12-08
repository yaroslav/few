//! Manual pages: bold and underline from overstrikes, colours and attributes
//! from SGR sequences, the colours the `Manpage` syntax gives what it reads
//! (headings, options, references to other pages) and the looks
//! `LESS_TERMCAP_md` and `LESS_TERMCAP_us` give bold and underline, and which
//! input counts as a manual page.
//!
//! `tests/fixtures/lsdemo.1` is a manual page of a made-up command, written
//! for these tests. `lsdemo.man` is that page as `man` hands it to a pager on
//! a system that formats with mandoc, made with:
//!
//! ```text
//! mandoc -T ascii -I os=Example tests/fixtures/lsdemo.1 \
//!   > tests/fixtures/lsdemo.man
//! ```
//!
//! `lsdemo-sgr.man` is part of the same page written by hand as groff's
//! grotty writes it with SGR sequences: bold `ESC[1m` and underline `ESC[4m`,
//! ended by `ESC[22m` and `ESC[24m` within a line and by `ESC[0m` only at its
//! end; bold kept across a move to the right; from bold to underline,
//! `ESC[4m` before `ESC[22m`; a link as an OSC 8. Made with:
//!
//! ```text
//! printf '%b\n' \
//!   'LSDEMO(1)                   General Commands Manual                  '\
//! 'LSDEMO(1)' \
//!   '' \
//!   '\033[1mNAME\033[0m' \
//!   '       lsdemo - list the entries of a directory, an example page' \
//!   '' \
//!   '\033[1mSYNOPSIS\033[0m' \
//!   '       \033[1mlsdemo \033[22m[\033[1m-aFlr\033[22m] [\033[1m-c '\
//! '\033[4m\033[22mcolumns\033[24m] [\033[1m-s '\
//! '\033[4m\033[22msort_key\033[24m] [\033[1m-w '\
//! '\033[4m\033[22mwidth\033[24m]' \
//!   '              [\033[4mdirectory\033[24m ...]' \
//!   '' \
//!   '\033[1mDESCRIPTION\033[0m' \
//!   '       The \033[1mlsdemo \033[22mutility lists the entries of each '\
//! '\033[4mdirectory\033[24m named, or' \
//!   '       of the current directory when none is named.' \
//!   '' \
//!   '       \033[1m-a     \033[22mInclude the entries whose names begin '\
//! 'with a dot.' \
//!   '' \
//!   '       \033[1m-c \033[4m\033[22mcolumns\033[0m' \
//!   '              Lay the entries out in at most \033[4mcolumns\033[24m '\
//! 'columns.' \
//!   '' \
//!   '       \033[1m-s \033[4m\033[22msort_key\033[0m' \
//!   '              Sort  the  entries by \033[4msort_key\033[24m, one of '\
//! '\033[1mby_name\033[22m, \033[1mby_size\033[22m or' \
//!   '              \033[1mby_time\033[22m.' \
//!   '' \
//!   '\033[1mSEE ALSO\033[0m' \
//!   '       \033[1mls\033[22m(1), \033[1mstat\033[22m(1), and the example '\
//! 'site at' \
//!   '       \033]8;;https://example.net/lsdemo\033\\https://example.net/ls'\
//! 'demo\033]8;;\033\\.' \
//!   '' \
//!   'Example                         October 6, 2026                      '\
//! 'LSDEMO(1)' \
//!   > tests/fixtures/lsdemo-sgr.man
//! ```

use encoding_rs::{UTF_16LE, WINDOWS_1252};
use few_doc::{
    Anchor, BlockId, Cancel, CaseMode, Direction, Document, Flow, HeadingAt,
    Query, Refresh, StyledLine, Styler, check_walk_display,
};
use few_fmt_man::{
    HighlightedManStyler, ManFormat, ManLooks, ManStyler, has_overstrikes,
    is_sgr_man_page,
};
use few_fmt_syntax::{SyntaxAssets, global};
use few_fmt_text::{AnsiFormat, MARKER_STYLE, TextFormat};
use few_format::{
    EncodingSetting, Format, Input, OpenCx, Probe, Registry, TextEncoding,
};
use few_stream::{ByteStore, MemStore, StreamDocument};
use proptest::prelude::*;
use ratatui_core::style::{Color, Modifier, Style};
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

/// Text nothing has styled, as plain text has it.
const PLAIN: Style = Style::new();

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

/// A control character or an invalid byte: reverse video, as plain text shows
/// it.
const MARKER: Style = Style::new().add_modifier(Modifier::REVERSED);

const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

const UNDERLINED: Style = Style::new().add_modifier(Modifier::UNDERLINED);

const BOTH: Style =
    Style::new().add_modifier(Modifier::BOLD.union(Modifier::UNDERLINED));

/// `lines` styled one after another by `styler`, each from the state the ones
/// before it left.
fn style_lines<S: Styler>(styler: &S, lines: &[&[u8]]) -> Vec<StyledLine> {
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
    style_lines(&ManStyler, &[line]).remove(0)
}

/// A styled line's runs of text and their styles: its spans, those next to
/// each other in one style taken together (coloured text keeps a link's text
/// in spans of its own).
fn runs(line: &StyledLine) -> Vec<(String, Style)> {
    let mut runs: Vec<(String, Style)> = Vec::new();
    for s in line.spans() {
        let text = &line.text()[s.range.start as usize..s.range.end as usize];
        match runs.last_mut() {
            Some((run, style)) if *style == s.style => run.push_str(text),
            _ => runs.push((text.to_owned(), s.style)),
        }
    }
    runs
}

/// A run, as the tests write them.
fn run(text: &str, style: Style) -> (String, Style) {
    (text.to_owned(), style)
}

fn text(runs: &[(String, Style)]) -> String {
    runs.iter().map(|(text, _)| text.as_str()).collect()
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

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The formats a pager picks from: manual pages first (coloured in the `ansi`
/// syntax theme), then coloured text, then plain text.
fn registry() -> Registry {
    Registry::new()
        .with(ManFormat::default())
        .with(AnsiFormat)
        .with(TextFormat)
}

/// `bytes` as a stream, opened as the format named `format`, or the one
/// detection picks.
fn opened(bytes: &[u8], format: Option<&str>) -> Arc<dyn Document> {
    registry()
        .open(stream(bytes), &OpenCx::default(), format)
        .unwrap()
}

/// `bytes` as a manual page in its bold and underline alone, without the
/// syntax's colours.
fn plain_page(bytes: &[u8]) -> Arc<dyn Document> {
    Arc::new(StreamDocument::new(
        Arc::new(MemStore::new(bytes.to_vec())),
        ManStyler,
    ))
}

/// The block of `lines` whose text is `want`.
fn line_of(
    lines: &[Vec<(String, Style)>],
    want: &str,
) -> Vec<(String, Style)> {
    lines
        .iter()
        .find(|l| text(l) == want)
        .unwrap_or_else(|| panic!("no line {want:?}"))
        .clone()
}

/// Where `pattern` matches `doc`, as (block, offset, length), from the first
/// block on.
fn hits(doc: &dyn Document, pattern: &str) -> Vec<(BlockId, u32, u32)> {
    let query = Query::new(pattern, CaseMode::Sensitive).unwrap();
    let cancel = Cancel::new(Arc::new(AtomicU64::new(0)));
    let mut hits = Vec::new();
    doc.search(
        &query,
        Anchor::start(doc.first().unwrap()),
        Direction::Forward,
        &cancel,
        &mut |m| {
            hits.push((m.anchor.block, m.anchor.offset, m.len));
            Flow::Continue
        },
    );
    hits
}

/// A line and the runs it shows.
type Shows = (&'static [u8], &'static [(&'static str, Style)]);

#[test]
fn overstrikes_show_as_bold_and_underline() {
    const RED_BOLD: Style = PLAIN.fg(Color::Red).add_modifier(Modifier::BOLD);
    let rows: &[Shows] = &[
        // A character struck twice is bold, and so is one struck three times
        // (embossed); struck with an underscore, before it or after it,
        // underlined; an underscore, then the character twice, both.
        (b"N\x08NA\x08AM\x08ME\x08E", &[("NAME", BOLD)]),
        (b"_\x08f_\x08i_\x08l_\x08e", &[("file", UNDERLINED)]),
        (b"_\x08b\x08b_\x08i\x08i", &[("bi", BOTH)]),
        // A plus struck by an o, either way round, is a bullet; struck twice
        // over it is bold, with an underscore underlined.
        (b"+\x08o item", &[("\u{2022} item", PLAIN)]),
        // An underscore struck by an underscore takes the look of the
        // overstrike before it on the line (underlined in an underlined word,
        // bold in a bold one, both after both), and is bold when none came
        // before.
        (
            b"_\x08s_\x08o_\x08r_\x08t_\x08__\x08k_\x08e_\x08y",
            &[("sort_key", UNDERLINED)],
        ),
        (b"_\x08_e\x08ex\x08xi\x08it\x08t", &[("_exit", BOLD)]),
        // A later character covers an earlier one, as on a terminal. mandoc
        // writes an accented letter as its accent struck by the letter: a
        // bold é, an underlined ï.
        (b"a\x08b", &[("b", PLAIN)]),
        // A decomposed character is struck code point by code point, not as
        // one: its combining mark is covered by the letter, which shows
        // twice. grotty and mandoc never write one.
        ("e\u{301}\x08e\u{301}".as_bytes(), &[("ee\u{301}", PLAIN)]),
        // A backspace with nothing to overstrike, or nothing to strike it
        // with, shows as `^H`.
        (b"\x08x", &[("^H", MARKER), ("x", PLAIN)]),
        // Other controls, invalid bytes and a CR show as plain text shows
        // them, between overstrikes too.
        (
            b"N\x08N\x01_\x08x\xff\r",
            &[
                ("N", BOLD),
                ("^A", MARKER),
                ("x", UNDERLINED),
                ("<FF>^M", MARKER),
            ],
        ),
        // SGR sequences colour overstruck text too, and add their own
        // attributes.
        (
            b"\x1b[31mN\x08NO\x08O\x1b[0m!",
            &[("NO", RED_BOLD), ("!", PLAIN)],
        ),
        // An overstrike doesn't reach across an escape sequence.
        (
            b"a\x1b[1m\x08a",
            &[("a", PLAIN), ("^H", MARKER), ("a", BOLD)],
        ),
    ];
    for &(line, want) in rows {
        let want: Vec<_> = want.iter().map(|&(t, s)| run(t, s)).collect();
        assert_eq!(runs(&style_line(line)), want, "{line:?}");
        let mut plain = String::new();
        ManStyler.plain_text(line, &mut plain);
        assert_eq!(plain, text(&want), "{line:?}");
    }
}

#[test]
fn search_and_places_go_by_the_text_shown_never_the_backspaces() {
    // Pages as they open, coloured: the colours change nothing search finds.
    let doc = opened(
        b"N\x08NA\x08AM\x08ME\x08E\n     _\x08f_\x08i_\x08l_\x08e\n",
        None,
    );
    let first = doc.first().unwrap();
    // Where `NAME`'s third letter starts in the bytes, and back.
    let at = |offset| Anchor {
        block: first,
        offset,
    };
    assert_eq!(doc.byte_at(at(2)), Some(6));
    assert_eq!(doc.anchor_at(7), Some(at(2)));
    assert_eq!(hits(&*doc, "NAME"), [(first, 0, 4)]);
    assert_eq!(hits(&*doc, "file").len(), 1);
    assert!(hits(&*doc, "NNAA").is_empty());
    assert!(hits(&*doc, "\x08").is_empty());

    let page = opened(&fixture("lsdemo.man"), None);
    assert_eq!(hits(&*page, "^NAME$").len(), 1);
    assert_eq!(hits(&*page, r"-s sort_key\]").len(), 1);
}

/// A page's bytes as a pipe brings them: a refresh takes in what came, and
/// all of it is there once it ended. It counts the bytes read on the thread
/// that made it, a viewer's, and how far any read went; it may hold the first
/// read made on another thread.
struct Coming {
    bytes: RwLock<Vec<u8>>,
    /// What the last refresh took in.
    len: AtomicU64,
    ended: AtomicBool,
    asker: ThreadId,
    asked: AtomicU64,
    furthest: Arc<AtomicU64>,
    /// Told when the first read on another thread starts, which then waits to
    /// be let go.
    held: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl Coming {
    fn new(bytes: Vec<u8>, ended: bool) -> Arc<Coming> {
        Arc::new(Coming {
            len: AtomicU64::new(bytes.len() as u64),
            bytes: RwLock::new(bytes),
            ended: AtomicBool::new(ended),
            asker: std::thread::current().id(),
            asked: AtomicU64::new(0),
            furthest: Arc::new(AtomicU64::new(0)),
            held: Mutex::new(None),
        })
    }

    /// Holds the first read on a thread other than the one that made it: the
    /// first channel tells it started, and it goes on once the second is sent
    /// to.
    fn hold_beside(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started, told) = mpsc::channel();
        let (release, held) = mpsc::channel();
        *self.held.lock().unwrap() = Some((started, held));
        (told, release)
    }

    /// The page from now on is `bytes`, taken in at the next refresh.
    fn set(&self, bytes: &[u8]) {
        *self.bytes.write().unwrap() = bytes.to_vec();
    }
}

impl ByteStore for Coming {
    fn len(&self) -> u64 {
        self.len.load(SeqCst)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if std::thread::current().id() != self.asker {
            let held = self.held.lock().unwrap().take();
            if let Some((started, held)) = held {
                started.send(()).unwrap();
                held.recv().unwrap();
            }
        }
        let bytes = self.bytes.read().unwrap();
        let end = bytes.len().min(self.len() as usize);
        let start = (offset as usize).min(end);
        let n = buf.len().min(end - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        if std::thread::current().id() == self.asker {
            self.asked.fetch_add(n as u64, SeqCst);
        }
        self.furthest.fetch_max((start + n) as u64, SeqCst);
        Ok(n)
    }

    fn refresh(&self) -> io::Result<Refresh> {
        let now = self.bytes.read().unwrap().len() as u64;
        Ok(match now.cmp(&self.len.swap(now, SeqCst)) {
            std::cmp::Ordering::Equal => Refresh::Unchanged,
            std::cmp::Ordering::Greater => Refresh::Grew,
            std::cmp::Ordering::Less => Refresh::Shrank,
        })
    }

    fn is_complete(&self) -> bool {
        self.ended.load(SeqCst)
    }
}

/// What `coming` brings, opened as a manual page.
fn page_of(coming: &Arc<Coming>) -> Arc<dyn Document> {
    let store: Arc<dyn ByteStore> = coming.clone();
    let input = Input::Stream {
        store,
        name: "stdin".to_owned(),
        hint: None,
    };
    ManFormat::default()
        .open(input, &OpenCx::default())
        .unwrap()
}

/// `text` in bold as overstrikes write it: each character but a space struck
/// by itself.
fn struck(text: &str) -> String {
    (text.chars())
        .map(|c| {
            if c == ' ' {
                " ".into()
            } else {
                format!("{c}\x08{c}")
            }
        })
        .collect()
}

/// A document's headings now, as (level, title, where its line starts).
fn listed(doc: &dyn Document) -> Vec<(u8, String, u64)> {
    let list = doc.headings().expect("a manual page has headings").list();
    (list.iter())
        .map(|h| match h.at {
            HeadingAt::Text(Anchor { block, offset: 0 }) => {
                (h.level, h.title.to_string(), block.0)
            }
            at => panic!("{} is at {at:?}", h.title),
        })
        .collect()
}

#[test]
fn a_pages_sections_are_its_headings_found_as_it_arrives() {
    // The sections of the mandoc and the grotty pages: lines bold at the left
    // edge, each where a block of the page starts. The title line and the
    // footer are not bold.
    let sections = |names: &[(&str, u64)]| -> Vec<(u8, String, u64)> {
        (names.iter())
            .map(|&(name, at)| (1, name.to_owned(), at))
            .collect()
    };
    let mandoc = opened(&fixture("lsdemo.man"), None);
    let want = sections(&[
        ("NAME", 80),
        ("SYNOPSIS", 169),
        ("DESCRIPTION", 367),
        ("ENVIRONMENT", 2084),
        ("EXIT STATUS", 2327),
        ("EXAMPLES", 2443),
        ("SEE ALSO", 2664),
        ("HISTORY", 2708),
    ]);
    assert_eq!(listed(&*mandoc), want);
    let blocks = ids(&*mandoc);
    assert!(want.iter().all(|h| blocks.contains(&BlockId(h.2))));
    let grotty = opened(&fixture("lsdemo-sgr.man"), None);
    let want = sections(&[
        ("NAME", 80),
        ("SYNOPSIS", 159),
        ("DESCRIPTION", 348),
        ("SEE ALSO", 861),
    ]);
    assert_eq!(listed(&*grotty), want);

    // A subsection three columns in, and one with a word in italic; an
    // option's tag, bold seven in, a line less than half bold and a line bold
    // but for its first word are none. The last line has no line end.
    let italic = |text: &str| -> String {
        text.chars().map(|c| format!("_\x08{c}")).collect()
    };
    let page = [
        "PAGE(1)   General Commands Manual   PAGE(1)\n".to_owned(),
        "\n".to_owned(),
        struck("NAME") + "\n",
        "       page - a page made for this test\n".to_owned(),
        "\n".to_owned(),
        struck("OPTIONS") + "\n",
        "   ".to_owned() + &struck("Common") + "\n",
        "       ".to_owned() + &struck("-a") + "\n",
        "              Every entry.\n".to_owned(),
        "   ".to_owned() + &struck("Reading") + " " + &italic("files") + "\n",
        struck("Some") + " words plain\n",
        "plain ".to_owned() + &struck("THEN BOLD") + "\n",
        "\n".to_owned(),
        struck("SEE ALSO"),
    ]
    .concat()
    .into_bytes();
    let all = vec![
        (1, "NAME".to_owned(), 45),
        (1, "OPTIONS".to_owned(), 99),
        (2, "Common".to_owned(), 121),
        (2, "Reading files".to_owned(), 184),
        (1, "SEE ALSO".to_owned(), 283),
    ];
    assert_eq!(listed(&*opened(&page, None)), all);
    // In another encoding, a title as the page shows it; UTF-16 has no
    // headings.
    let in_encoding = |encoding, bytes: &[u8]| {
        let encoding =
            TextEncoding::tell(EncodingSetting::Named(encoding), bytes, true);
        (ManFormat::default())
            .open(stream(bytes), &OpenCx { encoding })
            .unwrap()
    };
    let etat = b"N\x08NA\x08AM\x08ME\x08E\n\xc9\x08\xc9T\x08TA\x08AT\x08T\n";
    assert_eq!(
        listed(&*in_encoding(WINDOWS_1252, etat)),
        [(1, "NAME".to_owned(), 0), (1, "\u{c9}TAT".to_owned(), 13)]
    );
    let utf16: Vec<u8> = (String::from_utf8_lossy(etat).encode_utf16())
        .flat_map(u16::to_le_bytes)
        .collect();
    assert!(in_encoding(UTF_16LE, &utf16).headings().is_none());

    // As it arrives: a line cut in two counts once its end came, the last
    // line once all of the page is there, and while nothing new came the list
    // is the same.
    let coming = Coming::new(Vec::new(), false);
    let doc = page_of(&coming);
    let headings = doc.headings().expect("a manual page has headings");
    assert!(headings.list().is_empty());
    let grow = |upto: usize| {
        coming.set(&page[..upto]);
        doc.refresh();
        listed(&*doc)
    };
    assert_eq!(grow(110), all[..1]);
    let before = headings.list();
    assert!(Arc::ptr_eq(&before, &headings.list()));
    assert_eq!(grow(213), all[..3]);
    assert_eq!(grow(page.len()), all[..4]);
    coming.ended.store(true, SeqCst);
    assert_eq!(listed(&*doc), all);
    // Written anew, shorter: its own headings.
    let shorter = struck("NAME") + "\n   " + &struck("Other") + "\n";
    coming.set(shorter.as_bytes());
    assert_eq!(doc.refresh(), Refresh::Shrank);
    assert_eq!(
        listed(&*doc),
        [(1, "NAME".to_owned(), 0), (2, "Other".to_owned(), 13)]
    );

    // 64 MiB of lines in SGR bold at the left edge: looked through no further
    // than its first 16 MiB, at most 1 MiB of it on the thread that asks at
    // each look, the rest beside it.
    let line = format!("\x1b[1m{}\x1b[0m\n", "B".repeat(1012));
    let coming = Coming::new(
        line.repeat((64 << 20) / line.len() + 1).into_bytes(),
        true,
    );
    let doc = page_of(&coming);
    let headings = doc.headings().expect("a manual page has headings");
    let started = Instant::now();
    let list = loop {
        let asked = coming.asked.load(SeqCst);
        let list = headings.list();
        let read = coming.asked.load(SeqCst) - asked;
        assert!(read <= 1 << 20, "{read} bytes read on the asking thread");
        // The lines that end within 16 MiB, 1,021 bytes each.
        if list.len() >= 16_432 {
            break list;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{}",
            list.len()
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(list.len(), 16_432);
    let last = list.last().unwrap();
    assert_eq!(
        last.at,
        HeadingAt::Text(Anchor::start(BlockId(16_431 * 1021)))
    );
    assert_eq!(&*last.title, "B".repeat(1012));
    assert!(coming.furthest.load(SeqCst) <= 16 << 20);

    // Dropped while the thread beside reads: it reads no further than the
    // piece it is at and lets go of the page.
    drop((list, headings, doc, coming));
    let coming = Coming::new(
        line.repeat((64 << 20) / line.len() + 1).into_bytes(),
        true,
    );
    let (started, release) = coming.hold_beside();
    let (furthest, page) =
        (Arc::clone(&coming.furthest), Arc::downgrade(&coming));
    let doc = page_of(&coming);
    drop(coming);
    doc.headings().expect("a manual page has headings").list();
    started.recv().expect("the thread beside reads on");
    drop(doc);
    release.send(()).unwrap();
    let started = Instant::now();
    while page.upgrade().is_some() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the page is held"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // The first MiB on the asking thread, the next beside it, and no more.
    assert!(furthest.load(SeqCst) <= 2 << 20, "{furthest:?}");
}

#[test]
fn a_manual_page_is_told_by_a_real_overstrike_pair_or_sgr_under_its_title() {
    {
        let rows: &[(&[u8], bool)] = &[
            // The same character on both sides of a backspace, or an
            // underscore on one side.
            (b"N\x08NAME\n", true),
            ("\u{e9}\x08\u{e9}".as_bytes(), true),
            // A backspace at the start of the input or of a line, or at its
            // end; different characters (a bullet is no pair on its own);
            // controls, spaces or invalid bytes on either side.
            (b"a\x08b", false),
            // Typing an underscore and rubbing it out, or rubbing out a
            // space.
            (b"name_\x08 \x08", false),
            // With colours, a pair still counts.
            (b"\x1b[1mb\x08bold\x1b[0m\n", true),
            // An escape sequence's last byte is struck by nothing: `ESC ( B`
            // takes its B with it.
            (b"\x1b(B\x08B", false),
            // A binary head (it has a NUL byte) is not text, whatever it
            // holds.
            (b"N\x08N\0", false),
        ];
        for &(head, want) in rows {
            assert_eq!(has_overstrikes(head), want, "{head:?}");
        }

        // Overstrikes make a manual page, with colours or without, and so do
        // a manual page's title and SGR bold; other colours are coloured
        // text, and anything else plain text.
        let formats = registry();
        let detect = |head: &[u8]| {
            formats
                .detect(&Probe { path: None, head })
                .map(|format| format.name())
        };
        assert_eq!(detect(&fixture("lsdemo.man")), Some("man"));
        assert_eq!(detect(&fixture("lsdemo-sgr.man")), Some("man"));
        assert_eq!(detect(b"\x1b[1mbold\x1b[0m\n"), Some("ansi"));
        assert_eq!(detect(b"a\x08b\n"), Some("text"));
    }

    {
        let title = "LS(1)   User Commands   LS(1)";
        let page = |first: &str| {
            format!("{first}\n\n\x1b[1mNAME\x1b[0m\n       ls - list\n")
        };
        let rows: &[(String, bool)] = &[
            (page(title), true),
            // Blank lines before it, spaces around it, a CRLF, a long title,
            // a section with a letter after its number; the title among the
            // first three lines that hold anything.
            (format!("\n  \n{}", page(&format!("  {title}  \r"))), true),
            (
                page("printf(3p)  POSIX Programmer's Manual  printf(3p)"),
                true,
            ),
            (
                format!("Formatted for you\nby a script\n{}", page(title)),
                true,
            ),
            (format!("one\ntwo\nthree\n{}", page(title)), false),
            // Escape sequences in the title don't count.
            (page("\x1b[1mLS(1)\x1b[0m   User Commands   LS(1)"), true),
            // Not a title: names that differ, no section number, a single
            // space, nothing between, one name only.
            (page("LS(1)   User Commands   DIR(1)"), false),
            (page("LS(x)   User Commands   LS(x)"), false),
            (page("LS(1) User Commands   LS(1)"), false),
            (page("LS(1)      LS(1)"), false),
            (page("commit 1a2b3c4 (HEAD -> main)"), false),
            // Under a title, only an SGR sequence that turns bold, underline
            // or italic on counts; and never with a NUL byte.
            (format!("{title}\n\x1b[3mfile\x1b[23m\n"), true),
            (format!("{title}\n\x1b[1;31merror\x1b[0m\n"), true),
            (format!("{title}\n\x1b[31mred\x1b[0m\n"), false),
            (format!("{title}\nplain text\n"), false),
            (format!("{title}\n\x1b[1mNAME\x1b[0m\0\n"), false),
        ];
        for (head, want) in rows {
            assert_eq!(is_sgr_man_page(head.as_bytes()), *want, "{head:?}");
        }
    }
}

#[test]
fn hostile_lines_style_in_time_linear_in_their_length() {
    // A megabyte of each: backspaces alone, after underscores, between
    // letters of more than one byte or invalid bytes, one character struck
    // over and over, bullets struck again and again, a long word before and
    // after a backspace. Looking back or ahead from every backspace to an end
    // of the line would take hours. The work is the thread's CPU time, which
    // a busy machine doesn't stretch as it does the time on the clock.
    let mib = 1 << 20;
    let repeat = |unit: &[u8]| unit.repeat(mib / unit.len());
    let lines = [
        repeat(b"_\x08"),
        repeat("\u{e9}\x08".as_bytes()),
        repeat(b"\xe2\x82\x08"),
        repeat(b"+\x08o\x08"),
        [&b"a"[..], &repeat(b"\x08b")].concat(),
        [repeat(b"a"), b"\x08a".to_vec(), repeat(b"b")].concat(),
    ];
    let coloured = highlighted();
    for line in &lines {
        let start = cpu_time();
        let mut out = StyledLine::default();
        ManStyler.style(line, &mut ManStyler.initial(), &mut out);
        let mut plain = String::new();
        ManStyler.plain_text(line, &mut plain);
        // Coloured too: the syntax reads no more than 4 KiB of what a line
        // shows.
        let mut colours = StyledLine::default();
        coloured.style(line, &mut coloured.initial(), &mut colours);
        let took = cpu_time() - start;
        assert!(
            took < Duration::from_secs(5),
            "{took:?} of work for a line of {:?}",
            &line[..8]
        );
        assert_eq!(plain, out.text());
        assert_eq!(plain, colours.text());
    }
}

/// Bytes like a manual page's line, `count` pieces of them: overstrikes whole
/// or broken, escape sequences, controls, invalid UTF-8 and text.
fn line(count: Range<usize>) -> impl Strategy<Value = Vec<u8>> {
    let pieces = prop::sample::select(vec![
        "N\x08N",
        "_\x08x",
        "x\x08_",
        "_\x08b\x08b",
        "_\x08_",
        "+\x08o",
        "+\x08+\x08o\x08o",
        "\u{e9}\x08\u{e9}",
        "_\x08\u{65e5}",
        "\x08",
        "_",
        "+",
        "o",
        "x",
        "\u{e9}",
        "\u{65e5}",
        " ",
        "\t",
        "\r",
        "\x1b[1m",
        "\x1b[4m",
        "\x1b[22m",
        "\x1b[24m",
        "\x1b[0m",
        "\x1b[31m",
        "\x1b]8;;http://x\x1b\\",
        "\x1b[K",
        "\x1b",
        "word ",
    ])
    .prop_map(|s| s.as_bytes().to_vec());
    let piece = prop_oneof![
        4 => pieces,
        1 => any::<u8>().prop_map(|b| vec![b]),
    ];
    prop::collection::vec(piece, count).prop_map(|p| p.concat())
}

/// The style of each character of `lines`' text, in order.
fn per_char(lines: &[StyledLine]) -> Vec<(char, Style)> {
    lines
        .iter()
        .flat_map(runs)
        .flat_map(|(text, style)| {
            text.chars().map(move |c| (c, style)).collect::<Vec<_>>()
        })
        .collect()
}

proptest! {
    /// Lines styled one after another show their plain text with no control
    /// character but a tab; the places the walk finds go forward a piece at a
    /// time (an overstruck cell one step), the bytes up to each show as the
    /// text up to it, and the last is the whole line.
    #[test]
    fn the_text_shown_is_the_plain_text_and_the_walk_finds_its_bytes(
        lines in prop::collection::vec(line(0..60), 1..6),
    ) {
        let lines: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
        for (line, styled) in
            lines.iter().zip(style_lines(&ManStyler, &lines))
        {
            let mut plain = String::new();
            ManStyler.plain_text(line, &mut plain);
            prop_assert_eq!(plain.as_str(), styled.text());
            prop_assert!(
                !plain.chars().any(|c| c.is_control() && c != '\t'),
                "{:?}",
                plain
            );
            prop_assert_eq!(check_walk_display(&ManStyler, line), Ok(()));
        }
    }
}

// ---- colours from the `Manpage` syntax ----

/// The `ansi` syntax theme's colours for what the `Manpage` syntax reads in a
/// page: headings and the names of other pages blue, options and section
/// numbers yellow, the parentheses around a section number magenta, an
/// option's argument cyan where it reads one; any other text in the
/// terminal's default colour.
const HEADING: Style = PLAIN.fg(Color::Blue);
const OPTION: Style = PLAIN.fg(Color::Yellow);
const PAGE_NAME: Style = PLAIN.fg(Color::Blue);
const SECTION: Style = PLAIN.fg(Color::Yellow);
const PARENTHESIS: Style = PLAIN.fg(Color::Magenta);
const ARGUMENT: Style = PLAIN.fg(Color::Cyan);
const DEFAULT: Style = PLAIN.fg(Color::Reset);

/// `style` in bold.
const fn bold(style: Style) -> Style {
    style.add_modifier(Modifier::BOLD)
}

/// `style` underlined.
const fn underlined(style: Style) -> Style {
    style.add_modifier(Modifier::UNDERLINED)
}

/// How man pages start: a title line, which the syntax reads as one.
const TITLE: &[u8] = b"LSDEMO(1)   General Commands Manual   LSDEMO(1)";

fn assets() -> &'static SyntaxAssets {
    global().get_or_init(SyntaxAssets::load)
}

/// A manual page's styler with the `Manpage` syntax's colours in the `ansi`
/// syntax theme.
fn highlighted() -> HighlightedManStyler {
    highlighted_in("ansi")
}

/// A manual page's styler with the `Manpage` syntax's colours in the syntax
/// theme `theme`.
fn highlighted_in(theme: &str) -> HighlightedManStyler {
    let assets = assets();
    let theme = assets.syntax_theme(theme).unwrap();
    ManStyler::highlighted(assets, theme).expect("the Manpage syntax")
}

/// Syntax themes whose styles for what the `Manpage` syntax reads add bold
/// (Solarized) or italic (Dracula, Monokai Extended) to their colours, and
/// `ansi`, which adds neither.
const THEMES: [&str; 4] =
    ["ansi", "Solarized (dark)", "Dracula", "Monokai Extended"];

/// `bytes` as a stream, opened by `format`.
fn opened_by(format: &ManFormat, bytes: &[u8]) -> Arc<dyn Document> {
    format.open(stream(bytes), &OpenCx::default()).unwrap()
}

/// Whether `coloured` is `plain` with colours added where the page has none
/// of its own: the same text, every character with the same attributes and
/// background, the same foreground where the page set one, and markers
/// exactly alike.
fn only_colours_added(
    plain: &[StyledLine],
    coloured: &[StyledLine],
) -> Result<(), String> {
    let (plain, coloured) = (per_char(plain), per_char(coloured));
    if plain.len() != coloured.len() {
        return Err(format!(
            "{} characters against {}",
            coloured.len(),
            plain.len()
        ));
    }
    for (i, (&(c, was), &(d, is))) in plain.iter().zip(&coloured).enumerate()
    {
        let same = c == d
            && is.add_modifier == was.add_modifier
            && is.bg == was.bg
            && (was == MARKER_STYLE) == (is == MARKER_STYLE)
            && (was.fg.is_none() || is.fg == was.fg);
        if !same {
            return Err(format!(
                "character {i}: {c:?} {was:?} became {d:?} {is:?}"
            ));
        }
    }
    Ok(())
}

#[test]
fn the_mandoc_and_grotty_pages_are_coloured_as_the_manpage_syntax_reads_them()
{
    let bytes = fixture("lsdemo.man");
    let page = blocks(&*opened(&bytes, None));
    // A heading in the heading colour, bold as the page has it, and so is the
    // space between its words that mandoc doesn't strike.
    assert_eq!(line_of(&page, "NAME"), [run("NAME", bold(HEADING))]);
    assert_eq!(
        line_of(&page, "EXIT STATUS"),
        [
            run("EXIT", bold(HEADING)),
            run(" ", HEADING),
            run("STATUS", bold(HEADING)),
        ]
    );
    // An option, bold in the option colour, and its argument underlined.
    assert_eq!(
        line_of(&page, "     -c columns"),
        [
            run("     ", DEFAULT),
            run("-c", bold(OPTION)),
            run(" ", DEFAULT),
            run("columns", underlined(DEFAULT)),
        ]
    );
    // References to other pages, which mandoc writes without overstrikes: the
    // page's name, and its section between parentheses.
    assert_eq!(
        line_of(&page, "     ls(1), stat(1)"),
        [
            run("     ", DEFAULT),
            run("ls", PAGE_NAME),
            run("(", PARENTHESIS),
            run("1", SECTION),
            run(")", PARENTHESIS),
            run(", ", DEFAULT),
            run("stat", PAGE_NAME),
            run("(", PARENTHESIS),
            run("1", SECTION),
            run(")", PARENTHESIS),
        ]
    );

    // grotty's SGR page: its bold reaches past an option, over the space
    // after it, where the syntax reads the argument; it writes the referenced
    // pages' names bold.
    let page = blocks(&*opened(&fixture("lsdemo-sgr.man"), None));
    assert_eq!(line_of(&page, "NAME"), [run("NAME", bold(HEADING))]);
    assert_eq!(
        line_of(&page, "       -c columns"),
        [
            run("       ", DEFAULT),
            run("-c", bold(OPTION)),
            run(" ", bold(DEFAULT)),
            run("columns", underlined(ARGUMENT)),
        ]
    );
    assert_eq!(
        line_of(&page, "       ls(1), stat(1), and the example site at")[..3],
        [
            run("       ", DEFAULT),
            run("ls", bold(PAGE_NAME)),
            run("(", PARENTHESIS),
        ]
    );
}

#[test]
fn only_a_syntax_themes_colours_reach_the_page_never_its_bold_or_italic() {
    // Solarized's headings are bold: a bold heading stays bold, and the space
    // mandoc leaves unstruck between its words takes the colour alone.
    let solarized = ManFormat::new("Solarized (dark)");
    let page = blocks(&*opened_by(&solarized, &fixture("lsdemo.man")));
    let heading = PLAIN.fg(Color::Rgb(181, 137, 0));
    assert_eq!(
        line_of(&page, "EXIT STATUS"),
        [
            run("EXIT", bold(heading)),
            run(" ", heading),
            run("STATUS", bold(heading)),
        ]
    );
    // On every page, in every theme, the page's text, bold and underline stay
    // as they are.
    let library = library_page(3);
    let lines = |doc: Arc<dyn Document>| -> Vec<StyledLine> {
        ids(&*doc)
            .into_iter()
            .map(|id| doc.block(id).as_line().unwrap().clone())
            .collect()
    };
    for bytes in [fixture("lsdemo.man"), fixture("lsdemo-sgr.man"), library] {
        let plain = lines(plain_page(&bytes));
        for theme in THEMES {
            let coloured = lines(opened_by(&ManFormat::new(theme), &bytes));
            assert_eq!(
                only_colours_added(&plain, &coloured),
                Ok(()),
                "{theme}"
            );
        }
    }
}

/// A library's manual page listing `entries` C functions in its SYNOPSIS,
/// each name bold, and every 64th entry red from an SGR sequence left open
/// over its two lines.
fn library_page(entries: usize) -> Vec<u8> {
    let synopsis =
        b"\n\nS\x08SY\x08YN\x08NO\x08OP\x08PS\x08SI\x08IS\x08S\n     \
          #include <demo.h>\n\n";
    let mut page = [TITLE, synopsis].concat();
    for i in 0..entries {
        let name: String = format!("demo_{i}")
            .chars()
            .map(|c| format!("{c}\x08{c}"))
            .collect();
        let (open, close) = if i % 64 == 0 {
            ("\x1b[31m", "\x1b[39m")
        } else {
            ("", "")
        };
        let entry =
            format!("     {open}int\n     {name}(const char *s);{close}\n\n");
        page.extend_from_slice(entry.as_bytes());
    }
    page.extend_from_slice(
        b"D\x08DE\x08ES\x08SC\x08CR\x08RI\x08IP\x08PT\x08TI\x08IO\x08ON\x08N\
          \n     int\n",
    );
    page
}

// ---- the looks `LESS_TERMCAP_md` and `LESS_TERMCAP_us` give ----

/// The looks the fish-colored-man plugin gives bold and underline: bold in a
/// light blue, underline in a lavender.
const FISH_BOLD: &str = "\x1b[38;2;95;175;215;1m";
const FISH_UNDERLINE: &str = "\x1b[38;2;175;175;215;4m";

#[test]
fn termcap_looks_take_over_bold_and_underline_and_beat_the_syntax_colours() {
    let md = PLAIN
        .fg(Color::Rgb(95, 175, 215))
        .add_modifier(Modifier::BOLD);
    let us = PLAIN
        .fg(Color::Rgb(175, 175, 215))
        .add_modifier(Modifier::UNDERLINED);
    let looks = ManLooks::from_termcap(Some(FISH_BOLD), Some(FISH_UNDERLINE));
    let format = ManFormat::default().with_looks(looks);
    let page = blocks(&*opened_by(&format, &fixture("lsdemo.man")));
    assert_eq!(line_of(&page, "NAME"), [run("NAME", md)]);
    assert_eq!(
        line_of(&page, "     -c columns"),
        [
            run("     ", DEFAULT),
            run("-c", md),
            run(" ", DEFAULT),
            run("columns", us),
        ]
    );
    // Bold and underlined, as less writes it: underline's look, then bold's
    // over it, so bold's colour, bold and underlined.
    assert_eq!(
        line_of(
            &page,
            "     Text written in bold italics is both bold and underlined \
             in a terminal"
        ),
        [
            run("     Text written in ", DEFAULT),
            run("bold", md.add_modifier(Modifier::UNDERLINED)),
            run(" ", DEFAULT),
            run("italics", md.add_modifier(Modifier::UNDERLINED)),
            run(" is both bold and underlined in a terminal", DEFAULT),
        ]
    );
    // A page's own SGR bold and underline take the looks too.
    let sgr = blocks(&*opened_by(&format, &fixture("lsdemo-sgr.man")));
    assert_eq!(line_of(&sgr, "NAME"), [run("NAME", md)]);
    assert_eq!(
        line_of(&sgr, "       -c columns"),
        [run("       ", DEFAULT), run("-c ", md), run("columns", us)]
    );
}

/// A manual page's line, or a line as the syntax reads one: a heading,
/// options, a reference, C in a SYNOPSIS.
fn page_line() -> impl Strategy<Value = Vec<u8>> {
    let read = prop::sample::select(vec![
        "N\x08NA\x08AM\x08ME\x08E",
        "SYNOPSIS",
        "     #include <demo.h>",
        "     int",
        "     d\x08de\x08em\x08mo\x08o(const char *s);",
        "     -\x08-a\x08a, --all",
        "     \x1b[1m-c \x1b[4m\x1b[22mcolumns\x1b[0m",
        "SEE ALSO",
        "     ls(1), \x1b[1mstat\x1b[22m(1)",
        "LSDEMO(1)   General Commands Manual   LSDEMO(1)",
        "",
    ])
    .prop_map(|s| s.as_bytes().to_vec());
    prop_oneof![1 => read, 1 => line(0..40)]
}

proptest! {

    /// Styling from a state `advance` built gives what styling from a state
    /// `style` built gives, whatever the lines.
    #[test]
    fn advance_moves_the_highlighted_state_like_style(
        lines in prop::collection::vec(page_line(), 1..12),
    ) {
        let styler = highlighted();
        let mut styled = styler.initial();
        let mut advanced = styler.initial();
        for line in &lines {
            let mut want = StyledLine::default();
            styler.style(line, &mut styled, &mut want);
            let mut got = StyledLine::default();
            styler.style(line, &mut advanced.clone(), &mut got);
            prop_assert_eq!(got, want);
            styler.advance(line, &mut advanced);
        }
    }
}
