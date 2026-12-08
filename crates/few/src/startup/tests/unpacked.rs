//! Compressed files named on the command line, piped in or redirected in:
//! unpacked as they are read, shown as what they hold.

use std::sync::Weak;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use few_graphics::Protocol;
use few_term::{Input, KeyEvent};
use few_unpack::Compression;

use super::*;
use crate::app::{Command, Graphics, Remade};
use crate::lessopen::Stopper;
use crate::test_packed::{fixture, packed, suffix};

/// The window the tests page in.
const SIZE: (u16, u16) = (80, 24);

/// How a compressed file reaches few.
#[derive(Clone, Copy, Debug)]
enum Given {
    /// Named on the command line.
    Named,
    /// Piped into standard input.
    Piped,
    /// Standard input redirected from it.
    Redirected,
}

/// An app showing what the file at `path` opens as, given as `given`
/// (what arrives kept by a test's spoolers), with kitty graphics:
/// everything that arrives taken in, every picture drawn.
fn shown(path: &Path, given: Given) -> (App, Frame) {
    let (stdin, reports) = match given {
        Given::Named => TestStdin::of(pipe_of(b"")),
        Given::Piped => TestStdin::of(pipe_of(&fs::read(path).unwrap())),
        Given::Redirected => TestStdin::of(File::open(path).unwrap()),
    };
    let paths = match given {
        Given::Named => vec![path.to_path_buf()],
        Given::Piped | Given::Redirected => Vec::new(),
    };
    let mut err = Vec::new();
    let Continue(inputs) = open_to_show(&paths, &stdin, &mut err) else {
        panic!("{}: {}", path.display(), String::from_utf8_lossy(&err));
    };
    let arriving = inputs.files[0].arriving();
    let mut app = App::new(views(inputs.files), Options::default(), SIZE);
    app.set_graphics(Graphics::Known(Some(Protocol::Kitty)));
    if arriving {
        read_to_the_end(&mut app, &reports, 0);
    }
    let mut f = Frame::new(SIZE.0, SIZE.1);
    app.compose(&mut f);
    // Pictures and pages, drawn as the runtime has them drawn.
    for _ in 0..8 {
        let Some(job) = app.take_decode() else { break };
        app.handle(job.run(), &mut Vec::new());
        f = Frame::new(SIZE.0, SIZE.1);
        app.compose(&mut f);
    }
    (app, f)
}

/// Hands what the spoolers tell to `app`, as the runtime would, until the
/// one of input `file` ended.
fn read_to_the_end(
    app: &mut App,
    reports: &Receiver<(usize, AppEvent)>,
    file: usize,
) {
    loop {
        let (from, report) = reports
            .recv_timeout(Duration::from_secs(10))
            .expect("the spooler tells");
        let ended =
            from == file && matches!(report, AppEvent::StreamEnded { .. });
        app.handle(report, &mut Vec::new());
        if ended {
            return;
        }
    }
}

/// The text rows of `f` (the status line and the keys line aside), each
/// cell's symbol and look; rows that name a file (a picture's note) left
/// out.
fn text_cells(
    f: &Frame,
    names: &[&str],
) -> Vec<Vec<(String, ratatui_core::style::Style)>> {
    (0..SIZE.1 - 2)
        .filter(|&y| {
            let text = crate::ui::test_support::row_text(f, y);
            !names.iter().any(|name| text.contains(name))
        })
        .map(|y| {
            (0..SIZE.0)
                .map(|x| {
                    let cell = &f.buf[(x, y)];
                    (cell.symbol().to_owned(), cell.style())
                })
                .collect()
        })
        .collect()
}

