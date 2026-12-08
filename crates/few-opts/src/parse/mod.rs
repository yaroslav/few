//! Option grammar: `$LESS` < `few.toml` < `$FEW` < argv, applied onto one
//! [`Options`].
//!
//! Environment values are split on ASCII whitespace; quoting is **not**
//! supported there, except that, as in less, the value of an option that
//! takes a string (`-P`, `-D`, `-k`, `-o`, `-O`, `-t`, `-T`, `-p`, and
//! the long `--prompt`, `--pattern`, `--tag` and the like) runs to the
//! next `$` or the end, spaces included. Problems in environment values are
//! ignored silently, and so are the options that only ask for help or the
//! version there. Problems in argv are reported as [`OptError`].

use std::borrow::Cow;
use std::ffi::OsString;
use std::path::PathBuf;
use std::slice;

use crate::{CaseOpt, Config, MatchShift, OptError, Options, StartCmd};
use less_names::Match;

mod less_names;

/// A flag that takes no value: less's letter, its long names, what it sets.
pub(crate) struct Switch {
    short: Option<char>,
    long: &'static [&'static str],
    pub(crate) set: fn(&mut Options),
    /// Puts the flag's setting back to the default (`-+F`): copies it from
    /// the second options. Only flags with a letter have one.
    reset: Option<fn(&mut Options, &Options)>,
}

/// Every flag that takes no value. The value-taking ones (`-x`/`--tabs`,
/// `-p`, `-l`, `--preset`, ...) are read where they appear in the grammar.
// Kept as a table, one flag per row; rustfmt would break the longer rows.
#[rustfmt::skip]
const SWITCHES: &[Switch] = &[
    Switch::lettered('F', &["quit-if-one-screen"],
        |o| o.quit_if_one_screen = true,
        |o, d| o.quit_if_one_screen = d.quit_if_one_screen),
    Switch::lettered('X', &["no-init"],
        |o| o.no_init = true,
        |o, d| o.no_init = d.no_init),
    Switch::lettered('S', &["chop-long-lines"],
        |o| o.chop = true,
        |o, d| o.chop = d.chop),
    Switch::lettered('N', &["LINE-NUMBERS", "number"],
        |o| o.line_numbers = true,
        |o, d| o.line_numbers = d.line_numbers),
    Switch::lettered('i', &["ignore-case"],
        |o| o.case = Some(CaseOpt::Smart),
        |o, d| o.case = d.case),
    Switch::lettered('I', &["IGNORE-CASE"],
        |o| o.case = Some(CaseOpt::Insensitive),
        |o, d| o.case = d.case),
    Switch::lettered('K', &["quit-on-intr"],
        |o| o.quit_on_intr = true,
        |o, d| o.quit_on_intr = d.quit_on_intr),
    Switch::lettered('r', &["raw-control-chars"],
        |o| o.raw_control_chars = true,
        |o, d| o.raw_control_chars = d.raw_control_chars),
    // What few does anyway; as in less, it undoes an `-r` before it.
    Switch::lettered('R', &["RAW-CONTROL-CHARS"],
        |o| o.raw_control_chars = false,
        |o, d| o.raw_control_chars = d.raw_control_chars),
    Switch::lettered('L', &["no-lessopen"],
        |o| o.lessopen = false,
        |o, d| o.lessopen = d.lessopen),
    Switch::lettered('V', &["version"],
        |o| o.version = true,
        |o, d| o.version = d.version),
    Switch::lettered('?', &["help"],
        |o| o.help = true,
        |o, d| o.help = d.help),
    Switch::new(None, &["wordwrap"],             |o| o.wordwrap = true),
    Switch::new(None, &["no-animation"],         |o| o.animation = false),
    Switch::new(None, &["no-mouse"],             |o| o.mouse = false),
    Switch::new(None, &["no-hints"],             |o| o.hints = false),
    Switch::new(None, &["no-progress"],          |o| o.progress = false),
    Switch::new(None, &["no-title"],             |o| o.title = false),
    Switch::new(None, &["no-edge-fade"],         |o| o.edge_fade = false),
    Switch::new(None, &["no-status-line"],       |o| o.status_line = false),
    Switch::new(None, &["keys-line"],
        |o| o.keys_line = Some(true)),
    Switch::new(None, &["no-keys-line"],
        |o| o.keys_line = Some(false)),
    Switch::new(None, &["no-links"],             |o| o.links = false),
    Switch::new(None, &["list-languages"],       |o| o.list_languages = true),
    Switch::new(None, &["list-syntax-themes"],
        |o| o.list_syntax_themes = true),
    Switch::new(None, &["config-file"],          |o| o.config_file = true),
    Switch::new(None, &["generate-config-file"],
        |o| o.generate_config_file = true),
    Switch::new(None, &["scrollbar"],            |o| o.scrollbar = true),
    Switch::new(None, &["table-stripes"],        |o| o.table_stripes = true),
    Switch::new(None, &["article"],              |o| o.article = true),
    Switch::new(None, &["debug"],                |o| o.debug = true),
    Switch::new(None, &["debug-stats"],          |o| o.debug_stats = true),
    // Debug builds only: a release build treats `--panic-test` as unknown.
    #[cfg(debug_assertions)]
    Switch::new(None, &["panic-test"],           |o| o.panic_test = true),
];

