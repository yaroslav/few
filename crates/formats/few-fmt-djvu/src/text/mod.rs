//! A page's hidden text, as the book layer shows it: its paragraphs (one a
//! heading where the outline names it), each line and word placed on the page
//! as its zones say.

pub(crate) mod zones;

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use djvu_rs::{BzzError, DjVuPage, DocError, Rotation};
use few_doc::book::ReadUnit;
use few_doc::look::{self, DocLooks, Nesting, Part};
use few_doc::{Block, PageRect, StyledLine};
use ratatui_core::style::Style;

use zones::{Event, Geometry, TextRefusal, Turn};

/// Why a page's text isn't shown when its zones break the format.
pub(crate) const DAMAGED: &str = "its text is damaged";

/// Why a page's text isn't shown when it says more than a page's text may
/// hold.
const TOO_LARGE: &str = "its text is too large to read";

/// The most a page's text may hold once read: its text (searched, and again
/// as shown), its lines' and words' places and its blocks, counted as they
/// are made. Below what the book layer keeps of all pages' text (48 MiB), so
/// a page read is always kept.
pub(crate) const MAX_TEXT_BYTES: usize = 32 << 20;

/// What a block shown holds besides its text: the block, its line and its
/// look.
const SHOWN_BYTES: usize = 256;

/// The most bookmarks of a page its paragraphs are matched against.
const MOST_MARKS: usize = 256;

/// The longest paragraph that may be a bookmark's title: titles are cut at 1
/// KiB.
const MOST_TITLE: usize = 4 << 10;

/// How near a line's top a place may be and still count as at or above it.
const NEAR: f32 = 0.002;

/// What a block of a page's text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OcrKind {
    /// A paragraph.
    Paragraph,
    /// A paragraph the outline names: a heading of this level.
    Heading(u8),
    /// The rule under a heading.
    Rule,
    /// An empty line between blocks.
    Blank,
}

impl OcrKind {
    fn holds_text(self) -> bool {
        matches!(self, OcrKind::Paragraph | OcrKind::Heading(_))
    }
}

/// A line: where its text starts in the page's text, and where it is on the
/// page.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OcrLine {
    pub(crate) start: u32,
    pub(crate) rect: PageRect,
}

/// A word (or a character): where its text starts in the page's text, and
/// where it is on the page.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OcrLeaf {
    pub(crate) at: u32,
    pub(crate) rect: PageRect,
}

/// A block of a page's text: what it is and shows as, and its share of the
/// page's text, lines and words.
#[derive(Debug)]
pub(crate) struct OcrBlock {
    kind: OcrKind,
    shown: Arc<Block>,
    text: Range<u32>,
    lines: Range<u32>,
    leaves: Range<u32>,
}

/// A page's hidden text: its blocks in reading order, each placed on the
/// page.
#[derive(Debug, Default)]
pub struct OcrText {
    /// All its blocks' text, one after another.
    text: String,
    lines: Vec<OcrLine>,
    leaves: Vec<OcrLeaf>,
    blocks: Vec<OcrBlock>,
    /// What its blocks shown hold.
    shown: usize,
    /// Why its text couldn't be read, when it couldn't.
    failed: Option<String>,
    /// Whether it has a word.
    has_text: bool,
}

/// The turn a page's INFO gives, as its zones are read against.
fn turn(rotation: Rotation) -> Turn {
    match rotation {
        Rotation::None => Turn::None,
        Rotation::Ccw90 => Turn::Left,
        Rotation::Rot180 => Turn::Half,
        Rotation::Cw90 => Turn::Right,
    }
}

/// `page`'s geometry as its zones are read against.
fn geometry(page: &DjVuPage) -> Geometry {
    Geometry {
        width: u32::from(page.width()),
        height: u32::from(page.height()),
        turn: turn(page.rotation()),
    }
}

