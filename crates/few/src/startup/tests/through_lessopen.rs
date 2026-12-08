//! The `LESSOPEN` preprocessor at startup: which inputs go through it, what
//! it made shown under the input's name, `LESSCLOSE` once few is done
//! with them, and the same in cat mode.

use std::sync::mpsc::Receiver;

use few_term::{Input, KeyEvent};

use super::*;
use crate::app::Command;

/// The window the tests page in: wide enough for a temporary path.
const SIZE: (u16, u16) = (160, 8);

/// A preprocessor for `LESSOPEN` in a test's directory: a shell script that
/// adds each name it is given to its record, a line each, then runs its
/// commands (`$1` the name).
struct Script {
    path: PathBuf,
    record: PathBuf,
}

impl Script {
    fn new(dir: &Dir, name: &str, then: &str) -> Script {
        let record = dir.0.join(format!("{name}.ran"));
        let body = format!(
            "printf '%s\\n' \"$1\" >> '{}'\n{then}\n",
            record.display()
        );
        let path = dir.file(name, body.as_bytes());
        Script { path, record }
    }

    /// `LESSOPEN` running it in the form `bars` (`|`, `||`, `|-`, …).
    fn lessopen(&self, bars: &str) -> String {
        format!("{bars}sh '{}' %s", self.path.display())
    }

    /// The names it was given, in order.
    fn ran(&self) -> Vec<String> {
        fs::read_to_string(&self.record)
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }
}

/// A preprocessor printing `converted NAME` (the file's own name), and
/// nothing for a file whose name has `empty` in it.
fn converting(dir: &Dir) -> Script {
    Script::new(
        dir,
        "convert",
        concat!(
            r#"case "$1" in *empty*) exit 0;; esac; printf 'converted "#,
            r#"%s\n' "${1##*/}""#,
        ),
    )
}

/// An environment of `vars`.
fn env_of<'a>(
    vars: &'a [(&'a str, String)],
) -> impl Fn(&str) -> Option<String> + 'a {
    move |key| vars.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
}

/// The preprocessor `vars` set up for `opts`, what few says of it for the
/// status line, and on stderr.
fn preprocessing_for(
    opts: &Options,
    vars: &[(&str, String)],
) -> (Option<Preprocessing>, Vec<String>, String) {
    let (mut said, mut err) = (Vec::new(), Vec::new());
    let lessopen =
        Preprocessing::of(opts, &env_of(vars), &mut said, &mut err);
    (lessopen, said, String::from_utf8(err).unwrap())
}

/// The preprocessor `LESSOPEN` sets up, alone.
fn through(lessopen: String) -> Preprocessing {
    let (lessopen, said, _) =
        preprocessing_for(&Options::default(), &[("LESSOPEN", lessopen)]);
    assert_eq!(said, Vec::<String>::new());
    lessopen.expect("a preprocessor")
}

/// `paths` opened to be shown, standard input from `stdin`, through
/// `lessopen`: what opened, what few says for the status line, and on
/// stderr.
fn shown_through(
    paths: &[PathBuf],
    stdin: &dyn StdinSource,
    lessopen: Option<&mut Preprocessing>,
) -> (Vec<Opened>, Vec<String>, String) {
    let (mut said, mut err) = (Vec::new(), Vec::new());
    let flow = open_to_page(
        paths,
        &Highlighting::default(),
        stdin,
        lessopen,
        &mut said,
        &mut err,
    );
    let err = String::from_utf8(err).unwrap();
    let Continue(inputs) = flow else {
        panic!("nothing opened: {err}");
    };
    (inputs.files, said, err)
}

/// The pager showing `files`, the first of them, once all of it came if it
/// arrives (its spooler telling `reports`), its lines counted.
fn paged(files: Vec<Opened>, reports: &Receiver<(usize, AppEvent)>) -> App {
    let mut arriving = files[0].arriving();
    let mut app = App::new(views(files), Options::default(), SIZE);
    while arriving {
        let (file, report) = reports
            .recv_timeout(Duration::from_secs(10))
            .expect("the spooler tells");
        arriving =
            !(file == 0 && matches!(report, AppEvent::StreamEnded { .. }));
        app.handle(report, &mut Vec::new());
    }
    app.restart_counter(0, |doc| doc.start_background(Arc::new(|_| {})));
    app
}

