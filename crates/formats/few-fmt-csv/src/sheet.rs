//! What a CSV document tells about itself as a table: its columns, its
//! header, its facts, and the line of the file each row starts on.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use csvwalker::{ByteSource, CsvWalker, Separator};
use few_doc::table::{Sheet, TableColumns};
use few_doc::{BlockId, LineNumber};
use few_stream::io_reason;

use crate::store::Store;

/// A CSV document's table: shared by the document, which decides its header
/// again when its file is written anew, and the viewer.
pub(crate) struct CsvSheet {
    walker: Arc<CsvWalker<Store>>,
    columns: Arc<TableColumns>,
    /// Whether the first record names the columns.
    header: AtomicBool,
    /// The document's read error not said yet, where a read of the sheet's
    /// own goes too.
    error: Arc<Mutex<Option<String>>>,
}

impl CsvSheet {
    pub(crate) fn new(
        walker: Arc<CsvWalker<Store>>,
        columns: Arc<TableColumns>,
        header: bool,
        error: Arc<Mutex<Option<String>>>,
    ) -> CsvSheet {
        CsvSheet {
            walker,
            columns,
            header: AtomicBool::new(header),
            error,
        }
    }

    /// Whether the first record names the columns, as decided, whether there
    /// is one or not.
    pub(crate) fn first_names_columns(&self) -> bool {
        self.header.load(Ordering::Acquire)
    }

    /// Whether the table has a header row: its first record names the
    /// columns, and there is a first record.
    pub(crate) fn has_header(&self) -> bool {
        self.first_names_columns() && !self.walker.source().is_empty()
    }

    /// Decides again whether the first record names the columns.
    pub(crate) fn set_header(&self, header: bool) {
        self.header.store(header, Ordering::Release);
    }
}

/// How a separator is written in the info box: as itself, unless it shows as
/// nothing (a tab, a space, a control byte).
fn separator_name(separator: u8) -> String {
    match separator {
        b'\t' => "tab".to_owned(),
        b' ' => "space".to_owned(),
        b'!'..=b'~' => char::from(separator).to_string(),
        _ => format!("byte {separator:#04x}"),
    }
}

impl Sheet for CsvSheet {
    fn columns(&self) -> &Arc<TableColumns> {
        &self.columns
    }

    /// The first record, when it names the columns: its id is 0.
    fn header(&self) -> Option<BlockId> {
        self.has_header().then_some(BlockId(0))
    }

    /// What kind of table it is (`TSV` when tabs separate its cells, else
    /// `CSV`), how many columns it has, its separator, and whether its first
    /// row is the header.
    fn facts(&self) -> Vec<(&'static str, String)> {
        let separator = self.walker.separator();
        let format = if separator == Separator::TAB {
            "TSV"
        } else {
            "CSV"
        };
        let header = if self.has_header() { "yes" } else { "no" };
        vec![
            ("Format", format.to_owned()),
            ("Columns", self.columns.len().to_string()),
            ("Separator", separator_name(separator.get())),
            ("Header", header.to_owned()),
        ]
    }

    /// Known once the walk through the records has been there. A read error
    /// leaves it pending and is said as the document's other read errors are
    /// ([`take_error`](few_doc::Document::take_error)).
    fn source_line(&self, id: BlockId) -> LineNumber {
        match self.walker.line_of(id.0) {
            Ok(line) => line.map_or(LineNumber::Pending, LineNumber::Known),
            Err(e) => {
                *self.error.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some(io_reason(&e));
                LineNumber::Pending
            }
        }
    }

    /// The separator the table was opened with: found or given, it stays
    /// while the document lasts.
    fn separator(&self) -> Option<u8> {
        Some(self.walker.separator().get())
    }
}
