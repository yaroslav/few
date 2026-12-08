//! The prompts, searches and their results.
//!
//! One request (a search or a live count) is outstanding at a time; starting
//! another bumps the shared generation, which cancels the old worker and
//! makes its late results recognisable as stale.

use few_doc::{
    Anchor, BlockId, CaseMode, Direction, Match, Query, UnitPlace,
};
use few_opts::{CaseOpt, Toggle};
use few_term::{KeyCode, KeyEvent};
use std::fmt::Display;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::motion::Landing;
use super::pages::{Edge, TEXT_WAIT, page_column};
use super::{App, Command, Mode, PromptKind, PromptState, SearchJob};
use crate::ui::span_columns;

/// The searches of the current file: what was asked for last, the request
/// whose results are awaited, and the generation that tells them apart.
#[derive(Default)]
pub(super) struct Search {
    generation: Arc<AtomicU64>,
    /// The last search started; `n` / `N` repeat it.
    last: Option<LastSearch>,
    /// Where the last hit landed, in the current file.
    last_match: Option<Match>,
    /// Whether the last search's matches are drawn (Alt+u clears).
    highlight: bool,
    /// The find prompt's pattern, while it compiles.
    live: Option<Query>,
    /// The latest live count for `live`.
    count: Option<u64>,
    /// The request whose results are still awaited.
    request: Option<Request>,
}

