//! Help, file-info and contents overlays: centered, bordered boxes clipped to
//! their area.
//!
//! These are the only place the ratatui widgets are used; document content
//! is drawn cell by cell.

use std::ops::Range;

use few_doc::{Heading, cell_width};
use few_term::Frame;
use ratatui_core::layout::Rect;
use ratatui_core::style::Style;
use ratatui_core::text::{Line, Span};
use ratatui_core::widgets::Widget;
use ratatui_widgets::block::{Block, Padding};
use ratatui_widgets::borders::Borders;
use ratatui_widgets::clear::Clear;
use ratatui_widgets::paragraph::Paragraph;
use unicode_segmentation::UnicodeSegmentation;

use super::palette::Role;
use super::scrollbar::{draw_scrollbar, thumb_len, thumb_top};
use super::text::Cols;
use crate::keymap::{HelpRow, HelpText};

/// Columns of the box beyond its text: two borders and one column of padding
/// each side.
const CHROME_W: u16 = 4;
const MIN_BOX_W: u16 = 24;

/// The largest scroll that keeps a box of `rows` text rows full in an area
/// `area_height` high.
#[must_use]
pub fn box_max_scroll(rows: usize, area_height: u16) -> u16 {
    let inner = usize::from(area_height).min(rows + 2).saturating_sub(2);
    u16::try_from(rows.saturating_sub(inner)).unwrap_or(u16::MAX)
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// Clears and frames a centered box around `lines`, scrolled by `scroll`
/// (clamped so the last line can still be reached), or `None` for a box
/// that never scrolls. The footer offers scrolling, and the right border
/// becomes a scrollbar, only when the box can scroll.
fn draw_box(
    f: &mut Frame,
    area: Rect,
    title: &str,
    mut lines: Vec<Line<'_>>,
    scroll: Option<u16>,
) -> Rect {
    let rows = Rows {
        count: lines.len(),
        text_w: lines.iter().map(Line::width).max().unwrap_or(0),
        scroll: scroll.map(usize::from),
        footer: None,
    };
    draw_rows(f, area, title, rows, |shown| lines.drain(shown).collect())
}

/// A box's lines: how many, the widest in columns, and the first in view, or
/// `None` for a box that never scrolls; and what its footer says, when it
/// says more than how to scroll and close it.
struct Rows {
    count: usize,
    text_w: usize,
    scroll: Option<usize>,
    footer: Option<&'static str>,
}

/// Clears and frames a centered box of `rows`, as [`draw_box`] does, making
/// only the lines in view: `lines` gives those of a range of them.
fn draw_rows<'a>(
    f: &mut Frame,
    area: Rect,
    title: &str,
    rows: Rows,
    lines: impl FnOnce(Range<usize>) -> Vec<Line<'a>>,
) -> Rect {
    let area = area.intersection(f.buf.area);
    if area.width < 2 || area.height < 2 {
        return Rect::default();
    }
    let line_count = rows.count;
    let w = u16::try_from(rows.text_w)
        .unwrap_or(u16::MAX)
        .saturating_add(CHROME_W)
        .max(MIN_BOX_W);
    let h = u16::try_from(line_count.max(1))
        .unwrap_or(u16::MAX)
        .saturating_add(2);
    let outer = centered(area, w, h);
    let inner_w = usize::from(outer.width.saturating_sub(CHROME_W));
    let inner_h = usize::from(outer.height.saturating_sub(2));
    let max_scroll = match rows.scroll {
        Some(_) => line_count.saturating_sub(inner_h),
        None => 0,
    };
    let scroll = rows.scroll.unwrap_or(0).min(max_scroll);
    let shown = scroll..(scroll + inner_h).min(line_count);
    let lines: Vec<Line> = (lines(shown).into_iter())
        .map(|line| fit(line, inner_w))
        .collect();
    let footer = if let Some(footer) = rows.footer {
        footer
    } else if max_scroll > 0 {
        " ↑↓ scroll · Esc close "
    } else {
        " Esc close "
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Role::Secondary.style())
        .padding(Padding::horizontal(1))
        .title(Line::styled(format!(" {title} "), Role::Title.style()))
        .title_bottom(Line::styled(footer, Role::Secondary.style()));
    Clear.render(outer, &mut f.buf);
    Paragraph::new(lines).block(block).render(outer, &mut f.buf);
    if max_scroll > 0 {
        // The track replaces the right border between the corners: at the
        // top the thumb is on its first row, at the end on its last.
        let track = outer.height.saturating_sub(2);
        let len = thumb_len(track, line_count as u64);
        let p = scroll as f64 / max_scroll as f64;
        let column = Rect::new(outer.right() - 1, outer.y + 1, 1, track);
        draw_scrollbar(f, column, thumb_top(track, len, p), len);
    }
    outer
}

