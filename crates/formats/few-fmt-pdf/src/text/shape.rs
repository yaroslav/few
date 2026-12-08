//! Step two of reading a page's text: what its lines make. Running headers
//! and footers, and page numbers (see [`bands`](super::bands)), show dim
//! where they are on the page, a row a line, the top band's first and the
//! bottom band's last (one holding no letter or digit, dots or a rule, is no
//! words and is left out). The lines the outline's bookmarks name are
//! headings, and so are paragraphs set clearly larger than the body text; a
//! bookmark naming no line has its title put in where it leads. In each
//! region, lines set wholly in a fixed-width font are code (two or more in a
//! row a code block, a lone one a line of its own), lines starting with a
//! list's marker are list items with the lines hanging under their text, and
//! the rest are paragraphs. Each block is made in the document look, held by
//! the items it sits under, and blank lines go between blocks as the look
//! says.

use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;
use std::sync::Arc;

use few_doc::look::{self, DocLooks, Nesting, Part};
use few_doc::{Block, StyledLine};
use ratatui_core::style::Style;

use super::bands::{self, Bands};
use super::builder::{Built, Numbering, Shown, TextBuilder, text_width};
use super::code::{self, Grid};
use super::collect::MAX_PAGE_CHARS;
use super::headings::{self, Named};
use super::lines::Line;
use super::lists::{self, Kind, Marker};
use super::paragraphs::{self, Frame};
use super::{
    BlockKind, HeadingFrom, LineSpot, PageLines, PageText, TextBlock,
};
use crate::outline::Bookmark;

/// The most characters a page's blocks hold: what its glyphs say (at most
/// [`MAX_PAGE_CHARS`]), and the spaces put between its words and in its code.
const MAX_SHAPED_CHARS: usize = 2 * MAX_PAGE_CHARS;

/// How far, in a line's size, code may start left of an item's text and still
/// sit under it.
const UNDER_ITEM: f32 = 0.6;

/// How far above a block's top a bookmark may lead and still count as at or
/// above it: rounding.
const NEAR: f32 = 1e-4;

