//! PDFs among few's formats: told by their header, opened as their pages.

use std::fs::File;
use std::sync::Arc;

use few_doc::Document;
use few_doc::book::Freshness;
use few_doc::look::DocLooksSource;
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};
use few_stream::{FileStamp, HeldBytes};

use crate::detect::is_pdf;
use crate::document::PdfDocument;
use crate::file::PdfFile;
use crate::text_document::PdfTextDocument;

/// Which view of a PDF [`PdfFormat`] opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfOpens {
    /// Its pages, as pictures.
    Pages,
    /// The text read from its pages.
    Text,
}

/// PDF files: a file is one when its first kibibyte holds a PDF's header
/// ([`Confidence::Magic`]); its name has no say.
#[derive(Clone)]
pub struct PdfFormat {
    opens: PdfOpens,
    looks: Option<DocLooksSource>,
}

impl PdfFormat {
    /// The name the format is forced by.
    pub const NAME: &'static str = "pdf";

    /// The format opening a PDF as `opens` says, its text in plain looks.
    #[must_use]
    pub fn new(opens: PdfOpens) -> PdfFormat {
        PdfFormat { opens, looks: None }
    }

    /// This format, the text of each PDF it opens shown in the looks `looks`
    /// gives (asked for when a page's text is first read, on the thread
    /// reading it).
    #[must_use]
    pub fn with_looks(self, looks: DocLooksSource) -> PdfFormat {
        PdfFormat {
            looks: Some(looks),
            ..self
        }
    }
}

impl std::fmt::Debug for PdfFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfFormat")
            .field("opens", &self.opens)
            .field("looks", &self.looks.is_some())
            .finish()
    }
}

impl Format for PdfFormat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        is_pdf(probe.head).then_some(Confidence::Magic)
    }

    /// Opens a file held as a snapshot where its filesystem makes one (else
    /// read into memory, else mapped as it is; see [`HeldBytes::of_file`]),
    /// its size and time written kept to tell when it changes. A stream
    /// (standard input) opens once all of it is in, before which it is no PDF
    /// yet ([`OpenError::NoFormat`]); it is then held in memory, or in a file
    /// of few's own past 256 MiB. A PDF that can't be read (one locked with
    /// a password, or damaged) is [`OpenError::Unreadable`] with the reason.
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
        let file = PdfFile::open(bytes)
            .map_err(|e| OpenError::Unreadable(e.to_string()))?;
        if let Some(looks) = &self.looks {
            file.set_looks(Arc::clone(looks));
        }
        let from = from.map(|from| -> Arc<dyn Freshness> { Arc::new(from) });
        Ok(match self.opens {
            PdfOpens::Pages => Arc::new(PdfDocument::over(file, from)),
            PdfOpens::Text => Arc::new(PdfTextDocument::over(file, from)),
        })
    }
}