impl Search {
    /// A new generation: whatever was running is now stale.
    fn supersede(&mut self) -> u64 {
        self.request = None;
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Stops a running search; true when there was one.
    pub(super) fn cancel_find(&mut self) -> bool {
        let running = matches!(
            self.request,
            Some(Request {
                kind: RequestKind::Find { .. },
                ..
            })
        );
        if running {
            self.supersede();
        }
        running
    }

    /// Whether a live count is awaited.
    #[must_use]
    fn is_counting(&self) -> bool {
        matches!(
            self.request,
            Some(Request {
                kind: RequestKind::Count,
                ..
            })
        )
    }

    /// Forgets the find prompt's pattern and its count.
    fn clear_live(&mut self) {
        self.live = None;
        self.count = None;
    }

    /// Cancels whatever runs and forgets the last match (another file).
    pub(super) fn forget_position(&mut self) {
        self.supersede();
        self.last_match = None;
    }

    /// Forgets where the last hit landed: the text under it changed.
    pub(super) fn forget_match(&mut self) {
        self.last_match = None;
    }

    /// Where the last hit landed, while the search's matches are drawn.
    pub(super) fn shown_match(&self) -> Option<Match> {
        self.last_match.filter(|_| self.highlight)
    }

    /// The same text is shown anew: the last hit and where a running search
    /// started (and where one reading on came from and goes on) move to
    /// where `to_match` and `to_place` say they are now; a hit with nowhere
    /// to go is forgotten.
    pub(super) fn carry(
        &mut self,
        to_match: impl FnOnce(Match) -> Option<Match>,
        to_place: impl Fn(Anchor) -> Anchor,
    ) {
        self.last_match = self.last_match.and_then(to_match);
        if let Some(Request {
            kind: RequestKind::Find { from, read_on, .. },
            ..
        }) = &mut self.request
        {
            *from = to_place(*from);
            if let Some(r) = read_on {
                r.origin = to_place(r.origin);
                r.next = to_place(r.next);
            }
        }
    }

    /// The text a search reading on goes through was made anew: it starts
    /// again from where it was asked (`to_place` gives where a place of the
    /// old text is in the new one), nothing of the new text searched yet,
    /// and waits to be read on. Whether there was one.
    pub(super) fn read_on_anew(
        &mut self,
        to_place: impl Fn(Anchor) -> Anchor,
    ) -> bool {
        let Some(Request {
            kind:
                RequestKind::Find {
                    read_on: Some(r), ..
                },
            ..
        }) = &mut self.request
        else {
            return false;
        };
        let origin = to_place(r.origin);
        *r = ReadOn {
            origin,
            next: origin,
            searched: 0,
            running: false,
            missed: None,
            ..*r
        };
        true
    }

    /// How far a search reading on into text still arriving searched it
    /// without a match: what comes is read ahead of that, as of what
    /// shows, so the search reads on only so far past what it searched.
    #[must_use]
    pub(super) fn searched_without_a_match(&self) -> Option<u64> {
        match &self.request {
            Some(Request {
                kind:
                    RequestKind::Find {
                        read_on: Some(r), ..
                    },
                ..
            }) => r.missed,
            _ => None,
        }
    }

    /// The search reading on, when it waits for more to come: what it looks
    /// for, and how far it got.
    #[must_use]
    fn waiting_to_read_on(&self) -> Option<(Query, ReadOn)> {
        match &self.request {
            Some(Request {
                kind:
                    RequestKind::Find {
                        query,
                        read_on: Some(r),
                        ..
                    },
                ..
            }) if !r.running => Some((query.clone(), *r)),
            _ => None,
        }
    }

    /// A search on text still arriving from `origin`, before anything of it
    /// was searched: it waits for something to search, and highlights its
    /// matches. Whatever ran is superseded.
    fn start_reading_on(&mut self, query: Query, origin: Anchor, wrap: bool) {
        let generation = self.supersede();
        let read_on = ReadOn {
            origin,
            wrap,
            searched: 0,
            next: origin,
            running: false,
            missed: None,
        };
        self.await_find(generation, find_from(query, origin, Some(read_on)));
    }

    /// The piece `generation` of a search reading on found nothing: the
    /// search waits for more to come, from where `r` says, unless something
    /// else was asked for meanwhile.
    fn wait_to_read_on(&mut self, generation: u64, query: Query, r: ReadOn) {
        if self.request.is_some()
            || self.generation.load(Ordering::SeqCst) != generation
        {
            return;
        }
        let r = ReadOn {
            running: false,
            missed: Some(r.searched),
            ..r
        };
        self.request = Some(Request {
            generation,
            kind: find_from(query, r.next, Some(r)),
        });
    }

    /// The search reading on is over: nothing more of it comes.
    fn stop_reading_on(&mut self) {
        if self.waiting_to_read_on().is_some() {
            self.request = None;
        }
    }

    /// Stops drawing the last search's matches.
    pub(super) fn clear_highlight(&mut self) {
        self.highlight = false;
    }

    /// Stops waiting for the request's results (a worker failed); any that
    /// still arrive are ignored.
    pub(super) fn abandon_request(&mut self) {
        self.request = None;
    }

    /// The find prompt's pattern is now `query`; its count, asked for as
    /// `generation`, is awaited.
    fn await_count(&mut self, generation: u64, query: Query) {
        self.live = Some(query);
        self.request = Some(Request {
            generation,
            kind: RequestKind::Count,
        });
    }

    /// The search `find` (a [`RequestKind::Find`]), asked for as
    /// `generation`, is awaited, and the last search's matches are drawn.
    fn await_find(&mut self, generation: u64, find: RequestKind) {
        self.highlight = true;
        self.request = Some(Request {
            generation,
            kind: find,
        });
    }

    /// The live count of the find prompt's pattern arrived.
    fn counted(&mut self, total: u64) {
        self.count = Some(total);
    }

    /// `n` and `N` repeat `query` from now on, `n` going `dir`.
    fn remember(&mut self, query: Query, dir: Direction) {
        self.last = Some(LastSearch { query, dir });
    }

    /// Records `m` as the first hit of the search `generation`; false when
    /// that search is not the one awaited or already landed.
    fn land(&mut self, generation: u64, m: Match) -> bool {
        let Some(Request {
            generation: current,
            kind: RequestKind::Find { jumped, .. },
        }) = &mut self.request
        else {
            return false;
        };
        if *current != generation || *jumped {
            return false;
        }
        *jumped = true;
        self.last_match = Some(m);
        true
    }

    /// Compiles the remembered search again under the `case` rules; a
    /// pattern that no longer compiles stays as it was.
    fn recompile(&mut self, case: CaseMode) {
        if let Some(last) = &mut self.last
            && let Ok(q) = Query::new(last.query.pattern(), case)
        {
            last.query = q;
        }
    }

    /// The request that `generation`'s end finishes; `None` when that
    /// generation's request is not the one awaited.
    fn finished(&mut self, generation: u64) -> Option<Request> {
        self.request.take_if(|r| r.generation == generation)
    }

    /// The live count of the find prompt's pattern, once it arrived.
    #[must_use]
    pub(super) fn count(&self) -> Option<u64> {
        self.count
    }

    /// The counter workers compare against to notice they are superseded.
    #[must_use]
    pub(super) fn generation(&self) -> Arc<AtomicU64> {
        self.generation.clone()
    }
}

struct LastSearch {
    query: Query,
    dir: Direction,
}

struct Request {
    generation: u64,
    kind: RequestKind,
}

enum RequestKind {
    Count,
    /// A search from `from` in `dir`; `jumped` once its first hit landed.
    /// One on text still arriving reads on into what comes.
    Find {
        query: Query,
        from: Anchor,
        dir: Direction,
        jumped: bool,
        read_on: Option<ReadOn>,
    },
}

/// A forward search from `from`, not landed yet.
fn find_from(
    query: Query,
    from: Anchor,
    read_on: Option<ReadOn>,
) -> RequestKind {
    RequestKind::Find {
        query,
        from,
        dir: Direction::Forward,
        jumped: false,
        read_on,
    }
}

/// A forward search on text still arriving: it searches what came, a piece
/// at a time, and when that holds no match it goes on into what comes,
/// until a hit or the end, as a search goes through a pipe in less.
#[derive(Clone, Copy, Debug)]
struct ReadOn {
    /// Where it was asked from.
    origin: Anchor,
    /// Whether it goes on from the top once the end came without a match.
    wrap: bool,
    /// The text's length when the last piece started: what it searched.
    searched: u64,
    /// Where the next piece starts: the start of the last line the last
    /// piece saw, which may have grown since.
    next: Anchor,
    /// A piece runs now: what comes waits for it.
    running: bool,
    /// The text's length when the last piece that found nothing started:
    /// what the search went through without a match. What comes is read
    /// ahead of it.
    missed: Option<u64>,
}

/// What a key does to an open prompt.
enum Edit {
    Close,
    Submit,
    Changed,
    Toggle(char),
    Ignore,
}

/// The useful line of a regex error: its `error: …` line, else the first
/// non-empty one.
#[must_use]
fn reason(e: &impl Display) -> String {
    let text = e.to_string();
    let error_line = text
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix("error: "));
    let first_line = || text.lines().map(str::trim).find(|l| !l.is_empty());
    error_line
        .or_else(first_line)
        .unwrap_or("invalid pattern")
        .to_owned()
}

