//! Colours: the semantic UI colour roles, the single place that maps a role
//! to a style, and the terminal's own default colours. Role colours come
//! from the terminal's 16-colour palette, so they follow the user's
//! terminal theme.

use ratatui_core::style::{Color, Modifier, Style};

/// A colour as red, green and blue.
pub type Rgb = (u8, u8, u8);

/// The terminal's default foreground and background, as far as it told
/// (OSC 10 and 11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TermColors {
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
}

impl TermColors {
    /// Takes in the terminal's reply to OSC `osc`: 10 tells the
    /// foreground, 11 the background.
    pub fn set(&mut self, osc: u16, rgb: Rgb) {
        if osc == 10 {
            self.fg = Some(rgb);
        } else {
            self.bg = Some(rgb);
        }
    }

    /// Both colours, once both are known.
    #[must_use]
    pub fn both(self) -> Option<(Rgb, Rgb)> {
        self.fg.zip(self.bg)
    }
}

/// What a piece of UI text means; every drawing site asks for its style by
/// role. Text in the default style has no role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Status rule, hint labels and `·`, the word "lines" or "rows",
    /// help/info border and footer, info labels, the line-number gutter.
    Secondary,
    /// The file name in the status row.
    FileName,
    /// The percentage in the status row.
    Percent,
    /// The percentage at the end of the document (`100%`).
    PercentAtEnd,
    /// `following`, in place of the percentage.
    Following,
    /// Key names in hints.
    HintKey,
    /// Messages about something that failed or found nothing.
    Error,
    /// Other one-shot messages.
    Notice,
    /// `Find: `, `Toggle option: -`.
    PromptLabel,
    /// The prompt's match count.
    MatchCount,
    /// The prompt's match count when it is zero.
    NoMatches,
    /// Help and info box titles.
    Title,
    /// Help group headings.
    Heading,
    /// Keys in the help list.
    HelpKey,
    /// The mark column: `⚑` and the mark's character.
    Mark,
    /// A link few found in the text, patched over the text's own look.
    Link,
    /// The lines of a table: the separators between its columns, the rule
    /// under its header and the rules between its rows.
    TableLines,
    /// What in a table holds no value: the `·` of an empty cell, and a cell
    /// holding a word for a missing value (`NULL`, `NA`).
    Missing,
}

impl Role {
    pub const fn style(self) -> Style {
        const BOLD: Modifier = Modifier::BOLD;
        let plain = Style::new();
        match self {
            Role::Secondary | Role::TableLines | Role::Missing => {
                plain.fg(Color::DarkGray)
            }
            Role::FileName => plain.add_modifier(BOLD),
            Role::Percent
            | Role::HintKey
            | Role::PromptLabel
            | Role::Title => plain.fg(Color::Cyan).add_modifier(BOLD),
            Role::PercentAtEnd => plain.fg(Color::Green).add_modifier(BOLD),
            Role::MatchCount => plain.fg(Color::Green),
            Role::Following | Role::Notice => plain.fg(Color::Yellow),
            Role::Error | Role::NoMatches => plain.fg(Color::Red),
            Role::Heading => plain.fg(Color::Yellow).add_modifier(BOLD),
            Role::HelpKey | Role::Mark => plain.fg(Color::Cyan),
            Role::Link => {
                plain.fg(Color::Blue).add_modifier(Modifier::UNDERLINED)
            }
        }
    }
}
