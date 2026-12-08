//! Keymaps as data tables, a key-sequence resolver and generated help.
//!
//! Key sequences are matched against a [`Keymap`] by a [`Resolver`] that
//! accumulates a leading numeric count. The help screen is generated from the
//! same tables ([`HelpText`]), so it can never drift from the real bindings.

mod help;
mod presets;

// Tests build help text from entries of their own.
pub use help::{HelpFor, HelpRow, HelpText};

use few_opts::Preset;
use few_term::{KeyCode, KeyEvent};

use crate::app::View;
use crate::ui::{KEYS_END, hint_items};

/// What a resolved key sequence asks the pager to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    LineDown,
    LineUp,
    PageDown,
    PageUp,
    HalfDown,
    HalfUp,
    Top,
    Bottom,
    GotoLine,
    GotoPercent,
    /// `:` and a digit or `$` (the `arg`): the line prompt, holding it.
    LinePrompt,
    Left,
    Right,
    Find,
    FindBackward,
    FindNext,
    FindPrev,
    ClearHighlight,
    ToggleWrap,
    ToggleLineNumbers,
    OptionPrompt,
    SetMark,
    GotoMark,
    PrevPosition,
    NextFile,
    PrevFile,
    /// The file's other view: its source, or its preview (an SVG's
    /// picture, a CSV or TSV file's table).
    SwitchView,
    /// A web page's article alone, or the full page again.
    ArticleView,
    /// The next heading of a document with headings (with a count: the nth).
    NextHeading,
    /// The previous heading of a document with headings (with a count: the
    /// nth).
    PreviousHeading,
    /// A document's contents: its headings, to pick one to go to.
    Contents,
    Follow,
    Redraw,
    Reload,
    /// Open the file shown in the editor, at the line being read.
    Edit,
    Info,
    Help,
    Quit,
    CtrlC,
    Esc,
    Suspend,
    /// In a picture: the next size up.
    ZoomIn,
    /// In a picture: the next size down.
    ZoomOut,
    /// In a picture: back to the size it opened at.
    ZoomReset,
    /// In a comic: its pages read the other way, right to left or left to
    /// right.
    FlipReading,
}

impl Action {
    /// Whether the action reads or records the position, so a running glide
    /// must end first.
    #[must_use]
    pub const fn reads_position(self) -> bool {
        matches!(
            self,
            Action::SetMark
                | Action::GotoMark
                | Action::PrevPosition
                | Action::GotoPercent
                | Action::Find
                | Action::FindBackward
                | Action::FindNext
                | Action::FindPrev
                | Action::NextFile
                | Action::PrevFile
                | Action::SwitchView
                | Action::ArticleView
                | Action::NextHeading
                | Action::PreviousHeading
                | Action::Contents
                | Action::Info
                | Action::Follow
                | Action::Edit
                | Action::ZoomIn
                | Action::ZoomOut
                | Action::ZoomReset
        )
    }
}

/// Section of the help screen a binding is listed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HelpGroup {
    Moving,
    Finding,
    View,
    /// The keys that act on pictures alone.
    Pictures,
    Files,
    Quitting,
}

impl HelpGroup {
    /// Every group, in the order the help screen lists them.
    pub const ALL: [HelpGroup; 6] = [
        HelpGroup::Moving,
        HelpGroup::Finding,
        HelpGroup::View,
        HelpGroup::Pictures,
        HelpGroup::Files,
        HelpGroup::Quitting,
    ];

    /// The group's heading on the help screen.
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            HelpGroup::Moving => "Moving",
            HelpGroup::Finding => "Finding",
            HelpGroup::View => "View",
            HelpGroup::Pictures => "Pictures",
            HelpGroup::Files => "Files",
            HelpGroup::Quitting => "Quitting",
        }
    }
}

/// One element of a key sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySpec {
    /// Exactly this key.
    Key(KeyEvent),
    /// Any character key without ctrl/alt; captured as the action's `arg`.
    AnyChar,
    /// A digit or `$` (the last line) without ctrl/alt, the start of a line
    /// number; captured as the action's `arg`.
    LineNumber,
}

