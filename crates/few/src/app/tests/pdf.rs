//! PDFs in the app: opened from a file at their first page, `v` between the
//! pages and the text at the same place, the text first where the terminal
//! draws no pictures, what the info box tells, and the text view's
//! paragraphs, which wrap between words and are laid out again as their
//! pages' text comes (its headings, lists and code: `pdf_text.rs`).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use few_fmt_pdf::test_support::PdfBuilder;
use few_graphics::Protocol;

use super::anim::{fake_clock, now, tick};
use super::colours::Dir;
use super::stdin::{Piped, info, plain_opts};
use super::*;
use crate::app::Graphics;
use crate::origin::FileOrigin;

/// The text rows of the frame, trailing blanks left out.
pub(super) fn rows(a: &mut App) -> Vec<String> {
    let f = frame(a);
    (0..f.height() - 1)
        .map(|y| row_text(&f, y).trim_end().to_owned())
        .collect()
}

/// A PDF of `pages` US Letter pages (612×792 pt, 816×1056 px), each with four
/// paragraphs of two lines at known heights, their first lines' baselines
/// 700, 500, 300 and 100 pt up from the foot of the page: `alpha N`, `bravo
/// N`, `charlie N` and `delta N` (N the page's number), each going on `goes
/// on` a line below; a running title over them and the page's number under
/// them.
pub(super) fn lettered(pages: usize) -> PdfBuilder {
    (1..=pages).fold(PdfBuilder::new(), |pdf, n| {
        // A running title at the top and the page's number at its foot, as a
        // paper's: the text view shows them dim, where they are.
        let pdf = pdf
            .page(612.0, 792.0)
            .text(72.0, 760.0, 9.0, "A RUNNING TITLE")
            .text(300.0, 40.0, 10.0, &n.to_string());
        ["alpha", "bravo", "charlie", "delta"]
            .into_iter()
            .zip([700.0, 500.0, 300.0, 100.0])
            .fold(pdf, |pdf, (word, y)| {
                pdf.text(72.0, y, 10.0, &format!("{word} {n}")).text(
                    72.0,
                    y - 12.0,
                    10.0,
                    "goes on",
                )
            })
    })
}

/// `pdf` written to `name` in `dir` and opened as few opens a file named on
/// the command line, with its other view.
pub(super) fn opened(dir: &Dir, name: &str, pdf: &PdfBuilder) -> FileView {
    let path = dir.file(name, &pdf.build());
    open_path(&path)
}

/// The file at `path`, opened as few opens a file named on the command
/// line, called by its name alone.
pub(super) fn open_path(path: &Path) -> FileView {
    let origin = Arc::new(FileOrigin::new(path.to_path_buf()));
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    FileView::open(name, origin).unwrap()
}

/// Unanimated, no scrollbar.
pub(super) fn still() -> Options {
    Options {
        animation: false,
        scrollbar: false,
        ..opts_for(Preset::Default)
    }
}

/// `view` in a window of `size`, its cells 10×20 px, drawn as `graphics`
/// says.
pub(super) fn app_of(
    view: FileView,
    size: (u16, u16),
    graphics: Graphics,
) -> App {
    let mut a = App::new(vec![view], still(), size);
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(graphics);
    a
}

/// Draws frames and the pages each asks for, as a worker would, until none is
/// asked for.
pub(super) fn draw_pages(a: &mut App) {
    loop {
        frame(a);
        let Some(job) = a.take_decode() else {
            return;
        };
        feed(a, [job.run()]);
    }
}

/// The first text row of the frame, and the bottom row.
fn top_and_status(a: &mut App) -> (String, String) {
    let f = frame(a);
    let status = row_text(&f, f.height() - 1);
    (row_text(&f, 0).trim_end().to_owned(), status)
}

/// What the runtime does with [`Command::AwaitOpening`]: once the opening is
/// done, the app hears [`AppEvent::Opened`].
pub(super) fn opened_when_done(a: &mut App, out: Vec<Command>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut awaited = 0;
    for command in out {
        if let Command::AwaitOpening { file, opening } = command {
            let tx = tx.clone();
            opening.when_done(move || {
                let _ = tx.send(file);
            });
            awaited += 1;
        }
    }
    assert!(awaited > 0, "an opening awaited");
    for _ in 0..awaited {
        let file = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the PDF opened");
        let out = feed(a, [AppEvent::Opened { file }]);
        // What it asks for in turn (a reload's opening) is done at once.
        assert!(
            out.iter()
                .all(|c| !matches!(c, Command::AwaitOpening { .. }))
        );
    }
}

/// Whether `out` asks to hear when an opening is done.
fn awaits(out: &[Command]) -> bool {
    out.iter()
        .any(|c| matches!(c, Command::AwaitOpening { .. }))
}

