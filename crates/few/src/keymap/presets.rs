//! Preset binding tables (data, not logic).

use few_opts::Preset;
use few_term::{KeyCode, KeyEvent, Mods};

use super::{Action, Binding, HelpGroup, KeySpec, Scope};

/// Help group and description for an action; the single source for both
/// presets so one action always reads the same way (except Ctrl+C where it
/// does not quit, see [`bindings`]).
fn meta(action: Action) -> (HelpGroup, &'static str) {
    use Action::*;
    use HelpGroup::*;
    match action {
        LineDown => (Moving, "Scroll one line down"),
        LineUp => (Moving, "Scroll one line up"),
        PageDown => (Moving, "Scroll one page down"),
        PageUp => (Moving, "Scroll one page up"),
        HalfDown => (Moving, "Scroll half a screen down"),
        HalfUp => (Moving, "Scroll half a screen up"),
        Top => (Moving, "Go to the top (<n>g: line n)"),
        Bottom => (Moving, "Go to the bottom (<n>G: line n)"),
        GotoLine => (Moving, "Go to line n"),
        GotoPercent => (Moving, "Go to <n>% of the file"),
        LinePrompt => (Moving, "Go to line n ($: the last line)"),
        Left => (Moving, "Scroll left"),
        Right => (Moving, "Scroll right"),
        SetMark => (Moving, "Set a mark (flagged with ⚑)"),
        GotoMark => (Moving, "Jump to a mark"),
        PrevPosition => (Moving, "Jump back to the previous position"),
        Find => (Finding, "Search forward"),
        FindBackward => (Finding, "Search backward"),
        FindNext => (Finding, "Next match"),
        FindPrev => (Finding, "Previous match"),
        ClearHighlight => (Finding, "Clear the search highlight"),
        ToggleWrap => (View, "Toggle line wrapping"),
        ToggleLineNumbers => (View, "Toggle line numbers"),
        NextHeading => (View, "Go to the next heading"),
        PreviousHeading => (View, "Go to the previous heading"),
        Contents => (View, "Show the headings, to pick one"),
        OptionPrompt => (View, "Change an option"),
        Follow => (View, "Follow the file as it grows"),
        Redraw => (View, "Redraw the screen"),
        Info => (View, "Show file information"),
        Help => (View, "Show this help"),
        NextFile => (Files, "Go to the next file"),
        PrevFile => (Files, "Go to the previous file"),
        SwitchView => (Files, "Show the preview or the source"),
        ArticleView => (Files, "Show the article alone or the full page"),
        Reload => (Files, "Reload the file"),
        Edit => (Files, "Edit the file"),
        Quit => (Quitting, "Quit"),
        CtrlC => (Quitting, "Quit or cancel (Ctrl+C)"),
        Esc => (Quitting, "Cancel, or quit when idle"),
        Suspend => (Quitting, "Suspend to the shell"),
        ZoomIn => (Pictures, "Zoom in"),
        ZoomOut => (Pictures, "Zoom out"),
        ZoomReset => (Pictures, "Zoom back to the starting size"),
        FlipReading => {
            (Pictures, "Read the pages right to left or left to right")
        }
    }
}

/// What an action does in a table, where that differs from what [`meta`]
/// says.
pub(super) fn in_a_table(action: Action) -> Option<&'static str> {
    match action {
        Action::Left => Some("Scroll left column by column"),
        Action::Right => Some("Scroll right column by column"),
        Action::ToggleWrap => Some("Toggle cell wrapping"),
        _ => None,
    }
}

/// What an action does in a comic, where that differs from what [`meta`]
/// says: its page keys turn a spread at a time.
pub(super) fn in_a_comic(action: Action) -> Option<&'static str> {
    match action {
        Action::PageDown => Some("Turn the spread"),
        Action::PageUp => Some("Turn the spread back"),
        _ => None,
    }
}

