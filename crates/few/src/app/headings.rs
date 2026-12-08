//! A document's headings and its title. `]` and `[` go to the next and the
//! previous heading (with a count, the nth), from the line on top; `c` shows
//! the contents, a box listing the headings, indented by level, to pick one
//! to go to. Each jump is a jump as any, so `''` comes back. A view whose
//! document has no headings has none of these: its keys do nothing and
//! nothing names them.
//!
//! A view asks its document once for its headings and its title. A PDF's
//! headings grow as its pages are read, so they are read again after each
//! event; a markdown file's source has the headings of the file's text, read
//! beside the viewer when the file is large. The terminal's title shows the
//! file's own title, the one its document says, else the one its other view
//! says once that opened (a source keeps its preview's).

use std::cmp::Ordering;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use few_doc::{
    Anchor, Direction, Document, Heading, HeadingAt, Headings, cell_width,
};
use few_fmt_md::{MAX_MARKDOWN_BYTES, source_headings, source_headings_in};
use few_format::TextEncoding;
use few_stream::ByteStore;
use few_term::{KeyCode, KeyEvent};

use super::marks::Spot;
use super::opening::{Awaited, Opening};
use super::pages::{TEXT_WAIT, page_row_on_top};
use super::{App, Command, FileView, Mode};
use crate::keymap::{Action, Resolved};
use crate::ui::contents_indent;

/// The largest markdown file whose headings are read on the viewer's thread;
/// a larger one's are read beside it.
const READ_AT_ONCE: u64 = 1 << 20;

/// What a view knows of its document's headings and title, asked of it once.
#[derive(Default)]
pub(super) struct Seen {
    /// The document it knows them of: a view showing another (its file read
    /// anew) asks that one afresh. Weak, so the old document goes, and never
    /// one at its address.
    of: Option<Weak<dyn Document>>,
    found: Found,
    /// Its headings are a markdown source's, read from its text: read again
    /// when that changes (grows).
    text: bool,
    /// The title its document says, once asked.
    title: Option<Option<String>>,
    /// The heading the last move went to and where it left the view: a move
    /// from there goes on from that heading (near the end, the heading may
    /// not be on top).
    last: Option<(Heading, Anchor)>,
    /// The widest line of the contents of the list it knows, once measured.
    widest: Option<usize>,
}

/// What a view found of its document's headings.
#[derive(Default)]
enum Found {
    /// Not asked yet.
    #[default]
    Unasked,
    /// It has none, nor will it.
    None,
    /// Its headings, and the list last read of them.
    Listed {
        headings: Arc<dyn Headings>,
        list: Arc<[Heading]>,
    },
    /// The source of a markdown file too large to read on the viewer's
    /// thread, and what it shows its text in: read beside it as soon as the
    /// app can ask the runtime to tell when that is done.
    Large(Text, Option<TextEncoding>),
    /// Being read beside the viewer.
    Reading(Arc<Reading>),
    /// The text of a markdown source still arriving (a compressed file being
    /// unpacked): read once all of it came.
    Later(Arc<dyn ByteStore>),
}

/// Where a markdown source's text is read from: its file, or what holds the
/// text a compressed file (or a stream) brought.
#[derive(Clone)]
enum Text {
    File(PathBuf),
    Store(Arc<dyn ByteStore>),
}

impl Text {
    /// How long it is, when that can be told.
    fn len(&self) -> Option<u64> {
        match self {
            Text::File(path) => {
                std::fs::metadata(path).ok().map(|meta| meta.len())
            }
            Text::Store(store) => Some(store.len()),
        }
    }

    /// Its bytes, a byte past the most that few previews at most; `None` when
    /// they can't be read.
    fn read(&self) -> Option<Vec<u8>> {
        let most = MAX_MARKDOWN_BYTES + 1;
        let mut bytes = Vec::new();
        match self {
            Text::File(path) => {
                let file = File::open(path).ok()?;
                file.take(most).read_to_end(&mut bytes).ok()?;
            }
            Text::Store(store) => {
                let len = store.len().min(most);
                bytes.resize(usize::try_from(len).ok()?, 0);
                let mut at = 0;
                while at < bytes.len() {
                    match store
                        .read_direct(at as u64, &mut bytes[at..])
                        .ok()?
                    {
                        0 => break,
                        n => at += n,
                    }
                }
                bytes.truncate(at);
            }
        }
        Some(bytes)
    }
}

impl Seen {
    /// The list of headings last read, empty or not.
    fn list(&self) -> Option<Arc<[Heading]>> {
        match &self.found {
            Found::Listed { list, .. } => Some(Arc::clone(list)),
            _ => None,
        }
    }
}

