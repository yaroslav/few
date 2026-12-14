//! From the command line to the pager: options, opening the files and
//! standard input, cat mode, `-F`, then the terminal and the runtime.

mod filter;
mod preprocessing;
mod table;
mod unpacked;

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::ops::ControlFlow::{self, Break, Continue};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};

use anyhow::Context;
use few_doc::{
    Document, ImageZoom, LayoutCache, LayoutOpts, PageMargins, Pane,
    TableOpts, Viewport, Wrap,
};
use few_fmt_image::may_be_a_picture;
use few_fmt_man::ManLooks;
use few_fmt_text::PlainStyler;
use few_fmt_text::ansi::Sgr;
use few_format::{TextEncoding, stream_head};
use few_graphics::Protocol;
use few_opts::{Config, ConfigError, Images, Options};
use few_stream::{
    ByteStore, FileStore, Spool, SpoolStore, StreamDocument, enlarge_pipe,
    io_reason,
};
use few_term::platform::{self, Tty};
use few_term::{
    Frame, ModeConfig, MouseMode, SGR_RESET, TerminalGuard,
    progress_supported,
};
use few_unpack::{Compression, Sniffing, Unpacker, Unpacking, inner_name};

use crate::app::{
    App, AppEvent, DisplayScale, FileView, GivenTo, Graphics, LookError,
    Origin, Original, Stamp, Stream,
};
use crate::config_file;
use crate::editor;
use crate::lessopen::MadeRun;
use crate::links::{
    Checks, EditorLinks, LinkScratch, RefStates, Room, ScreenLinks,
};
use crate::origin::{
    FileOrigin, Highlighting, MAN_PAGE, STDIN, StdinBytes, detects_a_page,
    is_book_file, is_page, is_pipe, open_pipe, open_stdin, opening_together,
};
use crate::paint::{self, Kind};
use crate::picture_files::PictureFiles;
use crate::run::{self, FALLBACK_SIZE, Heard, RunEnd, RunOpts};
use crate::ui::{Bottom, ContentStyle, draw_content_with, text_rows};
use filter::Filtered;
use preprocessing::Preprocessing;
use preprocessing::rerunner;
#[cfg(test)]
pub(crate) use preprocessing::{rerunner_for, unpacking_rerunner};
use table::ScreenTable;
use unpacked::{
    file_head, file_holds_binary, open_unpacked, open_unpacked_stdin,
    stdin_head, stdin_holds_binary, unpacked_later,
};

/// Reads an environment variable (injected, so tests choose the values).
type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

const USAGE: &str = "\
Usage: few [OPTIONS] [FILE...]

few—an omnivorous terminal reader and pager. Not less: fewer.
Inside, press ? for help.
Without a FILE, or for a FILE of -, it reads standard input.

Options:
  -F, --quit-if-one-screen       Print what fits on one screen and exit
  -X, --no-init                  Leave the last screen on the terminal at exit
  -S, --chop-long-lines          Cut long lines instead of wrapping them
  -N, --LINE-NUMBERS, --number   Show line numbers
  -i, --ignore-case              Ignore case unless the pattern has capitals
  -I, --IGNORE-CASE              Always ignore case
  -x N, --tabs N                 Tab stops every N columns (default 8)
      --match-shift=N|.N         Where a match lands when long lines are cut:
                                 N columns from the left, or .N of the width
  -K, --quit-on-intr             Ctrl+C quits, also with --preset less
  -p PATTERN                     Start at the first match of PATTERN
      --wordwrap                 Wrap long lines between words
      --preset default|less      The keys and looks of few, or of less
      --no-animation             Move at once; animated pictures stay still
      --no-mouse                 Leave the mouse wheel to the terminal
      --no-hints                 No key hints at the bottom of the screen (and
                                 no keys line unless --keys-line asks for it)
      --no-progress              No progress bar in the terminal's window
      --no-title                 Leave the terminal's title alone
      --no-edge-fade             No fading where the text goes on
      --no-status-line           No status line: the text fills the window
      --no-keys-line             No keys line under the status line: the keys
                                 sit at its right, as with --preset less
      --keys-line                The keys line, also with --preset less
      --no-links                 No links for web addresses and file names
      --scrollbar                Show a scrollbar for long files
  -l LANG, --language LANG       Show every file as the language LANG
      --syntax-theme NAME        Colour theme for highlighting (default ansi)
      --format NAME              text (no highlighting or colours), ansi, man,
                                 csv, pdf, djvu, comic, html, markdown, epub,
                                 fb2 or mobi (every file as coloured text, a \
    man
                                 page, a table, a PDF's, a DjVu's or a comic's
                                 pages, a page's or markdown's preview, a \
    book),
                                 syntax (the default)
  -r, --raw-control-chars        Show other programs' colour codes as ^[
      --encoding NAME            Text's encoding: auto (told from the text), \
    or
                                 a name such as windows-1251 or shift_jis
  -L, --no-lessopen              Don't run the LESSOPEN preprocessor
      --images HOW               How to show images: auto, kitty, iterm2, \
    sixel
                                 or off (auto finds out; off never shows them)
      --image-scale auto|N       Screen pixels per image pixel, N from 1 to 3
      --csv-separator CHAR       Table fields end at CHAR: auto, tab or one
                                 character (default auto)
      --csv-header auto|yes|no   Whether a table's first row names its columns
      --table-column-width N     Widest table column, N% of the width (40)
      --table-row-height N       Tallest table row, N% of the height (20)
      --table-stripes            Every other table row on a faint background
      --page-margin-rows N       Blank rows above and below a PDF page (1)
      --page-margin-cols N       Blank columns either side of a PDF page (2)
      --article                  Show a web page as its article alone
      --markdown-opens VIEW      Open markdown as its preview or its source
                                 (default preview)
      --list-languages           List the languages for -l and exit
      --list-syntax-themes       List the themes for --syntax-theme and exit
      --config-file              Show where the config file is and exit
      --generate-config-file     Write a commented config file there and exit
  -?, --help                     Show this help
  -V, --version                  Show the version

Start commands:
  +N                             Start at line N
  +/PATTERN                      Start at the first match of PATTERN
  +G                             Start at the end
  +F                             Start following the file as it grows

Options are read from $LESS, few.toml, $FEW, then the command line.
";

/// Every format name in the Formats block of `--help` (add a new format's
/// name here too), which `paint::help` shows in green; the notes in
/// parentheses around them are dim. `;` and `|` name the formats a table
/// is split by.
pub(crate) const FORMAT_NAMES: &[&str] = &[
    "UTF-8",
    "UTF-16",
    "Windows",
    "ISO 8859",
    "KOI8-R",
    "KOI8-U",
    "Mac",
    "Shift_JIS",
    "EUC-JP",
    "ISO-2022-JP",
    "GBK",
    "GB18030",
    "Big5",
    "EUC-KR",
    "CSV",
    "TSV",
    ";",
    "|",
    "XHTML",
    "HTML",
    "Markdown",
    "gzip",
    "bzip2",
    "xz",
    "lzma",
    "zstd",
    "lz4",
    "PDF",
    "DjVu",
    "EPUB",
    "FB2",
    "MOBI",
    "AZW3",
    "CBZ",
    "CB7",
    "CBT",
    "CBR",
    "PNG",
    "JPEG XL",
    "JPEG 2000",
    "JPEG",
    "GIF",
    "WebP",
    "BMP",
    "ICO",
    "TIFF",
    "QOI",
    "OpenEXR",
    "HDR",
    "PNM",
    "PBM",
    "PGM",
    "PPM",
    "PAM",
    "TGA",
    "DDS",
    "farbfeld",
    "AVIF",
    "JP2",
    "JPX",
    "HEIC",
    "SVGZ",
    "SVG",
    "PSD",
    "PSB",
    "PCX",
    "XPM",
    "XBM",
    "DNG",
    "CR2",
    "NEF",
    "ARW",
    "ORF",
    "RW2",
    "RAF",
    "PEF",
    "SRW",
];

/// What `--help` says: the usage with the formats this build reads put in
/// before the options, and the config file's `path` last.
fn help_text(path: &str) -> String {
    let (banner, options) =
        USAGE.split_once("Options:\n").unwrap_or((USAGE, ""));
    let heic = match few_fmt_image::hevc_decoder() {
        few_fmt_image::HevcDecoder::System => "HEIC (HEVC decoded by macOS)",
        few_fmt_image::HevcDecoder::Own => "HEIC (HEVC decoded by few)",
        few_fmt_image::HevcDecoder::None => {
            "HEIC (no HEVC decoder in this build: --features heic)"
        }
    };
    let pictures = [
        "PNG",
        "JPEG",
        "GIF",
        "WebP",
        "BMP",
        "ICO",
        "TIFF",
        "QOI",
        "OpenEXR",
        "HDR",
        "PNM (PBM, PGM, PPM, PAM)",
        "TGA",
        "DDS",
        "farbfeld",
        "AVIF",
        "JPEG XL",
        "JPEG 2000 (JP2, JPX)",
        heic,
        "SVG",
        "SVGZ",
        "PSD",
        "PSB",
        "PCX",
        "XPM",
        "XBM",
    ];
    let raw = [
        "previews of DNG",
        "CR2",
        "NEF",
        "ARW",
        "ORF",
        "RW2",
        "RAF",
        "PEF",
        "SRW",
        "and other makers' TIFF-based RAW files",
    ];
    let mut formats = String::from("Formats:\n");
    formats += &listed(
        "Text",
        &[
            "plain text",
            "source code in many languages (--list-languages)",
        ],
    );
    formats += &listed(
        "Encodings",
        &[
            "UTF-8",
            "UTF-16",
            "Windows code pages",
            "ISO 8859",
            "KOI8-R",
            "KOI8-U",
            "Shift_JIS",
            "EUC-JP",
            "ISO-2022-JP",
            "GBK",
            "GB18030",
            "Big5",
            "EUC-KR (told from the text, or --encoding NAME)",
            "Mac (--encoding NAME only)",
        ],
    );
    formats += &listed(
        "Terminal",
        &["colour codes from other programs", "man pages"],
    );
    formats += &listed("Tables", &["CSV", "TSV", "text split by ; or |"]);
    formats += &listed(
        "Compressed",
        &[
            "gzip",
            "bzip2",
            "xz",
            "lzma",
            "zstd",
            "lz4 (shown as what is inside)",
        ],
    );
    formats +=
        &listed("Documents", &["HTML", "XHTML", "Markdown", "PDF", "DjVu"]);
    formats += &listed(
        "Books",
        &[
            "EPUB 2 and 3 (fixed-layout comics too)",
            "FB2 (also zipped: .fb2.zip, .fbz)",
            "MOBI and AZW3 (fixed-layout comics too)",
        ],
    );
    formats +=
        &listed("Comics", &["CBZ", "CB7", "CBT (CBR through LESSOPEN)"]);
    formats += &listed("Pictures", &pictures);
    formats += &listed("Camera RAW", &raw);
    format!("{banner}{formats}\nOptions:\n{options}Config file: {path}\n")
}

/// A line of the formats: `label`, then `items` separated by commas and
/// wrapped under the first, within 80 columns.
fn listed(label: &str, items: &[&str]) -> String {
    const INDENT: usize = 14;
    let mut out = format!("  {label:width$}", width = INDENT - 2);
    let mut width = INDENT;
    for (i, item) in items.iter().enumerate() {
        let piece = if i + 1 == items.len() {
            (*item).to_owned()
        } else {
            format!("{item},")
        };
        let wide = piece.chars().count();
        if i > 0 && width + 1 + wide > 80 {
            out += &format!("\n{:INDENT$}", "");
            width = INDENT;
        } else if i > 0 {
            out.push(' ');
            width += 1;
        }
        out += &piece;
        width += wide;
    }
    out.push('\n');
    out
}

/// The options, and what reading `few.toml` came to.
struct Started {
    opts: Options,
    config: ConfigReport,
}

/// What reading the config file came to.
#[derive(Default)]
struct ConfigReport {
    /// The file, when there was one to read (even if it was no good).
    file: Option<PathBuf>,
    /// What is wrong in it, each as `few.toml:LINE: KEY: REASON`, any
    /// setting from `$LESS` or `$FEW` dropped at start, and what went
    /// wrong with the `LESSOPEN` preprocessor (ignored, or failing for an
    /// input).
    errors: Vec<String>,
}

/// The inputs that opened (to show them, or to copy them), and the reasons
/// (`PATH: REASON`) of those that did not.
struct Inputs<T = Opened> {
    files: Vec<T>,
    skipped: Vec<String>,
}

/// A file, standard input or a pipe that opened, ready to show.
struct Opened {
    from: Source,
    doc: Arc<dyn Document>,
    /// What the `LESSOPEN` preprocessor made `from` of, shown under its
    /// name; `None` for an input shown as it is.
    made_from: Option<Original>,
    /// The run of the `LESSOPEN` preprocessor that made it, closed once
    /// few is done with it.
    run: Option<MadeRun>,
    /// For a file the `LESSOPEN` preprocessor runs for, what it was given.
    given: Option<GivenFile>,
    /// A page's article, found for `-F` with `--article`.
    article: Option<FoundArticle>,
}

/// A page's article, found for `-F` with `--article`: measured and printed in
/// the page's place, and shown from the start, the page beside it, when it is
/// paged.
struct FoundArticle {
    /// Where it comes from: found anew whenever the file changes.
    origin: Arc<dyn Origin>,
    /// What the file was just before it was read.
    stamp: Result<Stamp, LookError>,
    /// The article, or why there is none to show.
    found: Result<Arc<dyn Document>, String>,
}

/// A file the `LESSOPEN` preprocessor runs for (few shows it as plain
/// text, or it is a directory).
struct GivenFile {
    /// Its path, as given.
    path: PathBuf,
    /// What it was just before it was given to the preprocessor, or opened
    /// when it was not.
    stamp: Result<Stamp, LookError>,
    /// Whether it was given to the preprocessor: at startup only the input
    /// shown first is (and a directory, which can't show as it is); any
    /// other is when first shown.
    ran: bool,
    /// Whether it is given to the preprocessor only should it turn out
    /// unreadable: a PDF still opening beside the viewer.
    if_unreadable: bool,
    /// What it is given to: the preprocessor, or few's own unpacking (a
    /// compressed file).
    by: GivenTo,
}

/// Where an opened input came from.
enum Source {
    /// A file named on the command line.
    File {
        /// Where it opened from, its path as given (the status line shows
        /// it).
        origin: Arc<FileOrigin>,
        /// What the file was on disk just before it was opened.
        stamp: Result<Stamp, LookError>,
    },
    /// Standard input, or a pipe named on the command line: read once, as
    /// it arrives.
    Stream {
        /// What the status line calls it: `stdin`, or the pipe's path as
        /// given.
        name: String,
        /// As the app shows it (boxed, so an input opened from a file stays
        /// small).
        stream: Box<Stream>,
        /// Its bytes, as few keeps them: it is read only once.
        store: Arc<dyn ByteStore>,
    },
}

impl Opened {
    /// What the status line calls it: the path as given, or `stdin` (what
    /// the `LESSOPEN` preprocessor made goes by the name of what it made it
    /// of).
    fn name(&self) -> String {
        match (&self.made_from, &self.from) {
            (Some(Original::File(path)), _) => path.display().to_string(),
            (Some(Original::StandardInput), _) => STDIN.to_owned(),
            (None, Source::File { origin, .. }) => {
                origin.file().display().to_string()
            }
            (None, Source::Stream { name, .. }) => name.clone(),
        }
    }

    /// The file it opened from; `None` for what is read as it arrives.
    fn origin(&self) -> Option<&FileOrigin> {
        match &self.from {
            Source::File { origin, .. } => Some(&**origin),
            Source::Stream { .. } => None,
        }
    }

    /// Whether it shows a file named on the command line, as it is, what a
    /// compressed one holds, or as the `LESSOPEN` preprocessor made it: it
    /// has a title.
    fn shows_a_file(&self) -> bool {
        let compressed = matches!(&self.from,
            Source::Stream { stream, .. } if stream.is_compressed_file());
        let as_it_is = self.origin().is_some() || compressed;
        Original::shows_a_file(self.made_from.as_ref(), as_it_is)
    }

    /// Whether it shows as plain text (binary included), for good: a file,
    /// or standard input read in place; what the `LESSOPEN` preprocessor
    /// runs for.
    fn is_plain(&self) -> bool {
        match &self.from {
            Source::File { origin, .. } => origin.is_plain(),
            Source::Stream { stream, .. } => {
                stream.language().is_none()
                    && stream.format().is_none()
                    && !stream.is_picture()
                    && !self.is_table()
                    && self.doc.rendered().is_none()
            }
        }
    }

    /// What the file was when its bytes were taken, while a book opens beside
    /// the viewer; `None` once open, for a page, or for a stream.
    fn opening_stamp(&self) -> Option<Result<Stamp, LookError>> {
        match &self.from {
            Source::File { origin, stamp }
                if origin.book_kind().is_some() =>
            {
                origin.opening().map(|_| stamp.clone())
            }
            Source::File { .. } | Source::Stream { .. } => None,
        }
    }

    /// Whether it opened as a picture (an image), as a book (a PDF's pages, a
    /// book's text from its cover), or as a document with pictures among its
    /// lines (a page's preview), or is one still opening beside the viewer or
    /// arriving: it is paged, never printed, and may show pictures.
    fn is_picture(&self) -> bool {
        let among_lines = (self.shown().rendered())
            .is_some_and(|rendered| rendered.has_pictures());
        match &self.from {
            Source::File { origin, .. } => {
                origin.is_image()
                    || origin.book_kind().is_some()
                    || origin.opening().is_some()
                    || among_lines
            }
            Source::Stream { stream, .. } => {
                stream.is_picture() || among_lines
            }
        }
    }

    /// What it shows: a page's article where `-F` found it (see
    /// [`Opened::find_article`]), else its document.
    fn shown(&self) -> &Arc<dyn Document> {
        match &self.article {
            Some(FoundArticle { found: Ok(doc), .. }) => doc,
            _ => &self.doc,
        }
    }

    /// For `-F` with `--article`: a page, open (from a file, or all of it in
    /// from standard input), finds its article, which it is measured and
    /// printed as; one with none is measured and printed whole. Waits for the
    /// finding, which a page too large for it ends at once.
    fn find_article(&mut self) {
        let article = match &self.from {
            Source::File { origin, .. } if origin.opening().is_none() => {
                origin.article()
            }
            Source::Stream { stream, .. }
                if !stream.arriving() && !stream.awaits_picture() =>
            {
                stream.article().cloned()
            }
            Source::File { .. } | Source::Stream { .. } => None,
        };
        let Some(article) = article else {
            return;
        };
        let stamp = article.stamp();
        let found = article.open().and_then(|doc| {
            let Some(opening) = article.opening() else {
                return Ok(doc);
            };
            let (done, finding) = std::sync::mpsc::channel();
            opening.when_done(Box::new(move || {
                let _ = done.send(());
            }));
            let _ = finding.recv();
            (article.opened())
                .unwrap_or_else(|| Err("it was found already".to_owned()))
        });
        self.article = Some(FoundArticle {
            origin: article,
            stamp,
            found,
        });
    }

    /// The language it is highlighted as.
    fn language(&self) -> Option<String> {
        match &self.from {
            Source::File { origin, .. } => origin.language(),
            Source::Stream { stream, .. } => {
                stream.language().map(str::to_owned)
            }
        }
    }

    /// Whether it is a man page: it is printed as few draws it, its
    /// overstrikes as the bold and underline they make.
    fn is_man_page(&self) -> bool {
        let format = match &self.from {
            Source::File { origin, .. } => origin.format(),
            Source::Stream { stream, .. } => stream.format(),
        };
        format == Some(MAN_PAGE)
    }

