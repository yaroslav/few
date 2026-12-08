//! The man page, `doc/few.1`: in step with `--help` and the keys, and
//! written so `man` shows it as it is written.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::process;

use few_opts::Preset;

use super::*;
use crate::keymap::{Action, HelpFor, HelpGroup, HelpRow, HelpText, Keymap};

/// Where the page is.
const PAGE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../doc/few.1");

/// The page's source.
fn page() -> &'static str {
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../doc/few.1"))
}

/// Escapes the page may use, and what `man` shows for each.
const ESCAPES: [(&str, &str); 16] = [
    ("fB", ""),
    ("fI", ""),
    ("fR", ""),
    ("fP", ""),
    ("-", "-"),
    ("(da", "\u{2193}"),
    ("(ua", "\u{2191}"),
    ("(<-", "\u{2190}"),
    ("(->", "\u{2192}"),
    ("(aq", "'"),
    ("(em", "\u{2014}"),
    ("(ti", "~"),
    ("(ha", "^"),
    ("(ga", "`"),
    ("e", "\\"),
    ("&", ""),
];

/// A roff line's text as `man` shows it: fonts dropped, escapes read, a
/// font macro's arguments joined (with spaces for `.B` and `.I`, without
/// for the macros that alternate fonts). Panics on an escape it doesn't
/// know, so a page it can't read fails rather than passes.
fn plain(line: &str) -> String {
    let (joiner, text) = match line.split_once(' ') {
        Some((".B" | ".I", rest)) => (Some(" "), rest),
        Some((".BR" | ".IR" | ".RB" | ".RI" | ".BI" | ".IB", rest)) => {
            (Some(""), rest)
        }
        _ => (None, line),
    };
    let text = match joiner {
        Some(joiner) => arguments(text).join(joiner),
        None => text.to_owned(),
    };
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let (code, shown) = ESCAPES
            .iter()
            .find(|(code, _)| after.starts_with(code))
            .unwrap_or_else(|| {
                panic!("an escape the test can't read: {line:?}")
            });
        out.push_str(shown);
        rest = &after[code.len()..];
    }
    out.push_str(rest);
    out
}

/// A macro's arguments: words, or a double-quoted run taken whole.
fn arguments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let (word, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_once(' ').unwrap_or((rest, "")),
        };
        out.push(word);
        rest = after.trim_start();
    }
    out
}

/// The lines under `MACRO HEADING` (`.SH` or `.SS`), up to the next heading
/// of that macro or the next `.SH`.
fn section<'a>(text: &'a str, macro_: &str, heading: &str) -> &'a str {
    let names = |line: &str| {
        line.strip_prefix(macro_)
            .and_then(|rest| rest.strip_prefix(' '))
            .is_some_and(|rest| rest.trim_matches('"') == heading)
    };
    let mut start = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches('\n');
        match start {
            None if names(bare) => start = Some(at + line.len()),
            Some(from)
                if bare.starts_with(".SH ")
                    || bare.starts_with(&format!("{macro_} ")) =>
            {
                return &text[from..at];
            }
            _ => {}
        }
        at += line.len();
    }
    match start {
        Some(from) => &text[from..],
        None => panic!("the page has no {macro_} {heading}"),
    }
}

/// The shown text of each `.TP` entry's tag, the line after the `.TP`.
fn tags(body: &str) -> Vec<String> {
    let mut lines = body.lines();
    let mut out = Vec::new();
    while let Some(line) = lines.next() {
        if line == ".TP" {
            out.push(plain(lines.next().expect("a tag after .TP")));
        }
    }
    out
}

/// The option names in flags as written: `-x N, --tabs N` holds `-x` and
/// `--tabs`, `--match-shift=N|.N` holds `--match-shift`.
fn options_in(flags: &str) -> BTreeSet<String> {
    flags
        .split([' ', ','])
        .filter(|word| word.len() > 1 && word.starts_with('-'))
        .map(|word| word.split('=').next().unwrap_or(word).to_owned())
        .collect()
}

/// The first column of a block of `--help`: the flags or start commands
/// of each line under `heading` up to the next blank line. A line that
/// goes on a description starts further in, and is left out.
fn listed(help: &str, heading: &str) -> Vec<String> {
    help.lines()
        .skip_while(|line| *line != heading)
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter(|line| line.len() - line.trim_start().len() <= 6)
        .map(|line| {
            let first = line.trim_start().split("  ").next().unwrap_or("");
            first.trim_end().to_owned()
        })
        .collect()
}

/// One action of a preset as the help screen lists it.
struct Entry {
    action: Action,
    group: HelpGroup,
    keys: String,
    desc: &'static str,
}

