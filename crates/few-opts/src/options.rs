//! The parsed option set.

use std::path::PathBuf;
use std::str::FromStr;

use crate::OptError;

/// Which look-and-feel preset to start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preset {
    /// few's own keys and looks (`--preset default`).
    #[default]
    Default,
    /// The keys and looks of less (`--preset less`).
    Less,
}

/// A preset by name: `default` or `less`, exactly as written.
impl FromStr for Preset {
    type Err = OptError;

    fn from_str(name: &str) -> Result<Self, OptError> {
        match name {
            "default" => Ok(Self::Default),
            "less" => Ok(Self::Less),
            other => Err(OptError::BadPreset(other.to_owned())),
        }
    }
}

/// How images are drawn (`--images`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Images {
    /// As the terminal can: its environment says, or else it is asked
    /// (`auto`).
    #[default]
    Auto,
    /// The kitty graphics protocol, as kitty and Ghostty speak it (`kitty`).
    Kitty,
    /// iTerm2's inline images, as iTerm2 and WezTerm show them (`iterm2`).
    Iterm2,
    /// Sixel graphics, as foot and xterm show them (`sixel`).
    Sixel,
    /// Never: an image's place says what it is (`off`).
    Off,
}

/// A way to draw images by name: `auto`, `kitty`, `iterm2`, `sixel` or
/// `off`, exactly as written.
impl FromStr for Images {
    type Err = OptError;

    fn from_str(name: &str) -> Result<Self, OptError> {
        match name {
            "auto" => Ok(Self::Auto),
            "kitty" => Ok(Self::Kitty),
            "iterm2" => Ok(Self::Iterm2),
            "sixel" => Ok(Self::Sixel),
            "off" => Ok(Self::Off),
            _ => Err(OptError::BadImages),
        }
    }
}

/// The character that separates a table's fields (`--csv-separator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CsvSeparator {
    /// Found from the file's name and its first lines (`auto`).
    #[default]
    Auto,
    /// This ASCII character (`tab`, or the character itself); never a
    /// quote, a line feed or a carriage return.
    Char(u8),
}

/// A separator by name: `auto`, `tab`, or one ASCII character that is not a
/// quote or a line break.
impl FromStr for CsvSeparator {
    type Err = OptError;

    fn from_str(name: &str) -> Result<Self, OptError> {
        match name {
            "auto" => Ok(Self::Auto),
            "tab" => Ok(Self::Char(b'\t')),
            _ => match name.as_bytes() {
                [b @ 0..=0x7f] if !matches!(b, b'"' | b'\n' | b'\r') => {
                    Ok(Self::Char(*b))
                }
                _ => Err(OptError::BadCsvSeparator),
            },
        }
    }
}

/// Whether a table's first row names its columns (`--csv-header`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CsvHeader {
    /// Decided from the rows (`auto`).
    #[default]
    Auto,
    /// The first row is a header (`yes`).
    Yes,
    /// The first row is data (`no`).
    No,
}

/// A header setting by name: `auto`, `yes` or `no`, exactly as written.
impl FromStr for CsvHeader {
    type Err = OptError;

    fn from_str(name: &str) -> Result<Self, OptError> {
        match name {
            "auto" => Ok(Self::Auto),
            "yes" => Ok(Self::Yes),
            "no" => Ok(Self::No),
            _ => Err(OptError::BadCsvHeader),
        }
    }
}

/// Which view of a markdown file opens first (`--markdown-opens`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarkdownOpens {
    /// The file laid out (`preview`).
    #[default]
    Preview,
    /// The file as written, highlighted (`source`).
    Source,
}

/// A first view by name: `preview` or `source`, exactly as written.
impl FromStr for MarkdownOpens {
    type Err = OptError;

    fn from_str(name: &str) -> Result<Self, OptError> {
        match name {
            "preview" => Ok(Self::Preview),
            "source" => Ok(Self::Source),
            _ => Err(OptError::BadMarkdownOpens(name.to_owned())),
        }
    }
}