    /// Whether it is a table: it is printed as few draws it, its cells in
    /// their columns.
    fn is_table(&self) -> bool {
        self.doc.sheet().is_some()
    }

    /// What its text is encoded in, when it is text.
    fn encoding(&self) -> Option<TextEncoding> {
        match &self.from {
            Source::File { origin, .. } => origin.encoding(),
            Source::Stream { stream, .. } => stream.encoding(),
        }
    }

    /// Whether it is text in another encoding than UTF-8: it is printed as
    /// few draws it, its text decoded (its bytes are no text a terminal
    /// shows).
    fn is_encoded(&self) -> bool {
        self.encoding().is_some_and(|encoding| !encoding.is_utf8())
    }

    /// Whether it fits on a terminal of `size` as it would be printed: as
    /// [`fits`] measures it, but a table or text in another encoding than
    /// UTF-8 printed as its bytes is measured as its bytes alone. That is one
    /// printed as text as it came (`as_text`: its first bytes were printed
    /// before they told what it is), and one that can't be drawn as it was
    /// measured: it stopped early (`stopped`), or a read failed while it was
    /// measured (taken here; the drawing fails again on the same rows, which
    /// are kept nowhere, and copies the bytes).
    fn fits(
        &self,
        size: (u16, u16),
        opts: &Options,
        as_text: bool,
        stopped: bool,
    ) -> bool {
        let shown = self.shown();
        if !self.is_table() && !self.is_encoded() {
            return fits(&**shown, size, opts);
        }
        if as_text {
            return self.text_fits(size, opts);
        }
        // Measured first: a read that fails while it is measured says so.
        let drawn = fits(&**shown, size, opts);
        if stopped || shown.take_error().is_some() {
            return self.text_fits(size, opts);
        }
        drawn
    }

    /// Whether its bytes fit on a terminal of `size` as they are copied, each
    /// byte that is no UTF-8 a marker (see [`fits`]). A file that can't be
    /// opened again counts as fitting: the copy says why it can't be read, as
    /// cat mode does.
    fn text_fits(&self, size: (u16, u16), opts: &Options) -> bool {
        let store: Arc<dyn ByteStore> = match &self.from {
            Source::Stream { store, .. } => Arc::clone(store),
            Source::File { origin, .. } => {
                match FileStore::open(origin.file()) {
                    Ok(store) => Arc::new(store),
                    Err(_) => return true,
                }
            }
        };
        fits(&StreamDocument::new(store, PlainStyler), size, opts)
    }

    /// Whether what is read as it arrives may still turn out a picture: it
    /// is to be looked at again, and its first bytes may start one.
    fn may_turn_out_a_picture(&self) -> bool {
        match &self.from {
            Source::Stream { stream, store, .. } if stream.looks_again() => {
                stream_head(&**store).is_ok_and(|head| {
                    may_be_a_picture(&head)
                        || few_fmt_pdf::may_be_a_pdf(&head)
                        || few_fmt_djvu::may_be_a_djvu(&head)
                        || few_fmt_book::may_be_a_book(&head)
                        || few_fmt_html::may_be_a_page(&head)
                })
            }
            _ => false,
        }
    }

    /// The bytes of what is read as it arrives, as few keeps them; `None`
    /// for a file.
    fn store(&self) -> Option<&Arc<dyn ByteStore>> {
        match &self.from {
            Source::File { .. } => None,
            Source::Stream { store, .. } => Some(store),
        }
    }

    /// How the file it opened from is compressed, when few unpacks it:
    /// what it holds is shown, not the bytes it opened as.
    fn packed(&self) -> Option<Compression> {
        self.origin().and_then(FileOrigin::packed)
    }

    /// What the file it opened from was just before it was read.
    fn stamp(&self) -> Option<Result<Stamp, LookError>> {
        match &self.from {
            Source::File { stamp, .. } => Some(stamp.clone()),
            Source::Stream { .. } => None,
        }
    }

    /// Whether it is what a compressed file named on the command line
    /// holds, unpacked as it is read.
    fn unpacks_a_file(&self) -> bool {
        matches!(
            &self.from,
            Source::Stream { stream, .. } if stream.is_compressed_file()
        )
    }

    /// Asks for what arrives up to `upto` (what `-F` measured): its spooler
    /// reads ahead of that.
    fn want(&self, upto: u64) {
        if let Source::Stream { stream, .. } = &self.from {
            stream.want(upto);
        }
    }

    /// A page or markdown file opening beside the viewer as its preview:
    /// waited for, and what it opened as taken in when it shows.
    fn wait_for_its_preview(&mut self) {
        if let Source::File { origin, .. } = &self.from
            && let Some(doc) = origin.wait_for_its_preview()
        {
            self.doc = doc;
        }
    }

    /// Whether it is what a compressed file holds that shows as a preview (a
    /// web page's, markdown's) once all of it came.
    fn unpacks_a_preview(&self) -> bool {
        matches!(&self.from, Source::Stream { stream, .. }
            if stream.is_compressed_file() && stream.awaits_preview())
    }

    /// Asks for all of what arrives.
    fn want_all(&self) {
        if let Source::Stream { stream, .. } = &self.from {
            stream.want_all(true);
        }
    }

    /// The preview what came whole opens as, opened apart from the one the
    /// pager opens should it show it.
    fn open_preview(&self) -> Option<Arc<dyn Document>> {
        match &self.from {
            Source::Stream { stream, .. } => {
                stream.open_arriving_picture()?.ok()
            }
            Source::File { .. } => None,
        }
    }

    /// Whether it shows pictures: it is one (an image), a book (a PDF's
    /// pages, a book's cover), or a document made from a source with pictures
    /// among its lines (a page's preview), or a picture or a book still
    /// arriving.
    fn shows_pictures(&self) -> bool {
        let among_lines = (self.doc.rendered())
            .is_some_and(|rendered| rendered.has_pictures());
        match &self.from {
            Source::File { origin, .. } => {
                origin.is_image()
                    || origin.book_kind().is_some()
                    || among_lines
            }
            Source::Stream { stream, .. } => {
                stream.is_picture() || among_lines
            }
        }
    }

    /// Whether it is standard input (or a pipe) still arriving: there is no
    /// end yet.
    fn arriving(&self) -> bool {
        matches!(
            &self.from,
            Source::Stream { stream, .. } if stream.arriving()
        )
    }

    /// Takes in what arrived of standard input since the last time, as the
    /// app does: its first bytes may say it is something else (a language,
    /// colours, a man page, a table), and then it is opened as that.
    fn take_in_arrived(&mut self) {
        self.doc.refresh();
        if let Source::Stream { stream, .. } = &mut self.from
            && let Some(reopened) = stream.detect()
        {
            self.doc = reopened.doc;
        }
    }

    /// Standard input whose first bytes were plain text, too few to be sure:
    /// a look now, as `-F` must decide on what came (the second look still
    /// comes when this one finds plain text). Whether it opened as something
    /// else.
    fn look_again_now(&mut self) -> bool {
        if let Source::Stream { stream, .. } = &mut self.from
            && let Some(reopened) = stream.detect_at_once()
        {
            self.doc = reopened.doc;
            return true;
        }
        false
    }
}

/// What the command line asks to show, one input each, in order.
enum Wanted<'a> {
    /// A file, by its path as given.
    File(PathBuf),
    /// Standard input, read from `source`.
    Stdin(&'a dyn StdinSource),
    /// A `-`, or a path to standard input's pipe, that is not read, and
    /// why.
    Refused(PathBuf, &'static str),
}

/// Standard input as few reads it, the process's own or a test's, and the
/// spooler that keeps it, and any pipe named on the command line, as it
/// arrives.
trait StdinSource {
    /// Whether it is a terminal: then there is nothing to read from it.
    fn is_tty(&self) -> bool;
    /// Whether `path` names the pipe it is (`/dev/stdin`, `/dev/fd/0`).
    fn is_pipe_at(&self, path: &Path) -> bool;
    /// A handle of its own on it.
    fn open(&self) -> io::Result<File>;
    /// Starts keeping `input` (standard input that is not a file, a pipe
    /// named on the command line, or what a compressed file holds) as it
    /// arrives, with `spool`, for the input at place `file` among those that
    /// opened.
    fn spool(
        &self,
        spool: Spool,
        input: Box<dyn Read + Send>,
        file: usize,
    ) -> io::Result<Arc<SpoolStore>>;
    /// Reads it straight, as it comes (cat mode copies it so).
    fn reader(&self) -> Box<dyn Read + '_>;
    /// A descriptor of its own on it, to ask whether more of it comes soon
    /// while [`StdinSource::reader`] reads it; `None` (the default) where
    /// there is none.
    fn watched(&self) -> Option<File> {
        None
    }
}

/// The process's standard input; its spooler tells the runtime through
/// `events`.
struct ProcessStdin<'a> {
    events: &'a run::Events,
}

impl StdinSource for ProcessStdin<'_> {
    fn is_tty(&self) -> bool {
        platform::stdin_is_tty()
    }

    fn is_pipe_at(&self, path: &Path) -> bool {
        platform::stdin_file()
            .is_ok_and(|stdin| platform::is_same_pipe(path, &stdin))
    }

    fn open(&self) -> io::Result<File> {
        // A pipe behind it holds up a fast producer less often when larger.
        enlarge_pipe(&io::stdin());
        platform::stdin_file()
    }

    fn spool(
        &self,
        spool: Spool,
        input: Box<dyn Read + Send>,
        file: usize,
    ) -> io::Result<Arc<SpoolStore>> {
        let reports = self.events.stream_reports(file, spool.id());
        spool.start(input, reports)
    }

    fn reader(&self) -> Box<dyn Read + '_> {
        // Reads as large as cat mode's go past its buffer, straight to the
        // descriptor.
        Box::new(io::stdin().lock())
    }

    fn watched(&self) -> Option<File> {
        platform::stdin_file().ok()
    }
}

/// The `few` program: returns its exit code.
pub fn main_entry() -> ExitCode {
    let env = |key: &str| std::env::var(key).ok();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    ExitCode::from(start(&env, &args))
}

fn start(env: Env, args: &[OsString]) -> u8 {
    recover_styler_panics();
    paint::decide(env);
    let (mut out, mut err) = (io::stdout(), io::stderr());
    let Started { opts, mut config } =
        match options(env, args, &mut out, &mut err) {
            Continue(started) => started,
            Break(code) => return code,
        };
    // Dropped last: `LESSCLOSE` is told of what it made once few is done.
    let mut lessopen =
        Preprocessing::of(&opts, env, &mut config.errors, &mut err);
    // Before standard input is read: its spooler tells the runtime through
    // it from the first byte on.
    let events = run::Events::new();
    let stdin = ProcessStdin { events: &events };
    if !platform::stdout_is_tty() {
        return cat_mode(
            &opts,
            &stdin,
            lessopen.as_mut(),
            &mut out.lock(),
            &mut err,
        );
    }
    let highlighting = Highlighting::of(&opts).with_man_looks(man_looks(env));
    let opened = open_to_page(
        &opts.files,
        &highlighting,
        &stdin,
        lessopen.as_mut(),
        &mut config.errors,
        &mut err,
    );
    let mut inputs = match opened {
        Continue(inputs) => inputs,
        Break(code) => return code,
    };
    let mut printed = None;
    if opts.quit_if_one_screen {
        // Looked at again at each report of standard input that `-F` waits
        // for: the window may change meanwhile.
        let tty = Tty::open().ok();
        let size = || {
            tty.as_ref()
                .and_then(|t| t.size().ok())
                .unwrap_or(FALLBACK_SIZE)
        };
        // Waiting for standard input, `Ctrl+C` stops few as it stops the
        // pager: the terminal's colours are put back after what was printed.
        if let [only] = inputs.files.as_slice()
            && only.arriving()
            && let Err(e) = events.watch_signals()
        {
            paint::say(
                &mut err,
                Kind::Stops,
                None,
                format_args!("few: can't watch for signals: {e}"),
            );
            return 1;
        }
        let mut stdout = out.lock();
        // With emulated -X (git's LESS=FRX) standard input is printed as it
        // arrives, as less prints it, so a slow program never looks stuck:
        // the lines stay on the main screen, and the last page emulated -X
        // prints goes on after them. Without -X they would stay behind the
        // pager's screen; real -X (the less preset) pages on the main screen
        // from the first line, which would show them twice.
        let colours = highlighting.shows_colours();
        let mut echo = opts
            .emulates_no_init()
            .then(|| Echo::new(&mut stdout, colours));
        let decided = one_screen(
            &mut inputs.files,
            &size,
            &opts,
            &events,
            echo.as_mut(),
        );
        match (decided, inputs.files.as_slice()) {
            (
                OneScreen::Print {
                    size,
                    stopped,
                    printed,
                },
                [only],
            ) => {
                return match echo {
                    Some(echo) if printed => {
                        echo.finish(&only.name(), stopped, &mut err)
                    }
                    _ => print_fitting(
                        only,
                        size,
                        stopped,
                        &opts,
                        &ThisMachine::of(env),
                        &mut stdout,
                        &mut err,
                    ),
                };
            }
            (OneScreen::Page, files) => {
                let store = files.first().and_then(Opened::store);
                printed = echo
                    .zip(store)
                    .and_then(|(echo, store)| echo.leave(Arc::clone(store)));
            }
            (OneScreen::Interrupted, _) => {
                if let Some(echo) = echo {
                    echo.interrupted();
                }
                return 130;
            }
            (OneScreen::Print { .. }, _) => {}
        }
    }
    // few takes the terminal: a preprocessor still writing would write
    // over its screen.
    if let Some(lessopen) = &lessopen {
        lessopen.hush();
    }
    let rerunner = rerunner(&highlighting, lessopen.as_ref());
    let started = Started { opts, config };
    match page(started, inputs, events, printed, rerunner, env, &mut out) {
        Ok(()) => 0,
        Err(e) => {
            paint::say(
                &mut err,
                Kind::Stops,
                None,
                format_args!("few: {e:#}"),
            );
            1
        }
    }
}

/// What a man page's bold and underline look like, as less's
/// `LESS_TERMCAP_md` and `LESS_TERMCAP_us` say (fish's `man` sets them).
fn man_looks(env: Env) -> ManLooks {
    let bold = env("LESS_TERMCAP_md");
    let underline = env("LESS_TERMCAP_us");
    ManLooks::from_termcap(bold.as_deref(), underline.as_deref())
}

/// A styler's panic is caught where it happens (the document turns plain
/// and says why): the panic hook neither prints it nor puts the terminal
/// back. A panic inside a decoder's C interface aborts the process, on
/// whatever thread: the hook puts the terminal back and says it first. Set
/// first thing, so styling the first screen for `-F` is covered.
pub(crate) fn recover_styler_panics() {
    few_term::recover_caught_panics(few_doc::panic_is_caught);
    few_term::restore_before_aborts(few_doc::panic_aborts);
}

/// The options from `$LESS`, `few.toml`, `$FEW` and `args`; `--help` and
/// `--version` are answered here. A bad option exits with 2. What is wrong in
/// the config file is said on `err` and starts nothing off: few goes on
/// without the setting.
fn options(
    env: Env,
    args: &[OsString],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> ControlFlow<u8, Started> {
    let (less, few) = (env("LESS"), env("FEW"));
    let (config, mut report) = read_config(env);
    match Options::parse_with_config(
        less.as_deref(),
        &config,
        few.as_deref(),
        args,
    ) {
        Err(e) => {
            // The message already starts with `few: `.
            paint::say(err, Kind::Stops, None, format_args!("{e}"));
            Break(2)
        }
        Ok(o) if o.help => {
            let path = config_path(env).map_or_else(
                || "$XDG_CONFIG_HOME/few/few.toml".to_owned(),
                |p| p.display().to_string(),
            );
            paint::write_help(out, &help_text(&path));
            Break(0)
        }
        Ok(o) if o.version => {
            let _ = writeln!(out, "few {}", env!("CARGO_PKG_VERSION"));
            Break(0)
        }
        Ok(o) if o.config_file || o.generate_config_file => {
            Break(config_command(&o, config_path(env), out, err))
        }
        Ok(mut o) => {
            drop_unknown_environment_language(&mut o, &mut report.errors);
            if let Break(code) = syntax_request(&o, out, err) {
                return Break(code);
            }
            for error in &report.errors {
                paint::say(
                    err,
                    Kind::GoesOn,
                    None,
                    format_args!("few: {error}"),
                );
            }
            Continue(Started {
                opts: o,
                config: report,
            })
        }
    }
}

/// `--config-file` and `--generate-config-file`: the exit code. Writing asks
/// before replacing a file when standard input and standard error are both
/// terminals (the question goes to standard error).
fn config_command(
    opts: &Options,
    path: Option<PathBuf>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let Some(path) = path else {
        paint::say(
            err,
            Kind::Stops,
            None,
            format_args!("few: can't find a home folder for the config file"),
        );
        return 1;
    };
    if opts.config_file {
        let _ = writeln!(out, "{}", path.display());
        return 0;
    }
    let stdin = io::stdin();
    let mut answers = stdin.lock();
    let typed = (platform::stdin_is_tty() && platform::stderr_is_tty())
        .then_some(&mut answers as &mut dyn io::BufRead);
    config_file::generate(&path, typed, out, err)
}

/// Where the config file is: `$XDG_CONFIG_HOME/few/few.toml` when that
/// variable holds an absolute path, else `~/.config/few/few.toml` (on
/// every system, with the profile directory standing in for a missing
/// `HOME`). `None` when there is no home to look in.
pub(crate) fn config_path(env: Env) -> Option<PathBuf> {
    let base = env("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home(env).map(|h| h.join(".config")))?;
    Some(base.join("few/few.toml"))
}

/// The home folder: `HOME`, with the profile directory standing in for a
/// missing one (Windows sets no `HOME`).
fn home(env: Env) -> Option<PathBuf> {
    let set =
        |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    set("HOME").or_else(|| set("USERPROFILE"))
}

/// This machine as links name it, alike for the pager and for what `-F`
/// prints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ThisMachine {
    /// Its name: the host of the `file:` links few writes, and a
    /// `file:` URL naming it names a file here.
    name: Option<String>,
    /// The home folder, where a `~/` path leads.
    home: Option<PathBuf>,
    /// How links to a line of a file lead to the editor the environment
    /// names, when there is one few knows.
    editor: Option<EditorLinks>,
}

impl ThisMachine {
    /// As the system and the environment `env` tell.
    fn of(env: Env) -> ThisMachine {
        let name = platform::hostname();
        ThisMachine {
            editor: editor_links(env, name.as_deref()),
            name,
            home: home(env),
        }
    }
}

/// The links to lines of files the editor in `$VISUAL` or `$EDITOR` takes.
/// Over SSH they name `host`, this machine; without one there is no link
/// that would lead anywhere.
fn editor_links(env: Env, host: Option<&str>) -> Option<EditorLinks> {
    let remote = if over_ssh(env) { Some(host?) } else { None };
    let name = editor::named(|key| env(key).map(OsString::from))?;
    EditorLinks::of(&name, remote)
}

/// Reads and checks the config file. A missing file is nothing to say; a
/// file that cannot be read, is not text, or has mistakes is said, and its
/// good settings are kept.
fn read_config(env: Env) -> (Config, ConfigReport) {
    let Some(path) = config_path(env) else {
        return (Config::default(), ConfigReport::default());
    };
    let whole_file = |reason: String| ConfigError {
        line: None,
        key: None,
        reason,
    };
    let (mut config, mut errors) = match std::fs::read(&path) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return (Config::default(), ConfigReport::default());
        }
        Err(e) => (
            Config::default(),
            vec![whole_file(format!("can't read: {}", io_reason(&e)))],
        ),
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Config::parse(&text),
            Err(_) => (
                Config::default(),
                vec![whole_file("not UTF-8 text".to_owned())],
            ),
        },
    };
    // The themes are loaded only to check a name that is not the default.
    let known = |name: &str| {
        name.eq_ignore_ascii_case("ansi")
            || few_fmt_syntax::global()
                .get_or_init(few_fmt_syntax::SyntaxAssets::load)
                .syntax_theme(name)
                .is_some()
    };
    errors.extend(config.check_syntax_theme(known));
    let errors = errors.iter().map(ToString::to_string).collect();
    let report = ConfigReport {
        file: Some(path),
        errors,
    };
    (config, report)
}