/// `line` cut to `width` columns, ending with `…` where it is cut (in the
/// style of the text it cuts), as cut messages and names end elsewhere.
fn fit(line: Line<'_>, width: usize) -> Line<'_> {
    if line.spans.iter().map(|s| s.content.cols()).sum::<usize>() <= width {
        return line;
    }
    let mut room = width.saturating_sub(1);
    let mut spans = Vec::with_capacity(line.spans.len());
    for span in line.spans {
        let mut kept = String::new();
        let mut whole = true;
        for g in span.content.graphemes(true) {
            if g.cols() > room {
                whole = false;
                break;
            }
            room -= g.cols();
            kept.push_str(g);
        }
        if !whole && width > 0 {
            kept.push('…');
        }
        spans.push(Span::styled(kept, span.style));
        if !whole {
            break;
        }
    }
    Line::from(spans)
}

/// The help screen: a "Help" box with a heading per group and one
/// `KEYS  description` line per entry. Returns the box's rectangle (empty
/// when nothing fit).
pub fn draw_help(
    f: &mut Frame,
    area: Rect,
    help: &HelpText,
    scroll: u16,
) -> Rect {
    let key_w = help.key_width();
    let mut out: Vec<Line> = Vec::with_capacity(help.row_count());
    out.extend(help.rows().map(|row| match row {
        HelpRow::Heading(group) => {
            Line::styled(group.heading(), Role::Heading.style())
        }
        HelpRow::Blank => Line::default(),
        HelpRow::Entry(e) => {
            let pad = " ".repeat(key_w - cell_width(&e.keys));
            Line::from(vec![
                Span::styled(
                    format!("{}{pad}", e.keys),
                    Role::HelpKey.style(),
                ),
                Span::raw(format!("  {}", e.desc)),
            ])
        }
    }));
    draw_box(f, area, "Help", out, Some(scroll))
}

/// The columns before the title of a heading of `level` in the contents: two
/// a level below the first.
#[must_use]
pub fn contents_indent(level: u8) -> usize {
    2 * usize::from(level.saturating_sub(1))
}

/// The "Headings" box, a document's contents: one line a heading of `list`,
/// indented by its level, the one `selected` marked, from heading `scroll`
/// on, `widest` the widest line in columns. Only the lines in view are made,
/// however many headings there are.
pub fn draw_contents(
    f: &mut Frame,
    area: Rect,
    list: &[Heading],
    selected: usize,
    scroll: usize,
    widest: usize,
) -> Rect {
    let footer = " ↑↓ pick · Enter go · Esc close ";
    let rows = Rows {
        count: list.len(),
        // Wide enough for its footer between its corners.
        text_w: widest
            .max(footer.cols().saturating_sub(usize::from(CHROME_W) - 2)),
        scroll: Some(scroll),
        footer: Some(footer),
    };
    let line = |i: usize| {
        let heading = &list[i];
        let text = format!(
            "{:indent$}{}",
            "",
            heading.title,
            indent = contents_indent(heading.level)
        );
        match i == selected {
            true => Line::styled(text, Style::new().reversed()),
            false => Line::raw(text),
        }
    };
    draw_rows(f, area, "Headings", rows, |shown| shown.map(line).collect())
}

/// The "File info" box: one `Label  value` line per row.
pub fn draw_info(f: &mut Frame, area: Rect, rows: &[(&str, String)]) -> Rect {
    let label_w = rows.iter().map(|(l, _)| cell_width(l)).max().unwrap_or(0);
    let out: Vec<Line> = rows
        .iter()
        .map(|(label, value)| {
            let pad = " ".repeat(label_w - cell_width(label));
            Line::from(vec![
                Span::styled(
                    format!("{label}{pad}"),
                    Role::Secondary.style(),
                ),
                Span::raw(format!("  {value}")),
            ])
        })
        .collect();
    draw_box(f, area, "File info", out, None)
}
