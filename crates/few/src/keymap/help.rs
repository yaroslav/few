//! Help screen content generated from a [`Keymap`].

use few_doc::cell_width;
use few_term::{KeyCode, KeyEvent};

use super::presets::{idle_in_a_comic, in_a_comic, in_a_page, in_a_table};
use super::{Action, Binding, HelpGroup, KeySpec, Keymap};

/// Readable name for one key, e.g. `Ctrl+N`, `Shift+Space`, `↓`.
pub(super) fn format_key(k: &KeyEvent) -> String {
    let base = match k.code {
        KeyCode::Char(' ') => "Space".to_owned(),
        KeyCode::Char(c) if k.mods.ctrl => c.to_uppercase().to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".to_owned(),
        KeyCode::Tab => "Tab".to_owned(),
        KeyCode::Backspace => "Backspace".to_owned(),
        KeyCode::Esc => "Esc".to_owned(),
        KeyCode::Up => "\u{2191}".to_owned(),
        KeyCode::Down => "\u{2193}".to_owned(),
        KeyCode::Left => "\u{2190}".to_owned(),
        KeyCode::Right => "\u{2192}".to_owned(),
        KeyCode::Home => "Home".to_owned(),
        KeyCode::End => "End".to_owned(),
        KeyCode::PageUp => "PgUp".to_owned(),
        KeyCode::PageDown => "PgDn".to_owned(),
        KeyCode::Insert => "Insert".to_owned(),
        KeyCode::Delete => "Delete".to_owned(),
        KeyCode::F(n) => format!("F{n}"),
    };
    let mut out = String::new();
    if k.mods.ctrl {
        out.push_str("Ctrl+");
    }
    if k.mods.alt {
        out.push_str("Alt+");
    }
    // A shifted printable char already carries its shift in the glyph.
    if k.mods.shift && !matches!(k.code, KeyCode::Char(c) if c != ' ') {
        out.push_str("Shift+");
    }
    out.push_str(&base);
    out
}

fn format_spec(s: &KeySpec) -> String {
    match s {
        KeySpec::Key(k) => format_key(k),
        KeySpec::AnyChar => "<char>".to_owned(),
        KeySpec::LineNumber => "<n>".to_owned(),
    }
}

/// One action on the help screen: its keys and what it does.
#[derive(Clone, Debug)]
pub struct HelpEntry {
    /// The action its keys do: tests compare the presets by it.
    #[cfg(test)]
    pub action: Action,
    /// The section it is listed under.
    pub group: HelpGroup,
    /// Every key or sequence bound to the action, `, `-separated.
    pub keys: String,
    /// What the action does.
    pub desc: &'static str,
}

/// The help screen's text: its entries in screen order, and the size of what
/// they draw.
#[derive(Clone, Debug, Default)]
pub struct HelpText {
    entries: Vec<HelpEntry>,
    /// Every row drawn: entries, headings and the blank rows between groups.
    rows: usize,
    /// The widest keys of any entry, in columns.
    key_width: usize,
}

/// One row of the help screen as drawn.
#[derive(Clone, Copy, Debug)]
pub enum HelpRow<'a> {
    /// A group's heading, above its entries.
    Heading(HelpGroup),
    /// The blank row between two groups.
    Blank,
    /// An action's keys and what it does.
    Entry(&'a HelpEntry),
}

/// What a help screen is for: which keys it lists, and what it says they
/// do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HelpFor {
    /// A file shown two ways: the key that shows the other is listed.
    pub two_views: bool,
    /// A table: the sideways keys move by whole columns, and `w` wraps cells.
    pub table: bool,
    /// A page's preview: the sideways keys move its tables by whole columns,
    /// and `w` shows them at their widest or fitted.
    pub page: bool,
    /// A web page's full preview or its article: the key that shows the other
    /// is listed.
    pub article: bool,
    /// A document with headings: the keys that move between them and show its
    /// contents are listed.
    pub headings: bool,
    /// A book of parts (an EPUB, an FB2): held as it was read, so nothing to
    /// edit or to follow as it grows; those keys are left out.
    pub book: bool,
    /// A comic: as a book, nothing to edit or to follow, and no text to find,
    /// wrap or number; its page keys turn the spread, and the key that reads
    /// its pages the other way is listed.
    pub comic: bool,
}

