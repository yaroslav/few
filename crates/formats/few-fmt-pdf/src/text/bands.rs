//! Running headers and footers, and page numbers: lines in a page's top or
//! bottom band taken for running lines (shown dim, each a block of its own),
//! on strong evidence only. In doubt, a line is the text's.
//!
//! The body text is told by the running text between the bands: lines of
//! several words in neither bold nor a fixed-width face, of the page, else of
//! the pages read beside it; never by the size most of a page's glyphs have,
//! which a large title can outweigh. A band line set clearly larger than the
//! body text (a slide's title, a display chapter number) is never one.
//!
//! A page keeps its band lines ([`Bands`]) for its neighbours. One of its
//! other band lines is a running line when the page before or after it (or
//! the one past that, where nothing on the next one repeats a line on the
//! band's outermost row that may be one: two-sided heads alternate) has one
//! in the same band at the same height, of the same size and look, and one of
//! these holds:
//!
//! - **The same line.** Its text, numbers and all, or its row's (its lines
//!   left to right: a header a column of text splits in two), is the other's,
//!   and it is told apart from the body text: smaller, or slanted where the
//!   body isn't (never by bold, and never a fixed-width line: code is often
//!   set smaller, its keywords in bold), where running text tells the body;
//!   or set off from the line inward of it by a gap clearly wider than the
//!   body's lines are apart (a browser's header, a slide's footline and rows
//!   of dots, a book's slanted head). A code listing's `}` or `end`, a
//!   heading or a table's header row going on at the text's pitch stays.
//! - **The same but for its page's number,** as a line or as a row, the
//!   number in a word of no letter standing apart from the other words: alone
//!   at their start or end with a gap of twice the line's size or more before
//!   the nearest (a head's fill), in another look, or alone (`N`, `N / M` and
//!   `N of M` count as one number). The two numbers step with the pages, or
//!   are the pages' own labels. A number a word space or a quad from its
//!   words (`2 Method`, `1. A note`, `Table 1:`, `Question 1`) is the text's,
//!   but for the next rule.
//! - **The same but for its page's number out of a total,** as a line or as a
//!   row: the number a word of figures alone, stepping with the pages,
//!   followed by a word holding no figure and a total that stays and is no
//!   smaller (`Page 3 of 10`, `Seite 3 von 10`), or a word of the two (`Page
//!   3/10`); the line no larger than the body text and in neither bold nor a
//!   fixed-width face. A word processor sets its footer so, a word space from
//!   its words.
//! - **A page number alone:** a line saying nothing but a number (arabic or
//!   Roman, perhaps between dashes) that steps with one at the same place on
//!   the other page.
//!
//! A line saying nothing but the page's own label is one with no neighbour
//! needed. (Shaping keeps a band line a bookmark names: a heading.)

use std::hash::{DefaultHasher, Hash, Hasher};

use super::PageLines;
use super::collect::GlyphText;
use super::fonts::FontLook;
use super::lines::Line;
use super::lists::{is_roman, roman_value};

/// How much of the page's height each band takes, from its top and from its
/// bottom.
const BAND: f32 = 0.15;

/// How many rows of lines of each band count, the outermost, besides rows
/// holding no letter or digit.
const BAND_ROWS: usize = 2;

/// The most band lines holding a letter or a digit a page keeps, the
/// outermost first; as many again of lines holding neither (a slide's rows of
/// dots).
const MOST_BAND_LINES: usize = 8;

/// How far apart, in a line's size, two lines' baselines may be and the lines
/// lie on one row.
pub(crate) const SAME_ROW: f32 = 0.5;

/// How much smaller than the body text a line is to be told apart from it by
/// its size.
const SMALLER: f32 = 0.95;

/// How much wider than the body's lines are apart a gap is to set a line off
/// from it.
const SET_OFF: f32 = 1.5;

/// How large, against the body text, a line clearly larger than it is.
const LARGER: f32 = 1.2;

/// How wide a gap sets a page's number apart from the line's words, in the
/// line's size.
const NUMBER_GAP: f32 = 2.0;

/// The most figures a page's number has.
const MOST_FIGURES: usize = 6;

/// A page's outermost lines, by the band they lie in.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Bands {
    /// The page's place among the pages, from 0.
    page: u32,
    /// The page's number as the PDF writes it, when it has one of its own.
    label: Option<Box<str>>,
    /// How far apart the rows between its bands usually are, when three gaps
    /// tell.
    pitch: Option<f32>,
    /// What the text between its bands is set in.
    text: Vec<Glyphs>,
    /// Its body text's size as all its lines tell it ([`PageLines::body`]),
    /// should no text between the bands of it or its neighbours tell.
    most: f32,
    lines: Vec<BandLine>,
}

