//! Runs on one baseline make a line, read left to right.

use std::ops::Range;

use super::collect::{GlyphText, Piece, Run, WORD_GAP};
use super::fonts::FontLook;
use super::median;

/// How far apart two baselines of a line may be, in the size of its text.
const SAME_BASELINE: f32 = 0.5;

/// How many words a line of running text has at least.
const RUNNING_WORDS: usize = 3;

/// A line of text, in points down the page as shown.
#[derive(Clone, Debug)]
pub(crate) struct Line {
    /// Its glyphs' characters left to right, spaces between words marked on
    /// the glyph after them.
    pub(crate) pieces: Vec<Piece>,
    pub(crate) x0: f32,
    pub(crate) x1: f32,
    /// The baseline of its highest run.
    pub(crate) baseline: f32,
    /// The size of most of its text: its glyphs' median size.
    pub(crate) size: f32,
}

impl Line {
    /// Whether it holds a letter or a digit: not a row of dots or a rule.
    pub(crate) fn worded(&self) -> bool {
        self.pieces.iter().any(|piece| match &piece.text {
            GlyphText::Char(c) => c.is_alphanumeric(),
            GlyphText::Text(text) => text.chars().any(char::is_alphanumeric),
            GlyphText::Space => false,
        })
    }

    /// The look most of its characters have.
    pub(crate) fn look(&self) -> FontLook {
        let mut counts: Vec<(FontLook, usize)> = Vec::new();
        for piece in &self.pieces {
            match counts.iter_mut().find(|(look, _)| *look == piece.look) {
                Some((_, count)) => *count += 1,
                None => counts.push((piece.look, 1)),
            }
        }
        counts
            .into_iter()
            .max_by_key(|&(_, count)| count)
            .map_or(FontLook::PLAIN, |(look, _)| look)
    }

    /// Whether it reads as running text: several words, in neither bold nor a
    /// fixed-width face (a title or a heading is set in bold, code in a
    /// fixed-width face).
    pub(crate) fn running(&self) -> bool {
        let look = self.look();
        if look.bold() || look.fixed() {
            return false;
        }
        let mut words = 0;
        let mut in_word = false;
        for piece in &self.pieces {
            let worded = match &piece.text {
                GlyphText::Char(c) => c.is_alphanumeric(),
                GlyphText::Text(text) => {
                    text.chars().any(char::is_alphanumeric)
                }
                GlyphText::Space => false,
            };
            if piece.space_before || piece.text == GlyphText::Space {
                in_word = false;
            }
            if worded && !in_word {
                words += 1;
            }
            in_word = in_word || worded;
        }
        words >= RUNNING_WORDS
    }
}

/// Whether `run`, coming down the page after `first`, the first run of a
/// line, goes on that line: within half their size of its baseline.
fn on_the_line_of(first: &Run, run: &Run) -> bool {
    run.baseline - first.baseline <= SAME_BASELINE * run.size.max(first.size)
}

/// Sorts `runs` down the page by baseline, and gives the ranges of them that
/// make lines: runs within half their size of the first baseline of a line go
/// on it.
pub(crate) fn line_ranges(runs: &mut [Run]) -> Vec<Range<usize>> {
    runs.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for (at, run) in runs.iter().enumerate() {
        match ranges.last_mut() {
            Some(line) if on_the_line_of(&runs[line.start], run) => {
                line.end = at + 1
            }
            _ => ranges.push(at..at + 1),
        }
    }
    ranges
}

/// How many lines `runs`, sorted down the page, make (as [`line_ranges`]
/// makes them), counting no further than `enough`.
pub(crate) fn lines_among<'r>(
    runs: impl Iterator<Item = &'r Run>,
    enough: usize,
) -> usize {
    let mut lines = 0;
    let mut first: Option<&Run> = None;
    for run in runs {
        if first.is_some_and(|first| on_the_line_of(first, run)) {
            continue;
        }
        lines += 1;
        if lines >= enough {
            break;
        }
        first = Some(run);
    }
    lines
}

/// The lines `runs` make, top to bottom; within a line its runs left to
/// right, a space between two runs more than 0.15 of the latter's size apart.
pub(crate) fn lines(mut runs: Vec<Run>) -> Vec<Line> {
    let ranges = line_ranges(&mut runs);
    ranges
        .into_iter()
        .map(|range| {
            let baseline = runs[range.start].baseline;
            let mut on_line: Vec<&Run> = runs[range].iter().collect();
            on_line.sort_by(|a, b| a.x0.total_cmp(&b.x0));
            let mut pieces: Vec<Piece> = Vec::new();
            let mut x1 = f32::NEG_INFINITY;
            for run in &on_line {
                let first = pieces.len();
                pieces.extend(run.pieces.iter().cloned());
                if first > 0 {
                    pieces[first].space_before =
                        run.x0 - x1 > WORD_GAP * run.size;
                }
                x1 = x1.max(run.x1);
            }
            let mut sizes: Vec<f32> =
                pieces.iter().map(|piece| piece.size).collect();
            Line {
                x0: on_line
                    .iter()
                    .map(|run| run.x0)
                    .fold(f32::INFINITY, f32::min),
                x1,
                baseline,
                size: median(&mut sizes).unwrap_or(on_line[0].size),
                pieces,
            }
        })
        .collect()
}
