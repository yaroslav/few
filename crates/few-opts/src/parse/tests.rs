use super::*;
use crate::{CaseOpt, Options, StartCmd};
use std::ffi::OsString;
use std::path::PathBuf;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}
fn argv(args: &[&str]) -> Result<Options, OptError> {
    Options::parse(None, None, &os(args))
}
/// The default options with `edit` applied.
fn with(edit: impl FnOnce(&mut Options)) -> Options {
    let mut o = Options::default();
    edit(&mut o);
    o
}
fn files(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}
fn search(pattern: &str) -> StartCmd {
    StartCmd::Search(pattern.to_owned())
}

/// Asserts every argv parses to exactly its options.
fn assert_argv(table: Vec<(&[&str], Options)>) {
    for (args, want) in table {
        assert_eq!(argv(args), Ok(want), "{args:?}");
    }
}

#[test]
fn short_flag_clusters_table() {
    let fxs = with(|o| {
        o.quit_if_one_screen = true;
        o.no_init = true;
        o.chop = true;
    });
    let chop_numbers_tab4 = |names: &[&str]| {
        let files = files(names);
        with(|o| {
            o.chop = true;
            o.line_numbers = true;
            o.tab_width = 4;
            o.files = files;
        })
    };
    assert_argv(vec![
        // Unknown short flags (M) are ignored; R asks for colours, as
        // few shows them anyway.
        (&["-FRMXS"], fxs),
        // A value-taking flag takes the rest of the cluster, or else the
        // next word.
        (&["-SNx4"], chop_numbers_tab4(&[])),
        (&["-SNx", "4", "f"], chop_numbers_tab4(&["f"])),
        // `-!X` (less's reverse of a flag) is ignored.
        (&["-X", "-!X"], with(|o| o.no_init = true)),
        // less's flags that take a string swallow the rest of the word or
        // the next word, even one that looks like a flag, and are ignored;
        // the ones that take a number swallow the number only.
        (
            &["-Sj3N"],
            with(|o| {
                o.chop = true;
                o.line_numbers = true;
            }),
        ),
        // A tab width ends at its digits: the rest of the cluster is flags.
        (
            &["-x4S"],
            with(|o| {
                o.chop = true;
                o.tab_width = 4;
            }),
        ),
    ]);
    for flag in "bDhjkoOPtTyz#".chars().step_by(4) {
        let attached = format!("-{flag}12");
        let separate = format!("-{flag}");
        let only_the_file = with(|o| o.files = files(&["file"]));
        assert_eq!(
            argv(&[&attached, "file"]),
            Ok(only_the_file.clone()),
            "{attached}"
        );
        assert_eq!(
            argv(&[&separate, "val", "file"]),
            Ok(only_the_file),
            "{separate}"
        );
    }
}

