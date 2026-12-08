//! Headings: the lines the outline's bookmarks name, and paragraphs set
//! clearly larger than the page's body text.
//!
//! A bookmark names the first line, in reading order, at or below the height
//! it leads to whose letters and digits are its title's, a numbering before
//! them (`1.2`, `iv`, `Chapter 3`) or not, or with the line after it (a title
//! over two lines). Each line is named once. A paragraph is a heading by its
//! size when it has one to three lines of at most twelve words, each with a
//! letter and set at least 1.08 times the body's size (1.25 times, unless in
//! bold: a title page's author and date are set a little larger), and is no
//! quotation (one in quotation marks, ending a sentence, or wholly in italic:
//! a pull quote). In a PDF with no outline its level comes from how much
//! larger than the body it is, in fixed steps, so one kind of heading has one
//! level on every page.

use super::collect::GlyphText;
use super::lines::Line;
use super::lists::is_roman;
use crate::outline::Bookmark;

/// How much larger than the body text a heading by its size is set, at least:
/// 11 pt LaTeX sets a subsection 1.096 times its text.
const HEADING_SIZE: f32 = 1.08;

/// How much larger than the body text a heading by its size not in bold is
/// set, at least: a slide's frame title (1.31 times its text) is one, a title
/// page's author and date (1.2) are not.
const PLAIN_HEADING_SIZE: f32 = 1.25;

/// The least size, against the body's, of a heading of level 1 and of level
/// 2, by its size alone; smaller ones are of level 3. Documents step their
/// headings' sizes by about 1.2: LaTeX sets them `\large` (1.2 times the
/// body), `\Large` (1.44), `\LARGE` (1.728) and `\huge` (2.07) at 10 pt, a
/// little less at 11 pt (`\LARGE` 1.578, `\Large` 1.315); a browser sets
/// HTML's h3 1.17 times the body, h2 1.5 and h1 2 (h4 is the body's size in
/// bold, no heading by its size). The steps lie between those: h1, a LaTeX
/// title and a chapter's name 1; h2 and a LaTeX section 2; h3 and a
/// subsection 3.
const LEVEL_SIZES: [f32; 2] = [1.55, 1.3];

/// The most lines a heading by its size has.
const MOST_LINES: usize = 3;

/// The most words a line of a heading by its size has.
const MOST_WORDS: usize = 12;

/// The most bookmarks of a page whose lines are looked for (and put in, when
/// none is).
pub(crate) const MOST_MARKS: usize = 256;

/// The deepest heading's level.
pub(crate) const DEEPEST: u8 = 6;

/// How far below the height a bookmark leads to a line's baseline may lie and
/// the line count as at or below it, in its size: a destination is often a
/// little under a line's top.
const UNDER_BOOKMARK: f32 = 0.25;

/// Words that may come before a heading's number.
const NUMBERED: [&str; 4] = ["chapter", "part", "appendix", "section"];

/// What a line is to the outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Named {
    /// No bookmark names it.
    No,
    /// A bookmark names it and the `lines` lines from it (1 or 2): a heading
    /// of `rank`.
    Heads { rank: u8, lines: usize },
    /// The second line of a heading that starts on the line before.
    Goes,
}

/// A text's letters and digits, lower-cased, whole and with a numbering
/// before them left out.
struct Keys {
    whole: String,
    unnumbered: String,
}

impl Keys {
    fn of<'w>(words: impl IntoIterator<Item = &'w str> + Clone) -> Keys {
        let numbering = numbering(words.clone());
        let mut whole = String::new();
        let mut unnumbered = String::new();
        for (n, word) in words.into_iter().enumerate() {
            let key = key(word);
            whole.push_str(&key);
            if n >= numbering {
                unnumbered.push_str(&key);
            }
        }
        Keys { whole, unnumbered }
    }

    /// Whether these and `title`'s say the same, with or without a numbering,
    /// `after` (the next line's whole keys) following these.
    fn say(&self, title: &Keys, after: &str) -> bool {
        [&self.whole, &self.unnumbered].into_iter().any(|line| {
            let len = line.len() + after.len();
            [&title.whole, &title.unnumbered].into_iter().any(|title| {
                len > 0
                    && title.len() == len
                    && title.starts_with(line.as_str())
                    && title.ends_with(after)
            })
        })
    }
}

/// `word`'s letters and digits, lower-cased.
fn key(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// How many of `words` number a heading: a number (`3`, `1.2`, `A.1`, `iv`),
/// after a word such as `Chapter` or not; 0 for none.
fn numbering<'w>(words: impl IntoIterator<Item = &'w str>) -> usize {
    let mut words = words.into_iter();
    match words.next() {
        Some(first) if is_number(first) => 1,
        Some(first)
            if NUMBERED.contains(&first.to_lowercase().as_str())
                && words.next().is_some_and(is_number) =>
        {
            2
        }
        _ => 0,
    }
}

/// Whether `word` numbers a heading: parts of figures, or of a letter or a
/// Roman numeral, between full stops, perhaps with one after them.
fn is_number(word: &str) -> bool {
    let word = word.strip_suffix(['.', ':']).unwrap_or(word);
    !word.is_empty()
        && word.split('.').all(|part| {
            !part.is_empty()
                && (part.bytes().all(|b| b.is_ascii_digit())
                    || (part.len() == 1
                        && part.bytes().all(|b| b.is_ascii_alphabetic()))
                    || is_roman(part))
        })
}