/// Whether an action does nothing in a comic, which has no text to find, wrap
/// or number.
pub(super) fn idle_in_a_comic(action: Action) -> bool {
    matches!(
        action,
        Action::Find
            | Action::FindBackward
            | Action::FindNext
            | Action::FindPrev
            | Action::ClearHighlight
            | Action::ToggleWrap
            | Action::ToggleLineNumbers
    )
}

/// What an action does in a page's preview, where that differs from what
/// [`meta`] says.
pub(super) fn in_a_page(action: Action) -> Option<&'static str> {
    match action {
        Action::Left => Some("Scroll tables left column by column"),
        Action::Right => Some("Scroll tables right column by column"),
        Action::ToggleWrap => {
            Some("Show table cells at their widest or fitted")
        }
        _ => None,
    }
}

fn bind(keys: Vec<KeySpec>, action: Action) -> Binding {
    let (group, desc) = meta(action);
    Binding {
        keys,
        action,
        group,
        desc,
        scope: Scope::Everywhere,
    }
}

/// A binding of one key that counts in pictures only.
fn in_pictures(key: KeySpec, action: Action) -> Binding {
    Binding {
        scope: Scope::Pictures,
        ..bind(vec![key], action)
    }
}

fn ch(c: char) -> KeySpec {
    KeySpec::Key(KeyEvent::char(c))
}
fn ctrl(c: char) -> KeySpec {
    KeySpec::Key(KeyEvent::ctrl(c))
}
fn alt(c: char) -> KeySpec {
    KeySpec::Key(KeyEvent::alt(c))
}
fn named(code: KeyCode) -> KeySpec {
    KeySpec::Key(KeyEvent::plain(code))
}
fn shift_space() -> KeySpec {
    KeySpec::Key(KeyEvent {
        code: KeyCode::Char(' '),
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    })
}

/// Bindings for `preset`; Ctrl+C's help says whether it quits.
pub(super) fn bindings(preset: Preset, ctrl_c_quits: bool) -> Vec<Binding> {
    let mut v = match preset {
        Preset::Default => default_bindings(),
        Preset::Less => less_bindings(),
    };
    if !ctrl_c_quits {
        for b in v.iter_mut().filter(|b| b.action == Action::CtrlC) {
            b.desc = "Cancel (Ctrl+C; quits with -K)";
        }
    }
    v
}