/// How many glyphs of the text between a page's bands are of one size and
/// slant, in the running text or not.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Glyphs {
    /// In a line of several words in neither bold nor a fixed-width face.
    running: bool,
    /// Their size, in quarter points.
    quarters: u32,
    italic: bool,
    count: u32,
}

/// The body text's size and slant, and whether running text told them.
#[derive(Clone, Copy, Debug)]
struct Body {
    size: f32,
    italic: bool,
    known: bool,
}

impl Body {
    /// The body text of `pages`, the page asked about first and those read
    /// beside it after it: the size and slant most of the running text
    /// between the first page's bands has, else between theirs. Without any,
    /// it isn't known: then its size is the least of their other lines
    /// between the bands, else the first page's body size as all its lines
    /// tell it, so a line larger than that is kept.
    fn of(pages: &[&Bands]) -> Body {
        let glyphs = || pages.iter().flat_map(|page| &page.text);
        let own = pages.first().map_or(&[][..], |page| &page.text[..]);
        let told = Body::running(own.iter().filter(|glyphs| glyphs.running))
            .or_else(|| {
                Body::running(glyphs().filter(|glyphs| glyphs.running))
            });
        if let Some(body) = told {
            return body;
        }
        let least = glyphs().map(|glyphs| glyphs.quarters).min();
        Body {
            size: least.map_or_else(
                || pages.first().map_or(0.0, |page| page.most),
                |quarters| quarters as f32 / 4.0,
            ),
            italic: false,
            known: false,
        }
    }

    /// The size and slant most of `glyphs`, the running text's, have; of two
    /// sizes as common, the smaller. None without any.
    fn running<'a>(glyphs: impl Iterator<Item = &'a Glyphs>) -> Option<Body> {
        let mut sizes: Vec<(u32, u32)> = Vec::new();
        let (mut count, mut italic) = (0, 0);
        for glyphs in glyphs {
            count += glyphs.count;
            italic += if glyphs.italic { glyphs.count } else { 0 };
            match sizes
                .iter_mut()
                .find(|(quarters, _)| *quarters == glyphs.quarters)
            {
                Some((_, count)) => *count += glyphs.count,
                None => sizes.push((glyphs.quarters, glyphs.count)),
            }
        }
        let &(quarters, _) = sizes
            .iter()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))?;
        Some(Body {
            size: quarters as f32 / 4.0,
            italic: 2 * italic > count,
            known: true,
        })
    }
}

/// A line in a page's top or bottom band.
#[derive(Clone, Debug, PartialEq)]
struct BandLine {
    /// Where it is among the page's lines: its region and its place there.
    at: (usize, usize),
    /// In the top band, else the bottom one.
    top: bool,
    /// Its baseline, in points from the page's top.
    baseline: f32,
    size: f32,
    /// The look most of its characters have.
    look: FontLook,
    /// Its text: hashed.
    text: u64,
    /// Its row's (its lines left to right): hashed.
    row: u64,
    /// How far it lies from the nearest row inward of it holding a letter or
    /// a digit, when there is one.
    gap: Option<f32>,
    /// Whether it lies on its band's outermost row holding a letter or a
    /// digit, where two-sided pages' heads and feet alternate.
    outermost: bool,
    /// Its words: runs of glyphs between spaces and changes of look.
    words: Vec<Word>,
    /// Its row's words, its lines left to right.
    row_words: Vec<Word>,
    /// The number it says when it says nothing else, dashes around it aside.
    alone: Option<u32>,
    /// Whether it says nothing but its page's label.
    labelled: bool,
}

/// A word of a band line, and where it lies across the page.
#[derive(Clone, Debug, PartialEq)]
struct Word {
    text: Box<str>,
    x0: f32,
    x1: f32,
    look: FontLook,
}