/// The words of `line`: its characters, split where a space comes.
fn words(line: &Line) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for piece in &line.pieces {
        if piece.space_before || words.is_empty() {
            words.push(String::new());
        }
        let word = words.last_mut().expect("a word");
        match &piece.text {
            GlyphText::Char(c) => word.push(*c),
            GlyphText::Text(text) => word.push_str(text),
            GlyphText::Space => {}
        }
    }
    words
}

/// What each line of `regions` is to the page's bookmarks `marks` (top to
/// bottom, the first [`MOST_MARKS`] looked at), on a page `height` points
/// high; and the bookmarks naming no line, to be put in.
pub(crate) fn named<'m>(
    regions: &[&[Line]],
    marks: &'m [Bookmark],
    height: f32,
) -> (Vec<Vec<Named>>, Vec<&'m Bookmark>) {
    let mut named: Vec<Vec<Named>> = regions
        .iter()
        .map(|lines| vec![Named::No; lines.len()])
        .collect();
    let marks = &marks[..marks.len().min(MOST_MARKS)];
    if marks.is_empty() {
        return (named, Vec::new());
    }
    let keys: Vec<Vec<Keys>> = regions
        .iter()
        .map(|lines| {
            lines
                .iter()
                .map(|line| {
                    let words = words(line);
                    Keys::of(words.iter().map(String::as_str))
                })
                .collect()
        })
        .collect();
    let mut put_in = Vec::new();
    for mark in marks {
        let title = Keys::of(mark.title().split_whitespace());
        let rank = mark.depth().saturating_add(1).min(DEEPEST);
        let found = (0..regions.len()).find_map(|region| {
            let lines = &regions[region];
            let at = (0..lines.len()).find(|&at| {
                let line = &lines[at];
                let free =
                    |at: usize| named[region].get(at) == Some(&Named::No);
                let below = line.baseline + UNDER_BOOKMARK * line.size
                    >= mark.y() * height;
                below
                    && free(at)
                    && (keys[region][at].say(&title, "")
                        || (free(at + 1)
                            && keys[region].get(at + 1).is_some_and(
                                |next| {
                                    keys[region][at].say(&title, &next.whole)
                                },
                            )))
            })?;
            Some((region, at))
        });
        match found {
            Some((region, at)) => {
                let lines = if keys[region][at].say(&title, "") {
                    1
                } else {
                    named[region][at + 1] = Named::Goes;
                    2
                };
                named[region][at] = Named::Heads { rank, lines };
            }
            None => put_in.push(mark),
        }
    }
    (named, put_in)
}

/// Whether `lines`, a paragraph's, make a heading by their size on a page
/// whose body text is `body` points large.
pub(crate) fn by_size(lines: &[Line], body: f32) -> bool {
    let bold = lines
        .iter()
        .flat_map(|line| &line.pieces)
        .all(|piece| piece.look.bold());
    let least = if bold {
        HEADING_SIZE
    } else {
        PLAIN_HEADING_SIZE
    };
    if lines.is_empty()
        || lines.len() > MOST_LINES
        || lines.iter().any(|line| line.size < least * body)
    {
        return false;
    }
    let short = lines.iter().all(|line| {
        let words = words(line);
        words.len() <= MOST_WORDS
            && words
                .iter()
                .any(|word| word.chars().any(char::is_alphabetic))
    });
    short && !quoted(lines)
}

/// Whether `lines` read as a quotation: in quotation marks, ending a
/// sentence, or wholly in italic.
fn quoted(lines: &[Line]) -> bool {
    let chars = || {
        lines
            .iter()
            .flat_map(|line| &line.pieces)
            .filter_map(|piece| match &piece.text {
                GlyphText::Char(c) => Some(*c),
                GlyphText::Text(text) => text.chars().next(),
                GlyphText::Space => None,
            })
    };
    let opens = chars().next().is_some_and(|c| {
        matches!(c, '“' | '‘' | '"' | '\'' | '«' | '„' | '‚')
    });
    let closes = chars()
        .rev()
        .find(|c| !matches!(c, '”' | '’' | '"' | '\'' | '»' | ')' | ']'))
        .is_some_and(|c| matches!(c, '.' | '…'));
    let pieces = || lines.iter().flat_map(|line| &line.pieces);
    let slanted =
        pieces().all(|piece| piece.look.italic() && !piece.look.bold());
    opens || closes || slanted
}

/// The level of a heading `size` points large by its size alone, on a page
/// whose body text is `body` points large: 1 to 3, by [`LEVEL_SIZES`].
pub(crate) fn level_of_size(size: f32, body: f32) -> u8 {
    let larger = LEVEL_SIZES
        .iter()
        .position(|&least| size >= least * body)
        .unwrap_or(LEVEL_SIZES.len());
    u8::try_from(larger + 1).unwrap_or(DEEPEST)
}

/// The levels of headings by their size, `sizes` (to a quarter of a point) on
/// a page whose other headings are `others` points large: 1 for the largest,
/// one level deeper for each larger size, [`DEEPEST`] at most.
pub(crate) fn ranks(sizes: &[f32], others: &[f32]) -> Vec<u8> {
    let quarter = |size: f32| (size * 4.0).round() as i32;
    let mut all: Vec<i32> = sizes
        .iter()
        .chain(others)
        .map(|&size| quarter(size))
        .collect();
    all.sort_unstable();
    all.dedup();
    sizes
        .iter()
        .map(|&size| {
            let larger = all.len()
                - all.partition_point(|&other| other <= quarter(size));
            u8::try_from(larger + 1).unwrap_or(DEEPEST).min(DEEPEST)
        })
        .collect()
}