impl FileView {
    /// What it knows of its document, forgotten once its document is another.
    fn seen(&mut self) -> &mut Seen {
        let doc = Arc::as_ptr(&self.doc);
        let same = (self.seen.of.as_ref())
            .is_some_and(|of| std::ptr::addr_eq(of.as_ptr(), doc));
        if !same {
            self.seen = Seen {
                of: Some(Arc::downgrade(&self.doc)),
                ..Seen::default()
            };
        }
        &mut self.seen
    }

    /// It shows another document: what it asked of the old one (its headings,
    /// which may hold the old text's store, and its title) is let go of, and
    /// asked of the new one.
    pub(super) fn forget_headings(&mut self) {
        self.seen = Seen::default();
    }

    /// Its headings as known now, `None` while it has none: asked of its
    /// document the first time, or for a markdown file's source read from the
    /// file (beside the viewer when it is large, none until then). A list
    /// still empty (a PDF whose pages read so far have none) is read again.
    pub(super) fn headings(&mut self) -> Option<Arc<[Heading]>> {
        if matches!(self.seen().found, Found::Unasked) {
            let (found, text) = self.find_headings();
            self.seen.found = found;
            self.seen.text = text;
        }
        match &mut self.seen.found {
            Found::Listed { headings, list } => {
                if list.is_empty() {
                    *list = headings.list();
                }
                (!list.is_empty()).then(|| Arc::clone(list))
            }
            _ => None,
        }
    }

    /// Its headings read again now (a PDF's grow as its pages are read), for
    /// a key that moves by them.
    fn headings_now(&mut self) -> Option<Arc<[Heading]>> {
        self.headings();
        if let Found::Listed { headings, list } = &mut self.seen.found {
            let now = headings.list();
            if !Arc::ptr_eq(&now, list) {
                *list = now;
                self.seen.widest = None;
            }
        }
        self.headings()
    }

    /// Whether it has headings, as last read (nothing is asked): what the
    /// keys line and the help name.
    pub(super) fn has_headings(&self) -> bool {
        let doc = Arc::as_ptr(&self.doc);
        let current = (self.seen.of.as_ref())
            .is_some_and(|of| std::ptr::addr_eq(of.as_ptr(), doc));
        current
            && matches!(
                &self.seen.found,
                Found::Listed { list, .. } if !list.is_empty()
            )
    }

    /// Its text changed (grew, or was read anew in place): a markdown
    /// source's headings, read from it, are read again when next asked for.
    pub(super) fn forget_text_headings(&mut self) {
        let seen = self.seen();
        if seen.text {
            seen.found = Found::Unasked;
            seen.widest = None;
        }
    }

    /// Its document's headings; a markdown source's, from its text (and
    /// whether they are): none for one too large to preview, unread; one
    /// still arriving read once it came.
    fn find_headings(&self) -> (Found, bool) {
        if let Some(headings) = self.doc.headings() {
            let list = headings.list();
            return (Found::Listed { headings, list }, false);
        }
        let Some(text) = self.markdown_text() else {
            return (Found::None, false);
        };
        if let Text::Store(store) = &text
            && !store.is_complete()
        {
            return (Found::Later(Arc::clone(store)), true);
        }
        let encoding = self.encoding();
        let found = match text.len() {
            Some(len) if len > MAX_MARKDOWN_BYTES => Found::None,
            Some(len) if len <= READ_AT_ONCE => {
                listed(read_headings(&text, encoding))
            }
            Some(_) => Found::Large(text, encoding),
            None => Found::None,
        };
        (found, true)
    }

    /// Where the markdown it shows as its source is read from: the file, or
    /// what holds the text a compressed file or a stream brought. `None` for
    /// anything else (a preview has headings of its own).
    fn markdown_text(&self) -> Option<Text> {
        if self.rendered.is_some() {
            return None;
        }
        let origin = self.on_disk.as_ref().map(|disk| disk.origin());
        if let Some(path) = origin.and_then(|origin| origin.markdown_text()) {
            return Some(Text::File(path.to_owned()));
        }
        let store = self.stream.as_ref()?.markdown_text()?;
        Some(Text::Store(Arc::clone(store)))
    }

    /// The title its document says is asked again (a comic's `ComicInfo.xml`
    /// read late).
    pub(super) fn forget_title(&mut self) {
        self.seen().title = None;
    }

    /// The title its document says, asked once.
    fn own_title(&mut self) -> Option<&str> {
        if self.seen().title.is_none() {
            self.seen.title = Some(self.doc.title());
        }
        self.seen.title.as_ref().and_then(Option::as_deref)
    }

