//! Command-line problems.

use thiserror::Error;

/// A command-line problem. `Display` is ready to print to stderr.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OptError {
    /// An option nobody knows (shown with its dashes).
    #[error("few: unknown option {0}")]
    UnknownOption(String),
    /// The start of more than one of less's long option names (shown with
    /// its dashes), as `--quit` is.
    #[error("few: ambiguous option {0}")]
    AmbiguousOption(String),
    /// A numeric option got something that is not 1..=255.
    #[error("few: option {0} needs a number between 1 and 255")]
    NeedsNumber(String),
    /// `--match-shift` got something other than columns or a `.D` fraction.
    #[error(
        "few: option {0} needs a number of columns or a fraction like .5"
    )]
    BadMatchShift(String),
    /// A value-taking option was last on the command line.
    #[error("few: option {0} needs a value")]
    MissingValue(String),
    /// `--preset` got something other than `default` or `less`.
    #[error("few: unknown preset {0} (expected default or less)")]
    BadPreset(String),
    /// `--images` got something other than its five values.
    #[error("few: --images takes auto, kitty, iterm2, sixel or off")]
    BadImages,
    /// `--image-scale` got something other than `auto`, 1, 2 or 3.
    #[error("few: --image-scale takes auto, 1, 2 or 3")]
    BadImageScale,
    /// `--csv-separator` got something other than `auto`, `tab` or one ASCII
    /// character that is not a quote or a line break.
    #[error(
        "few: --csv-separator takes auto, tab or one character that is not \
         a quote or a line break"
    )]
    BadCsvSeparator,
    /// `--csv-header` got something other than `auto`, `yes` or `no`.
    #[error("few: --csv-header takes auto, yes or no")]
    BadCsvHeader,
    /// `--encoding` got something other than `auto` or a name a web browser
    /// knows for an encoding that reads text.
    #[error(
        "few: --encoding takes auto or a name such as windows-1251, not \
         \"{0}\""
    )]
    BadEncoding(String),
    /// `--markdown-opens` got something other than `preview` or `source`.
    #[error("few: --markdown-opens takes preview or source, not \"{0}\"")]
    BadMarkdownOpens(String),
    /// A table size option (shown with its dashes) got something other than
    /// a whole number from 1 to 100.
    #[error(
        "few: {option} takes a whole number from 1 to 100, not \"{value}\""
    )]
    BadPercent {
        /// The option, with its dashes.
        option: String,
        /// What it was given.
        value: String,
    },
    /// A page margin option (shown with its dashes) got something other
    /// than a whole number from 0 to `most`.
    #[error(
        "few: {option} takes a whole number from 0 to {most}, not \
         \"{value}\""
    )]
    BadMargin {
        /// The option, with its dashes.
        option: String,
        /// What it was given.
        value: String,
        /// The most it takes.
        most: u8,
    },
    /// A `+` command that is not `+N`, `+/pat`, `+G` or `+F`.
    #[error("few: invalid start command {0}")]
    BadStartCommand(String),
    /// A flag that takes no value was given one with `=`.
    #[error("few: option {0} takes no value")]
    UnexpectedValue(String),
}