impl Switch {
    /// Less's letter (if it has one), the long names, and what the flag sets.
    const fn new(
        short: Option<char>,
        long: &'static [&'static str],
        set: fn(&mut Options),
    ) -> Switch {
        Switch {
            short,
            long,
            set,
            reset: None,
        }
    }

    /// A flag with a letter, which `-+LETTER` resets with `reset`.
    const fn lettered(
        letter: char,
        long: &'static [&'static str],
        set: fn(&mut Options),
        reset: fn(&mut Options, &Options),
    ) -> Switch {
        Switch {
            short: Some(letter),
            long,
            set,
            reset: Some(reset),
        }
    }

    /// The switch for less's letter, as in `-S`.
    fn by_letter(letter: char) -> Option<&'static Switch> {
        SWITCHES.iter().find(|s| s.short == Some(letter))
    }

    /// The switch with this long name, as in `--chop-long-lines`.
    pub(crate) fn by_name(name: &str) -> Option<&'static Switch> {
        SWITCHES.iter().find(|s| s.long.contains(&name))
    }
}

/// Short flags of less that take a string, which few ignores. In the
/// environment the string runs to a `$`.
const IGNORED_STRING_FLAGS: &str = "DkoOPtT";
// `p` (a start search) takes a string too, read where it appears below.

/// Short flags of less that take a number (`-j.5`, `-z-3`, `-#8`), which
/// few ignores. Only the number belongs to the flag: the rest of the
/// cluster goes on being flags, as in `-b3N`.
const IGNORED_NUMBER_FLAGS: &str = "bhjyz#";

/// The length of the number at the start of `rest`: an optional minus,
/// then digits, points and commas (`4,8` are tab stops).
fn number_len(rest: &str) -> usize {
    let sign = usize::from(rest.starts_with('-'));
    sign + rest[sign..]
        .bytes()
        .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b','))
        .count()
}

/// `text` up to its first `$`, and the length read, the `$` included. With
/// `backslash`, a backslash takes the next character literally, so `\$`
/// does not end it.
fn up_to_dollar(text: &str, backslash: bool) -> (String, usize) {
    let mut value = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '$' => return (value, at + 1),
            '\\' if backslash => match chars.next() {
                Some((_, literal)) => value.push(literal),
                None => value.push(c),
            },
            _ => value.push(c),
        }
    }
    (value, text.len())
}

/// `text` with each backslash removed and the character after it taken
/// literally (what `--use-backslash` asks of option strings).
fn unescaped(text: &str) -> String {
    let (value, _) = up_to_dollar(&text.replace('$', "\\$"), true);
    value
}

impl Options {
    /// Merges `$LESS`, `$FEW` and argv, in that order of precedence.
    ///
    /// Start commands from the environments come before those from argv;
    /// files only ever come from argv.
    ///
    /// # Errors
    ///
    /// The first problem in `args`. Problems in the environment are ignored.
    pub fn parse(
        less_env: Option<&str>,
        few_env: Option<&str>,
        args: &[OsString],
    ) -> Result<Options, OptError> {
        Self::parse_with_config(less_env, &Config::default(), few_env, args)
    }