#[cfg(unix)]
#[test]
fn each_compression_shows_what_is_inside_as_few_shows_that_file() {
    let dir = Dir::new("compressed-inside");
    let markdown = b"# Notes\n\nSome *emphasis*, `code` and a \
                     [link](https://example.com).\n\n- a\n- b\n";
    // A page longer than the window, its main content after a navigation bar.
    let page = format!(
        "<!doctype html>\n<title>Notes</title>\n\
         <nav><a href=a.html>Home</a></nav>\n\
         <main><h1>Welcome</h1>\n{}</main>\n",
        (1..=30)
            .map(|n| format!("<p>Paragraph {n}.</p>\n"))
            .collect::<String>()
    );
    // A page known by its name alone: it starts as no page does.
    let fragment = b"<h1>Notes</h1>\n<p>Words.</p>\n";
    let rows = [
        (
            "simple.csv",
            fixture("formats/few-fmt-csv/tests/fixtures/simple.csv"),
            Compression::Gzip,
            Given::Named,
        ),
        (
            "notes.md",
            markdown.to_vec(),
            Compression::Bzip2,
            Given::Named,
        ),
        // Piped and redirected in: no name, but what they hold tells.
        (
            "lsdemo.man",
            fixture("formats/few-fmt-man/tests/fixtures/lsdemo.man"),
            Compression::Gzip,
            Given::Piped,
        ),
        (
            "simple.csv",
            fixture("formats/few-fmt-csv/tests/fixtures/simple.csv"),
            Compression::Xz,
            Given::Redirected,
        ),
        (
            "lsdemo.man",
            fixture("formats/few-fmt-man/tests/fixtures/lsdemo.man"),
            Compression::Xz,
            Given::Named,
        ),
        (
            "git-log-p.ansi",
            fixture("few/tests/fixtures/git-log-p.ansi"),
            Compression::Lzma,
            Given::Named,
        ),
        (
            "quadrants.png",
            fixture("formats/few-fmt-image/tests/fixtures/quadrants.png"),
            Compression::Zstd,
            Given::Named,
        ),
        (
            "plain.pdf",
            fixture("formats/few-fmt-pdf/tests/fixtures/plain.pdf"),
            Compression::Lz4,
            Given::Named,
        ),
        // Pages, as a page piped in: nothing shows until all of it came.
        (
            "page.html",
            page.into_bytes(),
            Compression::Gzip,
            Given::Named,
        ),
        (
            "page.htm",
            fragment.to_vec(),
            Compression::Zstd,
            Given::Named,
        ),
    ];
    for (name, bytes, kind, given) in rows {
        let plain = dir.file(name, &bytes);
        let packed_name = format!("{name}.{}", suffix(kind));
        let packed = dir.file(&packed_name, &packed(kind, &bytes));
        let (_, as_a_file) = shown(&plain, Given::Named);
        let (mut app, unpacked) = shown(&packed, given);
        let names = [packed_name.as_str(), name];
        assert!(
            text_cells(&unpacked, &names) == text_cells(&as_a_file, &names),
            "{packed_name} {given:?} shows otherwise than {name}:\n{}\n---\n\
             {}",
            screen(&unpacked),
            screen(&as_a_file),
        );
        // A PDF's two views share what was unpacked: flipping to its text
        // and back unpacks nothing again.
        if name == "plain.pdf" {
            let asked =
                [pressed(&mut app, "v"), pressed(&mut app, "v")].concat();
            let again = asked
                .iter()
                .any(|command| matches!(command, Command::Preprocess { .. }));
            let pages = app.files()[0].doc().book();
            assert!(!again && pages.is_some(), "{asked:?}");
        }
        // A page: blank until all of it came, then from its main content; `v`
        // shows its source from the line it starts on, and back.
        if name == "page.html" {
            let (stdin, _) = TestStdin::of(pipe_of(b""));
            let Continue(inputs) = open_to_show(
                std::slice::from_ref(&packed),
                &stdin,
                &mut Vec::new(),
            ) else {
                panic!("{packed_name} opens");
            };
            let mut arriving =
                App::new(views(inputs.files), Options::default(), SIZE);
            let mut f = Frame::new(SIZE.0, SIZE.1);
            arriving.compose(&mut f);
            assert!(
                screen(&f).lines().take(20).all(str::is_empty),
                "{}",
                screen(&f)
            );
            let first_row = |app: &mut App| {
                let mut f = Frame::new(SIZE.0, SIZE.1);
                app.compose(&mut f);
                crate::ui::test_support::row_text(&f, 0)
                    .trim_end()
                    .to_owned()
            };
            assert_eq!(first_row(&mut app), "# Welcome");
            pressed(&mut app, "v");
            assert_eq!(first_row(&mut app), "<main><h1>Welcome</h1>");
            pressed(&mut app, "v");
            assert_eq!(first_row(&mut app), "# Welcome");
        }
    }
}