impl Bands {
    /// The band lines of `lines`, page `page`'s (from 0), whose own label is
    /// `label` (the page's number as the PDF writes it, when it has one of
    /// its own).
    pub(crate) fn of(
        lines: &PageLines,
        page: u32,
        label: Option<&str>,
    ) -> Bands {
        let height = lines.size.1;
        // Every line by its baseline, down the page.
        let mut all: Vec<(usize, usize, &Line)> = lines
            .regions
            .iter()
            .enumerate()
            .flat_map(|(region, lines)| {
                lines
                    .iter()
                    .enumerate()
                    .map(move |(at, line)| (region, at, line))
            })
            .collect();
        all.sort_by(|a, b| a.2.baseline.total_cmp(&b.2.baseline));
        let rows = rows(&all);
        let baseline = |row: usize| all[rows[row].start].2.baseline;
        let in_top = |baseline: f32| baseline <= BAND * height;
        let in_bottom = |baseline: f32| baseline >= (1.0 - BAND) * height;
        // Whether a row holds a letter or a digit: rows of nothing else (a
        // slide's dots) don't count against the band's rows.
        let worded = |row: &std::ops::Range<usize>| {
            row.clone().any(|i| all[i].2.worded())
        };
        // The band's rows from the top and from the bottom: `0..top` and
        // `bottom..`.
        let mut top = 0;
        let mut worded_rows = 0;
        while top < rows.len()
            && worded_rows < BAND_ROWS
            && in_top(baseline(top))
        {
            worded_rows += usize::from(worded(&rows[top]));
            top += 1;
        }
        let mut bottom = rows.len();
        let mut worded_rows = 0;
        // A row in both bands (a short page) counts in the top one.
        while bottom > top
            && worded_rows < BAND_ROWS
            && in_bottom(baseline(bottom - 1))
        {
            bottom -= 1;
            worded_rows += usize::from(worded(&rows[bottom]));
        }
        // The text between the bands: how far apart its rows usually are
        // (told by three gaps at least), and what it is set in.
        let mut gaps: Vec<f32> = (top..bottom)
            .collect::<Vec<_>>()
            .windows(2)
            .map(|pair| baseline(pair[1]) - baseline(pair[0]))
            .collect();
        gaps.sort_by(f32::total_cmp);
        let pitch = (gaps.len() >= 3).then(|| gaps[(gaps.len() - 1) / 4]);
        let mut text: Vec<Glyphs> = Vec::new();
        for i in rows[top..bottom].iter().flat_map(|row| row.clone()) {
            let line = all[i].2;
            if !line.worded() {
                continue;
            }
            let running = line.running();
            for piece in &line.pieces {
                if piece.text == GlyphText::Space {
                    continue;
                }
                let quarters = (piece.size * 4.0).round() as u32;
                let italic = piece.look.italic();
                match text.iter_mut().find(|glyphs| {
                    glyphs.running == running
                        && glyphs.quarters == quarters
                        && glyphs.italic == italic
                }) {
                    Some(glyphs) => glyphs.count += 1,
                    None => text.push(Glyphs {
                        running,
                        quarters,
                        italic,
                        count: 1,
                    }),
                }
            }
        }
        // The band's rows, the outermost first.
        let order = (0..top).chain((bottom..rows.len()).rev());
        let mut worded_lines = 0;
        let mut bare_lines = 0;
        let mut band = Vec::new();
        let outermost = [
            (0..top).find(|&n| worded(&rows[n])),
            (bottom..rows.len()).rev().find(|&n| worded(&rows[n])),
        ];
        for n in order {
            let top = n < top;
            // The nearest row inward of it holding a letter or a digit: the
            // text beside it.
            let inward = if top {
                (n + 1..rows.len()).find(|&inward| worded(&rows[inward]))
            } else {
                (0..n).rev().find(|&inward| worded(&rows[inward]))
            };
            let mut across: Vec<&Line> =
                rows[n].clone().map(|i| all[i].2).collect();
            across.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let texts: Vec<String> =
                across.iter().map(|line| text_of(line)).collect();
            let row = hash(&texts.join(" "));
            let row_words: Vec<Word> =
                across.iter().flat_map(|line| words(line)).collect();
            for i in rows[n].clone() {
                let (region, at, line) = all[i];
                let kept = if line.worded() {
                    &mut worded_lines
                } else {
                    &mut bare_lines
                };
                if *kept == MOST_BAND_LINES {
                    continue;
                }
                *kept += 1;
                let text = text_of(line);
                band.push(BandLine {
                    at: (region, at),
                    top,
                    baseline: line.baseline,
                    size: line.size,
                    look: line.look(),
                    text: hash(&text),
                    row,
                    gap: inward.map(|inward| {
                        (baseline(inward) - line.baseline).abs()
                    }),
                    outermost: outermost.contains(&Some(n)),
                    words: words(line),
                    row_words: row_words.clone(),
                    alone: alone(&text),
                    labelled: label.is_some_and(|label| text.trim() == label),
                });
            }
        }
        Bands {
            page,
            label: label.map(Into::into),
            pitch,
            text,
            most: lines.body,
            lines: band,
        }
    }