impl App {
    fn case_mode(&self) -> CaseMode {
        match self.opts.case {
            Some(CaseOpt::Insensitive) => CaseMode::Insensitive,
            Some(CaseOpt::Smart) => CaseMode::Smart,
            Some(CaseOpt::Sensitive) | None => CaseMode::Sensitive,
        }
    }

    /// Opens a `kind` prompt holding `typed`.
    pub(super) fn open_prompt(&mut self, kind: PromptKind, typed: &str) {
        self.search.clear_live();
        self.set_mode(Mode::Prompt(PromptState {
            kind,
            input: typed.to_owned(),
        }));
    }

    pub(super) fn close_prompt(&mut self) {
        if self.search.is_counting() {
            self.search.supersede();
        }
        self.search.clear_live();
        self.set_mode(Mode::Normal);
    }

    pub(super) fn prompt_key(&mut self, k: KeyEvent, out: &mut Vec<Command>) {
        let Mode::Prompt(prompt) = &mut self.mode else {
            return;
        };
        let typed = !k.mods.ctrl && !k.mods.alt;
        let edit = match k.code {
            _ if k == KeyEvent::ctrl('c') => Edit::Close,
            KeyCode::Esc => Edit::Close,
            KeyCode::Enter => Edit::Submit,
            KeyCode::Backspace => match prompt.input.pop() {
                Some(_) => Edit::Changed,
                None => Edit::Close,
            },
            KeyCode::Char(c)
                if typed && prompt.kind == PromptKind::Option =>
            {
                Edit::Toggle(c)
            }
            KeyCode::Char(c) if typed && prompt.accepts(c) => {
                prompt.input.push(c);
                Edit::Changed
            }
            _ => Edit::Ignore,
        };
        let kind = prompt.kind;
        let input = prompt.input.clone();
        match edit {
            Edit::Close => self.close_prompt(),
            Edit::Submit => {
                self.close_prompt();
                self.submit(kind, &input, out);
            }
            Edit::Changed if kind.direction().is_some() => {
                self.edit_find(&input, out)
            }
            Edit::Toggle(c) => {
                self.close_prompt();
                match Toggle::from_letter(c) {
                    Some(toggle) => self.toggle(toggle),
                    None => {
                        // A glide still snaps to its end, as for an option
                        // that exists.
                        self.finish_scroll();
                        self.error(format!("There is no -{c} option"));
                    }
                }
            }
            Edit::Changed | Edit::Ignore => {}
        }
    }