/// Case handling for searches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseOpt {
    /// Exactly as typed: the config file's `case = "sensitive"`. Without
    /// it, the default preset ignores case unless the pattern has capitals.
    Sensitive,
    /// `-i`: ignore case unless the pattern has an uppercase letter.
    Smart,
    /// `-I`: always ignore case.
    Insensitive,
}

/// Where a search match lands when long lines are cut (`--match-shift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchShift {
    /// This many columns from the left edge of the text (`--match-shift=N`).
    Columns(u32),
    /// This fraction of the text's width, in millionths (`--match-shift=.D`:
    /// `.5` is 500000, half).
    Fraction(u32),
}

impl MatchShift {
    /// Where a match lands unless told: 0.33 of the width.
    pub const DEFAULT: MatchShift = MatchShift::Fraction(330_000);

    /// The columns this is in a text `width` columns wide.
    #[must_use]
    pub fn columns_in(self, width: u32) -> u32 {
        match self {
            Self::Columns(n) => n,
            Self::Fraction(millionths) => u32::try_from(
                u64::from(width) * u64::from(millionths) / 1_000_000,
            )
            .unwrap_or(u32::MAX),
        }
    }
}

/// A command to run at startup (`+N`, `+/pat`, `+G`, `+F`, `-p pat`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartCmd {
    /// Go to line N (1-based).
    Line(u64),
    /// Search forward for a pattern.
    Search(String),
    /// Go to the end of the input.
    End,
    /// Follow the end of the input.
    Follow,
}