/// A page's band lines and its neighbours': what tells its running headers
/// and footers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Near<'a> {
    /// The page's own.
    pub(crate) own: &'a Bands,
    /// The pages before it and after it, the next first, then the one past it
    /// (read only where the next repeats not all of the lines on the page's
    /// bands' outermost rows that may be running lines), each where there is
    /// one whose lines were read.
    pub(crate) before: [Option<&'a Bands>; 2],
    pub(crate) after: [Option<&'a Bands>; 2],
}

/// A block made, with the part of the document look it is, the rule under it
/// (a heading's), the list it is in (an item's), and the band it is a running
/// line of (the top's or not).
pub(crate) struct Shaped {
    block: TextBlock,
    part: Part,
    rule: Option<TextBlock>,
    list: Option<u32>,
    band: Option<bool>,
}

/// A block as shaping makes it: made, or a heading whose level waits for the
/// page's other headings.
pub(crate) enum Pending {
    Made(Shaped),
    Heading {
        built: Built,
        /// The size of its first line, for a level by its size.
        size: f32,
        /// Its level, unless its size tells it.
        rank: Option<u8>,
        from: HeadingFrom,
    },
}

impl Pending {
    /// Where its first line's top is on the page.
    fn top(&self) -> f32 {
        let lines = match self {
            Pending::Made(shaped) => &shaped.block.lines,
            Pending::Heading { built, .. } => &built.lines,
        };
        lines.first().map_or(0.0, |line| line.top)
    }
}

/// Page text from `lines`, its running lines told by `near`, the outline's
/// bookmarks on the page `marks` (top to bottom; `outlined`: whether the PDF
/// has an outline at all), its blocks in `looks`.
pub(crate) fn shape(
    lines: &PageLines,
    near: Near<'_>,
    marks: &[Bookmark],
    outlined: bool,
    looks: &DocLooks,
) -> PageText {
    let shown = Shown {
        size: lines.size,
        body: lines.body,
        looks,
        links: &lines.links,
        left: Cell::new(MAX_SHAPED_CHARS),
        lists: Cell::new(0),
    };
    // Running headers and footers: lines of their own, out of their regions.
    // A line a bookmark names is a heading, never one of them.
    let whole: Vec<&[Line]> =
        lines.regions.iter().map(Vec::as_slice).collect();
    let (heading, _) = headings::named(&whole, marks, lines.size.1);
    let mut running = bands::running(near.own, near.before, near.after);
    running.retain(|&((region, at), _)| heading[region][at] == Named::No);
    let regions: Vec<Cow<'_, [Line]>> = lines
        .regions
        .iter()
        .enumerate()
        .map(|(region, lines)| {
            if running.iter().any(|&((r, _), _)| r == region) {
                let kept = lines
                    .iter()
                    .enumerate()
                    .filter(|&(at, _)| {
                        !running.iter().any(|&(of, _)| of == (region, at))
                    })
                    .map(|(_, line)| line.clone());
                Cow::Owned(kept.collect())
            } else {
                Cow::Borrowed(lines.as_slice())
            }
        })
        .collect();
    let regions: Vec<&[Line]> = regions.iter().map(AsRef::as_ref).collect();
    let (named, put_in) = headings::named(&regions, marks, lines.size.1);
    // Each band's running lines holding words, down the page.
    let band = |top: bool| {
        let mut band: Vec<&Line> = running
            .iter()
            .filter(|&&(_, in_top)| in_top == top)
            .map(|&((region, at), _)| &lines.regions[region][at])
            .filter(|line| line.worded())
            .collect();
        band.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
        band
    };
    let mut out = Vec::new();
    running_lines(&band(true), true, &shown, &mut out);
    for (region, named) in regions.iter().zip(&named) {
        if shown.full() {
            break;
        }
        let frame = Frame::of(region, lines.pitch);
        shape_region(region, named, &frame, &shown, &mut out);
    }
    for line in &lines.turned {
        if shown.full() {
            break;
        }
        let line = std::slice::from_ref(line);
        paragraphs::add(
            line,
            &Frame::of(line, lines.pitch),
            &shown,
            &mut out,
        );
    }
    running_lines(&band(false), false, &shown, &mut out);
    put_titles_in(&mut out, &put_in, &shown);
    let levels = if outlined {
        Levels::AmongOthers
    } else {
        Levels::BySize { body: lines.body }
    };
    PageText {
        blocks: with_blanks(finished(out, levels, looks)),
        failed: None,
        glyphs: lines.glyphs,
    }
}

/// `lines`, the running lines of the top band (`top`) or the bottom one, down
/// the page: a block in the dim look for each row, its lines left to right
/// with a space between them, added to `out`.
fn running_lines(
    lines: &[&Line],
    top: bool,
    shown: &Shown<'_>,
    out: &mut Vec<Pending>,
) {
    let mut at = 0;
    while at < lines.len() && !shown.full() {
        let first = lines[at];
        let mut row: Vec<&Line> = lines[at..]
            .iter()
            .copied()
            .take_while(|line| {
                line.baseline - first.baseline
                    <= bands::SAME_ROW * line.size.max(first.size)
            })
            .collect();
        at += row.len();
        row.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        let mut builder = TextBuilder::new(shown).over(shown.looks.dim);
        for line in row {
            builder.beside(line);
        }
        let mut pending = made(
            builder.done(),
            BlockKind::Running,
            Part::Paragraph,
            &Nesting::default(),
            shown.looks,
        );
        if let Pending::Made(shaped) = &mut pending {
            shaped.band = Some(top);
        }
        out.push(pending);
    }
}

/// `built`, a block of `kind`, made as `part` of the document look in
/// `looks`, held by `nesting`.
pub(crate) fn made(
    built: Built,
    kind: BlockKind,
    part: Part,
    nesting: &Nesting,
    looks: &DocLooks,
) -> Pending {
    let shown = look::render(&part, built.line, nesting, looks)
        .into_iter()
        .next()
        .unwrap_or_else(|| Block::Line(StyledLine::default()));
    let kind = match kind {
        BlockKind::Code { .. } => BlockKind::Code {
            under: shown.formed().map_or(0, |formed| formed.lead().cols()),
        },
        kind => kind,
    };
    Pending::Made(Shaped {
        block: TextBlock {
            kind,
            shown: Arc::new(shown),
            lines: built.lines,
            chars: built.chars,
        },
        part,
        rule: None,
        list: None,
        band: None,
    })
}

/// `built`, a heading of level `rank` told by `from`, made in `looks`, with
/// the rule under it at its last line's bottom where its level has one.
fn heading(
    built: Built,
    rank: u8,
    from: HeadingFrom,
    looks: &DocLooks,
) -> Shaped {
    let part = Part::Heading { level: rank };
    let bottom = built.lines.last().map_or(0.0, |line| line.bottom);
    let mut blocks =
        look::render(&part, built.line, &Nesting::default(), looks)
            .into_iter();
    let shown = blocks
        .next()
        .unwrap_or_else(|| Block::Line(StyledLine::default()));
    let rule = blocks.next().map(|rule| TextBlock {
        kind: BlockKind::Rule,
        shown: Arc::new(rule),
        lines: vec![LineSpot {
            start: 0,
            top: bottom,
            bottom,
        }],
        chars: Vec::new(),
    });
    Shaped {
        block: TextBlock {
            kind: BlockKind::Heading { rank, from },
            shown: Arc::new(shown),
            lines: built.lines,
            chars: built.chars,
        },
        part,
        rule,
        list: None,
        band: None,
    }
}

/// What a run of a region's lines is.
enum Segment {
    /// A heading a bookmark names: its lines, and its level.
    Heading(Range<usize>, u8),
    /// Two or more code lines in a row, at one size.
    Code(Range<usize>),
    /// A line of code alone.
    Lone(usize),
    /// A list item: its lines, and its marker.
    Item(Range<usize>, Marker),
    /// Lines making paragraphs.
    Text(Range<usize>),
}

/// The blocks of `lines`, one region's, each `named` as the outline names it,
/// framed by `frame`, added to `out`.
fn shape_region(
    lines: &[Line],
    named: &[Named],
    frame: &Frame,
    shown: &Shown<'_>,
    out: &mut Vec<Pending>,
) {
    let taken: Vec<bool> =
        named.iter().map(|named| *named != Named::No).collect();
    // Code: lines in a fixed-width font, and lines of it numbered at their
    // left.
    let numbered: Vec<bool> = lines
        .iter()
        .zip(&taken)
        .map(|(line, &taken)| !taken && code::is_numbered(line))
        .collect();
    let mut fixed: Vec<bool> = lines
        .iter()
        .zip(&taken)
        .zip(&numbered)
        .map(|((line, &taken), &numbered)| {
            numbered || (!taken && code::is_fixed(line))
        })
        .collect();
    let between_code = |fixed: &[bool], at: usize| {
        at > 0 && fixed[at - 1] && fixed.get(at + 1).copied().unwrap_or(false)
    };
    let goes_on = |before: &Line, line: &Line| {
        line.baseline - before.baseline <= 1.6 * frame.pitch
            && (line.size - before.size).abs()
                <= 0.15 * line.size.max(before.size)
    };
    for at in 0..lines.len() {
        let line = &lines[at];
        // A line of code a font lacked a sign for, lying between code lines
        // and not left of them.
        if !fixed[at]
            && !taken[at]
            && between_code(&fixed, at)
            && code::is_mostly_fixed(line)
            && line.x0
                >= lines[at - 1].x0.min(lines[at + 1].x0) - 0.6 * line.size
        {
            fixed[at] = true;
        }
        // An empty line of a numbered block: its number alone, between its
        // lines.
        if !fixed[at]
            && !taken[at]
            && between_code(&fixed, at)
            && (numbered[at - 1] || numbered[at + 1])
            && code::is_number_alone(line)
        {
            fixed[at] = true;
        }
    }
    for at in 1..lines.len().saturating_sub(1) {
        // A lone line in a fixed-width font within a sentence (an address)
        // stays in it.
        let text = |at: usize| !fixed[at] && !taken[at];
        if fixed[at]
            && !numbered[at]
            && text(at - 1)
            && text(at + 1)
            && goes_on(&lines[at - 1], &lines[at])
            && goes_on(&lines[at], &lines[at + 1])
        {
            fixed[at] = false;
        }
    }
    // What no item takes in: code, and headings.
    let stops: Vec<bool> =
        fixed.iter().zip(&taken).map(|(&a, &b)| a || b).collect();
    let mut starts = lists::starts(lines, &stops, frame.pitch);
    let mut segments = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        let end;
        if let Named::Heads { rank, lines: count } = named[at] {
            end = (at + count).min(lines.len());
            segments.push(Segment::Heading(at..end, rank));
        } else if fixed[at] {
            end = at
                + 1
                + (at + 1..lines.len())
                    .take_while(|&next| {
                        fixed[next]
                            && code::goes_on(&lines[next - 1], &lines[next])
                    })
                    .count();
            segments.push(if end - at >= 2 {
                Segment::Code(at..end)
            } else {
                Segment::Lone(at)
            });
        } else if let Some(marker) = starts[at].take() {
            end = lists::item_end(
                lines,
                &stops,
                &starts,
                (at, &marker),
                frame.pitch,
            );
            segments.push(Segment::Item(at..end, marker));
        } else {
            end = at
                + 1
                + (at + 1..lines.len())
                    .take_while(|&next| {
                        !stops[next] && starts[next].is_none()
                    })
                    .count();
            segments.push(Segment::Text(at..end));
        }
        at = end;
    }
    // Runs of items, with the code among and after them: what nests within
    // one.
    let mut first = 0;
    while first < segments.len() {
        let end = first
            + segments[first..]
                .iter()
                .take_while(|segment| {
                    matches!(
                        segment,
                        Segment::Item(..)
                            | Segment::Code(_)
                            | Segment::Lone(_)
                    )
                })
                .count();
        let end = end.max(first + 1);
        add_run(lines, &segments[first..end], frame, shown, out);
        first = end;
    }
}

