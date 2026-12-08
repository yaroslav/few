//! The format plugin API: every document format plugs in through [`Format`].

#![warn(missing_docs)]

use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use few_doc::Document;
use few_stream::{ByteStore, FileStore};

pub mod encoding;

pub use encoding::{EncodingSetting, GUESS_WINDOW, TextEncoding, Told};

/// How sure a format is that it can display the probed input; higher wins.
///
/// Variants are ordered from weakest to strongest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Confidence {
    /// Matches anything; used only when nothing better does.
    Fallback,
    /// Recognised from the first line (e.g. a shebang).
    FirstLine,
    /// Recognised from the file name extension.
    Extension,
    /// Recognised from magic bytes in the content.
    Magic,
}

/// What detection gets to look at.
#[derive(Clone, Copy, Debug)]
pub struct Probe<'a> {
    /// The input's path, when it has one.
    pub path: Option<&'a Path>,
    /// The first bytes of the input (at most [`PROBE_LEN`]).
    pub head: &'a [u8],
}

/// Number of leading bytes handed to detection.
pub const PROBE_LEN: usize = 64 * 1024;

/// What a format is asked to open.
#[derive(Clone)]
pub enum Input {
    /// A file on disk.
    File(PathBuf),
    /// Bytes behind a store that is not a file the format opens itself, such
    /// as standard input or what a compressed file holds. It has no path;
    /// detection goes by a name only when it has a hint.
    Stream {
        /// The bytes.
        store: Arc<dyn ByteStore>,
        /// What the input is called to people (`stdin` for standard input);
        /// errors carry it in place of a path.
        name: String,
        /// The name the bytes would have as a file, for detection only (a
        /// compressed file's name less its suffix: `notes.md` for
        /// `notes.md.gz`); `None` for standard input and pipes.
        hint: Option<PathBuf>,
    },
}

impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => f.debug_tuple("File").field(path).finish(),
            Self::Stream { store, name, hint } => f
                .debug_struct("Stream")
                .field("name", name)
                .field("hint", hint)
                .field("len", &store.len())
                .finish(),
        }
    }
}

impl Input {
    /// The bytes the input stands for: the file opened, or the stream's
    /// store.
    ///
    /// # Errors
    ///
    /// [`OpenError::Io`] with the path when the file cannot be opened.
    pub fn into_store(self) -> Result<Arc<dyn ByteStore>, OpenError> {
        Ok(match self {
            Self::File(path) => Arc::new(
                FileStore::open(&path)
                    .map_err(|source| OpenError::Io { path, source })?,
            ),
            Self::Stream { store, .. } => store,
        })
    }
}

/// The first [`PROBE_LEN`] bytes of `store` within its length.
///
/// Never refreshes the store: a refresh outside the document would hide
/// growth from it.
///
/// # Errors
///
/// When the store cannot be read.
pub fn stream_head(store: &dyn ByteStore) -> io::Result<Vec<u8>> {
    let want = store.len().min(PROBE_LEN as u64) as usize;
    let mut head = vec![0; want];
    let mut at = 0;
    while at < want {
        match store.read_at(at as u64, &mut head[at..])? {
            0 => break,
            n => at += n,
        }
    }
    head.truncate(at);
    Ok(head)
}

impl OpenError {
    /// The error for the stream called `name` that could not be read.
    #[must_use]
    pub fn from_stream(name: &str, source: io::Error) -> Self {
        Self::Io {
            path: PathBuf::from(name),
            source,
        }
    }
}

/// What every format is told when opening.
#[derive(Clone, Debug, Default)]
pub struct OpenCx {
    /// What the text is encoded in (UTF-8 unless the opener told otherwise).
    pub encoding: TextEncoding,
}

/// Why an input could not be opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The input could not be read.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// No registered format recognises the input, or the requested format
    /// name is not registered.
    #[error("no format can display this input")]
    NoFormat,
    /// The input is in the format detected, but can't be read (damaged, or
    /// locked); the reason is for people.
    #[error("{0}")]
    Unreadable(String),
    /// The input is in the format detected, but too large for it: it may
    /// still show another way (as its text); the reason is for people.
    #[error("{0}")]
    TooLarge(String),
}

/// A document format plugin: detects its inputs and opens them as documents.
pub trait Format: Send + Sync {
    /// The name the format is selected by when it is forced.
    fn name(&self) -> &'static str;

    /// How well this format can display the probed input, or `None` when it
    /// cannot.
    fn detect(&self, probe: &Probe<'_>) -> Option<Confidence>;

    /// Opens `input` as a document.
    ///
    /// # Errors
    ///
    /// An [`OpenError`] when the input cannot be read or is not valid for
    /// this format.
    fn open(
        &self,
        input: Input,
        cx: &OpenCx,
    ) -> Result<Arc<dyn Document>, OpenError>;
}

/// An ordered set of formats; picks one for an input and opens it.
///
/// Registered formats are searched in registration order.
#[derive(Default)]
pub struct Registry {
    formats: Vec<Box<dyn Format>>,
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.formats.iter().map(|format| format.name()))
            .finish()
    }
}