/// A language that `$LESS` or `$FEW` named and few does not know is
/// dropped and said in `said`, so a stale variable never keeps few from
/// showing its input. (On the command line it is refused.) The syntax assets
/// are loaded only to look the name up.
fn drop_unknown_environment_language(
    opts: &mut Options,
    said: &mut Vec<String>,
) {
    let Some(language) =
        opts.language.as_deref().filter(|_| opts.language_from_env)
    else {
        return;
    };
    let assets = few_fmt_syntax::global()
        .get_or_init(few_fmt_syntax::SyntaxAssets::load);
    if assets.language(language).is_none() {
        said.push(format!(
            "unknown language \"{language}\" in $LESS or $FEW, ignored"
        ));
        opts.language = None;
    }
}

/// Answers `--list-languages` and `--list-syntax-themes`, and refuses a
/// language, syntax theme or format that does not exist (exit 2). Only when a
/// list, a language or a syntax theme is asked for are the syntax assets
/// loaded, so a plain start (or `--format`) does not pay for them here.
fn syntax_request(
    opts: &Options,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> ControlFlow<u8> {
    let refuse = |err: &mut dyn Write, what: &str, name: &str, hint: &str| {
        paint::say(
            err,
            Kind::Stops,
            Some(name),
            format_args!("few: unknown {what} \"{name}\" ({hint})"),
        );
        Break(2)
    };
    if let Some(format) = &opts.format
        && ![
            "text", "syntax", "ansi", "man", "csv", "pdf", "djvu", "comic",
            "html", "markdown", "epub", "fb2", "mobi",
        ]
        .iter()
        .any(|known| format.eq_ignore_ascii_case(known))
    {
        return refuse(
            err,
            "format",
            format,
            "text, syntax, ansi, man, csv, pdf, djvu, comic, html, markdown, \
             epub, fb2 or mobi",
        );
    }
    let theme_given = opts.syntax_theme != Options::default().syntax_theme;
    if !(opts.list_languages
        || opts.list_syntax_themes
        || opts.language.is_some()
        || theme_given)
    {
        return Continue(());
    }
    let assets = few_fmt_syntax::global()
        .get_or_init(few_fmt_syntax::SyntaxAssets::load);
    if opts.list_languages || opts.list_syntax_themes {
        let mut names = String::new();
        if opts.list_languages {
            assets.languages().for_each(|n| {
                names.push_str(n);
                names.push('\n');
            });
        }
        if opts.list_syntax_themes {
            assets.syntax_themes().for_each(|n| {
                names.push_str(n);
                names.push('\n');
            });
        }
        // A reader that went away is not an error worth reporting.
        let _ = out.write_all(names.as_bytes());
        return Break(0);
    }
    if let Some(language) = &opts.language
        && assets.language(language).is_none()
    {
        let hint = "few --list-languages shows them";
        return refuse(err, "language", language, hint);
    }
    if assets.syntax_theme(&opts.syntax_theme).is_none() {
        let hint = "few --list-syntax-themes shows them";
        return refuse(err, "syntax theme", &opts.syntax_theme, hint);
    }
    Continue(())
}

/// The inputs `paths` name, standard input read from `stdin`: each path a
/// file and each `-` standard input, at its place. Standard input is read
/// once: by a `-`, or by a path to the pipe it is (`/dev/stdin`, read by
/// that name); any later one is refused, as they would split its lines
/// between them. A `-` while standard input is a terminal is refused too
/// (there is nothing to read). Without paths, standard input, unless it is
/// a terminal: then there is nothing to show (`None`). With paths,
/// standard input is read only for a `-` or such a path.
fn wanted<'a>(
    paths: &[PathBuf],
    stdin: &'a dyn StdinSource,
) -> Option<Vec<Wanted<'a>>> {
    if paths.is_empty() {
        return (!stdin.is_tty()).then(|| vec![Wanted::Stdin(stdin)]);
    }
    let mut read = false;
    let wanted = paths.iter().map(|path| {
        let dash = path.as_os_str() == "-";
        if !dash && !(is_pipe(path) && stdin.is_pipe_at(path)) {
            Wanted::File(path.clone())
        } else if dash && stdin.is_tty() {
            Wanted::Refused(path.clone(), "standard input is a terminal")
        } else if std::mem::replace(&mut read, true) {
            Wanted::Refused(path.clone(), "standard input is already open")
        } else if dash {
            Wanted::Stdin(stdin)
        } else {
            Wanted::File(path.clone())
        }
    });
    Some(wanted.collect())
}

/// Opens every input `wanted` names with `open` (given the input and its
/// place among those that opened before it), reporting each one that fails
/// as `few: NAME: REASON` and going on without it. Exits with 1 when
/// nothing opened, or when nothing was named.
fn open_files<'a, T>(
    wanted: Option<Vec<Wanted<'a>>>,
    err: &mut dyn Write,
    mut open: impl FnMut(Wanted<'a>, usize) -> Result<T, String>,
) -> ControlFlow<u8, Inputs<T>> {
    let Some(wanted) = wanted else {
        paint::say(
            err,
            Kind::Stops,
            None,
            format_args!("few: missing filename (\"few --help\" for help)"),
        );
        return Break(1);
    };
    let mut opened = Vec::new();
    let mut skipped = Vec::new();
    // Before the first frame: PDFs too slow to open within a moment are
    // waited for that moment in all, not each.
    let _together = opening_together();
    for input in wanted {
        let name = match &input {
            Wanted::File(path) | Wanted::Refused(path, _) => {
                path.display().to_string()
            }
            Wanted::Stdin(_) => STDIN.to_owned(),
        };
        match open(input, opened.len()) {
            Ok(input) => opened.push(input),
            Err(reason) => skipped.push((name, reason)),
        }
    }
    // Said when all are known: a skipped input stops few only when none
    // opened.
    let kind = if opened.is_empty() {
        Kind::Stops
    } else {
        Kind::GoesOn
    };
    let skipped: Vec<String> = skipped
        .into_iter()
        .map(|(name, reason)| {
            paint::say(
                err,
                kind,
                Some(&name),
                format_args!("few: {name}: {reason}"),
            );
            format!("{name}: {reason}")
        })
        .collect();
    if opened.is_empty() {
        Break(1)
    } else {
        Continue(Inputs {
            files: opened,
            skipped,
        })
    }
}

/// Opens the inputs `paths` name (see [`wanted`]; standard input from
/// `stdin`) to show them as `highlighting` says, through `lessopen` where it
/// runs, reporting each one that fails on `err` and going on without it
/// (see [`open_files`]). What went wrong with the preprocessor is said on
/// `err` too, and added to `said`, for the status line.
fn open_to_page(
    paths: &[PathBuf],
    highlighting: &Highlighting,
    stdin: &dyn StdinSource,
    mut lessopen: Option<&mut Preprocessing>,
    said: &mut Vec<String>,
    err: &mut dyn Write,
) -> ControlFlow<u8, Inputs> {
    let opened = open_files(wanted(paths, stdin), err, |input, at| {
        to_show(input, at, highlighting, stdin, lessopen.as_deref_mut())
    });
    if let Some(lessopen) = lessopen {
        lessopen.say_failures(said, err);
    }
    opened
}

/// Opens `input`, at place `at` among the inputs that opened, to show it as
/// `highlighting` says (a pipe named on the command line kept by
/// `streams`'s spooler as it arrives, as standard input is); or says why it
/// can't be: a device or a socket is not a regular file. A file few would
/// show as plain text, a directory, and standard input when `LESSOPEN` says
/// so (see [`stdin_input`]), show what `lessopen` makes of them, when it
/// makes something.
fn to_show(
    input: Wanted<'_>,
    at: usize,
    highlighting: &Highlighting,
    streams: &dyn StdinSource,
    lessopen: Option<&mut Preprocessing>,
) -> Result<Opened, String> {
    match input {
        Wanted::File(path) if is_pipe(&path) => {
            pipe_input(path, at, highlighting, streams)
        }
        Wanted::File(path) => {
            let opened = open_file(path.clone(), highlighting);
            // What a compressed file holds is shown (its first bytes, read
            // once, said so).
            if let Ok(file) = &opened
                && let (Some(kind), Some(stamp)) =
                    (file.packed(), file.stamp())
            {
                let compressed = Compressed { path, kind, stamp };
                return compressed_to_show(
                    compressed,
                    at,
                    highlighting,
                    streams,
                    lessopen,
                );
            }
            // few can't show a directory: lesspipe lists one; nor a book it
            // can't read (one locked): lesspipe may.
            let through = match &opened {
                Ok(opened) => opened.is_plain(),
                Err(_) => is_directory(&path) || is_book_file(&path),
            };
            match lessopen {
                Some(lessopen) if through => given_to(
                    lessopen,
                    path,
                    opened,
                    at,
                    highlighting,
                    streams,
                ),
                // A PDF still opening: given to it should it turn out
                // unreadable.
                Some(_) => {
                    opened.map(|opened| match opened.opening_stamp() {
                        Some(stamp) => Opened {
                            given: Some(GivenFile {
                                path,
                                stamp,
                                ran: false,
                                if_unreadable: true,
                                by: GivenTo::Lessopen,
                            }),
                            ..opened
                        },
                        None => opened,
                    })
                }
                None => opened,
            }
        }
        Wanted::Stdin(stdin) => {
            stdin_input(stdin, at, highlighting, lessopen)
        }
        Wanted::Refused(_, why) => Err(why.to_owned()),
    }
}

/// The file at `path`, the input at place `at` among those that opened,
/// which `lessopen` runs for (`opened` is the file as it is, or why a
/// directory can't be shown so). Only the input shown first goes through
/// it now (and a directory, which can't show as it is), as few shows only
/// that one: any other does when first shown, and shows as it is until
/// then. So hundreds of files named never run hundreds of preprocessors at
/// once.
fn given_to(
    lessopen: &mut Preprocessing,
    path: PathBuf,
    opened: Result<Opened, String>,
    at: usize,
    highlighting: &Highlighting,
    streams: &dyn StdinSource,
) -> Result<Opened, String> {
    // Taken before the file was opened: a change since is seen at the
    // first key.
    let stamp = match &opened {
        Ok(Opened {
            from: Source::File { stamp, .. },
            ..
        }) => stamp.clone(),
        _ => FileOrigin::new(path.clone()).stamp(),
    };
    let ran = at == 0 || opened.is_err();
    let made = ran
        .then(|| {
            lessopen.show(
                Original::File(path.clone()),
                at,
                highlighting,
                streams,
            )
        })
        .flatten();
    let given = GivenFile {
        path,
        stamp,
        ran,
        if_unreadable: false,
        by: GivenTo::Lessopen,
    };
    made.map_or(opened, Ok).map(|opened| Opened {
        given: Some(given),
        ..opened
    })
}

/// The file at `path`, compressed as `kind`, the input at place `at` among
/// those that opened: what it holds, unpacked now when it is the input
/// shown first, else when it is first shown (an empty text stands in until
/// then), so `few *.gz` unpacks one file; again whenever it changes. When
/// what it holds shows only as binary (a tarball) and `lessopen` runs, the
/// file itself goes to the preprocessor (lesspipe lists a tarball), and
/// what it makes shows; when it makes nothing, what the file holds does.
/// Text it holds never goes to the preprocessor.
fn compressed_to_show(
    Compressed { path, kind, stamp }: Compressed,
    at: usize,
    highlighting: &Highlighting,
    streams: &dyn StdinSource,
    lessopen: Option<&mut Preprocessing>,
) -> Result<Opened, String> {
    if at > 0 {
        return Ok(unpacked_later(path, stamp));
    }
    // What it holds decides before anything reads on.
    let head = file_head(&path, kind)?;
    let name = path.display().to_string();
    let binary = lessopen.is_some()
        && head.holds_binary(&name, Some(&inner_name(&path)), highlighting);
    let by = if binary {
        GivenTo::Lessopen
    } else {
        GivenTo::Unpacking
    };
    let made = match lessopen {
        Some(lessopen) if binary => lessopen.show(
            Original::File(path.clone()),
            at,
            highlighting,
            streams,
        ),
        _ => None,
    };
    let opened = match made {
        Some(made) => made,
        None => {
            let spooling = |spool, input| streams.spool(spool, input, at);
            open_unpacked(&path, head, highlighting, &spooling)?
        }
    };
    let given = GivenFile {
        path,
        stamp,
        ran: true,
        if_unreadable: false,
        by,
    };
    Ok(Opened {
        given: Some(given),
        ..opened
    })
}

/// A compressed file named on the command line: its path as given, how it
/// is compressed, and what it was just before it was first read.
struct Compressed {
    path: PathBuf,
    kind: Compression,
    stamp: Result<Stamp, LookError>,
}

/// Whether `path` leads to a directory.
fn is_directory(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// What cat mode tells apart while a `LESSOPEN` preprocessor runs.
#[derive(Clone, Copy)]
struct Through<'h> {
    /// How files are opened, so that those shown as plain text (and
    /// directories) go through it.
    highlighting: &'h Highlighting,
    /// Standard input goes through it too (when shown as plain text, if it
    /// is a file read in place).
    stdin: bool,
}

/// Opens `input` to copy it as it is (cat mode): a file as few opens it
/// to show it, so one that can't be read is said and skipped as when paging
/// (a device or a socket too), a pipe named on the command line to be read
/// at its turn as a file is (it is opened then: opening one waits for a
/// writer, as cat does), and standard input to be read at its turn, as it
/// comes; or says why it can't be. With `through` (a `LESSOPEN`
/// preprocessor runs), what the preprocessor runs for is told apart: a file
/// opened as it says that shows as plain text, a directory, and standard
/// input when it says so (opened now: a pipe, or a file read in place that
/// shows as plain text).
fn to_copy<'a>(
    input: Wanted<'a>,
    through: Option<Through<'_>>,
) -> Result<Bytes<'a>, String> {
    match (input, through) {
        (Wanted::File(path), _) if is_pipe(&path) => Ok(Bytes::Pipe(path)),
        (Wanted::File(path), None) => {
            let opened =
                open_file_at_once(path.clone(), &Highlighting::plain())?;
            Ok(match opened.packed() {
                Some(kind) => Bytes::Unpacked {
                    path,
                    kind,
                    through: false,
                },
                None => Bytes::File(path),
            })
        }
        // A page is few's own, told by its name or how it starts: never
        // read whole and lowered to tell.
        (Wanted::File(path), Some(through))
            if is_page(&path, through.highlighting) =>
        {
            Ok(Bytes::File(path))
        }
        (Wanted::File(path), Some(through)) => {
            match open_file_at_once(path.clone(), through.highlighting) {
                // Through the preprocessor only when what it holds shows as
                // binary (a tarball).
                Ok(opened) if let Some(kind) = opened.packed() => {
                    Ok(Bytes::Unpacked {
                        through: file_holds_binary(
                            &path,
                            kind,
                            through.highlighting,
                        )?,
                        path,
                        kind,
                    })
                }
                Ok(opened) if opened.is_plain() => Ok(Bytes::Plain(path)),
                Ok(_) => Ok(Bytes::File(path)),
                Err(why) if is_directory(&path) => {
                    Ok(Bytes::Directory { path, why })
                }
                // A book few can't read: the preprocessor may.
                Err(_) if is_book_file(&path) => Ok(Bytes::Plain(path)),
                Err(why) => Err(why),
            }
        }
        (Wanted::Stdin(stdin), Some(through)) if through.stdin => {
            let reason = |e: io::Error| io_reason(&e);
            let file = stdin.open().map_err(reason)?;
            // A pipe goes through it; a file read in place only when it
            // shows as plain text (when compressed, what it holds only when
            // it shows as binary; a page, told by how it starts, never).
            let shown_as_it_is = if read_in_place(&file) {
                let clone = || file.try_clone().map_err(reason);
                match stdin_holds_binary(clone()?, through.highlighting) {
                    Some(binary) => !binary,
                    None => {
                        let store =
                            FileStore::from_file(clone()?).map_err(reason)?;
                        let head = stream_head(&store).map_err(reason)?;
                        detects_a_page(None, &head, through.highlighting)
                            || !in_place(
                                Arc::new(store),
                                through.highlighting,
                            )?
                            .is_plain()
                    }
                }
            } else {
                false
            };
            Ok(Bytes::Stdin {
                file,
                through: !shown_as_it_is,
            })
        }
        (Wanted::Stdin(stdin), _) => Ok(Bytes::Arriving(stdin)),
        (Wanted::Refused(_, why), _) => Err(why.to_owned()),
    }
}

/// Opens the file at `path`, or says why it can't be: a PDF too large to
/// open within a moment beside the viewer (see [`Origin::opening`]).
fn open_file(
    path: PathBuf,
    highlighting: &Highlighting,
) -> Result<Opened, String> {
    open_file_as(FileOrigin::new(path), highlighting)
}

/// Opens the file at `path` as [`open_file`] does, a PDF before it returns,
/// however long that takes: where nothing waits to be drawn.
fn open_file_at_once(
    path: PathBuf,
    highlighting: &Highlighting,
) -> Result<Opened, String> {
    open_file_as(FileOrigin::new(path).opened_at_once(), highlighting)
}

/// Opens the file `origin` names, as `highlighting` says.
fn open_file_as(
    origin: FileOrigin,
    highlighting: &Highlighting,
) -> Result<Opened, String> {
    let origin = origin.with_highlighting(highlighting.clone());
    // Before opening: a change in between is seen at the first key.
    let stamp = origin.stamp();
    let doc = origin.open()?;
    Ok(Opened {
        from: Source::File {
            origin: Arc::new(origin),
            stamp,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    })
}

/// Opens the pipe at `path` (a named pipe, `/dev/stdin` or `/dev/fd/N` on a
/// pipe, `<(…)`), the input at place `file`: kept by `streams`'s spooler as
/// it arrives and shown as standard input is, called by its path as given;
/// unpacked as it arrives when its first bytes say it is compressed. The
/// spooler opens it on its own thread, so a pipe nothing writes to yet
/// never holds the screen up. Says why when it can't be.
fn pipe_input(
    path: PathBuf,
    file: usize,
    highlighting: &Highlighting,
    streams: &dyn StdinSource,
) -> Result<Opened, String> {
    let name = path.display().to_string();
    let told = Arc::new(Unpacking::default());
    let opened = Arc::new(OnceLock::new());
    let pipe = OpenedWhenRead {
        path,
        file: Arc::clone(&opened),
    };
    let reader = Sniffing::new(pipe, Arc::clone(&told))
        .deciding_soon(move || opened.get().is_none_or(comes_soon));
    let spool = streams
        .spool(Spool::new(), Box::new(reader), file)
        .map_err(|e| io_reason(&e))?;
    let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
    let (doc, stream) = open_pipe(&name, spool, highlighting)?;
    Ok(Opened {
        from: Source::Stream {
            name,
            stream: Box::new(stream.unpacking(told, None)),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    })
}

/// A pipe read from its path, opened at its first read: opening a named
/// pipe waits until something opens it to write, and that wait belongs to
/// the thread that reads it.
struct OpenedWhenRead {
    path: PathBuf,
    /// The pipe, once opened; shared, so how soon more of it comes can be
    /// asked while it is read.
    file: Arc<OnceLock<File>>,
}

impl Read for OpenedWhenRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.file.get().is_none() {
            let _ = self.file.set(File::open(&self.path)?);
        }
        let file = self.file.get().expect("opened above");
        (&*file).read(buf)
    }
}

