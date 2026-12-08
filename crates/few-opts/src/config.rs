//! The settings file, `few.toml`: parsed here, applied by
//! [`Options::parse_with_config`] between `$LESS` and `$FEW`.
//!
//! Every key means what its command-line flag means, and is applied with the
//! same setters. A mistake in one key is reported and skips that key; a TOML
//! syntax error skips the whole file.

use std::fmt;
use std::sync::LazyLock;

use toml::de::{DeTable, DeValue};

use crate::parse::{
    MOST_MARGIN_COLS, MOST_MARGIN_ROWS, Switch, parse_encoding,
    parse_image_scale, parse_margin, parse_match_shift, parse_percent,
    parse_tab_width,
};
use crate::{
    CaseOpt, CsvHeader, CsvSeparator, Images, MarkdownOpens, MatchShift,
    Options, Preset,
};

/// The commented template of the file, with every setting and its default.
pub const TEMPLATE: &str = include_str!("../few.example.toml");

/// A mistake found in the file. `Display` is `few.toml:LINE: KEY: REASON`,
/// without the `few: ` the caller puts in front.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// The 1-based line, when it is known.
    pub line: Option<u32>,
    /// The setting the mistake is about, unless it is the whole file.
    pub key: Option<String>,
    /// What is wrong, ready to print.
    pub reason: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("few.toml:")?;
        if let Some(line) = self.line {
            write!(f, "{line}:")?;
        }
        f.write_str(" ")?;
        if let Some(key) = &self.key {
            write!(f, "{key}: ")?;
        }
        f.write_str(&self.reason)
    }
}

/// The settings read from a file, in file order.
#[derive(Debug, Clone, Default)]
pub struct Config {
    settings: Vec<Setting>,
    /// The line of the `syntax-theme` key, when the file has one.
    theme_line: Option<u32>,
}