/// `page`'s hidden text as few reads it (never through djvu-rs's own text
/// parser): its payload unpacked by djvu-rs, its zones read by few, each
/// paragraph the first of those on the page `marks` names (each a bookmark's
/// level and title, the page's first 256) a heading, all shown in `looks`.
/// `None` once `unwanted` says so, looked at as its zones are read; `zones`
/// counts them.
pub(crate) fn read(
    page: &DjVuPage,
    marks: &[(u8, &str)],
    looks: &DocLooks,
    unwanted: &dyn Fn() -> bool,
    zones: &mut u64,
) -> Option<OcrText> {
    let payload = match page.chunk_payload(b"TXTz", b"TXTa") {
        Ok(Some(payload)) => payload,
        Ok(None) => return Some(OcrText::default()),
        Err(DocError::Bzz(BzzError::OutputTooLarge)) => {
            return Some(OcrText::failed_for(TOO_LARGE));
        }
        Err(_) => return Some(OcrText::failed_for(DAMAGED)),
    };
    let mut building = Building::new(marks, looks);
    let read = zones::read(
        &payload,
        geometry(page),
        unwanted,
        zones,
        &mut |event| building.event(event),
    );
    drop(payload);
    match read.and_then(|()| building.paragraph_ends()) {
        Ok(()) => Some(building.done()),
        Err(TextRefusal::Unwanted) => None,
        Err(TextRefusal::Damaged) => Some(OcrText::failed_for(DAMAGED)),
        Err(TextRefusal::TooLarge) => Some(OcrText::failed_for(TOO_LARGE)),
    }
}

/// `text` as a heading's title is compared: its letters and digits,
/// lower-cased.
fn key(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// `text` without a numbering it leads with (`Chapter 3`, `Part IV`, `iv.`,
/// `12)`); `None` when it leads with none.
fn unnumbered(text: &str) -> Option<&str> {
    let is_numeral = |word: &str| {
        !word.is_empty()
            && (word.bytes().all(|b| b.is_ascii_digit())
                || word.chars().all(|c| {
                    matches!(
                        c.to_ascii_lowercase(),
                        'i' | 'v' | 'x' | 'l' | 'c'
                    )
                }))
    };
    let trimmed = text.trim_start();
    let mut words = trimmed.splitn(3, char::is_whitespace);
    let first = words.next()?;
    let bare = |word: &str| word.trim_end_matches(['.', ')', ':']).to_owned();
    let named = ["chapter", "part", "section", "book"].iter().any(|name| {
        first
            .trim_end_matches(['.', ':'])
            .eq_ignore_ascii_case(name)
    });
    if named {
        let number = words.next()?;
        if is_numeral(&bare(number)) {
            return Some(words.next().unwrap_or(""));
        }
        return None;
    }
    let ends = first.ends_with(['.', ')', ':']);
    if is_numeral(&bare(first))
        && (ends || first.bytes().all(|b| b.is_ascii_digit()))
    {
        return Some(trimmed[first.len()..].trim_start());
    }
    None
}

/// The keys `text` is matched by as a title: its letters and digits, and
/// those of it without the numbering it leads with; each non-empty.
fn keys(text: &str) -> impl Iterator<Item = String> {
    let whole = key(text);
    let bare = unnumbered(text).map(key);
    [Some(whole), bare]
        .into_iter()
        .flatten()
        .filter(|key| !key.is_empty())
}

/// The bookmarks of a page, found by their titles' keys.
struct Marks {
    by_key: HashMap<String, Vec<usize>>,
    levels: Vec<u8>,
    used: Vec<bool>,
}

impl Marks {
    /// The first [`MOST_MARKS`] of `marks`.
    fn of(marks: &[(u8, &str)]) -> Marks {
        let marks = &marks[..marks.len().min(MOST_MARKS)];
        let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
        for (n, (_, title)) in marks.iter().enumerate() {
            for key in keys(title) {
                by_key.entry(key).or_default().push(n);
            }
        }
        Marks {
            by_key,
            levels: marks.iter().map(|(level, _)| *level).collect(),
            used: vec![false; marks.len()],
        }
    }

    /// The level of the first bookmark not used yet whose title `paragraph`
    /// is (its letters and digits the same, whole or with a numbering one of
    /// them leads with left out), used from now on.
    fn heading(&mut self, paragraph: &str) -> Option<u8> {
        if self.by_key.is_empty() || paragraph.len() > MOST_TITLE {
            return None;
        }
        let found = keys(paragraph)
            .filter_map(|key| self.by_key.get(&key))
            .flatten()
            .copied()
            .filter(|&n| !self.used[n])
            .min()?;
        self.used[found] = true;
        Some(self.levels[found])
    }
}

/// A page's text as its zones' events make it: its paragraphs made into
/// blocks as they end, counted against [`MAX_TEXT_BYTES`].
struct Building<'a> {
    marks: Marks,
    looks: &'a DocLooks,
    /// The empty line every blank block shows.
    blank: Arc<Block>,
    page: OcrText,
    /// Where the paragraph being made starts: in the text, its lines and its
    /// words.
    paragraph: Option<(usize, usize, usize)>,
    /// A line started, waiting for its first word: where it is.
    line: Option<PageRect>,
    /// The kind of the last block made, for the blank line before the next.
    before: Option<Part>,
}

