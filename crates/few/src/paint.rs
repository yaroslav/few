//! Colour for what few prints to a terminal itself: `--help` and the
//! `few: ...` lines on standard error. The texts are written plain and
//! painted here, in one place, with the terminal's named colours; a stream
//! that is not a terminal, or `NO_COLOR` set and not empty, gets them
//! unpainted. Without the escape codes every line is exactly the plain one.

use std::cell::Cell;
use std::fmt;
use std::io::Write;

use few_term::platform;

const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const GREEN: &str = "\x1b[32m";
const CYAN: &str = "\x1b[36m";
const BOLD_RED: &str = "\x1b[1;31m";
const BOLD_YELLOW: &str = "\x1b[1;33m";
const RESET: &str = "\x1b[0m";

/// Whether a stream is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Colours(bool);

impl Colours {
    /// Nothing painted.
    pub(crate) const OFF: Colours = Colours(false);
    /// Everything painted.
    pub(crate) const ON: Colours = Colours(true);

    /// On for a terminal, unless `NO_COLOR` is set and not empty.
    pub(crate) fn of(
        is_terminal: bool,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Colours {
        Colours(is_terminal && env("NO_COLOR").is_none_or(|v| v.is_empty()))
    }
}

/// What a `few: ...` line comes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// few then exits with an error: `few:` in bold red.
    Stops,
    /// few goes on: `few:` in bold yellow.
    GoesOn,
}

thread_local! {
    static STREAMS: Cell<(Colours, Colours)> =
        const { Cell::new((Colours::OFF, Colours::OFF)) };
}

/// Decides, once at startup, for standard output and standard error.
pub(crate) fn decide(env: &dyn Fn(&str) -> Option<String>) {
    set(
        Colours::of(platform::stdout_is_tty(), env),
        Colours::of(platform::stderr_is_tty(), env),
    );
}

fn set(out: Colours, err: Colours) {
    STREAMS.with(|s| s.set((out, err)));
}

/// Runs `f` with standard output and standard error painted as told.
#[cfg(test)]
pub(crate) fn with<R>(
    out: Colours,
    err: Colours,
    f: impl FnOnce() -> R,
) -> R {
    let before = STREAMS.with(Cell::get);
    set(out, err);
    let result = f();
    set(before.0, before.1);
    result
}

/// Writes the help to `out`, painted if standard output is.
pub(crate) fn write_help(out: &mut dyn Write, text: &str) {
    let colours = STREAMS.with(Cell::get).0;
    let _ = out.write_all(help(text, colours).as_bytes());
}

/// Writes the line `text` (which starts with `few: `) and a line end to
/// `err`, painted if standard error is. `subject` is what the line names
/// (a file, say); without it the options, variables and config lines the
/// text names are found by rule.
pub(crate) fn say(
    err: &mut dyn Write,
    kind: Kind,
    subject: Option<&str>,
    text: fmt::Arguments,
) {
    let colours = STREAMS.with(Cell::get).1;
    let line = message(kind, &text.to_string(), subject, colours);
    let _ = writeln!(err, "{line}");
}

fn paint(out: &mut String, style: &str, text: &str) {
    if !text.is_empty() {
        out.push_str(style);
        out.push_str(text);
        out.push_str(RESET);
    }
}

/// The help text, painted: headings and the command bold, option names and
/// the config path cyan, the values options take and defaults dim.
pub(crate) fn help(text: &str, colours: Colours) -> String {
    if colours == Colours::OFF {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() * 2);
    let mut formats = Formats::Outside;
    for line in text.split_inclusive('\n') {
        let (line, end) =
            line.strip_suffix('\n').map_or((line, ""), |l| (l, "\n"));
        if line == "Formats:" {
            formats = Formats::In { open_note: false };
        } else if line.is_empty() {
            formats = Formats::Outside;
        }
        match &mut formats {
            Formats::In { open_note } if line != "Formats:" => {
                format_line(line, open_note, &mut out)
            }
            _ => help_line(line, &mut out),
        }
        out.push_str(end);
    }
    out
}

/// Whether the lines being painted are the formats, and whether a note in
/// parentheses is open at the end of the last one.
enum Formats {
    Outside,
    In { open_note: bool },
}