    /// Merges `$LESS`, the settings of the config file, `$FEW` and argv,
    /// in that order of precedence.
    ///
    /// # Errors
    ///
    /// The first problem in `args`. Problems in the environment are ignored,
    /// and `config` holds only settings that were already checked.
    pub fn parse_with_config(
        less_env: Option<&str>,
        config: &Config,
        few_env: Option<&str>,
        args: &[OsString],
    ) -> Result<Options, OptError> {
        let mut opts = Options::default();
        apply_env(&mut opts, less_env);
        config.apply(&mut opts);
        apply_env(&mut opts, few_env);
        Pass::argv(&mut opts, args).run()?;
        Ok(opts)
    }

    /// Searches for `pattern` at startup; an empty pattern is ignored.
    fn push_search(&mut self, pattern: &str) {
        if !pattern.is_empty() {
            self.start.push(StartCmd::Search(pattern.to_owned()));
        }
    }

    /// A `+` command: `+N`, `+/PATTERN`, `+G` or `+F`. A bare `+` is ignored.
    fn push_start_command(&mut self, word: &str) -> Result<(), OptError> {
        let cmd = &word[1..];
        let bad = || OptError::BadStartCommand(word.to_owned());
        match cmd {
            "" => {}
            "G" => self.start.push(StartCmd::End),
            "F" => self.start.push(StartCmd::Follow),
            _ if cmd.starts_with('/') => self.push_search(&cmd[1..]),
            _ if cmd.bytes().all(|b| b.is_ascii_digit()) => {
                match cmd.parse::<u64>() {
                    Ok(n) if n >= 1 => self.start.push(StartCmd::Line(n)),
                    _ => return Err(bad()),
                }
            }
            _ => return Err(bad()),
        }
        Ok(())
    }
}

/// Applies an environment variable's flags. Never fails: in the environment a
/// problem only drops its word.
fn apply_env(opts: &mut Options, value: Option<&str>) {
    let _ = Pass::env(opts, value.unwrap_or_default()).run();
}

/// The words of a walk: argv's, or an environment variable's text, which
/// the walk cuts into words itself because an option's string may run past
/// whitespace.
enum Words<'a> {
    Argv(slice::Iter<'a, OsString>),
    Env { text: &'a str, at: usize },
}

/// One left-to-right walk over argv, or over one environment variable.
///
/// In argv (`strict`) a problem ends the walk and is returned, and a word
/// that is not an option names a file. In the environment a problem drops
/// its word, a bare word is a cluster of short flags (as in git's
/// `LESS=FRX`), no word names a file, and `-?`, `-V`, `--help` and
/// `--version` do nothing.
struct Pass<'a> {
    opts: &'a mut Options,
    words: Words<'a>,
    /// Where the word being read starts in the environment's text.
    word_start: usize,
    strict: bool,
    /// Flags read now are put back to their defaults rather than set: after
    /// `-+`, up to the next dash. less reads its environment variable as one
    /// cluster with spaces in it, so a word without a dash there goes on
    /// resetting.
    resetting: bool,
    /// `--use-backslash` was read: in an option's string a backslash takes
    /// the next character literally, so `\$` is a dollar sign in it.
    backslash: bool,
}

