//! FB2 books among few's formats: told by their root element (or a zip
//! holding one), or by their names; opened as their text, part by part.

use std::fs::File;
use std::sync::Arc;

use few_doc::Document;
use few_doc::book::{Freshness, UnitText};
use few_doc::look::DocLooksSource;
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};
use few_stream::{FileStamp, HeldBytes};

use super::Fb2File;
use super::detect::{is_fb2, is_zipped_fb2, named_fb2};

/// An FB2 book's text, as few shows it.
pub type Fb2Document = UnitText<Fb2File>;

/// FB2 books: a file is one when its root element is `FictionBook`, or when
/// it is a zip whose first entry is an `.fb2` ([`Confidence::Magic`]); a name
/// ending `.fb2`, `.fbz` or `.fb2.zip` over a head that starts as one would
/// ([`Confidence::Extension`]).
#[derive(Clone)]
pub struct Fb2Format {
    looks: DocLooksSource,
}

impl Fb2Format {
    /// The name the format is forced by.
    pub const NAME: &'static str = "fb2";

    /// The format, each book's text in the looks `looks` gives (asked for
    /// when a part is first built, on the thread building it).
    #[must_use]
    pub fn new(looks: DocLooksSource) -> Fb2Format {
        Fb2Format { looks }
    }
}

impl std::fmt::Debug for Fb2Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fb2Format").finish_non_exhaustive()
    }
}

impl Format for Fb2Format {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        if is_fb2(probe.head) || is_zipped_fb2(probe.head) {
            return Some(Confidence::Magic);
        }
        probe
            .path
            .is_some_and(|path| named_fb2(path, probe.head))
            .then_some(Confidence::Extension)
    }

    /// Opens a file held as a snapshot where its filesystem makes one (else
    /// read into memory, else mapped as it is), its size and time written
    /// kept to tell when it changes. A stream (standard input) opens once all
    /// of it is in, before which it is no book yet ([`OpenError::NoFormat`]).
    /// A book that can't be read is [`OpenError::Unreadable`] with the
    /// reason.
    fn open(
        &self,
        input: Input,
        _: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let (bytes, from) = match input {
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
                (HeldBytes::of_file(&path, file).map_err(io)?, Some(from))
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
                (bytes, None)
            }
        };
        let file = Fb2File::open_in(bytes, Some(Arc::clone(&self.looks)))
            .map_err(|e| OpenError::Unreadable(e.to_string()))?;
        let from = from.map(|from| -> Arc<dyn Freshness> { Arc::new(from) });
        Ok(Arc::new(Fb2Document::over(Arc::new(file), from)))
    }
}