/// How long the first bytes of a pipe that may still start a compressed
/// stream wait for more before they show as they are.
const QUIET: std::time::Duration = std::time::Duration::from_millis(50);

/// Whether more of the pipe `file` reads from comes within [`QUIET`] (or
/// its end does); yes where that can't be told.
fn comes_soon(file: &File) -> bool {
    platform::readable_within(file, QUIET).unwrap_or(true)
}

/// Opens standard input from `stdin`, the input at place `file`: a file at
/// its start is read in place, as it is (its size known); anything else (a
/// pipe, a socket, a device, or a file something before few read part
/// of) is kept by a spooler as it arrives, from where it is. What its first
/// bytes say is compressed is unpacked as it is read. Says why when it
/// can't be.
///
/// When `LESSOPEN` says so, it shows what `lessopen` makes of it, when it
/// makes something: a file read in place is opened first, as a file is
/// (unpacked, when compressed), and goes through it only when it shows as
/// plain text; anything else goes through it before anything reads it, as
/// the preprocessor reads it.
fn stdin_input(
    stdin: &dyn StdinSource,
    file: usize,
    highlighting: &Highlighting,
    lessopen: Option<&mut Preprocessing>,
) -> Result<Opened, String> {
    let reason = |e: io::Error| io_reason(&e);
    let input = stdin.open().map_err(reason)?;
    let lessopen = lessopen.filter(|lessopen| lessopen.on_stdin());
    if read_in_place(&input) {
        let store = Arc::new(FileStore::from_file(input).map_err(reason)?);
        let Some(head) = stdin_head(&store) else {
            let opened = in_place(store, highlighting)?;
            let made = match lessopen {
                Some(lessopen) if opened.is_plain() => lessopen.show(
                    Original::StandardInput,
                    file,
                    highlighting,
                    stdin,
                ),
                _ => None,
            };
            return Ok(made.unwrap_or(opened));
        };
        // Compressed: what it holds goes through only when few shows it
        // as binary, decided before anything reads on.
        if let Some(lessopen) = lessopen
            && head.holds_binary(STDIN, None, highlighting)
            && let Some(made) = lessopen.show(
                Original::StandardInput,
                file,
                highlighting,
                stdin,
            )
        {
            return Ok(made);
        }
        let spooling = |spool, source| stdin.spool(spool, source, file);
        return open_unpacked_stdin(head, highlighting, &spooling);
    }
    if let Some(lessopen) = lessopen
        && let Some(made) =
            lessopen.show(Original::StandardInput, file, highlighting, stdin)
    {
        return Ok(made);
    }
    let told = Arc::new(Unpacking::default());
    let watched = input.try_clone().ok();
    let input = Sniffing::new(input, Arc::clone(&told))
        .deciding_soon(move || watched.as_ref().is_none_or(comes_soon));
    let spool = stdin
        .spool(Spool::new(), Box::new(input), file)
        .map_err(reason)?;
    let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
    let (doc, stream) =
        open_stdin(StdinBytes::Arriving(spool), highlighting)?;
    Ok(Opened {
        from: Source::Stream {
            name: STDIN.to_owned(),
            stream: Box::new(stream.unpacking(told, None)),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    })
}

/// Whether standard input, `input`, is a file at its start: it is read in
/// place, as it is, never through a spooler.
fn read_in_place(input: &File) -> bool {
    let at_start = (&*input).stream_position().is_ok_and(|at| at == 0);
    at_start && input.metadata().is_ok_and(|meta| meta.is_file())
}

/// Standard input read in place from `file`, opened as `highlighting`
/// says, its bytes as they are.
fn in_place(
    file: Arc<FileStore>,
    highlighting: &Highlighting,
) -> Result<Opened, String> {
    let store: Arc<dyn ByteStore> = file;
    let (doc, stream) =
        open_stdin(StdinBytes::InPlace(Arc::clone(&store)), highlighting)?;
    Ok(Opened {
        from: Source::Stream {
            name: STDIN.to_owned(),
            stream: Box::new(stream),
            store,
        },
        doc,
        made_from: None,
        run: None,
        given: None,
        article: None,
    })
}

/// The views of what opened, in order; a file that has another view (an
/// SVG picture its source) gets it, opened when it is first asked for.
fn views(files: Vec<Opened>) -> Vec<FileView> {
    files
        .into_iter()
        .map(|f| {
            let view = FileView::new(f.name(), f.doc);
            let view = match f.from {
                Source::File { origin, stamp } => {
                    let other = origin.other_view();
                    view.with_origin(origin, stamp).with_other_view(other)
                }
                Source::Stream { stream, .. } => view.with_stream(*stream),
            };
            // A page whose article -F found shows it, or says it has none.
            let view = match f.article {
                Some(FoundArticle {
                    origin,
                    stamp,
                    found: Ok(article),
                }) => view.showing_its_article(origin, stamp, article),
                Some(FoundArticle {
                    found: Err(reason), ..
                }) => view.without_an_article(&reason),
                None => view,
            };
            let view = match f.made_from {
                Some(original) => view.through_lessopen(original),
                None => view,
            };
            let view = match f.run {
                Some(run) => view.made_by(run),
                None => view,
            };
            match f.given {
                Some(given) => {
                    let file = Arc::new(FileOrigin::new(given.path));
                    if given.if_unreadable {
                        view.given_if_unreadable(file, given.stamp)
                    } else {
                        view.given_to(file, given.stamp, given.ran, given.by)
                    }
                }
                None => view,
            }
        })
        .collect()
}

/// The one message the status line has room for at the start: the config
/// file's first mistake, and how many more problems there are (stderr has
/// them all), else the files that did not open.
fn startup_message(
    config_errors: &[String],
    skipped: &[String],
) -> Option<String> {
    match config_errors.first() {
        Some(first) => Some(and_more(
            first.clone(),
            config_errors.len() - 1 + skipped.len(),
        )),
        None => skipped_message(skipped),
    }
}

/// The status-line message about the files that did not open:
/// the first one, and how many more.
fn skipped_message(skipped: &[String]) -> Option<String> {
    let first = skipped.first()?;
    Some(and_more(format!("Can't open {first}"), skipped.len() - 1))
}

/// `message`, with ", and N more" when there are `more` others.
fn and_more(message: String, more: usize) -> String {
    match more {
        0 => message,
        more => format!("{message}, and {more} more"),
    }
}

/// Cat mode, for output that is not a terminal: the bytes of every file,
/// and of standard input in its place (without files, or for each `-`), as
/// they are. Nothing is styled, so without `lessopen` the files open as
/// plain text and the syntax assets are not even loaded. With it, what it
/// makes of a file few would show as plain text (and of standard input
/// when `LESSOPEN` says so) is copied in its place, as less copies it: the
/// files are told apart as when paging.
fn cat_mode<W: Write>(
    opts: &Options,
    stdin: &dyn StdinSource,
    lessopen: Option<&mut Preprocessing>,
    out: &mut W,
    err: &mut dyn Write,
) -> u8 {
    let highlighting = lessopen.is_some().then(|| Highlighting::of(opts));
    let through = highlighting.as_ref().map(|highlighting| Through {
        highlighting,
        stdin: lessopen
            .as_ref()
            .is_some_and(|lessopen| lessopen.on_stdin()),
    });
    let opened = open_files(wanted(&opts.files, stdin), err, |input, _| {
        to_copy(input, through)
    });
    match opened {
        Continue(inputs) => cat(inputs.files, out, err, lessopen),
        Break(code) => code,
    }
}

/// A writer to a terminal that remembers the last byte written through it,
/// and whether an ESC was, which may start a colour that stays on.
struct LastByte<'w, W: ?Sized> {
    out: &'w mut W,
    last: Option<u8>,
    escaped: bool,
}

impl<'w, W: Write + ?Sized> LastByte<'w, W> {
    fn new(out: &'w mut W) -> Self {
        LastByte {
            out,
            last: None,
            escaped: false,
        }
    }

    /// Whether what was written ends mid-line.
    fn mid_line(&self) -> bool {
        self.last.is_some_and(|byte| byte != b'\n')
    }

    /// Ends what was written on a line of its own (as less does, so the
    /// shell's prompt starts on one), then puts the terminal's own colours
    /// back when it had an escape in it: a colour it set would stay on for
    /// the prompt.
    fn conclude(&mut self) -> io::Result<()> {
        if self.mid_line() {
            self.write_all(b"\n")?;
        }
        if self.escaped {
            self.out.write_all(SGR_RESET)?;
        }
        Ok(())
    }
}

impl<W: Write + ?Sized> Write for LastByte<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.out.write(buf)?;
        if let Some(&byte) = buf[..n].last() {
            self.last = Some(byte);
        }
        self.escaped |= buf[..n].contains(&0x1b);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// What few prints to a terminal itself: as few shows it (see
/// [`Filtered`]), its last byte watched.
type Printing<'w, W> = Filtered<LastByte<'w, W>>;

/// Bytes copied out as they are, and where they come from.
enum Bytes<'a> {
    /// A file, read from its path.
    File(PathBuf),
    /// A named pipe (or a pipe given by its path), opened at its turn as cat
    /// does; unpacked when its first bytes say it is compressed.
    Pipe(PathBuf),
    /// A compressed file (an SVGZ is a picture: its bytes are copied), read
    /// from its path and unpacked; through the `LESSOPEN` preprocessor
    /// first when `through` (few shows what it holds only as binary).
    Unpacked {
        path: PathBuf,
        kind: Compression,
        through: bool,
    },
    /// A file few would show as plain text, read from its path unless
    /// the `LESSOPEN` preprocessor makes something of it.
    Plain(PathBuf),
    /// Standard input (or a pipe) called `name`, as few kept it;
    /// `stopped` says why it ended early, when it did.
    Kept {
        name: String,
        store: Arc<dyn ByteStore>,
        stopped: Option<String>,
    },
    /// Standard input, read as it comes.
    Arriving(&'a dyn StdinSource),
    /// Standard input, opened while a `LESSOPEN` preprocessor runs for it:
    /// what it makes of it is copied `through` it, else `file` as it is.
    Stdin { file: File, through: bool },
    /// A directory, which only the `LESSOPEN` preprocessor can make
    /// something of; else it is said as `few: PATH: WHY` and skipped, as
    /// when it doesn't open.
    Directory { path: PathBuf, why: String },
    /// What the `LESSOPEN` preprocessor made of the input called `name`:
    /// its text as it comes, or the file it named in the input's place.
    Made { name: String, text: Box<dyn Read> },
}

impl Bytes<'_> {
    /// What a failure to read them calls them: the path as given, or
    /// `stdin`.
    fn name(&self) -> String {
        match self {
            Bytes::File(path)
            | Bytes::Pipe(path)
            | Bytes::Plain(path)
            | Bytes::Unpacked { path, .. }
            | Bytes::Directory { path, .. } => path.display().to_string(),
            Bytes::Kept { name, .. } | Bytes::Made { name, .. } => {
                name.clone()
            }
            Bytes::Arriving(_) | Bytes::Stdin { .. } => STDIN.to_owned(),
        }
    }
}

/// Where copying went wrong.
enum CopyError {
    /// The bytes could not all be read, for this reason (for people).
    Read(String),
    Write(io::Error),
}

/// Cat mode: every input's bytes, unchanged, in order, or what `lessopen`
/// makes of it, one input after another, `LESSCLOSE` told as soon as each is
/// copied. One that can't be read to its end is said as `few: NAME:
/// REASON` after what was read of it, and few goes on with the next, then
/// exits 1. A reader that went away (EPIPE) ends it quietly with 0; other
/// write errors are said and exit 1.
fn cat<W: Write>(
    inputs: Vec<Bytes<'_>>,
    out: &mut W,
    err: &mut dyn Write,
    mut lessopen: Option<&mut Preprocessing>,
) -> u8 {
    let mut code = 0;
    let mut copied_any = false;
    let written = inputs.into_iter().try_for_each(|input| {
        let input = match lessopen.as_deref_mut() {
            Some(lessopen) => lessopen.in_place_of(input, err),
            None => input,
        };
        if let Bytes::Directory { path, why } = &input {
            out.flush()?;
            let name = path.display().to_string();
            paint::say(
                err,
                Kind::GoesOn,
                Some(&name),
                format_args!("few: {name}: {why}"),
            );
            return Ok(());
        }
        copied_any = true;
        let name = input.name();
        let copied = copy(input, out);
        if let Some(lessopen) = lessopen.as_deref_mut() {
            lessopen.close_all();
        }
        report(copied, &name, out, &mut code, err)
    });
    // Nothing could be copied at all, as when nothing opens.
    let code = if copied_any { code } else { 1 };
    finish_writing(written.and_then(|()| out.flush()), code, err)
}

/// What follows copying `name` to `out`, which `copied` tells: what was
/// copied goes out first, then a failed read is said and counted in `code`
/// (exit 1). An error when writing failed.
fn report<W: Write + ?Sized>(
    copied: Result<(), CopyError>,
    name: &str,
    out: &mut W,
    code: &mut u8,
    err: &mut dyn Write,
) -> io::Result<()> {
    if let Err(CopyError::Write(e)) = copied {
        return Err(e);
    }
    // On the terminal, what was copied comes before what is said.
    out.flush()?;
    if let Err(CopyError::Read(reason)) = copied {
        paint::say(
            err,
            Kind::Stops,
            Some(name),
            format_args!("few: {name}: {reason}"),
        );
        *code = 1;
    }
    Ok(())
}

/// What follows few printing `name` to a terminal, which `copied` tells:
/// what is held back shows as it is, the last line ends (a new line after
/// bytes that end mid-line), the terminal's own colours come back, and a
/// failed read is said, as cat mode says it. The exit code.
fn conclude<W: Write + ?Sized>(
    copied: Result<(), CopyError>,
    name: &str,
    out: &mut Printing<'_, W>,
    err: &mut dyn Write,
) -> u8 {
    let mut code = 0;
    let written = match copied {
        Err(CopyError::Write(e)) => Err(e),
        copied => out
            .finish()
            .and_then(|()| out.get_mut().conclude())
            .and_then(|()| report(copied, name, out, &mut code, err)),
    };
    finish_writing(written, code, err)
}

/// Standard input printed as it arrives (`-F -X`, emulated), as few shows
/// it (see [`Filtered`]), while what came fits one screen: as with less, a
/// slow program never looks stuck.
struct Echo<'w> {
    out: Printing<'w, dyn Write + 'w>,
    /// The bytes before this offset went through `out`, some of the last
    /// held back (they may start a sequence).
    taken: u64,
    /// What stopped the writing, if anything did.
    failed: Option<CopyError>,
}