    /// The file's own title: its document's, else the one the view beside it
    /// says once that opened (a source keeps its preview's); `None` for a
    /// file never shown as what says one.
    pub(super) fn title(&mut self) -> Option<&str> {
        if self.own_title().is_some() {
            return self.own_title();
        }
        self.parked_mut().and_then(FileView::own_title)
    }

    /// The contents' widest line, in columns: a heading's indent and title.
    fn contents_widest(&mut self, list: &[Heading]) -> usize {
        *self.seen().widest.get_or_insert_with(|| {
            (list.iter())
                .map(|h| contents_indent(h.level) + cell_width(&h.title))
                .max()
                .unwrap_or(0)
        })
    }
}

/// What `found` headings come to: listed, or none.
fn listed(found: Vec<Heading>) -> Found {
    if found.is_empty() {
        return Found::None;
    }
    let list: Arc<[Heading]> = found.into();
    Found::Listed {
        headings: Arc::new(Arc::clone(&list)),
        list,
    }
}

/// The headings of markdown `text` where its source shows them, in `encoding`
/// (the one its source view shows it in), else in what its start tells; none
/// for text that can't be read, or more than few previews.
fn read_headings(
    text: &Text,
    encoding: Option<TextEncoding>,
) -> Vec<Heading> {
    let Some(bytes) = text.read() else {
        return Vec::new();
    };
    few_doc::catch_panic(|| match encoding {
        Some(encoding) => source_headings_in(&bytes, encoding),
        None => source_headings(&bytes),
    })
    .unwrap_or_default()
}

/// A markdown file's headings read beside the viewer.
pub(super) struct Reading {
    state: Mutex<ReadingState>,
}

#[derive(Default)]
struct ReadingState {
    done: bool,
    found: Option<Vec<Heading>>,
    waiting: Vec<Box<dyn FnOnce() + Send>>,
}

impl Reading {
    /// The headings of markdown `text` in `encoding`, read on a thread of
    /// their own.
    fn start(text: Text, encoding: Option<TextEncoding>) -> Arc<Reading> {
        let job = Arc::new(Reading {
            state: Mutex::new(ReadingState::default()),
        });
        let reading = Arc::clone(&job);
        let started = std::thread::Builder::new()
            .name("few-headings".to_owned())
            .spawn(move || reading.finish(read_headings(&text, encoding)));
        if started.is_err() {
            job.finish(Vec::new());
        }
        job
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ReadingState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keeps `found` and tells whoever waits.
    fn finish(&self, found: Vec<Heading>) {
        let waiting = {
            let mut state = self.lock();
            state.done = true;
            state.found = Some(found);
            std::mem::take(&mut state.waiting)
        };
        for done in waiting {
            done();
        }
    }

    /// What it found, once done; taken once.
    fn take(&self) -> Option<Vec<Heading>> {
        self.lock().found.take()
    }
}

impl Opening for Reading {
    fn called(&self) -> &'static str {
        "Markdown"
    }

    fn is_done(&self) -> bool {
        self.lock().done
    }

    fn when_done(&self, done: Box<dyn FnOnce() + Send>) {
        let mut state = self.lock();
        if state.done {
            drop(state);
            done();
        } else {
            state.waiting.push(done);
        }
    }
}

impl App {
    /// After each event and at the start: the current view's headings asked
    /// (once), a large markdown source's read beside the viewer (the runtime
    /// told to say when that is done), what was read beside it taken in, and
    /// a list that grows read again (a PDF's, as its pages are read), the
    /// contents keeping the heading picked. What changed is drawn.
    pub(super) fn look_at_headings(&mut self, out: &mut Vec<Command>) {
        let file = self.current;
        let fv = &mut self.files[file];
        let before = fv.seen().list();
        // Text that came whole is read now.
        if let Found::Later(store) = &fv.seen.found
            && store.is_complete()
        {
            fv.seen.found = Found::Unasked;
        }
        fv.headings();
        let seen = &mut fv.seen;
        match &mut seen.found {
            Found::Large(text, encoding) => {
                let job = Reading::start(text.clone(), *encoding);
                out.push(Command::AwaitOpening {
                    file,
                    opening: Awaited(Arc::clone(&job) as Arc<dyn Opening>),
                });
                seen.found = Found::Reading(job);
            }
            Found::Reading(job) => {
                if let Some(found) = job.take() {
                    seen.found = listed(found);
                }
            }
            Found::Unasked
            | Found::None
            | Found::Listed { .. }
            | Found::Later(_) => {}
        }
        let now = fv.headings_now();
        // Contents of nothing close.
        if now.is_none() && matches!(self.mode, Mode::Contents { .. }) {
            self.set_mode(Mode::Normal);
        }
        let fv = &mut self.files[file];
        let same = match (&before, &fv.seen.list()) {
            (Some(before), Some(after)) => Arc::ptr_eq(before, after),
            (before, after) => before.is_none() && after.is_none(),
        };
        if same {
            return;
        }
        self.dirty = true;
        if let (
            Some(before),
            Some(now),
            Mode::Contents { selected, scroll },
        ) = (before, now, &mut self.mode)
        {
            // The heading picked stays picked while it is there.
            if let Some(picked) = before.get(*selected) {
                *selected =
                    now.iter().position(|h| h == picked).unwrap_or(*selected);
            }
            *selected = (*selected).min(now.len() - 1);
            *scroll = (*scroll).min(*selected);
        }
    }