impl Registry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// This registry with `format` registered after the existing ones.
    #[must_use]
    pub fn with(mut self, format: impl Format + 'static) -> Self {
        self.formats.push(Box::new(format));
        self
    }

    /// The format registered as `name`; its own detection is not consulted.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<&dyn Format> {
        self.formats.iter().find(|f| f.name() == name).map(|f| &**f)
    }

    /// The most confident format for `probe`; the earliest registered wins
    /// ties.
    #[must_use]
    pub fn detect(&self, probe: &Probe<'_>) -> Option<&dyn Format> {
        let mut best: Option<(Confidence, &dyn Format)> = None;
        for f in &self.formats {
            if let Some(c) = f.detect(probe)
                && best.is_none_or(|(b, _)| c > b)
            {
                best = Some((c, &**f));
            }
        }
        best.map(|(_, f)| f)
    }

    /// Opens `input` with the format named `forced`, or else with the most
    /// confident detected one (a stream probed by its hint, when it has one).
    /// The head of the input is read first, so an unreadable input is an
    /// error even when a format is forced.
    ///
    /// # Errors
    ///
    /// [`OpenError::Io`] when the head cannot be read;
    /// [`OpenError::NoFormat`] when nothing matches or the forced name is
    /// unknown; otherwise the chosen format's own error.
    pub fn open(
        &self,
        input: Input,
        cx: &OpenCx,
        forced: Option<&str>,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let (path, head) = match &input {
            Input::File(path) => (
                Some(path.as_path()),
                read_head(path).map_err(|source| OpenError::Io {
                    path: path.clone(),
                    source,
                })?,
            ),
            Input::Stream { store, name, hint } => (
                hint.as_deref(),
                stream_head(&**store)
                    .map_err(|source| OpenError::from_stream(name, source))?,
            ),
        };
        let probe = Probe { path, head: &head };
        let format = forced
            .map_or_else(|| self.detect(&probe), |name| self.find(name))
            .ok_or(OpenError::NoFormat)?;
        format.open(input, cx)
    }
}