/// One line of the formats: its kind bold, each name in `FORMAT_NAMES`
/// green, notes in parentheses dim around the names, `--list-languages`
/// cyan.
fn format_line(line: &str, open_note: &mut bool, out: &mut String) {
    let mut rest = line;
    if !line.starts_with("    ") {
        let body = line.trim_start();
        let indent = line.len() - body.len();
        let kind_end = body.find("  ").unwrap_or(body.len());
        out.push_str(&line[..indent]);
        paint(out, BOLD, &body[..kind_end]);
        rest = &body[kind_end..];
    }
    let mut plain = String::new();
    let mut note = String::new();
    let mut at = 0;
    while at < rest.len() {
        let here = &rest[at..];
        let before = rest[..at].chars().next_back();
        let name = crate::startup::FORMAT_NAMES.iter().find(|name| {
            here.starts_with(**name)
                && before.is_none_or(|c| !c.is_alphanumeric())
                && here[name.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_alphanumeric())
        });
        if let Some(name) = name {
            flush(out, &mut plain, &mut note);
            paint(out, GREEN, name);
            at += name.len();
        } else if here.starts_with("--list-languages") {
            flush(out, &mut plain, &mut note);
            paint(out, CYAN, "--list-languages");
            at += "--list-languages".len();
        } else {
            let c = here.chars().next().unwrap_or(' ');
            if c == '(' && !here.starts_with("(--") {
                *open_note = true;
            }
            if *open_note {
                flush_plain(out, &mut plain);
                note.push(c);
            } else {
                flush_note(out, &mut note);
                plain.push(c);
            }
            if c == ')' {
                *open_note = false;
            }
            at += c.len_utf8();
        }
    }
    flush(out, &mut plain, &mut note);
}

fn flush_plain(out: &mut String, plain: &mut String) {
    out.push_str(plain);
    plain.clear();
}

fn flush_note(out: &mut String, note: &mut String) {
    paint(out, DIM, note);
    note.clear();
}

fn flush(out: &mut String, plain: &mut String, note: &mut String) {
    flush_plain(out, plain);
    flush_note(out, note);
}

fn help_line(line: &str, out: &mut String) {
    if let Some(rest) = line.strip_prefix("Usage:") {
        paint(out, BOLD, "Usage:");
        const NAME: &str = "few";
        match rest.find(NAME) {
            Some(at) => {
                out.push_str(&rest[..at]);
                paint(out, BOLD, NAME);
                out.push_str(&rest[at + NAME.len()..]);
            }
            None => out.push_str(rest),
        }
    } else if let Some(path) = line.strip_prefix("Config file: ") {
        out.push_str("Config file: ");
        paint(out, CYAN, path);
    } else if !line.starts_with(' ') && line.ends_with(':') {
        paint(out, BOLD, line);
    } else if let Some(gap) = option_column(line) {
        option_names(&line[..gap], out);
        defaults_dim(&line[gap..], out);
    } else if line.starts_with("    ") {
        defaults_dim(line, out);
    } else if let Some(at) = line.find("press ? for help") {
        out.push_str(&line[..at + 6]);
        paint(out, BOLD, "?");
        out.push_str(&line[at + 7..]);
    } else {
        out.push_str(line);
    }
}

/// Where the option column of an option line ends: after its indent and
/// names, before the two spaces that lead to the description. Continuation
/// lines (indented far) have none.
fn option_column(line: &str) -> Option<usize> {
    let named = line.trim_start();
    let indent = line.len() - named.len();
    if indent == 0
        || indent > 6
        || !(named.starts_with('-') || named.starts_with('+'))
    {
        return None;
    }
    named.find("  ").map(|at| indent + at)
}

/// Paints an option column: `-N, --LINE-NUMBERS`, `-x N, --tabs N`,
/// `--match-shift=N|.N`, `+/PATTERN`.
fn option_names(column: &str, out: &mut String) {
    let trimmed = column.trim_start();
    out.push_str(&column[..column.len() - trimmed.len()]);
    for (i, part) in trimmed.split(", ").enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        if let Some(rest) = part.strip_prefix('+') {
            let (lead, token) =
                rest.strip_prefix('/').map_or(("+", rest), |t| ("+/", t));
            if token == "N" || token.chars().count() > 1 {
                paint(out, CYAN, lead);
                paint(out, DIM, token);
            } else {
                paint(out, CYAN, part);
            }
        } else if let Some(at) = part.find('=') {
            paint(out, CYAN, &part[..=at]);
            paint(out, DIM, &part[at + 1..]);
        } else if let Some(at) = part.find(' ') {
            paint(out, CYAN, &part[..at]);
            out.push(' ');
            paint(out, DIM, &part[at + 1..]);
        } else {
            paint(out, CYAN, part);
        }
    }
}

/// `text` with each `(default ...)`, `(the default)` and `(40)` dim.
fn defaults_dim(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')').map(|at| open + at) else {
            break;
        };
        let inner = &rest[open + 1..close];
        let is_default = inner.starts_with("default")
            || inner == "the default"
            || (!inner.is_empty()
                && inner.bytes().all(|b| b.is_ascii_digit()));
        if is_default {
            out.push_str(&rest[..open]);
            paint(out, DIM, &rest[open..=close]);
            rest = &rest[close + 1..];
        } else {
            out.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
        }
    }
    out.push_str(rest);
}

