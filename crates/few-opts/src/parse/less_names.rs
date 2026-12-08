//! less 668's long option names, and its rule for matching a typed name
//! against them: any start of a name that is the start of no other, in
//! either case from an upper-case first letter on.

/// One of less's long option names.
struct LessName {
    /// The name as less writes it.
    name: &'static str,
    /// What an upper-case first letter makes of it, for the options whose
    /// upper-case flag differs (`--QUIT-AT-EOF` is `-E`, `--quit-at-eof`
    /// `-e`).
    upper: Option<&'static str>,
    /// Takes a value, attached with `=` or else the next word.
    takes_value: bool,
}

const fn flag(name: &'static str) -> LessName {
    LessName {
        name,
        upper: None,
        takes_value: false,
    }
}

const fn two_cases(name: &'static str, upper: &'static str) -> LessName {
    LessName {
        name,
        upper: Some(upper),
        takes_value: false,
    }
}

const fn valued(name: &'static str) -> LessName {
    LessName {
        name,
        upper: None,
        takes_value: true,
    }
}

/// Every long name of less 668, in the order of its option table: the order
/// decides between a whole name and a longer one it starts.
#[rustfmt::skip]
const LESS_NAMES: &[LessName] = &[
    two_cases("search-skip-screen", "SEARCH-SKIP-SCREEN"), valued("buffers"),
    flag("auto-buffers"), two_cases("clear-screen", "CLEAR-SCREEN"),
    flag("dumb"), valued("color"), two_cases("quit-at-eof", "QUIT-AT-EOF"),
    flag("force"), flag("quit-if-one-screen"),
    two_cases("hilite-search", "HILITE-SEARCH"), valued("max-back-scroll"),
    two_cases("ignore-case", "IGNORE-CASE"), valued("jump-target"),
    flag("status-column"), valued("lesskey-file"), valued("lesskey-content"),
    valued("lesskey-src"), flag("quit-on-intr"), flag("no-lessopen"),
    two_cases("long-prompt", "LONG-PROMPT"),
    two_cases("line-numbers", "LINE-NUMBERS"), valued("log-file"),
    valued("LOG-FILE"), valued("pattern"), valued("prompt"),
    two_cases("quiet", "QUIET"), two_cases("silent", "SILENT"),
    two_cases("raw-control-chars", "RAW-CONTROL-CHARS"),
    flag("squeeze-blank-lines"), flag("chop-long-lines"), valued("tag"),
    valued("tag-file"), two_cases("underline-special", "UNDERLINE-SPECIAL"),
    flag("version"), two_cases("hilite-unread", "HILITE-UNREAD"),
    valued("tabs"), flag("no-init"), valued("max-forw-scroll"),
    valued("window"), valued("quotes"), flag("tilde"), flag("help"),
    valued("shift"), flag("no-keypad"), flag("old-bot"), flag("follow-name"),
    flag("use-backslash"), valued("rscroll"), flag("no-histdups"),
    two_cases("mouse", "MOUSE"), valued("wheel-lines"), flag("save-marks"),
    valued("line-num-width"), valued("status-col-width"), flag("incsearch"),
    flag("use-color"), flag("file-size"), flag("status-line"),
    valued("header"), flag("no-number-headers"), flag("no-search-headers"),
    flag("no-search-header-lines"), flag("no-search-header-columns"),
    flag("redraw-on-quit"), valued("search-options"),
    flag("exit-follow-on-close"), flag("no-vbell"), valued("modelines"),
    valued("intr"), flag("wordwrap"), flag("show-preproc-errors"),
    two_cases("proc-backspace", "PROC-BACKSPACE"),
    two_cases("proc-tab", "PROC-TAB"),
    two_cases("proc-return", "PROC-RETURN"), valued("match-shift"),
];

/// The options whose value is a string, which less reads to a `$` in an
/// environment variable (the other valued ones take a number or a word).
const STRING_NAMES: &[&str] = &[
    "color",
    "lesskey-file",
    "lesskey-content",
    "lesskey-src",
    "log-file",
    "LOG-FILE",
    "pattern",
    "prompt",
    "tag",
    "tag-file",
];

/// Whether the option `name` (as `find` gives it) takes a string.
pub(super) fn is_string(name: &str) -> bool {
    STRING_NAMES.contains(&name)
}

/// What a typed long name stands for among less's.
pub(super) enum Match {
    /// One option: its name (the upper-case one for an upper-case first
    /// letter, where less has one), and whether it takes a value.
    One {
        name: &'static str,
        takes_value: bool,
    },
    /// The start of more than one name.
    Ambiguous,
    /// None of less's names.
    Nothing,
}

/// The option of less that `typed` (a long name without its dashes or a
/// value) stands for, as less finds it.
pub(super) fn find(typed: &str) -> Match {
    let typed = typed.as_bytes();
    let mut best: Option<&LessName> = None;
    let mut longest = 0;
    let mut exact = false;
    let mut ambiguous = false;
    for entry in LESS_NAMES {
        // As written, or else with case ignored; a name starting in lower
        // case can match only one way.
        let Some(len) = [false, true]
            .into_iter()
            .map(|fold| matched(typed, entry.name, fold))
            .find(|&len| {
                len > 0 && !typed.get(len).copied().is_some_and(name_char)
            })
        else {
            continue;
        };
        // An earlier whole name stands; any other tie is ambiguous.
        if !exact && len == longest {
            ambiguous = true;
        } else if len > longest {
            best = Some(entry);
            longest = len;
            exact = len == entry.name.len();
            ambiguous = false;
        }
    }
    match best {
        _ if ambiguous => Match::Ambiguous,
        // More than the name, as in `--shift4`, names no option.
        Some(entry) if longest == typed.len() => {
            let upper = !typed[0].is_ascii_lowercase();
            Match::One {
                name: entry.upper.filter(|_| upper).unwrap_or(entry.name),
                takes_value: entry.takes_value,
            }
        }
        _ => Match::Nothing,
    }
}

/// How many characters of `name` the start of `typed` matches. After the
/// first character `name` is read in lower case; with `fold` `typed` is too,
/// and its first letter must not be lower case.
fn matched(typed: &[u8], name: &str, fold: bool) -> usize {
    let mut len = 0;
    for (i, &n) in name.as_bytes().iter().enumerate() {
        let Some(&t) = typed.get(i) else { break };
        if fold && i == 0 && t.is_ascii_lowercase() {
            return 0;
        }
        let t = if fold { t.to_ascii_lowercase() } else { t };
        let n = if i > 0 { n.to_ascii_lowercase() } else { n };
        if t != n {
            break;
        }
        len += 1;
    }
    len
}

/// A character that goes on a long name: a letter or a dash.
fn name_char(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'-'
}