impl<'w> Echo<'w> {
    /// Printing to `out`, other programs' colours shown or not (`colours`).
    fn new(out: &'w mut dyn Write, colours: bool) -> Echo<'w> {
        Echo {
            out: Filtered::new(LastByte::new(out), colours),
            taken: 0,
            failed: None,
        }
    }

    /// The bytes before this offset are printed.
    fn written(&self) -> u64 {
        self.taken - self.out.held() as u64
    }

    /// Prints the bytes of `store` past what was taken, up to `upto` (what
    /// was measured to fit), at once. A link they stop in is closed on the
    /// terminal while few waits for more, so nothing written meanwhile (a
    /// suspend, the program's errors, the shell) lands in it, also when a
    /// read failed part way; the rest opens it again.
    fn catch_up(&mut self, store: &dyn ByteStore, upto: u64) {
        if self.failed.is_some() {
            return;
        }
        let copied = copy_kept(store, self.taken..upto, &mut self.out);
        let paused = self
            .out
            .pause_link()
            .and_then(|()| self.out.flush())
            .map_err(CopyError::Write);
        // The copy's failure, if any, is the one to say.
        match copied.and_then(|end| paused.map(|()| end)) {
            Ok(end) => self.taken = end,
            Err(e) => self.failed = Some(e),
        }
    }

    /// Standard input (or a pipe), called `name`, ended within one screen,
    /// all of it printed: ends its last line, says why it stopped early
    /// (`stopped`) and gives the exit code, as cat mode does.
    fn finish(
        mut self,
        name: &str,
        stopped: Option<String>,
        err: &mut dyn Write,
    ) -> u8 {
        let copied = match self.failed.take().or(stopped.map(CopyError::Read))
        {
            Some(failed) => Err(failed),
            None => Ok(()),
        };
        conclude(copied, name, &mut self.out, err)
    }

    /// few stops while it waits (`Ctrl+C`): what was printed ends on a
    /// line of its own, out of any link, and the terminal's own colours
    /// come back.
    fn interrupted(mut self) {
        let _ = self.out.end_link();
        let _ = self.out.get_mut().conclude();
        let _ = self.out.flush();
    }

    /// Standard input outgrew the screen and few pages it: what was
    /// printed stays as it is, a last line cut short too (emulated `-X`
    /// goes on from there, in `store`, when few quits), and a link it
    /// was printing ends there, so none runs on into the pager. `None` when
    /// nothing was printed. (A failed write shows again when few takes
    /// the terminal.)
    fn leave(mut self, store: Arc<dyn ByteStore>) -> Option<Printed> {
        let link = self.out.end_link().ok().flatten();
        let _ = self.out.flush();
        let upto = self.written();
        (upto > 0).then(|| Printed {
            upto,
            mid_line: self.out.get_ref().mid_line(),
            store,
            colours: self.out.shows_colours(),
            look: self.out.look(),
            link,
        })
    }
}

/// Standard input that `-F -X` printed as it came before few paged it:
/// emulated `-X` then prints only what lies past it when few quits.
struct Printed {
    /// Its bytes before this offset are on the main screen.
    upto: u64,
    /// The last of them ended mid-line: the cursor waits after it.
    mid_line: bool,
    /// Its bytes, as few keeps them.
    store: Arc<dyn ByteStore>,
    /// Whether other programs' colours showed in what was printed: the rest
    /// of a line it cut is printed alike.
    colours: bool,
    /// The look the SGR sequences printed set, which the rest goes on from.
    look: Sgr,
    /// The link the printed bytes left open, which the rest goes on in.
    link: Option<Vec<u8>>,
}

/// What emulated `-X` prints when few quits: the last page's content rows
/// (none when few did not quit by a key; the rule row a ruled table
/// leaves blank under its last row is none), each from the default pen and
/// ending with a reset and a new line. After `printed`, only what lies past
/// it, so nothing shows twice: the rows of the blocks that start there or
/// later (not a table's pinned header: printing began with it), and before
/// them the rest of a block it cut, printed as its start was (see
/// [`Filtered`]), up to where the page ends (the byte its document says the
/// row's text ends at: colour codes and overstrikes show as fewer cells than
/// their bytes), so the screen reads on, with a reset when the page ends
/// within the line; a line left open is ended. A block whose document
/// doesn't say which bytes its rows show (a picture, a table's record
/// before its last line of cells) has no rest to print. Where the page
/// starts past what was printed (the reader moved on: a later line, or a
/// later row of a wrapped one), a dim `…` line marks what is left out.
fn last_page(end: &RunEnd, printed: Option<&Printed>) -> Vec<u8> {
    let mut bytes = Vec::new();
    let Some(printed) = printed else {
        if !end.content_rows.is_empty() {
            bytes.extend_from_slice(SGR_RESET);
            end.last_frame
                .write_ansi(end.content_rows.clone(), &mut bytes);
        }
        return bytes;
    };
    // A table's pinned header is its first record, which printing began
    // with: its rows are not printed again, and `shown` pairs with the
    // frame's rows below them. Printing that stopped inside the header (a
    // program that wrote part of its first line, then a look that found a
    // table) leaves the header's rest and its rule out; only the dim `…`
    // line marks it. Rare, and left so.
    let header = end.header_rows;
    let rows = usize::from(end.content_rows.end.saturating_sub(header))
        .min(end.shown.len());
    let shown = &end.shown[..rows];
    let mut mid_line = printed.mid_line;
    let first_new = shown
        .iter()
        .position(|row| row.block >= printed.upto)
        .unwrap_or(rows);
    let cut = first_new.checked_sub(1).map(|i| shown[i]).filter(|row| {
        row.block < printed.upto && printed.upto < row.block_end
    });
    if let Some(cut) = cut
        && let Some(until) = cut.goes_on_after
        && until > printed.upto
    {
        let mut rest = Filtered::new(Vec::new(), printed.colours)
            .after(printed.look, printed.link.clone());
        let copied =
            copy_kept(&*printed.store, printed.upto..until, &mut rest);
        if copied.is_ok() && rest.finish().is_ok() {
            let rest = rest.get_ref();
            if let Some(&last) = rest.last() {
                mid_line = last != b'\n';
                bytes.extend_from_slice(rest);
                // A colour the line set before where it is cut would run on.
                if until < cut.block_end {
                    bytes.extend_from_slice(SGR_RESET);
                }
            }
        }
    }
    if first_new < rows {
        if mid_line {
            bytes.push(b'\n');
        }
        // The page starts past where printing stopped: on a later line, or
        // on a later row of the line that starts there.
        if (shown[0].block, shown[0].row) > (printed.upto, 0) {
            bytes.extend_from_slice(b"\x1b[2m\xe2\x80\xa6");
            bytes.extend_from_slice(SGR_RESET);
            bytes.extend_from_slice(b"\r\n");
        }
        bytes.extend_from_slice(SGR_RESET);
        let from = u16::try_from(first_new)
            .map_or(u16::MAX, |row| header.saturating_add(row));
        end.last_frame
            .write_ansi(from..end.content_rows.end, &mut bytes);
        mid_line = false;
    }
    if mid_line {
        bytes.push(b'\n');
    }
    bytes
}

/// The exit code once the output is written (`code`) or failed: a reader
/// that went away (EPIPE) ends it quietly with 0; other errors are reported
/// and exit 1.
fn finish_writing(
    written: io::Result<()>,
    code: u8,
    err: &mut dyn Write,
) -> u8 {
    match written {
        Ok(()) => code,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => 0,
        Err(e) => {
            paint::say(
                err,
                Kind::Stops,
                None,
                format_args!("few: can't write: {}", io_reason(&e)),
            );
            1
        }
    }
}

/// `-F` with an input that fits on a terminal of `size`: a highlighted one,
/// a man page or a table is printed as few draws it, coloured, bold and
/// underlined, its web addresses links, a table's cells in their columns
/// under its header; any other is printed from its bytes
/// as few shows them (see [`Filtered`]: another program's colours and
/// links pass, as with less `-R`, and nothing else that acts on the
/// terminal does; standard input from what few kept of it: it is read
/// only once), and so is one that could not be read or styled, or standard
/// input that ended early (`stopped` says why), so the failure is said (or
/// the bytes shown) as cat mode does. Bytes that end mid-line get a new
/// line, as less gives them, and the terminal's own colours back after them.
fn print_fitting<W: Write>(
    only: &Opened,
    size: (u16, u16),
    stopped: Option<String>,
    opts: &Options,
    here: &ThisMachine,
    out: &mut W,
    err: &mut dyn Write,
) -> u8 {
    let doc = only.shown();
    let drawn = only.language().is_some()
        || only.is_man_page()
        || only.is_table()
        || only.is_encoded()
        || doc.rendered().is_some();
    if stopped.is_none() && drawn {
        let bytes = coloured_screen(&**doc, size, opts, here);
        let read_error = doc.take_error().is_some();
        if !(read_error | doc.take_styling_failure().is_some()) {
            return finish_writing(
                out.write_all(&bytes).and_then(|()| out.flush()),
                0,
                err,
            );
        }
    }
    let bytes = match &only.from {
        Source::File { origin, .. } => Bytes::File(origin.file().to_owned()),
        Source::Stream { name, store, .. } => Bytes::Kept {
            name: name.clone(),
            store: Arc::clone(store),
            stopped,
        },
    };
    // A file the preprocessor named in another's place is called by that
    // one's name.
    let name = only.name();
    let colours = Highlighting::of(opts).shows_colours();
    let mut out: Printing<'_, W> = Filtered::new(LastByte::new(out), colours);
    let copied = copy(bytes, &mut out);
    conclude(copied, &name, &mut out, err)
}

/// The rows of `doc`, which fits on the screen, coloured and linked as few
/// draws them on `here` and laid out as [`fits`] measured them, from the
/// default pen, each ending with a reset and a new line, any link closed
/// before it.
fn coloured_screen(
    doc: &dyn Document,
    (w, h): (u16, u16),
    opts: &Options,
    here: &ThisMachine,
) -> Vec<u8> {
    let height = text_rows(h, Bottom::with(h, opts));
    let mut frame = Frame::new(w, height);
    let mut scratch = LinkScratch::default();
    // Nothing looks for the files references name before this is printed:
    // they stay text.
    let (mut states, mut queue, mut room) =
        (RefStates::new(), Vec::new(), Room::printing());
    let checks = Checks {
        file: 0,
        states: &mut states,
        base: None,
        home: here.home.as_deref(),
        host: here.name.as_deref(),
        editor: here.editor.as_ref(),
        frame: 0,
        queue: &mut queue,
        room: &mut room,
    };
    let mut links = ScreenLinks::new(&mut scratch, checks);
    let rows = match ScreenTable::of(doc, w, height, opts) {
        Some(mut table) => table.draw(&mut frame, &mut links),
        None => {
            let mut layouts = LayoutCache::new(usize::from(height));
            layouts.detect_links(opts.links);
            let mut pane = Pane {
                doc,
                layouts: &mut layouts,
                opts: as_printed(doc, w),
            };
            let view = Viewport::new(doc, height);
            let style = ContentStyle {
                pans: &crate::ui::NO_PANS,
                marks: &[],
                gutter: 0,
                marks_hidden: 0,
                gutter_hidden: 0,
                hscroll: 0,
                highlight: None,
                table: None,
                stripe: None,
            };
            let area = frame.buf.area;
            let images = &mut Vec::new();
            draw_content_with(
                &mut frame, area, &view, &mut pane, &style, &mut links,
                images,
            );
            view.visible_rows(&mut pane).len() as u16
        }
    };
    let mut bytes = Vec::new();
    if rows > 0 {
        bytes.extend_from_slice(SGR_RESET);
        frame.write_ansi(0..rows, &mut bytes);
    }
    bytes
}

/// How few lays `doc` out to print it `w` columns wide: a document made
/// from a source (a page's preview), or one whose lines wrap between words,
/// as few shows it, wrapped between words at the full width; anything else
/// as the terminal shows raw bytes (see [`as_the_terminal_wraps`]).
fn as_printed(doc: &dyn Document, w: u16) -> LayoutOpts {
    let opts = as_the_terminal_wraps(w);
    if doc.rendered().is_some() || doc.wraps_at_words() {
        LayoutOpts {
            wrap: Wrap::Words,
            ..opts
        }
    } else {
        opts
    }
}

/// How a terminal shows a file's raw bytes `w` columns wide: wrapped
/// anywhere at the full width, tabs at its default stops.
fn as_the_terminal_wraps(w: u16) -> LayoutOpts {
    LayoutOpts {
        width: w,
        wrap: Wrap::Anywhere,
        tab_width: 8,
        cell_px: (0, 0),
        image_scale: 1,
        image_zoom: ImageZoom::Fit,
        table: TableOpts::NONE,
        page_margins: PageMargins::default(),
    }
}

/// The bytes cat mode reads at a time.
const COPY_BUFFER: usize = 64 * 1024;

/// Copies `bytes` to `out`.
fn copy(bytes: Bytes<'_>, out: &mut impl Write) -> Result<(), CopyError> {
    let reason = |e: io::Error| CopyError::Read(io_reason(&e));
    match bytes {
        Bytes::File(path) | Bytes::Plain(path) => {
            copy_from(&mut File::open(path).map_err(reason)?, out)
        }
        Bytes::Unpacked { path, kind, .. } => {
            let file = File::open(path).map_err(reason)?;
            copy_from(&mut Unpacker::new(kind, file, Arc::default()), out)
        }
        // What may come compressed is unpacked; anything else is copied as
        // it comes, a first byte that may start a signature too once no
        // more comes for a moment.
        Bytes::Pipe(path) => {
            let pipe = File::open(path).map_err(reason)?;
            let watched = pipe.try_clone().ok();
            let mut pipe = Sniffing::new(pipe, Arc::default()).deciding_soon(
                move || watched.as_ref().is_none_or(comes_soon),
            );
            copy_from(&mut pipe, out)
        }
        Bytes::Arriving(stdin) => {
            let watched = stdin.watched();
            let mut stdin = Sniffing::new(stdin.reader(), Arc::default())
                .deciding_soon(move || {
                    watched.as_ref().is_none_or(comes_soon)
                });
            copy_from(&mut stdin, out)
        }
        Bytes::Stdin { file, .. } => {
            copy_from(&mut Sniffing::new(file, Arc::default()), out)
        }
        Bytes::Made { mut text, .. } => copy_from(&mut text, out),
        // Said and skipped before it comes to copying.
        Bytes::Directory { .. } => Ok(()),
        Bytes::Kept { store, stopped, .. } => {
            copy_kept(&*store, 0..u64::MAX, out)?;
            stopped.map_or(Ok(()), |why| Err(CopyError::Read(why)))
        }
    }
}

/// Copies the bytes `range` of `store` (as far as it holds them) to `out`;
/// returns where it ended.
fn copy_kept(
    store: &dyn ByteStore,
    range: Range<u64>,
    out: &mut impl Write,
) -> Result<u64, CopyError> {
    let mut buf = vec![0u8; COPY_BUFFER];
    let (mut from, to) = (range.start, range.end.min(store.len()));
    while from < to {
        let want = usize::try_from(to - from)
            .map_or(buf.len(), |left| left.min(buf.len()));
        let n = store
            .read_at(from, &mut buf[..want])
            .map_err(|e| CopyError::Read(io_reason(&e)))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(CopyError::Write)?;
        from += n as u64;
    }
    Ok(from)
}

/// Copies what `from` gives to `out` until it ends, each piece as soon as it
/// is read, so a reader on the other end sees what came as it comes.
fn copy_from(
    from: &mut dyn Read,
    out: &mut impl Write,
) -> Result<(), CopyError> {
    let mut buf = vec![0u8; COPY_BUFFER];
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CopyError::Read(io_reason(&e))),
        };
        out.write_all(&buf[..n])
            .and_then(|()| out.flush())
            .map_err(CopyError::Write)?;
    }
}

/// What `-F` comes to.
enum OneScreen {
    /// The only input fits on a terminal of `size`: print it and exit.
    /// `stopped` says why standard input ended early, when it did;
    /// `printed`: it is on the terminal already, printed as it came.
    Print {
        size: (u16, u16),
        stopped: Option<String>,
        printed: bool,
    },
    /// Page (what was printed as it came stays on the main screen).
    Page,
    /// few was told to stop (`Ctrl+C`) while it waited.
    Interrupted,
}

/// `-F`: whether the only input fits on one screen of the terminal, whose
/// size `size` tells, as [`fits`] measures it. With several inputs less
/// pages anyway, and so does few; an image or a PDF is always paged.
///
/// Standard input still arriving is waited for before the terminal is
/// touched, for as long as it takes (as with less), until `Ctrl+C` stops
/// few (`events` tells it): at each report of its spooler, from `events`,
/// what arrived is taken in and measured, and, with `echo` (`-F -X`),
/// printed at once while it fits (a man page or a table is not: it is
/// printed drawn once it ended; nor is what may still turn out a picture,
/// until it is known not to be one). One found a man page or a table only
/// after some of it was printed goes on being printed as it came, a table
/// measured as its text, as it is printed. Before what no longer fits is
/// paged, it is looked at again at once while its second look is still to
/// come (which still comes when this finds plain text), so another
/// program's colours after a plain start are measured as they show. It is
/// paged as soon as it no longer fits, with the same document, so nothing
/// is read twice or lost (an end told meanwhile is told to the pager
/// again), and printed once it ended within one screen.
fn one_screen(
    files: &mut [Opened],
    size: &dyn Fn() -> (u16, u16),
    opts: &Options,
    events: &run::Events,
    mut echo: Option<&mut Echo<'_>>,
) -> OneScreen {
    let [only] = files else {
        return OneScreen::Page;
    };
    // A page or markdown opening beside the viewer is waited for, as what
    // arrives is.
    only.wait_for_its_preview();
    // A page measured and printed as its article, when asked for.
    if opts.article {
        only.find_article();
    }
    // What a compressed file holds is printed as that file would be, a page
    // or markdown too: as its preview, once all of it came.
    if only.unpacks_a_preview() {
        return unpacked_preview(only, size, opts, events);
    }
    // An image, a PDF or a page with pictures is shown, never copied out as
    // bytes.
    if only.is_picture() {
        return OneScreen::Page;
    }
    if !only.arriving() {
        let size = size();
        return if only.fits(size, opts, false, false) {
            OneScreen::Print {
                size,
                stopped: None,
                printed: false,
            }
        } else {
            OneScreen::Page
        };
    }
    loop {
        let report = match events.next_stream_report() {
            Some(Heard::Report(report)) => report,
            Some(Heard::Stop) => return OneScreen::Interrupted,
            None => return OneScreen::Page,
        };
        only.take_in_arrived();
        let size = size();
        // What is printed as it comes is text, and is measured as text.
        let printing = echo.as_ref().is_some_and(|echo| echo.taken > 0);
        let stopped =
            matches!(&report, AppEvent::StreamEnded { error: Some(_), .. });
        // A picture, once its first bytes say so, never fits: the pager
        // shows it.
        let fits_screen = |only: &Opened| {
            !only.is_picture() && only.fits(size, opts, printing, stopped)
        };
        let fit =
            fits_screen(only) || (only.look_again_now() && fits_screen(only));
        // A man page's overstrikes would show as they are, a table's cells
        // as the bytes between them, and text in another encoding than UTF-8
        // as bytes that are no text: it waits, and is drawn once it ended.
        // So does what a compressed file holds, printed as that file would be
        // (code in its colours). (Once something is printed, it goes on, as
        // text.)
        let nothing_printed =
            echo.as_ref().is_some_and(|echo| echo.taken == 0);
        let drawn = only.is_man_page()
            || only.is_table()
            || only.is_encoded()
            || only.unpacks_a_file();
        if drawn && nothing_printed {
            echo = None;
        }
        // A picture's bytes would show as text: nothing is printed while
        // the first bytes may still turn out one.
        let held = nothing_printed && only.may_turn_out_a_picture();
        if fit
            && !held
            && let (Some(echo), Some(store)) =
                (echo.as_deref_mut(), only.store())
        {
            echo.catch_up(&**store, only.doc.len_bytes());
        }
        if fit {
            // It fits so far: more must come to decide, however little of
            // the screen what came takes.
            only.want(only.doc.len_bytes());
        }
        let printed = echo.is_some();
        match report {
            AppEvent::StreamEnded { error, .. } if fit => {
                return OneScreen::Print {
                    size,
                    stopped: error,
                    printed,
                };
            }
            ended @ AppEvent::StreamEnded { .. } => {
                events.tell_again(ended);
                return OneScreen::Page;
            }
            _ if fit => {}
            _ => return OneScreen::Page,
        }
    }
}

/// [`one_screen`] of what a compressed file holds that shows as a preview:
/// all of it read, then measured as the preview it opens as, which is printed
/// when it fits and has no pictures among its lines; else paged, the end told
/// again.
fn unpacked_preview(
    only: &mut Opened,
    size: &dyn Fn() -> (u16, u16),
    opts: &Options,
    events: &run::Events,
) -> OneScreen {
    only.want_all();
    loop {
        let report = match events.next_stream_report() {
            Some(Heard::Report(report)) => report,
            Some(Heard::Stop) => return OneScreen::Interrupted,
            None => return OneScreen::Page,
        };
        only.take_in_arrived();
        let ended_well = match &report {
            AppEvent::StreamEnded { error, .. } => error.is_none(),
            _ => continue,
        };
        let size = size();
        if ended_well
            && let Some(preview) = only.open_preview()
            && !(preview.rendered())
                .is_some_and(|rendered| rendered.has_pictures())
            && fits(&*preview, size, opts)
        {
            only.doc = preview;
            return OneScreen::Print {
                size,
                stopped: None,
                printed: false,
            };
        }
        events.tell_again(report);
        return OneScreen::Page;
    }
}

/// Whether `doc` fits the rows the text gets on a terminal of `w`×`h` cells
/// (above the status line and the keys line where they show, or the whole
/// window without the status line) as
/// the terminal shows its raw bytes: wrapped anywhere at the full width,
/// tabs at the terminal's default stops. A table fits as few first shows
/// it (see [`ScreenTable`]): its header, the rule under it and its rows,
/// its long cells cut.
fn fits(doc: &dyn Document, (w, h): (u16, u16), opts: &Options) -> bool {
    let rows = text_rows(h, Bottom::with(h, opts));
    if let Some(mut table) = ScreenTable::of(doc, w, rows, opts) {
        return table.fits();
    }
    let mut layouts = LayoutCache::new(usize::from(h));
    let mut pane = Pane {
        doc,
        layouts: &mut layouts,
        opts: as_printed(doc, w),
    };
    pane.fits_one_screen(rows) && tables_show_whole(doc, w)
}

/// Whether every framed table of `doc` (a page's, short enough for the
/// screen: its blocks are few) shows whole from its first column `w` cells
/// wide, as a table must to fit: one wider is cut at the window's edge, and
/// so is paged, as a wide CSV table is.
fn tables_show_whole(doc: &dyn Document, w: u16) -> bool {
    if doc.rendered().is_none() {
        return true;
    }
    let mut at = doc.first();
    while let Some(id) = at {
        let block = doc.block(id);
        if let Some(grid) =
            block.as_table_row().and_then(|row| row.columns().grid())
        {
            let solved = grid.solved(w);
            if grid.view(&solved, 0, w - grid.lead_cols(w)).goes_on_right() {
                return false;
            }
        }
        at = doc.next(id);
    }
    true
}

/// The terminal modes for `opts`: the alternate screen
/// unless `-X` with the less preset, the wheel reported only under tmux,
/// the progress bar only where the terminal shows it, the title only when a
/// file is among the inputs (`has_file`: standard input has no title to set,
/// so the terminal's own stays).
fn mode_config(opts: &Options, env: Env, has_file: bool) -> ModeConfig {
    ModeConfig {
        alt_screen: opts.uses_alt_screen(),
        mouse: MouseMode::select(opts.mouse, env("TMUX").is_some()),
        kitty_keyboard: true,
        progress: opts.progress && progress_supported(env),
        // Where the progress bar shows: the terminals that read OSC 9;4 read
        // this too.
        program_status: opts.progress && progress_supported(env),
        title: opts.title && has_file,
    }
}

/// How images are drawn: as `--images` says, and with `auto` as the
/// terminal answers when asked. (Pictures over the cells, iTerm2's and
/// sixel, are not drawn inside tmux: the app knows it is there.)
pub(crate) fn graphics_for(images: Images, env: Env) -> Graphics {
    match images {
        Images::Auto => graphics_from_env(env),
        Images::Kitty => Graphics::Known(Some(Protocol::Kitty)),
        Images::Iterm2 => Graphics::Known(Some(Protocol::Iterm2)),
        Images::Sixel => Graphics::Known(Some(Protocol::Sixel)),
        Images::Off => Graphics::Known(None),
    }
}