/// `f`'s rows, for a failure's message.
fn screen(f: &Frame) -> String {
    (0..SIZE.1)
        .map(|y| {
            crate::ui::test_support::row_text(f, y)
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the keys `keys`, pressed in turn, ask for.
fn pressed(app: &mut App, keys: &str) -> Vec<Command> {
    let mut asked = Vec::new();
    for c in keys.chars() {
        app.handle(
            AppEvent::Input(Input::Key(KeyEvent::char(c))),
            &mut asked,
        );
    }
    asked
}

/// What `app` asks for, done as the runtime does it: a file given to
/// few's unpacking unpacked anew (its spooler, which `stdin` tells of,
/// reading only a little ahead; its store kept in `spools`), and the lines
/// of a text read anew counted.
fn done(
    app: &mut App,
    asked: Vec<Command>,
    stdin: &TestStdin,
    spools: &mut Vec<Weak<dyn ByteStore>>,
) {
    let rerun = rerunner(&Highlighting::default(), None);
    let mut todo = std::collections::VecDeque::from(asked);
    while let Some(command) = todo.pop_front() {
        let mut out = Vec::new();
        match command {
            Command::Preprocess { file, run } => {
                let given =
                    app.files()[file].lessopen_input().unwrap().to_owned();
                let started = std::cell::RefCell::new(None);
                let spool = |spool: Spool, text| {
                    let store =
                        stdin.spool(spool.read_ahead(4 << 10), text, file)?;
                    *started.borrow_mut() = Some(Arc::clone(&store));
                    Ok(store)
                };
                let remake =
                    rerun.remake(&given, &Stopper::default(), &spool, &|| {});
                if let Some(store) = started.take() {
                    let store: Arc<dyn ByteStore> = store;
                    spools.push(Arc::downgrade(&store));
                }
                let outcome = Remade::new(remake.unwrap());
                app.handle(
                    AppEvent::Preprocessed { file, run, outcome },
                    &mut out,
                );
            }
            Command::RestartIndexing { file } => {
                app.restart_counter(file, |doc| {
                    doc.start_background(Arc::new(|_| {}))
                });
                let total = app.files()[file].doc().len_bytes();
                let counted = AppEvent::Indexed {
                    file,
                    upto: total,
                    total,
                };
                app.handle(counted, &mut out);
            }
            _ => {}
        }
        todo.extend(out);
    }
}

#[cfg(unix)]
#[test]
fn only_the_compressed_file_shown_is_unpacked_and_holds_a_spooler() {
    let dir = Dir::new("compressed-lazy");
    // Each more than its first bytes and a little more. The second is a man
    // page: its first line, struck bold, a section.
    let paths: Vec<PathBuf> = (1..=61)
        .map(|n| {
            let line = |line| format!("file {n:02} line {line:04}\n");
            let bold = |text: String| -> String {
                (text.chars())
                    .map(|c| match c {
                        ' ' | '\n' => c.to_string(),
                        c => format!("{c}\x08{c}"),
                    })
                    .collect()
            };
            let text: String = (1..=5000)
                .map(|n_line| match (n, n_line) {
                    (2, 1) => bold(line(1)),
                    _ => line(n_line),
                })
                .collect();
            let packed = packed(Compression::Gzip, text.as_bytes());
            dir.file(&format!("{n}.txt.gz"), &packed)
        })
        .collect();
    let (stdin, reports) = TestStdin::of(pipe_of(b""));
    let mut err = Vec::new();
    let Continue(inputs) = open_to_show(&paths, &stdin, &mut err) else {
        panic!("{}", String::from_utf8_lossy(&err));
    };
    // The first is unpacked; nothing of the others is read yet.
    let read: Vec<bool> =
        inputs.files.iter().map(|f| f.doc.len_bytes() > 0).collect();
    assert_eq!(read, [&[true][..], &[false; 60]].concat());
    let mut spools = vec![Arc::downgrade(inputs.files[0].store().unwrap())];
    // Unanimated: every move lands at once.
    let still = Options {
        animation: false,
        ..Options::default()
    };
    let mut app = App::new(views(inputs.files), still, SIZE);
    read_to_the_end(&mut app, &reports, 0);
    done(
        &mut app,
        vec![Command::RestartIndexing { file: 0 }],
        &stdin,
        &mut spools,
    );
    // The top row's text, what the mark column shows left out.
    let top = |app: &mut App| {
        let screen = screen_of_app(app);
        let row = screen.lines().next().unwrap();
        let at = row
            .find("file ")
            .or_else(|| row.find("again "))
            .unwrap_or(0);
        row[at..].to_owned()
    };
    // A mark far down, then back to the top (the place before is far down
    // too), then line 10 on top.
    pressed(&mut app, "3990jmag9j");
    assert_eq!(top(&mut app), "file 01 line 0010");

    // Shown, the second is unpacked, quietly.
    let asked = pressed(&mut app, ":n");
    assert_eq!(app.message(), None);
    done(&mut app, asked, &stdin, &mut spools);
    assert_eq!(top(&mut app), "file 02 line 0001");
    // A man page, its sections asked of it.
    assert!(app.files()[1].doc().headings().is_some());
    let man = spools[1].clone();
    // The first was let go of: shown again, it is unpacked anew, on the
    // line it was left on, its mark and the place before a jump as they
    // were, though they lie past what came of it so far.
    let asked = pressed(&mut app, ":p");
    done(&mut app, asked, &stdin, &mut spools);
    // The man page left holds nothing of what it unpacked, its sections
    // neither.
    let deadline = Instant::now() + Duration::from_secs(10);
    while man.upgrade().is_some() {
        assert!(Instant::now() < deadline, "the man page holds its store");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        (top(&mut app), app.message()),
        ("file 01 line 0010".into(), None)
    );
    pressed(&mut app, "'a");
    read_to_the_end(&mut app, &reports, 0);
    assert_eq!(top(&mut app), "file 01 line 3991");
    pressed(&mut app, "''");
    assert_eq!(top(&mut app), "file 01 line 0010");
    // Written anew while it was left: read as it is now, and said, with the
    // mark it lost.
    let asked = pressed(&mut app, ":n");
    done(&mut app, asked, &stdin, &mut spools);
    let text: String =
        (1..=100).map(|line| format!("again {line:04}\n")).collect();
    fs::write(&paths[0], packed(Compression::Gzip, text.as_bytes())).unwrap();
    let asked = pressed(&mut app, ":p");
    done(&mut app, asked, &stdin, &mut spools);
    let said = "The file changed on disk, reloaded; mark a was past the end";
    assert_eq!(
        (top(&mut app), app.message()),
        ("again 0010".into(), Some(said))
    );

    // Flipping through the rest at once, each answered after it was left:
    // what few unpacked of the files left goes, spoolers and all, and
    // only the file shown holds one.
    let asked = pressed(&mut app, &":n".repeat(60));
    done(&mut app, asked, &stdin, &mut spools);
    assert_eq!(top(&mut app), "file 61 line 0001");
    let deadline = Instant::now() + Duration::from_secs(10);
    let held = || {
        spools
            .iter()
            .filter(|spool| spool.upgrade().is_some())
            .count()
    };
    while held() > 1 {
        assert!(Instant::now() < deadline, "{} spoolers held", held());
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The rows `app` draws now.
fn screen_of_app(app: &mut App) -> String {
    let mut f = Frame::new(SIZE.0, SIZE.1);
    app.compose(&mut f);
    screen(&f)
}
