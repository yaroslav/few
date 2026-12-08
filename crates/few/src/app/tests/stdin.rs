//! Standard input: text that arrives while it is shown. A spooler keeps
//! what the test writes, and its reports are handed to the app by hand, as
//! the runtime hands them over.

use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc;

use few_stream::{Spool, SpoolId, SpoolStore, Spooled};

use super::*;
use crate::origin::{Highlighting, StdinBytes, open_stdin, open_unpacked};

/// What a producer does next: write bytes, or make the read fail.
type Write = io::Result<Vec<u8>>;

/// The read end of a pipe the test writes to: one write per read (as much
/// of it as the reader takes), and the end once the writer is gone.
struct Pipe {
    writes: mpsc::Receiver<Write>,
    left: Vec<u8>,
    /// The bytes the reader took.
    taken: Arc<AtomicU64>,
}

impl io::Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left.is_empty() {
            match self.writes.recv() {
                Ok(write) => self.left = write?,
                Err(_) => return Ok(0),
            }
        }
        let n = self.left.len().min(buf.len());
        buf[..n].copy_from_slice(&self.left[..n]);
        self.left.drain(..n);
        self.taken.fetch_add(n as u64, SeqCst);
        Ok(n)
    }
}

/// An app showing standard input, and the pipe it comes through.
pub(super) struct Piped {
    pub(super) app: App,
    /// Where the test writes; `None` once the stream ended.
    writer: Option<mpsc::Sender<Write>>,
    reports: mpsc::Receiver<Spooled>,
    /// Which file standard input is.
    file: usize,
    /// The spooler's store.
    spool: Arc<SpoolStore>,
    /// The bytes the spooler took from the pipe.
    taken: Arc<AtomicU64>,
    /// The bytes written to the pipe.
    written: u64,
    /// The length the last report handed over told.
    handed: u64,
}

impl Piped {
    /// Standard input alone, in a `w`×`h` window.
    pub(super) fn new(opts: Options, w: u16, h: u16) -> Piped {
        Piped::after(&[], opts, w, h)
    }

    /// Files of numbered lines (`name`, line count), then standard input.
    fn after(
        files: &[(&str, usize)],
        opts: Options,
        w: u16,
        h: u16,
    ) -> Piped {
        Piped::spooled(files, opts, (w, h), Spool::new())
    }

    /// Standard input alone, in an 80×10 window, its spooler reading
    /// `ahead` bytes past the furthest byte asked for.
    fn reading_ahead(ahead: u64) -> Piped {
        Piped::spooled(
            &[],
            plain_opts(),
            (80, 10),
            Spool::new().read_ahead(ahead),
        )
    }

    /// Files of numbered lines (`name`, line count), then standard input
    /// kept by `spool`, in a window of `size`.
    fn spooled(
        files: &[(&str, usize)],
        opts: Options,
        size: (u16, u16),
        spool: Spool,
    ) -> Piped {
        Piped::opened_by(
            files,
            "stdin",
            opts,
            size,
            spool,
            |spool, highlighting| {
                open_stdin(StdinBytes::Arriving(spool), highlighting).unwrap()
            },
        )
    }

    /// [`Piped::spooled`], what the spooler keeps opened by `open`, called
    /// `name`.
    fn opened_by(
        files: &[(&str, usize)],
        name: &str,
        opts: Options,
        size: (u16, u16),
        spool: Spool,
        open: impl FnOnce(
            Arc<SpoolStore>,
            &Highlighting,
        ) -> (Arc<dyn Document>, Stream),
    ) -> Piped {
        let (writer, writes) = mpsc::channel();
        let (tell, reports) = mpsc::channel();
        let taken = Arc::new(AtomicU64::new(0));
        let pipe = Pipe {
            writes,
            left: Vec::new(),
            taken: Arc::clone(&taken),
        };
        // Every read told at once, so each write is one report.
        let spool = spool
            .report_every(Duration::ZERO)
            .start(pipe, move |report| {
                let _ = tell.send(report);
            })
            .unwrap();
        let (doc, stream) =
            open(Arc::clone(&spool), &Highlighting::of(&opts));
        let mut views: Vec<FileView> = files
            .iter()
            .map(|(name, n)| file_over(name, mem(&refs(&numbered(*n))), true))
            .collect();
        views.push(FileView::new(name.to_owned(), doc).with_stream(stream));
        Piped {
            app: App::new(views, opts, size),
            writer: Some(writer),
            reports,
            file: files.len(),
            spool,
            taken,
            written: 0,
            handed: 0,
        }
    }