#[test]
fn a_piped_pdf_opens_in_its_text_where_the_terminal_draws_no_pictures() {
    let pdf = lettered(2).build();
    let mut p = Piped::new(plain_opts(), 80, 24);
    p.app.set_cell_px(Some((10, 20)));
    p.app.set_graphics(Graphics::Known(None));
    let mut out = Vec::new();
    p.app.start_commands(&mut out);
    p.write(&pdf);
    p.end(None);
    assert_eq!(
        rows(&mut p.app)[..5],
        ["── page 1 ──", "", "A RUNNING TITLE", "", "alpha 1 goes on"]
    );
    assert!(p.app.message.is_none(), "quietly");
    press(&mut p.app, "v");
    assert!(p.app.file().paged.is_some(), "the pages a key away");
}

#[test]
fn a_pdf_shown_again_after_the_terminal_answered_none_opens_in_its_text() {
    // Shown while the terminal was still asked, left, and the answer came
    // meanwhile: the next time it shows, it shows its text.
    let dir = Dir::new("pdf-shown-again");
    let first = opened(&dir, "a.pdf", &lettered(2));
    let second = opened(&dir, "b.pdf", &lettered(2));
    let mut a = App::new(vec![first, second], still(), (40, 8));
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(Graphics::Ask);
    fake_clock(&mut a);
    let mut out = Vec::new();
    a.start_commands(&mut out);
    frame(&mut a);
    press(&mut a, ":n");
    frame(&mut a);
    press(&mut a, ":p");
    tick(&mut a, now() + Duration::from_millis(100));
    frame(&mut a);
    assert!(a.file().paged.is_none(), "a.pdf shows its text");
    press(&mut a, ":n");
    assert!(a.file().paged.is_none(), "b.pdf shows its text too");
    assert_eq!(top_and_status(&mut a).0, "── page 1 ──");
}

#[test]
fn v_there_and_back_without_moving_keeps_the_line_on_top_in_a_second_column()
{
    // Two columns of eight lines at the same heights: the text reads the left
    // one, then the right one.
    let pdf = (0..8).fold(PdfBuilder::new().page(612.0, 792.0), |pdf, n| {
        let y = 700.0 - 14.0 * n as f32;
        pdf.text(72.0, y, 10.0, &format!("left line {n} of the first column"))
            .text(
                340.0,
                y,
                10.0,
                &format!("right line {n} of the second column"),
            )
    });
    let dir = Dir::new("pdf-columns");
    let view = opened(&dir, "paper.pdf", &pdf);
    let mut a = app_of(view, (40, 8), Graphics::Known(Some(Protocol::Kitty)));
    draw_pages(&mut a);
    press(&mut a, "v");
    // The text of the page, read: as the worker would have it.
    let book = a.file().book.clone().unwrap();
    book.text_at(
        few_doc::UnitPlace { unit: 0, y: 0.5 },
        Duration::from_secs(5),
    );
    feed(
        &mut a,
        [AppEvent::Remade {
            file: 0,
            blocks: 0..1 << 32,
        }],
    );
    // Down to the second column, at the height of the first's start.
    let mut moved = 0;
    while !rows(&mut a)[0].starts_with("right line 0") {
        press(&mut a, "j");
        moved += 1;
        assert!(moved < 60, "{:?}", rows(&mut a));
    }
    let top = rows(&mut a)[0].clone();
    press(&mut a, "v");
    draw_pages(&mut a);
    press(&mut a, "v");
    assert_eq!(rows(&mut a)[0], top);
}

#[test]
fn a_pdf_slow_to_open_shows_a_blank_page_area_saying_so_then_its_pages() {
    let gate = Arc::new(crate::origin::OpenGate::default());
    crate::origin::hold_openings(&gate);
    let dir = Dir::new("pdf-slow-to-open");
    let view = opened(&dir, "paper.pdf", &lettered(3));
    let opts = Options {
        start: vec![few_opts::StartCmd::Line(2)],
        ..still()
    };
    let mut a = App::new(vec![view], opts, (40, 8));
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(Graphics::Known(Some(Protocol::Kitty)));
    let mut out = Vec::new();
    a.start_commands(&mut out);
    assert!(awaits(&out));

    // Meanwhile: a blank page area, the status row saying it is opening.
    assert!(
        rows(&mut a).iter().all(String::is_empty),
        "{:?}",
        rows(&mut a)
    );
    assert!(
        status(&mut a).contains("PDF · opening…"),
        "{}",
        status(&mut a)
    );
    assert_eq!(info(&mut a, "PDF").as_deref(), Some("opening…"));
    assert!(a.take_decode().is_none());
    press(&mut a, "v");
    assert_eq!(a.message(), Some("The PDF is still opening"));

    // Opened: its pages, from the page the command line asked for, and its
    // text beside.
    gate.release();
    opened_when_done(&mut a, out);
    assert!(a.file().paged.is_some());
    assert_eq!(a.file().viewport.top().block.0, 1, "page 2 on top");
    feed(&mut a, [ctrl('l')]);
    assert!(status(&mut a).contains(" 2–"), "{}", status(&mut a));
    draw_pages(&mut a);
    assert!(symbol(&frame(&mut a), 2, 1).starts_with('\u{10EEEE}'));
    press(&mut a, "v");
    assert_eq!(rows(&mut a)[0], "── page 2 ──");
}

/// A PDF's header and its first object, and no more: one being written,
/// unreadable.
fn half_written() -> Vec<u8> {
    let whole = lettered(1).build();
    let first = whole.windows(6).position(|w| w == b"endobj").unwrap() + 6;
    whole[..first].to_vec()
}

