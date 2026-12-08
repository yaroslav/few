//! A page's runs cut into regions read one after another: across the widest
//! band no text touches, else down the widest gutter that runs the region's
//! whole height (its columns), again within each part. A gutter narrower than
//! columns usually have (LaTeX sets two columns 10 pt apart) parts only wide
//! columns, never a list's markers from their text. Code is kept whole: a
//! band within it is its empty lines, and a gap down it lines up its columns.

use super::collect::Run;
use super::lines::{line_ranges, lines_among};
use super::median;

/// How many times a region is cut within a cut.
const MAX_DEPTH: usize = 8;

/// How many line pitches high a band must be to part the code right above and
/// below it: past the empty lines a code block keeps (two) and a line's own
/// gap.
const CODE_BAND: f32 = 3.2;

/// How many of a region's widest gutters are tried as the one its columns
/// part at.
const MAX_GUTTERS: usize = 16;

/// How wide a gutter must be, in the region's text size, at least 6 pt.
const NARROW_GUTTER: f32 = 0.8;

/// How wide a gutter parting columns of any width is, in the region's text
/// size, at least 8 pt.
const WIDE_GUTTER: f32 = 1.5;

/// How wide, in the text size, the columns a narrower gutter parts are, at
/// least.
const COLUMN_WIDTH: f32 = 8.0;

/// The regions of `runs`, in reading order: top to bottom, and columns left
/// to right. `m` is the page's median glyph size.
pub(crate) fn cut(runs: Vec<Run>, m: f32) -> Vec<Vec<Run>> {
    let mut regions = Vec::new();
    split(runs, m, 0, &mut regions);
    regions
}

fn split(
    mut runs: Vec<Run>,
    m: f32,
    depth: usize,
    regions: &mut Vec<Vec<Run>>,
) {
    if depth >= MAX_DEPTH || runs.len() < 2 {
        regions.push(runs);
        return;
    }
    let lines = line_ranges(&mut runs);
    let mut pitches: Vec<f32> = lines
        .windows(2)
        .map(|pair| {
            runs[pair[1].start].baseline - runs[pair[0].start].baseline
        })
        .collect();
    let mut sizes: Vec<f32> = runs.iter().map(|run| run.size).collect();
    let pitch = median(&mut pitches)
        .unwrap_or_else(|| 1.2 * median(&mut sizes).unwrap_or(m));

    // Across a band at least 1.2 lines high that no run touches, unless code
    // lies right above and below it.
    let band = bands(&runs)
        .into_iter()
        .filter(|band| {
            let code = runs[band.above].fixed() && runs[band.below].fixed();
            band.width >= if code { CODE_BAND } else { 1.2 } * pitch
        })
        .max_by(|a, b| a.width.total_cmp(&b.width));
    if let Some(Band { at, .. }) = band {
        let (above, below): (Vec<Run>, Vec<Run>) =
            runs.into_iter().partition(|run| run.bottom < at);
        split(above, m, depth + 1, regions);
        split(below, m, depth + 1, regions);
        return;
    }

    // Down the widest gutter no run crosses, with two lines or more either
    // side (the runs are in order down the page, so each side's lines are
    // counted where they lie); none down code, nor between two pieces of a
    // line of code.
    if runs.iter().all(Run::fixed) {
        regions.push(runs);
        return;
    }
    let in_code = code_gaps(&runs, &lines);
    let mut gutters = gaps(runs.iter().map(|run| (run.x0, run.x1)));
    gutters.retain(|&(width, _)| width >= (NARROW_GUTTER * m).max(6.0));
    gutters.sort_by(|a, b| b.0.total_cmp(&a.0));
    gutters.truncate(MAX_GUTTERS);
    let wide = |side: &mut dyn Iterator<Item = &Run>| {
        let (x0, x1) = side
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(x0, x1), run| {
                (x0.min(run.x0), x1.max(run.x1))
            });
        x1 - x0 >= COLUMN_WIDTH * m
    };
    let parts = gutters.into_iter().find(|&(width, at)| {
        let left = || runs.iter().filter(move |run| run.x1 < at);
        let right = || runs.iter().filter(move |run| run.x1 >= at);
        !in_code.iter().any(|&(x1, x0)| x1 < at && at < x0)
            && lines_among(left(), 2) >= 2
            && lines_among(right(), 2) >= 2
            && (width >= (WIDE_GUTTER * m).max(8.0)
                || (wide(&mut left()) && wide(&mut right())))
    });
    if let Some((_, at)) = parts {
        let (left, right): (Vec<Run>, Vec<Run>) =
            runs.into_iter().partition(|run| run.x1 < at);
        split(left, m, depth + 1, regions);
        split(right, m, depth + 1, regions);
        return;
    }
    regions.push(runs);
}

/// The gaps between `spans` (from, to), each as its width and middle.
fn gaps(spans: impl Iterator<Item = (f32, f32)>) -> Vec<(f32, f32)> {
    let mut spans: Vec<(f32, f32)> = spans.collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut gaps = Vec::new();
    let mut reach = f32::NEG_INFINITY;
    for (from, to) in spans {
        if reach > f32::NEG_INFINITY && from > reach {
            gaps.push((from - reach, (from + reach) / 2.0));
        }
        reach = reach.max(to);
    }
    gaps
}

/// A band across a region that no run touches.
struct Band {
    /// Its height.
    width: f32,
    /// Its middle.
    at: f32,
    /// The run reaching furthest down above it, and the first below it.
    above: usize,
    below: usize,
}

/// The bands across `runs` that none of them touches.
fn bands(runs: &[Run]) -> Vec<Band> {
    let mut order: Vec<usize> = (0..runs.len()).collect();
    order.sort_by(|&a, &b| runs[a].top.total_cmp(&runs[b].top));
    let mut bands = Vec::new();
    let mut reach: Option<usize> = None;
    for at in order {
        let run = &runs[at];
        match reach {
            Some(above) if run.top > runs[above].bottom => {
                let bottom = runs[above].bottom;
                bands.push(Band {
                    width: run.top - bottom,
                    at: (run.top + bottom) / 2.0,
                    above,
                    below: at,
                });
                reach = Some(at);
            }
            Some(above) if run.bottom <= runs[above].bottom => {}
            _ => reach = Some(at),
        }
    }
    bands
}

/// The gaps between pieces of one line of code in `runs` (its `lines`, ranges
/// of them on a baseline): each from where one piece ends to where the next
/// starts.
fn code_gaps(
    runs: &[Run],
    lines: &[std::ops::Range<usize>],
) -> Vec<(f32, f32)> {
    let mut gaps = Vec::new();
    for line in lines {
        let mut code: Vec<&Run> = runs[line.clone()]
            .iter()
            .filter(|run| run.fixed())
            .collect();
        if code.len() < 2 {
            continue;
        }
        code.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        gaps.extend(
            code.windows(2)
                .filter(|pair| pair[0].x1 < pair[1].x0)
                .map(|pair| (pair[0].x1, pair[1].x0)),
        );
    }
    gaps
}