/// The blocks of `segments`, of a region's `lines`: a run of items, code and
/// lines of their own with nothing else among them, or one segment of text or
/// a heading; added to `out`.
fn add_run(
    lines: &[Line],
    segments: &[Segment],
    frame: &Frame,
    shown: &Shown<'_>,
    out: &mut Vec<Pending>,
) {
    let items: Vec<(&Range<usize>, &Marker)> = segments
        .iter()
        .filter_map(|segment| match segment {
            Segment::Item(range, marker) => Some((range, marker)),
            _ => None,
        })
        .collect();
    let places: Vec<(&Marker, f32)> = items
        .iter()
        .map(|(range, marker)| (*marker, lines[range.start].size))
        .collect();
    let depths = lists::depths(&places);
    // Each item's list, as the items of the outermost lists tell: another
    // list where the marker changes.
    let mut list_of = Vec::with_capacity(items.len());
    let mut outer: Option<&Marker> = None;
    for ((_, marker), &depth) in items.iter().zip(&depths) {
        let another = match outer {
            Some(before) => depth == 0 && !lists::alike(before, marker),
            None => true,
        };
        if depth == 0 || outer.is_none() {
            outer = Some(marker);
        }
        if another {
            shown.lists.set(shown.lists.get() + 1);
        }
        list_of.push(shown.lists.get());
    }
    let numbered: Vec<(u8, Option<u32>)> = items
        .iter()
        .zip(&depths)
        .map(|((_, marker), &depth)| match marker.kind {
            Kind::Ordered { number, .. } => (depth, number),
            Kind::Bullet { .. } => (depth, None),
        })
        .collect();
    let widest = lists::widest(&numbered);
    // Markers other than `n.` in order, right-aligned to their list's widest
    // as numbers are.
    let marked: Vec<(u8, Option<u32>)> = items
        .iter()
        .zip(&depths)
        .map(|((_, marker), &depth)| match marker.kind {
            Kind::Ordered { number: None, .. } => {
                (depth, u32::try_from(marker.text.chars().count()).ok())
            }
            _ => (depth, None),
        })
        .collect();
    let widest_marked = lists::widest(&marked);
    // The items holding what comes next, outermost first: each one's marker
    // as shown and where its text starts.
    let mut holding: Vec<(look::Marker, f32)> = Vec::new();
    let mut item = 0;
    for segment in segments {
        if shown.full() {
            return;
        }
        match segment {
            Segment::Text(range) => {
                paragraphs::add(&lines[range.clone()], frame, shown, out)
            }
            Segment::Heading(range, rank) => {
                let mut builder = TextBuilder::new(shown);
                for line in &lines[range.clone()] {
                    builder.line(line, 0);
                }
                out.push(Pending::Heading {
                    built: builder.done(),
                    size: lines[range.start].size,
                    rank: Some(*rank),
                    from: HeadingFrom::Outline,
                });
            }
            Segment::Item(range, marker) => {
                let depth = depths[item];
                let shows = match marker.kind {
                    Kind::Bullet { .. } => look::Marker::Bullet,
                    Kind::Ordered {
                        number: Some(n), ..
                    } => look::Marker::Number {
                        n,
                        widest: widest[item],
                    },
                    Kind::Ordered { number: None, .. } => {
                        let width = widest_marked[item] as usize;
                        let text = &marker.text;
                        look::Marker::Text(
                            format!("{text:>width$}").into_boxed_str(),
                        )
                    }
                };
                item += 1;
                holding.truncate(usize::from(depth));
                let nesting = nesting_of(&holding, usize::from(depth));
                let mut builder = TextBuilder::new(shown);
                builder.line(&lines[range.start], marker.pieces);
                for line in &lines[range.start + 1..range.end] {
                    builder.line(line, 0);
                }
                let kind = BlockKind::Item {
                    marker: marker.text.clone(),
                    depth,
                };
                let part = Part::Item {
                    depth,
                    marker: shows.clone(),
                };
                let mut item_made =
                    made(builder.done(), kind, part, &nesting, shown.looks);
                if let Pending::Made(shaped) = &mut item_made {
                    shaped.list = Some(list_of[item - 1]);
                }
                out.push(item_made);
                holding.resize(
                    usize::from(depth),
                    (look::Marker::Bullet, f32::NEG_INFINITY),
                );
                holding.push((shows, marker.edge));
            }
            Segment::Lone(at) => {
                let line = &lines[*at];
                let nesting =
                    under(&holding, line.x0 + UNDER_ITEM * line.size);
                let mut builder = TextBuilder::new(shown);
                builder.line(line, 0);
                let built = builder.done();
                out.push(made(
                    built,
                    BlockKind::Paragraph,
                    Part::Paragraph,
                    &nesting,
                    shown.looks,
                ));
            }
            Segment::Code(range) => {
                let code = &lines[range.clone()];
                add_code(code, &holding, shown, out);
            }
        }
    }
}