/// All options, after merging every source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Print a file that fits on one screen and exit (`-F`,
    /// `--quit-if-one-screen`).
    pub quit_if_one_screen: bool,
    /// Leave the last screen on the terminal at exit (`-X`, `--no-init`).
    pub no_init: bool,
    /// Cut long lines instead of wrapping them (`-S`, `--chop-long-lines`).
    pub chop: bool,
    /// Show line numbers (`-N`, `--LINE-NUMBERS`, `--number`).
    pub line_numbers: bool,
    /// Ignore case in searches: unless the pattern has capitals (`-i`,
    /// `--ignore-case`), or always (`-I`, `--IGNORE-CASE`), or never
    /// (`case = "sensitive"` in the config file). `None` leaves it to the
    /// preset.
    pub case: Option<CaseOpt>,
    /// Tab stops every N columns, from 1 to 255 (`-x N`, `--tabs N`; default
    /// 8).
    pub tab_width: u8,
    /// Where a search match lands when long lines are cut (`--match-shift`;
    /// default 0.33 of the width).
    pub match_shift: MatchShift,
    /// Ctrl+C quits, also with the less preset (`-K`, `--quit-on-intr`).
    pub quit_on_intr: bool,
    /// Wrap long lines between words (`--wordwrap`).
    pub wordwrap: bool,
    /// Glide to a new position instead of moving at once, and play
    /// animated pictures where the terminal plays them (on unless
    /// `--no-animation`, which also keeps pictures to their first frame).
    pub animation: bool,
    /// Scroll with the mouse wheel (on unless `--no-mouse`, which leaves the
    /// wheel to the terminal).
    pub mouse: bool,
    /// The keys for what is on screen: on the keys line, or at the right of
    /// the status line without it (on unless `--no-hints`).
    pub hints: bool,
    /// The reading position in the terminal's own progress bar (on unless
    /// `--no-progress`).
    pub progress: bool,
    /// The file and the reading position in the terminal's title (on unless
    /// `--no-title`, which leaves the title alone).
    pub title: bool,
    /// Fade the text toward the background where it goes on off-screen (on
    /// unless `--no-edge-fade`).
    pub edge_fade: bool,
    /// The status line in the bottom row (on unless `--no-status-line`,
    /// which gives that row to the text).
    pub status_line: bool,
    /// The keys line under the status line, with the keys for what is on
    /// screen, and messages and prompts in their place (`--keys-line`,
    /// `--no-keys-line`). `None` leaves it to the preset: shown in the
    /// default preset, not in the less preset; and without hints
    /// (`--no-hints`) the pager shows it only when asked for.
    pub keys_line: Option<bool>,
    /// Web addresses and the names of files that exist in the text are
    /// links the terminal opens on its own click (on unless `--no-links`).
    /// Links other programs put in their output stay links either way.
    pub links: bool,
    /// Show a scrollbar for long files (`--scrollbar`).
    pub scrollbar: bool,
    /// The keys and looks of few, or of less (`--preset default|less`).
    pub preset: Preset,
    /// Commands to run at startup, in order (`+N`, `+/PATTERN`, `+G`, `+F`,
    /// `-p PATTERN`).
    pub start: Vec<StartCmd>,
    /// Show every file as this language, whatever its name (`-l LANG`,
    /// `--language LANG`); `None` finds it from the file name or first line.
    pub language: Option<String>,
    /// `language` came from `$LESS` or `$FEW`, not from the command line:
    /// an unknown one is dropped with a message, not refused.
    pub language_from_env: bool,
    /// The colour theme of highlighted files (`--syntax-theme NAME`; default
    /// `ansi`, the terminal's own colours).
    pub syntax_theme: String,
    /// How files are shown, by name (`--format NAME`): `text` shows every
    /// file plain, `syntax` highlights those of a known language; `ansi`,
    /// `man`, `csv`, `pdf`, `djvu`, `comic`, `html`, `markdown`, `epub`,
    /// `fb2` and `mobi` open every file as that format (`comic` any zip, 7z
    /// or tar archive of pictures). `None` is the same as `syntax`. The name
    /// is checked when few starts.
    pub format: Option<String>,
    /// Show the escape sequences and overstrikes other programs colour and
    /// embolden their output with as codes (`^[`, `^H`), not as the colours
    /// and looks they make (`-r`, `--raw-control-chars`). `-R`
    /// (`--RAW-CONTROL-CHARS`) asks for the colours, as in less: the two are
    /// one setting, and the later wins.
    pub raw_control_chars: bool,
    /// What text is encoded in (`--encoding NAME`); `None` (`auto`, the
    /// default) tells it from the text.
    pub encoding: Option<&'static encoding_rs::Encoding>,
    /// Run the `LESSOPEN` input preprocessor for files few would show as
    /// plain text, as less runs it (on unless `-L`, `--no-lessopen`).
    pub lessopen: bool,
    /// How images are drawn (`--images`; default `auto`).
    pub images: Images,
    /// How many times its size in pixels an image is shown, as a browser
    /// on a display of that many pixels per point shows it: 1 to 3
    /// (`--image-scale N`), or `None` to find it (`auto`, the default).
    pub image_scale: Option<u8>,
    /// The character between a table's fields (`--csv-separator`; default
    /// `auto`).
    pub csv_separator: CsvSeparator,
    /// Whether a table's first row names its columns (`--csv-header`;
    /// default `auto`).
    pub csv_header: CsvHeader,
    /// The widest a table's column grows, as a percentage of the text
    /// width, 1 to 100 (`--table-column-width`; default 40).
    pub table_column_width: u8,
    /// The tallest a table's row grows, as a percentage of the text height,
    /// 1 to 100 (`--table-row-height`; default 20).
    pub table_row_height: u8,
    /// Every other row of a table on a faint background, from the
    /// terminal's own (`--table-stripes`; default off).
    pub table_stripes: bool,
    /// A web page opens as its article alone, when one is found
    /// (`--article`; default off).
    pub article: bool,
    /// The blank rows above and below each page of a PDF, 0 to 10
    /// (`--page-margin-rows`; default 1).
    pub page_margin_rows: u8,
    /// The blank columns either side of each page of a PDF, 0 to 20
    /// (`--page-margin-cols`; default 2).
    pub page_margin_cols: u8,
    /// Which view of a markdown file opens first (`--markdown-opens`;
    /// default `preview`).
    pub markdown_opens: MarkdownOpens,
    /// Print the language names and exit (`--list-languages`).
    pub list_languages: bool,
    /// Print the syntax theme names and exit (`--list-syntax-themes`).
    pub list_syntax_themes: bool,
    /// Print where the config file is and exit (`--config-file`).
    pub config_file: bool,
    /// Write the commented config file and exit (`--generate-config-file`).
    pub generate_config_file: bool,
    /// The files to page, in order; `-` is kept as a file name.
    pub files: Vec<PathBuf>,
    /// Accepted, and has no effect for now (`--debug`).
    pub debug: bool,
    /// Draw what the previous frame cost over the end of the top row
    /// (`--debug-stats`).
    pub debug_stats: bool,
    /// Panic right after the first frame, to see the terminal restored
    /// (`--panic-test`, debug builds only).
    pub panic_test: bool,
    /// Print the usage and exit (`-?`, `--help`).
    pub help: bool,
    /// Print the version and exit (`-V`, `--version`).
    pub version: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            quit_if_one_screen: false,
            no_init: false,
            chop: false,
            line_numbers: false,
            case: None,
            tab_width: 8,
            match_shift: MatchShift::DEFAULT,
            quit_on_intr: false,
            wordwrap: false,
            animation: true,
            mouse: true,
            hints: true,
            progress: true,
            title: true,
            edge_fade: true,
            status_line: true,
            keys_line: None,
            links: true,
            scrollbar: false,
            preset: Preset::Default,
            language: None,
            language_from_env: false,
            syntax_theme: "ansi".to_owned(),
            format: None,
            raw_control_chars: false,
            encoding: None,
            lessopen: true,
            images: Images::Auto,
            image_scale: None,
            csv_separator: CsvSeparator::Auto,
            csv_header: CsvHeader::Auto,
            table_column_width: 40,
            table_row_height: 20,
            page_margin_rows: 1,
            page_margin_cols: 2,
            markdown_opens: MarkdownOpens::Preview,
            table_stripes: false,
            article: false,
            list_languages: false,
            list_syntax_themes: false,
            config_file: false,
            generate_config_file: false,
            start: Vec::new(),
            files: Vec::new(),
            debug: false,
            debug_stats: false,
            panic_test: false,
            help: false,
            version: false,
        }
    }
}