#[test]
fn r_shows_the_codes_and_capital_r_the_colours_the_later_winning() {
    let raw = with(|o| o.raw_control_chars = true);
    // As in less, -r and -R are one setting: -R (colours, what few does
    // anyway) undoes an -r before it.
    assert_argv(vec![
        (&["--raw-control-chars"], raw.clone()),
        (&["-rR"], Options::default()),
        (&["--RAW-CONTROL-CHARS", "-r"], raw),
    ]);
    // `$LESS` and `$FEW` take them too, git's `LESS=FRX` asking for
    // colours; a later source undoes an earlier one.
    type Row<'a> = (Option<&'a str>, Option<&'a str>, &'a [&'a str], bool);
    let table: Vec<Row> = vec![
        (Some("r"), None, &[], true),
        (Some("-r"), Some("-R"), &[], false),
        (Some("FRX"), Some("-r"), &[], true),
        (Some("-r"), None, &["-R"], false),
    ];
    for (less, few, args, want) in table {
        let got = Options::parse(less, few, &os(args)).unwrap();
        assert_eq!(
            got.raw_control_chars, want,
            "LESS={less:?} FEW={few:?} {args:?}"
        );
    }
}

#[test]
fn start_commands_and_files_table() {
    let start = |cmds: Vec<StartCmd>| with(|o| o.start = cmds);
    let only_files = |names: &[&str]| with(|o| o.files = files(names));
    assert_argv(vec![
        (&["+5"], start(vec![StartCmd::Line(5)])),
        (
            &["+18446744073709551615"],
            start(vec![StartCmd::Line(u64::MAX)]),
        ),
        (&["+/a b/c"], start(vec![search("a b/c")])),
        (
            &["+3", "+G", "+/x", "+F"],
            start(vec![
                StartCmd::Line(3),
                StartCmd::End,
                search("x"),
                StartCmd::Follow,
            ]),
        ),
        // Empty patterns and a bare `+` are ignored.
        (&["-p", ""], Options::default()),
        (&["+/"], Options::default()),
        (&["+", "f"], only_files(&["f"])),
        // Files keep their order; `-` is a file; options after files
        // still apply.
        (
            &["a", "-S", "b", "c"],
            with(|o| {
                o.chop = true;
                o.files = files(&["a", "b", "c"]);
            }),
        ),
        (&["a", "-", "b"], only_files(&["a", "-", "b"])),
        // Everything after `--` is a file.
        (
            &["--", "-S", "--help", "--", "+G"],
            only_files(&["-S", "--help", "--", "+G"]),
        ),
    ]);
}

#[test]
fn argv_errors_are_reported_with_exact_messages() {
    use OptError::*;
    let s = |v: &str| v.to_owned();
    // One of each mistake, as it is said.
    let table: Vec<(&[&str], OptError, &str)> = vec![
        // An unknown long option, with its value left out of the message.
        (
            &["--foo=bar"],
            UnknownOption(s("--foo")),
            "few: unknown option --foo",
        ),
        // The start of more than one of less's names.
        (
            &["--quit"],
            AmbiguousOption(s("--quit")),
            "few: ambiguous option --quit",
        ),
        // Tab widths are 1..=255, digits only.
        (
            &["-x256"],
            NeedsNumber(s("-x")),
            "few: option -x needs a number between 1 and 255",
        ),
        (
            &["--tabs"],
            MissingValue(s("--tabs")),
            "few: option --tabs needs a value",
        ),
        (
            &["--help=1"],
            UnexpectedValue(s("--help")),
            "few: option --help takes no value",
        ),
        // Presets are case-sensitive.
        (
            &["--preset=Less"],
            BadPreset(s("Less")),
            "few: unknown preset Less (expected default or less)",
        ),
        // Line numbers from 1 to the largest u64.
        (
            &["+18446744073709551616"],
            BadStartCommand(s("+18446744073709551616")),
            "few: invalid start command +18446744073709551616",
        ),
        (
            &["--match-shift=0.5"],
            BadMatchShift(s("--match-shift")),
            "few: option --match-shift needs a number of columns or a \
             fraction like .5",
        ),
        (
            &["--images=Kitty"],
            BadImages,
            "few: --images takes auto, kitty, iterm2, sixel or off",
        ),
        (
            &["--csv-separator=\""],
            BadCsvSeparator,
            "few: --csv-separator takes auto, tab or one character that is \
             not a quote or a \
             line break",
        ),
        (
            &["--csv-header=Yes"],
            BadCsvHeader,
            "few: --csv-header takes auto, yes or no",
        ),
        (
            &["--markdown-opens", "Source"],
            BadMarkdownOpens(s("Source")),
            "few: --markdown-opens takes preview or source, not \"Source\"",
        ),
        (
            &["--table-row-height=5%"],
            BadPercent {
                option: s("--table-row-height"),
                value: s("5%"),
            },
            "few: --table-row-height takes a whole number from 1 to 100, \
             not \"5%\"",
        ),
        (
            &["--page-margin-cols=21"],
            BadMargin {
                option: s("--page-margin-cols"),
                value: s("21"),
                most: 20,
            },
            "few: --page-margin-cols takes a whole number from 0 to 20, \
             not \"21\"",
        ),
    ];
    for (args, want, message) in table {
        let got = argv(args).unwrap_err();
        assert_eq!(got, want, "{args:?}");
        assert_eq!(got.to_string(), message, "{args:?}");
    }
    // Valid environments do not excuse argv.
    assert_eq!(
        Options::parse(Some("-S"), Some("-N"), &os(&["--nope"])),
        Err(UnknownOption(s("--nope")))
    );
}

#[test]
fn long_names_are_matched_as_less_matches_them() {
    let chop = with(|o| o.chop = true);
    let smart = with(|o| o.case = Some(CaseOpt::Smart));
    let insensitive = with(|o| o.case = Some(CaseOpt::Insensitive));
    let no_lessopen = with(|o| o.lessopen = false);
    let only_the_file = with(|o| o.files = files(&["f"]));
    // What less 668 does with each, as `less NAME f` shows it.
    assert_argv(vec![
        // From an upper-case first letter on, case is ignored; less's
        // upper-case flag is taken where it has one (`--IGNORE-CASE` is
        // `-I`, `--ignore-case` `-i`).
        (&["--MOUSE", "f"], only_the_file.clone()),
        (&["--IGNORE-CASE"], insensitive.clone()),
        // The start of one name alone stands for it, in either case.
        (&["--chop"], chop),
        (&["--ign"], smart),
        (&["--IGN"], insensitive),
        (
            &["--match", "7"],
            with(|o| o.match_shift = MatchShift::Columns(7)),
        ),
        // A name of less that few handles is read in all of less's
        // spellings.
        (&["--no-lesso"], no_lessopen),
        // An abbreviation of an option with a value takes the value.
        // A whole name wins over a longer one it starts (`--tag-file`).
        (&["--tag", "x", "f"], only_the_file.clone()),
        // less's own options are ignored, with a value attached or in the
        // next word, which is no file.
        (
            &["--old-bot", "--shift=4", "--prompt", "-S", "f"],
            only_the_file,
        ),
        (
            &["--language", "c", "f", "--jump-target"],
            with(|o| {
                o.language = Some("c".to_owned());
                o.files = files(&["f"]);
            }),
        ),
    ]);
    let ambiguous = |name: &str| OptError::AmbiguousOption(name.to_owned());
    let unknown = |name: &str| OptError::UnknownOption(name.to_owned());
    for (name, want) in [
        ("--q", ambiguous("--q")),
        // Case is ignored only after an upper-case first letter.
        ("--qUIT-at-eof", unknown("--qUIT-at-eof")),
        // More than a whole name.
        ("--shift4", unknown("--shift4")),
        // few's own names are taken only as written.
        ("--No-animation", unknown("--No-animation")),
    ] {
        assert_eq!(argv(&[name, "f"]), Err(want), "{name}");
    }
    // In the environment an ambiguous name is dropped like any problem.
    assert_eq!(
        Options::parse(Some("--quit --Chop"), None, &[]),
        Ok(with(|o| o.chop = true))
    );
}

#[test]
fn a_plus_resets_the_flags_after_it_as_less_does() {
    let one_screen = with(|o| o.quit_if_one_screen = true);
    let no_init = with(|o| o.no_init = true);
    let both = with(|o| {
        o.quit_if_one_screen = true;
        o.no_init = true;
    });
    // git sets LESS=FRX; a pager command line then undoes some of it.
    for (less, args, want) in [
        (Some("FRX"), &["-+F"][..], no_init.clone()),
        (None, &["-NKr", "-+NKr"], Options::default()),
        (Some("-L"), &["-+L"], Options::default()),
        // Every flag after the plus is reset, up to the next dash; what
        // less 668 does with each, by whether it pages and on which screen.
        (Some("FX"), &["-+SF"], no_init.clone()),
        (Some("FX"), &["-+X-F"], one_screen.clone()),
        (Some("FX"), &["-+-F"], both.clone()),
        (None, &["-X-+F"], no_init),
        // A flag with a value takes it as usual (`-+x4` sets tab stops of
        // 4 in less).
        (None, &["-S", "-+Sx4"], with(|o| o.tab_width = 4)),
        // Any later setting wins, as with other flags.
        (None, &["-+S", "-S"], with(|o| o.chop = true)),
        // Unknown letters after it are ignored.
        (Some("FRX"), &["-+Z"], both),
        (None, &["-+F", "f"], with(|o| o.files = files(&["f"]))),
    ] {
        assert_eq!(
            Options::parse(less, None, &os(args)),
            Ok(want),
            "LESS={less:?} {args:?}"
        );
    }
    // In an environment variable, over an earlier one.
    assert_eq!(
        Options::parse(Some("-S -N"), Some("-+S"), &[]),
        Ok(with(|o| o.line_numbers = true))
    );
    // less reads `$LESS` as one cluster with spaces in it: a word without a
    // dash goes on resetting, and the next dashed word ends it.
    for (less, want) in [
        ("FX -+X F", Options::default()),
        ("-+X -F", one_screen.clone()),
    ] {
        assert_eq!(Options::parse(Some(less), None, &[]), Ok(want), "{less}");
    }
    // `$FEW` is read on its own.
    assert_eq!(Options::parse(Some("-+X"), Some("F"), &[]), Ok(one_screen));
}

#[test]
fn environment_words_are_lenient_table() {
    let tab = |n| with(|o| o.tab_width = n);
    let chop = with(|o| o.chop = true);
    let foo = with(|o| o.start = vec![search("foo")]);
    let one_screen_no_init = with(|o| {
        o.quit_if_one_screen = true;
        o.no_init = true;
    });
    let table: Vec<(&str, Options)> = vec![
        // Words split on any ASCII whitespace; quotes mean nothing.
        (
            "  -F\t-S\n -N  ",
            with(|o| {
                o.quit_if_one_screen = true;
                o.chop = true;
                o.line_numbers = true;
            }),
        ),
        // A pattern runs to a `$` like any string, spaces included.
        ("-p'a b'", with(|o| o.start = vec![search("'a b'")])),
        (
            "-pa b$ -S",
            with(|o| {
                o.start = vec![search("a b")];
                o.chop = true;
            }),
        ),
        // A word without a dash is a cluster (as git sets LESS=FRX), so
        // the environment never names files.
        ("FRX", one_screen_no_init),
        ("ac -S", chop.clone()),
        // As less reads it: no input preprocessor.
        (
            "FL",
            with(|o| {
                o.quit_if_one_screen = true;
                o.lessopen = false;
            }),
        ),
        // Nothing asks for help or the version from the environment.
        ("--help --version -? -V -S", chop.clone()),
        // Values, attached or separate.
        ("x4", tab(4)),
        ("-p foo", foo),
        // Anything wrong is dropped, keeping what came before.
        ("-x4 -xzz", tab(4)),
        (
            "-l rust",
            with(|o| {
                o.language = Some("rust".to_owned());
                o.language_from_env = true;
            }),
        ),
        // Unknown flags of either kind are ignored, with their values.
        ("--frobnicate -S", chop.clone()),
        ("-j5 -P?f%f$ -z-2 -S", chop),
        // few's own flags too.
    ];
    for (words, want) in table {
        assert_eq!(
            Options::parse(Some(words), None, &[]),
            Ok(want.clone()),
            "LESS={words:?}"
        );
        assert_eq!(
            Options::parse(None, Some(words), &[]),
            Ok(want),
            "FEW={words:?}"
        );
    }
}

/// What man-db puts in `$LESS` for its pager prompt.
const MAN_DB_LESS: &str = concat!(
    r"-ix8RmPm Manual page ls(1) ?ltline %lt?L/%L.:byte %bB?s/%s..?e ",
    r"(END):?pB %pB\%.. (press h for help or q to quit)$PM Manual page ",
    r"ls(1) ?ltline %lt?L/%L.:byte %bB?s/%s..?e (END):?pB %pB\%.. (press h ",
    r"for help or q to quit)$",
);

#[test]
fn a_prompt_in_the_environment_runs_to_its_dollar_sign() {
    let smart = |o: &mut Options| o.case = Some(CaseOpt::Smart);
    let table: Vec<(String, Options)> = vec![
        // man-db's string keeps -i, -x8 and -R (which undoes the -r before
        // it), and what follows the last `$` is read again.
        (
            format!("-r -x4 {MAN_DB_LESS} -N"),
            with(|o| {
                smart(o);
                o.line_numbers = true;
            }),
        ),
        (
            "-R -Ps?f%f:stdin. ?lt Line %lt.$".to_owned(),
            Options::default(),
        ),
        ("-PsLine %lt$ -S".to_owned(), with(|o| o.chop = true)),
        // less's long string options too; its other valued options take
        // one word.
        (
            "--prompt=a b -S$-N".to_owned(),
            with(|o| o.line_numbers = true),
        ),
        (
            "--tag-file a b -S$ -N".to_owned(),
            with(|o| o.line_numbers = true),
        ),
        ("--shift 4 -N".to_owned(), with(|o| o.line_numbers = true)),
        // A prompt without a dollar sign runs to the end.
        ("-N -Ps?f%f -S".to_owned(), with(|o| o.line_numbers = true)),
        // After a `$` the next option follows at once, as in less's own
        // example of two -D options.
        ("-Dnwb$Dsbw$-S".to_owned(), with(|o| o.chop = true)),
        // A backslash is nothing special until --use-backslash.
        (
            r"-PsCost \$5 -S$ -N".to_owned(),
            with(|o| {
                o.chop = true;
                o.line_numbers = true;
            }),
        ),
        (
            r"--use-backslash -PsCost \$5 -S$ -N".to_owned(),
            with(|o| o.line_numbers = true),
        ),
    ];
    for (value, want) in table {
        assert_eq!(
            Options::parse(Some(&value), None, &[]),
            Ok(want.clone()),
            "LESS={value:?}"
        );
        assert_eq!(
            Options::parse(None, Some(&value), &[]),
            Ok(want),
            "FEW={value:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_words_never_panic_and_file_names_survive() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let name = OsString::from_vec(vec![b'f', 0xff, b'g']);
    let o = Options::parse(None, None, std::slice::from_ref(&name)).unwrap();
    assert_eq!(o.files[0].as_os_str().as_bytes(), name.as_bytes());
    // Option words are read with U+FFFD for the bad bytes.
    let word = |bytes: &[u8]| [OsString::from_vec(bytes.to_vec())];
    assert_eq!(
        Options::parse(None, None, &word(b"-\xffS")),
        Ok(with(|o| o.chop = true))
    );
    assert_eq!(
        Options::parse(None, None, &word(b"--\xff")),
        Err(OptError::UnknownOption("--\u{fffd}".into()))
    );
    assert_eq!(
        Options::parse(None, None, &word(b"+\xff")),
        Err(OptError::BadStartCommand("+\u{fffd}".into()))
    );
}

/// Every long flag has a config key (the template's "Same as:" lines name it)
/// or is on the command-line-only list, so a new flag cannot be left out of
/// the config file by accident. The flags come from the parser itself: its
/// switches, and the names its long options are matched on.
#[test]
fn every_long_flag_has_a_config_key_or_is_command_line_only() {
    let command_line_only = [
        // Commands that print or write something and exit; they are not
        // settings.
        "help",
        "version",
        "list-languages",
        "list-syntax-themes",
        "config-file",
        "generate-config-file",
        // Diagnostics for developers.
        "debug",
        "debug-stats",
        "panic-test",
        // They name what one run shows, not a standing preference.
        "language",
        "format",
        // How less reads a string in `$LESS`, not a setting of few's.
        "use-backslash",
    ];
    // The names `own_long_option` matches on, as the parser's source writes
    // them.
    let source = include_str!("mod.rs");
    let body = &source[source
        .find("fn own_long_option(")
        .expect("the parser's long options")..];
    let body = &body[..body.find("\n    }\n").expect("its end")];
    let matched = body.lines().filter_map(|line| {
        let name = line.trim_start().strip_prefix('"')?.split('"').next()?;
        line.contains("=>").then_some(name)
    });
    // The flags the template says a key is the same as: each "Same as:" line
    // and the comment lines continuing it.
    let mut same_as = String::new();
    let mut in_same_as = false;
    for line in crate::TEMPLATE.lines() {
        let comment = line.strip_prefix('#').unwrap_or("");
        if let Some(rest) = comment.trim_start().strip_prefix("Same as:") {
            in_same_as = true;
            same_as.push_str(rest);
            same_as.push(' ');
        } else if in_same_as && comment.starts_with("   ") {
            same_as.push_str(comment);
            same_as.push(' ');
        } else {
            in_same_as = false;
        }
    }
    let documented: Vec<&str> = same_as
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter_map(|word| word.strip_prefix("--"))
        .collect();
    let flags: Vec<&str> = SWITCHES
        .iter()
        .flat_map(|s| s.long.iter().copied())
        .chain(matched)
        .collect();
    assert!(
        flags.contains(&"tabs") && flags.contains(&"markdown-opens"),
        "{flags:?}"
    );
    for flag in flags {
        let listed = command_line_only.contains(&flag);
        let has_key = documented.contains(&flag);
        assert!(
            listed != has_key,
            "--{flag} must be either a config key's flag or on the \
             command-line-only list \
             (listed: {listed}, has a key: {has_key})"
        );
    }
}