/// The nesting of what sits under the first `depth` items of `holding`; a
/// depth no item was seen at holds as a bullet's would.
fn nesting_of(holding: &[(look::Marker, f32)], depth: usize) -> Nesting {
    let mut nesting = Nesting::default();
    for at in 0..depth {
        let marker = holding
            .get(at)
            .map_or(&look::Marker::Bullet, |(marker, _)| marker);
        nesting = nesting.item(marker);
    }
    nesting
}

/// The nesting of what starts left of `x`: under the deepest of `holding`
/// whose text starts at or left of it.
fn under(holding: &[(look::Marker, f32)], x: f32) -> Nesting {
    let depth = holding
        .iter()
        .rposition(|&(_, edge)| edge <= x)
        .map_or(0, |at| at + 1);
    nesting_of(holding, depth)
}

/// The lines of `code`, a code block's, under the items `holding` it, added
/// to `out`: an empty line for each further line pitch between two of them
/// (two at most).
fn add_code(
    code: &[Line],
    holding: &[(look::Marker, f32)],
    shown: &Shown<'_>,
    out: &mut Vec<Pending>,
) {
    // How many of each line's first glyphs are its number (none for a line
    // without one).
    let numbers: Vec<usize> = code
        .iter()
        .map(|line| code::number_of(line).unwrap_or(0))
        .collect();
    let grid = Grid::of(code, &numbers);
    let numbering = numbers.iter().any(|&figures| figures > 0).then(|| {
        let widest = code
            .iter()
            .zip(&numbers)
            .map(|(line, &figures)| text_width(&line.pieces[..figures]))
            .max()
            .unwrap_or(0);
        let end = code
            .iter()
            .zip(&numbers)
            .filter(|&(line, &figures)| {
                figures > 0 && figures < line.pieces.len()
            })
            .map(|(line, &figures)| line.pieces[figures - 1].x1)
            .fold(f32::NEG_INFINITY, f32::max);
        Numbering {
            widest,
            gap: grid.columns_to_left(end),
        }
    });
    let pitch = code::pitch(code);
    let size = code.first().map_or(10.0, |line| line.size);
    let nesting = under(holding, grid.left() + UNDER_ITEM * size);
    let kind = BlockKind::Code { under: 0 };
    for (at, line) in code.iter().enumerate() {
        if shown.full() {
            return;
        }
        if let Some(before) = at.checked_sub(1).map(|before| &code[before]) {
            let empty =
                code::empty_lines(line.baseline - before.baseline, pitch);
            for n in 1..=empty {
                let baseline = before.baseline + pitch * n as f32;
                let top = shown.y(baseline - 0.8 * line.size);
                let built = Built {
                    line: StyledLine::default(),
                    lines: vec![LineSpot {
                        start: 0,
                        top,
                        bottom: shown.y(baseline + 0.2 * line.size).max(top),
                    }],
                    chars: Vec::new(),
                };
                out.push(made(
                    built,
                    kind.clone(),
                    Part::Code,
                    &nesting,
                    shown.looks,
                ));
            }
        }
        let mut builder = TextBuilder::new(shown);
        let number = numbering.map(|numbering| (numbers[at], numbering));
        builder.code_line(line, &grid, number);
        out.push(made(
            builder.done(),
            kind.clone(),
            Part::Code,
            &nesting,
            shown.looks,
        ));
    }
}