    /// The pattern changed: highlight it and count its matches.
    fn edit_find(&mut self, input: &str, out: &mut Vec<Command>) {
        let generation = self.search.supersede();
        self.search.clear_live();
        if input.is_empty() {
            return;
        }
        if let Ok(query) = Query::new(input, self.case_mode()) {
            self.search.await_count(generation, query.clone());
            out.push(Command::Search {
                generation,
                file: self.current,
                job: SearchJob::Count { query },
            });
        }
    }

    fn submit(
        &mut self,
        kind: PromptKind,
        input: &str,
        out: &mut Vec<Command>,
    ) {
        if kind == PromptKind::Line {
            self.goto_typed_line(input, out);
            return;
        }
        let Some(dir) = kind.direction() else { return };
        if !input.is_empty() {
            self.search_pattern(input, dir, out);
        } else if let Some(last) = &self.search.last {
            // An empty pattern repeats the last one, in the prompt's
            // direction.
            let query = last.query.clone();
            self.search.remember(query.clone(), dir);
            let from = self.search_origin(dir);
            self.start_search(query, dir, from, out);
        }
    }

    /// Starts a new search for `pattern` from the edge of the screen.
    pub(super) fn search_pattern(
        &mut self,
        pattern: &str,
        dir: Direction,
        out: &mut Vec<Command>,
    ) {
        if let Some(query) = self.compile_search(pattern, dir) {
            let from = self.search_origin(dir);
            self.start_search(query, dir, from, out);
        }
    }

    /// `pattern` as a new search in `dir`, remembered for `n` and `N`; says
    /// why when it does not compile.
    pub(super) fn compile_search(
        &mut self,
        pattern: &str,
        dir: Direction,
    ) -> Option<Query> {
        match Query::new(pattern, self.case_mode()) {
            Ok(query) => {
                self.search.remember(query.clone(), dir);
                self.search.forget_match();
                Some(query)
            }
            Err(e) => {
                self.error(format!(
                    "Can't search for \"{pattern}\": {}",
                    reason(&e)
                ));
                None
            }
        }
    }

    /// Searches from `from` in `dir`; forward on text still arriving, it
    /// reads on into what comes until a hit or the end, and only then wraps.
    fn start_search(
        &mut self,
        query: Query,
        dir: Direction,
        from: Anchor,
        out: &mut Vec<Command>,
    ) {
        let wrap = self.opts.search_wraps();
        if dir == Direction::Forward && self.arriving() {
            self.search_arriving(query, from, wrap, out);
            return;
        }
        self.issue_search(query, dir, from, false, wrap, None, out);
    }

