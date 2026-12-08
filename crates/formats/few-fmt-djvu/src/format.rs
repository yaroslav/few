//! DjVu files among few's formats: told by their first bytes, opened as
//! their pages.

use std::fs::File;
use std::sync::Arc;

use few_doc::Document;
use few_doc::book::{Freshness, PageView};
use few_doc::look::DocLooksSource;
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};
use few_stream::{FileStamp, HeldBytes};

use crate::detect::is_djvu;
use crate::file::{DjvuError, DjvuFile};
use crate::open::MAX_FILE_BYTES;

/// DjVu files: a file is one when its first bytes say it is a DjVu document
/// ([`Confidence::Magic`]); its name has no say.
#[derive(Clone, Default)]
pub struct DjvuFormat {
    looks: Option<DocLooksSource>,
}

impl DjvuFormat {
    /// The name the format is forced by.
    pub const NAME: &'static str = "djvu";

    /// The format, its text in plain looks.
    #[must_use]
    pub fn new() -> DjvuFormat {
        DjvuFormat::default()
    }

    /// This format, the text of each DjVu it opens shown in the looks `looks`
    /// gives (asked for when a page's text is first read, on the thread
    /// reading it).
    #[must_use]
    pub fn with_looks(self, looks: DocLooksSource) -> DjvuFormat {
        DjvuFormat { looks: Some(looks) }
    }
}

impl std::fmt::Debug for DjvuFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DjvuFormat")
            .field("looks", &self.looks.is_some())
            .finish()
    }
}

/// `e` as the reason a DjVu isn't shown.
fn unreadable(e: DjvuError) -> OpenError {
    OpenError::Unreadable(e.to_string())
}

impl Format for DjvuFormat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        is_djvu(probe.head).then_some(Confidence::Magic)
    }

    /// Opens a file held as a snapshot where its file system makes one (else
    /// read into memory, else mapped as it is; see [`HeldBytes::of_file`]),
    /// its size and time written kept to tell when it changes, the pages an
    /// index names read from its folder. A file larger than few holds is
    /// refused by its length, before it is read. A stream (standard input)
    /// opens once all of it is in, before which it is no DjVu yet
    /// ([`OpenError::NoFormat`]). A DjVu that can't be read is
    /// [`OpenError::Unreadable`] with the reason.
    fn open(
        &self,
        input: Input,
        _: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let (file, from) = match input {
            Input::File(path) => {
                let io = |source| OpenError::Io {
                    path: path.clone(),
                    source,
                };
                let opened = File::open(&path).map_err(io)?;
                let meta = opened.metadata().map_err(io)?;
                if meta.len() > MAX_FILE_BYTES {
                    return Err(unreadable(DjvuError::TooLarge));
                }
                // Stamped before the bytes are taken: a change in between
                // reads as a change, never the other way round.
                let from = FileStamp::of(&path, &meta);
                let bytes = HeldBytes::of_file(&path, opened).map_err(io)?;
                let file = DjvuFile::open(bytes, path.parent())
                    .map_err(unreadable)?;
                (file, Some(from))
            }
            Input::Stream { store, name, .. } => {
                if !store.is_complete() {
                    return Err(OpenError::NoFormat);
                }
                if store.len() > MAX_FILE_BYTES {
                    return Err(unreadable(DjvuError::TooLarge));
                }
                let bytes = HeldBytes::of_store(
                    &*store,
                    HeldBytes::MEMORY_LIMIT,
                    None,
                )
                .map_err(|e| OpenError::from_stream(&name, e))?;
                (DjvuFile::open(bytes, None).map_err(unreadable)?, None)
            }
        };
        if let Some(looks) = &self.looks {
            file.set_looks(Arc::clone(looks));
        }
        let from = from.map(|from| -> Arc<dyn Freshness> { Arc::new(from) });
        Ok(Arc::new(PageView::over(file, from)))
    }
}