/// When `text` ends in a hyphen (`-`, `‐` or a soft hyphen) right after a
/// letter or a digit: whether after a letter.
fn hyphen_at_end(text: &str) -> Option<bool> {
    let mut back = text.chars().rev();
    if !matches!(back.next(), Some('-' | '\u{2010}' | '\u{AD}')) {
        return None;
    }
    let before = back.next().filter(|c| c.is_alphanumeric())?;
    Some(before.is_alphabetic())
}

impl<'a> Building<'a> {
    fn new(marks: &[(u8, &str)], looks: &'a DocLooks) -> Building<'a> {
        let blank = look::render(
            &Part::Blank,
            StyledLine::default(),
            &Nesting::default(),
            looks,
        );
        Building {
            marks: Marks::of(marks),
            looks,
            blank: Arc::new(blank.first().clone()),
            page: OcrText::default(),
            paragraph: None,
            line: None,
            before: None,
        }
    }

    /// What the page's text holds now, as the buffers it fills have grown.
    fn bytes(&self) -> usize {
        let page = &self.page;
        page.text.capacity()
            + page.lines.capacity() * size_of::<OcrLine>()
            + page.leaves.capacity() * size_of::<OcrLeaf>()
            + page.blocks.capacity() * size_of::<OcrBlock>()
            + page.shown
    }

    /// Refused once the page's text holds more than it may.
    fn within(&self) -> Result<(), TextRefusal> {
        if self.bytes() > MAX_TEXT_BYTES {
            return Err(TextRefusal::TooLarge);
        }
        Ok(())
    }

    fn event(&mut self, event: Event) -> Result<(), TextRefusal> {
        match event {
            Event::Paragraph => {
                self.paragraph_ends()?;
                self.line = None;
            }
            Event::Line { rect } => self.line = Some(rect),
            Event::Leaf { text, rect, gap } => {
                self.word(&text, rect, gap);
                self.within()?;
            }
        }
        Ok(())
    }

    /// A word of the paragraph being made (one starting if none is): on the
    /// line started, or one of its own if none is, else on the last line.
    /// Lines join by a space, or straight on after a hyphen that follows a
    /// letter or a digit, which goes when the next line goes on in lower case
    /// (a word broken to fit the line) and is kept before a capital or a
    /// digit (a name, a span of years).
    fn word(&mut self, word: &str, rect: Option<PageRect>, gap: bool) {
        let page = &mut self.page;
        let (start, lines, _) = *self.paragraph.get_or_insert((
            page.text.len(),
            page.lines.len(),
            page.leaves.len(),
        ));
        let opens = self.line.take().or_else(|| {
            (page.lines.len() == lines).then(|| {
                rect.unwrap_or(PageRect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 0.0,
                    y1: 0.0,
                })
            })
        });
        match opens {
            Some(line) => {
                if page.text.len() > start {
                    let lower =
                        word.chars().next().is_some_and(char::is_lowercase);
                    match hyphen_at_end(&page.text[start..]) {
                        Some(after_letter) if after_letter && lower => {
                            page.text.pop();
                        }
                        Some(_) => {
                            // A soft hyphen kept shows as a hyphen.
                            if page.text.ends_with('\u{AD}') {
                                page.text.pop();
                                page.text.push('-');
                            }
                        }
                        None => page.text.push(' '),
                    }
                }
                page.lines.push(OcrLine {
                    start: page.text.len() as u32,
                    rect: line,
                });
            }
            None if gap => page.text.push(' '),
            None => {}
        }
        if let Some(rect) = rect {
            page.leaves.push(OcrLeaf {
                at: page.text.len() as u32,
                rect,
            });
        }
        page.text.push_str(word);
        page.has_text = true;
    }