/// The titles of `marks` (bookmarks naming no line, top to bottom), put in
/// `out` as headings at their depths' levels: each before the first block
/// whose top lies at or below the height it leads to, else at the end. Each
/// lies at that height, and no character of it on the page.
fn put_titles_in(
    out: &mut Vec<Pending>,
    marks: &[&Bookmark],
    shown: &Shown<'_>,
) {
    let at: Vec<usize> = marks
        .iter()
        .map(|mark| {
            out.iter()
                .position(|block| block.top() >= mark.y() - NEAR)
                .unwrap_or(out.len())
        })
        .collect();
    let mut titles = Vec::with_capacity(marks.len());
    for mark in marks {
        let title = mark.title();
        let chars = title.chars().count();
        let left = shown.left.get();
        if chars > left {
            break;
        }
        shown.left.set(left - chars);
        let mut line = StyledLine::default();
        line.push(title, Style::new());
        titles.push(Pending::Heading {
            built: Built {
                line,
                lines: vec![LineSpot {
                    start: 0,
                    top: mark.y(),
                    bottom: mark.y(),
                }],
                chars: Vec::new(),
            },
            size: 0.0,
            rank: Some(mark.depth().saturating_add(1).min(headings::DEEPEST)),
            from: HeadingFrom::PutIn,
        });
    }
    // From the last, so each goes in at its place among those before it.
    for (title, at) in titles.into_iter().zip(at).rev() {
        out.insert(at, title);
    }
}