impl HelpText {
    /// One entry per action, grouped in screen order. Keys of bindings that
    /// share an action are merged into one `, `-separated string; keys of a
    /// sequence are concatenated (`ZZ`, `:n`). The key that shows a file's
    /// other view is listed for a file that has two only, the keys of
    /// headings for a document with headings only, those that edit and follow
    /// the file for anything but a book, and in a table an action says what
    /// it does there.
    #[must_use]
    pub fn new(km: &Keymap, shown: HelpFor) -> HelpText {
        let moves = [
            Action::NextHeading,
            Action::PreviousHeading,
            Action::Contents,
        ];
        let listed = |b: &&Binding| {
            (shown.two_views || b.action != Action::SwitchView)
                && (shown.article || b.action != Action::ArticleView)
                && (shown.comic || b.action != Action::FlipReading)
                && !(shown.comic && idle_in_a_comic(b.action))
                && (shown.headings || !moves.contains(&b.action))
                && !((shown.book || shown.comic)
                    && matches!(b.action, Action::Edit | Action::Follow))
        };
        let mut entries = Vec::new();
        for group in HelpGroup::ALL {
            let mut seen: Vec<Action> = Vec::new();
            for b in km
                .bindings
                .iter()
                .filter(|b| b.group == group)
                .filter(listed)
            {
                if seen.contains(&b.action) {
                    continue;
                }
                seen.push(b.action);
                let keys = km
                    .bindings
                    .iter()
                    .filter(|x| x.action == b.action)
                    .map(|x| {
                        x.keys.iter().map(format_spec).collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let desc = (shown.table.then(|| in_a_table(b.action)))
                    .flatten()
                    .or_else(|| {
                        shown.comic.then(|| in_a_comic(b.action)).flatten()
                    })
                    .or_else(|| {
                        shown.page.then(|| in_a_page(b.action)).flatten()
                    })
                    .unwrap_or(b.desc);
                entries.push(HelpEntry {
                    #[cfg(test)]
                    action: b.action,
                    group,
                    keys,
                    desc,
                });
            }
        }
        entries.into_iter().collect()
    }

    /// Every row as drawn: a heading per group, a blank row between groups.
    pub fn rows(&self) -> impl Iterator<Item = HelpRow<'_>> + '_ {
        let mut group = None;
        self.entries.iter().flat_map(move |e| {
            let starts_group = group != Some(e.group);
            let blank =
                (starts_group && group.is_some()).then_some(HelpRow::Blank);
            let heading = starts_group.then_some(HelpRow::Heading(e.group));
            group = Some(e.group);
            blank.into_iter().chain(heading).chain([HelpRow::Entry(e)])
        })
    }

    /// How many rows [`HelpText::rows`] yields.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.rows
    }

    /// The widest keys of any entry, in columns.
    #[must_use]
    pub fn key_width(&self) -> usize {
        self.key_width
    }
}

impl FromIterator<HelpEntry> for HelpText {
    /// The entries in the order given; consecutive entries of one group
    /// share a heading.
    fn from_iter<I: IntoIterator<Item = HelpEntry>>(entries: I) -> HelpText {
        let entries: Vec<HelpEntry> = entries.into_iter().collect();
        let key_width = entries
            .iter()
            .map(|e| cell_width(&e.keys))
            .max()
            .unwrap_or(0);
        let mut help = HelpText {
            entries,
            rows: 0,
            key_width,
        };
        help.rows = help.rows().count();
        help
    }
}