    /// `]` (`dir` forward) or `[`: the `count`th heading after the line on
    /// top, or before it (a heading on top counts as neither); a count past
    /// the last or the first goes there. None that way is said. Nothing in a
    /// view without headings.
    pub(super) fn go_by_headings(
        &mut self,
        dir: Direction,
        count: Option<u64>,
    ) {
        let Some(list) = self.file_mut().headings_now() else {
            return;
        };
        self.stop_waiting();
        let n =
            usize::try_from(count.unwrap_or(1).max(1)).unwrap_or(usize::MAX);
        let (after, before) = self.around_top(&list);
        let target = match dir {
            Direction::Forward if after < list.len() => {
                after.saturating_add(n - 1)
            }
            Direction::Forward => {
                self.notice("No more headings");
                return;
            }
            Direction::Backward => match before {
                Some(before) => before.saturating_sub(n - 1),
                None => {
                    self.notice("No heading above");
                    return;
                }
            },
        };
        self.go_to_heading(&list, target.min(list.len() - 1));
    }

    /// Where the line on top is among `list`, the current view's headings:
    /// the first heading after it, and the last before it. A heading the last
    /// move went to counts as on top while the view is where that move left
    /// it.
    fn around_top(&mut self, list: &[Heading]) -> (usize, Option<usize>) {
        let top = self.file().viewport.top();
        let last = self.file_mut().seen().last.as_ref();
        let went = last.filter(|(_, left)| *left == top);
        if let Some(at) = went
            .and_then(|(heading, _)| list.iter().position(|h| h == heading))
        {
            return (at + 1, at.checked_sub(1));
        }
        let order: Vec<Ordering> = self.against_top(list, top);
        let after = order.iter().position(|o| *o == Ordering::Greater);
        let before = order.iter().rposition(|o| *o == Ordering::Less);
        (after.unwrap_or(list.len()), before)
    }

    /// How each of `list`, the current view's headings, lies against `top`,
    /// the line on top: in text, by place; on a PDF's pages, by the row a
    /// jump there puts on top; in a book's text, by page or part, and on the
    /// one on top by the line a jump there goes to.
    fn against_top(
        &mut self,
        list: &[Heading],
        top: Anchor,
    ) -> Vec<Ordering> {
        let opts = self.layout_opts();
        let fv = self.file();
        let on_top = fv.book.as_ref().map(|book| book.place_of(top));
        list.iter()
            .map(|heading| match heading.at {
                HeadingAt::Text(at) => at.cmp(&top),
                HeadingAt::Unit(place) if fv.paged.is_some() => fv
                    .on_page(place, &opts, page_row_on_top)
                    .map_or(Ordering::Equal, |at| at.cmp(&top)),
                HeadingAt::Unit(place) => match on_top {
                    Some(on_top) if place.unit != on_top.unit => {
                        place.unit.cmp(&on_top.unit)
                    }
                    Some(_) => (fv.heading_line(place, Duration::ZERO))
                        .or_else(|| fv.text_of_place(place, Duration::ZERO))
                        .map_or(Ordering::Equal, |at| at.cmp(&top)),
                    None => Ordering::Equal,
                },
            })
            .collect()
    }

    /// Jumps to heading `i` of `list`, the current view's headings, as any
    /// jump (`''` comes back): a place in text, a place on a PDF's page in
    /// either of its views, or in a book of parts the heading's own line.
    fn go_to_heading(&mut self, list: &[Heading], i: usize) {
        self.landing = None;
        match list[i].at {
            HeadingAt::Text(at) => self.jump_to(at),
            HeadingAt::Unit(place) => {
                match self.file().heading_line(place, TEXT_WAIT) {
                    Some(at) => self.jump_to(at),
                    None => self.go_to_spot(Spot::Page { place, line: None }),
                }
            }
        }
        let left = self.landing.map(|landing| landing.top);
        self.file_mut().seen().last = left.map(|top| (list[i].clone(), top));
    }