impl KeySpec {
    /// Whether the spec stands for a set of keys (and captures the one typed)
    /// rather than one key.
    const fn is_wildcard(&self) -> bool {
        !matches!(self, KeySpec::Key(_))
    }
}

/// Where a binding counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// In every document.
    Everywhere,
    /// In a picture only, where it wins over a binding of the same keys
    /// that counts everywhere.
    Pictures,
}

/// A key sequence bound to an action, with its help metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub keys: Vec<KeySpec>,
    pub action: Action,
    pub group: HelpGroup,
    pub desc: &'static str,
    pub scope: Scope,
}

impl Binding {
    /// Whether the binding counts in a picture (`picture`), or elsewhere.
    fn counts(&self, picture: bool) -> bool {
        picture || self.scope == Scope::Everywhere
    }

    /// Whether it is a picture's binding of one key, `k`.
    fn is_pictures_key(&self, k: &KeyEvent) -> bool {
        self.scope == Scope::Pictures && self.keys == [KeySpec::Key(*k)]
    }
}

/// What the keys line gives the keys for: what is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeysFor {
    /// Something still opening beside the viewer (a PDF, a page, a book), or
    /// that couldn't be opened there: help and quit alone, as nothing else
    /// works.
    Opening,
    /// Text, or a file's source: `edit` for a file on disk, which the
    /// editor opens; `preview` for a source shown beside its preview (an
    /// SVG's picture, a table).
    Text { edit: bool, preview: bool },
    /// A table; `text` when its text is beside it.
    Table { text: bool },
    /// A picture; `source` when its source is beside it (an SVG's).
    Picture { source: bool },
    /// A document's pages (a PDF's); `text` when the text read from them
    /// is beside them, `find` unless they are known to have no text,
    /// `reading` when they read side by side either way (a comic's).
    Pages {
        text: bool,
        find: bool,
        reading: bool,
    },
    /// The text of a book (read from a PDF's pages); `pages` when its pages
    /// are beside it, `cover` when it opens with a cover drawn.
    BookText { pages: bool, cover: bool },
    /// A page's preview (an HTML page's, a markdown file's); `source` when
    /// its source is beside it, `article` when its article can be shown alone
    /// (a web page's).
    Page { source: bool, article: bool },
    /// A web page's article; `source` when its source is beside it.
    Article { source: bool },
}

impl KeysFor {
    /// How many there are: [`KeysFor::index`] gives each its own place
    /// below it.
    const COUNT: usize = 27;

    /// Everything the keys line gives keys for, each once: a keymap makes
    /// the line of each up front.
    pub const ALL: [KeysFor; KeysFor::COUNT] = [
        KeysFor::Opening,
        KeysFor::Text {
            edit: false,
            preview: false,
        },
        KeysFor::Text {
            edit: true,
            preview: false,
        },
        KeysFor::Text {
            edit: false,
            preview: true,
        },
        KeysFor::Text {
            edit: true,
            preview: true,
        },
        KeysFor::Table { text: false },
        KeysFor::Table { text: true },
        KeysFor::Picture { source: false },
        KeysFor::Picture { source: true },
        KeysFor::Pages {
            text: false,
            find: false,
            reading: false,
        },
        KeysFor::Pages {
            text: true,
            find: false,
            reading: false,
        },
        KeysFor::Pages {
            text: false,
            find: true,
            reading: false,
        },
        KeysFor::Pages {
            text: true,
            find: true,
            reading: false,
        },
        KeysFor::Pages {
            text: false,
            find: false,
            reading: true,
        },
        KeysFor::Pages {
            text: true,
            find: false,
            reading: true,
        },
        KeysFor::Pages {
            text: false,
            find: true,
            reading: true,
        },
        KeysFor::Pages {
            text: true,
            find: true,
            reading: true,
        },
        KeysFor::BookText {
            pages: false,
            cover: false,
        },
        KeysFor::BookText {
            pages: true,
            cover: false,
        },
        KeysFor::BookText {
            pages: false,
            cover: true,
        },
        KeysFor::BookText {
            pages: true,
            cover: true,
        },
        KeysFor::Page {
            source: false,
            article: false,
        },
        KeysFor::Page {
            source: true,
            article: false,
        },
        KeysFor::Page {
            source: false,
            article: true,
        },
        KeysFor::Page {
            source: true,
            article: true,
        },
        KeysFor::Article { source: false },
        KeysFor::Article { source: true },
    ];