    /// Whether some line of it on its band's outermost row that may be a
    /// running line (told apart from the body text, or holding a number that
    /// stands apart, and not its own label) is repeated on `next`, a page
    /// beside it, by nothing: then the page past `next` is asked, as
    /// two-sided pages' heads and feet alternate there.
    pub(crate) fn wants_past(&self, next: &Bands) -> bool {
        let body = Body::of(&[self, next]);
        self.lines.iter().any(|line| {
            line.outermost
                && !line.labelled
                && line.size < LARGER * body.size
                && may_run(line, self, body)
                && !next
                    .lines
                    .iter()
                    .any(|other| repeats(line, self, other, next, body))
        })
    }
}

/// Whether `line`, of page `page` whose body text is `body`, is told apart
/// from the body text: smaller, or slanted over an upright body, where
/// running text told the body's size and slant (never a fixed-width line:
/// code is often set smaller than the text, its keywords in another look); or
/// set off by a wide gap.
fn told_apart(line: &BandLine, page: &Bands, body: Body) -> bool {
    (body.known
        && !line.look.fixed()
        && (line.size < SMALLER * body.size
            || (line.look.italic() && !body.italic)))
        || line.gap.is_some_and(|gap| {
            gap >= SET_OFF * page.pitch.unwrap_or(1.2 * body.size)
        })
}

/// Whether `line`, of page `page` whose body text is `body`, may be a running
/// line by some rule: told apart, a number alone, or holding a number that
/// stands apart from its words or its row's.
fn may_run(line: &BandLine, page: &Bands, body: Body) -> bool {
    let holds_a_number_apart = |words: &[Word]| {
        words.iter().enumerate().any(|(at, word)| {
            let text = &*word.text;
            (page_numeral(text)
                || (text.bytes().any(|b| b.is_ascii_digit())
                    && !text.chars().any(char::is_alphabetic)))
                && stands_apart(words, at, line.size)
        })
    };
    let holds_a_count = |words: &[Word]| {
        (0..words.len()).any(|at| {
            out_of(words, at).is_some_and(|(number, total)| number <= total)
        })
    };
    told_apart(line, page, body)
        || line.alone.is_some()
        || holds_a_number_apart(&line.words)
        || holds_a_number_apart(&line.row_words)
        || (set_as_text(line, body)
            && (holds_a_count(&line.words) || holds_a_count(&line.row_words)))
}

/// Whether `line` is set as the body text `body` may be: no larger, and in
/// neither bold nor a fixed-width face.
fn set_as_text(line: &BandLine, body: Body) -> bool {
    let quarters = |size: f32| (size * 4.0).round();
    !line.look.bold()
        && !line.look.fixed()
        && quarters(line.size) <= quarters(body.size)
}

/// The rows `all` (sorted down the page) make: lines within half their size
/// of the first baseline of a row lie on it.
fn rows(all: &[(usize, usize, &Line)]) -> Vec<std::ops::Range<usize>> {
    let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
    for (at, (_, _, line)) in all.iter().enumerate() {
        match rows.last_mut() {
            Some(row)
                if line.baseline - all[row.start].2.baseline
                    <= SAME_ROW * line.size.max(all[row.start].2.size) =>
            {
                row.end = at + 1;
            }
            _ => rows.push(at..at + 1),
        }
    }
    rows
}

/// Which of a page's lines (its band lines `own`) are running lines, by
/// region and place there, and whether each lies in the top band, told by the
/// band lines of the pages before it (`before`: the page right before, then
/// the one before that) and after it (`after`), none for a page that has none
/// or whose lines couldn't be read.
pub(crate) fn running(
    own: &Bands,
    before: [Option<&Bands>; 2],
    after: [Option<&Bands>; 2],
) -> Vec<((usize, usize), bool)> {
    let mut pages = vec![own];
    pages.extend(before.into_iter().chain(after).flatten());
    let body = Body::of(&pages);
    own.lines
        .iter()
        .filter(|line| {
            let repeated_on = |near: Option<&Bands>| {
                near.is_some_and(|near| {
                    near.lines
                        .iter()
                        .any(|other| repeats(line, own, other, near, body))
                })
            };
            // A line set clearly larger than the body text is never one.
            line.size < LARGER * body.size
                && (line.labelled
                    || [before, after].into_iter().any(|[next, past]| {
                        // The page past the next one, where nothing on the
                        // next repeats it.
                        repeated_on(next)
                            || (next.is_some() && repeated_on(past))
                    }))
        })
        .map(|line| (line.at, line.top))
        .collect()
}