    /// The paragraph being made ends: it is made a block (a heading where a
    /// bookmark names it, with its rule), a blank line before it where the
    /// document look puts one.
    fn paragraph_ends(&mut self) -> Result<(), TextRefusal> {
        let Some((start, lines, leaves)) = self.paragraph.take() else {
            return Ok(());
        };
        let page = &mut self.page;
        let end = page.text.len();
        if end == start {
            return Ok(());
        }
        let (part, kind) = match self.marks.heading(&page.text[start..]) {
            Some(level) => (Part::Heading { level }, OcrKind::Heading(level)),
            None => (Part::Paragraph, OcrKind::Paragraph),
        };
        let empty = |page: &OcrText| {
            let at = page.text.len() as u32;
            let lines = page.lines.len() as u32;
            let leaves = page.leaves.len() as u32;
            (at..at, lines..lines, leaves..leaves)
        };
        if self
            .before
            .as_ref()
            .is_some_and(|before| look::blank_between(before, &part))
        {
            let (text, lines, leaves) = empty(page);
            page.blocks.push(OcrBlock {
                kind: OcrKind::Blank,
                shown: Arc::clone(&self.blank),
                text,
                lines,
                leaves,
            });
        }
        let mut line = StyledLine::default();
        line.push(&page.text[start..end], Style::new());
        line.shrink_to_fit();
        let mut shown =
            look::render(&part, line, &Nesting::default(), self.looks)
                .into_iter();
        page.shown += SHOWN_BYTES + (end - start);
        page.blocks.push(OcrBlock {
            kind,
            shown: Arc::new(shown.next().expect("a part shows as a block")),
            text: start as u32..end as u32,
            lines: lines as u32..page.lines.len() as u32,
            leaves: leaves as u32..page.leaves.len() as u32,
        });
        if let Some(rule) = shown.next() {
            let (text, lines, leaves) = empty(page);
            page.shown += SHOWN_BYTES;
            page.blocks.push(OcrBlock {
                kind: OcrKind::Rule,
                shown: Arc::new(rule),
                text,
                lines,
                leaves,
            });
        }
        self.before = Some(part);
        self.within()
    }

    /// The page's text made, its buffers no larger than what they hold.
    fn done(mut self) -> OcrText {
        let page = &mut self.page;
        page.text.shrink_to_fit();
        page.lines.shrink_to_fit();
        page.leaves.shrink_to_fit();
        page.blocks.shrink_to_fit();
        self.page
    }
}

impl OcrText {
    /// Block `n`'s text, lines and words.
    fn parts(&self, n: usize) -> Option<(&OcrBlock, &[OcrLine], &[OcrLeaf])> {
        let block = self.blocks.get(n)?;
        let range = |r: &Range<u32>| r.start as usize..r.end as usize;
        Some((
            block,
            &self.lines[range(&block.lines)],
            &self.leaves[range(&block.leaves)],
        ))
    }

    /// The words of `page`'s hidden text, each its text and where it is: its
    /// zones as few reads them, for comparing with another reader of them.
    #[cfg(feature = "test-support")]
    pub(crate) fn words(
        page: &DjVuPage,
    ) -> Result<Vec<(String, PageRect)>, String> {
        let payload = page
            .chunk_payload(b"TXTz", b"TXTa")
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        if payload.is_empty() {
            return Ok(Vec::new());
        }
        let mut words = Vec::new();
        zones::read(
            &payload,
            geometry(page),
            &|| false,
            &mut 0,
            &mut |event| {
                if let Event::Leaf {
                    text,
                    rect: Some(rect),
                    ..
                } = event
                {
                    words.push((text, rect));
                }
                Ok(())
            },
        )
        .map_err(|e| format!("{e:?}"))?;
        Ok(words)
    }
}

