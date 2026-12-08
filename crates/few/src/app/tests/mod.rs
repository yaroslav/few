//! App tests: drive the state machine with events and assert on its state,
//! the commands it emits and the frames it composes.

mod anim;
mod books;
mod colours;
mod comics;
mod compressed;
mod djvu;
mod edit;
mod encodings;
mod files;
mod files_marks;
mod follow;
mod headings;
mod highlighting;
mod html;
mod html_article;
mod html_pictures;
mod html_tables;
mod html_views;
mod images;
mod keys;
mod links;
mod markdown;
mod moving;
mod page_marks;
mod page_zoom;
mod pages;
mod pdf;
mod pdf_reload;
mod pdf_search;
mod picture_marks;
mod prefetch;
mod props;
mod reload;
mod search;
mod slide;
mod status_line_off;
mod stdin;
mod table;
mod table_links;
mod table_looks;
mod table_views;
mod views;
mod zoom;

use std::io;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use few_doc::{
    Anchor, BlockId, Direction, Document, LineNumber, Match, Refresh,
};
use few_fmt_text::PlainStyler;
use few_opts::{CaseOpt, Options, Preset, StartCmd};
use few_stream::{ByteStore, MemStore, StreamDocument};
use few_term::{Frame, Input, KeyCode, KeyEvent, MouseEvent, Reply, Shift};
use ratatui_core::style::{Color, Modifier};

use super::*;
use crate::ui::test_support::row_text;

// ---- building apps ----

fn lines_text(lines: &[&str]) -> Vec<u8> {
    lines
        .iter()
        .flat_map(|l| format!("{l}\n").into_bytes())
        .collect()
}

/// `"line 1"` .. `"line n"`.
fn numbered(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("line {i}")).collect()
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

fn mem(lines: &[&str]) -> Arc<MemStore> {
    Arc::new(MemStore::new(lines_text(lines)))
}

/// Options for tests: animation off (so moves land at once), the scrollbar on
/// (most layouts here were written with it; `--scrollbar` is opt-in), and one
/// bottom row, the status row with its hints (`--no-keys-line`: the text
/// heights here were written for it; the keys line has tests of its own).
fn opts_for(preset: Preset) -> Options {
    Options {
        preset,
        animation: false,
        scrollbar: true,
        keys_line: Some(false),
        ..Options::default()
    }
}

/// A file over `store`; `index` counts its lines (inline for small stores).
fn file_over(name: &str, store: Arc<dyn ByteStore>, index: bool) -> FileView {
    let doc: Arc<dyn Document> =
        Arc::new(StreamDocument::new(store, PlainStyler));
    let mut fv = FileView::new(name.to_owned(), doc.clone());
    if index {
        fv.counter = doc.start_background(Arc::new(|_| {}));
    }
    fv
}

fn app_opts(lines: &[&str], w: u16, h: u16, opts: Options) -> App {
    App::new(vec![file_over("test.txt", mem(lines), true)], opts, (w, h))
}

fn app_with(lines: &[&str], w: u16, h: u16, preset: Preset) -> App {
    app_opts(lines, w, h, opts_for(preset))
}

/// `n` numbered lines at 40×10 (9 content rows).
fn app_lines(n: usize, preset: Preset) -> App {
    app_with(&refs(&numbered(n)), 40, 10, preset)
}

// ---- events ----

fn key_event(k: KeyEvent) -> AppEvent {
    AppEvent::Input(Input::Key(k))
}
fn key(c: char) -> AppEvent {
    key_event(KeyEvent::char(c))
}
fn keys(s: &str) -> Vec<AppEvent> {
    s.chars().map(key).collect()
}
fn ctrl(c: char) -> AppEvent {
    key_event(KeyEvent::ctrl(c))
}
fn named(code: KeyCode) -> AppEvent {
    key_event(KeyEvent::plain(code))
}
fn esc() -> AppEvent {
    named(KeyCode::Esc)
}
fn enter() -> AppEvent {
    named(KeyCode::Enter)
}
fn backspace() -> AppEvent {
    named(KeyCode::Backspace)
}
fn wheel_down() -> AppEvent {
    AppEvent::Input(Input::Mouse(MouseEvent::WheelDown { x: 0, y: 0 }))
}
fn wheel_up() -> AppEvent {
    AppEvent::Input(Input::Mouse(MouseEvent::WheelUp { x: 0, y: 0 }))
}
fn osc(n: u16, value: &str) -> AppEvent {
    AppEvent::Input(Input::Reply(Reply::Osc(n, value.to_owned())))
}