/// The rows the app draws, without trailing blanks.
fn rows(app: &mut App) -> Vec<String> {
    let mut f = Frame::new(SIZE.0, SIZE.1);
    app.compose(&mut f);
    (0..SIZE.1)
        .map(|y| {
            crate::ui::test_support::row_text(&f, y)
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// What the commands `c` gives.
fn press(app: &mut App, c: char) -> Vec<Command> {
    let mut out = Vec::new();
    app.handle(AppEvent::Input(Input::Key(KeyEvent::char(c))), &mut out);
    out
}

/// Whether the info box (`=`) says the text is what `LESSOPEN` made.
fn says_lessopen_output(app: &mut App) -> bool {
    press(app, '=');
    let said = rows(app).iter().any(|row| {
        let words: Vec<&str> = row.split_whitespace().collect();
        words
            .windows(3)
            .any(|w| w == ["Format", "LESSOPEN", "output"])
    });
    press(app, '=');
    said
}

/// The status row starts with `name`, or with the start and the end of it
/// around a `…` when the name is too long for the row.
fn named(app: &mut App, name: &str) -> bool {
    let status = rows(app).pop().unwrap();
    let shown = status.trim_start();
    if shown.starts_with(&format!("{name} ")) {
        return true;
    }
    let Some((head, rest)) = shown.split_once('…') else {
        return false;
    };
    let tail = rest.split("  ").next().unwrap();
    name.starts_with(head) && name.ends_with(tail) && !tail.is_empty()
}

#[cfg(unix)]
#[test]
fn a_replacement_file_shows_under_the_original_name_and_lessclose_cleans_it()
{
    let dir = Dir::new("lessopen-replacement");
    let replacement = dir.0.join("replacement.txt");
    let names = Script::new(
        &dir,
        "name",
        &format!(
            "printf 'replaced text\\n' > '{0}'; printf '%s\\n' '{0}'",
            replacement.display()
        ),
    );
    let closed = dir.0.join("closed");
    let close = dir.file(
        "close",
        format!(
            "printf '%s|%s\\n' \"$1\" \"$2\" >> '{}'\nrm -f \"$2\"\n",
            closed.display()
        )
        .as_bytes(),
    );
    let lessclose = format!("sh '{}' %s %s", close.display());
    let original = dir.file("data.bin", &[0; 8]);
    let name = original.display().to_string();
    let vars = [
        ("LESSOPEN", names.lessopen("")),
        ("LESSCLOSE", lessclose.clone()),
    ];
    let (lessopen, ..) = preprocessing_for(&Options::default(), &vars);
    let mut lessopen = lessopen.unwrap();
    let (stdin, reports) = TestStdin::of(pipe_of(b""));
    let (files, ..) = shown_through(
        std::slice::from_ref(&original),
        &stdin,
        Some(&mut lessopen),
    );
    // `-F` prints the replacement's text.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let opts = Options::default();
    let here = ThisMachine::default();
    assert_eq!(
        print_fitting(
            &files[0], SIZE, None, &opts, &here, &mut out, &mut err
        ),
        0
    );
    assert_eq!(String::from_utf8(out).unwrap(), "replaced text\n");
    let mut app = paged(files, &reports);
    assert_eq!(rows(&mut app)[0], "replaced text");
    assert!(named(&mut app, &name), "{:?}", rows(&mut app));
    assert!(says_lessopen_output(&mut app));
    // Told only once few is done with it.
    assert!(!closed.exists());
    assert!(replacement.exists());
    drop(app);
    drop(lessopen);
    let told = fs::read_to_string(&closed).unwrap();
    assert_eq!(told, format!("{name}|{}\n", replacement.display()));
    assert!(!replacement.exists(), "LESSCLOSE removes it");
    // Text in its place, or an empty one, is told with `-`; a file shown as
    // it is is never told.
    let convert = converting(&dir);
    let empty = dir.file("empty.bin", &[0; 8]);
    for (bars, path, told) in [
        ("|", &original, Some(format!("{name}|-\n"))),
        ("||", &empty, Some(format!("{}|-\n", empty.display()))),
        ("|", &empty, None),
    ] {
        let _ = fs::remove_file(&closed);
        let vars = [
            ("LESSOPEN", convert.lessopen(bars)),
            ("LESSCLOSE", lessclose.clone()),
        ];
        let mut lessopen =
            preprocessing_for(&Options::default(), &vars).0.unwrap();
        let stdin = TestStdin::terminal(pipe_of(b""));
        shown_through(
            std::slice::from_ref(path),
            &stdin,
            Some(&mut lessopen),
        );
        drop(lessopen);
        let ctx = format!("{bars} {}", path.display());
        assert_eq!(fs::read_to_string(&closed).ok(), told, "{ctx}");
    }
}

#[cfg(unix)]
#[test]
fn standard_input_read_in_place_is_shown_as_few_shows_it_first() {
    let dir = Dir::new("lessopen-stdin-in-place");
    let convert = converting(&dir);
    let png = quadrants_png();
    let picture = dir.file("picture.png", &png);
    let notes = dir.file("notes.txt", b"plain words\n");
    // A picture redirected in shows, and is copied, as few shows it.
    let mut lessopen = through(convert.lessopen("|-"));
    let stdin = TestStdin::of(File::open(&picture).unwrap()).0;
    let (files, ..) = shown_through(&[], &stdin, Some(&mut lessopen));
    assert!(files[0].is_picture() && files[0].made_from.is_none());
    let stdin = TestStdin::of(File::open(&picture).unwrap()).0;
    let opts = Options {
        files: vec![PathBuf::from("-")],
        ..Options::default()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code =
        cat_mode(&opts, &stdin, Some(&mut lessopen), &mut out, &mut err);
    assert_eq!((code, err.as_slice()), (0, &b""[..]));
    assert_eq!(out, png);
    assert_eq!(convert.ran(), Vec::<String>::new(), "it ran");
    // So is a page, redirected in or named, told by how it starts.
    let html = b"<!doctype html><title>A page</title><p>Words.</p>\n";
    let page = dir.file("page.html", html);
    let stdin = TestStdin::of(File::open(&page).unwrap()).0;
    let (files, ..) = shown_through(&[], &stdin, Some(&mut lessopen));
    assert!(files[0].made_from.is_none());
    for (files, stdin) in [
        (
            vec![PathBuf::from("-")],
            TestStdin::of(File::open(&page).unwrap()).0,
        ),
        (vec![page.clone()], TestStdin::terminal(pipe_of(b""))),
    ] {
        let opts = Options {
            files,
            ..Options::default()
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code =
            cat_mode(&opts, &stdin, Some(&mut lessopen), &mut out, &mut err);
        assert_eq!((code, err.as_slice()), (0, &b""[..]));
        assert_eq!(out, html);
    }
    assert_eq!(convert.ran(), Vec::<String>::new(), "it ran");
    // Plain text redirected in goes through it.
    let stdin = TestStdin::of(File::open(&notes).unwrap()).0;
    let (files, ..) = shown_through(&[], &stdin, Some(&mut lessopen));
    assert_eq!(files[0].made_from, Some(Original::StandardInput));
    let stdin = TestStdin::of(File::open(&notes).unwrap()).0;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code =
        cat_mode(&opts, &stdin, Some(&mut lessopen), &mut out, &mut err);
    assert_eq!((code, err.as_slice()), (0, &b""[..]));
    assert_eq!(out, b"converted -\n");
    assert_eq!(convert.ran(), ["-", "-"]);
}

#[cfg(unix)]
#[test]
fn a_directory_or_a_locked_book_shows_what_the_preprocessor_makes_of_it() {
    let dir = Dir::new("lessopen-directory");
    let convert = converting(&dir);
    let listed = dir.0.join("listed");
    let empty = dir.0.join("empty-dir");
    fs::create_dir_all(&listed).unwrap();
    fs::create_dir_all(&empty).unwrap();
    let notes = dir.file("notes.txt", b"plain words\n");
    let mut lessopen = through(convert.lessopen("|"));
    let (stdin, reports) = TestStdin::of(pipe_of(b""));
    let (files, ..) = shown_through(
        std::slice::from_ref(&listed),
        &stdin,
        Some(&mut lessopen),
    );
    let mut app = paged(files, &reports);
    assert_eq!(rows(&mut app)[0], "converted listed");
    assert!(named(&mut app, &listed.display().to_string()));
    assert!(says_lessopen_output(&mut app));
    // A book few can't read (locked) goes through it, one it reads never
    // does: shown, and in cat mode, where its bytes are copied as they are.
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../formats/few-fmt-book/tests");
    let book = |name: &str| {
        dir.file(
            name,
            &fs::read(fixtures.join("fixtures").join(name)).unwrap(),
        )
    };
    // An FB2 cut short in its description is damaged.
    let fb2 = fs::read(fixtures.join("fixtures/fb2/small.fb2")).unwrap();
    let cut = String::from_utf8_lossy(&fb2).find("<book-title>").unwrap();
    let damaged = dir.file("cut.fb2", &fb2[..cut]);
    // A DjVu cut short in its directory is damaged.
    let made = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-djvu/tests/fixtures/made.djvu"),
    )
    .unwrap();
    let cut_djvu = dir.file("cut.djvu", &made[..48]);
    // A comic that is RAR, which few doesn't read.
    let comic = |name: &str| {
        let made =
            fs::read(fixtures.join("fixtures/comic").join(name)).unwrap();
        dir.file(name, &made)
    };
    // An AZW3 whose record 0 (at the record list's first entry, byte 78) says
    // encryption 2 at its byte 12 is locked.
    let azw3 = fs::read(fixtures.join("fixtures/mobi/small.azw3")).unwrap();
    let mut locked = azw3.clone();
    let record0 =
        u32::from_be_bytes(locked[78..82].try_into().unwrap()) as usize;
    locked[record0 + 12..record0 + 14].copy_from_slice(&2u16.to_be_bytes());
    for (unread, read) in [
        (book("locked.epub"), book("small3.epub")),
        (damaged, dir.file("small.fb2", &fb2)),
        (cut_djvu, dir.file("made.djvu", &made)),
        (comic("real.cbr"), comic("small.cbz")),
        (
            dir.file("locked.azw3", &locked),
            dir.file("small.azw3", &azw3),
        ),
    ] {
        let name = unread.file_name().unwrap().to_string_lossy().into_owned();
        let (files, ..) = shown_through(
            std::slice::from_ref(&unread),
            &stdin,
            Some(&mut lessopen),
        );
        let mut app = paged(files, &reports);
        assert_eq!(rows(&mut app)[0], format!("converted {name}"));
        let (files, ..) = shown_through(
            std::slice::from_ref(&read),
            &stdin,
            Some(&mut lessopen),
        );
        assert!(
            !says_lessopen_output(&mut paged(files, &reports)),
            "{read:?}"
        );
        let opts = Options {
            files: vec![unread, read.clone()],
            ..Options::default()
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let terminal = TestStdin::terminal(pipe_of(b""));
        let code = cat_mode(
            &opts,
            &terminal,
            Some(&mut lessopen),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let mut copied = format!("converted {name}\n").into_bytes();
        copied.extend(fs::read(&read).unwrap());
        assert!(out == copied, "{read:?}: the book's bytes as they are");
    }
    // One it lists nothing for can't be shown, as without it.
    let is_a_directory = format!("{}: Is a directory", empty.display());
    let paths = [empty.clone(), notes.clone()];
    let (files, said, err) =
        shown_through(&paths, &stdin, Some(&mut lessopen));
    assert_eq!(files.len(), 1);
    assert_eq!(err, format!("few: {is_a_directory}\n"));
    assert_eq!(said, Vec::<String>::new());
    // Cat mode copies the listing, and says the same of the other.
    let opts = Options {
        files: vec![listed.clone(), empty.clone(), notes],
        ..Options::default()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let stdin = TestStdin::terminal(pipe_of(b""));
    let code =
        cat_mode(&opts, &stdin, Some(&mut lessopen), &mut out, &mut err);
    assert_eq!(code, 0);
    let out = String::from_utf8(out).unwrap();
    assert_eq!(out, "converted listed\nconverted notes.txt\n");
    let err = String::from_utf8(err).unwrap();
    assert_eq!(err, format!("few: {is_a_directory}\n"));
    // Alone, nothing is shown, as without it.
    let opts = Options {
        files: vec![empty],
        ..Options::default()
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code =
        cat_mode(&opts, &stdin, Some(&mut lessopen), &mut out, &mut err);
    assert_eq!((code, out.as_slice()), (1, &b""[..]));
    let err = String::from_utf8(err).unwrap();
    assert_eq!(err, format!("few: {is_a_directory}\n"));
}

#[cfg(unix)]
#[test]
fn a_preprocessor_that_fails_shows_the_file_and_says_why() {
    let dir = Dir::new("lessopen-fails");
    let file = dir.file("data.bin", &[0; 8]);
    let name = file.display().to_string();
    let long =
        Script::new(&dir, "long", "head -c 100000 /dev/zero | tr '\\0' x");
    let text = converting(&dir);
    // (LESSOPEN, why it failed)
    let cases = [
        // A command that can't be started (no command holds a NUL).
        (
            format!("{}\0", text.lessopen("|")),
            "nul byte found in provided data".to_owned(),
        ),
        // Text where a file's name should be (the bars left out).
        (
            text.lessopen(""),
            "converted data.bin: No such file or directory".to_owned(),
        ),
        (
            long.lessopen(""),
            "what it printed is no file name".to_owned(),
        ),
    ];
    for (lessopen, why) in cases {
        let said_as = format!("Can't run LESSOPEN for {name}: {why}");
        let mut preprocessing = through(lessopen.clone());
        let (stdin, reports) = TestStdin::of(pipe_of(b""));
        let paths = std::slice::from_ref(&file);
        let (files, said, err) =
            shown_through(paths, &stdin, Some(&mut preprocessing));
        assert_eq!(err, format!("few: {said_as}\n"), "{lessopen:?}");
        assert_eq!(said, std::slice::from_ref(&said_as), "{lessopen:?}");
        assert_eq!(
            startup_message(&said, &[]).as_deref(),
            Some(said_as.as_str()),
            "{lessopen:?}"
        );
        // The file shows as it is.
        let mut app = paged(files, &reports);
        assert_eq!(rows(&mut app)[0], "^@^@^@^@^@^@^@^@", "{lessopen:?}");
        assert!(!says_lessopen_output(&mut app), "{lessopen:?}");
        // So it is copied, said alike.
        let opts = Options {
            files: vec![file.clone()],
            ..Options::default()
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let stdin = TestStdin::terminal(pipe_of(b""));
        let code = cat_mode(
            &opts,
            &stdin,
            Some(&mut preprocessing),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{lessopen:?}");
        assert_eq!(out, [0; 8], "{lessopen:?}");
        let err = String::from_utf8(err).unwrap();
        assert_eq!(err, format!("few: {said_as}\n"), "{lessopen:?}");
    }
}

#[test]
fn a_lessopen_or_lessclose_few_ignores_is_said_and_few_goes_on() {
    let good = "|cat %s".to_owned();
    // (LESSOPEN, LESSCLOSE, what few says, whether it runs the
    // preprocessor)
    let cases = [
        (
            "|cat".to_owned(),
            None,
            "LESSOPEN ignored: must contain exactly one %s",
            false,
        ),
        (
            "|bash -c 'cat %s'".to_owned(),
            None,
            "LESSOPEN ignored: %s must stand alone, or alone in quotes",
            false,
        ),
        (
            good.clone(),
            Some("rm %s %s %s"),
            "LESSCLOSE ignored; must contain no more than 2 %s",
            true,
        ),
        (
            good,
            Some("sh -c 'rm %s'"),
            "LESSCLOSE ignored: %s must stand alone, or alone in quotes",
            true,
        ),
    ];
    for (lessopen, lessclose, message, runs) in cases {
        let mut vars = vec![("LESSOPEN", lessopen.clone())];
        vars.extend(lessclose.map(|close| ("LESSCLOSE", close.to_owned())));
        let (set, said, err) = preprocessing_for(&Options::default(), &vars);
        let ctx = format!("{lessopen:?} {lessclose:?}");
        assert_eq!(set.is_some(), runs, "{ctx}");
        assert_eq!(err, format!("few: {message}\n"), "{ctx}");
        assert_eq!(said, [message], "{ctx}");
        assert_eq!(startup_message(&said, &[]).as_deref(), Some(message));
        // With LESSSECURE set, none of it is looked at.
        vars.push(("LESSSECURE", "1".to_owned()));
        let (set, said, err) = preprocessing_for(&Options::default(), &vars);
        assert!(set.is_none() && said.is_empty() && err.is_empty(), "{ctx}");
    }
}

#[cfg(unix)]
#[test]
fn quitting_waits_for_a_lessclose_still_running_for_a_text_replaced() {
    let dir = Dir::new("lessopen-close-under-way");
    let original = dir.file("data.bin", &[0; 8]);
    let names = Script::new(
        &dir,
        "name",
        &format!(
            "made=$(mktemp '{}/made.XXXXXX'); echo made > \"$made\"; echo \
             \"$made\"",
            dir.0.display()
        ),
    );
    let (holding, gate, closed) = (
        dir.0.join("holding"),
        dir.0.join("gate"),
        dir.0.join("closed"),
    );
    mkfifo(&gate);
    // The first close waits until let go; each adds its file once done.
    let close = dir.file(
        "close",
        format!(
            "if mkdir '{}' 2>/dev/null; then read _ < '{}'; fi\n\
             echo \"$2\" >> '{}'\nrm -f \"$2\"\n",
            holding.display(),
            gate.display(),
            closed.display()
        )
        .as_bytes(),
    );
    let vars = [
        ("LESSOPEN", names.lessopen("")),
        ("LESSCLOSE", format!("sh '{}' %s %s", close.display())),
    ];
    let mut preprocessing =
        preprocessing_for(&Options::default(), &vars).0.unwrap();
    let (stdin, reports) = TestStdin::of(pipe_of(b""));
    let paths = std::slice::from_ref(&original);
    let (files, ..) = shown_through(paths, &stdin, Some(&mut preprocessing));
    let rerun = rerunner(&Highlighting::default(), Some(&preprocessing));
    let mut app = paged(files, &reports);
    // `r`, answered: what the app asks for then.
    let run_again = |app: &mut App| {
        let asked = press(app, 'r');
        let Some(&Command::Preprocess { file: 0, run }) = asked
            .iter()
            .find(|c| matches!(c, Command::Preprocess { .. }))
        else {
            panic!("{asked:?}");
        };
        let spool = |spool, text| stdin.spool(spool, text, 0);
        let stopper = crate::lessopen::Stopper::default();
        let remake =
            rerun.remake(&original, &stopper, &spool, &|| {}).unwrap();
        let outcome = crate::app::Remade::new(remake);
        let mut out = Vec::new();
        let answer = AppEvent::Preprocessed {
            file: 0,
            run,
            outcome,
        };
        app.handle(answer, &mut out);
        out
    };
    // The first text is replaced, and its close (on a worker, as the
    // runtime closes) waits in LESSCLOSE.
    let replaced = run_again(&mut app).into_iter().find_map(|c| match c {
        Command::CloseMade { made } => Some(made),
        _ => None,
    });
    let replaced = replaced.expect("the first run is closed");
    let held = std::thread::spawn(move || replaced.close());
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !holding.exists() {
        assert!(std::time::Instant::now() < deadline, "LESSCLOSE ran");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Another run makes something meanwhile.
    run_again(&mut app);
    drop((app, rerun));
    // few quits: how many closes were done by then.
    let (quit, quitting) = std::sync::mpsc::channel();
    let told = move || {
        fs::read_to_string(&closed)
            .unwrap_or_default()
            .lines()
            .count()
    };
    std::thread::spawn(move || {
        drop(preprocessing);
        let _ = quit.send(told());
    });
    // A quit leaving the held close behind is over by now.
    let early = quitting.recv_timeout(Duration::from_millis(500));
    drop(fs::OpenOptions::new().write(true).open(&gate).unwrap());
    let done =
        early.or_else(|_| quitting.recv_timeout(Duration::from_secs(10)));
    assert_eq!(done.expect("few quits"), 3, "every close was done");
    held.join().unwrap();
}