/// One checked setting.
#[derive(Debug, Clone)]
enum Setting {
    /// A yes/no key: the key, and whether the file says yes.
    Bool(&'static BoolKey, bool),
    Preset(Preset),
    KeysLine(bool),
    TabWidth(u8),
    MatchShift(MatchShift),
    Case(CaseOpt),
    SyntaxTheme(String),
    Images(Images),
    ImageScale(Option<u8>),
    CsvSeparator(CsvSeparator),
    CsvHeader(CsvHeader),
    TableColumnWidth(u8),
    TableRowHeight(u8),
    PageMarginRows(u8),
    PageMarginCols(u8),
    MarkdownOpens(MarkdownOpens),
    Encoding(Option<&'static encoding_rs::Encoding>),
}

/// A yes/no key and the flag that turns its field.
#[derive(Debug)]
struct BoolKey {
    /// The long name of the flag, as `--NAME` without the dashes.
    flag: &'static str,
    /// The field the flag sets.
    field: fn(&mut Options) -> &mut bool,
    /// Whether the field says the opposite of the key (`wrap` and `chop`).
    inverted: bool,
}

impl Setting {
    fn apply(&self, opts: &mut Options) {
        match self {
            Self::Bool(key, yes) => key.apply(opts, *yes),
            Self::Preset(preset) => opts.preset = *preset,
            Self::KeysLine(shown) => opts.keys_line = Some(*shown),
            Self::TabWidth(width) => opts.tab_width = *width,
            Self::MatchShift(shift) => opts.match_shift = *shift,
            Self::Case(case) => opts.case = Some(*case),
            Self::SyntaxTheme(name) => opts.syntax_theme.clone_from(name),
            Self::Images(images) => opts.images = *images,
            Self::ImageScale(scale) => opts.image_scale = *scale,
            Self::CsvSeparator(separator) => opts.csv_separator = *separator,
            Self::CsvHeader(header) => opts.csv_header = *header,
            Self::TableColumnWidth(percent) => {
                opts.table_column_width = *percent
            }
            Self::TableRowHeight(percent) => opts.table_row_height = *percent,
            Self::PageMarginRows(rows) => opts.page_margin_rows = *rows,
            Self::PageMarginCols(cols) => opts.page_margin_cols = *cols,
            Self::MarkdownOpens(opens) => opts.markdown_opens = *opens,
            Self::Encoding(encoding) => opts.encoding = *encoding,
        }
    }
}

impl BoolKey {
    /// Gives the field the value the key asks for: the flag where the flag
    /// does that, else the field's default.
    fn apply(&self, opts: &mut Options, yes: bool) {
        let flag = Switch::by_name(self.flag)
            .expect("a flag the key table names exists");
        let mut with_flag = Options::default();
        (flag.set)(&mut with_flag);
        let flagged = *(self.field)(&mut with_flag);
        if (yes != self.inverted) == flagged {
            (flag.set)(opts);
        } else {
            *(self.field)(opts) = *(self.field)(&mut Options::default());
        }
    }
}

/// What a key takes.
enum Kind {
    Bool(BoolKey),
    Preset,
    /// Yes or no, where no key leaves it to the preset.
    KeysLine,
    TabWidth,
    MatchShift,
    Case,
    SyntaxTheme,
    Images,
    ImageScale,
    CsvSeparator,
    CsvHeader,
    TableColumnWidth,
    TableRowHeight,
    PageMarginRows,
    PageMarginCols,
    MarkdownOpens,
    Encoding,
}

const fn yes_no(
    flag: &'static str,
    field: fn(&mut Options) -> &mut bool,
) -> Kind {
    Kind::Bool(BoolKey {
        flag,
        field,
        inverted: false,
    })
}

/// Every key, in the order of the template.
static KEYS: &[(&str, Kind)] = &[
    ("preset", Kind::Preset),
    ("line-numbers", yes_no("number", |o| &mut o.line_numbers)),
    (
        "wrap",
        Kind::Bool(BoolKey {
            flag: "chop-long-lines",
            field: |o| &mut o.chop,
            inverted: true,
        }),
    ),
    ("wordwrap", yes_no("wordwrap", |o| &mut o.wordwrap)),
    ("tab-width", Kind::TabWidth),
    ("match-shift", Kind::MatchShift),
    ("scrollbar", yes_no("scrollbar", |o| &mut o.scrollbar)),
    ("edge-fade", yes_no("no-edge-fade", |o| &mut o.edge_fade)),
    (
        "status-line",
        yes_no("no-status-line", |o| &mut o.status_line),
    ),
    ("keys-line", Kind::KeysLine),
    ("hints", yes_no("no-hints", |o| &mut o.hints)),
    ("progress", yes_no("no-progress", |o| &mut o.progress)),
    ("title", yes_no("no-title", |o| &mut o.title)),
    ("links", yes_no("no-links", |o| &mut o.links)),
    ("animation", yes_no("no-animation", |o| &mut o.animation)),
    ("mouse", yes_no("no-mouse", |o| &mut o.mouse)),
    ("case", Kind::Case),
    (
        "quit-if-one-screen",
        yes_no("quit-if-one-screen", |o| &mut o.quit_if_one_screen),
    ),
    ("keep-screen-on-exit", yes_no("no-init", |o| &mut o.no_init)),
    (
        "quit-on-ctrl-c",
        yes_no("quit-on-intr", |o| &mut o.quit_on_intr),
    ),
    (
        "raw-control-chars",
        yes_no("raw-control-chars", |o| &mut o.raw_control_chars),
    ),
    ("encoding", Kind::Encoding),
    ("lessopen", yes_no("no-lessopen", |o| &mut o.lessopen)),
    ("syntax-theme", Kind::SyntaxTheme),
    ("images", Kind::Images),
    ("image-scale", Kind::ImageScale),
    ("csv-separator", Kind::CsvSeparator),
    ("csv-header", Kind::CsvHeader),
    ("table-column-width", Kind::TableColumnWidth),
    ("table-row-height", Kind::TableRowHeight),
    (
        "table-stripes",
        yes_no("table-stripes", |o| &mut o.table_stripes),
    ),
    ("page-margin-rows", Kind::PageMarginRows),
    ("page-margin-cols", Kind::PageMarginCols),
    ("article", yes_no("article", |o| &mut o.article)),
    ("markdown-opens", Kind::MarkdownOpens),
];

impl Config {
    /// Every key the file accepts.
    #[must_use]
    pub fn keys() -> &'static [&'static str] {
        static NAMES: LazyLock<Vec<&'static str>> =
            LazyLock::new(|| KEYS.iter().map(|(name, _)| *name).collect());
        &NAMES
    }

    /// Reads a file's text: the settings that are right, and one error for
    /// each that is not. Never fails; text that is not TOML gives no
    /// settings and one error.
    #[must_use]
    pub fn parse(text: &str) -> (Config, Vec<ConfigError>) {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let table = match DeTable::parse(text) {
            Ok(table) => table,
            Err(error) => {
                let line = error.span().map(|span| line_at(text, span.start));
                let error = ConfigError {
                    line,
                    key: None,
                    reason: error.message().to_owned(),
                };
                return (Config::default(), vec![error]);
            }
        };
        let mut entries: Vec<_> = table
            .get_ref()
            .iter()
            .map(|(key, value)| {
                (key.span().start, key.get_ref().as_ref(), value)
            })
            .collect();
        entries.sort_by_key(|(start, ..)| *start);

        let mut config = Config::default();
        let mut errors = Vec::new();
        for (start, key, value) in entries {
            match setting(key, value.get_ref()) {
                Ok(setting) => {
                    if matches!(setting, Setting::SyntaxTheme(_)) {
                        config.theme_line = Some(line_at(text, start));
                    }
                    config.settings.push(setting);
                }
                Err(reason) => errors.push(ConfigError {
                    line: Some(line_at(text, start)),
                    key: Some(key.to_owned()),
                    reason: reason.to_owned(),
                }),
            }
        }
        (config, errors)
    }

    /// Drops the file's `syntax-theme` when `is_known` does not know the
    /// name, and says so. Asked only when the file has the key, so a caller
    /// that loads the themes to answer pays nothing otherwise.
    pub fn check_syntax_theme(
        &mut self,
        is_known: impl FnOnce(&str) -> bool,
    ) -> Option<ConfigError> {
        let at = self
            .settings
            .iter()
            .position(|s| matches!(s, Setting::SyntaxTheme(_)))?;
        let Setting::SyntaxTheme(name) = &self.settings[at] else {
            return None;
        };
        if is_known(name) {
            return None;
        }
        let reason = format!(
            "unknown theme \"{name}\" (few --list-syntax-themes shows them)"
        );
        self.settings.remove(at);
        Some(ConfigError {
            line: self.theme_line.take(),
            key: Some("syntax-theme".to_owned()),
            reason,
        })
    }

    /// Puts the settings onto `opts`, in file order.
    pub(crate) fn apply(&self, opts: &mut Options) {
        for setting in &self.settings {
            setting.apply(opts);
        }
    }
}

/// The 1-based line of the byte `offset` in `text`.
fn line_at(text: &str, offset: usize) -> u32 {
    let before = &text.as_bytes()[..offset.min(text.len())];
    let newlines = before.iter().filter(|&&b| b == b'\n').count();
    u32::try_from(newlines + 1).unwrap_or(u32::MAX)
}

/// The setting `key = value` says, or what is wrong with it.
fn setting(key: &str, value: &DeValue<'_>) -> Result<Setting, &'static str> {
    if matches!(value, DeValue::Table(_)) {
        return Err("settings go at the top, not in sections");
    }
    let Some((_, kind)) = KEYS.iter().find(|(name, _)| *name == key) else {
        return Err("unknown setting");
    };
    match kind {
        Kind::Bool(bool_key) => value
            .as_bool()
            .map(|yes| Setting::Bool(bool_key, yes))
            .ok_or("expected true or false"),
        Kind::KeysLine => value
            .as_bool()
            .map(Setting::KeysLine)
            .ok_or("expected true or false"),
        Kind::Preset => {
            let bad = "expected \"default\" or \"less\"";
            value
                .as_str()
                .and_then(|s| s.parse().ok())
                .map(Setting::Preset)
                .ok_or(bad)
        }
        Kind::TabWidth => integer(value)
            .and_then(|n| parse_tab_width("tab-width", &n.to_string()).ok())
            .map(Setting::TabWidth)
            .ok_or("expected a number from 1 to 255"),
        Kind::MatchShift => match_shift(value)
            .map(Setting::MatchShift)
            .ok_or("expected a number of columns or a fraction like 0.5"),
        Kind::Case => match value.as_str() {
            Some("sensitive") => Ok(Setting::Case(CaseOpt::Sensitive)),
            Some("smart") => Ok(Setting::Case(CaseOpt::Smart)),
            Some("insensitive") => Ok(Setting::Case(CaseOpt::Insensitive)),
            _ => Err("expected \"sensitive\", \"smart\" or \"insensitive\""),
        },
        Kind::SyntaxTheme => value
            .as_str()
            .map(|name| Setting::SyntaxTheme(name.to_owned()))
            .ok_or("expected a name in quotes"),
        Kind::Images => value
            .as_str()
            .and_then(|s| s.parse().ok())
            .map(Setting::Images)
            .ok_or(
                "expected \"auto\", \"kitty\", \"iterm2\", \"sixel\" or \
                 \"off\"",
            ),
        Kind::ImageScale => image_scale(value)
            .map(Setting::ImageScale)
            .ok_or("expected \"auto\" or a number from 1 to 3"),
        Kind::CsvSeparator => value
            .as_str()
            .and_then(|s| s.parse().ok())
            .map(Setting::CsvSeparator)
            .ok_or(
                "expected \"auto\", \"tab\" or one character that is not a \
                 quote or a line break",
            ),
        Kind::CsvHeader => value
            .as_str()
            .and_then(|s| s.parse().ok())
            .map(Setting::CsvHeader)
            .ok_or("expected \"auto\", \"yes\" or \"no\""),
        Kind::MarkdownOpens => value
            .as_str()
            .and_then(|s| s.parse().ok())
            .map(Setting::MarkdownOpens)
            .ok_or("expected \"preview\" or \"source\""),
        Kind::Encoding => value
            .as_str()
            .and_then(|name| parse_encoding(name).ok())
            .map(Setting::Encoding)
            .ok_or("expected \"auto\" or a name such as koi8-r"),
        Kind::TableColumnWidth => percent(value, "table-column-width")
            .map(Setting::TableColumnWidth)
            .ok_or("expected a whole number from 1 to 100"),
        Kind::TableRowHeight => percent(value, "table-row-height")
            .map(Setting::TableRowHeight)
            .ok_or("expected a whole number from 1 to 100"),
        Kind::PageMarginRows => margin(value, MOST_MARGIN_ROWS)
            .map(Setting::PageMarginRows)
            .ok_or("expected a whole number from 0 to 10"),
        Kind::PageMarginCols => margin(value, MOST_MARGIN_COLS)
            .map(Setting::PageMarginCols)
            .ok_or("expected a whole number from 0 to 20"),
    }
}

/// The whole number `value` is, if it is one.
fn integer(value: &DeValue<'_>) -> Option<i128> {
    let integer = value.as_integer()?;
    i128::from_str_radix(integer.as_str(), integer.radix()).ok()
}

/// A whole number from 1 to 100, as the table size flags take them.
fn percent(value: &DeValue<'_>, flag: &str) -> Option<u8> {
    parse_percent(flag, &integer(value)?.to_string()).ok()
}

/// A whole number from 0 to `most`, as the page margin flags take them.
fn margin(value: &DeValue<'_>, most: u8) -> Option<u8> {
    parse_margin("", &integer(value)?.to_string(), most).ok()
}

/// `"auto"` (`None`) or a whole number from 1 to 3, as `--image-scale`
/// takes them.
fn image_scale(value: &DeValue<'_>) -> Option<Option<u8>> {
    if value.as_str() == Some("auto") {
        return Some(None);
    }
    parse_image_scale(&integer(value)?.to_string()).ok()
}

/// Columns for a whole number, a part of the width for a fraction from 0 to
/// 1; the same values `--match-shift` takes.
fn match_shift(value: &DeValue<'_>) -> Option<MatchShift> {
    let flag = "match-shift";
    if let Some(columns) = integer(value) {
        return parse_match_shift(flag, &columns.to_string()).ok();
    }
    let fraction: f64 =
        value.as_float()?.as_str().replace('_', "").parse().ok()?;
    if !(0.0..=1.0).contains(&fraction) {
        return None;
    }
    // Millionths of the width, as the flag counts them. The flag has no
    // spelling for the whole width, so that one is stated here.
    let millionths = (fraction * 1_000_000.0).round() as u32;
    if millionths >= 1_000_000 {
        return Some(MatchShift::Fraction(1_000_000));
    }
    parse_match_shift(flag, &format!(".{millionths:06}")).ok()
}

#[cfg(test)]
mod tests;