/// Whether `other`, a band line of page `theirs`, repeats `line`, of page
/// `mine` whose body text is `body`, as the module says.
fn repeats(
    line: &BandLine,
    mine: &Bands,
    other: &BandLine,
    theirs: &Bands,
    body: Body,
) -> bool {
    let size = line.size.max(other.size);
    let placed = line.top == other.top
        && (line.baseline - other.baseline).abs() <= (0.25 * size).max(2.0)
        && (line.size - other.size).abs() <= 0.1 * size
        && line.look == other.look;
    if !placed {
        return false;
    }
    if (line.text == other.text || line.row == other.row)
        && told_apart(line, mine, body)
    {
        return true;
    }
    let further = i64::from(theirs.page) - i64::from(mine.page);
    let steps = |a: u32, b: u32| i64::from(b) - i64::from(a) == further;
    if let (Some(a), Some(b)) = (line.alone, other.alone)
        && steps(a, b)
    {
        return true;
    }
    // The same but for a page number, as lines or as rows (a footer a column
    // of text splits in two).
    let but_for_a_number = |mine_words: &[Word], their_words: &[Word]| {
        page_number_of(mine_words, their_words).is_some_and(|(at, a, b)| {
            let labels = |text: &str, label: &Option<Box<str>>| {
                label.as_deref() == Some(text)
            };
            let labelled = labels(&mine_words[at].text, &mine.label)
                && labels(&their_words[at].text, &theirs.label);
            (steps(a, b) || labelled)
                && stands_apart(mine_words, at, line.size)
                && stands_apart(their_words, at, other.size)
        })
    };
    // The same but for a page's number out of a total that stays, a word
    // space from its words (`Page 3 of 10`).
    let but_for_a_count = |mine_words: &[Word], their_words: &[Word]| {
        page_number_of(mine_words, their_words).is_some_and(|(at, a, b)| {
            steps(a, b)
                && match (out_of(mine_words, at), out_of(their_words, at)) {
                    (Some((x, total)), Some((y, same))) => {
                        (x, y) == (a, b) && total == same && total >= a.max(b)
                    }
                    _ => false,
                }
        })
    };
    but_for_a_number(&line.words, &other.words)
        || but_for_a_number(&line.row_words, &other.row_words)
        || (set_as_text(line, body)
            && (but_for_a_count(&line.words, &other.words)
                || but_for_a_count(&line.row_words, &other.row_words)))
}