    /// `c`: the contents, the section holding the line on top picked and in
    /// view. Nothing in a view without headings.
    pub(super) fn open_contents(&mut self) {
        let Some(list) = self.file_mut().headings_now() else {
            return;
        };
        let (after, _) = self.around_top(&list);
        let selected = after.saturating_sub(1);
        let rows = self.contents_rows(list.len());
        let scroll = selected.saturating_sub(rows / 2).min(list.len() - rows);
        self.set_mode(Mode::Contents { selected, scroll });
    }

    /// The rows of the contents' box that show headings, `count` of them.
    fn contents_rows(&self, count: usize) -> usize {
        usize::from(self.content_height().saturating_sub(2)).min(count)
    }

    /// A key while the contents show: the moves pick another heading, Enter
    /// goes to the one picked, Esc and `c` close them.
    pub(super) fn contents_key(&mut self, k: KeyEvent) {
        let Mode::Contents { selected, .. } = self.mode else {
            return;
        };
        if k == KeyEvent::plain(KeyCode::Enter) {
            self.set_mode(Mode::Normal);
            if let Some(list) = self.file_mut().headings() {
                self.finish_scroll();
                self.stop_waiting();
                self.go_to_heading(&list, selected.min(list.len() - 1));
            }
            return;
        }
        let Resolved::Action { action, count, .. } =
            self.resolver.feed(&self.keymap, k, false)
        else {
            return;
        };
        let Some(list) = self.file_mut().headings() else {
            self.set_mode(Mode::Normal);
            return;
        };
        let rows = self.contents_rows(list.len()).max(1);
        let page = i64::try_from(rows).unwrap_or(i64::MAX);
        let by = |default: i64| {
            count.map_or(default, |c| i64::try_from(c).unwrap_or(i64::MAX))
        };
        let last = list.len() - 1;
        let to = match action {
            Action::LineDown => (selected as i64).saturating_add(by(1)),
            Action::LineUp => (selected as i64).saturating_sub(by(1)),
            Action::PageDown => (selected as i64).saturating_add(by(page)),
            Action::PageUp => (selected as i64).saturating_sub(by(page)),
            Action::HalfDown => {
                (selected as i64).saturating_add(by((page / 2).max(1)))
            }
            Action::HalfUp => {
                (selected as i64).saturating_sub(by((page / 2).max(1)))
            }
            Action::Top => 0,
            Action::Bottom => i64::MAX,
            Action::Contents | Action::Esc | Action::Quit | Action::CtrlC => {
                self.set_mode(Mode::Normal);
                return;
            }
            _ => return,
        };
        self.pick_heading(to, last, rows);
    }

    /// The wheel over the contents: `rows` headings on (back, when negative).
    pub(super) fn contents_wheel(&mut self, rows: i64) {
        let Mode::Contents { selected, .. } = self.mode else {
            return;
        };
        if let Some(list) = self.file_mut().headings() {
            let shown = self.contents_rows(list.len()).max(1);
            self.pick_heading(
                (selected as i64).saturating_add(rows),
                list.len() - 1,
                shown,
            );
        }
    }

    /// Picks heading `to` of the contents (held to `0..=last`), scrolled to
    /// keep it in view in `rows` rows.
    fn pick_heading(&mut self, to: i64, last: usize, rows: usize) {
        let Mode::Contents { scroll, .. } = self.mode else {
            return;
        };
        let selected =
            usize::try_from(to.max(0)).unwrap_or(usize::MAX).min(last);
        let scroll = scroll
            .min(selected)
            .max((selected + 1).saturating_sub(rows));
        self.mode = Mode::Contents { selected, scroll };
    }

    /// The contents as they show now: the headings, the widest line, the one
    /// picked and the first in view; `None` while they don't show.
    pub(super) fn contents_shown(
        &mut self,
    ) -> Option<(Arc<[Heading]>, usize, usize, usize)> {
        let Mode::Contents { selected, scroll } = self.mode else {
            return None;
        };
        let fv = self.file_mut();
        let list = fv.headings()?;
        let widest = fv.contents_widest(&list);
        Some((list, widest, selected, scroll))
    }

    /// The current file's title for the terminal: its own (see
    /// [`FileView::title`]), else its name.
    pub(super) fn file_title(&mut self) -> Option<&str> {
        self.file_mut().title()
    }
}