    /// What a compressed file `name` holds, arriving as it is unpacked: told
    /// apart by the name it has unpacked, `hint`; alone, in a `w`×`h` window.
    pub(super) fn unpacked(
        name: &str,
        hint: &str,
        opts: Options,
        w: u16,
        h: u16,
    ) -> Piped {
        Piped::opened_by(
            &[],
            name,
            opts,
            (w, h),
            Spool::new(),
            |spool, highlighting| {
                open_unpacked(name, Path::new(hint), spool, highlighting)
                    .unwrap()
            },
        )
    }

    /// The bytes the spooler took from the pipe so far.
    fn taken(&self) -> u64 {
        self.taken.load(SeqCst)
    }

    /// Writes `bytes`, and hands over nothing.
    fn send(&mut self, bytes: &[u8]) {
        let writer = self.writer.as_ref().expect("the stream is open");
        writer.send(Ok(bytes.to_vec())).unwrap();
        self.written += bytes.len() as u64;
    }

    /// Waits until the spooler took all it takes for now (it holds the pipe
    /// back, or took all that was written), handing the app its reports
    /// meanwhile, and what they ask for done; returns what was asked for.
    fn settle(&mut self) -> Vec<Command> {
        let mut asked = Vec::new();
        loop {
            let start = Instant::now();
            while !self.spool.holds_back() && self.taken() < self.written {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "the spooler reads on"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            let upto = self.taken();
            if self.handed == upto {
                return asked;
            }
            while self.handed < upto {
                asked.extend(self.hand_over());
            }
        }
    }

    /// Writes `bytes` and hands the spooler's report to the app, running the
    /// line counts it asks for; returns what it asked for.
    pub(super) fn write(&mut self, bytes: &[u8]) -> Vec<Command> {
        self.send(bytes);
        self.hand_over()
    }

    /// Ends the stream (with a failed read, when `error` says why) and hands
    /// the end to the app.
    pub(super) fn end(&mut self, error: Option<&str>) -> Vec<Command> {
        let writer = self.writer.take().expect("the stream is open");
        if let Some(reason) = error {
            writer.send(Err(io::Error::other(reason))).unwrap();
        }
        drop(writer);
        self.hand_over()
    }

    /// The spooler's next report, as the event the runtime makes of it,
    /// handed to the app, then the line counts and the searches it asks
    /// for; returns everything asked for.
    fn hand_over(&mut self) -> Vec<Command> {
        let commands = self.tell();
        run(&mut self.app, commands)
    }

    /// Writes `bytes` and hands the spooler's report to the app, doing
    /// nothing it asks for (a search it starts is still running); returns
    /// what it asked for.
    pub(super) fn write_unrun(&mut self, bytes: &[u8]) -> Vec<Command> {
        self.send(bytes);
        self.tell()
    }

    /// The spooler's next report, as the event the runtime makes of it,
    /// handed to the app; returns what it asked for.
    fn tell(&mut self) -> Vec<Command> {
        let file = self.file;
        let event = match self.reports.recv_timeout(Duration::from_secs(10)) {
            Ok(Spooled::Grew { len }) => {
                self.handed = len;
                AppEvent::StreamGrew { file }
            }
            Ok(Spooled::Ended { len, error }) => {
                self.handed = len;
                AppEvent::StreamEnded {
                    file,
                    spool: self.spool.id(),
                    error,
                }
            }
            Err(e) => panic!("the spooler said nothing: {e}"),
        };
        feed(&mut self.app, [event])
    }
}

/// Text arriving through a pipe the test writes to, kept by a spooler that
/// tells each read at once, whose reports are handed to an app by hand: as
/// the text the `LESSOPEN` preprocessor prints arrives.
pub(super) struct Arriving {
    writer: Option<mpsc::Sender<Write>>,
    reports: mpsc::Receiver<Spooled>,
    /// The spool keeping it.
    spool: SpoolId,
}

impl Arriving {
    /// A view named `name` of text arriving as `spool` keeps it, and the
    /// pipe it arrives through.
    pub(super) fn view(name: &str, spool: Spool) -> (FileView, Arriving) {
        let (writer, writes) = mpsc::channel();
        let (tell, reports) = mpsc::channel();
        let pipe = Pipe {
            writes,
            left: Vec::new(),
            taken: Arc::new(AtomicU64::new(0)),
        };
        let id = spool.id();
        let spool = spool
            .report_every(Duration::ZERO)
            .start(pipe, move |report| {
                let _ = tell.send(report);
            })
            .unwrap();
        let plain = Highlighting::plain();
        let (doc, stream) =
            open_stdin(StdinBytes::Arriving(spool), &plain).unwrap();
        let view =
            FileView::new(name.to_owned(), doc).with_stream(stream.named());
        let pipe = Arriving {
            writer: Some(writer),
            reports,
            spool: id,
        };
        (view, pipe)
    }