fn feed(
    a: &mut App,
    evs: impl IntoIterator<Item = AppEvent>,
) -> Vec<Command> {
    let mut out = Vec::new();
    for e in evs {
        a.handle(e, &mut out);
    }
    out
}
fn press(a: &mut App, s: &str) -> Vec<Command> {
    feed(a, keys(s))
}

// ---- search events ----

fn generation(a: &App) -> u64 {
    a.search_generation().load(SeqCst)
}
fn block_of_line(a: &App, n: u64) -> BlockId {
    a.files[a.current].doc.block_for_line(n).unwrap()
}
/// A hit on line `n` at byte `offset`, for the current generation.
fn hit(a: &App, n: u64, offset: u32, len: u32) -> AppEvent {
    AppEvent::SearchHit {
        generation: generation(a),
        m: Match {
            anchor: Anchor {
                block: block_of_line(a, n),
                offset,
            },
            len,
        },
    }
}
fn done(a: &App, total: u64, wrapped: Option<Direction>) -> AppEvent {
    AppEvent::SearchDone {
        generation: generation(a),
        total,
        wrapped,
    }
}

// ---- inspecting commands ----

fn quits(c: &[Command]) -> bool {
    c.iter().any(|x| matches!(x, Command::Quit))
}

/// `(generation, from, dir, wrap, pattern)` of each search for a match.
fn starts(c: &[Command]) -> Vec<(u64, Anchor, Direction, bool, String)> {
    c.iter()
        .filter_map(|x| match x {
            Command::Search {
                generation,
                job:
                    SearchJob::Find {
                        query,
                        from,
                        dir,
                        wrap,
                    },
                ..
            } => Some((
                *generation,
                *from,
                *dir,
                *wrap,
                query.pattern().to_owned(),
            )),
            _ => None,
        })
        .collect()
}

fn restarts(c: &[Command]) -> Vec<usize> {
    c.iter()
        .filter_map(|x| match x {
            Command::RestartIndexing { file } => Some(*file),
            _ => None,
        })
        .collect()
}

// ---- inspecting state and frames ----

fn line_of(a: &App, b: BlockId) -> u64 {
    match a.files[a.current].doc.line_number(b) {
        LineNumber::Known(n) => n,
        other => panic!("line number of {b:?} is {other:?}"),
    }
}
/// Line number of the top row's block.
fn top_line(a: &App) -> u64 {
    line_of(a, a.files[a.current].viewport.top().block)
}
fn frame(a: &mut App) -> Frame {
    let (w, h) = a.size;
    let mut f = Frame::new(w, h);
    a.compose(&mut f);
    f
}
/// The rows of the thumb in the scrollbar column.
fn thumb(f: &Frame) -> Vec<u16> {
    (0..f.height() - 1)
        .filter(|&y| symbol(f, f.width() - 1, y) == "█")
        .collect()
}
fn status(a: &mut App) -> String {
    let f = frame(a);
    row_text(&f, f.height() - 1)
}
/// The colour and boldness of `text` in the bottom row.
fn status_style(a: &mut App, text: &str) -> (Color, bool) {
    let f = frame(a);
    let y = f.height() - 1;
    let x = crate::ui::test_support::col_of(&f, y, text);
    let c = f.buf.cell((x, y)).unwrap();
    (c.fg, c.modifier.contains(Modifier::BOLD))
}

fn cell_has(f: &Frame, x: u16, y: u16, m: Modifier) -> bool {
    f.buf.cell((x, y)).unwrap().modifier.contains(m)
}
fn dim(f: &Frame, x: u16, y: u16) -> bool {
    cell_has(f, x, y, Modifier::DIM)
}
fn reversed(f: &Frame, x: u16, y: u16) -> bool {
    cell_has(f, x, y, Modifier::REVERSED)
}
fn symbol(f: &Frame, x: u16, y: u16) -> &str {
    f.buf.cell((x, y)).unwrap().symbol()
}

/// A store over `MemStore` whose reads fail while `failing` is set.
struct FlakyStore {
    inner: MemStore,
    failing: std::sync::atomic::AtomicBool,
}
impl FlakyStore {
    fn new(lines: &[&str]) -> Arc<FlakyStore> {
        Arc::new(FlakyStore {
            inner: MemStore::new(lines_text(lines)),
            failing: std::sync::atomic::AtomicBool::new(false),
        })
    }
    fn fail(&self, on: bool) {
        self.failing.store(on, SeqCst);
    }
}
impl ByteStore for FlakyStore {
    fn len(&self) -> u64 {
        self.inner.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if self.failing.load(SeqCst) {
            return Err(io::Error::other("eio"));
        }
        self.inner.read_at(offset, buf)
    }
    fn refresh(&self) -> io::Result<Refresh> {
        self.inner.refresh()
    }
}