    /// Where its keys line is kept: a place of its own below
    /// [`KeysFor::COUNT`]. The match is exhaustive, so a new kind of view
    /// has no line until it is given a place here (and listed in
    /// [`KeysFor::ALL`]).
    const fn index(self) -> usize {
        const fn bit(on: bool) -> usize {
            if on { 1 } else { 0 }
        }
        match self {
            KeysFor::Opening => 0,
            KeysFor::Text { edit, preview } => {
                1 + bit(edit) + 2 * bit(preview)
            }
            KeysFor::Table { text } => 5 + bit(text),
            KeysFor::Picture { source } => 7 + bit(source),
            KeysFor::Pages {
                text,
                find,
                reading,
            } => 9 + bit(text) + 2 * bit(find) + 4 * bit(reading),
            KeysFor::BookText { pages, cover } => {
                17 + bit(pages) + 2 * bit(cover)
            }
            KeysFor::Page { source, article } => {
                21 + bit(source) + 2 * bit(article)
            }
            KeysFor::Article { source } => 25 + bit(source),
        }
    }

    /// The commands the line names, the most useful first: the actions
    /// and what each does there. Help and quit come after them.
    fn commands(self) -> Vec<(Action, &'static str)> {
        use Action::{
            ArticleView, Edit, Find, FlipReading, SwitchView, ToggleWrap,
            ZoomIn, ZoomOut,
        };
        let mut commands = Vec::new();
        let mut put = |shown: bool, action, what| {
            if shown {
                commands.push((action, what));
            }
        };
        match self {
            KeysFor::Opening => {}
            KeysFor::Text { edit, preview } => {
                put(true, Find, "find");
                put(edit, Edit, "edit");
                put(true, ToggleWrap, "wrap");
                put(preview, SwitchView, "preview");
            }
            KeysFor::Table { text } => {
                put(true, Find, "find");
                put(true, ToggleWrap, "wrap cells");
                put(text, SwitchView, "text");
            }
            KeysFor::Picture { source } => {
                put(true, ZoomIn, "zoom in");
                put(true, ZoomOut, "zoom out");
                put(source, SwitchView, "source");
            }
            KeysFor::Pages {
                text,
                find,
                reading,
            } => {
                put(true, ZoomIn, "zoom in");
                put(true, ZoomOut, "zoom out");
                put(text, SwitchView, "text");
                put(find, Find, "find");
                put(reading, FlipReading, "direction");
            }
            KeysFor::BookText { pages, cover } => {
                put(true, Find, "find");
                put(cover, ZoomIn, "zoom in");
                put(cover, ZoomOut, "zoom out");
                put(pages, ToggleWrap, "wrap");
                put(pages, SwitchView, "pages");
            }
            KeysFor::Page { source, article } => {
                put(true, Find, "find");
                put(source, SwitchView, "source");
                put(article, ArticleView, "article");
                put(true, ToggleWrap, "widest");
            }
            KeysFor::Article { source } => {
                put(true, Find, "find");
                put(source, SwitchView, "source");
                put(true, ArticleView, "full page");
            }
        }
        commands
    }

    /// The command it needs few, which gives way before the keys of its
    /// headings where it has any: wrapping (a web page's tables at their
    /// widest), or a document of pages' or a book's cover's zooming out (back
    /// to the fit is `0`).
    fn needed_least(self) -> Option<Action> {
        match self {
            // A comic's line fits whole: nothing gives way.
            KeysFor::Opening
            | KeysFor::Article { .. }
            | KeysFor::Pages { reading: true, .. } => None,
            KeysFor::Text { .. }
            | KeysFor::Table { .. }
            | KeysFor::BookText { pages: true, .. }
            | KeysFor::Page { .. } => Some(Action::ToggleWrap),
            KeysFor::Picture { .. }
            | KeysFor::Pages { .. }
            | KeysFor::BookText { cover: true, .. } => Some(Action::ZoomOut),
            KeysFor::BookText { .. } => None,
        }
    }

