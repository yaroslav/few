//! Hand-written, less-compatible option parser for `few`.
//!
//! [`Options::parse`] applies the sources in order `$LESS` < `$FEW` < argv
//! onto one [`Options`]. [`Toggle`] names the options the pager flips while
//! it runs. [`Config`] reads the settings file `few.toml`, which
//! [`Options::parse_with_config`] applies between `$LESS` and `$FEW`.

#![warn(missing_docs)]

mod config;
mod error;
mod options;
mod parse;
mod toggle;

pub use config::{Config, ConfigError, TEMPLATE};
pub use error::OptError;
pub use options::{
    CaseOpt, CsvHeader, CsvSeparator, Images, MarkdownOpens, MatchShift,
    Options, Preset, StartCmd,
};
pub use toggle::Toggle;
