//! CSV and TSV files as tables.
//!
//! The file is read with [`csvwalker`]: its separator and header found from
//! its name and first rows, its records reached anywhere at once, and a walk
//! through the bytes that finds where every record starts for sure, run as
//! few runs work in the background.
//!
//! A [`CsvDocument`] is such a file as a table: each record a row of cells,
//! the header apart, and columns shared by every row, as wide as the first
//! rows' cells show, each cell in the look of what it holds ([`CsvLooks`]).
//! [`CsvFormat`] tells tables from other files and opens them, as
//! [`CsvSettings`] say. A table of text in another encoding than UTF-8 is an
//! [`EncodedCsvDocument`], each record decoded before its cells are read
//! ([`open_table`] picks).

#![warn(missing_docs)]

mod cells;
mod document;
mod format;
mod looks;
mod search;
mod sheet;
mod store;
mod walking;
mod widths;

pub use csvwalker::{HeaderSetting, NameHint, Separator, SeparatorSetting};
pub use document::CsvDocument;
pub use document::encoded::EncodedCsvDocument;
pub use format::{CsvFormat, CsvSettings, open_table};
pub use looks::CsvLooks;
pub use store::Store;
