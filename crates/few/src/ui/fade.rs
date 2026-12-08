//! Edge fade: cells next to hidden content dim toward the background.

use few_term::Frame;
use ratatui_core::buffer::Cell;
use ratatui_core::layout::Rect;
use ratatui_core::style::{Color, Modifier};

use super::palette::Rgb;

/// Which sides of the area have more content beyond them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edges {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

/// Strength by distance from a top/bottom edge, and from a left/right edge.
const ROW_FADE: [f64; 2] = [0.6, 0.3];
const COL_FADE: [f64; 4] = [0.75, 0.5, 0.3, 0.15];
/// Without known colours the edge row and this many edge-most columns dim.
const DIM_COLUMNS: u16 = 2;

/// How far a table's stripe takes the background toward the foreground.
const STRIPE: f64 = 0.06;

fn blend(c: Rgb, bg: Rgb, f: f64) -> Color {
    let ch = |c: u8, b: u8| {
        (f64::from(c) + (f64::from(b) - f64::from(c)) * f).round() as u8
    };
    Color::Rgb(ch(c.0, bg.0), ch(c.1, bg.1), ch(c.2, bg.2))
}

/// The background of a table's striped rows, from the terminal's default
/// foreground and background (`colors`): its background brought a few
/// parts in a hundred toward its foreground, as the edge fade blends.
#[must_use]
pub fn stripe_colour((fg, bg): (Rgb, Rgb)) -> Color {
    blend(bg, fg, STRIPE)
}

/// Fades the edge cells of `area` toward the background. `colors` are the
/// terminal's default foreground and background; without them, or for
/// indexed and named colours, the edge row and two edge-most columns get DIM.
pub fn apply_edge_fade(
    f: &mut Frame,
    area: Rect,
    edges: Edges,
    colors: Option<(Rgb, Rgb)>,
) {
    let area = area.intersection(f.buf.area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let (from_top, from_bottom) = (y - area.y, area.bottom() - 1 - y);
            let (from_left, from_right) = (x - area.x, area.right() - 1 - x);
            let mut strength = 0.0f64;
            let mut dim_zone = false;
            for (on, dist, table, dim_depth) in [
                (edges.top, from_top, &ROW_FADE[..], 1),
                (edges.bottom, from_bottom, &ROW_FADE[..], 1),
                (edges.left, from_left, &COL_FADE[..], DIM_COLUMNS),
                (edges.right, from_right, &COL_FADE[..], DIM_COLUMNS),
            ] {
                if on {
                    if let Some(&s) = table.get(usize::from(dist)) {
                        strength = strength.max(s);
                    }
                    dim_zone |= dist < dim_depth;
                }
            }
            if strength == 0.0 {
                continue;
            }

            let cell = &mut f.buf[(x, y)];
            let mut needs_dim = false;
            match colors {
                None => needs_dim = true,
                Some((default_fg, default_bg)) => {
                    match cell.fg {
                        Color::Reset => {
                            cell.fg = blend(default_fg, default_bg, strength)
                        }
                        Color::Rgb(r, g, b) => {
                            cell.fg = blend((r, g, b), default_bg, strength)
                        }
                        _ => needs_dim = true,
                    }
                    match cell.bg {
                        Color::Reset => {}
                        Color::Rgb(r, g, b) => {
                            cell.bg = blend((r, g, b), default_bg, strength)
                        }
                        _ => needs_dim = true,
                    }
                }
            }
            if needs_dim && dim_zone {
                cell.modifier.insert(Modifier::DIM);
            }
        }
    }
}

/// Fades the cells at the left and right edges of `area` (as `left` and
/// `right` say) as [`apply_edge_fade`] does with those edges alone: a
/// table's pinned header, whose columns go on sideways as its rows' do.
/// Not through [`apply_edge_fade`]: called from a second place, that one is
/// no longer inlined where text is drawn, and every frame of text takes
/// longer (the `frame/compose_200x60` bench).
pub fn fade_sides(
    f: &mut Frame,
    area: Rect,
    left: bool,
    right: bool,
    colors: Option<(Rgb, Rgb)>,
) {
    let area = area.intersection(f.buf.area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let mut strength = 0.0f64;
            let mut dim_zone = false;
            for (on, dist) in
                [(left, x - area.x), (right, area.right() - 1 - x)]
            {
                if on {
                    if let Some(&s) = COL_FADE.get(usize::from(dist)) {
                        strength = strength.max(s);
                    }
                    dim_zone |= dist < DIM_COLUMNS;
                }
            }
            if strength > 0.0 {
                fade_cell(&mut f.buf[(x, y)], strength, dim_zone, colors);
            }
        }
    }
}

/// `cell` faded by `strength` toward the background, as [`apply_edge_fade`]
/// fades one; DIM in `dim_zone` when its colours can't be blended.
fn fade_cell(
    cell: &mut Cell,
    strength: f64,
    dim_zone: bool,
    colors: Option<(Rgb, Rgb)>,
) {
    let mut needs_dim = false;
    match colors {
        None => needs_dim = true,
        Some((default_fg, default_bg)) => {
            match cell.fg {
                Color::Reset => {
                    cell.fg = blend(default_fg, default_bg, strength)
                }
                Color::Rgb(r, g, b) => {
                    cell.fg = blend((r, g, b), default_bg, strength)
                }
                _ => needs_dim = true,
            }
            match cell.bg {
                Color::Reset => {}
                Color::Rgb(r, g, b) => {
                    cell.bg = blend((r, g, b), default_bg, strength)
                }
                _ => needs_dim = true,
            }
        }
    }
    if needs_dim && dim_zone {
        cell.modifier.insert(Modifier::DIM);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::test_support::*;

    use proptest::prelude::*;
    use ratatui_core::layout::Rect;
    use ratatui_core::style::Color;

    fn edges(top: bool, bottom: bool, left: bool, right: bool) -> Edges {
        Edges {
            top,
            bottom,
            left,
            right,
        }
    }

    proptest! {

        /// The sides alone fade as an area's left and right edges do, cell
        /// for cell, whatever the cells' colours.
        #[test]
        fn the_sides_fade_as_an_areas_side_edges_do(
            w in 0u16..14,
            h in 0u16..5,
            ax in 0u16..14,
            ay in 0u16..5,
            aw in 0u16..20,
            ah in 0u16..7,
            l: bool,
            r: bool,
            with_colors: bool,
            looks in
                prop::collection::vec((0u8..4, any::<(u8, u8, u8)>()), 1..9),
            fgc in any::<(u8, u8, u8)>(),
            bgc in any::<(u8, u8, u8)>(),
        ) {
            let mut f = frame_filled(w, h, 'x');
            for (i, cell) in f.buf.content.iter_mut().enumerate() {
                let (kind, (r, g, b)) = looks[i % looks.len()];
                let colour = match kind {
                    0 => Color::Reset,
                    1 => Color::Rgb(r, g, b),
                    2 => Color::Indexed(r),
                    _ => Color::Green,
                };
                (cell.fg, cell.bg) = (
                    colour,
                    if kind == 1 {
                        Color::Rgb(b, g, r)
                    } else {
                        Color::Reset
                    },
                );
            }
            let mut sides = f.clone();
            let area = Rect::new(ax, ay, aw, ah);
            let colors = with_colors.then_some((fgc, bgc));
            apply_edge_fade(&mut f, area, edges(false, false, l, r), colors);
            fade_sides(&mut sides, area, l, r, colors);
            prop_assert_eq!(sides.buf, f.buf);
        }

    }
}