/// What the preset decides, together with the options it depends on.
impl Options {
    /// Whether the pager uses the alternate screen: always, except for `-X`
    /// with the less preset.
    #[must_use]
    pub fn uses_alt_screen(&self) -> bool {
        !(self.no_init && self.preset == Preset::Less)
    }

    /// `-X` with the default preset: page in the alternate screen, print the
    /// last page on the way out.
    #[must_use]
    pub fn emulates_no_init(&self) -> bool {
        self.no_init && self.preset == Preset::Default
    }

    /// The keys line as asked (`--keys-line`, `--no-keys-line`,
    /// `keys-line`), else as the preset has it: on in the default preset,
    /// off in the less preset. Not the last word: the pager also leaves it
    /// out without hints (`--no-hints`) unless it was asked for, and in a
    /// window under 12 rows.
    #[must_use]
    pub fn keys_line_asked_or_preset(&self) -> bool {
        self.keys_line.unwrap_or(self.preset == Preset::Default)
    }

    /// Whether the text fades toward the background where it goes on
    /// off-screen: unless `--no-edge-fade`, and never with the less preset.
    #[must_use]
    pub fn fades_edges(&self) -> bool {
        self.edge_fade && self.preset != Preset::Less
    }

    /// The columns from the left edge of a text `width` columns wide where a
    /// search match lands when long lines are cut (`--match-shift`).
    #[must_use]
    pub fn match_shift_columns(&self, width: u32) -> u32 {
        self.match_shift.columns_in(width)
    }

    /// Whether a search that finds nothing up to the end of the file goes on
    /// from the other end: with the default preset only.
    #[must_use]
    pub fn search_wraps(&self) -> bool {
        self.preset == Preset::Default
    }
}