fn read_head(path: &Path) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    std::fs::File::open(path)?
        .take(PROBE_LEN as u64)
        .read_to_end(&mut head)?;
    Ok(head)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A format that recognises every input with a fixed confidence, or
    /// recognises nothing.
    struct Fixed(&'static str, Option<Confidence>);

    impl Format for Fixed {
        fn name(&self) -> &'static str {
            self.0
        }
        fn detect(&self, _: &Probe) -> Option<Confidence> {
            self.1
        }
        fn open(
            &self,
            _: Input,
            _: &OpenCx,
        ) -> Result<Arc<dyn Document>, OpenError> {
            Err(OpenError::NoFormat)
        }
    }

    /// Formats in registration order.
    type Formats<'a> = &'a [(&'static str, Option<Confidence>)];

    fn registry(formats: Formats) -> Registry {
        formats
            .iter()
            .fold(Registry::new(), |r, &(name, c)| r.with(Fixed(name, c)))
    }

    fn detected(
        formats: Formats,
        forced: Option<&str>,
    ) -> Option<&'static str> {
        let probe = Probe {
            path: None,
            head: b"",
        };
        let registry = registry(formats);
        let format = match forced {
            Some(name) => registry.find(name),
            None => registry.detect(&probe),
        };
        format.map(|f| f.name())
    }

    #[test]
    fn detect_picks_the_forced_or_most_confident_format() {
        use Confidence::{Extension, Fallback, FirstLine, Magic};
        // Weakest first: every stronger confidence beats every weaker one,
        // whichever was registered first.
        let strength = [Fallback, FirstLine, Extension, Magic];
        for (i, &weak) in strength.iter().enumerate() {
            for &strong in &strength[i + 1..] {
                let (w, s) = (("weak", Some(weak)), ("strong", Some(strong)));
                assert_eq!(
                    detected(&[w, s], None),
                    Some("strong"),
                    "{strong:?} over {weak:?}"
                );
                assert_eq!(
                    detected(&[s, w], None),
                    Some("strong"),
                    "{strong:?} over {weak:?}"
                );
            }
        }
        let table: &[(Formats, Option<&str>, Option<&str>)] = &[
            // Ties go to the first registered.
            (
                &[("first", Some(Extension)), ("second", Some(Extension))],
                None,
                Some("first"),
            ),
            // Formats that do not recognise the input are skipped.
            (&[("no", None), ("yes", Some(Fallback))], None, Some("yes")),
            (&[("no", None)], None, None),
            // A forced format is used whatever it or the others detect, but
            // only if it is registered.
            (&[("no", None)], Some("no"), Some("no")),
            (&[("a", Some(Fallback))], Some("zzz"), None),
        ];
        for &(formats, forced, want) in table {
            assert_eq!(
                detected(formats, forced),
                want,
                "{formats:?}, forced {forced:?}"
            );
        }
    }

    /// A file holding `data`, removed when dropped.
    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn temp(tag: &str, data: &[u8]) -> Temp {
        let p = std::env::temp_dir()
            .join(format!("few-format-{}-{tag}", std::process::id()));
        std::fs::write(&p, data).unwrap();
        Temp(p)
    }

    type Seen = Arc<std::sync::Mutex<Vec<(Vec<u8>, Option<PathBuf>)>>>;

    /// Records every probe it sees and opens nothing.
    struct Rec(Seen);
    impl Format for Rec {
        fn name(&self) -> &'static str {
            "rec"
        }
        fn detect(&self, p: &Probe) -> Option<Confidence> {
            let path = p.path.map(PathBuf::from);
            self.0.lock().unwrap().push((p.head.to_vec(), path));
            Some(Confidence::Fallback)
        }
        fn open(
            &self,
            _: Input,
            _: &OpenCx,
        ) -> Result<Arc<dyn Document>, OpenError> {
            Err(OpenError::NoFormat)
        }
    }

    /// A store with `bytes` that fails every read when `fail` is set.
    struct Store {
        bytes: Vec<u8>,
        fail: bool,
    }
    impl ByteStore for Store {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
            if self.fail {
                return Err(io::Error::other("the stream broke"));
            }
            let from = (offset as usize).min(self.bytes.len());
            let n = buf.len().min(self.bytes.len() - from);
            buf[..n].copy_from_slice(&self.bytes[from..from + n]);
            Ok(n)
        }
        fn refresh(&self) -> io::Result<few_doc::Refresh> {
            Ok(few_doc::Refresh::Unchanged)
        }
    }

    fn stream(bytes: &[u8], fail: bool, name: &str) -> Input {
        Input::Stream {
            store: Arc::new(Store {
                bytes: bytes.to_vec(),
                fail,
            }),
            name: name.to_owned(),
            hint: None,
        }
    }

    #[test]
    fn the_probe_head_is_at_most_the_first_64_kib_of_a_file_or_a_stream() {
        // (input size, bytes handed to detection)
        for (size, head) in
            [(0, 0), (3, 3), (65_536, 65_536), (66_536, 65_536)]
        {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let t = temp(&format!("head-{size}"), &data);
            let inputs = [
                (Input::File(t.0.clone()), Some(t.0.clone())),
                (stream(&data, false, "stdin"), None),
            ];
            for (input, path) in inputs {
                let seen = Seen::default();
                let opened = Registry::new().with(Rec(seen.clone())).open(
                    input,
                    &OpenCx::default(),
                    None,
                );
                assert!(matches!(opened, Err(OpenError::NoFormat)));
                let seen = seen.lock().unwrap();
                assert_eq!(
                    seen[0],
                    (data[..head].to_vec(), path),
                    "{size} bytes"
                );
            }
        }
    }

    #[test]
    fn an_input_is_read_from_its_file_or_its_stream_and_a_failure_names_it() {
        let t = temp("store", b"hello");
        let file = Input::File(t.0.clone()).into_store().unwrap();
        let mut read = [0; 8];
        assert_eq!(file.read_at(0, &mut read).unwrap(), 5);
        assert_eq!(&read[..5], b"hello");
        let broken = stream(b"x", true, "standard input");
        let Input::Stream { store, .. } = &broken else {
            unreachable!()
        };
        let store = Arc::clone(store);
        assert!(Arc::ptr_eq(&broken.clone().into_store().unwrap(), &store));

        // A file that can't be opened is named by its path, whether detection
        // or a store opens it; a stream that can't be read by its name.
        let registry = registry(&[("a", Some(Confidence::Fallback))]);
        let missing =
            std::env::temp_dir().join("few-format-definitely-missing-file");
        let failures = [
            registry
                .open(Input::File(missing.clone()), &OpenCx::default(), None)
                .map(drop),
            Input::File(missing.clone()).into_store().map(drop),
        ];
        for failure in failures {
            let Err(e) = failure else {
                panic!("a missing file opened")
            };
            let shown = e.to_string();
            match e {
                OpenError::Io { path, source } => {
                    assert_eq!(path, missing);
                    assert_eq!(source.kind(), io::ErrorKind::NotFound);
                }
                other => panic!("wrong error {other:?}"),
            }
            assert!(shown.starts_with(&format!("{}: ", missing.display())));
        }
        let Err(e) = registry.open(broken, &OpenCx::default(), Some("a"))
        else {
            panic!("a broken stream opened")
        };
        assert_eq!(e.to_string(), "standard input: the stream broke");
    }
}