    /// A forward search for `query` from `from` on the current file, text
    /// still arriving: it searches what came, and reads on into what comes
    /// while that holds no match. Once the end came without one, `wrap`
    /// goes on from the top, as on a file.
    pub(super) fn search_arriving(
        &mut self,
        query: Query,
        from: Anchor,
        wrap: bool,
        out: &mut Vec<Command>,
    ) {
        self.search.start_reading_on(query, from, wrap);
        self.read_on(out);
    }

    /// The search reading on waits for more to come: when more came, it
    /// searches that, from the start of the last line it saw; once the text
    /// ended with all of it searched, it is over: one that wraps goes on
    /// from the top up to where it was asked from, else it says it found
    /// nothing.
    pub(super) fn read_on(&mut self, out: &mut Vec<Command>) {
        let Some((query, r)) = self.search.waiting_to_read_on() else {
            return;
        };
        let doc = &self.file().doc;
        let len = doc.len_bytes();
        let top = doc.first().map(Anchor::start);
        match doc.last() {
            Some(last) if len > r.searched => {
                let piece = ReadOn {
                    searched: len,
                    next: Anchor::start(last),
                    running: true,
                    ..r
                };
                self.issue_search(
                    query,
                    Direction::Forward,
                    r.next,
                    false,
                    false,
                    Some(piece),
                    out,
                );
            }
            _ if self.arriving() => {}
            _ => {
                self.search.stop_reading_on();
                self.start_search_over();
                match top.filter(|top| r.wrap && *top != r.origin) {
                    Some(top) => {
                        self.search_from_the_top(query, top, r.origin, out)
                    }
                    None => self.error(format!(
                        "No matches for \"{}\"",
                        query.pattern()
                    )),
                }
            }
        }
    }

    /// Searches from `top`, the start of the text, up to `until`: the end
    /// of a wrapping search, the rest from `until` on known to hold no
    /// match.
    fn search_from_the_top(
        &mut self,
        query: Query,
        top: Anchor,
        until: Anchor,
        out: &mut Vec<Command>,
    ) {
        let generation = self.search.supersede();
        self.search
            .await_find(generation, find_from(query.clone(), top, None));
        out.push(Command::Search {
            generation,
            file: self.current,
            job: SearchJob::FromTheTop { query, until },
        });
    }