/// How images are drawn with `--images auto`: the terminal is asked what
/// it can do, never taken for what its environment calls it. Inside tmux
/// it is asked through tmux, and zellij answers for the terminal it runs
/// in; tmux and zellij together are not asked: which of them is inside
/// the other, and so answers, is not known.
fn graphics_from_env(env: Env) -> Graphics {
    if env("TMUX").is_some() && env("ZELLIJ").is_some() {
        Graphics::Known(None)
    } else {
        Graphics::Ask
    }
}

/// Where the display's pixels per point come from, for showing images as a
/// browser does: `forced` (`--image-scale`) when told, and then nothing is
/// asked. `ask` takes tens of milliseconds, so it is asked only when one of
/// the files shows pictures (an image, a PDF, a page with pictures among its
/// lines; or is standard input still arriving, which may turn out one), and
/// only when few runs on the machine whose
/// display shows the terminal, not over SSH: at once, on another thread,
/// when the first file is one (it overlaps setting up the terminal), else
/// the first time an image is shown, so a text never waits.
fn display_scale_source(
    env: Env,
    files: &[Opened],
    forced: Option<u8>,
    ask: fn() -> Option<u8>,
) -> DisplayScale {
    if forced.is_some() {
        return DisplayScale::Known(forced);
    }
    if over_ssh(env)
        || !files.iter().any(|f| f.shows_pictures() || f.arriving())
    {
        return DisplayScale::Known(None);
    }
    if files.first().is_some_and(Opened::shows_pictures) {
        let asking = std::thread::Builder::new()
            .name("few-display".into())
            .spawn(ask);
        if let Ok(handle) = asking {
            return DisplayScale::Asking(handle);
        }
    }
    DisplayScale::OnFirstImage(Box::new(ask))
}

/// Where a run with process id `pid` starts numbering its images: real
/// `-X` leaves a picture on the screen, and an image sent under one of its
/// ids would take its place there. Distinct for distinct ids below 2^23
/// (process ids are) and far apart for neighbouring ones, from 1 to 2^23,
/// leaving room above for tiles before the 2^24 - 1 limit.
fn first_image_id(pid: u32) -> u32 {
    (pid.wrapping_mul(0x9E37_79B9) & 0x7F_FFFF) + 1
}

fn over_ssh(env: Env) -> bool {
    env("SSH_CONNECTION").is_some() || env("SSH_TTY").is_some()
}

/// Where kitty's pictures may be written for the terminal to read: the
/// system's temporary directory, unless few runs over SSH (the terminal
/// is on another machine and can't find them).
fn picture_files(env: Env) -> Option<PictureFiles> {
    (!over_ssh(env)).then(PictureFiles::in_temp_dir)
}

/// The picture files of a run: those still held as it ends go with it,
/// however it ends.
struct PictureFilesClosed(Option<PictureFiles>);

impl Drop for PictureFilesClosed {
    fn drop(&mut self) {
        if let Some(files) = &self.0 {
            files.close();
        }
    }
}