/// One `few: ...` line, without its line end, painted: `few:` bold red
/// or yellow by `kind`, then the text with what it names cyan. That is
/// `subject` (its first place) when given, else every word that is an
/// option (`--csv-header`, `-x`), a variable (`$LESS`), the config file's
/// `few.toml:LINE`, or `LESSOPEN` or `LESSCLOSE`, with the punctuation
/// around it left out.
pub(crate) fn message(
    kind: Kind,
    text: &str,
    subject: Option<&str>,
    colours: Colours,
) -> String {
    let Some(rest) =
        text.strip_prefix("few:").filter(|_| colours == Colours::ON)
    else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len() + 32);
    let style = match kind {
        Kind::Stops => BOLD_RED,
        Kind::GoesOn => BOLD_YELLOW,
    };
    paint(&mut out, style, "few:");
    let named = match subject.filter(|s| !s.is_empty()) {
        Some(subject) => {
            let mut one = Vec::new();
            if let Some(at) = rest.find(subject) {
                one.push(at..at + subject.len());
            }
            one
        }
        None => named_words(rest),
    };
    let mut at = 0;
    for range in named {
        out.push_str(&rest[at..range.start]);
        paint(&mut out, CYAN, &rest[range.clone()]);
        at = range.end;
    }
    out.push_str(&rest[at..]);
    out
}

/// Where `text` names an option, a variable, the config file or the
/// preprocessor variables.
fn named_words(text: &str) -> Vec<std::ops::Range<usize>> {
    const AROUND: [char; 7] = ['"', '(', ')', ':', ',', '.', '\''];
    let mut found = Vec::new();
    let mut start = 0;
    for word in text.split_inclusive(' ') {
        let lead =
            word.len() - word.trim_start_matches(['"', '(', '\'']).len();
        let core =
            word[lead..].trim_end_matches(' ').trim_end_matches(AROUND);
        if (core.len() > 1
            && (core.starts_with('-') || core.starts_with('$')))
            || core.starts_with("few.toml")
            || core == "LESSOPEN"
            || core == "LESSCLOSE"
        {
            found.push(start + lead..start + lead + core.len());
        }
        start += word.len();
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text with every SGR sequence taken out.
    fn stripped(text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find("\x1b[") {
            out.push_str(&rest[..at]);
            let after = &rest[at + 2..];
            let end = after.find('m').expect("a sequence ends");
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        out
    }

    const HELP: &str = "\
Usage: few [OPTIONS] [FILE...]

few—an omnivorous terminal reader and pager. Not less: fewer.
Inside, press ? for help.

Options:
  -F, --quit-if-one-screen       Print what fits on one screen and exit
  -N, --LINE-NUMBERS, --number   Show line numbers
  -x N, --tabs N                 Tab stops every N columns (default 8)
      --match-shift=N|.N         Where a match lands when long lines are cut:
                                 N columns from the left, or .N of the width
      --preset default|less      The keys and looks of few, or of less
      --format NAME              text (no highlighting or colours), ansi, man,
                                 syntax
                                 (the default)
      --table-column-width N     Widest table column, N% of the width (40)

Start commands:
  +N                             Start at line N
  +/PATTERN                      Start at the first match of PATTERN
  +G                             Start at the end
  +F                             Start following the file as it grows

Options are read from $LESS, few.toml, $FEW, then the command line.
Config file: /home/me/.config/few/few.toml
";

    fn painted() -> String {
        help(HELP, Colours::ON)
    }

    #[test]
    fn the_help_without_its_codes_is_the_plain_help() {
        assert_eq!(stripped(&painted()), HELP);
        assert_eq!(help(HELP, Colours::OFF), HELP);
        assert_eq!(help(HELP, Colours::OFF).find('\x1b'), None);
    }

    #[test]
    fn a_message_without_its_codes_is_the_plain_one_and_off_has_none() {
        for (text, subject) in [
            ("few: missing filename (\"few --help\" for help)", None),
            ("few: -: standard input is already open", Some("-")),
            ("few: unknown option --x", None),
            ("few: LESSOPEN ignored: must contain exactly one %s", None),
            ("few: nothing to name here", Some("absent")),
        ] {
            for kind in [Kind::Stops, Kind::GoesOn] {
                assert_eq!(
                    stripped(&message(kind, text, subject, Colours::ON)),
                    text
                );
                assert_eq!(message(kind, text, subject, Colours::OFF), text);
            }
        }
    }
}