    /// Whether the keys that act on pictures alone count there: in a picture,
    /// a document's pages, and a book whose cover shows as a picture.
    fn in_pictures(self) -> bool {
        matches!(
            self,
            KeysFor::Picture { .. }
                | KeysFor::Pages { .. }
                | KeysFor::BookText { cover: true, .. }
        )
    }
}

/// A preset's complete binding table.
#[derive(Clone, Debug)]
pub struct Keymap {
    preset: Preset,
    bindings: Vec<Binding>,
    /// Whether Ctrl+C quits when there is nothing to cancel.
    ctrl_c_quits: bool,
    /// The keys line of each [`KeysFor`], at its [`KeysFor::index`]: without
    /// the keys that move between headings, then with them.
    keys_lines: Vec<[String; 2]>,
}

impl Keymap {
    /// The binding table for `p`. Ctrl+C, with nothing to cancel, quits the
    /// default preset; the less preset only with `quit_on_intr` (`-K`).
    pub fn for_preset(p: Preset, quit_on_intr: bool) -> Keymap {
        let ctrl_c_quits = p == Preset::Default || quit_on_intr;
        let mut km = Keymap {
            preset: p,
            bindings: presets::bindings(p, ctrl_c_quits),
            ctrl_c_quits,
            keys_lines: Vec::new(),
        };
        let mut lines = vec![[String::new(), String::new()]; KeysFor::COUNT];
        for shows in KeysFor::ALL {
            lines[shows.index()] = [false, true]
                .map(|headings| km.make_keys_line(shows, headings));
        }
        km.keys_lines = lines;
        km
    }

    /// The keys line for what `shows`: each command's key and what it does
    /// (`/ find`), where it has `headings` the keys that go back and on
    /// between them and list them (`[ ] c headings`) before the command it
    /// needs few, which gives way first, then help and quit, `·` between
    /// them. A command with no key of its own here is left out.
    fn make_keys_line(&self, shows: KeysFor, headings: bool) -> String {
        let mut commands = shows.commands();
        if headings {
            let least = (shows.needed_least())
                .and_then(|least| {
                    commands.iter().position(|(action, _)| *action == least)
                })
                .map(|at| commands.remove(at));
            commands.push((Action::Contents, "headings"));
            commands.extend(least);
        }
        let help_and_quit = [(Action::Help, "help"), (Action::Quit, "quit")];
        let picture = shows.in_pictures();
        let key =
            |action| self.key_for(action, picture).map(help::format_key);
        let items: Vec<String> = (commands.into_iter())
            .chain(help_and_quit)
            .filter_map(|(action, what)| {
                if (action, what) == (Action::Contents, "headings") {
                    let back = key(Action::PreviousHeading)?;
                    let on = key(Action::NextHeading)?;
                    return Some(format!(
                        "{back} {on} {}{KEYS_END}{what}",
                        key(action)?
                    ));
                }
                Some(format!("{}{KEYS_END}{what}", key(action)?))
            })
            .collect();
        items.join(" \u{b7} ")
    }

    /// The key that does `action` (in a picture: `picture`): the first of
    /// its bindings that is one key, unless a picture's own binding takes
    /// that key there.
    fn key_for(&self, action: Action, picture: bool) -> Option<&KeyEvent> {
        let taken = |k: &KeyEvent| {
            picture
                && (self.bindings.iter())
                    .any(|b| b.action != action && b.is_pictures_key(k))
        };
        (self.bindings.iter())
            .filter(|b| b.action == action && b.counts(picture))
            .find_map(|b| match b.keys.as_slice() {
                [KeySpec::Key(k)] if !taken(k) => Some(k),
                _ => None,
            })
    }

