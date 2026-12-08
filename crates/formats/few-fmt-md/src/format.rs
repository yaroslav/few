//! Markdown among few's formats: told by its name, opened as its preview.

use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use few_doc::Document;
use few_fmt_html::{HtmlDocument, HtmlSettings, TooLarge, Written};
use few_format::{
    Confidence, Format, Input, OpenCx, OpenError, Probe, TextEncoding,
};
use few_stream::ByteStore;

use crate::detect::is_markdown_name;
use crate::write::write_page;

/// Why a file can't be shown: the parser gave up on it.
const DAMAGED: &str = "the file is damaged";

/// Why a file shows as its text: its preview would be too large.
const TOO_LARGE: &str = "too large to show as a preview";

/// The largest markdown file few shows as a preview; a larger one shows as
/// its text.
pub const MAX_MARKDOWN_BYTES: u64 = 32 << 20;

/// Markdown files: told by their names, opened as their preview (an HTML page
/// few writes and shows), each block mapped to its line of the file.
#[derive(Clone, Debug)]
pub struct MarkdownFormat {
    settings: HtmlSettings,
    /// The most a preview's page may hold while it is lowered.
    memory: u64,
}

impl Default for MarkdownFormat {
    fn default() -> MarkdownFormat {
        MarkdownFormat::new(HtmlSettings::default())
    }
}

/// The most a preview's page holds while it is lowered, as a page's.
const MEMORY: u64 = 1 << 30;

impl MarkdownFormat {
    /// The name the format is forced by.
    pub const NAME: &'static str = "markdown";

    /// The format showing previews in `settings` (a page's: its code's theme,
    /// its looks).
    #[must_use]
    pub fn new(settings: HtmlSettings) -> MarkdownFormat {
        MarkdownFormat {
            settings,
            memory: MEMORY,
        }
    }

    /// The format with a preview's page holding `bytes` at most while it is
    /// lowered, in place of a gigabyte: for tests of files too large to show
    /// as a preview.
    #[doc(hidden)]
    #[must_use]
    pub fn with_memory(self, bytes: u64) -> MarkdownFormat {
        MarkdownFormat {
            memory: bytes,
            ..self
        }
    }

    /// The preview of markdown `bytes`, text in `encoding`, read from `path`
    /// when it is a file.
    fn preview(
        &self,
        bytes: &[u8],
        path: Option<&Path>,
        encoding: TextEncoding,
    ) -> Result<Arc<dyn Document>, OpenError> {
        few_doc::catch_panic(|| {
            let text = decoded(bytes, encoding);
            let page = write_page(&text)?;
            // The page is lowered beside the file's bytes, which its source
            // shows: not beside a decoded copy of them too.
            drop(text);
            let mut facts = vec![("Format", "Markdown".to_owned())];
            if let Some(title) = page.title {
                facts.push(("Title", title));
            }
            facts.push(("Encoding", encoding.said()));
            let written = Written {
                html: &page.html,
                lines: &page.lines,
                source: bytes,
                facts,
            };
            HtmlDocument::lower_written_within(
                written,
                path,
                &self.settings,
                self.memory,
            )
        })
        .map_err(|_| OpenError::Unreadable(DAMAGED.to_owned()))?
        .map(|doc| Arc::new(doc) as Arc<dyn Document>)
        .map_err(too_large)
    }
}

impl Format for MarkdownFormat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    /// [`Confidence::Extension`] for a markdown name; nothing by content (a
    /// stream is markdown only when the format is forced).
    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        probe
            .path
            .is_some_and(is_markdown_name)
            .then_some(Confidence::Extension)
    }

    /// Reads the file whole, decodes it in `cx.encoding` and shows its
    /// preview, pictures and relative links joined to its folder. A stream
    /// (standard input, what a compressed file holds) opens once all of it is
    /// in, before which it is no preview yet ([`OpenError::NoFormat`]), its
    /// links joined to its hint's folder. A file larger than
    /// [`MAX_MARKDOWN_BYTES`], or one whose preview would hold too much, is
    /// [`OpenError::TooLarge`].
    fn open(
        &self,
        input: Input,
        cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        match input {
            Input::File(path) => {
                let io = |source| OpenError::Io {
                    path: path.clone(),
                    source,
                };
                let file = File::open(&path).map_err(io)?;
                let len = file.metadata().map_err(io)?.len();
                if len > MAX_MARKDOWN_BYTES {
                    return Err(too_large(TooLarge));
                }
                // Room for what it holds now, so reading it never grows the
                // buffer.
                let mut bytes = Vec::with_capacity(len as usize + 1);
                file.take(MAX_MARKDOWN_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(io)?;
                if bytes.len() as u64 > MAX_MARKDOWN_BYTES {
                    return Err(too_large(TooLarge));
                }
                self.preview(&bytes, Some(&path), cx.encoding)
            }
            Input::Stream { store, name, hint } => {
                if !store.is_complete() {
                    return Err(OpenError::NoFormat);
                }
                let len = store.len();
                if len > MAX_MARKDOWN_BYTES {
                    return Err(too_large(TooLarge));
                }
                let bytes = read_all(&*store, len)
                    .map_err(|e| OpenError::from_stream(&name, e))?;
                self.preview(&bytes, hint.as_deref(), cx.encoding)
            }
        }
    }
}

/// `bytes` as text in `encoding`, a byte order mark left out; a byte or a
/// sequence the encoding can't read becomes U+FFFD. Valid UTF-8 is borrowed
/// as it always was.
pub(crate) fn decoded(bytes: &[u8], encoding: TextEncoding) -> Cow<'_, str> {
    if encoding.is_utf8() {
        let unmarked = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if let Ok(text) = std::str::from_utf8(unmarked) {
            return Cow::Borrowed(text);
        }
    }
    encoding.encoding().decode_with_bom_removal(bytes).0
}

/// The first `len` bytes of `store` (what it holds, should it end before).
fn read_all(store: &dyn ByteStore, len: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0; usize::try_from(len).unwrap_or(usize::MAX)];
    let mut at = 0;
    while at < bytes.len() {
        match store.read_direct(at as u64, &mut bytes[at..])? {
            0 => break,
            n => at += n,
        }
    }
    bytes.truncate(at);
    Ok(bytes)
}

/// A preview too large to show, as an opening's answer.
fn too_large(_: TooLarge) -> OpenError {
    OpenError::TooLarge(TOO_LARGE.to_owned())
}