impl<'a> Pass<'a> {
    fn argv(opts: &'a mut Options, words: &'a [OsString]) -> Pass<'a> {
        Pass {
            opts,
            words: Words::Argv(words.iter()),
            word_start: 0,
            strict: true,
            resetting: false,
            backslash: false,
        }
    }

    fn env(opts: &'a mut Options, text: &'a str) -> Pass<'a> {
        Pass {
            opts,
            words: Words::Env { text, at: 0 },
            word_start: 0,
            strict: false,
            resetting: false,
            backslash: false,
        }
    }

    /// The next word: its text, and, in argv, the word as it was given.
    fn next_word(&mut self) -> Option<(Cow<'a, str>, Option<&'a OsString>)> {
        match &mut self.words {
            Words::Argv(words) => {
                let word = words.next()?;
                Some((word.to_string_lossy(), Some(word)))
            }
            Words::Env { text, at } => {
                let rest = &text[*at..];
                let blanks = rest.len()
                    - rest
                        .trim_start_matches(|c: char| c.is_ascii_whitespace())
                        .len();
                let start = *at + blanks;
                let word = text[start..]
                    .split(|c: char| c.is_ascii_whitespace())
                    .next()
                    .filter(|word| !word.is_empty())?;
                self.word_start = start;
                *at = start + word.len();
                Some((Cow::Borrowed(word), None))
            }
        }
    }

    /// Applies every word. After `--`, the rest of argv are files and the
    /// rest of an environment variable is dropped.
    fn run(mut self) -> Result<(), OptError> {
        while let Some((text, word)) = self.next_word() {
            if text == "--" {
                break;
            }
            let result = if let Some(long) = text.strip_prefix("--") {
                self.resetting = false;
                self.long_option(long)
            } else if text.len() > 1 && text.starts_with('-') {
                self.short_cluster(&text)
            } else if text.starts_with('+') {
                self.opts.push_start_command(&text)
            } else if let Some(word) = word {
                self.opts.files.push(PathBuf::from(word));
                Ok(())
            } else {
                self.short_cluster(&text)
            };
            if self.strict {
                result?;
            }
        }
        if let Words::Argv(rest) = self.words {
            self.opts.files.extend(rest.map(PathBuf::from));
        }
        Ok(())
    }

    /// `attached`, else the next word.
    fn value(&mut self, attached: Option<&str>) -> Option<String> {
        match attached {
            Some(value) => Some(value.to_owned()),
            None => self.next_word().map(|(text, _)| text.into_owned()),
        }
    }

    /// `attached`, else the next word; with neither, `flag` is missing its
    /// value.
    fn required(
        &mut self,
        attached: Option<&str>,
        flag: &str,
    ) -> Result<String, OptError> {
        self.value(attached)
            .ok_or_else(|| OptError::MissingValue(flag.to_owned()))
    }

    /// The string of an option taking one, whose letter ended at `after` in
    /// `cluster`. In argv it is the rest of the word, else the next word.
    /// In the environment it is everything up to the next `$` or the end,
    /// spaces included, and the walk goes on after it.
    fn string(&mut self, cluster: &str, after: usize) -> String {
        if matches!(self.words, Words::Env { .. }) {
            return self.env_string(self.word_start + after);
        }
        let rest = &cluster[after..];
        let value = self
            .value((!rest.is_empty()).then_some(rest))
            .unwrap_or_default();
        if self.backslash {
            unescaped(&value)
        } else {
            value
        }
    }

    /// The environment's text from `from` up to the next `$`; the walk goes
    /// on after it.
    fn env_string(&mut self, from: usize) -> String {
        let Words::Env { text, at } = &mut self.words else {
            return String::new();
        };
        let (value, read) = up_to_dollar(&text[from..], self.backslash);
        *at = from + read;
        value
    }

    /// Short flags, as in `-FRX` (or `FRX` in the environment). A flag that
    /// takes a value takes the rest of the cluster, or else the next word;
    /// a string runs to a `$` in the environment, and a number is only its
    /// digits, so `-x8R` is a tab width and `-R`.
    ///
    /// As in less, a dash followed by `+` puts every flag after it back to
    /// its default instead of setting it, up to the next dash: `-+XF`
    /// resets both, `-+X-F` resets X and sets F. A flag with a value takes
    /// its value either way.
    fn short_cluster(&mut self, cluster: &str) -> Result<(), OptError> {
        // `-!F` (the reverse of a flag) is not supported, so ignored.
        if cluster.trim_start_matches('-').starts_with('!') {
            return Ok(());
        }
        let mut letters = cluster.char_indices().peekable();
        while let Some((at, c)) = letters.next() {
            if c == '-' {
                self.resetting =
                    letters.next_if(|&(_, c)| c == '+').is_some();
                continue;
            }
            if let Some(switch) = Switch::by_letter(c) {
                if !self.strict && matches!(c, '?' | 'V') {
                    // Nothing to answer in the environment.
                } else if !self.resetting {
                    (switch.set)(self.opts);
                } else if let Some(reset) = switch.reset {
                    reset(self.opts, &Options::default());
                }
                continue;
            }
            let after = at + c.len_utf8();
            let rest = &cluster[after..];
            let attached = (!rest.is_empty()).then_some(rest);
            match c {
                'x' | 'b' | 'h' | 'j' | 'y' | 'z' | '#'
                    if attached.is_some() =>
                {
                    let len = number_len(rest);
                    if c == 'x' {
                        let number =
                            if len == 0 { rest } else { &rest[..len] };
                        self.opts.tab_width = parse_tab_width("-x", number)?;
                    }
                    // The rest of the cluster is flags again.
                    while letters.next_if(|&(i, _)| i < after + len).is_some()
                    {
                    }
                }
                'x' => {
                    let value = self.required(None, "-x")?;
                    self.opts.tab_width = parse_tab_width("-x", &value)?;
                    return Ok(());
                }
                'l' => {
                    self.opts.language = Some(self.required(attached, "-l")?);
                    self.opts.language_from_env = !self.strict;
                    return Ok(());
                }
                'p' => {
                    let value = if self.strict {
                        self.required(attached, "-p")?
                    } else {
                        self.string(cluster, after).trim_start().to_owned()
                    };
                    self.opts.push_search(&value);
                    return Ok(());
                }
                c if IGNORED_NUMBER_FLAGS.contains(c) => {
                    let _ = self.value(attached);
                    return Ok(());
                }
                c if IGNORED_STRING_FLAGS.contains(c) => {
                    let _ = self.string(cluster, after);
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// A long option after its `--`. A value is attached with `=` (even an
    /// empty one), or else is the next word.
    ///
    /// few's own names are taken as written. Any other is matched against
    /// less's names as less matches them: the start of one name alone
    /// stands for it, and from an upper-case first letter on case is
    /// ignored. less's options that few lacks are ignored, with their
    /// value.
    fn long_option(&mut self, body: &str) -> Result<(), OptError> {
        let (name, attached) = match body.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (body, None),
        };
        let flag = format!("--{name}");
        if self.own_long_option(name, &flag, attached)? {
            return Ok(());
        }
        match less_names::find(name) {
            Match::One { name, takes_value } => {
                if !self.own_long_option(name, &flag, attached)?
                    && takes_value
                {
                    if !self.strict && less_names::is_string(name) {
                        // Past `--NAME=`, or else past the name and its
                        // space: up to a `$`, as less reads it.
                        let from = match attached {
                            Some(_) => {
                                self.word_start + 2 + body.len()
                                    - attached.map_or(0, str::len)
                            }
                            None => match self.words {
                                Words::Env { at, .. } => at,
                                Words::Argv(_) => 0,
                            },
                        };
                        let _ = self.env_string(from);
                    } else {
                        let _ = self.value(attached);
                    }
                }
                Ok(())
            }
            Match::Ambiguous => Err(OptError::AmbiguousOption(flag)),
            Match::Nothing => Err(OptError::UnknownOption(flag)),
        }
    }

    /// Applies few's long option of exactly this `name`; `false` when
    /// few has none by it. `flag` is the option as typed, for messages.
    fn own_long_option(
        &mut self,
        name: &str,
        flag: &str,
        attached: Option<&str>,
    ) -> Result<bool, OptError> {
        if let Some(switch) = Switch::by_name(name) {
            if attached.is_some() {
                return Err(OptError::UnexpectedValue(flag.to_owned()));
            }
            if self.strict || !matches!(name, "help" | "version") {
                (switch.set)(self.opts);
            }
            return Ok(true);
        }
        match name {
            "use-backslash" => self.backslash = true,
            "tabs" => {
                let value = self.required(attached, flag)?;
                self.opts.tab_width = parse_tab_width(flag, &value)?;
            }
            "match-shift" => {
                let value = self.required(attached, flag)?;
                self.opts.match_shift = parse_match_shift(flag, &value)?;
            }
            "language" => {
                self.opts.language = Some(self.required(attached, flag)?);
                self.opts.language_from_env = !self.strict;
            }
            "syntax-theme" => {
                self.opts.syntax_theme = self.required(attached, flag)?
            }
            "format" => {
                self.opts.format = Some(self.required(attached, flag)?)
            }
            "preset" => {
                self.opts.preset = self.required(attached, flag)?.parse()?
            }
            "images" => {
                self.opts.images = self.required(attached, flag)?.parse()?
            }
            "image-scale" => {
                self.opts.image_scale =
                    parse_image_scale(&self.required(attached, flag)?)?;
            }
            "csv-separator" => {
                self.opts.csv_separator =
                    self.required(attached, flag)?.parse()?
            }
            "csv-header" => {
                self.opts.csv_header =
                    self.required(attached, flag)?.parse()?
            }
            "markdown-opens" => {
                self.opts.markdown_opens =
                    self.required(attached, flag)?.parse()?;
            }
            "encoding" => {
                self.opts.encoding =
                    parse_encoding(&self.required(attached, flag)?)?
            }
            "table-column-width" => {
                let value = self.required(attached, flag)?;
                self.opts.table_column_width = parse_percent(flag, &value)?;
            }
            "table-row-height" => {
                let value = self.required(attached, flag)?;
                self.opts.table_row_height = parse_percent(flag, &value)?;
            }
            "page-margin-rows" => {
                let value = self.required(attached, flag)?;
                self.opts.page_margin_rows =
                    parse_margin(flag, &value, MOST_MARGIN_ROWS)?;
            }
            "page-margin-cols" => {
                let value = self.required(attached, flag)?;
                self.opts.page_margin_cols =
                    parse_margin(flag, &value, MOST_MARGIN_COLS)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// `value` as a tab width for `flag`: digits only, from 1 to 255.
pub(crate) fn parse_tab_width(
    flag: &str,
    value: &str,
) -> Result<u8, OptError> {
    let digits =
        !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    match value.parse::<u8>() {
        Ok(n) if digits && n >= 1 => Ok(n),
        _ => Err(OptError::NeedsNumber(flag.to_owned())),
    }
}

/// `value` as `--encoding` takes it: `auto` (`None`), or any name a web
/// browser knows an encoding by, either in any case (`AUTO`, `cp1251`,
/// `UTF-16`, `sjis`). Names of the replacement encoding (`iso-2022-kr`),
/// which reads no text, are refused like unknown ones.
pub(crate) fn parse_encoding(
    value: &str,
) -> Result<Option<&'static encoding_rs::Encoding>, OptError> {
    if value.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    encoding_rs::Encoding::for_label_no_replacement(value.as_bytes())
        .map(Some)
        .ok_or_else(|| OptError::BadEncoding(value.to_owned()))
}

/// `value` as a percentage for `flag`: digits only, from 1 to 100.
pub(crate) fn parse_percent(flag: &str, value: &str) -> Result<u8, OptError> {
    let digits =
        !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    match value.parse::<u8>() {
        Ok(n) if digits && (1..=100).contains(&n) => Ok(n),
        _ => Err(OptError::BadPercent {
            option: flag.to_owned(),
            value: value.to_owned(),
        }),
    }
}

/// The most blank rows above and below a PDF's page.
pub(crate) const MOST_MARGIN_ROWS: u8 = 10;
/// The most blank columns either side of a PDF's page.
pub(crate) const MOST_MARGIN_COLS: u8 = 20;

/// `value` as a page margin for `flag`: digits only, from 0 to `most`.
pub(crate) fn parse_margin(
    flag: &str,
    value: &str,
    most: u8,
) -> Result<u8, OptError> {
    let digits =
        !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    match value.parse::<u8>() {
        Ok(n) if digits && n <= most => Ok(n),
        _ => Err(OptError::BadMargin {
            option: flag.to_owned(),
            value: value.to_owned(),
            most,
        }),
    }
}

/// `value` as an image scale: `auto` (`None`), or `1`, `2` or `3`.
pub(crate) fn parse_image_scale(value: &str) -> Result<Option<u8>, OptError> {
    match value {
        "auto" => Ok(None),
        "1" => Ok(Some(1)),
        "2" => Ok(Some(2)),
        "3" => Ok(Some(3)),
        _ => Err(OptError::BadImageScale),
    }
}

/// `value` as a match shift for `flag`: digits (columns), or a point and
/// digits (a fraction of the width; digits past the sixth are ignored).
pub(crate) fn parse_match_shift(
    flag: &str,
    value: &str,
) -> Result<MatchShift, OptError> {
    let bad = || OptError::BadMatchShift(flag.to_owned());
    let digits =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(fraction) = value.strip_prefix('.') {
        if !digits(fraction) {
            return Err(bad());
        }
        let six = format!("{:0<6}", &fraction[..fraction.len().min(6)]);
        return six.parse().map(MatchShift::Fraction).map_err(|_| bad());
    }
    match value.parse() {
        Ok(n) if digits(value) => Ok(MatchShift::Columns(n)),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests;