    /// The keys line's keys for what `shows`, the most useful first (where it
    /// has `headings`, the keys that move between them and list them, `[ ] c
    /// headings`, before the command needed few), then help, then quit: `/
    /// find · e edit · w wrap · ? help · q quit`. Each is the key that does
    /// it in this keymap, so the less preset's are its own (`v edit`, `h
    /// help`); a command without a key of its own here (less has none for
    /// wrapping) is left out.
    #[must_use]
    pub fn keys_line(&self, shows: KeysFor, headings: bool) -> &str {
        &self.keys_lines[shows.index()][usize::from(headings)]
    }

    /// Short key hints at the right of the status row, for a bottom of one
    /// row (without the keys line, see [`Keymap::keys_line`]): the commands
    /// that fit what is shown, then help, then quit, always the last two.
    /// In a picture, which has nothing to find, the zoom keys; in a file
    /// with another view (`other`: an SVG's source beside its picture, a
    /// table's text beside the table, the preview beside either source),
    /// the key that shows it; in a web page (`article`: `Some(false)` for
    /// the full page, `Some(true)` for its article), the key that shows the
    /// other of the two.
    pub fn hints(
        &self,
        picture: bool,
        other: Option<View>,
        article: Option<bool>,
    ) -> &'static str {
        match (self.preset, article) {
            (Preset::Default, Some(false)) => {
                return hint_items!(
                    "/" => "find", "v" => "source", "a" => "article",
                    "?" => "help", "q" => "quit"
                );
            }
            (Preset::Default, Some(true)) => {
                return hint_items!(
                    "/" => "find", "v" => "source", "a" => "full page",
                    "?" => "help", "q" => "quit"
                );
            }
            (Preset::Less, Some(false)) => {
                return hint_items!(
                    "s" => "source", "a" => "article", "h" => "help",
                    "q" => "quit"
                );
            }
            (Preset::Less, Some(true)) => {
                return hint_items!(
                    "s" => "source", "a" => "full page", "h" => "help",
                    "q" => "quit"
                );
            }
            (_, None) => {}
        }
        match (self.preset, picture, other) {
            (Preset::Default, true, Some(View::Source)) => {
                hint_items!(
                    "+/-" => "zoom", "v" => "source", "?" => "help",
                    "q" => "quit"
                )
            }
            (Preset::Default, false, Some(View::Source)) => {
                hint_items!(
                    "/" => "find", "v" => "source", "?" => "help",
                    "q" => "quit"
                )
            }
            (Preset::Default, false, Some(View::Preview)) => {
                hint_items!(
                    "/" => "find", "v" => "preview", "?" => "help",
                    "q" => "quit"
                )
            }
            (Preset::Less, true, Some(View::Source)) => {
                hint_items!(
                    "+/-" => "zoom", "s" => "source", "h" => "help",
                    "q" => "quit"
                )
            }
            (Preset::Less, false, Some(View::Source)) => {
                hint_items!("s" => "source", "h" => "help", "q" => "quit")
            }
            (Preset::Less, false, Some(View::Preview)) => {
                hint_items!("s" => "preview", "h" => "help", "q" => "quit")
            }
            (Preset::Default, false, _) => {
                hint_items!("/" => "find", "?" => "help", "q" => "quit")
            }
            (Preset::Default, true, _) => {
                hint_items!("+/-" => "zoom", "?" => "help", "q" => "quit")
            }
            (Preset::Less, false, _) => {
                hint_items!("h" => "help", "q" => "quit")
            }
            (Preset::Less, true, _) => {
                hint_items!("+/-" => "zoom", "h" => "help", "q" => "quit")
            }
        }
    }

    /// Whether Ctrl+C quits when there is nothing to cancel.
    #[must_use]
    pub fn ctrl_c_quits(&self) -> bool {
        self.ctrl_c_quits
    }
}

/// Result of feeding one key to a [`Resolver`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolved {
    Action {
        action: Action,
        count: Option<u64>,
        arg: Option<char>,
    },
    /// The keys so far are a strict prefix of some binding (or a bare count).
    Pending,
    /// The keys match nothing; the resolver has reset.
    Unbound,
}