    /// Writes `bytes`, telling nothing yet.
    pub(super) fn send(&self, bytes: &[u8]) {
        let writer = self.writer.as_ref().expect("the text is open");
        writer.send(Ok(bytes.to_vec())).unwrap();
    }

    /// Hands app `a` the spooler's next report, for its file `file`, and
    /// does what that asks for; returns it all.
    pub(super) fn tell(&self, a: &mut App, file: usize) -> Vec<Command> {
        let event = match self.reports.recv_timeout(Duration::from_secs(10)) {
            Ok(report) => crate::run::stream_event(file, self.spool, report),
            Err(e) => panic!("the spooler said nothing: {e}"),
        };
        let commands = feed(a, [event]);
        run(a, commands)
    }
}

/// Does what `commands` ask for as the runtime would, and what that asks for
/// in turn: line counts (small texts are counted before this returns, and
/// the count is told) and searches (forward, without wrapping: the first
/// match from where each starts). Returns every command, in order.
pub(super) fn run(a: &mut App, commands: Vec<Command>) -> Vec<Command> {
    let mut done = Vec::new();
    let mut queue = commands;
    while !queue.is_empty() {
        let mut next = Vec::new();
        for command in &queue {
            match command {
                Command::RestartIndexing { file } => {
                    let file = *file;
                    a.restart_counter(file, |doc| {
                        doc.start_background(Arc::new(|_| {}))
                    });
                    let len = a.files[file].doc.len_bytes();
                    let counted = AppEvent::Indexed {
                        file,
                        upto: len,
                        total: len,
                    };
                    next.extend(feed(a, [counted]));
                }
                Command::Search {
                    generation,
                    file,
                    job:
                        job @ (SearchJob::Find { .. }
                        | SearchJob::FromTheTop { .. }),
                } => {
                    let doc = a.files[*file].search_doc().clone();
                    let cancel = few_doc::Cancel::new(a.search_generation());
                    let mut hit = None;
                    let mut first = |m| {
                        hit = Some(m);
                        few_doc::Flow::Stop
                    };
                    let wrapped = match job {
                        SearchJob::Find {
                            query, from, dir, ..
                        } => {
                            doc.search(
                                query, *from, *dir, &cancel, &mut first,
                            );
                            None
                        }
                        SearchJob::FromTheTop { query, until } => {
                            let top = Anchor::start(
                                doc.first().unwrap_or(BlockId(0)),
                            );
                            let forward = Direction::Forward;
                            doc.search_until(
                                query, top, *until, forward, &cancel,
                                &mut first,
                            );
                            Some(forward)
                        }
                        SearchJob::Count { .. } => unreachable!("a find"),
                    };
                    let mut results: Vec<AppEvent> = hit
                        .map(|m| AppEvent::SearchHit {
                            generation: *generation,
                            m,
                        })
                        .into_iter()
                        .collect();
                    results.push(AppEvent::SearchDone {
                        generation: *generation,
                        total: u64::from(hit.is_some()),
                        wrapped: wrapped.filter(|_| hit.is_some()),
                    });
                    next.extend(feed(a, results));
                }
                _ => {}
            }
        }
        done.append(&mut queue);
        queue = next;
    }
    done
}

/// Options for these tests: unanimated, without a scrollbar.
pub(super) fn plain_opts() -> Options {
    Options {
        scrollbar: false,
        ..opts_for(Preset::Default)
    }
}

fn piped() -> Piped {
    Piped::new(plain_opts(), 80, 10)
}

/// The rows of a frame of `a`, trailing blanks cut.
pub(super) fn rows(a: &mut App) -> Vec<String> {
    let f = frame(a);
    (0..f.height())
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect()
}

/// The cells of the status row.
fn status_cells(a: &mut App) -> Vec<char> {
    status(a).chars().collect()
}

/// Where `text` starts in `cells`.
fn column(cells: &[char], text: &str) -> usize {
    let want: Vec<char> = text.chars().collect();
    cells
        .windows(want.len())
        .position(|w| w == want.as_slice())
        .unwrap_or_else(|| {
            panic!("{text:?} not in {:?}", String::from_iter(cells))
        })
}

/// What the info box says after `label`.
pub(super) fn info(a: &mut App, label: &str) -> Option<String> {
    press(a, "=");
    let found = rows(a).into_iter().find_map(|row| {
        let at = row.find(&format!("│ {label} "))? + "│ ".len() + label.len();
        Some(
            row[at..]
                .trim_start()
                .trim_end_matches(['│', ' '])
                .to_owned(),
        )
    });
    feed(a, [esc()]);
    found
}

fn numbered_text(from: usize, to: usize) -> Vec<u8> {
    (from..=to)
        .flat_map(|i| format!("line {i}\n").into_bytes())
        .collect()
}

// ---- arriving ----

#[test]
fn an_open_stream_shows_no_percentage_and_grows() {
    let mut p = piped();
    // Nothing has come yet: an empty page called stdin, at once.
    let empty = status(&mut p.app);
    assert!(empty.starts_with(" stdin "), "{empty:?}");
    assert!(!empty.contains('%') && !empty.contains('─'), "{empty:?}");
    frame(&mut p.app);
    assert_eq!(p.app.take_title(), None, "standard input has no title");

    p.write(b"one\ntwo\n");
    let shown = rows(&mut p.app);
    assert_eq!(shown[..3], ["one", "two", ""]);
    let open = status_cells(&mut p.app);
    let row = String::from_iter(&open);
    assert!(row.contains("1–2/…"), "no total before the end: {row:?}");
    assert!(!row.contains('%') && !row.contains('─'), "{row:?}");

    // At the end the percentage fills its slot, blank until now; the name and
    // the hints stay where they were (and with one digit, the line numbers).
    p.end(None);
    let ended = status_cells(&mut p.app);
    let pct = column(&ended, "100%");
    assert!(open[pct..pct + 4].iter().all(|c| *c == ' '), "{row:?}");
    for text in [" stdin ", "/ find · ? help · q quit"] {
        assert_eq!(column(&ended, text), column(&open, text), "{text}");
    }
    assert!(String::from_iter(&ended).contains("1–2/2"));
}

// ---- staying at the end ----

// ---- start commands ----

/// Standard input with the start command `start`, run as few starts.
pub(super) fn started_with(start: StartCmd) -> Piped {
    let opts = Options {
        start: vec![start],
        ..plain_opts()
    };
    let mut p = Piped::new(opts, 80, 10);
    let mut asked = Vec::new();
    p.app.start_commands(&mut asked);
    run(&mut p.app, asked);
    p
}

// ---- reading only so far ----

/// `n` numbered lines, and how many bytes they take.
fn lines_and_len(from: usize, to: usize) -> (Vec<u8>, u64) {
    let text = numbered_text(from, to);
    let len = text.len() as u64;
    (text, len)
}

/// Standard input read 1000 bytes ahead, whose producer wrote 3000 lines,
/// with the first page drawn: what it wrote, and how many bytes.
fn three_thousand_lines_read_1000_ahead() -> (Piped, u64) {
    let mut p = Piped::reading_ahead(1000);
    let (text, len) = lines_and_len(1, 3000);
    p.send(&text);
    p.settle();
    frame(&mut p.app);
    p.settle();
    (p, len)
}

#[test]
fn an_arriving_stream_is_read_only_so_far_past_what_shows() {
    // A producer with far more to write than few reads ahead: few takes
    // only the read-ahead past what it shows, and the producer waits.
    let mut p = Piped::reading_ahead(1000);
    let (text, _) = lines_and_len(1, 3000);
    p.send(&text);
    p.settle();
    assert_eq!(p.taken(), 1000, "nothing shown yet: the read-ahead alone");
    let up_to_line = |n| lines_and_len(1, n).1;
    frame(&mut p.app);
    p.settle();
    let page_one = p.taken();
    assert!(
        (1001..=1000 + up_to_line(9)).contains(&page_one),
        "past the nine lines shown: {page_one}"
    );
    let size = info(&mut p.app, "Size").unwrap();
    assert_eq!(
        size,
        format!("{page_one} bytes so far (waiting for you to read on)")
    );
    assert!(info(&mut p.app, "Lines").unwrap().ends_with(" so far"));

    // A page down shows lines 10 to 18: read on as far past them.
    press(&mut p.app, " ");
    frame(&mut p.app);
    p.settle();
    let page_two = p.taken();
    assert!(
        page_one < page_two && page_two <= 1000 + up_to_line(18),
        "{page_one} then {page_two}"
    );
    assert_eq!(top_line(&p.app), 10);
}

#[test]
fn a_search_reads_on_to_the_end_and_only_then_wraps_or_says_it_found_nothing()
{
    // `line 7` is above the screen only, so the search wraps to it, once
    // it knows nothing below matches: at the end.
    for (pattern, top, said) in [
        ("line 7$", 7, "Wrapped to the top"),
        ("nowhere", 100, "No matches for \"nowhere\""),
    ] {
        let (mut p, len) = three_thousand_lines_read_1000_ahead();
        press(&mut p.app, "100g");
        frame(&mut p.app);
        let asked = feed(&mut p.app, keys(&format!("/{pattern}")));
        run(&mut p.app, asked);
        let asked = feed(&mut p.app, [enter()]);
        run(&mut p.app, asked);
        p.settle();
        assert_eq!(p.taken(), len, "{pattern}: all that came");
        assert_eq!(
            (top_line(&p.app), p.app.message()),
            (100, None),
            "{pattern}"
        );
        p.end(None);
        assert_eq!(top_line(&p.app), top, "{pattern}");
        assert_eq!(p.app.message(), Some(said), "{pattern}");
    }
}

#[test]
fn a_share_of_an_arriving_stream_waits_for_its_end_reading_on() {
    let (mut p, len) = three_thousand_lines_read_1000_ahead();
    press(&mut p.app, "50%");
    assert_eq!(p.app.message(), Some("Reading to the end…"));
    p.settle();
    assert_eq!(p.taken(), len, "all that came");
    assert_eq!(top_line(&p.app), 1, "no end yet");
    p.end(None);
    assert_eq!(p.app.message(), None);
    // Where it goes in the same lines from a file.
    let mut file = app_opts(&refs(&numbered(3000)), 80, 10, plain_opts());
    press(&mut file, "50%");
    assert_eq!(top_line(&p.app), top_line(&file));
}

#[test]
fn a_line_past_what_came_waits_for_it_reading_on() {
    let (mut p, _) = three_thousand_lines_read_1000_ahead();
    press(&mut p.app, "2500g");
    assert_eq!(p.app.message(), Some("Waiting for line 2500…"));
    p.settle();
    assert_eq!(top_line(&p.app), 2500);
    assert_eq!(p.app.message(), None);
    // A line that came lands as on a file.
    press(&mut p.app, "20g");
    assert_eq!((top_line(&p.app), p.app.message()), (20, None));
}

// ---- what can't be done ----

// ---- pictures ----

#[test]
fn a_piped_book_opens_once_all_of_it_came() {
    let piped = |name: &str| {
        let mut p = Piped::new(plain_opts(), 80, 24);
        p.app.set_cell_px(Some((10, 20)));
        p.app.set_graphics(crate::app::Graphics::Known(None));
        p.app.start_commands(&mut Vec::new());
        let bytes = std::fs::read(super::books::fixture(name)).unwrap();
        let (first, rest) = bytes.split_at(bytes.len() / 2);
        p.write(first);
        // Nothing of it shows until all of it came: its parts lie at both
        // ends.
        assert!(rows(&mut p.app)[..23].iter().all(String::is_empty));
        p.write(rest);
        p.end(None);
        p
    };
    // The book from its front, the cover its line where the terminal draws no
    // pictures. A book of text alone has no other view, piped as from a file.
    // So an FB2, XML whose root says it is one, and an AZW3.
    for name in ["small3.epub", "fb2/small.fb2", "mobi/small.azw3"] {
        let mut p = piped(name);
        assert_eq!(
            rows(&mut p.app)[..4],
            ["[image: Cover]", "", "# A Small Book", "══════════════"],
            "{name}"
        );
        assert!(p.app.file().views().is_none(), "{name}");
    }
    // A locked one says why in its place.
    let mut p = piped("locked.epub");
    let shown = rows(&mut p.app).join("\n");
    assert!(shown.contains("this book is locked (DRM)"), "{shown}");
    // A DjVu: blank until all of it came, then its pages.
    let mut p = Piped::new(plain_opts(), 80, 24);
    p.app.set_cell_px(Some((10, 20)));
    p.app.set_graphics(crate::app::Graphics::Known(Some(
        few_graphics::Protocol::Kitty,
    )));
    p.app.start_commands(&mut Vec::new());
    let made = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-djvu/tests/fixtures/made.djvu"),
    )
    .unwrap();
    let (first, rest) = made.split_at(made.len() / 2);
    p.write(first);
    assert!(rows(&mut p.app)[..23].iter().all(String::is_empty));
    p.write(rest);
    p.end(None);
    assert!(p.app.file().paged.is_some(), "its pages");
    assert!(
        status(&mut p.app).contains("page 1–1/4"),
        "{}",
        status(&mut p.app)
    );
    // A comic, named one: blank until all of it came, then its spreads from
    // its cover.
    let opts = Options {
        format: Some("comic".to_owned()),
        ..plain_opts()
    };
    let mut p = Piped::new(opts, 80, 24);
    p.app.set_cell_px(Some((10, 20)));
    p.app.set_graphics(crate::app::Graphics::Known(Some(
        few_graphics::Protocol::Kitty,
    )));
    p.app.start_commands(&mut Vec::new());
    let comic =
        std::fs::read(super::books::fixture("comic/small.cbz")).unwrap();
    let (first, rest) = comic.split_at(comic.len() / 2);
    p.write(first);
    assert!(rows(&mut p.app)[..23].iter().all(String::is_empty));
    p.write(rest);
    p.end(None);
    assert!(p.app.file().paged.is_some(), "its spreads");
    let said: Vec<String> = status(&mut p.app)
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    assert!(said.join(" ").contains("page 1–1/10"), "{said:?}");
}
