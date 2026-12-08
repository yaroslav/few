//! Syntax-theme styles as terminal styles.

use few_fmt_text::ansi::palette;
use ratatui_core::style::{Color, Modifier, Style};
use syntect::highlighting::{self as hl, FontStyle, Highlighter};
use syntect::parsing::Scope;

use crate::SyntaxTheme;

/// The terminal style for a syntax-theme style: its foreground colour and
/// font style. Syntax themes never paint the background.
///
/// Palette syntax themes such as `ansi` name a colour of the terminal's
/// palette as alpha 0 with the palette number in the red channel, and the
/// terminal's default colour as alpha 1; any other colour is truecolour.
#[must_use]
pub fn style_of(s: hl::Style) -> Style {
    let font = [
        (FontStyle::BOLD, Modifier::BOLD),
        (FontStyle::ITALIC, Modifier::ITALIC),
        (FontStyle::UNDERLINE, Modifier::UNDERLINED),
    ];
    let modifier = font
        .into_iter()
        .filter(|&(from, _)| s.font_style.contains(from))
        .fold(Modifier::empty(), |all, (_, to)| all | to);
    Style::new().fg(colour(s.foreground)).add_modifier(modifier)
}

fn colour(c: hl::Color) -> Color {
    match c.a {
        0 => palette(c.r),
        1 => Color::Reset,
        _ => Color::Rgb(c.r, c.g, c.b),
    }
}

impl SyntaxTheme<'_> {
    /// The colour the syntax theme gives tokens of `scope`
    /// (`constant.numeric`, say), as a terminal colour: from its rules for
    /// that scope or a scope it falls under (`constant`), the most specific
    /// winning; `None` when no rule colours it.
    #[must_use]
    pub fn colour_of(&self, scope: &str) -> Option<Color> {
        let scope = Scope::new(scope).ok()?;
        let style =
            Highlighter::new(self.theme()).style_mod_for_stack(&[scope]);
        style.foreground.map(colour)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use syntect::easy::HighlightLines;

    use super::*;
    use crate::SyntaxAssets;

    static ASSETS: LazyLock<SyntaxAssets> = LazyLock::new(SyntaxAssets::load);

    const SAMPLE: &str = "fn main() {\n    /* note */ let n = 42;\n}\n";

    /// `source` highlighted as Rust in `theme`: (text, terminal style)
    /// pieces.
    fn highlight(theme: &str, source: &str) -> Vec<(String, Style)> {
        let rust = ASSETS.language("Rust").unwrap();
        let theme = ASSETS.syntax_theme(theme).unwrap();
        let mut lines = HighlightLines::new(rust.syntax(), theme.theme());
        source
            .split_inclusive('\n')
            .flat_map(|line| {
                lines.highlight_line(line, &ASSETS.syntaxes).unwrap()
            })
            .map(|(style, text)| (text.to_owned(), style_of(style)))
            .collect()
    }

    /// The foreground of the piece whose text is `token`.
    fn fg(pieces: &[(String, Style)], token: &str) -> Option<Color> {
        let piece = pieces.iter().find(|(text, _)| text == token);
        let (_, style) =
            piece.unwrap_or_else(|| panic!("no {token:?} in {pieces:?}"));
        style.fg
    }

    #[test]
    fn themes_give_palette_colours_or_rgb_and_never_a_background() {
        let pieces = highlight("ansi", SAMPLE);
        for (text, style) in &pieces {
            assert!(
                !matches!(
                    style.fg,
                    None | Some(Color::Rgb(..) | Color::Indexed(_))
                ),
                "{text:?} is {:?}, not one of the 16 palette colours or the \
                 default",
                style.fg
            );
        }
        // The theme's palette numbers: keywords 5, function names 4, comments
        // 2, numbers 3; everything else in the terminal's default colour.
        assert_eq!(fg(&pieces, "fn"), Some(Color::Magenta));
        assert_eq!(fg(&pieces, "main"), Some(Color::Blue));
        assert_eq!(fg(&pieces, "/*"), Some(Color::Green));
        assert_eq!(fg(&pieces, "42"), Some(Color::Yellow));
        assert_eq!(fg(&pieces, "("), Some(Color::Reset));

        let truecolour = highlight("Monokai Extended", SAMPLE);
        // Monokai Extended's numbers are #be84ff.
        assert_eq!(fg(&truecolour, "42"), Some(Color::Rgb(0xbe, 0x84, 0xff)));
        for (text, style) in pieces.iter().chain(&truecolour) {
            assert_eq!(style.bg, None, "{text:?} paints the background");
        }
    }

    #[test]
    fn a_theme_tells_the_colour_it_gives_a_kind_of_token() {
        let colour = |theme: &str, scope: &str| {
            ASSETS.syntax_theme(theme).unwrap().colour_of(scope)
        };
        // `ansi` gives numbers palette colour 3, and constants too by its
        // rule for `constant`.
        assert_eq!(colour("ansi", "constant.numeric"), Some(Color::Yellow));
        assert_eq!(colour("ansi", "constant.language"), Some(Color::Yellow));
        // Solarized's numbers are its violet, its language constants its
        // yellow.
        assert_eq!(
            colour("Solarized (dark)", "constant.numeric"),
            Some(Color::Rgb(0x6c, 0x71, 0xc4))
        );
        assert_eq!(
            colour("Solarized (dark)", "constant.language"),
            Some(Color::Rgb(0xb5, 0x89, 0x00))
        );
        // A kind no rule colours has none.
        assert_eq!(colour("ansi", "nothing.at.all"), None);
    }
}
