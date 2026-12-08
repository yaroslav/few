//! Comics among few's formats: told by their name and by the archive they
//! are.

use std::ffi::OsStr;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

use few_doc::Document;
use few_format::{Confidence, Format, Input, OpenCx, OpenError, Probe};
use few_stream::{ByteStore, FileStamp, FileStore};

use super::{ComicDocument, ComicFile, container_of, first_bytes};

/// The names comics go by.
const NAMES: &[&str] = &["cbz", "cb7", "cbt", "cbr"];

/// Comic books and manga: a file named `.cbz`, `.cb7`, `.cbt` or `.cbr` (any
/// case) whose first bytes start a zip, a 7z, a tar or a RAR archive
/// ([`Confidence::Extension`]; the archive told by its bytes, whatever the
/// name says), opened as its spreads ([`ComicDocument`]). A plain archive is
/// a comic only when the format is forced.
#[derive(Clone, Debug, Default)]
pub struct ComicFormat;

impl ComicFormat {
    /// The name the format is forced by.
    pub const NAME: &'static str = "comic";
}

impl Format for ComicFormat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        let named = probe
            .path
            .and_then(Path::extension)
            .and_then(OsStr::to_str)
            .is_some_and(|ext| {
                NAMES.iter().any(|name| ext.eq_ignore_ascii_case(name))
            });
        (named && container_of(probe.head).is_some())
            .then_some(Confidence::Extension)
    }

    /// Opens a file read in place, stamped first to tell when it changes; a
    /// stream once all of it is in, before which it is no comic yet
    /// ([`OpenError::NoFormat`]). A comic that can't be read (RAR, locked,
    /// damaged, too large) is [`OpenError::Unreadable`] with the reason; a
    /// file that is no archive few reads, when the format is forced, `not a
    /// comic archive`.
    fn open(
        &self,
        input: Input,
        _: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let (store, from, name): (Arc<dyn ByteStore>, _, _) = match input {
            Input::File(path) => {
                let io = |source| OpenError::Io {
                    path: path.clone(),
                    source,
                };
                let file = File::open(&path).map_err(io)?;
                // Stamped before the bytes are read: a change in between
                // reads as a change.
                let from =
                    FileStamp::of(&path, &file.metadata().map_err(io)?);
                let store = FileStore::from_file(file).map_err(io)?;
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                (Arc::new(store), Some(from), name)
            }
            Input::Stream { store, name, .. } => {
                if !store.is_complete() {
                    return Err(OpenError::NoFormat);
                }
                (store, None, name)
            }
        };
        let mut head = [0; 512];
        let n = first_bytes(&*store, &mut head);
        if container_of(&head[..n]).is_none() {
            return Err(OpenError::Unreadable(
                "not a comic archive".to_owned(),
            ));
        }
        let file = ComicFile::open(store, from, &name)
            .map_err(|e| OpenError::Unreadable(e.to_string()))?;
        Ok(Arc::new(ComicDocument::new(Arc::new(file))))
    }
}