impl ReadUnit for OcrText {
    fn failed_for(reason: &str) -> OcrText {
        OcrText {
            failed: Some(reason.to_owned()),
            ..OcrText::default()
        }
    }

    fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    fn len(&self) -> usize {
        self.blocks.len()
    }

    fn block(&self, n: usize) -> Arc<Block> {
        Arc::clone(&self.blocks[n].shown)
    }

    /// Its paragraphs and headings; not an empty line or a heading's rule.
    fn holds_text(&self, n: usize) -> bool {
        self.blocks[n].kind.holds_text()
    }

    fn text(&self, n: usize) -> &str {
        let text = &self.blocks[n].text;
        &self.text[text.start as usize..text.end as usize]
    }

    /// Whether any word of it says something.
    fn has_text(&self) -> bool {
        self.has_text
    }

    fn bytes(&self) -> usize {
        size_of::<OcrText>()
            + self.text.capacity()
            + self.lines.capacity() * size_of::<OcrLine>()
            + self.leaves.capacity() * size_of::<OcrLeaf>()
            + self.blocks.capacity() * size_of::<OcrBlock>()
            + self.shown
    }

    /// The top of the line of block `n` that holds `offset`; the page's top
    /// for a block it doesn't have, or one with no lines.
    fn place_of(&self, n: usize, offset: u32) -> f32 {
        let Some((block, lines, _)) = self.parts(n) else {
            return 0.0;
        };
        let at = block.text.start + offset;
        let line = lines.partition_point(|line| line.start <= at);
        line.checked_sub(1)
            .and_then(|line| lines.get(line))
            .map_or(0.0, |line| line.rect.y0)
    }

    /// The start of the line whose top is at or below `y` and nearest it (a
    /// hair above counts), the first in reading order of those as near: on a
    /// page turned a quarter, whose lines run down it side by side, each
    /// line's top leads back to it.
    fn text_at(&self, y: f32) -> Option<(usize, u32)> {
        let mut best: Option<(f32, usize, u32)> = None;
        for (n, block) in self.blocks.iter().enumerate() {
            if !block.kind.holds_text() {
                continue;
            }
            let (_, lines, _) = self.parts(n)?;
            for line in lines {
                if line.rect.y0 >= y - NEAR
                    && best.is_none_or(|(top, ..)| line.rect.y0 < top - NEAR)
                {
                    best = Some((
                        line.rect.y0,
                        n,
                        line.start - block.text.start,
                    ));
                }
            }
        }
        best.map(|(_, n, start)| (n, start))
    }

    /// Where its last line starts.
    fn last_line(&self) -> Option<(usize, u32)> {
        let n = (0..self.blocks.len())
            .rev()
            .find(|&n| self.blocks[n].kind.holds_text())?;
        let (block, lines, _) = self.parts(n)?;
        Some((
            n,
            lines.last().map_or(0, |line| line.start - block.text.start),
        ))
    }

    /// For each line the bytes run on, the box round the words they touch.
    fn boxes(&self, n: usize, start: u32, end: u32) -> Vec<PageRect> {
        let Some((block, lines, leaves)) = self.parts(n) else {
            return Vec::new();
        };
        let (start, end) = (block.text.start + start, block.text.start + end);
        let mut boxes: Vec<(usize, PageRect)> = Vec::new();
        for (i, leaf) in leaves.iter().enumerate() {
            let leaf_end =
                leaves.get(i + 1).map_or(block.text.end, |next| next.at);
            if leaf.at >= end || leaf_end <= start {
                continue;
            }
            let line = lines.partition_point(|line| line.start <= leaf.at);
            match boxes.last_mut() {
                Some((on, rect)) if *on == line => {
                    rect.x0 = rect.x0.min(leaf.rect.x0);
                    rect.y0 = rect.y0.min(leaf.rect.y0);
                    rect.x1 = rect.x1.max(leaf.rect.x1);
                    rect.y1 = rect.y1.max(leaf.rect.y1);
                }
                _ => boxes.push((line, leaf.rect)),
            }
        }
        boxes.into_iter().map(|(_, rect)| rect).collect()
    }
}