/// The number word `at` of `words` says and the total it is counted out of,
/// when the total comes right after it: the word after next, the number's
/// word figures alone and a word holding no figure between them (`3 of 10`,
/// `3 / 10`); or in its own word (`3/10`).
fn out_of(words: &[Word], at: usize) -> Option<(u32, u32)> {
    match figures_apart(&words[at].text)[..] {
        [number] => {
            let [joint, total, ..] = words.get(at + 1..)? else {
                return None;
            };
            if joint.text.bytes().any(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((figures(number)?, figures(&total.text)?))
        }
        [number, _, total] => Some((figures(number)?, figures(total)?)),
        _ => None,
    }
}

/// The number `text` says when it is figures alone, at most [`MOST_FIGURES`]
/// of them.
fn figures(text: &str) -> Option<u32> {
    (!text.is_empty()
        && text.len() <= MOST_FIGURES
        && text.bytes().all(|b| b.is_ascii_digit()))
    .then(|| text.parse().ok())
    .flatten()
}

/// Where `words` and `others` differ, when they differ only in one number of
/// one word holding no letter (`3`, `3/21`; not `run(3);`): that word's place
/// and the two numbers.
fn page_number_of(
    words: &[Word],
    others: &[Word],
) -> Option<(usize, u32, u32)> {
    if words.len() != others.len() {
        return None;
    }
    let mut differing = words
        .iter()
        .zip(others)
        .enumerate()
        .filter(|(_, (a, b))| a.text != b.text);
    let (at, (a, b)) = differing.next()?;
    if differing.next().is_some() {
        return None;
    }
    let lettered = |word: &str| {
        !page_numeral(word) && word.chars().any(char::is_alphabetic)
    };
    if lettered(&a.text) || lettered(&b.text) {
        return None;
    }
    let (a, b) = one_number(&a.text, &b.text)?;
    Some((at, a, b))
}

/// The numbers `a` and `b` say where they differ, when they differ only in
/// one: a run of figures, or the whole word, a Roman numeral a page is
/// numbered with.
fn one_number(a: &str, b: &str) -> Option<(u32, u32)> {
    if page_numeral(a) && page_numeral(b) {
        return Some((roman_value(a)?, roman_value(b)?));
    }
    let (pieces_a, pieces_b) = (figures_apart(a), figures_apart(b));
    if pieces_a.len() != pieces_b.len() {
        return None;
    }
    let mut differing =
        pieces_a.iter().zip(&pieces_b).filter(|(x, y)| x != y);
    let (x, y) = differing.next()?;
    if differing.next().is_some() {
        return None;
    }
    Some((figures(x)?, figures(y)?))
}

/// `word` cut into its runs of figures and what lies between them.
fn figures_apart(word: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut figures = None;
    for (at, c) in word.char_indices() {
        let figure = c.is_ascii_digit();
        if figures.is_some_and(|was| was != figure) {
            pieces.push(&word[start..at]);
            start = at;
        }
        figures = Some(figure);
    }
    pieces.push(&word[start..]);
    pieces
}

/// Whether the number in word `at` of `words`, a line's of `size` points,
/// stands apart from the others: with what says the pages' count after it (`/
/// M`, `of M`), alone, at their start or end with a wide gap before the
/// nearest, or in a look the word beside it hasn't.
fn stands_apart(words: &[Word], at: usize, size: f32) -> bool {
    let mut end = at + 1;
    if let [joint, count, ..] = &words[end..]
        && (&*joint.text == "/" || joint.text.eq_ignore_ascii_case("of"))
        && count.text.bytes().all(|b| b.is_ascii_digit())
    {
        end += 2;
    }
    let gap = NUMBER_GAP * size;
    let looks_apart = |other: &Word| other.look != words[at].look;
    match (
        at.checked_sub(1).map(|before| &words[before]),
        words.get(end),
    ) {
        (None, None) => true,
        (None, Some(after)) => {
            after.x0 - words[end - 1].x1 >= gap || looks_apart(after)
        }
        (Some(before), None) => {
            words[at].x0 - before.x1 >= gap || looks_apart(before)
        }
        (Some(before), Some(after)) => {
            looks_apart(before) && looks_apart(after)
        }
    }
}

/// `line`'s words: runs of glyphs between spaces and changes of look.
fn words(line: &Line) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    for piece in &line.pieces {
        let mut text = String::new();
        push(&mut text, piece);
        if text.is_empty() {
            continue;
        }
        match words.last_mut() {
            Some(word) if !piece.space_before && word.look == piece.look => {
                let mut joined = String::from(std::mem::take(&mut word.text));
                joined.push_str(&text);
                word.text = joined.into();
                word.x1 = word.x1.max(piece.x1);
            }
            _ => words.push(Word {
                text: text.into(),
                x0: piece.x0,
                x1: piece.x1,
                look: piece.look,
            }),
        }
    }
    words
}

/// The number `text` says when it says nothing else, dashes around it aside:
/// figures, or a Roman numeral a page is numbered with.
fn alone(text: &str) -> Option<u32> {
    let number = text.trim().trim_matches(['-', '–', '—']).trim();
    if page_numeral(number) {
        return roman_value(number);
    }
    figures(number)
}

/// `line`'s text, a space between its words.
fn text_of(line: &Line) -> String {
    let mut text = String::new();
    for piece in &line.pieces {
        if piece.space_before && !text.is_empty() {
            text.push(' ');
        }
        push(&mut text, piece);
    }
    text
}

/// Adds `piece`'s characters to `text`.
fn push(text: &mut String, piece: &super::collect::Piece) {
    match &piece.text {
        GlyphText::Char(c) => text.push(*c),
        GlyphText::Text(more) => text.push_str(more),
        GlyphText::Space => {}
    }
}

/// Whether `word` is a Roman numeral a page is numbered with: of `i`, `v` and
/// `x` (front matter runs no further), and not the word `I`.
fn page_numeral(word: &str) -> bool {
    word != "I"
        && is_roman(word)
        && word
            .chars()
            .all(|c| matches!(c.to_ascii_lowercase(), 'i' | 'v' | 'x'))
}

/// `text`: hashed.
fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}