/// Accumulates a count and a partial key sequence between key presses.
#[derive(Debug, Default)]
pub struct Resolver {
    count: Option<u64>,
    pending: Vec<KeyEvent>,
}

fn spec_matches(spec: &KeySpec, k: &KeyEvent) -> bool {
    let typed = !k.mods.ctrl && !k.mods.alt;
    match spec {
        KeySpec::Key(want) => want == k,
        KeySpec::AnyChar => matches!(k.code, KeyCode::Char(_)) && typed,
        KeySpec::LineNumber => {
            matches!(k.code, KeyCode::Char('0'..='9' | '$')) && typed
        }
    }
}

fn seq_matches(keys: &[KeySpec], seq: &[KeyEvent]) -> bool {
    keys.iter().zip(seq).all(|(s, k)| spec_matches(s, k))
}

fn wildcard_count(keys: &[KeySpec]) -> usize {
    keys.iter().filter(|s| s.is_wildcard()).count()
}

impl Resolver {
    fn reset(&mut self) {
        self.count = None;
        self.pending.clear();
    }

    /// Feed one key; returns what it completes, or whether more is needed.
    /// In a picture (`picture`) the bindings for pictures count too, over
    /// any of the same keys, and one key bound there alone resolves before
    /// it could start a count: a lone `0` is a picture's key, a `0` after
    /// a digit is a digit.
    pub fn feed(
        &mut self,
        km: &Keymap,
        k: KeyEvent,
        picture: bool,
    ) -> Resolved {
        let is_plain = k.mods == few_term::Mods::default();
        let busy = self.count.is_some() || !self.pending.is_empty();

        if busy && k == KeyEvent::ctrl('c') {
            // Ctrl+C always works, even mid-sequence.
            self.reset();
            return Resolved::Action {
                action: Action::CtrlC,
                count: None,
                arg: None,
            };
        }
        if busy && is_plain && k.code == KeyCode::Esc {
            self.reset();
            return Resolved::Unbound;
        }
        if picture
            && !busy
            && let Some(b) =
                km.bindings.iter().find(|b| b.is_pictures_key(&k))
        {
            return Resolved::Action {
                action: b.action,
                count: None,
                arg: None,
            };
        }
        if self.pending.is_empty()
            && is_plain
            && let KeyCode::Char(ch) = k.code
            && let Some(d) = ch.to_digit(10)
        {
            let n = self.count.unwrap_or(0);
            self.count =
                Some(n.saturating_mul(10).saturating_add(u64::from(d)));
            return Resolved::Pending;
        }

        self.pending.push(k);
        let len = self.pending.len();
        // Most specific exact match wins (`' '` beats `' <char>`), and a
        // picture's own over the same keys elsewhere.
        let exact = km
            .bindings
            .iter()
            .filter(|b| {
                b.counts(picture)
                    && b.keys.len() == len
                    && seq_matches(&b.keys, &self.pending)
            })
            .min_by_key(|b| {
                (wildcard_count(&b.keys), b.scope == Scope::Everywhere)
            });
        if let Some(b) = exact {
            let arg = b.keys.iter().zip(&self.pending).find_map(|(s, k)| {
                match k.code {
                    KeyCode::Char(ch) if s.is_wildcard() => Some(ch),
                    _ => None,
                }
            });
            let mut action = b.action;
            let count = self.count;
            let goto_line_key = len == 1
                && is_plain
                && matches!(k.code, KeyCode::Char('g' | 'G'));
            if matches!(action, Action::Top | Action::Bottom)
                && count.is_some()
                && goto_line_key
            {
                action = Action::GotoLine;
            }
            self.reset();
            if action == Action::GotoPercent && count.is_none() {
                return Resolved::Unbound;
            }
            return Resolved::Action { action, count, arg };
        }
        if km.bindings.iter().any(|b| {
            b.counts(picture)
                && b.keys.len() > len
                && seq_matches(&b.keys, &self.pending)
        }) {
            return Resolved::Pending;
        }
        self.reset();
        Resolved::Unbound
    }
}

#[cfg(test)]
mod tests;