    /// Asks for a search (superseding whatever runs) and highlights its
    /// matches; returns its generation.
    #[expect(
        clippy::too_many_arguments,
        reason = "a search's parts, each set by a caller of its own"
    )]
    fn issue_search(
        &mut self,
        query: Query,
        dir: Direction,
        from: Anchor,
        jumped: bool,
        wrap: bool,
        read_on: Option<ReadOn>,
        out: &mut Vec<Command>,
    ) -> u64 {
        let generation = self.search.supersede();
        let find = RequestKind::Find {
            query: query.clone(),
            from,
            dir,
            jumped,
            read_on,
        };
        self.search.await_find(generation, find);
        out.push(Command::Search {
            generation,
            file: self.current,
            job: SearchJob::Find {
                query,
                from,
                dir,
                wrap,
            },
        });
        generation
    }

    /// The text changed under a running search: it starts again in the new
    /// text from where it started (moved like the top line, or from the
    /// last line once that is past the end), so it still completes and
    /// `Ctrl+C` still stops it. A search that already landed does not jump
    /// again. One reading on that waits for more goes on waiting.
    pub(super) fn resume_search(&mut self, out: &mut Vec<Command>) {
        let Some(Request {
            kind:
                RequestKind::Find {
                    query,
                    from,
                    dir,
                    jumped,
                    read_on,
                },
            ..
        }) = &self.search.request
        else {
            return;
        };
        if read_on.is_some_and(|r| !r.running) {
            return;
        }
        let (query, from, dir, jumped, read_on) =
            (query.clone(), *from, *dir, *jumped, *read_on);
        let doc = self.file().search_doc();
        let last = Anchor::start(doc.last().unwrap_or(BlockId(0)));
        let from = match doc.block_holding(from.block) {
            Some(block) if block == from.block => from,
            Some(block) => Anchor::start(block),
            None => last,
        };
        // A piece of a search reading on never wraps: it goes on.
        let wrap = read_on.is_none() && self.opts.search_wraps();
        self.issue_search(query, dir, from, jumped, wrap, read_on, out);
    }

    /// `n` (same direction) and `N` (`reverse`), from [`App::search_origin`].
    pub(super) fn find_next(
        &mut self,
        reverse: bool,
        out: &mut Vec<Command>,
    ) {
        let Some(last) = &self.search.last else {
            self.error("No previous search");
            return;
        };
        let query = last.query.clone();
        let dir = if reverse {
            last.dir.reversed()
        } else {
            last.dir
        };
        let from = self.search_origin(dir);
        self.start_search(query, dir, from, out);
    }

    /// Where a search in `dir` starts. While the last match is on screen:
    /// just past it going forward, at it going backward (matches before it).
    /// Otherwise the screen edge the search moves away from, so every
    /// visible match is found first: the start of the top row going
    /// forward, the end of the bottom row going backward. In a PDF's pages,
    /// the search goes through their text, from the last match while its
    /// page shows, else from the line at the height of that edge.
    fn search_origin(&mut self, dir: Direction) -> Anchor {
        // Search from where a running glide ends, not from mid-glide.
        self.finish_scroll();
        if self.file().paged.is_some() {
            return self.page_search_origin(dir);
        }
        let last_match = self.search.last_match;
        self.with_view(|v, p| {
            let rows = v.visible_rows(p);
            if let Some(m) = last_match
                .filter(|m| rows.iter().any(|r| r.block == m.anchor.block))
            {
                return match dir {
                    Direction::Forward => Anchor {
                        offset: m.anchor.offset.saturating_add(1),
                        ..m.anchor
                    },
                    Direction::Backward => m.anchor,
                };
            }
            let edge = match dir {
                Direction::Forward => rows.first(),
                Direction::Backward => rows.last(),
            };
            let Some(r) = edge else {
                return v.top();
            };
            let layout = p.layout(r.block);
            let offset = layout.rows.get(r.row).map_or(0, |row| match dir {
                Direction::Forward => row.start,
                Direction::Backward => row.end,
            });
            Anchor {
                block: r.block,
                offset,
            }
        })
    }

    /// [`App::search_origin`] in a PDF's pages: from the last match while
    /// its page shows, else from the first line of the text at or below the
    /// screen's edge (its top going forward, its foot going back), waiting a
    /// moment for that page's text to be read.
    fn page_search_origin(&mut self, dir: Direction) -> Anchor {
        let rows = self.with_view(|v, p| v.visible_rows(p));
        let Some(book) = self.file().book.clone() else {
            return self.file().viewport.top();
        };
        let on_screen =
            |page: u32| rows.iter().any(|r| r.block.0 == u64::from(page));
        if let Some(m) = (self.search.last_match)
            .filter(|m| on_screen(book.place_of(m.anchor).unit))
        {
            return match dir {
                Direction::Forward => Anchor {
                    offset: m.anchor.offset.saturating_add(1),
                    ..m.anchor
                },
                Direction::Backward => m.anchor,
            };
        }
        let (edge, row) = match dir {
            Direction::Forward => (Edge::Top, rows.first()),
            Direction::Backward => (Edge::Bottom, rows.last()),
        };
        let place = match row {
            Some(r) => self.page_place_at(r.block, r.row, edge),
            None => UnitPlace { unit: 0, y: 0.0 },
        };
        book.text_at(place, TEXT_WAIT)
    }

    pub(super) fn on_search_hit(&mut self, generation: u64, m: Match) {
        if !self.search.land(generation, m) {
            return;
        }
        self.follow.stop();
        if self.file().paged.is_some() {
            self.land_page_hit(m);
            self.dirty = true;
            return;
        }
        if !self.land_awaited_match(m.anchor) {
            self.jump_to(m.anchor);
        }
        // Before the flash is set: the sideways move cancels a pending one.
        self.shift_into_view(m);
        self.pending_pulse = Some(m);
        self.dirty = true;
    }

    /// `m`, a hit in a PDF's text, lands in its pages: the page's row
    /// holding the top of the hit's box on top, as a hit in text lands. A
    /// box off to the side of what shows of a page wider than the column
    /// pans to it, its left edge `--match-shift` columns in (back to the
    /// page's left edge when it fits the first screen). No flash: the box
    /// drawn into the page marks it.
    fn land_page_hit(&mut self, m: Match) {
        let Some(book) = self.file().book.clone() else {
            return;
        };
        let place = book.place_of(m.anchor);
        let boxes = book.boxes(m);
        let page = super::pages::unit_block(&*self.file().doc, place.unit);
        let opts = self.layout_opts();
        let Some(image) = self.file().doc.block(page).as_image().cloned()
        else {
            return;
        };
        let fit = image.fit(&opts);
        let y = boxes.first().map_or(place.y, |b| b.y0);
        let within =
            ((y * fit.rows as f32) as u32).min(fit.rows.saturating_sub(1));
        self.jump_to(Anchor {
            block: page,
            offset: fit.top + within,
        });
        let Some(b) = boxes.first() else {
            return;
        };
        let (_, column) = page_column(&opts);
        let cols = f32::from(fit.cols);
        let first = (b.x0 * cols).floor() as u32;
        let last = (b.x1 * cols).ceil() as u32;
        let pan = self.file().hscroll;
        let column = u32::from(column);
        if first >= pan && last <= pan.saturating_add(column) {
            return;
        }
        let shift = self
            .opts
            .match_shift_columns(column)
            .min(column.saturating_sub(1));
        let target = if last <= column {
            0
        } else {
            first.saturating_sub(shift)
        };
        let room = self.max_pan();
        self.file_mut().hscroll = target.min(room);
    }

    /// Blocks `blocks` of the current file were made anew (a page's text
    /// came): the last hit, and a flash still to come, stay while the
    /// search's pattern still matches exactly where they were, and are
    /// forgotten when the text there moved, so nothing marks text that
    /// isn't the hit.
    pub(super) fn recheck_match(&mut self, blocks: &Range<u64>) {
        let query = self.search.last.as_ref().map(|l| l.query.clone());
        let doc = Arc::clone(&self.file().doc);
        let still = |m: Match| -> Option<Match> {
            if !blocks.contains(&m.anchor.block.0) {
                return Some(m);
            }
            let query = query.as_ref()?;
            if doc.block_holding(m.anchor.block) != Some(m.anchor.block) {
                return None;
            }
            let block = doc.block(m.anchor.block);
            let text = block.as_line()?.text();
            let start = m.anchor.offset as usize;
            if start > text.len() || !text.is_char_boundary(start) {
                return None;
            }
            let found = query.regex().find_at(text, start)?;
            let len = m.len as usize;
            (found.start() == start && found.end() == start + len)
                .then_some(m)
        };
        self.search.carry(still, |at| at);
        self.pending_pulse = self.pending_pulse.and_then(still);
    }

    /// Blocks of the current file were made anew (a page's text came)
    /// while its view's top was `top`: the last hit, landed lower than the
    /// top where the end of the text was in the way, goes on top as a hit
    /// lands, while the view is still where the hit put it.
    pub(super) fn land_hit_anew(&mut self, top: Anchor) {
        let Some(landing) = self.landing else {
            return;
        };
        let hit = self.search.last_match.map(|m| m.anchor);
        if hit != Some(landing.target) || landing.top != top {
            return;
        }
        let opts = self.placement().opts;
        let (v, mut p) = self.file_mut().parts(opts);
        v.goto(&mut p, landing.target);
        let landed = v.top();
        if landed != top {
            self.landing = Some(Landing {
                target: landing.target,
                top: landed,
            });
            self.dirty = true;
        }
    }

    /// With long lines cut, scrolls sideways so that `m`, if it is not fully
    /// inside the text columns, starts `--match-shift` columns from the left
    /// edge of the text (0.33 of its width by default); a match that
    /// ends within the first screen goes back to the left edge. In a table,
    /// the column holding `m` shows whole.
    fn shift_into_view(&mut self, m: Match) {
        if self.file().rendered.is_some() {
            if self.show_hit_in_its_table(m) {
                self.cancel_pulse();
            }
            return;
        }
        if self.file().table.is_some() {
            if self.show_hit_column(m) {
                self.cancel_pulse();
            }
            return;
        }
        if !self.opts.chop {
            return;
        }
        let place = self.placement();
        let width = u32::from(
            place.left.text_area(place.area, place.opts.width).width,
        );
        let hscroll = self.file().hscroll;
        let end = m.anchor.offset.saturating_add(m.len);
        let (_, mut p) = self.file_mut().parts(place.opts);
        let Some((first, last)) =
            span_columns(&mut p, m.anchor.block, (m.anchor.offset, end))
        else {
            return;
        };
        if first >= hscroll && last <= hscroll.saturating_add(width) {
            return;
        }
        let shift = self
            .opts
            .match_shift_columns(width)
            .min(width.saturating_sub(1));
        let target = if last <= width {
            0
        } else {
            first.saturating_sub(shift)
        };
        if target != hscroll {
            self.file_mut().hscroll = target;
            self.cancel_pulse();
        }
    }

    /// In a table, shows the column holding `m` whole when it doesn't show
    /// whole, with as many columns before it as fit, in the widths the
    /// columns have now: the widths the next frame draws once that frame's
    /// rows widened them. Whether the first column shown moved.
    pub(super) fn show_hit_column(&mut self, m: Match) -> bool {
        let place = self.placement();
        let fv = &mut self.files[self.current];
        if fv.table.is_none() {
            return false;
        }
        let layout = fv.layouts.get(&*fv.doc, m.anchor.block, place.opts);
        let column =
            layout.table().and_then(|row| row.cell_of(m.anchor.offset));
        let (Some(column), Some(table)) = (column, &mut fv.table) else {
            return false;
        };
        table.take_widths(place.opts.table.column_cap);
        table.show_whole(column, place.opts.width)
    }

    pub(super) fn on_search_done(
        &mut self,
        generation: u64,
        total: u64,
        wrapped: Option<Direction>,
        out: &mut Vec<Command>,
    ) {
        let Some(request) = self.search.finished(generation) else {
            return;
        };
        self.dirty = true;
        match request.kind {
            RequestKind::Count => self.search.counted(total),
            // On text still arriving, nothing found in what came: it goes on
            // with what comes.
            RequestKind::Find {
                query,
                jumped: false,
                read_on: Some(r),
                ..
            } if total == 0 => {
                self.search.wait_to_read_on(generation, query, r);
                self.read_on(out);
            }
            RequestKind::Find { query, jumped, .. } => {
                match (jumped, wrapped) {
                    (false, _) if total == 0 => {
                        self.error(format!(
                            "No matches for \"{}\"",
                            query.pattern()
                        ));
                    }
                    (true, Some(Direction::Forward)) => {
                        self.notice("Wrapped to the top")
                    }
                    (true, Some(Direction::Backward)) => {
                        self.notice("Wrapped to the bottom")
                    }
                    _ => {}
                }
            }
        }
    }

    /// The query to draw: the live pattern while the find prompt is open,
    /// otherwise the last search unless Alt+u cleared it.
    pub(super) fn highlight_query(&self) -> Option<Query> {
        match &self.mode {
            Mode::Prompt(prompt) if prompt.kind.direction().is_some() => {
                self.search.live.clone()
            }
            _ if self.search.highlight => {
                self.search.last.as_ref().map(|l| l.query.clone())
            }
            _ => None,
        }
    }

    /// `-i` changed the case rules: recompile the remembered search.
    pub(super) fn recompile_for_case(&mut self) {
        let case = self.case_mode();
        self.search.recompile(case);
    }
}
