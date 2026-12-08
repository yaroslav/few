//! The table format: which files are tables, and opening them as
//! [`CsvDocument`]s.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use csvwalker::{HeaderSetting, NameHint, SeparatorSetting, sniff};
use few_doc::Document;
use few_format::{
    Confidence, Format, Input, OpenCx, OpenError, Probe, TextEncoding,
};
use few_stream::ByteStore;

use crate::document::CsvDocument;
use crate::document::encoded::EncodedCsvDocument;
use crate::looks::CsvLooks;

/// How tables are read: the separator, whether the first record names the
/// columns, and how cells look by what they hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsvSettings {
    /// The separator, or found from the name and the content.
    pub separator: SeparatorSetting,
    /// Whether the first record is the header, or found from the content.
    pub header: HeaderSetting,
    /// How cells look by what they hold.
    pub looks: CsvLooks,
}

impl Default for CsvSettings {
    /// The separator and the header found from the file; every cell in the
    /// text's own look.
    fn default() -> CsvSettings {
        CsvSettings {
            separator: SeparatorSetting::Auto,
            header: HeaderSetting::Auto,
            looks: CsvLooks::default(),
        }
    }
}

/// CSV and TSV files, shown as tables.
#[derive(Clone, Copy, Debug, Default)]
pub struct CsvFormat {
    settings: CsvSettings,
}

impl CsvFormat {
    /// The name the format is forced by.
    pub const NAME: &'static str = "csv";

    /// The format reading tables as `settings` say.
    #[must_use]
    pub fn new(settings: CsvSettings) -> CsvFormat {
        CsvFormat { settings }
    }
}

impl Format for CsvFormat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    /// A file named `.csv`, `.tsv` or `.tab` is a table by its name
    /// ([`Confidence::Extension`]); any other is one when its first rows are
    /// ([`Confidence::FirstLine`]; see [`sniff`]). So a picture, a manual
    /// page or coloured text, known by what they hold, stay what they are,
    /// and so does a file whose name gives its language; a table without such
    /// a name comes before what syntax highlighting finds in a first line
    /// when it is registered first.
    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        let hint = probe.path.map_or(NameHint::Other, NameHint::of);
        sniff(
            probe.head,
            hint,
            self.settings.separator,
            self.settings.header,
        )?;
        Some(if hint == NameHint::Other {
            Confidence::FirstLine
        } else {
            Confidence::Extension
        })
    }

    /// Opens the input as a table ([`open_table`]), a stream as it is now,
    /// named by its hint when it has one. An error reading it carries the
    /// file's path or the stream's name.
    fn open(
        &self,
        input: Input,
        cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let (hint, name) = match &input {
            Input::File(path) => (NameHint::of(path), path.clone()),
            Input::Stream { name, hint, .. } => (
                hint.as_deref().map_or(NameHint::Other, NameHint::of),
                PathBuf::from(name),
            ),
        };
        let store = input.into_store()?;
        open_table(store, &name, hint, self.settings, cx.encoding)
    }
}

/// Opens `store`, text in `encoding`, as a table: text in UTF-8 as a
/// [`CsvDocument`], text in any other encoding as an [`EncodedCsvDocument`],
/// which decodes each record before its cells are read. The one choice
/// between them is made here.
///
/// # Errors
///
/// As [`CsvDocument::open`]'s and [`EncodedCsvDocument::open`]'s.
pub fn open_table(
    store: Arc<dyn ByteStore>,
    name: &Path,
    hint: NameHint,
    settings: CsvSettings,
    encoding: TextEncoding,
) -> Result<Arc<dyn Document>, OpenError> {
    if encoding.is_utf8() {
        Ok(Arc::new(CsvDocument::open(store, name, hint, settings)?))
    } else {
        Ok(Arc::new(EncodedCsvDocument::open(
            store, name, hint, settings, encoding,
        )?))
    }
}