/// How a page's headings by their size get their levels.
#[derive(Clone, Copy)]
enum Levels {
    /// In a PDF with an outline, among the headings its bookmarks name: one
    /// level deeper for each larger size among the page's headings.
    AmongOthers,
    /// By how much larger than the body text, `body` points large, each is.
    BySize { body: f32 },
}

/// `out`'s blocks made, each heading by its size at the level `levels` gives
/// it.
fn finished(
    out: Vec<Pending>,
    levels: Levels,
    looks: &DocLooks,
) -> Vec<Shaped> {
    let sizes = |from: HeadingFrom| -> Vec<f32> {
        out.iter()
            .filter_map(|pending| match pending {
                Pending::Heading { size, from: f, .. } if *f == from => {
                    Some(*size)
                }
                _ => None,
            })
            .collect()
    };
    let by_size = sizes(HeadingFrom::Size);
    let mut ranks =
        headings::ranks(&by_size, &sizes(HeadingFrom::Outline)).into_iter();
    out.into_iter()
        .map(|pending| match pending {
            Pending::Made(shaped) => shaped,
            Pending::Heading {
                built,
                rank,
                from,
                size,
            } => {
                let by_size = || match levels {
                    Levels::AmongOthers => ranks.next().unwrap_or(1),
                    Levels::BySize { body } => {
                        headings::level_of_size(size, body)
                    }
                };
                let rank = rank.unwrap_or_else(by_size);
                heading(built, rank, from, looks)
            }
        })
        .collect()
}

/// `shaped`'s blocks with a blank line wherever the document look puts one
/// between two, and between two lists one after the other; none between two
/// running lines of one band.
fn with_blanks(shaped: Vec<Shaped>) -> Vec<TextBlock> {
    let mut blocks = Vec::with_capacity(shaped.len() * 2);
    let mut before: Option<(Part, Option<u32>, Option<bool>)> = None;
    for Shaped {
        block,
        part,
        rule,
        list,
        band,
    } in shaped
    {
        let blank = before.as_ref().is_some_and(|(before, was, in_band)| {
            let one_band = band.is_some() && *in_band == band;
            !one_band
                && (look::blank_between(before, &part)
                    || (was.is_some() && list.is_some() && *was != list))
        });
        if blank {
            // Where the block after it is.
            let top = block.lines.first().map_or(0.0, |line| line.top);
            blocks.push(TextBlock {
                kind: BlockKind::Blank,
                shown: Arc::new(Block::Line(StyledLine::default())),
                lines: vec![LineSpot {
                    start: 0,
                    top,
                    bottom: top,
                }],
                chars: Vec::new(),
            });
        }
        before = Some((part, list, band));
        blocks.push(block);
        blocks.extend(rule);
    }
    blocks
}
