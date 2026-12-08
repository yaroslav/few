//! HTML pages among few's formats: told by their names or by how they
//! start, opened as their preview.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use few_doc::Document;
use few_doc::look::{DocLooks, DocLooksSource};
use few_format::{
    Confidence, Format, Input, OpenCx, OpenError, PROBE_LEN, Probe,
};
use few_stream::ByteStore;

use crate::MAX_PAGE_BYTES;
use crate::detect::{Parser, by_name, is_html, xhtml_root};
use crate::document::{HtmlDocument, MEMORY, TooLarge};

/// Why a page can't be shown: the parser gave up on it.
const DAMAGED: &str = "the file is damaged";

/// How pages show: the syntax theme their code is highlighted in, and the
/// looks of their headings, code, links and what frames the text, resolved
/// when a page is first lowered.
#[derive(Clone)]
pub struct HtmlSettings {
    /// The syntax theme of code blocks that name their language.
    pub theme: String,
    /// The document looks.
    pub looks: DocLooksSource,
}

impl Default for HtmlSettings {
    /// Code in the `ansi` theme, plain looks.
    fn default() -> HtmlSettings {
        HtmlSettings {
            theme: "ansi".to_owned(),
            looks: Arc::new(DocLooks::plain),
        }
    }
}

impl fmt::Debug for HtmlSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlSettings")
            .field("theme", &self.theme)
            .finish_non_exhaustive()
    }
}

/// The HTML format: pages told by their names (`.html`, `.htm`, `.xhtml`) or
/// by how they start (a doctype or an `html` tag, or an XML declaration with
/// an XHTML root), opened as their preview ([`HtmlDocument`]).
#[derive(Clone, Debug)]
pub struct HtmlFormat {
    settings: HtmlSettings,
    /// The most a page's preview may hold while it opens.
    memory: u64,
}

impl Default for HtmlFormat {
    fn default() -> HtmlFormat {
        HtmlFormat::new(HtmlSettings::default())
    }
}

impl HtmlFormat {
    /// The name the format is forced by.
    pub const NAME: &'static str = "html";

    /// The format showing pages in `settings`.
    #[must_use]
    pub fn new(settings: HtmlSettings) -> HtmlFormat {
        HtmlFormat {
            settings,
            memory: MEMORY,
        }
    }

    /// The format with a page's preview holding `bytes` at most while it
    /// opens, in place of a gigabyte: for tests of pages too large to show as
    /// pages.
    #[doc(hidden)]
    #[must_use]
    pub fn with_memory(self, bytes: u64) -> HtmlFormat {
        HtmlFormat {
            memory: bytes,
            ..self
        }
    }

    /// The parser the probed page is read with: XML's for an `.xhtml` name or
    /// an XML declaration with an XHTML root, else HTML's.
    #[must_use]
    pub fn parser(probe: &Probe<'_>) -> Parser {
        if probe.path.and_then(by_name) == Some(Parser::Xhtml)
            || xhtml_root(probe.head)
        {
            Parser::Xhtml
        } else {
            Parser::Html
        }
    }

    /// `bytes` lowered: [`OpenError::TooLarge`] for a page whose preview
    /// would hold more than planned, the parser's panic on a hostile page
    /// caught as a damaged file.
    fn lowered(
        &self,
        bytes: &[u8],
        path: Option<&Path>,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let head = &bytes[..bytes.len().min(PROBE_LEN)];
        let parser = HtmlFormat::parser(&Probe { path, head });
        few_doc::catch_panic(|| {
            HtmlDocument::lower_as(
                bytes,
                path,
                parser,
                &self.settings,
                self.memory,
            )
        })
        .map_err(|_| OpenError::Unreadable(DAMAGED.to_owned()))?
        .map(|doc| Arc::new(doc) as Arc<dyn Document>)
        .map_err(too_large)
    }
}

impl Format for HtmlFormat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    /// [`Confidence::Extension`] for a page's name (any case),
    /// [`Confidence::FirstLine`] for one that starts as a page, `None`
    /// otherwise.
    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence> {
        if probe.path.and_then(by_name).is_some() {
            Some(Confidence::Extension)
        } else if is_html(probe.head) || xhtml_root(probe.head) {
            Some(Confidence::FirstLine)
        } else {
            None
        }
    }

    /// Reads the page whole and lowers it, relative links joined to its
    /// folder. A stream (standard input) opens once all of it is in, before
    /// which it is no page yet ([`OpenError::NoFormat`]), its links joined to
    /// its hint's folder (a compressed page's: what was saved beside it is
    /// found), else the working folder. A page larger than
    /// [`MAX_PAGE_BYTES`], or one whose preview would hold more than a
    /// gigabyte, is [`OpenError::TooLarge`]; one the parser gives up on
    /// [`OpenError::Unreadable`].
    fn open(
        &self,
        input: Input,
        _: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError> {
        match input {
            Input::File(path) => {
                let io = |source| OpenError::Io {
                    path: path.clone(),
                    source,
                };
                let file = File::open(&path).map_err(io)?;
                let len = file.metadata().map_err(io)?.len();
                if len > MAX_PAGE_BYTES {
                    return Err(too_large(TooLarge));
                }
                // Room for what it holds now, so reading it never grows the
                // buffer.
                let mut bytes = Vec::with_capacity(len as usize + 1);
                file.take(MAX_PAGE_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(io)?;
                if bytes.len() as u64 > MAX_PAGE_BYTES {
                    return Err(too_large(TooLarge));
                }
                self.lowered(&bytes, Some(&path))
            }
            Input::Stream { store, name, hint } => {
                if !store.is_complete() {
                    return Err(OpenError::NoFormat);
                }
                let len = store.len();
                if len > MAX_PAGE_BYTES {
                    return Err(too_large(TooLarge));
                }
                let bytes = read_all(&*store, len)
                    .map_err(|e| OpenError::from_stream(&name, e))?;
                self.lowered(&bytes, hint.as_deref())
            }
        }
    }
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

/// A page too large to show as a page, as an opening's answer.
fn too_large(why: TooLarge) -> OpenError {
    OpenError::TooLarge(why.to_string())
}