#[test]
fn a_pdf_whose_opening_is_overtaken_by_a_reading_that_fails_says_why() {
    // Opening, then rewritten (half written as a key looks), both slow: the
    // later reading takes over, and fails.
    let gate = Arc::new(crate::origin::OpenGate::default());
    crate::origin::hold_openings(&gate);
    let dir = Dir::new("pdf-overtaken");
    let path = dir.file("paper.pdf", &lettered(2).build());
    let mut a = app_of(
        open_path(&path),
        (60, 8),
        Graphics::Known(Some(Protocol::Kitty)),
    );
    let mut out = Vec::new();
    a.start_commands(&mut out);
    std::fs::write(&path, half_written()).unwrap();
    out.extend(feed(&mut a, [ctrl('l')]));
    gate.release();
    opened_when_done(&mut a, out);
    assert!(a.file().opening.is_none(), "still opening");
    assert!(!status(&mut a).contains("opening…"), "{}", status(&mut a));
    assert!(
        rows(&mut a)
            .iter()
            .any(|row| row.contains("the file is damaged")),
        "{:?}",
        rows(&mut a)
    );
}

/// A file opened as few opens one named on the command line, whose next
/// opening finds it still being written: `more` lands on it right after that
/// opening started.
struct Busy {
    file: FileOrigin,
    more: std::sync::Mutex<Option<Vec<u8>>>,
}

impl Origin for Busy {
    fn stamp(&self) -> Result<Stamp, LookError> {
        self.file.stamp()
    }
    fn open(&self) -> Result<Arc<dyn Document>, String> {
        let doc = self.file.open();
        if let Some(more) = self.more.lock().unwrap().take() {
            std::fs::write(self.file.file(), more).unwrap();
        }
        doc
    }
    fn path(&self) -> Option<&Path> {
        self.file.path()
    }
    fn other_view(&self) -> Option<OtherView> {
        self.file.other_view()
    }
    fn opening(&self) -> Option<Arc<dyn Opening>> {
        self.file.opening()
    }
    fn opened(&self) -> Option<Result<Arc<dyn Document>, String>> {
        self.file.opened()
    }
}

#[test]
fn a_pdf_written_again_while_it_opens_shows_once_its_last_reading_opened() {
    // Opening, then rewritten as a key looks, and written again while that
    // reading starts: once the first opening and then the second are done,
    // the PDF shows, with no other key.
    let first = Arc::new(crate::origin::OpenGate::default());
    crate::origin::hold_openings(&first);
    let dir = Dir::new("pdf-written-while-opening");
    let path = dir.file("paper.pdf", &lettered(2).build());
    let busy = Arc::new(Busy {
        file: FileOrigin::new(path.clone()),
        more: std::sync::Mutex::new(None),
    });
    let view = FileView::open("paper.pdf".to_owned(), busy.clone()).unwrap();
    let mut a = app_of(view, (60, 8), Graphics::Known(Some(Protocol::Kitty)));
    let mut started = Vec::new();
    a.start_commands(&mut started);

    let second = Arc::new(crate::origin::OpenGate::default());
    crate::origin::hold_openings(&second);
    std::fs::write(&path, lettered(3).build()).unwrap();
    *busy.more.lock().unwrap() = Some(lettered(4).build());
    let reload = feed(&mut a, [ctrl('l')]);

    first.release();
    opened_when_done(&mut a, started);
    second.release();
    opened_when_done(&mut a, reload);
    assert!(a.file().opening.is_none(), "still opening");
    assert_eq!(a.message(), Some("The file changed on disk, reloaded"));
    draw_pages(&mut a);
    assert!(symbol(&frame(&mut a), 2, 1).starts_with('\u{10EEEE}'));
}

#[test]
fn start_commands_held_for_a_pdf_opening_run_on_it_and_no_other() {
    // `few +2 a.pdf b.pdf`, both slow to open, and `:n` before `a.pdf`
    // opened: `+2` is `a.pdf`'s, run once it shows opened; `b.pdf` shows from
    // its top.
    let gate = Arc::new(crate::origin::OpenGate::default());
    crate::origin::hold_openings(&gate);
    let dir = Dir::new("pdf-start-held");
    let first = opened(&dir, "a.pdf", &lettered(3));
    let second = opened(&dir, "b.pdf", &lettered(3));
    let opts = Options {
        start: vec![few_opts::StartCmd::Line(2)],
        ..still()
    };
    let mut a = App::new(vec![first, second], opts, (40, 8));
    a.set_cell_px(Some((10, 20)));
    a.set_graphics(Graphics::Known(Some(Protocol::Kitty)));
    let mut out = Vec::new();
    a.start_commands(&mut out);
    out.extend(press(&mut a, ":n"));
    gate.release();
    opened_when_done(&mut a, out);
    assert_eq!(a.current, 1);
    assert_eq!(a.file().viewport.top().block.0, 0, "b.pdf from its top");
    press(&mut a, ":p");
    assert_eq!(a.file().viewport.top().block.0, 1, "a.pdf at page 2");
}