fn default_bindings() -> Vec<Binding> {
    use Action::*;
    use KeyCode as K;
    let single = |keys: Vec<KeySpec>, action| -> Vec<Binding> {
        keys.into_iter().map(|k| bind(vec![k], action)).collect()
    };
    let mut v = Vec::new();
    v.extend(single(
        vec![
            named(K::Down),
            ch('j'),
            named(K::Enter),
            ctrl('n'),
            ctrl('e'),
        ],
        LineDown,
    ));
    v.extend(single(
        vec![named(K::Up), ch('k'), ctrl('p'), ch('y'), ctrl('y')],
        LineUp,
    ));
    v.extend(single(
        vec![ch(' '), named(K::PageDown), ch('f'), ctrl('v')],
        PageDown,
    ));
    v.extend(single(
        vec![shift_space(), named(K::PageUp), ch('b'), ctrl('b')],
        PageUp,
    ));
    v.extend(single(vec![ch('d'), ctrl('d')], HalfDown));
    v.extend(single(vec![ch('u'), ctrl('u')], HalfUp));
    v.extend(single(vec![named(K::Home), ch('g'), ch('<')], Top));
    v.extend(single(vec![named(K::End), ch('G'), ch('>')], Bottom));
    v.extend(single(vec![ch('%')], GotoPercent));
    v.push(bind(vec![ch(':'), KeySpec::LineNumber], LinePrompt));
    v.extend(single(vec![named(K::Left), ch('h'), alt('(')], Left));
    v.extend(single(vec![named(K::Right), ch('l'), alt(')')], Right));
    v.extend(single(vec![ch('/'), ctrl('f')], Find));
    v.extend(single(vec![ch('n')], FindNext));
    v.extend(single(vec![ch('N')], FindPrev));
    v.extend(single(vec![alt('u')], ClearHighlight));
    v.extend(single(vec![ch('w')], ToggleWrap));
    v.extend(single(vec![ch('#')], ToggleLineNumbers));
    v.extend(single(vec![ch(']')], NextHeading));
    v.extend(single(vec![ch('[')], PreviousHeading));
    v.extend(single(vec![ch('c')], Contents));
    v.extend(single(vec![ch('-')], OptionPrompt));
    v.push(bind(vec![ch('m'), KeySpec::AnyChar], SetMark));
    v.push(bind(vec![ch('\''), KeySpec::AnyChar], GotoMark));
    v.push(bind(vec![ch('\''), ch('\'')], PrevPosition));
    v.push(bind(vec![ch(':'), ch('n')], NextFile));
    v.push(bind(vec![ch(':'), ch('p')], PrevFile));
    v.extend(single(vec![ch('v')], SwitchView));
    v.extend(single(vec![ch('a')], ArticleView));
    v.extend(single(vec![ch('r'), ch('R')], Reload));
    v.extend(single(vec![ch('e')], Edit));
    v.extend(single(vec![ch('F')], Follow));
    v.extend(single(vec![ctrl('l'), ctrl('r')], Redraw));
    v.extend(single(vec![ch('='), ctrl('g')], Info));
    v.extend(single(vec![ch('?')], Help));
    v.push(in_pictures(ch('+'), ZoomIn));
    v.push(in_pictures(ch('-'), ZoomOut));
    v.push(in_pictures(ch('0'), ZoomReset));
    v.extend(single(vec![ch('o')], FlipReading));
    v.extend(single(vec![ch('q'), ch('Q')], Quit));
    v.push(bind(vec![ch('Z'), ch('Z')], Quit));
    v.push(bind(vec![ch(':'), ch('q')], Quit));
    v.extend(single(vec![ctrl('c')], CtrlC));
    v.extend(single(vec![named(K::Esc)], Esc));
    v.extend(single(vec![ctrl('z')], Suspend));
    v
}

/// The default table with the less-specific differences applied.
fn less_bindings() -> Vec<Binding> {
    use Action::*;
    let mut v = default_bindings();
    let removed = [
        ch('?'),
        ctrl('f'),
        shift_space(),
        ch('h'),
        ch('l'),
        ch('#'),
        ch('w'),
        ch('r'),
        ch('e'),
        ch('v'),
    ];
    v.retain(|b| !(b.keys.len() == 1 && removed.contains(&b.keys[0])));
    // (action to sit next to, new binding)
    let added = [
        (Redraw, bind(vec![ch('r')], Redraw)),
        (Find, bind(vec![ch('?')], FindBackward)),
        (PageDown, bind(vec![ctrl('f')], PageDown)),
        (PageDown, bind(vec![ch('z')], PageDown)),
        (PageUp, bind(vec![ch('w')], PageUp)),
        (PageUp, bind(vec![alt('v')], PageUp)),
        (PageDown, bind(vec![alt(' ')], PageDown)),
        (LineDown, bind(vec![ch('e')], LineDown)),
        (LineDown, bind(vec![ch('J')], LineDown)),
        (LineUp, bind(vec![ctrl('k')], LineUp)),
        (LineUp, bind(vec![ch('K')], LineUp)),
        (LineUp, bind(vec![ch('Y')], LineUp)),
        (Top, bind(vec![alt('<')], Top)),
        (Bottom, bind(vec![alt('>')], Bottom)),
        (GotoPercent, bind(vec![ch('p')], GotoPercent)),
        (PrevFile, bind(vec![ch('s')], SwitchView)),
        (Info, bind(vec![ch(':'), ch('f')], Info)),
        (Info, bind(vec![ch('h')], Help)),
        (Help, bind(vec![ch('H')], Help)),
        (Reload, bind(vec![ch('v')], Edit)),
        (Quit, bind(vec![ch(':'), ch('Q')], Quit)),
    ];
    for (near, b) in added {
        let at = v
            .iter()
            .rposition(|x| x.action == near)
            .map_or(v.len(), |i| i + 1);
        v.insert(at, b);
    }
    v
}