/// The pager itself: watches signals, takes the terminal, runs, gives it
/// back, then (`-X` emulated) prints the last screen into the normal screen,
/// past what `-F -X` printed there already (`printed`). `events` already
/// hears standard input's spooler. `reruns` makes files' text anew while
/// few pages: the `LESSOPEN` preprocessor, few's own unpacking.
fn page(
    Started { opts, config }: Started,
    inputs: Inputs,
    events: run::Events,
    printed: Option<Printed>,
    reruns: Arc<dyn run::Preprocess>,
    env: Env,
    out: &mut dyn Write,
) -> anyhow::Result<()> {
    let has_file = inputs.files.iter().any(Opened::shows_a_file);
    let modes = mode_config(&opts, env, has_file);
    let emulate_no_init = opts.emulates_no_init();
    let run_opts = RunOpts {
        modes,
        panic_test: opts.panic_test,
    };
    let scale = display_scale_source(
        env,
        &inputs.files,
        opts.image_scale,
        platform::display_scale,
    );
    let graphics = graphics_for(opts.images, env);
    // Before the terminal is taken: a `kill` from now on still restores it.
    events.watch_signals().context("can't watch for signals")?;
    let guard =
        TerminalGuard::enter(modes).context("can't use the terminal")?;
    let size = guard.tty().size().unwrap_or(FALLBACK_SIZE);
    let mut app = App::new(views(inputs.files), opts, size);
    app.set_graphics(graphics);
    app.set_tmux(env("TMUX").is_some());
    app.start_image_ids_at(first_image_id(std::process::id()));
    app.set_display_scale(scale);
    app.set_over_ssh(over_ssh(env));
    let files = PictureFilesClosed(picture_files(env));
    app.set_picture_files(files.0.clone());
    let ThisMachine { name, home, editor } = ThisMachine::of(env);
    app.set_home(home);
    app.set_hostname(name);
    app.set_editor_links(editor);
    app.set_config_file(config.file.as_deref());
    if let Some(message) = startup_message(&config.errors, &inputs.skipped) {
        app.show_error(message);
    }
    let end = run::run(app, guard, events, run_opts, reruns);
    // The pictures still held go, and a drawing still being written for one.
    drop(files);
    let end = end?;
    if emulate_no_init {
        let bytes = last_page(&end, printed.as_ref());
        if !bytes.is_empty() {
            out.write_all(&bytes)?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    use few_stream::MemStore;

    use proptest::prelude::*;

    use super::*;

    mod man_page;
    mod through_lessopen;
    mod unpacked;

    /// A temporary directory, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let path = std::env::temp_dir()
                .join(format!("few-startup-{}-{tag}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Dir(path)
        }

        fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Every path a file, `-` too; `None` without paths.
    fn files_only(paths: &[PathBuf]) -> Option<Vec<Wanted<'static>>> {
        (!paths.is_empty())
            .then(|| paths.iter().cloned().map(Wanted::File).collect())
    }

    /// No standard input, and nothing to spool: for files alone.
    struct NoStreams;

    impl StdinSource for NoStreams {
        fn is_tty(&self) -> bool {
            true
        }
        fn is_pipe_at(&self, _: &Path) -> bool {
            false
        }
        fn open(&self) -> io::Result<File> {
            unreachable!("no standard input")
        }
        fn spool(
            &self,
            _: Spool,
            _: Box<dyn Read + Send>,
            _: usize,
        ) -> io::Result<Arc<SpoolStore>> {
            unreachable!("files alone")
        }
        fn reader(&self) -> Box<dyn Read + '_> {
            unreachable!("no standard input")
        }
    }

    /// A file called `path` whose text is in memory.
    fn in_memory_file(path: &str) -> Source {
        file_from(FileOrigin::new(PathBuf::from(path)))
    }

    /// The file `origin` opened, its text in memory.
    fn file_from(origin: FileOrigin) -> Source {
        Source::File {
            origin: Arc::new(origin),
            stamp: Err(LookError::Other("in memory".to_owned())),
        }
    }

    // ---- colour ----

    use crate::paint::{self, Colours};

    fn without_codes(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                chars.by_ref().find(|&c| c == 'm');
            } else {
                out.push(c);
            }
        }
        out
    }

    // ---- options ----

    // ---- syntax options ----

    /// `options` on `args` in the environment `env`.
    fn answer_with(
        env: Env,
        args: &[&str],
    ) -> (ControlFlow<u8, Started>, String, String) {
        let words: Vec<OsString> = args.iter().map(OsString::from).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let flow = options(env, &words, &mut out, &mut err);
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (flow, text(out), text(err))
    }

    /// An environment whose config directory is `dir`.
    fn config_in(dir: &Dir) -> impl Fn(&str) -> Option<String> {
        let home = dir.0.display().to_string();
        move |key| (key == "XDG_CONFIG_HOME").then(|| home.clone())
    }

    /// A config directory holding `few.toml` with `bytes`.
    fn with_config(tag: &str, bytes: &[u8]) -> Dir {
        let dir = Dir::new(tag);
        fs::create_dir_all(dir.0.join("few")).unwrap();
        fs::write(dir.0.join("few/few.toml"), bytes).unwrap();
        dir
    }

    #[test]
    fn the_help_is_painted_for_a_terminal_and_plain_otherwise() {
        let dir = Dir::new("help-colour");
        let env = config_in(&dir);
        let plain = paint::with(Colours::OFF, Colours::OFF, || {
            answer_with(&env, &["--help"]).1
        });
        assert!(!plain.contains('\x1b'));
        let painted = paint::with(Colours::ON, Colours::OFF, || {
            answer_with(&env, &["--help"]).1
        });
        assert!(painted.contains("\x1b[1mOptions:\x1b[0m\n"));
        assert!(painted.contains(
            "\x1b[36m-F\x1b[0m, \x1b[36m--quit-if-one-screen\x1b[0m"
        ));
        assert!(painted.contains(&format!(
            "Config file: \x1b[36m{}\x1b[0m\n",
            dir.0.join("few/few.toml").display()
        )));
        assert_eq!(without_codes(&painted), plain);
    }

    #[test]
    fn config_path_follows_xdg_and_home() {
        let path = |vars: &[(&str, &str)]| {
            let env = |key: &str| {
                vars.iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_owned())
            };
            config_path(&env)
        };
        let some = |p: &str| Some(PathBuf::from(p));
        assert_eq!(
            path(&[("XDG_CONFIG_HOME", "/x")]),
            some("/x/few/few.toml")
        );
        assert_eq!(
            path(&[("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")]),
            some("/x/few/few.toml")
        );
        assert_eq!(path(&[("HOME", "/h")]), some("/h/.config/few/few.toml"));
        // Only an absolute path counts, and an empty one is not set.
        for xdg in ["relative", ""] {
            assert_eq!(
                path(&[("XDG_CONFIG_HOME", xdg), ("HOME", "/h")]),
                some("/h/.config/few/few.toml"),
                "{xdg:?}"
            );
        }
        // Where there is no HOME, the profile directory stands in.
        assert_eq!(
            path(&[("USERPROFILE", "C:\\u")]),
            Some(PathBuf::from("C:\\u").join(".config/few/few.toml"))
        );
        assert_eq!(path(&[("XDG_CONFIG_HOME", "relative")]), None);
        assert_eq!(path(&[]), None);
    }

    #[test]
    fn the_config_commands_need_a_home_folder() {
        for flag in ["--config-file", "--generate-config-file"] {
            let (flow, out, err) = answer_with(&|_| None, &[flag]);
            assert!(matches!(flow, Break(1)), "{flag}");
            assert_eq!(out, "", "{flag}");
            assert_eq!(
                err, "few: can't find a home folder for the config file\n",
                "{flag}"
            );
        }
    }

    #[test]
    fn generate_writes_the_template_and_its_folders() {
        let dir = Dir::new("generate-new");
        let path = dir.0.join("few/few.toml");
        let (flow, out, err) =
            answer_with(&config_in(&dir), &["--generate-config-file"]);
        assert!(matches!(flow, Break(0)), "{err}");
        assert_eq!(out, format!("Wrote {}\n", path.display()));
        assert_eq!(err, "");
        assert_eq!(fs::read_to_string(&path).unwrap(), few_opts::TEMPLATE);
        let names: Vec<_> =
            fs::read_dir(dir.0.join("few")).unwrap().collect();
        assert_eq!(names.len(), 1, "no temporary file is left behind");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_said_once() {
        let dir = Dir::new("unreadable");
        fs::create_dir_all(dir.0.join("few/few.toml")).unwrap();
        let (flow, _, err) = answer_with(&config_in(&dir), &["f"]);
        let Continue(started) = flow else {
            panic!("it starts: {err}")
        };
        assert_eq!(err, "few: few.toml: can't read: Is a directory\n");
        assert_eq!(started.opts.tab_width, Options::default().tab_width);

        let dir = with_config("not-utf8", b"title = false\n\xff\n");
        let (flow, _, err) = answer_with(&config_in(&dir), &["f"]);
        assert!(matches!(flow, Continue(_)));
        assert_eq!(err, "few: few.toml: not UTF-8 text\n");
    }

    #[test]
    fn the_help_lists_the_formats_between_the_banner_and_the_options() {
        let (_, out, _) = answer_with(&|_| None, &["--help"]);
        let at =
            |s: &str| out.find(s).unwrap_or_else(|| panic!("{s:?} in {out}"));
        assert!(at("reads standard input.\n") < at("\nFormats:\n"));
        assert!(at("\nFormats:\n") < at("\nOptions:\n"));
        let formats = &out[at("\nFormats:\n")..at("\nOptions:\n")];
        let one_line = formats
            .replace('\n', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for name in [
            "plain text",
            "man pages",
            "CSV",
            "TSV",
            "gzip,",
            "bzip2,",
            "xz,",
            "lzma,",
            "zstd,",
            "lz4",
            "HTML,",
            "XHTML,",
            "Markdown,",
            "PDF,",
            "DjVu",
            "EPUB 2 and 3 (fixed-layout comics too),",
            "FB2",
            "MOBI and AZW3 (fixed-layout comics too)",
            "Comics CBZ, CB7, CBT (CBR through LESSOPEN)",
            "PNG",
            "JPEG,",
            "GIF",
            "WebP",
            "BMP",
            "ICO",
            "TIFF",
            "QOI",
            "OpenEXR",
            "HDR",
            "PNM",
            "TGA",
            "DDS",
            "farbfeld",
            "SVG,",
            "SVGZ",
            "AVIF",
            "JPEG XL",
            "JPEG 2000",
            "PSD",
            "PSB",
            "PCX",
            "XPM",
            "XBM",
            "DNG",
            "CR2",
            "NEF",
            "ARW",
            "ORF",
            "RW2",
            "RAF",
            "PEF",
            "SRW",
        ] {
            assert!(one_line.contains(name), "{name} in {formats}");
        }
        assert!(
            one_line.contains(
                "Encodings UTF-8, UTF-16, Windows code pages, ISO 8859, \
                 KOI8-R, KOI8-U, \
                 Shift_JIS, EUC-JP, ISO-2022-JP, GBK, GB18030, Big5, EUC-KR \
                 (told from the text, or --encoding NAME), Mac (--encoding \
                 NAME only)"
            ),
            "{formats}"
        );
        for line in out.lines().filter(|l| !l.starts_with("Config file:")) {
            assert!(line.chars().count() <= 80, "{line:?}");
        }
        // Each name is painted as a format's.
        let painted = paint::with(Colours::ON, Colours::OFF, || {
            answer_with(&|_| None, &["--help"]).1
        });
        assert!(
            painted.contains("\x1b[32mMOBI\x1b[0m and \x1b[32mAZW3\x1b[0m"),
            "{painted}"
        );
        // HEIC is one of the pictures, with what decodes its HEVC.
        let can =
            few_fmt_image::hevc_decoder() != few_fmt_image::HevcDecoder::None;
        assert!(
            !formats.lines().any(|l| l.starts_with("  HEIC")),
            "{formats}"
        );
        assert!(one_line.contains("HEIC ("), "{formats}");
        assert_eq!(one_line.contains("HEVC decoded by"), can, "{formats}");
        assert_eq!(one_line.contains("no HEVC decoder"), !can, "{formats}");
    }

    #[test]
    fn an_unknown_language_from_the_environment_is_dropped_with_a_message() {
        for var in ["LESS", "FEW"] {
            let env =
                |key: &str| (key == var).then(|| "-N -l nonesuch".to_owned());
            let (flow, out, err) = answer_with(&env, &[]);
            let Continue(started) = flow else {
                panic!("{var}: stopped: {err}");
            };
            assert_eq!(started.opts.language, None, "{var}");
            assert!(started.opts.line_numbers, "{var}: the rest is kept");
            let said =
                "unknown language \"nonesuch\" in $LESS or $FEW, ignored";
            assert_eq!(started.config.errors, [said], "{var}");
            assert_eq!(err, format!("few: {said}\n"), "{var}");
            assert!(out.is_empty(), "{var}");
        }
        // A known one stays, and the command line's own stays fatal.
        let env = |key: &str| (key == "LESS").then(|| "-l rust".to_owned());
        let (flow, _, err) = answer_with(&env, &[]);
        let Continue(started) = flow else {
            panic!("stopped: {err}");
        };
        assert_eq!(started.opts.language.as_deref(), Some("rust"));
        assert!(started.config.errors.is_empty() && err.is_empty());
        let (flow, _, err) = answer_with(&env, &["-l", "nonesuch"]);
        assert!(matches!(flow, Break(2)), "{err}");
    }

    // ---- opening files ----

    // ---- standard input ----

    /// Standard input for a test: a terminal, or `input` (taken when it is
    /// read), kept by a spooler that tells `tells`.
    struct TestStdin {
        tty: bool,
        input: std::cell::RefCell<Option<File>>,
        /// A descriptor of its own on `input`, there after it is read.
        held: File,
        tells: Tells,
        /// Growth told at most this often by the spoolers it starts, when
        /// set.
        told_every: Option<Duration>,
        /// When set, a read fails for this reason where the input ends.
        fails_at_end: Option<&'static str>,
    }

    /// Where a test's spooler tells what arrived.
    enum Tells {
        /// The test, each report with the place of its input.
        Test(std::sync::mpsc::Sender<(usize, AppEvent)>),
        /// The runtime's events, as few's own spooler tells them.
        Loop(run::Events),
    }

    impl TestStdin {
        /// Standard input that is `input`, and where its spooler's reports
        /// arrive.
        fn of(
            input: File,
        ) -> (TestStdin, std::sync::mpsc::Receiver<(usize, AppEvent)>)
        {
            let (reports, told) = std::sync::mpsc::channel();
            let stdin = TestStdin {
                tty: false,
                held: input.try_clone().unwrap(),
                input: std::cell::RefCell::new(Some(input)),
                tells: Tells::Test(reports),
                told_every: None,
                fails_at_end: None,
            };
            (stdin, told)
        }

        /// Standard input that is `input`, its spooler telling the runtime's
        /// events ([`TestStdin::events`]).
        fn for_the_loop(input: File) -> TestStdin {
            TestStdin {
                tells: Tells::Loop(run::Events::new()),
                ..TestStdin::of(input).0
            }
        }

        /// Standard input that is the terminal, `input`.
        fn terminal(input: File) -> TestStdin {
            TestStdin {
                tty: true,
                ..TestStdin::of(input).0
            }
        }

        /// Growth told at most once per `every`, besides the first and the
        /// end.
        fn told_every(mut self, every: Duration) -> TestStdin {
            self.told_every = Some(every);
            self
        }

        /// A read fails for `reason` where the input ends.
        fn failing_at_end(mut self, reason: &'static str) -> TestStdin {
            self.fails_at_end = Some(reason);
            self
        }

        /// The runtime's events its spooler tells.
        fn events(&self) -> &run::Events {
            match &self.tells {
                Tells::Loop(events) => events,
                Tells::Test(_) => panic!("told to the test"),
            }
        }

        /// Whether it was read.
        fn read(&self) -> bool {
            self.input.borrow().is_none()
        }

        /// What reading `input` gives: its bytes, then a failed read when
        /// told to fail at its end.
        fn source(
            &self,
            input: Box<dyn Read + Send>,
        ) -> Box<dyn Read + Send> {
            match self.fails_at_end {
                Some(reason) => Box::new(input.chain(Fails(reason))),
                None => Box::new(input),
            }
        }
    }

    /// A read that fails for its reason.
    struct Fails(&'static str);

    impl Read for Fails {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other(self.0))
        }
    }

    impl StdinSource for TestStdin {
        fn is_tty(&self) -> bool {
            self.tty
        }
        fn is_pipe_at(&self, path: &Path) -> bool {
            platform::is_same_pipe(path, &self.held)
        }
        fn open(&self) -> io::Result<File> {
            Ok(self.input.borrow_mut().take().expect("read once"))
        }
        fn spool(
            &self,
            spool: Spool,
            input: Box<dyn Read + Send>,
            file: usize,
        ) -> io::Result<Arc<SpoolStore>> {
            let source = self.source(input);
            let spool = match self.told_every {
                Some(every) => spool.report_every(every),
                None => spool,
            };
            match &self.tells {
                Tells::Test(reports) => {
                    let (reports, id) = (reports.clone(), spool.id());
                    spool.start(source, move |report| {
                        let _ = reports.send((
                            file,
                            run::stream_event(file, id, report),
                        ));
                    })
                }
                Tells::Loop(events) => {
                    let reports = events.stream_reports(file, spool.id());
                    spool.start(source, reports)
                }
            }
        }
        fn reader(&self) -> Box<dyn Read + '_> {
            self.source(Box::new(self.open().expect("standard input opens")))
        }
        fn watched(&self) -> Option<File> {
            self.held.try_clone().ok()
        }
    }

    /// The read end of a pipe whose writer wrote `bytes` and closed it.
    #[cfg(unix)]
    fn pipe_of(bytes: &[u8]) -> File {
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(bytes).unwrap();
        File::from(std::os::fd::OwnedFd::from(reader))
    }

    /// The names of the inputs that opened and what the status line says
    /// about the others; the exit code when nothing opened.
    type Outcome = Result<(Vec<String>, Vec<String>), u8>;

    /// `open_files` to show `paths` with standard input `stdin`.
    fn open_to_show(
        paths: &[PathBuf],
        stdin: &dyn StdinSource,
        err: &mut Vec<u8>,
    ) -> ControlFlow<u8, Inputs> {
        let highlighting = Highlighting::default();
        open_files(wanted(paths, stdin), err, |input, at| {
            to_show(input, at, &highlighting, stdin, None)
        })
    }

    /// `open_files` on `paths` with standard input `stdin`: how it went,
    /// and what it said on stderr.
    fn open_with(
        paths: &[PathBuf],
        stdin: &dyn StdinSource,
    ) -> (Outcome, String) {
        let mut err = Vec::new();
        let flow = open_to_show(paths, stdin, &mut err);
        let opened = match flow {
            Continue(inputs) => Ok((
                inputs.files.iter().map(Opened::name).collect(),
                inputs.skipped,
            )),
            Break(code) => Err(code),
        };
        (opened, String::from_utf8(err).unwrap())
    }

    #[cfg(unix)]
    #[test]
    fn which_inputs_the_command_line_and_standard_input_give() {
        let dir = Dir::new("stdin-inputs");
        let a = dir.file("a.txt", b"a\n");
        let name = a.display().to_string();
        let dash = || PathBuf::from("-");
        let terminal = "-: standard input is a terminal";
        let again = "-: standard input is already open";
        let ok = |names: &[&str], skipped: &[&str]| {
            let names = names.iter().map(|n| (*n).to_owned()).collect();
            Ok((names, skipped.iter().map(|s| (*s).to_owned()).collect()))
        };
        // (paths, standard input a terminal, what opens and what is
        // skipped (or the exit code), stderr, whether standard input is read)
        let rows = [
            (vec![], false, ok(&["stdin"], &[]), String::new(), true),
            (
                vec![],
                true,
                Err(1),
                "few: missing filename (\"few --help\" for help)\n"
                    .to_owned(),
                false,
            ),
            (
                vec![dash(), a.clone(), dash()],
                false,
                ok(&["stdin", &name], &[again]),
                format!("few: {again}\n"),
                true,
            ),
            (
                vec![a.clone(), dash()],
                true,
                ok(&[&name], &[terminal]),
                format!("few: {terminal}\n"),
                false,
            ),
            // With files named and no `-`, standard input is left alone.
            (
                vec![a.clone()],
                false,
                ok(&[&name], &[]),
                String::new(),
                false,
            ),
        ];
        for (paths, tty, want, said, read) in rows {
            let input = pipe_of(b"piped\n");
            let stdin = if tty {
                TestStdin::terminal(input)
            } else {
                TestStdin::of(input).0
            };
            let (got, err) = open_with(&paths, &stdin);
            let ctx = format!("{paths:?}, a terminal: {tty}");
            assert_eq!(got, want, "{ctx}");
            assert_eq!(err, said, "{ctx}");
            assert_eq!(stdin.read(), read, "{ctx}");
        }
    }

    /// Makes a named pipe at `path`.
    #[cfg(unix)]
    fn mkfifo(path: &Path) {
        let made = std::process::Command::new("mkfifo").arg(path).status();
        assert!(made.unwrap().success(), "mkfifo {}", path.display());
    }

    // ---- paths that are not regular files ----

    /// Hands what the spooler reports to `app`, as the runtime would, until
    /// `until` holds of the app and the frame it draws after a report.
    #[cfg(unix)]
    fn shown_after_reports(
        app: &mut App,
        reports: &std::sync::mpsc::Receiver<(usize, AppEvent)>,
        until: impl Fn(&App, &Frame) -> bool,
    ) -> Frame {
        loop {
            let (_, report) = reports
                .recv_timeout(Duration::from_secs(10))
                .expect("the spooler tells");
            app.handle(report, &mut Vec::new());
            let mut f = Frame::new(40, 5);
            app.compose(&mut f);
            if until(app, &f) {
                return f;
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn pipes_on_the_command_line_are_read_as_they_arrive_devices_refused() {
        use std::os::fd::AsRawFd;
        let dir = Dir::new("not-regular");
        let good = dir.file("good.txt", b"good\n");
        // A pipe given by its path, as `<(…)` gives `/dev/fd/N`.
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"piped\n").unwrap();
        drop(writer);
        let by_fd = PathBuf::from(format!("/dev/fd/{}", reader.as_raw_fd()));
        let socket = dir.0.join("socket");
        let _listening =
            std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let zero = PathBuf::from("/dev/zero");
        // Standard input is left alone: no `-` names it.
        let (stdin, reports) = TestStdin::of(pipe_of(b"standard input\n"));
        let paths =
            [by_fd.clone(), zero.clone(), socket.clone(), good.clone()];
        let mut err = Vec::new();
        let Continue(inputs) = open_to_show(&paths, &stdin, &mut err) else {
            panic!("the pipe and the file open")
        };
        let refused = [
            format!("{}: not a regular file", zero.display()),
            format!("{}: not a regular file", socket.display()),
        ];
        let said: String =
            refused.iter().map(|r| format!("few: {r}\n")).collect();
        assert_eq!(String::from_utf8(err).unwrap(), said);
        assert_eq!(inputs.skipped, refused, "for the status line too");
        let names: Vec<String> =
            inputs.files.iter().map(Opened::name).collect();
        assert_eq!(
            names,
            [by_fd.display().to_string(), good.display().to_string()]
        );
        assert!(!stdin.read());
        // The pipe is kept as it arrives, told as the first input.
        let mut app =
            App::new(views(inputs.files), Options::default(), (40, 5));
        let f = shown_after_reports(&mut app, &reports, |_, f| {
            crate::ui::test_support::row_text(f, 4).contains("100%")
        });
        assert_eq!(
            crate::ui::test_support::row_text(&f, 0).trim_end(),
            "piped"
        );
    }

    // ---- cat mode ----

    /// A writer whose every write fails with `kind`.
    struct Failing(io::ErrorKind);

    impl io::Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(self.0.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The files at `paths`, opened to be copied.
    fn to_be_copied(paths: &[PathBuf]) -> Vec<Bytes<'static>> {
        match open_files(files_only(paths), &mut Vec::new(), |input, _| {
            to_copy(input, None)
        }) {
            Continue(inputs) => inputs.files,
            Break(code) => panic!("nothing opened ({code})"),
        }
    }

    #[test]
    fn cat_reports_other_write_errors_and_exits_1() {
        let dir = Dir::new("enospc");
        let a = dir.file("a", b"one\n");
        let files = to_be_copied(std::slice::from_ref(&a));
        let mut err = Vec::new();
        let full = io::ErrorKind::StorageFull;
        assert_eq!(cat(files, &mut Failing(full), &mut err, None), 1);
        let err = String::from_utf8(err).unwrap();
        let reason = io::Error::from(full).to_string();
        assert_eq!(err, format!("few: can't write: {reason}\n"));
    }

    #[cfg(unix)]
    #[test]
    fn cat_mode_copies_standard_input_in_its_place_or_says_why_not() {
        let dir = Dir::new("cat-stdin");
        let a = dir.file("a", b"a\n");
        let b = dir.file("b", b"b\n");
        let dash = || PathBuf::from("-");
        /// What standard input is: a pipe bringing `x\n`, the same failing
        /// after it, or the terminal.
        enum Is {
            Piped,
            Failing,
            Terminal,
        }
        // (paths, standard input, stdout, stderr, exit code)
        let rows = [
            // Read once.
            (
                vec![a.clone(), dash(), dash(), b.clone()],
                Is::Piped,
                "a\nx\nb\n",
                "few: -: standard input is already open\n",
                0,
            ),
            // What came before the failure is copied, then the rest.
            (
                vec![a.clone(), dash(), b.clone()],
                Is::Failing,
                "a\nx\nb\n",
                "few: stdin: disk gone\n",
                1,
            ),
            (
                vec![],
                Is::Terminal,
                "",
                "few: missing filename (\"few --help\" for help)\n",
                1,
            ),
            (
                vec![dash()],
                Is::Terminal,
                "",
                "few: -: standard input is a terminal\n",
                1,
            ),
        ];
        for (paths, is, want_out, want_err, want_code) in rows {
            let input = pipe_of(b"x\n");
            let stdin = match is {
                Is::Piped => TestStdin::of(input).0,
                Is::Failing => {
                    TestStdin::of(input).0.failing_at_end("disk gone")
                }
                Is::Terminal => TestStdin::terminal(input),
            };
            let opts = Options {
                files: paths.clone(),
                ..Options::default()
            };
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = cat_mode(&opts, &stdin, None, &mut out, &mut err);
            let said = (
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap(),
                code,
            );
            let want = (want_out.to_owned(), want_err.to_owned(), want_code);
            assert_eq!(said, want, "{paths:?}");
        }
    }

    // ---- -F ----

    /// Standard input `stdin`, opened alone to be shown.
    fn stdin_alone(stdin: &TestStdin) -> Vec<Opened> {
        match open_to_show(&[], stdin, &mut Vec::new()) {
            Continue(inputs) => inputs.files,
            Break(code) => panic!("nothing opened ({code})"),
        }
    }

    /// What `-F` comes to for `files` (standard input `stdin` among them) in
    /// a window of 80×10 cells: 9 rows of text.
    fn decide(files: &mut [Opened], stdin: &TestStdin) -> OneScreen {
        one_screen(
            files,
            &|| (80, 10),
            &Options::default(),
            stdin.events(),
            None,
        )
    }

    /// One buffer several writers write into, in order (standard output and
    /// standard error on one terminal).
    #[derive(Clone, Default)]
    struct Shared(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

    impl Shared {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).unwrap()
        }
    }

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Standard input that brings `first`, and then, once `-F` has measured
    /// what the first report brought (it asks the window's size then), the
    /// rest and its end; growth after the first report is told only with
    /// the end. What `-F` comes to on it in a window of `window`, writing
    /// into `echo` when given, and the input.
    #[cfg(unix)]
    fn arriving_in_two(
        first: &[u8],
        rest: &[u8],
        window: (u16, u16),
        echo: Option<&mut Echo<'_>>,
    ) -> (OneScreen, Vec<Opened>, TestStdin) {
        let (reader, mut writer) = io::pipe().unwrap();
        let input = File::from(std::os::fd::OwnedFd::from(reader));
        let stdin = TestStdin::for_the_loop(input)
            .told_every(Duration::from_secs(3600));
        writer.write_all(first).unwrap();
        let mut files = stdin_alone(&stdin);
        let writer = std::cell::RefCell::new(Some(writer));
        let size = || {
            if let Some(mut writer) = writer.borrow_mut().take() {
                writer.write_all(rest).unwrap();
            }
            window
        };
        let decided = one_screen(
            &mut files,
            &size,
            &Options::default(),
            stdin.events(),
            echo,
        );
        (decided, files, stdin)
    }

    /// What a terminal of `w`×`h` cells shows once `bytes` are written to
    /// it.
    fn screen_of(bytes: &[u8], (w, h): (u16, u16)) -> vt100::Screen {
        let side = |n| std::num::NonZeroU16::new(n).unwrap();
        let mut vt = vt100::Parser::new(side(h), side(w), 0);
        vt.process(bytes);
        vt.screen().clone()
    }

    // ---- tables ----

    /// `bytes` as a table read from a file called `t.csv`, as `settings`
    /// say.
    fn table_with(
        bytes: &[u8],
        settings: few_fmt_csv::CsvSettings,
    ) -> Arc<dyn Document> {
        Arc::new(
            few_fmt_csv::CsvDocument::open(
                Arc::new(MemStore::new(bytes.to_vec())),
                Path::new("t.csv"),
                few_fmt_csv::NameHint::Csv,
                settings,
            )
            .unwrap(),
        )
    }

    /// `bytes` as a table read from a file called `t.csv`.
    fn table(bytes: &[u8]) -> Arc<dyn Document> {
        table_with(bytes, few_fmt_csv::CsvSettings::default())
    }

    /// The table `id,word,qty` of records 1 to `n`: `N,wN,N×10`.
    fn words(n: usize) -> Vec<u8> {
        let mut text = String::from("id,word,qty\n");
        for i in 1..=n {
            text.push_str(&format!("{i},w{i},{}\n", i * 10));
        }
        text.into_bytes()
    }

    /// The first `n` rows of `s`, trailing blanks cut.
    fn screen_rows(s: &vt100::Screen, n: u16) -> Vec<String> {
        let w = s.size().1.get();
        (0..n)
            .map(|y| s.contents_between(y, 0, y, w).trim_end().to_owned())
            .collect()
    }

    /// A table `id,region,qty` of `n` records whose region is 90 letters:
    /// 80 columns wrap each of its lines into two rows, where few shows
    /// each record on one, its region cut.
    fn long_lined(n: usize) -> String {
        let mut text = String::from("id,region,qty\n");
        for i in 1..=n {
            text.push_str(&format!(
                "{i},{},{}\n",
                "north".repeat(18),
                i * 10
            ));
        }
        text
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// -F measures a table as few shows it at first, and prints what
        /// that shows, in windows where few pins the header (two rows
        /// show below it and its rule): exactly when that is every row and
        /// every column, the rule row few leaves blank under the last row
        /// aside.
        #[test]
        fn f_prints_a_table_exactly_when_and_as_few_shows_all_of_it(
            // Each column's name starts with a letter of its own, so the
            // first row tells which column it starts with.
            header in ("[a-z]{0,7}", "[a-z]{0,7}", "[a-z]{0,7}")
                .prop_map(|(a, b, c)| {
                    [format!("x{a}"), format!("y{b}"), format!("z{c}")]
                }),
            records in proptest::collection::vec(
                proptest::collection::vec(
                    prop_oneof![
                        "[a-z]{1,4}",
                        "[0-9]{1,6}",
                        "[a-z]{5,40}",
                        "[a-z]{1,6}\n[a-z]{1,6}",
                        "[a-z]{1,3}\n[a-z]{1,3}\n[a-z]{1,3}",
                    ],
                    3,
                ),
                0..14,
            ),
            w in 8u16..100,
            h in 5u16..26,
            status_line in any::<bool>(),
            keys_line in any::<bool>(),
        ) {
            let quoted = |cell: &String| {
                if cell.contains('\n') {
                    format!("\"{cell}\"")
                } else {
                    cell.clone()
                }
            };
            let mut text = header.join(",");
            text.push('\n');
            for record in &records {
                text.push_str(
                    &record.iter().map(quoted).collect::<Vec<_>>().join(","),
                );
                text.push('\n');
            }
            let opts = Options {
                status_line,
                keys_line: Some(keys_line),
                ..Options::default()
            };
            // The pager's first frame, of the table read on its own, then a
            // frame after each of `keys`.
            let showing = |keys: &str| {
                let mut app = App::new(
                    vec![FileView::new(
                        "t.csv".into(),
                        table(text.as_bytes()),
                    )],
                    Options {
                        animation: false,
                        ..opts.clone()
                    },
                    (w, h),
                );
                let mut frame = Frame::new(w, h);
                app.compose(&mut frame);
                for c in keys.chars() {
                    let key =
                        few_term::Input::Key(few_term::KeyEvent::char(c));
                    app.handle(
                        crate::app::AppEvent::Input(key),
                        &mut Vec::new(),
                    );
                    app.compose(&mut frame);
                }
                (app, frame)
            };
            // The rows of the table the last frame showed below the header.
            let shown_rows = |app: &mut App| {
                let quit =
                    few_term::Input::Key(few_term::KeyEvent::char('q'));
                app.handle(
                    crate::app::AppEvent::Input(quit),
                    &mut Vec::new(),
                );
                app.quit_outcome().expect("quit").shown
            };
            let (mut first, frame) = showing("");
            let whole =
                first.take_progress() == Some(crate::app::Progress::Clear);
            let at_top = shown_rows(&mut first);
            // Every row shows: the whole of it is on the screen, or all of it
            // but the rule row left blank under its last row, which the end
            // then brings in alone (and which is no row it shows of the
            // table).
            let (mut ended, end_frame) = showing("G");
            let at_end = shown_rows(&mut ended);
            let last_text_row = text_rows(h, Bottom::with(h, &opts)) - 1;
            let all_but_the_blank_rule = !at_top.is_empty()
                && at_end[..] == at_top[1..]
                && at_end.last().is_some_and(|r| {
                    r.goes_on_after == Some(text.len() as u64)
                })
                && crate::ui::test_support::row_text(
                    &end_frame,
                    last_text_row,
                )
                .trim()
                .is_empty();
            let all_rows = whole || all_but_the_blank_rule;
            // Every column shows: a step right, a column, moves nothing.
            let (_, stepped) = showing("l");
            let first_row =
                |f: &Frame| crate::ui::test_support::row_text(f, 0);
            let all_columns = first_row(&stepped) == first_row(&frame);
            let all_shown = all_rows && all_columns;
            let only = Opened {
                from: in_memory_file("t.csv"),
                doc: table(text.as_bytes()),
                made_from: None,
                run: None,
                given: None,
                article: None,
            };
            let fit = fits(&*only.doc, (w, h), &opts);
            prop_assert_eq!(fit, all_shown);
            if fit {
                let mut out = Vec::new();
                let here = ThisMachine::default();
                print_fitting(
                    &only,
                    (w, h),
                    None,
                    &opts,
                    &here,
                    &mut out,
                    &mut Vec::new(),
                );
                let s = screen_of(&out, (w, h + 1));
                let text_rows = text_rows(h, Bottom::with(h, &opts));
                let printed = screen_rows(&s, text_rows);
                let shown: Vec<String> = (0..text_rows)
                    .map(|y| {
                        crate::ui::test_support::row_text(&frame, y)
                            .trim_end()
                            .to_owned()
                    })
                    .collect();
                // Nothing past what it shows, no empty row after its last.
                let rows = printed
                    .iter()
                    .rposition(|row| !row.is_empty())
                    .map_or(0, |at| at + 1);
                prop_assert_eq!(usize::from(s.cursor_position().0), rows);
                prop_assert_eq!(printed, shown);
            }
        }
    }

    // ---- a styler's panic ----

    #[cfg(unix)]
    #[test]
    fn f_copies_a_piped_table_that_stopped_early_only_when_its_text_fits() {
        // Short: its bytes, as cat mode copies them, then why it stopped.
        let short = String::from_utf8(words(3)).unwrap();
        let stdin = TestStdin::for_the_loop(pipe_of(short.as_bytes()))
            .failing_at_end("disk gone");
        let mut files = stdin_alone(&stdin);
        let OneScreen::Print {
            size,
            stopped,
            printed: false,
        } = decide(&mut files, &stdin)
        else {
            panic!("it fits")
        };
        assert!(files[0].is_table());
        let shared = Shared::default();
        let (mut out, mut err) = (shared.clone(), shared.clone());
        let opts = Options::default();
        let here = ThisMachine::default();
        let code = print_fitting(
            &files[0], size, stopped, &opts, &here, &mut out, &mut err,
        );
        assert_eq!(code, 1);
        assert_eq!(shared.text(), format!("{short}few: stdin: disk gone\n"));
        // A record that comes with the stop widens the three columns to 32
        // cells each (40% of 80): drawn, they would go on past the window.
        // It can't be drawn, as it stopped, and its bytes take 5 rows of
        // text: they are copied.
        let first = "id,word,note\n1,w1,n1\n2,w2,n2\n";
        let cell = "x".repeat(32);
        let rest = format!("{cell},{cell},{cell}\n");
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(first.as_bytes()).unwrap();
        // Growth past the first read is told only with the end.
        let stdin = TestStdin::for_the_loop(File::from(
            std::os::fd::OwnedFd::from(reader),
        ))
        .told_every(Duration::from_secs(3600))
        .failing_at_end("disk gone");
        let mut files = stdin_alone(&stdin);
        let writer = std::cell::RefCell::new(Some(writer));
        let size = || {
            if let Some(mut writer) = writer.borrow_mut().take() {
                writer.write_all(rest.as_bytes()).unwrap();
            }
            (80, 10)
        };
        let OneScreen::Print {
            size,
            stopped,
            printed: false,
        } = one_screen(&mut files, &size, &opts, stdin.events(), None)
        else {
            panic!("its bytes fit")
        };
        let shared = Shared::default();
        let (mut out, mut err) = (shared.clone(), shared.clone());
        let code = print_fitting(
            &files[0], size, stopped, &opts, &here, &mut out, &mut err,
        );
        assert_eq!(code, 1);
        assert_eq!(
            shared.text(),
            format!("{first}{rest}few: stdin: disk gone\n")
        );
        // 11 rows of text, though 7 as a table: its bytes would not fit, so
        // it is paged, and the pager hears why it stopped.
        let long = long_lined(5);
        let stdin = TestStdin::for_the_loop(pipe_of(long.as_bytes()))
            .failing_at_end("disk gone");
        let mut files = stdin_alone(&stdin);
        assert!(matches!(decide(&mut files, &stdin), OneScreen::Page));
        assert!(files[0].is_table());
        let told = stdin.events().told();
        let [run::Event::App(AppEvent::StreamEnded { file: 0, error, .. })] =
            told.as_slice()
        else {
            panic!("{told:?}");
        };
        assert_eq!(error.as_deref(), Some("disk gone"));
    }

    // ---- the terminal ----

    #[test]
    fn the_editor_in_the_environment_chooses_how_links_to_lines_look() {
        const SSH: (&str, &str) = ("SSH_CONNECTION", "1.2.3.4 1 5.6.7.8 22");
        const CODE: &str = "vscode://file/w/a.rs:3:4";
        // (the variables set, this machine's name, the link written).
        type Row<'a> =
            (&'a [(&'a str, &'a str)], Option<&'a str>, Option<&'a str>);
        let rows: [Row; 14] = [
            (&[("EDITOR", "code")], Some("box"), Some(CODE)),
            (&[("EDITOR", "code --wait")], Some("box"), Some(CODE)),
            (
                &[("EDITOR", "/usr/local/bin/code")],
                Some("box"),
                Some(CODE),
            ),
            (&[("EDITOR", "FOO=1 code")], Some("box"), Some(CODE)),
            (
                &[("VISUAL", "zed"), ("EDITOR", "code")],
                Some("box"),
                Some("zed://file/w/a.rs:3:4"),
            ),
            (
                &[("VISUAL", " "), ("EDITOR", "mate")],
                Some("box"),
                Some("txmt://open?url=file:///w/a.rs&line=3&column=4"),
            ),
            (&[("EDITOR", "vim")], Some("box"), None),
            (&[], Some("box"), None),
            (&[("EDITOR", "$HOME/bin/code")], Some("box"), None),
            (&[("EDITOR", "~/bin/code")], Some("box"), None),
            (
                &[("EDITOR", "code"), SSH],
                Some("box"),
                Some("vscode://vscode-remote/ssh-remote+box/w/a.rs:3:4"),
            ),
            (&[("EDITOR", "code"), ("SSH_TTY", "/dev/pts/1")], None, None),
            (&[("EDITOR", "zed"), SSH], Some("box"), None),
            (&[("EDITOR", "code"), SSH], None, None),
        ];
        for (vars, host, want) in rows {
            let env = |k: &str| {
                vars.iter()
                    .find(|(key, _)| *key == k)
                    .map(|(_, v)| (*v).to_owned())
            };
            let written = editor_links(&env, host).map(|links| {
                let mut out = String::new();
                links.write(&mut out, "/w/a.rs", 3, Some(4));
                out
            });
            assert_eq!(written.as_deref(), want, "{vars:?} {host:?}");
        }
    }

    #[test]
    fn how_images_are_drawn_from_the_option_and_the_environment() {
        use crate::app::Graphics::{Ask, Known};
        use few_graphics::Protocol::{self, Kitty};
        use few_opts::Images::{self, Auto, Off, Sixel};
        const ITERM2: Option<Protocol> = Some(Protocol::Iterm2);
        const SIXEL: Option<Protocol> = Some(Protocol::Sixel);
        const ITERM: (&str, &str) = ("TERM_PROGRAM", "iTerm.app");
        // (--images, the variables set, how images are drawn).
        let rows: [(Images, &[(&str, &str)], _); 16] = [
            // A terminal's name decides nothing: every terminal is asked,
            // and its answers decide.
            (Auto, &[("TERM", "xterm-kitty")], Ask),
            (Auto, &[("TERM", "xterm-ghostty")], Ask),
            (Auto, &[("KITTY_WINDOW_ID", "1")], Ask),
            (
                Auto,
                &[("TERM_PROGRAM", "rex"), ("TERM", "xterm-256color")],
                Ask,
            ),
            (Auto, &[("TERM", "foot")], Ask),
            (Auto, &[ITERM, ("TERM_PROGRAM_VERSION", "3.10.0")], Ask),
            (Auto, &[("TERM_PROGRAM", "WezTerm")], Ask),
            (Auto, &[], Ask),
            // Inside tmux it is asked through tmux. zellij answers for
            // itself (sixel when the terminal it runs in has it). Nested,
            // which of them answers is not known: neither is asked.
            (Auto, &[("TMUX", "/tmp/t,1,0")], Ask),
            (Auto, &[("ZELLIJ", "0")], Ask),
            (
                Auto,
                &[("TMUX", "/tmp/t,1,0"), ("ZELLIJ", "0")],
                Known(None),
            ),
            // Told, few does as it is told, wherever it runs.
            (Images::Kitty, &[], Known(Some(Kitty))),
            (Images::Kitty, &[("TMUX", "/tmp/t,1,0")], Known(Some(Kitty))),
            (Off, &[("TERM_PROGRAM", "ghostty")], Known(None)),
            (Images::Iterm2, &[("TERM", "foot")], Known(ITERM2)),
            (Sixel, &[("TERM_PROGRAM", "ghostty")], Known(SIXEL)),
        ];
        for (images, vars, want) in rows {
            let env = |k: &str| {
                vars.iter()
                    .find(|(key, _)| *key == k)
                    .map(|(_, v)| (*v).to_owned())
            };
            assert_eq!(
                graphics_for(images, &env),
                want,
                "{images:?} {vars:?}"
            );
        }
    }

    /// A PDF of one page, 300×100 pt, saying a few words.
    fn small_pdf() -> Vec<u8> {
        few_fmt_pdf::test_support::PdfBuilder::new()
            .page(300.0, 100.0)
            .text(20.0, 50.0, 10.0, "a few words")
            .build()
    }

    // ---- pages ----

    /// The options `args` give, with one bottom row.
    fn opts_of(args: &[&str]) -> Options {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        Options {
            keys_line: Some(false),
            ..Options::parse(None, None, &args).unwrap()
        }
    }

    /// What `-F` with `args` prints of the file at `path` in a window of
    /// `size`, as the screen's rows (trailing blanks cut), or `None` when it
    /// is paged.
    fn printed_by_f(
        path: &Path,
        args: &[&str],
        size: (u16, u16),
    ) -> Option<Vec<String>> {
        let highlighting = Highlighting::of(&opts_of(args));
        let paths = [path.to_owned()];
        let opened =
            open_files(files_only(&paths), &mut Vec::new(), |input, at| {
                to_show(input, at, &highlighting, &NoStreams, None)
            });
        let Continue(Inputs { files, .. }) = opened else {
            panic!("{} didn't open", path.display());
        };
        printed_from(files, args, size)
    }

    /// [`printed_by_f`] of `files`, opened.
    fn printed_from(
        mut files: Vec<Opened>,
        args: &[&str],
        size: (u16, u16),
    ) -> Option<Vec<String>> {
        let opts = opts_of(args);
        let events = run::Events::new();
        let OneScreen::Print { size, stopped, .. } =
            one_screen(&mut files, &|| size, &opts, &events, None)
        else {
            return None;
        };
        let here = ThisMachine::default();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = print_fitting(
            &files[0], size, stopped, &opts, &here, &mut out, &mut err,
        );
        assert_eq!((code, String::from_utf8_lossy(&err)), (0, "".into()));
        let screen = screen_of(&out, size);
        let rows =
            (0..size.1).map(|y| screen.contents_between(y, 0, y, size.0));
        Some(rows.map(|row| row.trim_end().to_owned()).collect())
    }

    #[test]
    fn f_prints_a_page_that_fits_as_drawn_and_with_article_its_article() {
        let dir = Dir::new("f-page");
        let page = dir.file(
            "notes.html",
            b"<!doctype html><title>Notes</title><h1>Notes</h1>\
              <p>A short page, its words wrapped between words as few \
              wraps them.</p>\
              <table><tr><th>Name<th>Size<tr><td>one<td>1</table>",
        );
        let rows = printed_by_f(&page, &[], (40, 24)).expect("it fits");
        assert_eq!(
            rows[..11],
            [
                "# Notes",
                "═══════",
                "",
                "A short page, its words wrapped between",
                "words as few wraps them.",
                "",
                "┌──────┬──────┐",
                "│ Name │ Size │",
                "╞══════╪══════╡",
                "│ one  │    1 │",
                "└──────┴──────┘",
            ]
        );
        // A markdown file prints its preview, and its source where the
        // setting says so.
        let written = "# Notes\n\nA *short* file.\n\n| Name | Size |\n\
                       |---|--:|\n| one | 1 |\n";
        let notes = dir.file("notes.md", written.as_bytes());
        let rows = printed_by_f(&notes, &[], (40, 24)).expect("it fits");
        assert_eq!(
            rows[..10],
            [
                "# Notes",
                "═══════",
                "",
                "A short file.",
                "",
                "┌──────┬──────┐",
                "│ Name │ Size │",
                "╞══════╪══════╡",
                "│ one  │    1 │",
                "└──────┴──────┘",
            ]
        );
        let rows =
            printed_by_f(&notes, &["--markdown-opens=source"], (40, 24))
                .expect("it fits");
        assert_eq!(rows[..7], *written.lines().collect::<Vec<_>>());
        // A table wider than the window, however few its rows: paged, as a
        // wide CSV table is, never printed cut off.
        let cells: String =
            (0..8).map(|n| format!("<td>longwordnumber{n}")).collect();
        let wide = dir.file(
            "wide.html",
            format!(
                "<!doctype html><p>A wide \
                 table:</p><table><tr>{cells}<tr>{cells}</table>"
            )
            .as_bytes(),
        );
        assert_eq!(
            printed_by_f(&wide, &[], (60, 20)),
            None,
            "the wide table pages"
        );
        // With --article: a page's article alone, which fits where the page
        // does not; a page with none, whole.
        let news = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-html/tests/fixtures/news.html");
        assert_eq!(
            printed_by_f(&news, &[], (100, 22)),
            None,
            "the page pages"
        );
        let article = printed_by_f(&news, &["--article"], (100, 22))
            .expect("its article fits");
        assert_eq!(article[0], "# Harbour bridge reopens after repairs");
        assert!(
            !article.iter().any(|row| row.contains("Most read")),
            "{article:#?}"
        );
        // So for one redirected in: its article, found in what came.
        let stdin = TestStdin::of(File::open(&news).unwrap()).0;
        let Continue(redirected) = open_to_show(&[], &stdin, &mut Vec::new())
        else {
            panic!("standard input opened");
        };
        let article =
            printed_from(redirected.files, &["--article"], (100, 22));
        let article = article.expect("its article fits");
        assert_eq!(article[0], "# Harbour bridge reopens after repairs");
        let menu = dir.file(
            "menu.html",
            b"<!doctype html><nav><a href=a.html>One</a> <a \
              href=b.html>Two</a></nav>",
        );
        let whole =
            printed_by_f(&menu, &["--article"], (40, 24)).expect("it fits");
        assert_eq!(whole[0], "One Two");
        // A book is paged, never printed, however little it says: a MOBI so
        // small that its bytes as text fit the window too.
        let books = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-book/tests");
        let djvu = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-djvu/tests/fixtures/made.djvu");
        let tiny = books.join("fixtures/mobi/tiny.mobi");
        let as_text = printed_by_f(&tiny, &["--format", "text"], (200, 200));
        assert!(as_text.is_some(), "its bytes as text fit");
        for book in [
            books.join("fixtures/small3.epub"),
            books.join("fixtures/fb2/small.fb2"),
            tiny,
            djvu,
            books.join("fixtures/comic/small.cbz"),
        ] {
            assert_eq!(
                printed_by_f(&book, &[], (200, 200)),
                None,
                "{book:?} pages"
            );
        }
    }

    #[test]
    fn each_run_numbers_its_images_from_its_own_place() {
        // An image left on the screen by real -X keeps its ids: the next run
        // in the terminal must not reuse them. Runs differ by process id.
        let a = first_image_id(4321);
        let b = first_image_id(4322);
        assert_ne!(a, b);
        // Neighbouring runs start far apart, each with room for its tiles.
        assert!(a.abs_diff(b) > 1 << 16, "{a} {b}");
        proptest!(|(p in 0u32..1 << 23, q in 0u32..1 << 23)| {
            let (x, y) = (first_image_id(p), first_image_id(q));
            prop_assert!((1..=1 << 23).contains(&x));
            prop_assert_eq!(x == y, p == q);
        });
    }

    #[cfg(unix)]
    #[test]
    fn f_x_never_prints_a_book_whose_first_read_is_its_start_alone() {
        // A PDF's header line first, its first object later; an FB2's
        // declaration and the start of its root's name; an AZW3's first 40
        // bytes, short of its database's type; a DjVu's first byte, its magic
        // and length, and those and the first letter of its kind: nothing
        // printed, and paged once its end shows a book.
        let djvu = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../formats/few-fmt-djvu/tests/fixtures/made.djvu"),
        )
        .unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-book/tests/fixtures");
        let fb2 = std::fs::read(fixtures.join("fb2/small.fb2")).unwrap();
        let azw3 = std::fs::read(fixtures.join("mobi/small.azw3")).unwrap();
        let pdf = small_pdf();
        let header = pdf.iter().position(|&b| b == b'\n').unwrap() + 1;
        let root =
            String::from_utf8_lossy(&fb2).find("<FictionBook").unwrap()
                + "<Fiction".len();
        let djvus = [1, 12, 13].map(|first| (djvu.clone(), first));
        for (book, first) in [(pdf, header), (fb2, root), (azw3, 40)]
            .into_iter()
            .chain(djvus)
        {
            let mut out = Vec::new();
            let mut echo = Echo::new(&mut out, true);
            let (decided, files, _stdin) = arriving_in_two(
                &book[..first],
                &book[first..],
                (80, 10),
                Some(&mut echo),
            );
            assert!(matches!(decided, OneScreen::Page));
            assert!(files[0].is_picture());
            drop(echo);
            assert_eq!(out, b"", "nothing printed");
        }
    }

    #[cfg(unix)]
    #[test]
    fn f_prints_other_encodings_decoded_and_cat_mode_copies_their_bytes() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/encodings");
        let path = fixtures.join("ru-cp1251.txt");
        let bytes = fs::read(&path).unwrap();
        // `ru.txt`'s lines as few draws them: after a reset, each line's
        // text, a reset and a new line.
        let mut drawn = b"\x1b[0m".to_vec();
        for line in
            fs::read_to_string(fixtures.join("ru.txt")).unwrap().lines()
        {
            drawn.extend_from_slice(line.as_bytes());
            drawn.extend_from_slice(b"\x1b[0m\r\n");
        }
        let (opts, here) = (Options::default(), ThisMachine::default());
        let print = |only: &Opened, size, stopped| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = print_fitting(
                only, size, stopped, &opts, &here, &mut out, &mut err,
            );
            (code, out, String::from_utf8(err).unwrap())
        };

        // The file.
        let highlighting = Highlighting::of(&opts);
        let paths = [path.clone()];
        let opened =
            open_files(files_only(&paths), &mut Vec::new(), |input, at| {
                to_show(input, at, &highlighting, &NoStreams, None)
            });
        let Continue(Inputs { mut files, .. }) = opened else {
            panic!("it didn't open");
        };
        let events = run::Events::new();
        let OneScreen::Print { size, stopped, .. } =
            one_screen(&mut files, &|| (80, 40), &opts, &events, None)
        else {
            panic!("it fits");
        };
        assert_eq!(
            print(&files[0], size, stopped),
            (0, drawn.clone(), String::new())
        );

        // Its bytes piped, with -F -X: nothing printed as they come, then the
        // same.
        let mut echoed = Vec::new();
        let mut echo = Echo::new(&mut echoed, true);
        let half = bytes.len() / 2;
        let (decided, files, _stdin) = arriving_in_two(
            &bytes[..half],
            &bytes[half..],
            (80, 40),
            Some(&mut echo),
        );
        let OneScreen::Print {
            size,
            stopped,
            printed: false,
        } = decided
        else {
            panic!("it fits, and is drawn");
        };
        drop(echo);
        assert_eq!(echoed, b"", "nothing printed before its end");
        assert_eq!(
            print(&files[0], size, stopped),
            (0, drawn, String::new())
        );

        // Its bytes piped, stopping early: it can't be drawn, and its bytes
        // are copied as cat mode copies them, each Cyrillic letter a marker
        // of four cells. Measured so, they take more rows than the window
        // has: it is paged, and the pager hears why it stopped.
        let stdin = TestStdin::for_the_loop(pipe_of(&bytes))
            .failing_at_end("disk gone");
        let mut files = stdin_alone(&stdin);
        let decided =
            one_screen(&mut files, &|| (80, 40), &opts, stdin.events(), None);
        assert!(matches!(decided, OneScreen::Page), "its bytes don't fit");
        assert!(files[0].is_encoded());
        let told = stdin.events().told();
        let [run::Event::App(AppEvent::StreamEnded { error, .. })] =
            told.as_slice()
        else {
            panic!("{told:?}");
        };
        assert_eq!(error.as_deref(), Some("disk gone"));

        // Cat mode copies the bytes.
        let opts = Options {
            files: paths.to_vec(),
            ..Options::default()
        };
        let stdin = TestStdin::of(pipe_of(b"")).0;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(cat_mode(&opts, &stdin, None, &mut out, &mut err), 0);
        assert_eq!((out, err), (bytes, Vec::new()));
    }

    /// A PNG of four coloured quadrants, 64×32 px.
    fn quadrants_png() -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../formats/few-fmt-image/tests/fixtures/quadrants.png");
        fs::read(path).unwrap()
    }
}