/// Every action a preset binds, once, with its keys as the help screen
/// shows them: for a file shown two ways, a page with an article and
/// headings, and a comic (whose key reads its pages the other way).
fn entries(preset: Preset) -> Vec<Entry> {
    let km = Keymap::for_preset(preset, false);
    let everywhere = HelpFor {
        two_views: true,
        article: true,
        headings: true,
        ..HelpFor::default()
    };
    let comic = HelpFor {
        comic: true,
        ..HelpFor::default()
    };
    let mut out: Vec<Entry> = Vec::new();
    for shown in [everywhere, comic] {
        for row in HelpText::new(&km, shown).rows() {
            if let HelpRow::Entry(e) = row
                && !out.iter().any(|o| o.action == e.action)
            {
                out.push(Entry {
                    action: e.action,
                    group: e.group,
                    keys: e.keys.clone(),
                    desc: e.desc,
                });
            }
        }
    }
    out
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

#[test]
fn every_option_and_start_command_help_lists_has_its_entry_and_no_other() {
    let (_, help, _) = answer_with(&|_| None, &["--help"]);
    let named = |flags: Vec<String>| -> BTreeSet<String> {
        flags.iter().flat_map(|f| options_in(f)).collect()
    };
    let in_help = named(listed(&help, "Options:"));
    let in_page = named(tags(section(page(), ".SH", "OPTIONS")));
    assert!(in_help.contains("--chop-long-lines"), "{help}");
    let lacking: Vec<_> = in_help.difference(&in_page).collect();
    let extra: Vec<_> = in_page.difference(&in_help).collect();
    assert!(
        lacking.is_empty() && extra.is_empty(),
        "the page lacks {lacking:?}; --help lacks {extra:?}"
    );
    assert_eq!(
        tags(section(page(), ".SH", "START COMMANDS")),
        listed(&help, "Start commands:")
    );
}

#[test]
fn every_key_of_both_presets_is_in_the_keys_section() {
    let keys = section(page(), ".SH", "KEYS");
    let default = entries(Preset::Default);
    for group in HelpGroup::ALL {
        let bound = default
            .iter()
            .filter(|e| e.group == group)
            .map(|e| e.keys.clone())
            .collect();
        assert_eq!(
            sorted(tags(section(keys, ".SS", group.heading()))),
            sorted(bound),
            "{}",
            group.heading()
        );
    }
    // The less preset lists what it changes: an action's keys where they
    // or what they do differ, what it does where it has no key.
    let less = entries(Preset::Less);
    let mut differs = Vec::new();
    for l in &less {
        let own = default.iter().find(|d| d.action == l.action);
        if own.is_none_or(|d| d.keys != l.keys || d.desc != l.desc) {
            differs.push(l.keys.clone());
        }
    }
    for d in &default {
        if !less.iter().any(|l| l.action == d.action) {
            differs.push(d.desc.to_owned());
        }
    }
    assert!(differs.contains(&"Ctrl+C".to_owned()), "{differs:?}");
    assert_eq!(
        sorted(tags(section(keys, ".SS", "The less preset"))),
        sorted(differs)
    );
}

#[test]
fn the_page_names_the_crates_version() {
    let title = page().lines().find(|l| l.starts_with(".TH ")).expect(".TH");
    let version = format!("\"few {}\"", env!("CARGO_PKG_VERSION"));
    assert!(title.contains(&version), "{title}");
}

/// Whether a line has a `-` groff would show as a hyphen where an option
/// or the `-` key starts: copied from the page, such an option fails. The
/// `-` of a character's name (`\(->`, an arrow) is no dash.
fn bare_dash(line: &str) -> bool {
    line.char_indices().any(|(i, c)| {
        let before = &line[..i];
        c == '-'
            && !before.ends_with("\\(")
            && (before.is_empty()
                || before
                    .ends_with([' ', '\t', '(', '[', '|', ',', '"', '='])
                || ["\\fB", "\\fI", "\\fR", "\\fP"]
                    .iter()
                    .any(|font| before.ends_with(font)))
    })
}

/// Whether a line has a character groff would show as another, so text
/// copied from the page fails: a dash where an option starts, a `~` (a
/// tilde accent) or `^` (a circumflex) anywhere, and in an example a `'`
/// or `` ` `` (curly quotes).
fn copies_wrongly(line: &str, in_example: bool) -> bool {
    bare_dash(line)
        || line.contains(['~', '^'])
        || (in_example && line.contains(['\'', '`']))
}

#[test]
fn the_page_is_ascii_and_what_is_copied_from_it_is_written_as_escapes() {
    let mut in_example = false;
    let wrong: Vec<&str> = page()
        .lines()
        .filter(|l| {
            match *l {
                ".nf" => in_example = true,
                ".fi" => in_example = false,
                _ => {}
            }
            let comment = l.starts_with(".\\\"");
            !l.is_ascii() || (!comment && copies_wrongly(l, in_example))
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn mandoc_finds_nothing_wrong_with_the_page() {
    let lint = process::Command::new("mandoc")
        .args(["-T", "lint", "-W", "warning", PAGE])
        .output();
    let out = match lint {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            eprintln!("skipped: mandoc is not installed");
            return;
        }
        ran => ran.expect("mandoc runs"),
    };
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success() && said.is_empty(), "{said}");
}
