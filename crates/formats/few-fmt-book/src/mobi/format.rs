//! MOBI books among few's formats: told by their first bytes, opened as
//! their text, part after part, or a comic laid out fixed as its pages.

use std::fs::File;
use std::sync::Arc;

use few_doc::Document;
use few_doc::book::{Freshness, UnitText};
use few_fmt_html::HtmlSettings;
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};
use few_stream::{FileStamp, HeldBytes};

use super::detect::is_mobi;
use super::{MobiBook, MobiFile};
use crate::comic::ComicDocument;

/// A MOBI book as a document: its text, part after part (see [`UnitText`]).
pub type MobiDocument = UnitText<MobiFile>;

/// MOBI books (MOBI 6, AZW3, and `.mobi` files holding both texts): a file is
/// one when its first bytes say so ([`Confidence::Magic`]), whatever its
/// name; opened as their text ([`MobiDocument`]), their parts lowered in the
/// settings' looks, or, a comic laid out fixed, as its pages
/// ([`ComicDocument`]; see [`MobiFile::open_book`]).
#[derive(Clone, Debug, Default)]
pub struct MobiFormat {
    settings: HtmlSettings,
}

impl MobiFormat {
    /// The name the format is forced by.
    pub const NAME: &'static str = "mobi";

    /// The format, its books' parts lowered in `settings`' looks.
    #[must_use]
    pub fn new(settings: HtmlSettings) -> MobiFormat {
        MobiFormat { settings }
    }
}

impl Format for MobiFormat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        is_mobi(probe.head).then_some(Confidence::Magic)
    }

    /// Opens a file held as a snapshot where its filesystem makes one (else
    /// read into memory, else mapped as it is; see [`HeldBytes::of_file`]),
    /// stamped first to tell when it changes. A stream (standard input) opens
    /// once all of it is in, before which it is no book yet
    /// ([`OpenError::NoFormat`]); it is then held in memory, or in a file of
    /// few's own past 256 MiB. A book that can't be read (locked, damaged,
    /// too large) is [`OpenError::Unreadable`] with the reason.
    fn open(
        &self,
        input: Input,
        _: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let (bytes, from, name) = match input {
            Input::File(path) => {
                let io = |source| OpenError::Io {
                    path: path.clone(),
                    source,
                };
                let file = File::open(&path).map_err(io)?;
                // Stamped before the bytes are taken: a change in between
                // reads as a change, never the other way round.
                let from =
                    FileStamp::of(&path, &file.metadata().map_err(io)?);
                let bytes = HeldBytes::of_file(&path, file).map_err(io)?;
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                (bytes, Some(from), name)
            }
            Input::Stream { store, name, .. } => {
                if !store.is_complete() {
                    return Err(OpenError::NoFormat);
                }
                let bytes = HeldBytes::of_store(
                    &*store,
                    HeldBytes::MEMORY_LIMIT,
                    None,
                )
                .map_err(|e| OpenError::from_stream(&name, e))?;
                (bytes, None, name)
            }
        };
        let book = MobiFile::open_book(bytes, &self.settings, &name)
            .map_err(|e| OpenError::Unreadable(e.to_string()))?;
        match book {
            MobiBook::Text(file) => {
                let from =
                    from.map(|from| -> Arc<dyn Freshness> { Arc::new(from) });
                Ok(Arc::new(MobiDocument::over(Arc::from(file), from)))
            }
            MobiBook::Pictures(comic) => {
                let comic = Arc::new((*comic).stamped(from));
                Ok(Arc::new(ComicDocument::new(comic)))
            }
        }
    }
}
