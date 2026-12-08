use super::*;
use crate::{CaseOpt, Options, Preset, StartCmd};
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::ffi::OsString;

fn os(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// The options from a config file alone, and the problems found in it.
fn from_file(text: &str) -> (Options, Vec<String>) {
    let (config, errors) = Config::parse(text);
    let opts = Options::parse_with_config(None, &config, None, &[]).unwrap();
    (opts, errors.iter().map(ToString::to_string).collect())
}

/// The options from a config file that has no mistakes.
fn clean(text: &str) -> Options {
    let (opts, errors) = from_file(text);
    assert!(errors.is_empty(), "{text:?}: {errors:?}");
    opts
}

fn flags(args: &[&str]) -> Options {
    Options::parse(None, None, &os(args)).unwrap()
}

/// The three sources and argv around one config file.
fn layered(
    less: Option<&str>,
    file: &str,
    few: Option<&str>,
    args: &[&str],
) -> Options {
    let (config, errors) = Config::parse(file);
    assert!(errors.is_empty(), "{file:?}: {errors:?}");
    Options::parse_with_config(less, &config, few, &os(args)).unwrap()
}

#[test]
fn every_key_sets_what_its_flag_sets() {
    let table: &[(&str, &[&str])] = &[
        ("line-numbers = true", &["-N"]),
        ("wrap = false", &["-S"]),
        ("wordwrap = true", &["--wordwrap"]),
        ("tab-width = 4", &["-x4"]),
        ("match-shift = 10", &["--match-shift=10"]),
        ("match-shift = 0.5", &["--match-shift=.5"]),
        ("scrollbar = true", &["--scrollbar"]),
        ("edge-fade = false", &["--no-edge-fade"]),
        ("status-line = false", &["--no-status-line"]),
        ("hints = false", &["--no-hints"]),
        ("keys-line = false", &["--no-keys-line"]),
        ("progress = false", &["--no-progress"]),
        ("title = false", &["--no-title"]),
        ("links = false", &["--no-links"]),
        ("animation = false", &["--no-animation"]),
        ("mouse = false", &["--no-mouse"]),
        ("case = \"smart\"", &["-i"]),
        ("quit-if-one-screen = true", &["-F"]),
        ("keep-screen-on-exit = true", &["-X"]),
        ("quit-on-ctrl-c = true", &["-K"]),
        ("preset = \"less\"", &["--preset", "less"]),
        ("syntax-theme = \"Nord\"", &["--syntax-theme", "Nord"]),
        ("images = \"kitty\"", &["--images=kitty"]),
        ("image-scale = 3", &["--image-scale", "3"]),
        ("csv-separator = \"tab\"", &["--csv-separator=tab"]),
        ("csv-header = \"yes\"", &["--csv-header=yes"]),
        ("table-column-width = 100", &["--table-column-width=100"]),
        ("table-row-height = 0x10", &["--table-row-height=16"]),
        ("table-stripes = true", &["--table-stripes"]),
        ("article = true", &["--article"]),
        ("markdown-opens = \"source\"", &["--markdown-opens=source"]),
        ("page-margin-rows = 10", &["--page-margin-rows=10"]),
        ("page-margin-cols = 20", &["--page-margin-cols=20"]),
        ("raw-control-chars = true", &["-r"]),
        ("lessopen = false", &["-L"]),
    ];
    for (line, args) in table {
        let from_flags = flags(args);
        assert_eq!(clean(line), from_flags, "{line} vs {args:?}");
    }
}

#[test]
fn the_file_sits_between_less_and_few() {
    let file_off = "quit-if-one-screen = false";
    let opts = layered(Some("-F -S"), file_off, None, &[]);
    assert!(!opts.quit_if_one_screen, "the file beats $LESS");
    assert!(opts.chop, "keys the file does not set keep $LESS's value");

    // git's own spelling, with no dash.
    let opts = layered(Some("FRX"), file_off, None, &[]);
    assert!(
        !opts.quit_if_one_screen && opts.no_init,
        "the file beats git's LESS=FRX"
    );

    let opts = layered(Some("-F -S"), file_off, Some("-F"), &[]);
    assert!(opts.quit_if_one_screen, "$FEW beats the file");

    // The command line has the last word, in either direction.
    let opts = layered(None, "tab-width = 4", Some("-x3"), &["-x6"]);
    assert_eq!(opts.tab_width, 6);
    let opts = layered(Some("-i"), "", Some("-I"), &["-i"]);
    assert_eq!(opts.case, Some(CaseOpt::Smart));

    // Start commands add up in source order.
    let opts = layered(Some("+5"), "", Some("+G"), &["+F"]);
    assert_eq!(
        opts.start,
        [StartCmd::Line(5), StartCmd::End, StartCmd::Follow]
    );

    // "auto" is a choice of its own: it undoes what $LESS chose.
    let auto = "images = \"auto\"\nimage-scale = \"auto\"";
    let opts = layered(Some("--images=off --image-scale=2"), auto, None, &[]);
    assert_eq!(opts, Options::default());
}

#[test]
fn every_kind_of_value_mistake_has_its_reason() {
    let table: &[(&str, &str)] = &[
        ("wrap = 1", "wrap: expected true or false"),
        (
            "preset = \"vim\"",
            "preset: expected \"default\" or \"less\"",
        ),
        (
            "tab-width = 256",
            "tab-width: expected a number from 1 to 255",
        ),
        (
            "match-shift = 1.5",
            "match-shift: expected a number of columns or a fraction like \
             0.5",
        ),
        (
            "case = \"Smart\"",
            "case: expected \"sensitive\", \"smart\" or \"insensitive\"",
        ),
        (
            "syntax-theme = 5",
            "syntax-theme: expected a name in quotes",
        ),
        (
            "images = \"Kitty\"",
            "images: expected \"auto\", \"kitty\", \"iterm2\", \"sixel\" or \
             \"off\"",
        ),
        (
            "csv-separator = \"ab\"",
            "csv-separator: expected \"auto\", \"tab\" or one character that \
             is not a quote or a line break",
        ),
        (
            "csv-header = \"maybe\"",
            "csv-header: expected \"auto\", \"yes\" or \"no\"",
        ),
        (
            "table-column-width = 101",
            "table-column-width: expected a whole number from 1 to 100",
        ),
        (
            "page-margin-rows = 11",
            "page-margin-rows: expected a whole number from 0 to 10",
        ),
        (
            "image-scale = 4",
            "image-scale: expected \"auto\" or a number from 1 to 3",
        ),
        (
            "markdown-opens = \"Preview\"",
            "markdown-opens: expected \"preview\" or \"source\"",
        ),
        ("Wrap = true", "Wrap: unknown setting"),
        (
            "[looks]\nscrollbar = true",
            "looks: settings go at the top, not in sections",
        ),
    ];
    for (text, want) in table {
        let (opts, errors) = from_file(text);
        assert_eq!(errors, [format!("few.toml:1: {want}")], "{text}");
        assert_eq!(
            opts,
            Options::default(),
            "{text}: a mistake sets nothing"
        );
    }
}

#[test]
fn a_syntax_error_discards_the_whole_file() {
    let (config, errors) = Config::parse("line-numbers = true\nwrap = \n");
    assert_eq!(errors.len(), 1);
    let shown = errors[0].to_string();
    assert!(shown.starts_with("few.toml:2: "), "{shown}");
    assert_eq!(errors[0].key, None);
    assert_eq!(
        Options::parse_with_config(None, &config, None, &[]).unwrap(),
        Options::default()
    );
}

/// The settings of the template, uncommented: the lines that look like
/// `# key = value`.
fn uncommented_template() -> String {
    TEMPLATE
        .lines()
        .map(|line| match setting_line(line) {
            Some(setting) => setting.to_owned(),
            None => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn setting_line(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("# ")?;
    let (key, _) = rest.split_once(" = ")?;
    let is_key = !key.is_empty()
        && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
    is_key.then_some(rest)
}

#[test]
fn the_template_uncommented_is_the_default() {
    let (config, errors) = Config::parse(&uncommented_template());
    assert!(errors.is_empty(), "{errors:?}");
    let mut got =
        Options::parse_with_config(None, &config, None, &[]).unwrap();
    let mut want = Options::default();
    // The default case and keys line depend on the preset; the template
    // shows the default preset's: smart, and the keys line shown.
    assert_eq!(got.preset, Preset::Default);
    assert_eq!(got.case, Some(CaseOpt::Smart));
    assert_eq!(want.case, None);
    got.case = None;
    want.case = None;
    assert_eq!(got.keys_line, Some(true));
    assert_eq!(want.keys_line, None);
    assert!(want.keys_line_asked_or_preset());
    got.keys_line = None;
    assert_eq!(got, want);
}

#[test]
fn every_key_is_in_the_template_once() {
    let in_template: Vec<&str> = TEMPLATE
        .lines()
        .filter_map(setting_line)
        .map(|s| s.split_once(" = ").unwrap().0)
        .collect();
    let unique: BTreeSet<&str> = in_template.iter().copied().collect();
    assert_eq!(
        unique.len(),
        in_template.len(),
        "a key appears twice: {in_template:?}"
    );
    let keys: BTreeSet<&str> = Config::keys().iter().copied().collect();
    assert_eq!(unique, keys);
    assert_eq!(Config::keys().len(), keys.len(), "keys() repeats a key");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Any text is answered with settings and errors, never a panic, and
    /// every line number points into the text.
    #[test]
    fn any_text_is_handled(text in "\\PC{0,200}") {
        let (config, errors) = Config::parse(&text);
        let lines = u32::try_from(text.lines().count().max(1)).unwrap();
        for error in &errors {
            if let Some(line) = error.line {
                prop_assert!(
                    (1..=lines + 1).contains(&line),
                    "{error} in {text:?}"
                );
            }
        }
        let _ = Options::parse_with_config(None, &config, None, &[]).unwrap();
    }

}

#[test]
fn a_syntax_theme_the_caller_does_not_know_is_dropped_with_its_line() {
    let (mut config, errors) =
        Config::parse("tab-width = 4\n\nsyntax-theme = \"nosuch\"\n");
    assert!(errors.is_empty());
    let mut asked = Vec::new();
    let error = config.check_syntax_theme(|name| {
        asked.push(name.to_owned());
        false
    });
    assert_eq!(asked, ["nosuch"]);
    assert_eq!(
        error.map(|e| e.to_string()).as_deref(),
        Some(
            "few.toml:3: syntax-theme: unknown theme \"nosuch\" \
             (few --list-syntax-themes shows them)"
        )
    );
    let opts = Options::parse_with_config(None, &config, None, &[]).unwrap();
    assert_eq!(opts.syntax_theme, "ansi");
    assert_eq!(opts.tab_width, 4, "the other keys stay");
    // A file without the key is not asked at all.
    let (mut config, _) = Config::parse("tab-width = 4\n");
    assert!(config.check_syntax_theme(|_| unreachable!()).is_none());
}

#[test]
fn encoding_reads_from_argv_the_environment_and_the_config() {
    use encoding_rs::{Encoding, KOI8_R, UTF_16LE, WINDOWS_1251};
    type Read = Result<Option<&'static Encoding>, String>;
    let refused = |name: &str| {
        format!(
            "few: --encoding takes auto or a name such as windows-1251, \
             not \"{name}\""
        )
    };
    let table: &[(&[&str], Read)] = &[
        (&["--encoding=windows-1251"], Ok(Some(WINDOWS_1251))),
        (&["--encoding", "cp1251"], Ok(Some(WINDOWS_1251))),
        (&["--encoding=UTF-16"], Ok(Some(UTF_16LE))),
        (&["--encoding=koi8-r", "--encoding=auto"], Ok(None)),
        (&["--encoding=koi8-r", "--encoding=AUTO"], Ok(None)),
        (&["--encoding=nope"], Err(refused("nope"))),
        // A label for the replacement encoding, which reads no text.
        (&["--encoding=iso-2022-kr"], Err(refused("iso-2022-kr"))),
    ];
    for (args, want) in table {
        let got = Options::parse(None, None, &os(args))
            .map(|opts| opts.encoding)
            .map_err(|e| e.to_string());
        assert_eq!(&got, want, "{args:?}");
    }

    // In the environment a mistake is dropped and the rest goes on.
    let opts = Options::parse(None, Some("--encoding=nope --scrollbar"), &[])
        .unwrap();
    assert_eq!((opts.encoding, opts.scrollbar), (None, true));

    assert_eq!(clean("encoding = \"koi8-r\"").encoding, Some(KOI8_R));
    assert_eq!(clean("encoding = \"Auto\"").encoding, None);
    let (opts, errors) = from_file("encoding = \"nope\"");
    assert_eq!(opts.encoding, None);
    assert_eq!(
        errors,
        ["few.toml:1: encoding: expected \"auto\" or a name such as \
             koi8-r"]
    );
}
