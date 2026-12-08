//! Files as few opens them from a path, and what each one is on disk now
//! (its size, modification time and identity), so a change is noticed; and
//! standard input, opened from its bytes as they arrive.

mod arriving;
mod opening;

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use few_doc::look::{DocLooks, DocLooksSource};
use few_doc::{Book, BookView, Document};
use few_fmt_book::{ComicFormat, EpubFormat, Fb2Format, MobiFormat};
use few_fmt_csv::{
    CsvFormat, CsvLooks, CsvSettings, HeaderSetting, Separator,
    SeparatorSetting,
};
use few_fmt_djvu::DjvuFormat;
use few_fmt_html::{
    HtmlFormat, HtmlSettings, MAX_ARTICLE_BYTES, MAX_PAGE_BYTES, article_of,
};
use few_fmt_image::ImageFormat;
use few_fmt_man::{ManFormat, ManLooks};
use few_fmt_md::{MAX_MARKDOWN_BYTES, MarkdownFormat};
use few_fmt_pdf::{PdfFormat, PdfOpens};
use few_fmt_syntax::{SyntaxAssets, SyntaxFormat};
use few_fmt_text::{AnsiFormat, TextFormat};
use few_format::{
    EncodingSetting, Format, Input, OpenCx, OpenError, PROBE_LEN, Probe,
    Registry, TextEncoding, stream_head,
};
use few_opts::{CsvHeader, CsvSeparator, MarkdownOpens, Options};
use few_stream::{ByteStore, SpoolStore, io_reason};
use few_unpack::Compression;
use ratatui_core::style::{Color, Style};

use crate::app::{
    Detected, FileView, Look, LookError, OpenView, Opening, Origin,
    OtherView, PictureOrigin, Stamp, Stream, StreamOrigin, Unopened, View,
    ViewNames,
};
use crate::ui::Role;
use arriving::{ArrivingPicture, AtTheEnd, PageSource, StdinPicture};
pub(crate) use opening::opening_together;
#[cfg(test)]
pub(crate) use opening::tests::{
    OpenGate, hold_openings, lower_pages_within, stop_holding_openings,
};
use opening::{DocumentOpening, OpeningDocument, OpeningPicture, Opens};

/// Whether and how files open highlighted: from `--format`, `-l`,
/// `--syntax-theme`, `-r` and the table settings.
#[derive(Clone, Debug)]
pub struct Highlighting {
    /// The syntax format; `None` shows every file as plain text.
    syntax: Option<SyntaxFormat>,
    /// Whether image files open as images, PDFs as their pages, and books as
    /// theirs; off when every file is shown as text.
    images: bool,
    /// Whether text other programs coloured, and man pages, show in their
    /// looks; off when their codes are to show (`-r`), every file as plain
    /// text, or every file as a language (`-l`, unless `--format ansi|man`
    /// says otherwise).
    colours: bool,
    /// How CSV and TSV files are read as tables; `None` when every file is
    /// shown as plain text, or as a language (`-l`, unless `--format csv`).
    tables: Option<CsvSettings>,
    /// How HTML pages and markdown files show as their preview, and books'
    /// parts; `None` when every file is shown as plain text, or as a language
    /// (`-l`, unless `--format html|markdown|epub|fb2`).
    html: Option<HtmlSettings>,
    /// Which view of a markdown file opens first (`--markdown-opens`).
    markdown_opens: MarkdownOpens,
    /// The format every file opens as, when one is named (`--format ansi`,
    /// `--format man`, `--format csv`, `--format pdf`, `--format html`,
    /// `--format markdown`, `--format epub`, `--format fb2`).
    forced: Option<&'static str>,
    /// What a man page's bold and underline look like (`LESS_TERMCAP_md`
    /// and `LESS_TERMCAP_us`).
    man_looks: ManLooks,
    /// What text is encoded in: told from its first bytes, or named
    /// (`--encoding`).
    encoding: EncodingSetting,
}

impl Highlighting {
    /// What `opts` ask for.
    #[must_use]
    pub fn of(opts: &Options) -> Highlighting {
        let named = |name: &str| {
            opts.format
                .as_deref()
                .is_some_and(|format| format.eq_ignore_ascii_case(name))
        };
        let plain = named(TextFormat.name());
        let forced = [
            ManFormat::NAME,
            AnsiFormat.name(),
            CsvFormat::NAME,
            PdfFormat::NAME,
            DjvuFormat::NAME,
            ComicFormat::NAME,
            HtmlFormat::NAME,
            MarkdownFormat::NAME,
            EpubFormat::NAME,
            Fb2Format::NAME,
            MobiFormat::NAME,
        ]
        .into_iter()
        .find(|&name| named(name));
        let tables = !plain
            && (opts.language.is_none() || forced == Some(CsvFormat::NAME));
        let pages = !plain
            && (opts.language.is_none()
                || forced == Some(HtmlFormat::NAME)
                || forced == Some(MarkdownFormat::NAME)
                || forced == Some(EpubFormat::NAME)
                || forced == Some(Fb2Format::NAME)
                || forced == Some(MobiFormat::NAME));
        let syntax = (!plain).then(|| {
            SyntaxFormat::new(
                opts.language.clone(),
                opts.syntax_theme.clone(),
            )
        });
        Highlighting {
            html: pages.then(|| html_settings(syntax.as_ref())),
            markdown_opens: opts.markdown_opens,
            syntax,
            images: !plain,
            colours: !plain
                && !opts.raw_control_chars
                && (opts.language.is_none() || forced.is_some()),
            tables: tables.then(|| table_settings(opts)),
            forced,
            man_looks: ManLooks::default(),
            encoding: opts
                .encoding
                .map_or(EncodingSetting::Auto, EncodingSetting::Named),
        }
    }

    /// Every file plain text: nothing loads the syntax assets or decodes
    /// images.
    #[must_use]
    pub fn plain() -> Highlighting {
        Highlighting {
            syntax: None,
            images: false,
            colours: false,
            tables: None,
            html: None,
            markdown_opens: MarkdownOpens::default(),
            forced: None,
            man_looks: ManLooks::default(),
            encoding: EncodingSetting::Auto,
        }
    }

    /// This highlighting, a markdown file opening as `opens` says.
    fn with_markdown_opens(self, opens: MarkdownOpens) -> Highlighting {
        Highlighting {
            markdown_opens: opens,
            ..self
        }
    }

    /// This highlighting, with a man page's bold and underline in `looks`.
    #[must_use]
    pub fn with_man_looks(self, looks: ManLooks) -> Highlighting {
        Highlighting {
            man_looks: looks,
            ..self
        }
    }

    /// Whether text other programs coloured shows in its colours (else its
    /// codes show, as `^[`).
    pub(crate) fn shows_colours(&self) -> bool {
        self.colours
    }

    /// This highlighting for a table's file shown as its text, the table
    /// split by `separator`: in the language the command line names (`-l`,
    /// the file a table by `--format csv`), else in the syntax for its
    /// separator, else plain; never as a table.
    fn table_text(&self, separator: Option<u8>) -> Highlighting {
        let named = self.syntax.as_ref().and_then(SyntaxFormat::language);
        match separator.and_then(separated_values) {
            _ if named.is_some() => Highlighting {
                tables: None,
                html: None,
                ..self.clone()
            },
            Some(language) => self.in_language(language),
            None => Highlighting {
                syntax: None,
                tables: None,
                html: None,
                ..self.clone()
            },
        }
    }

    /// This highlighting with every file shown as text in `language` (a
    /// picture's source as XML, a page's as HTML), in the same syntax theme:
    /// no picture, no table, no page, no looks of its own. Plain text stays
    /// plain text.
    fn in_language(&self, language: &str) -> Highlighting {
        Highlighting {
            syntax: (self.syntax.as_ref()).map(|syntax| {
                SyntaxFormat::new(Some(language.to_owned()), syntax.theme())
            }),
            images: false,
            colours: false,
            tables: None,
            html: None,
            markdown_opens: self.markdown_opens,
            forced: None,
            man_looks: self.man_looks,
            encoding: self.encoding,
        }
    }

    /// This highlighting for text in `told`, its format told again from its
    /// decoded start: no picture (pictures and PDFs are told by their own
    /// bytes, never decoded), and no table in an encoding whose characters
    /// hold the bytes of separators (UTF-16).
    fn in_encoding(&self, told: TextEncoding) -> Highlighting {
        Highlighting {
            images: false,
            tables: self.tables.filter(|_| told.reads_tables()),
            ..self.clone()
        }
    }

    /// Whether the encoding of text is told from its first bytes (not named).
    fn tells_encodings(&self) -> bool {
        self.encoding == EncodingSetting::Auto
    }

    /// Whether a look at more of an input's bytes could find it to be
    /// something other than plain text.
    fn looks_for_anything(&self) -> bool {
        self.syntax.is_some()
            || self.colours
            || self.images
            || self.tables.is_some()
            || self.html.is_some()
    }

    /// Whether a look at more of an input's bytes than its first line could
    /// find more than a language: a picture (its signature cut short), text
    /// that brings its own looks (colours or overstrikes after a plain
    /// start), or a table (too few of its rows come to tell).
    fn looks_past_the_first_line(&self) -> bool {
        self.colours || self.images || self.tables.is_some()
    }
}

/// How `opts` say tables are read; their cells' looks are the syntax
/// theme's, found when a table opens ([`table_looks`]).
fn table_settings(opts: &Options) -> CsvSettings {
    CsvSettings {
        separator: match opts.csv_separator {
            CsvSeparator::Auto => SeparatorSetting::Auto,
            // The options take no quote, line feed or carriage return, which
            // can't separate cells.
            CsvSeparator::Char(byte) => Separator::new(byte)
                .map_or(SeparatorSetting::Auto, SeparatorSetting::Given),
        },
        header: match opts.csv_header {
            CsvHeader::Auto => HeaderSetting::Auto,
            CsvHeader::Yes => HeaderSetting::Yes,
            CsvHeader::No => HeaderSetting::No,
        },
        looks: CsvLooks::default(),
    }
}

/// How a table's cells look by what they hold: numbers in the colour the
/// syntax theme `syntax` names gives numbers, dates, times and `true` and
/// `false` in its colour for constants, and missing values quiet. Without a
/// theme (or one that doesn't exist) only missing values look apart.
fn table_looks(syntax: Option<&SyntaxFormat>) -> CsvLooks {
    let theme = syntax.and_then(|syntax| {
        few_fmt_syntax::global()
            .get_or_init(SyntaxAssets::load)
            .syntax_theme(syntax.theme())
    });
    let colour = |scope| {
        let colour = theme?.colour_of(scope)?;
        Some(Style::new().fg(colour))
    };
    CsvLooks {
        number: colour("constant.numeric"),
        constant: colour("constant.language"),
        missing: Some(Role::Missing.style()),
    }
}

/// How HTML pages show: their code in the syntax theme `syntax` names (`ansi`
/// without one), in the looks [`doc_looks`] works out the first time a page
/// opens.
fn html_settings(syntax: Option<&SyntaxFormat>) -> HtmlSettings {
    HtmlSettings {
        theme: syntax.map_or_else(
            || "ansi".to_owned(),
            |syntax| syntax.theme().to_owned(),
        ),
        looks: doc_looks(syntax),
    }
}

/// How a structured document's view looks in the syntax theme `syntax`
/// names: headings in the colour it gives `markup.heading`, code in the
/// colour it gives `markup.raw` (themes colour its two kinds,
/// `markup.raw.inline` and `markup.raw.block`, the inline one taken first),
/// plain where it gives none or without a theme; links in few's link
/// look; heading marks, quote bars and rules dim. Worked out the first time
/// a format asks, on the thread that asks (loading the syntax assets), and
/// kept.
pub(crate) fn doc_looks(syntax: Option<&SyntaxFormat>) -> DocLooksSource {
    let theme = syntax.map(|syntax| syntax.theme().to_owned());
    let looks = OnceLock::new();
    Arc::new(move || {
        *looks.get_or_init(|| {
            let theme = theme.as_deref().and_then(|name| {
                few_fmt_syntax::global()
                    .get_or_init(SyntaxAssets::load)
                    .syntax_theme(name)
            });
            let colour = |scopes: &[&str]| {
                let theme = theme.as_ref();
                scopes
                    .iter()
                    .find_map(|scope| theme?.colour_of(scope))
                    .map_or_else(Style::new, |colour| Style::new().fg(colour))
            };
            DocLooks {
                heading: colour(&["markup.heading"]),
                code: colour(&["markup.raw.inline", "markup.raw.block"]),
                link: Role::Link.style(),
                dim: Role::Secondary.style(),
                // Note, tip, important, warning, caution: GitHub's hues, in
                // the terminal's own palette.
                callouts: [
                    Color::Blue,
                    Color::Green,
                    Color::Magenta,
                    Color::Yellow,
                    Color::Red,
                ]
                .map(|colour| Style::new().fg(colour)),
            }
        })
    })
}

/// PDFs as their pages, their text in the document look `highlighting`'s
/// syntax theme gives.
fn pdf_format(highlighting: &Highlighting) -> PdfFormat {
    PdfFormat::new(PdfOpens::Pages)
        .with_looks(doc_looks(highlighting.syntax.as_ref()))
}

/// DjVu files as their pages, their hidden text in the document look
/// `highlighting`'s syntax theme gives.
fn djvu_format(highlighting: &Highlighting) -> DjvuFormat {
    DjvuFormat::new().with_looks(doc_looks(highlighting.syntax.as_ref()))
}

/// How books' parts show in `highlighting`: in the document look its syntax
/// theme gives.
fn book_settings(highlighting: &Highlighting) -> HtmlSettings {
    (highlighting.html.clone())
        .unwrap_or_else(|| html_settings(highlighting.syntax.as_ref()))
}

/// EPUB books, their parts in the document look `highlighting`'s syntax theme
/// gives.
fn epub_format(highlighting: &Highlighting) -> EpubFormat {
    EpubFormat::new(book_settings(highlighting))
}

/// FB2 books, their parts in the document look `highlighting`'s syntax theme
/// gives.
fn fb2_format(highlighting: &Highlighting) -> Fb2Format {
    Fb2Format::new(book_settings(highlighting).looks)
}

/// MOBI and AZW3 books, their parts in the document look `highlighting`'s
/// syntax theme gives.
fn mobi_format(highlighting: &Highlighting) -> MobiFormat {
    MobiFormat::new(book_settings(highlighting))
}

/// What kind of book a file is: one of the formats few reads as books,
/// which open beside the viewer, show their parts as they are read and say
/// what they are by this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BookKind {
    /// A PDF: its pages drawn, or the text read from them.
    Pdf,
    /// A DjVu: its pages drawn, or the text of their hidden layer.
    Djvu,
    /// An EPUB: its text, from its cover, part after part.
    Epub,
    /// An FB2 (zipped or not): its text, from its cover, part after part.
    Fb2,
    /// A comic book or manga (CBZ, CB7, CBT): its pages, two at a time as the
    /// book is printed.
    Comic,
    /// A MOBI or an AZW3: its text, from its cover, part after part.
    Mobi,
}

impl BookKind {
    /// Whether `called` (what an opening or an arriving picture is called)
    /// names a book no editor shows, an EPUB, an FB2, a comic or a MOBI: one
    /// that can't be shown is said to be a book.
    pub(crate) fn no_editor_shows(called: &str) -> bool {
        [
            BookKind::Epub,
            BookKind::Fb2,
            BookKind::Comic,
            BookKind::Mobi,
        ]
        .iter()
        .any(|kind| kind.called() == called)
    }

    /// The kind of book format `name` opens, when it opens books.
    fn of(name: &str) -> Option<BookKind> {
        match name {
            PdfFormat::NAME => Some(BookKind::Pdf),
            DjvuFormat::NAME => Some(BookKind::Djvu),
            EpubFormat::NAME => Some(BookKind::Epub),
            Fb2Format::NAME => Some(BookKind::Fb2),
            ComicFormat::NAME => Some(BookKind::Comic),
            MobiFormat::NAME => Some(BookKind::Mobi),
            _ => None,
        }
    }

    /// What the status row, the info box and messages call it (`PDF`).
    pub(crate) fn called(self) -> &'static str {
        match self {
            BookKind::Pdf => "PDF",
            BookKind::Djvu => "DjVu",
            BookKind::Epub => "EPUB",
            BookKind::Fb2 => "FB2",
            BookKind::Comic => "comic",
            BookKind::Mobi => "MOBI",
        }
    }

    /// The name of the thread it opens on.
    pub(crate) fn thread(self) -> &'static str {
        match self {
            BookKind::Pdf => "few-pdf-open",
            BookKind::Djvu => "few-djvu-open",
            BookKind::Epub
            | BookKind::Fb2
            | BookKind::Comic
            | BookKind::Mobi => "few-book-open",
        }
    }

    /// The stack of the thread it opens on: what a PDF reads nests, and is
    /// read by recursion; a DjVu's directory, a book's package, contents and
    /// outline and a comic's archive are read without.
    pub(crate) fn stack(self) -> usize {
        match self {
            BookKind::Pdf => 16 << 20,
            BookKind::Djvu
            | BookKind::Epub
            | BookKind::Fb2
            | BookKind::Comic
            | BookKind::Mobi => 4 << 20,
        }
    }

    /// Opens `input` as this kind of book, its text in the document look
    /// `highlighting`'s syntax theme gives.
    fn open(
        self,
        input: Input,
        highlighting: &Highlighting,
    ) -> Result<Arc<dyn Document>, OpenError> {
        let cx = OpenCx::default();
        match self {
            BookKind::Pdf => pdf_format(highlighting).open(input, &cx),
            BookKind::Djvu => djvu_format(highlighting).open(input, &cx),
            BookKind::Epub => epub_format(highlighting).open(input, &cx),
            BookKind::Fb2 => fb2_format(highlighting).open(input, &cx),
            BookKind::Comic => ComicFormat.open(input, &cx),
            BookKind::Mobi => mobi_format(highlighting).open(input, &cx),
        }
    }
}

/// What the info box calls a man page's format.
pub(crate) const MAN_PAGE: &str = "man page";

/// What the info box calls the format of what the `LESSOPEN` preprocessor
/// made of a file.
pub(crate) const LESSOPEN_OUTPUT: &str = "LESSOPEN output";

/// What the info box calls `format` when its text brings its own looks:
/// colours (and attributes) from escape sequences, or a man page's bold and
/// underline; `None` for any other format.
fn shown_name(format: &dyn Format) -> Option<&'static str> {
    if format.name() == ManFormat::NAME {
        Some(MAN_PAGE)
    } else if format.name() == AnsiFormat.name() {
        Some("ANSI colours")
    } else {
        None
    }
}

impl Default for Highlighting {
    /// Files of a known language highlighted in the `ansi` theme.
    fn default() -> Self {
        Highlighting::of(&Options::default())
    }
}

/// What standard input is called: in the status line, the title, the info
/// box and messages.
pub const STDIN: &str = "stdin";

/// A document opened, as what.
struct OpenedDocument {
    doc: Arc<dyn Document>,
    /// The language it is highlighted as.
    language: Option<&'static str>,
    /// Its format's name in the info box, when it brings its own looks
    /// (see [`shown_name`]).
    format: Option<&'static str>,
    /// Whether it is plain text: no language, no looks of its own, no
    /// picture, no table.
    plain: bool,
    /// Whether it is an image.
    image: bool,
    /// The kind of book it is, shown as one (a PDF as its pages).
    book: Option<BookKind>,
    /// Whether it is an HTML page or a markdown file, shown as its preview
    /// (or, a page with two views, as its source).
    html: bool,
    /// Whether it is a markdown file (`html` set too).
    markdown: bool,
    /// Whether it is a table.
    table: bool,
    /// Whether its bytes are compressed (gzip, an SVGZ's): its text is not
    /// what it shows.
    compressed: bool,
    /// How a file's bytes are compressed when few unpacks it (any but an
    /// SVGZ, a picture of its own): `doc` shows its bytes as they are.
    packed: Option<Compression>,
    /// A PDF or a page still opening beside the viewer: `doc` shows nothing
    /// until it did.
    opening: Option<Arc<DocumentOpening>>,
    /// What its view says the first time it shows: why it shows as it does.
    said: Option<&'static str>,
    /// Whether it is markdown a stream brought, shown as its source first:
    /// its preview shows beside it, made once all of it came.
    preview: bool,
    /// What its text is encoded in, when it is text (`None` for a picture, a
    /// book or a page, which read their bytes themselves).
    encoding: Option<TextEncoding>,
}

impl OpenedDocument {
    /// `doc`, opened as nothing in particular: its kind is set by who opens
    /// it.
    fn of(doc: Arc<dyn Document>) -> OpenedDocument {
        OpenedDocument {
            doc,
            language: None,
            format: None,
            plain: false,
            image: false,
            book: None,
            html: false,
            markdown: false,
            table: false,
            compressed: false,
            packed: None,
            opening: None,
            said: None,
            preview: false,
            encoding: None,
        }
    }
}

/// Why a file named to be a PDF that doesn't start as one can't be shown.
const NOT_A_PDF: &str = "not a PDF";

/// Why a file named to be a DjVu that doesn't start as one can't be shown.
const NOT_A_DJVU: &str = "not a DjVu file";

/// The largest page or markdown file `-F` waits for while its preview opens
/// beside the viewer: one that small opens in well under a second.
const WAITED_FOR_BYTES: u64 = 1 << 20;

/// What a page too large to show as its preview says when it shows as its
/// source.
const PAGE_TOO_LARGE: &str = "This page is too large to show as a page";

/// The language a page's source is shown in.
const HTML_SOURCE: &str = "HTML";

/// The language a markdown file's source is shown in.
const MARKDOWN_SOURCE: &str = "Markdown";

/// What a markdown file too large to show as its preview says when it shows
/// as its source.
const PREVIEW_TOO_LARGE: &str = "This file is too large to show as a preview";

/// What few shows a file's markup as: a preview, an HTML page's or a
/// markdown file's, lowered beside the viewer; too large for it, its source,
/// saying so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Html,
    Markdown,
}

impl Page {
    /// What `opened`, a preview (or a page's source), is a preview of.
    fn of(opened: &OpenedDocument) -> Page {
        if opened.markdown {
            Page::Markdown
        } else {
            Page::Html
        }
    }

    /// The language its source is shown in.
    fn source_language(self) -> &'static str {
        match self {
            Page::Html => HTML_SOURCE,
            Page::Markdown => MARKDOWN_SOURCE,
        }
    }

    /// What its source says when the preview is too large to show.
    fn too_large(self) -> &'static str {
        match self {
            Page::Html => PAGE_TOO_LARGE,
            Page::Markdown => PREVIEW_TOO_LARGE,
        }
    }

    /// The most of it a preview is made of.
    fn max_bytes(self) -> u64 {
        match self {
            Page::Html => MAX_PAGE_BYTES,
            Page::Markdown => MAX_MARKDOWN_BYTES,
        }
    }

    /// What opens beside the viewer to make its preview.
    fn opens(self) -> Opens {
        match self {
            Page::Html => Opens::Html,
            Page::Markdown => Opens::Markdown,
        }
    }

    /// The format its preview opens through, in `highlighting`'s looks.
    fn format(self, highlighting: &Highlighting) -> Box<dyn Format> {
        let settings = highlighting.html.clone().unwrap_or_default();
        match self {
            Page::Html => Box::new(page_format(&settings)),
            Page::Markdown => Box::new(markdown_format(&settings)),
        }
    }
}

/// What every gzip stream starts with.
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// The formats a file may open as: a man page or text another program
/// coloured (when highlighting shows them), an image or a PDF's pages (when
/// highlighting allows), a book (when pages are on), a table (when tables are
/// on), an HTML page's or a markdown file's preview (when pages are on, and
/// only for a file), source code or markup (when highlighting is on), else
/// plain text. A man page comes first: grotty's pages have SGR sequences too,
/// and both formats are sure of what they find. A man page is coloured in the
/// same syntax theme as source code. A table its rows alone tell comes before
/// a language its first line tells, and a page before its markup as a
/// language.
fn registry(highlighting: &Highlighting) -> Registry {
    let mut registry = Registry::new();
    if highlighting.colours {
        let man = highlighting
            .syntax
            .as_ref()
            .map_or_else(ManFormat::default, |syntax| {
                ManFormat::new(syntax.theme())
            });
        registry = registry
            .with(man.with_looks(highlighting.man_looks))
            .with(AnsiFormat);
    }
    if highlighting.images {
        registry = registry
            .with(ImageFormat)
            .with(pdf_format(highlighting))
            .with(ComicFormat)
            .with(djvu_format(highlighting));
    }
    if let Some(settings) = &highlighting.html {
        registry = registry
            .with(EpubFormat::new(settings.clone()))
            .with(Fb2Format::new(Arc::clone(&settings.looks)))
            .with(MobiFormat::new(settings.clone()));
    }
    if let Some(settings) = highlighting.tables {
        registry = registry.with(CsvFormat::new(settings));
    }
    if let Some(settings) = &highlighting.html {
        registry = registry
            .with(page_format(settings))
            .with(markdown_format(settings));
    }
    if let Some(syntax) = &highlighting.syntax {
        registry = registry.with(syntax.clone());
    }
    registry.with(TextFormat)
}

/// The format pages open as in `settings`: their preview within the memory
/// planned for it (or what a test asks).
fn page_format(settings: &HtmlSettings) -> HtmlFormat {
    let format = HtmlFormat::new(settings.clone());
    #[cfg(test)]
    if let Some(bytes) = opening::tests::pages_within() {
        return format.with_memory(bytes);
    }
    format
}

/// The format markdown files open as in `settings`: their preview within the
/// memory planned for a page (or what a test asks).
fn markdown_format(settings: &HtmlSettings) -> MarkdownFormat {
    let format = MarkdownFormat::new(settings.clone());
    #[cfg(test)]
    if let Some(bytes) = opening::tests::pages_within() {
        return format.with_memory(bytes);
    }
    format
}

/// Why few does not open a path that is a device or a socket (or a pipe
/// where only a file can be read), as less says it.
pub(crate) const NOT_A_REGULAR_FILE: &str = "not a regular file";

/// Whether `path` is a pipe: a named pipe, or a pipe given by its path
/// (`/dev/stdin` or `/dev/fd/N` on one, as `<(…)` gives). Such a path is
/// read as it arrives, as standard input is.
#[cfg(unix)]
pub(crate) fn is_pipe(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    std::fs::metadata(path).is_ok_and(|meta| meta.file_type().is_fifo())
}

/// Pipes are not told apart from other paths here.
#[cfg(not(unix))]
pub(crate) fn is_pipe(_: &Path) -> bool {
    false
}

/// Whether the file at `path` starts as a book does: a PDF, a DjVu, an EPUB,
/// an FB2, a MOBI, or a comic by its name and its archive (read whether few
/// can open it or not: one locked or damaged, or a RAR, is still one).
/// Anything but a file is none, and is never read: a device or a pipe could
/// hold few up.
pub(crate) fn is_book_file(path: &Path) -> bool {
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let mut head = Vec::new();
    File::open(path)
        .and_then(|file| file.take(PROBE_LEN as u64).read_to_end(&mut head))
        .is_ok_and(|_| {
            few_fmt_pdf::is_pdf(&head)
                || few_fmt_djvu::is_djvu(&head)
                || few_fmt_book::is_book(&head)
                || (ComicFormat.detect(&Probe {
                    path: Some(path),
                    head: &head,
                }))
                .is_some()
        })
}

/// Whether `path`, as given, at any step of the links it leads through, or
/// with its links followed, names few's own standard input, output or
/// error (`/dev/stdin`, `/dev/fd/0`–`2`, `/proc/self/fd/0`–`2`): a file
/// opened by such a path is no file an editor could open by it, as it
/// would get its own terminal there. (On Linux the links end at whatever
/// standard input is, so each step counts.)
pub(crate) fn names_standard_input(path: &Path) -> bool {
    const NAMES: [&str; 9] = [
        "/dev/stdin",
        "/dev/stdout",
        "/dev/stderr",
        "/dev/fd/0",
        "/dev/fd/1",
        "/dev/fd/2",
        "/proc/self/fd/0",
        "/proc/self/fd/1",
        "/proc/self/fd/2",
    ];
    /// Links followed one at a time, at most (as the system does).
    const MOST_LINKS: usize = 40;
    let named =
        |path: &Path| NAMES.iter().any(|name| path == Path::new(name));
    let mut step = path.to_path_buf();
    for _ in 0..=MOST_LINKS {
        if named(&step) {
            return true;
        }
        let Ok(target) = std::fs::read_link(&step) else {
            break;
        };
        // A relative link leads on from where it lies.
        step = step.parent().unwrap_or(Path::new("/")).join(target);
    }
    std::fs::canonicalize(path).is_ok_and(|real| named(&real))
}

/// Opens the file at `path` for showing: an image when it is one (and
/// images are on), a table when it is a CSV or TSV file (and tables are
/// on), highlighted when it is source code or markup (and highlighting is
/// on), else as plain text. Anything but a file is refused before it is
/// opened (a directory says so when read), so a device or a pipe never
/// holds few up.
fn open_document(
    path: &Path,
    highlighting: &Highlighting,
    pdfs: Pictures,
) -> Result<OpenedDocument, OpenError> {
    let io = |source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    };
    let meta = std::fs::metadata(path).map_err(io)?;
    if !meta.is_file() && !meta.is_dir() {
        return Err(io(io::Error::other(NOT_A_REGULAR_FILE)));
    }
    let mut head = Vec::new();
    File::open(path)
        .and_then(|file| file.take(PROBE_LEN as u64).read_to_end(&mut head))
        .map_err(io)?;
    let input = Input::File(path.to_path_buf());
    // A compressed file is unpacked by the caller, which shows what it
    // holds: its bytes stand in, never told apart.
    if let Some(kind) = packed(path, &head) {
        return Ok(OpenedDocument {
            plain: true,
            compressed: head.starts_with(&GZIP_MAGIC),
            packed: Some(kind),
            ..OpenedDocument::of(TextFormat.open(input, &OpenCx::default())?)
        });
    }
    open_detected(input, Some(path), &head, highlighting, pdfs)
}

/// How the file at `path`, whose first bytes are `head`, is compressed, when
/// few unpacks it: any compressed file but an SVGZ, a picture of its own.
fn packed(path: &Path, head: &[u8]) -> Option<Compression> {
    let kind = Compression::of(head)?;
    let svgz_name = path
        .extension()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case("svgz"));
    let picture = || {
        let probe = Probe {
            path: Some(path),
            head,
        };
        ImageFormat.detect(&probe).is_some()
    };
    let svgz = kind == Compression::Gzip && svgz_name && picture();
    (!svgz).then_some(kind)
}

/// Opens the bytes of standard input (or of a pipe called `name`, or what a
/// compressed file holds) in `store`, whose first bytes are `head`, as what
/// they are: a picture (when images are on), highlighted when the first
/// line tells their language (and highlighting is on; a language named on
/// the command line needs no first line), else plain text. Their name is
/// not gone by, but `hint` is (the name the bytes would have as a file:
/// `notes.md` for `notes.md.gz`). A picture still `arriving` shows nothing
/// until all of it is in.
fn open_stream(
    name: &str,
    hint: Option<&Path>,
    store: Arc<dyn ByteStore>,
    head: &[u8],
    highlighting: &Highlighting,
    arriving: bool,
) -> Result<OpenedDocument, OpenError> {
    let input = Input::Stream {
        store,
        name: name.to_owned(),
        hint: hint.map(Path::to_path_buf),
    };
    let pictures = if arriving {
        Pictures::AtTheEnd
    } else {
        Pictures::Soon
    };
    open_detected(input, hint, head, highlighting, pictures)
}

/// What becomes of a picture (or a PDF) [`open_detected`] finds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pictures {
    /// Opened.
    Open,
    /// Opened, a PDF beside the viewer: waited for
    /// [`OPEN_WAIT`](opening::OPEN_WAIT) at most,
    /// after which a document that shows nothing stands in for it until it
    /// is open (see [`OpenedDocument::opening`]).
    Soon,
    /// Left until all of the stream it comes through is in: meanwhile an
    /// [`ArrivingPicture`] shows nothing. A PDF too: its parts lie at both of
    /// its ends.
    AtTheEnd,
}

/// Opens `input`, whose path (if it has one) is `path` and first bytes
/// `head`, as the format named on the command line, else the one they say
/// (a picture as `pictures` says). A picture, a book or a page reads its
/// bytes itself; anything else is text, in the encoding `--encoding` names
/// or its first bytes tell: in another encoding than UTF-8 its format is
/// told again from those bytes decoded (a language by its first line, a man
/// page, colours, a table), and it opens in that encoding.
fn open_detected(
    input: Input,
    path: Option<&Path>,
    head: &[u8],
    highlighting: &Highlighting,
    pictures: Pictures,
) -> Result<OpenedDocument, OpenError> {
    let formats = registry(highlighting);
    let format = chosen(&formats, highlighting, path, head)?;
    let mut opened = Chosen {
        format,
        text: head,
        encoding: None,
    };
    if reads_its_bytes(format) {
        return open_as(input, path, head, highlighting, pictures, opened);
    }
    let told =
        TextEncoding::tell(highlighting.encoding, head, whole(&input, head));
    if told.is_utf8() {
        opened.encoding = Some(told);
        return open_as(input, path, head, highlighting, pictures, opened);
    }
    let highlighting = highlighting.in_encoding(told);
    let text = told.text_head(head);
    let formats = registry(&highlighting);
    let format = chosen(&formats, &highlighting, path, &text)?;
    let opened = Chosen {
        format,
        text: &text,
        encoding: (!reads_its_bytes(format)).then_some(told),
    };
    open_as(input, path, head, &highlighting, pictures, opened)
}

/// The format `highlighting` opens an input called `path` whose first bytes
/// (or their text) are `head` as: the one named on the command line, else the
/// one they say.
fn chosen<'a>(
    formats: &'a Registry,
    highlighting: &Highlighting,
    path: Option<&Path>,
    head: &[u8],
) -> Result<&'a dyn Format, OpenError> {
    (highlighting.forced)
        .and_then(|name| formats.find(name))
        .or_else(|| formats.detect(&Probe { path, head }))
        .ok_or(OpenError::NoFormat)
}

/// Whether `format` reads its bytes itself, never as text in an encoding: a
/// picture, a book (a PDF's pages), a web page (which tells its own
/// encoding).
fn reads_its_bytes(format: &dyn Format) -> bool {
    format.name() == ImageFormat.name()
        || BookKind::of(format.name()).is_some()
        || format.name() == HtmlFormat::NAME
}

/// Whether `head` is all of `input`: a file shorter than a head, a stream
/// that ended with no more than it.
fn whole(input: &Input, head: &[u8]) -> bool {
    match input {
        Input::File(_) => head.len() < PROBE_LEN,
        Input::Stream { store, .. } => {
            store.is_complete() && store.len() <= head.len() as u64
        }
    }
}

/// What an input is opened as: its format, the start of its text that told it
/// (its first bytes, decoded when they are text in another encoding than
/// UTF-8), and that encoding, when it is text.
struct Chosen<'a> {
    format: &'a dyn Format,
    text: &'a [u8],
    encoding: Option<TextEncoding>,
}

/// Opens `input`, whose path (if it has one) is `path` and first bytes
/// `head`, as `opened` says (a picture as `pictures` says).
fn open_as(
    input: Input,
    path: Option<&Path>,
    head: &[u8],
    highlighting: &Highlighting,
    pictures: Pictures,
    opened: Chosen<'_>,
) -> Result<OpenedDocument, OpenError> {
    let Chosen {
        format,
        text,
        encoding,
    } = opened;
    let cx = OpenCx {
        encoding: encoding.unwrap_or_default(),
    };
    let language = highlighting
        .syntax
        .as_ref()
        .filter(|syntax| format.name() == syntax.name())
        .and_then(|syntax| syntax.language_of(path, text));
    let shown = shown_name(format);
    let image = format.name() == ImageFormat.name();
    let book = BookKind::of(format.name());
    let pdf = book == Some(BookKind::Pdf);
    let html = format.name() == HtmlFormat::NAME;
    let markdown = format.name() == MarkdownFormat::NAME;
    let page = if markdown {
        Some(Page::Markdown)
    } else {
        html.then_some(Page::Html)
    };
    let table = format.name() == CsvFormat::NAME;
    // Every file forced to be a PDF: one that doesn't even start as one isn't
    // damaged. A stream still arriving may have shown nothing yet: it is told
    // once all of it came.
    let arriving = matches!(input, Input::Stream { .. })
        && pictures == Pictures::AtTheEnd;
    if pdf && !arriving && !few_fmt_pdf::has_header(head) {
        return Err(OpenError::Unreadable(NOT_A_PDF.to_owned()));
    }
    if book == Some(BookKind::Djvu)
        && !arriving
        && !few_fmt_djvu::is_djvu(head)
    {
        return Err(OpenError::Unreadable(NOT_A_DJVU.to_owned()));
    }
    let compressed = head.starts_with(&GZIP_MAGIC);
    let doc: Arc<dyn Document> =
        match (input, highlighting.tables.filter(|_| table)) {
            // What a compressed markdown file holds, its source first: its
            // text, highlighted, as it arrives; its preview beside it, made
            // once all of it came.
            (input @ Input::Stream { .. }, _)
                if markdown
                    && highlighting.markdown_opens
                        == MarkdownOpens::Source
                    && highlighting.forced.is_none() =>
            {
                let highlighting = highlighting.in_language(MARKDOWN_SOURCE);
                let source = open_detected(
                    input,
                    path,
                    head,
                    &highlighting,
                    pictures,
                )?;
                return Ok(OpenedDocument {
                    preview: true,
                    ..source
                });
            }
            (Input::Stream { store, .. }, _)
                if (image || book.is_some() || page.is_some())
                    && pictures == Pictures::AtTheEnd =>
            {
                Arc::new(ArrivingPicture::new(store))
            }
            // Taking a book's bytes and reading what it says of itself take
            // longer the larger it is (a PDF's pages listed): done beside the
            // viewer, waited for a moment.
            (input, _)
                if let Some(kind) =
                    book.filter(|_| pictures == Pictures::Soon) =>
            {
                let len = input_len(&input);
                let highlighting = highlighting.clone();
                let open = move |input| kind.open(input, &highlighting);
                let opening =
                    DocumentOpening::start(Opens::Book(kind), input, open);
                if !opening.opens_soon() {
                    return Ok(OpenedDocument {
                        format: shown,
                        book,
                        compressed,
                        packed: None,
                        opening: Some(opening),
                        ..OpenedDocument::of(Arc::new(OpeningDocument::new(
                            len,
                        )))
                    });
                }
                opening.take().unwrap_or(Err(OpenError::NoFormat))?
            }
            // A markdown file whose source opens first (`--markdown-opens
            // source`): its text, highlighted, never lowered; its preview
            // beside it.
            (Input::File(path), _)
                if markdown
                    && highlighting.markdown_opens
                        == MarkdownOpens::Source =>
            {
                let highlighting = highlighting.in_language(MARKDOWN_SOURCE);
                let source =
                    open_document(&path, &highlighting, Pictures::Open)?;
                return Ok(OpenedDocument {
                    html: true,
                    markdown: true,
                    ..source
                });
            }
            // So is reading a page (or markdown) and lowering it; one too
            // large for that, refused before it is read or once its markup
            // is, shows as its source, saying so.
            (input, _) if let Some(page) = page => {
                let source =
                    |input: &Input| source_of(input, highlighting, page);
                let len = input_len(&input);
                if len > page.max_bytes() {
                    return source(&input);
                }
                let format = page.format(highlighting);
                let opened = if pictures == Pictures::Soon {
                    let open = move |input| format.open(input, &cx);
                    let opening = DocumentOpening::start(
                        page.opens(),
                        input.clone(),
                        open,
                    );
                    if !opening.opens_soon() {
                        return Ok(OpenedDocument {
                            html: true,
                            markdown,
                            opening: Some(opening),
                            ..OpenedDocument::of(Arc::new(
                                OpeningDocument::new(len),
                            ))
                        });
                    }
                    opening.take().unwrap_or(Err(OpenError::NoFormat))
                } else {
                    format.open(input.clone(), &cx)
                };
                match opened {
                    Err(OpenError::TooLarge(_)) => return source(&input),
                    opened => opened?,
                }
            }
            // A table's looks come from the syntax theme, whose colours are
            // looked up only now that one opens.
            (input, Some(settings)) => {
                let looks = table_looks(highlighting.syntax.as_ref());
                match CsvFormat::new(CsvSettings { looks, ..settings })
                    .open(input.clone(), &cx)
                {
                    // No table in its encoding (its characters may hold the
                    // separator): its text.
                    Err(OpenError::NoFormat) => {
                        let highlighting = Highlighting {
                            tables: None,
                            ..highlighting.clone()
                        };
                        return open_detected(
                            input,
                            path,
                            head,
                            &highlighting,
                            pictures,
                        );
                    }
                    opened => opened?,
                }
            }
            (input, None) => format.open(input, &cx)?,
        };
    Ok(OpenedDocument {
        doc,
        language,
        format: shown,
        plain: language.is_none()
            && shown.is_none()
            && !image
            && book.is_none()
            && page.is_none()
            && !table,
        image,
        book,
        html: page.is_some(),
        markdown,
        table,
        compressed,
        packed: None,
        opening: None,
        said: None,
        preview: false,
        encoding,
    })
}

/// What the text `store` holds is encoded in, as `highlighting` tells it:
/// named, or told from its first bytes.
fn encoding_of(
    store: &dyn ByteStore,
    highlighting: &Highlighting,
) -> TextEncoding {
    let head = stream_head(store).unwrap_or_default();
    let whole = store.is_complete() && store.len() <= head.len() as u64;
    TextEncoding::tell(highlighting.encoding, &head, whole)
}

/// How many bytes `input` holds now.
fn input_len(input: &Input) -> u64 {
    match input {
        Input::File(path) => {
            std::fs::metadata(path).map_or(0, |meta| meta.len())
        }
        Input::Stream { store, .. } => store.len(),
    }
}

/// Whether the file at `path` is a page (an HTML page or a markdown file) as
/// `highlighting` shows files: by its name or its first bytes (or the format
/// named), without reading it whole.
pub(crate) fn is_page(path: &Path, highlighting: &Highlighting) -> bool {
    page_at(path, highlighting).is_some()
}

/// What preview the file at `path` shows as (see [`is_page`]).
fn page_at(path: &Path, highlighting: &Highlighting) -> Option<Page> {
    let mut head = Vec::new();
    let read = File::open(path)
        .and_then(|file| file.take(PROBE_LEN as u64).read_to_end(&mut head));
    read.ok()?;
    page_of(Some(path), &head, highlighting)
}

/// Whether the input called `path` (none for a stream), whose first bytes are
/// `head`, is a page (an HTML page or a markdown file) as `highlighting`
/// shows inputs: by its name or how it starts, or the format named; never
/// read whole, nor lowered.
pub(crate) fn detects_a_page(
    path: Option<&Path>,
    head: &[u8],
    highlighting: &Highlighting,
) -> bool {
    page_of(path, head, highlighting).is_some()
}

/// What preview the input called `path`, whose first bytes are `head`, shows
/// as (see [`detects_a_page`]).
fn page_of(
    path: Option<&Path>,
    head: &[u8],
    highlighting: &Highlighting,
) -> Option<Page> {
    let formats = registry(highlighting);
    let format = (highlighting.forced)
        .and_then(|name| formats.find(name))
        .or_else(|| formats.detect(&Probe { path, head }))?;
    match format.name() {
        HtmlFormat::NAME => Some(Page::Html),
        MarkdownFormat::NAME => Some(Page::Markdown),
        _ => None,
    }
}

/// The `page` at `path`, too large to show as a preview, as its source:
/// highlighted as its markup, and saying why.
fn page_source(
    path: &Path,
    highlighting: &Highlighting,
    page: Page,
) -> Result<OpenedDocument, OpenError> {
    let highlighting = highlighting.in_language(page.source_language());
    let source = open_document(path, &highlighting, Pictures::Open)?;
    Ok(OpenedDocument {
        said: Some(page.too_large()),
        ..source
    })
}

/// The `page` `input` brings, too large to show as a preview, as its source:
/// a file's (see [`page_source`]), or the bytes a stream brought, as few
/// kept them.
fn source_of(
    input: &Input,
    highlighting: &Highlighting,
    page: Page,
) -> Result<OpenedDocument, OpenError> {
    match input {
        Input::File(path) => page_source(path, highlighting, page),
        Input::Stream { store, name, hint } => {
            let head = stream_head(&**store)
                .map_err(|e| OpenError::from_stream(name, e))?;
            let highlighting =
                highlighting.in_language(page.source_language());
            let (hint, store) = (hint.as_deref(), Arc::clone(store));
            let source =
                open_stream(name, hint, store, &head, &highlighting, false)?;
            Ok(OpenedDocument {
                said: Some(page.too_large()),
                ..source
            })
        }
    }
}

/// Standard input's bytes, as few keeps them.
pub(crate) enum StdinBytes {
    /// A file, read in place: all of it there.
    InPlace(Arc<dyn ByteStore>),
    /// A pipe, kept by its spooler as it arrives.
    Arriving(Arc<SpoolStore>),
}

/// Opens standard input, its bytes in `bytes`, as what its first bytes say,
/// for the app to show. Arriving: read as it comes (a pipe), so what is
/// there now may not tell yet; it is opened as plain text, unless the
/// command line decides (`-l`, `--format`), and looked at again once its
/// first bytes are in, and once more when they were plain text or a
/// language and too few (see [`StdinOrigin`]): a language named on the
/// command line gives way to a picture alone, a format named there to
/// nothing. A picture arriving opens once all of it is in. Else it is all
/// there (a file).
///
/// # Errors
///
/// Why it can't be read, for people.
pub(crate) fn open_stdin(
    bytes: StdinBytes,
    highlighting: &Highlighting,
) -> Result<(Arc<dyn Document>, Stream), String> {
    match bytes {
        StdinBytes::InPlace(store) => {
            open_arriving(STDIN, None, store, None, highlighting)
        }
        StdinBytes::Arriving(spool) => {
            let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
            open_arriving(STDIN, None, store, Some(spool), highlighting)
        }
    }
}

/// Opens a pipe named on the command line, called `name` (its path as
/// given), its bytes kept by `spool` as they arrive: as standard input
/// arriving is (see [`open_stdin`]).
///
/// # Errors
///
/// Why it can't be read, for people.
pub(crate) fn open_pipe(
    name: &str,
    spool: Arc<SpoolStore>,
    highlighting: &Highlighting,
) -> Result<(Arc<dyn Document>, Stream), String> {
    let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
    let (doc, stream) =
        open_arriving(name, None, store, Some(spool), highlighting)?;
    Ok((doc, stream.named()))
}

/// Opens what a compressed file called `name` (its path as given) holds,
/// unpacked by `spool` as it is read: as a pipe named on the command line
/// is (see [`open_pipe`]), but told apart by `hint` too, the name its bytes
/// would have unpacked (`notes.md` for `notes.md.gz`), where its first
/// bytes alone can't tell (a table of few rows, a language its first line
/// doesn't name, a picture known by its name).
///
/// # Errors
///
/// Why it can't be read, for people.
pub(crate) fn open_unpacked(
    name: &str,
    hint: &Path,
    spool: Arc<SpoolStore>,
    highlighting: &Highlighting,
) -> Result<(Arc<dyn Document>, Stream), String> {
    let store: Arc<dyn ByteStore> = Arc::clone(&spool) as _;
    let (doc, stream) =
        open_arriving(name, Some(hint), store, Some(spool), highlighting)?;
    Ok((doc, stream.named()))
}

/// What the first bytes a compressed input holds, in `store`, open as (to
/// tell what it holds without reading on, as cat mode does): as
/// [`open_unpacked`] opens them, all there.
///
/// # Errors
///
/// Why they can't be read, for people.
pub(crate) fn open_head(
    name: &str,
    hint: Option<&Path>,
    store: Arc<dyn ByteStore>,
    highlighting: &Highlighting,
) -> Result<(Arc<dyn Document>, Stream), String> {
    open_arriving(name, hint, store, None, highlighting)
}

/// [`open_stdin`] of the stream called `name` (its bytes told apart by
/// `hint` too, when it has one), its bytes in `store`, kept by `spool` as
/// they arrive, else all there.
fn open_arriving(
    name: &str,
    hint: Option<&Path>,
    store: Arc<dyn ByteStore>,
    spool: Option<Arc<SpoolStore>>,
    highlighting: &Highlighting,
) -> Result<(Arc<dyn Document>, Stream), String> {
    let arriving = spool.is_some();
    let head = stream_head(&*store).map_err(|e| io_reason(&e))?;
    let opened = open_stream(
        name,
        hint,
        Arc::clone(&store),
        &head,
        highlighting,
        arriving,
    )
    .map_err(|e| open_reason(&e))?;
    let at_the_end = match &opened.opening {
        // Read in place, a PDF or a page too large to open within a moment:
        // as one that arrived, once it opened beside the viewer.
        Some(opening) => {
            let page = (opened.html).then(|| {
                PageSource::new(
                    name,
                    hint,
                    &store,
                    highlighting,
                    Page::of(&opened),
                )
            });
            let opening = OpeningPicture::new(Arc::clone(opening), page);
            Some(Box::new(opening) as Box<dyn PictureOrigin>)
        }
        None => arriving.then(|| {
            StdinPicture::over(
                name,
                hint,
                &store,
                AtTheEnd::of(&opened),
                highlighting,
            )
        }),
    };
    // Plain text that highlighting could still tell apart, or a language
    // (the command line's, or what few bytes came say) that a picture or
    // looks of its own may still beat; either in an encoding that more of it
    // may tell otherwise (an ASCII start, then windows-1251).
    let in_language = opened.language.is_some();
    let too_few = head.len() < PROBE_LEN && !store.is_complete();
    let encodings = too_few && highlighting.tells_encodings();
    let undecided = arriving
        && if in_language {
            too_few && highlighting.looks_past_the_first_line() || encodings
        } else {
            opened.plain && (highlighting.looks_for_anything() || encodings)
        };
    // A page's source shows beside it, its bytes highlighted, and its article
    // once found.
    let page = (opened.html).then(|| {
        PageSource::new(name, hint, &store, highlighting, Page::of(&opened))
    });
    let source = page.as_ref().map(PageSource::source);
    let article = page.as_ref().and_then(PageSource::article);
    // Markdown shown as its source first: its preview beside it.
    let preview = (opened.preview).then(|| {
        PageSource::new(name, hint, &store, highlighting, Page::Markdown)
            .preview()
    });
    // Markdown, shown as its source or its preview: what its source's
    // headings are read from.
    let markdown =
        (opened.markdown || opened.preview).then(|| Arc::clone(&store));
    let detect = undecided.then(|| {
        Box::new(StdinOrigin {
            name: name.to_owned(),
            hint: hint.map(Path::to_path_buf),
            store,
            highlighting: highlighting.clone(),
            looked: false,
            in_language,
            encoding: opened.encoding,
        }) as Box<dyn StreamOrigin>
    });
    let language = opened.language.map(str::to_owned);
    let mut stream = Stream::new(spool, language, opened.format, detect)
        .in_encoding(opened.encoding)
        .saying(opened.said)
        .with_source(source)
        .with_preview(preview)
        .with_article(article)
        .with_markdown(markdown);
    // A page read in place and open already shows as a page from a file does.
    if opened.image
        || opened.book.is_some()
        || (opened.html && at_the_end.is_some())
    {
        stream = stream.as_picture(at_the_end);
    }
    Ok((opened.doc, stream))
}

/// Standard input arriving as plain text, or in a language: its first
/// bytes, once in, say whether it is something else. When they say plain
/// text or a language and are fewer than detection looks at, it looks once
/// more, when that many have come or the input ended: a picture's signature
/// may have been cut short, another program's colours or a man page's
/// overstrikes may come after a plain start (a heading, a progress line) or
/// a first line that looks like code, and a table may have had too few rows
/// to tell. Plain text gives way to a table its rows tell; a language stays
/// unless that look finds a picture or such looks (the command line's
/// language only gives way to a picture: it turns colours off, and tables).
/// Either is opened anew in another encoding that look tells, as more text
/// than an ASCII start shows (unless `--encoding` names one).
struct StdinOrigin {
    /// What it is called (`stdin`, or a pipe's path as given).
    name: String,
    /// The name its bytes would have as a file (a compressed file's, less
    /// its suffix), which detection goes by too.
    hint: Option<PathBuf>,
    store: Arc<dyn ByteStore>,
    highlighting: Highlighting,
    /// A look found it plain text, or in a language, with too few bytes to
    /// be sure.
    looked: bool,
    /// It shows in a language: only a picture or looks of its own open it
    /// anew.
    in_language: bool,
    /// What it shows its text in.
    encoding: Option<TextEncoding>,
}

impl StdinOrigin {
    /// Whether `opened` is text in another encoding than it shows in.
    fn recoded(&self, opened: &OpenedDocument) -> bool {
        let named = |encoding: Option<TextEncoding>| {
            encoding.map(TextEncoding::encoding)
        };
        opened.encoding.is_some()
            && named(opened.encoding) != named(self.encoding)
    }

    /// What a look found, opened as `opened`, which it now shows.
    fn detected(&mut self, opened: OpenedDocument) -> Detected {
        self.encoding = opened.encoding;
        let (hint, kind) = (self.hint.as_deref(), AtTheEnd::of(&opened));
        let picture = (opened.image || opened.book.is_some() || opened.html)
            .then(|| {
                StdinPicture::over(
                    &self.name,
                    hint,
                    &self.store,
                    kind,
                    &self.highlighting,
                )
            });
        let page = (opened.html).then(|| {
            let page = Page::of(&opened);
            PageSource::new(
                &self.name,
                hint,
                &self.store,
                &self.highlighting,
                page,
            )
        });
        let source = page.as_ref().map(PageSource::source);
        let article = page.as_ref().and_then(PageSource::article);
        Detected {
            doc: opened.doc,
            language: opened.language.map(str::to_owned),
            format: opened.format,
            picture,
            source,
            article,
            encoding: opened.encoding,
        }
    }
}

impl StreamOrigin for StdinOrigin {
    /// A look `at_once` comes on top of the later one, never instead of it:
    /// when it finds nothing new, the later look is still to come.
    fn look(&mut self, at_once: bool) -> Look {
        let enough =
            self.store.len() >= PROBE_LEN as u64 || self.store.is_complete();
        if self.looked && !enough && !at_once {
            return Look::Later;
        }
        let opened = stream_head(&*self.store).ok().and_then(|head| {
            let (store, hint) =
                (Arc::clone(&self.store), self.hint.as_deref());
            open_stream(
                &self.name,
                hint,
                store,
                &head,
                &self.highlighting,
                true,
            )
            .ok()
        });
        // Too little come to tell what more would (a picture's signature
        // cut short, colours or overstrikes after the first line, another
        // encoding after an ASCII start).
        let more_to_tell = !enough
            && (self.highlighting.looks_past_the_first_line()
                || self.highlighting.tells_encodings());
        match opened {
            // A picture, a book, a page, or text bringing its own looks:
            // sure.
            Some(opened)
                if opened.image
                    || opened.book.is_some()
                    || opened.html
                    || opened.format.is_some() =>
            {
                Look::Is(self.detected(opened))
            }
            // A table, found by its rows (three or more, split alike): sure.
            // In a language, which its first line told, it stays in that.
            Some(opened) if opened.table && !self.in_language => {
                Look::Is(self.detected(opened))
            }
            Some(opened)
                if opened.language.is_some() && !self.in_language =>
            {
                if more_to_tell {
                    self.looked = true;
                    self.in_language = true;
                    Look::IsForNow(self.detected(opened))
                } else {
                    Look::Is(self.detected(opened))
                }
            }
            // Its text in another encoding: opened anew in it.
            Some(opened) if self.recoded(&opened) => {
                if more_to_tell {
                    self.looked = true;
                    Look::IsForNow(self.detected(opened))
                } else {
                    Look::Is(self.detected(opened))
                }
            }
            Some(_) if more_to_tell => {
                self.looked = true;
                Look::Later
            }
            _ => Look::Settled,
        }
    }
}

/// Why a file did not open, for people.
fn open_reason(e: &OpenError) -> String {
    match e {
        OpenError::Io { source, .. } => io_reason(source),
        other => other.to_string(),
    }
}

/// Why a page shows no article: none is found in it.
const NO_ARTICLE: &str = "no article found on this page";

/// How a page's own reason for showing no article begins (`this page is too
/// large for the article view`).
const THIS_PAGE_IS: &str = "this page is ";

/// The article in the page at `input` (a file), lowered as a page; `NoFormat`
/// when none is found in it.
fn find_article(
    input: Input,
    settings: &HtmlSettings,
) -> Result<Arc<dyn Document>, OpenError> {
    let mut bytes = Vec::new();
    // One byte past the most it looks in, to tell a page too large for it.
    let most = MAX_ARTICLE_BYTES + 1;
    let path = match input {
        Input::File(path) => {
            File::open(&path)
                .and_then(|file| file.take(most).read_to_end(&mut bytes))
                .map_err(|source| OpenError::Io {
                    path: path.clone(),
                    source,
                })?;
            Some(path)
        }
        // A stream's bytes, all of them in: its pictures and links found
        // beside what its name (a compressed page's) says.
        Input::Stream { store, name, hint } => {
            bytes.resize(
                usize::try_from(store.len().min(most)).unwrap_or(usize::MAX),
                0,
            );
            let mut at = 0;
            while at < bytes.len() {
                match store.read_direct(at as u64, &mut bytes[at..]) {
                    Ok(0) => break,
                    Ok(n) => at += n,
                    Err(e) => return Err(OpenError::from_stream(&name, e)),
                }
            }
            bytes.truncate(at);
            hint
        }
    };
    let found = article_of(&bytes, path.as_deref(), settings)?;
    let found = found.ok_or(OpenError::NoFormat)?;
    Ok(Arc::new(found))
}

/// Why `e`, an article finding's failure, shows no article (see
/// [`article_said`]).
fn article_reason(e: OpenError) -> String {
    match e {
        OpenError::NoFormat => NO_ARTICLE.to_owned(),
        OpenError::TooLarge(why) => format!("{THIS_PAGE_IS}{why}"),
        e => open_reason(&e),
    }
}

/// What `a` says of a page whose article can't be shown, `reason` being why
/// (an article origin's [`Origin::open`] error): the page's own reason (none
/// found, too large or too deep to look in) as it is, as a sentence; any
/// other, a file that can't be read, as a failure to find it.
pub(crate) fn article_said(reason: &str) -> String {
    if reason == NO_ARTICLE || reason.starts_with(THIS_PAGE_IS) {
        let mut said = reason.to_owned();
        said[..1].make_ascii_uppercase();
        said
    } else {
        format!("Can't find the article: {reason}")
    }
}

/// A file named on the command line.
pub struct FileOrigin {
    path: PathBuf,
    highlighting: Highlighting,
    /// What it shows the file's text as when it is the source of what the
    /// file shows (an SVG's picture, a table), rather than what the file
    /// is, while the file is still that.
    source: Option<SourceOf>,
    /// What the file was last opened as: the language it is highlighted
    /// as, its format's name when it brings its own looks (see
    /// [`shown_name`]), and what its text is encoded in when it is text.
    shown_as: Mutex<ShownAs>,
    /// Whether it last opened as an image.
    image: AtomicBool,
    /// The kind of book the file was when last opened (a PDF, whichever of
    /// its two views it shows: it has another view).
    book: Mutex<Option<BookKind>>,
    /// Whether, when last opened, the file was an HTML page or a markdown
    /// file shown as its preview (or as its source, first).
    html: AtomicBool,
    /// Whether, when last opened, the file was a markdown file (`html` set
    /// too).
    markdown: AtomicBool,
    /// Whether it shows the page the file is as its article alone (see
    /// [`Origin::article`]).
    article: bool,
    /// What the view of what it last opened as says the first time it shows
    /// (a page shown as its source says why), until taken.
    said: Mutex<Option<&'static str>>,
    /// Why the preview it shows can't be shown, when the file last opened as
    /// its source in its place (too large for a preview).
    refused: Mutex<Option<&'static str>>,
    /// The book or page opening beside the viewer, and what the file was just
    /// before its bytes were taken: until it is open, a document that shows
    /// nothing stands in for it.
    opening: Mutex<Option<Pending>>,
    /// Whether a book or a page is opened before `open` returns, however long
    /// that takes (where nothing waits to be drawn).
    at_once: bool,
    /// The book it last opened as, which its other view is opened from (a
    /// PDF's two views of one opening share one read of the file), and what
    /// the file was just before its bytes were taken, which that view goes by
    /// to tell when it changes.
    pages: Arc<Mutex<Option<Taken>>>,
    /// Whether, when last opened, the file was an SVG picture (whichever of
    /// its two views it shows): it has another view.
    svg: AtomicBool,
    /// Whether, when last opened, the file was a table (whichever of its
    /// two views it shows): it has another view.
    table: AtomicBool,
    /// How the file was compressed when last opened, when few unpacks it:
    /// its bytes show as they are until then.
    packed: Mutex<Option<Compression>>,
}

/// What a file was last opened as: the language it is highlighted as, its
/// format's name when it brings its own looks, and what its text is encoded
/// in.
type ShownAs = (
    Option<&'static str>,
    Option<&'static str>,
    Option<TextEncoding>,
);

/// A book or a page opening beside the viewer, and what the file was just
/// before its bytes were taken.
type Pending = (Arc<DocumentOpening>, Result<Stamp, LookError>);

/// A book as one opening read it, and what the file was just before.
type Taken = (Arc<dyn Book>, Result<Stamp, LookError>);

/// What a file's source view is the text of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SourceOf {
    /// An SVG's picture: its text is XML.
    Svg,
    /// A table: its text, coloured by the separator between its cells.
    Table,
    /// A book's pages (a PDF's): the text read from them.
    Book,
    /// A page's preview: its markup, highlighted as HTML.
    Html,
    /// A markdown file's preview: its text, highlighted as Markdown.
    Markdown,
}

/// The two views of a file with two, as its preview has them.
const PREVIEW_AND_SOURCE: ViewNames = ViewNames {
    this: View::Preview,
    other: View::Source,
};

/// The language an SVG's source is shown in.
const SVG_SOURCE: &str = "XML";

/// The syntax a table's text is coloured in, its cells split by
/// `separator`: one for each separator found in a file. Any other (one
/// `--csv-separator` gives) has none, as a syntax for another would split
/// the text at the wrong bytes.
fn separated_values(separator: u8) -> Option<&'static str> {
    match separator {
        b',' => Some("Comma Separated Values"),
        b';' => Some("Semi-Colon Separated Values"),
        b'\t' => Some("Tab Separated Values"),
        b'|' => Some("Pipe Separated Values"),
        _ => None,
    }
}

/// Whether `doc` is a picture drawn from an SVG file: its first block a
/// picture of the format the image crate calls `SVG`.
fn is_svg(doc: &dyn Document) -> bool {
    doc.first().is_some_and(|first| {
        (doc.block(first).as_image())
            .is_some_and(|image| image.source.format() == "SVG")
    })
}

impl FileOrigin {
    /// A file shown highlighted when it has a known language.
    pub fn new(path: PathBuf) -> FileOrigin {
        FileOrigin::showing(path, Highlighting::default(), None)
    }

    /// The file at `path`, as `highlighting` says, or as the text of what
    /// `source` says.
    fn showing(
        path: PathBuf,
        highlighting: Highlighting,
        source: Option<SourceOf>,
    ) -> FileOrigin {
        FileOrigin {
            path,
            highlighting,
            source,
            shown_as: Mutex::new((None, None, None)),
            image: AtomicBool::new(false),
            book: Mutex::new(None),
            html: AtomicBool::new(false),
            markdown: AtomicBool::new(false),
            article: false,
            said: Mutex::new(None),
            refused: Mutex::new(None),
            opening: Mutex::new(None),
            at_once: false,
            pages: Arc::new(Mutex::new(None)),
            svg: AtomicBool::new(false),
            table: AtomicBool::new(false),
            packed: Mutex::new(None),
        }
    }

    /// This file, last opened as the book of `kind` whose views `book` gives,
    /// read when it was `stamp`.
    fn opened_as_book(
        self,
        kind: BookKind,
        book: Arc<dyn Book>,
        stamp: Result<Stamp, LookError>,
    ) -> FileOrigin {
        *self.book.lock().unwrap_or_else(|e| e.into_inner()) = Some(kind);
        *self.pages.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((book, stamp));
        self
    }

    /// This file, a book opened before [`Origin::open`] returns, however long
    /// that takes: where nothing waits to be drawn (copying files out, a
    /// worker).
    #[must_use]
    pub(crate) fn opened_at_once(mut self) -> FileOrigin {
        self.at_once = true;
        self
    }

    /// This file, shown as `highlighting` says.
    #[must_use]
    pub fn with_highlighting(
        mut self,
        highlighting: Highlighting,
    ) -> FileOrigin {
        self.highlighting = highlighting;
        self
    }

    /// The file's path, as given on the command line (what
    /// [`Origin::path`] gives too, always there for a file).
    #[must_use]
    pub fn file(&self) -> &Path {
        &self.path
    }

    /// Whether the file last opened as an image.
    #[must_use]
    pub fn is_image(&self) -> bool {
        self.image.load(Ordering::Relaxed)
    }

    /// The kind of book the file last opened as, when it opened as one.
    #[must_use]
    pub(crate) fn book_kind(&self) -> Option<BookKind> {
        *self.book.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the file last opened as an HTML page's preview (or is opening
    /// as one), or a markdown file's.
    #[must_use]
    pub fn is_html(&self) -> bool {
        self.html.load(Ordering::Relaxed)
    }

    /// Whether the file last opened as markdown: its preview (or opening as
    /// one), or its source shown first.
    #[must_use]
    pub fn is_markdown(&self) -> bool {
        self.markdown.load(Ordering::Relaxed)
    }

    /// Why the preview this shows can't be shown, when the file last opened
    /// as its source in its place (too large for a preview).
    fn refused_preview(&self) -> Option<&'static str> {
        *self.refused.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The page (or markdown) opening beside the viewer as its preview, when
    /// its file is small enough to open in well under a second (and so might
    /// fit a screen): waited for and taken in when it shows (`-F` measures
    /// it). A larger one is left opening, as is one that can't be read, for
    /// the viewer to say why.
    pub(crate) fn wait_for_its_preview(&self) -> Option<Arc<dyn Document>> {
        if !self.is_html() {
            return None;
        }
        let opening = {
            let pending =
                self.opening.lock().unwrap_or_else(|e| e.into_inner());
            let (opening, stamp) = pending.as_ref()?;
            if !stamp
                .as_ref()
                .is_ok_and(|stamp| stamp.len <= WAITED_FOR_BYTES)
            {
                return None;
            }
            Arc::clone(opening)
        };
        opening.wait_done();
        if !opening.shows() {
            return None;
        }
        self.opened()?.ok()
    }

    /// Takes in `opened`, the file opened as it was when it was `stamp`: what
    /// it is now (an SVG, a table, a PDF, and what each has beside it), and
    /// the document this origin shows of it (a source's text, or the file as
    /// it is).
    fn took(
        &self,
        opened: OpenedDocument,
        stamp: Result<Stamp, LookError>,
    ) -> Result<Arc<dyn Document>, String> {
        let open = |highlighting: &Highlighting| {
            open_document(&self.path, highlighting, Pictures::Open)
                .map_err(|e| open_reason(&e))
        };
        // An SVGZ's text is gzip: no source to show until it is unpacked.
        let svg = opened.image && !opened.compressed && is_svg(&*opened.doc);
        let table = opened.table;
        let pages = opened.doc.book().filter(|_| opened.book.is_some());
        let book = opened.book.filter(|_| pages.is_some());
        let opened = match (self.source, &pages) {
            (Some(SourceOf::Svg), _) if svg => {
                open(&self.highlighting.in_language(SVG_SOURCE))?
            }
            (Some(SourceOf::Table), _) if table => {
                let separator =
                    opened.doc.sheet().and_then(|sheet| sheet.separator());
                open(&self.highlighting.table_text(separator))?
            }
            (Some(SourceOf::Book), Some(pages))
                if let Some(doc) = pages.view(BookView::Text) =>
            {
                OpenedDocument { doc, ..opened }
            }
            _ => opened,
        };
        *self.shown_as.lock().unwrap_or_else(|e| e.into_inner()) =
            (opened.language, opened.format, opened.encoding);
        *self.said.lock().unwrap_or_else(|e| e.into_inner()) = opened.said;
        *self.refused.lock().unwrap_or_else(|e| e.into_inner()) =
            opened.said.filter(|_| self.source.is_none());
        self.image.store(opened.image, Ordering::Relaxed);
        *self.book.lock().unwrap_or_else(|e| e.into_inner()) = book;
        self.html.store(opened.html, Ordering::Relaxed);
        self.markdown.store(opened.markdown, Ordering::Relaxed);
        *self.pages.lock().unwrap_or_else(|e| e.into_inner()) =
            pages.map(|pages| (pages, stamp));
        self.svg.store(svg, Ordering::Relaxed);
        self.table.store(table, Ordering::Relaxed);
        *self.packed.lock().unwrap_or_else(|e| e.into_inner()) =
            opened.packed;
        Ok(opened.doc)
    }

    /// The page's article, the file read as it was when it was `stamp`: found
    /// beside the viewer (a document that shows nothing stands in for it
    /// until then, as for a page opening), unless it is found within a
    /// moment, or the origin opens at once.
    fn open_article(
        &self,
        stamp: Result<Stamp, LookError>,
    ) -> Result<Arc<dyn Document>, String> {
        let settings = self.highlighting.html.clone().unwrap_or_default();
        let find = move |input| find_article(input, &settings);
        let input = Input::File(self.path.clone());
        if self.at_once {
            return self.took_article(find(input), stamp);
        }
        let len = input_len(&input);
        let opening = DocumentOpening::start(Opens::Article, input, find);
        if !opening.opens_soon() {
            *self.opening.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((opening, stamp));
            return Ok(Arc::new(OpeningDocument::new(len)));
        }
        let found = opening.take().unwrap_or(Err(OpenError::NoFormat));
        self.took_article(found, stamp)
    }

    /// Takes in `found`, the page's article as it was found in the file when
    /// it was `stamp`, or why none can be shown (see [`article_said`]).
    fn took_article(
        &self,
        found: Result<Arc<dyn Document>, OpenError>,
        stamp: Result<Stamp, LookError>,
    ) -> Result<Arc<dyn Document>, String> {
        let doc = found.map_err(article_reason)?;
        let opened = OpenedDocument {
            html: true,
            ..OpenedDocument::of(doc)
        };
        self.took(opened, stamp)
    }

    /// How the file was compressed when last opened, when few unpacks it
    /// (any compressed file but an SVGZ): what it holds is shown, not the
    /// bytes it opened as.
    #[must_use]
    pub(crate) fn packed(&self) -> Option<Compression> {
        *self.packed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the file last opened as plain text: no picture, no book, no
    /// page, no table, no language, no looks of its own (binary files too).
    #[must_use]
    pub(crate) fn is_plain(&self) -> bool {
        let (language, format, _) =
            *self.shown_as.lock().unwrap_or_else(|e| e.into_inner());
        language.is_none()
            && format.is_none()
            && !self.is_image()
            && self.book_kind().is_none()
            && !self.is_html()
            && !self.table.load(Ordering::Relaxed)
    }
}

impl Origin for FileOrigin {
    /// One `stat` of the path (not of the open file: a new file renamed over
    /// it is a change).
    fn stamp(&self) -> Result<Stamp, LookError> {
        match std::fs::metadata(&self.path) {
            Ok(meta) => Ok(stamp_of(&meta)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Err(LookError::Missing(io_reason(&e)))
            }
            Err(e) => Err(LookError::Other(io_reason(&e))),
        }
    }

    /// A picture's or a table's source is opened as its text only while the
    /// file is still such a picture or a table; otherwise it is the file as
    /// it is now. A table's text is coloured by the separator the table was
    /// opened with (see [`Highlighting::table_text`]), whatever its name
    /// says. Either is opened twice: once to tell what the file is, once as
    /// its text. A PDF's text is read from the pages it opened as, the file
    /// read once.
    ///
    /// A PDF or a page too large to open within a moment opens beside the
    /// viewer: a document that shows nothing stands in for it meanwhile, and
    /// what it opened as is taken in by [`Origin::opened`].
    fn open(&self) -> Result<Arc<dyn Document>, String> {
        // Before reading: a change in between is seen by the view the other
        // view of a PDF opens.
        let stamp = self.stamp();
        if self.article {
            return self.open_article(stamp);
        }
        // A page's source is its text, highlighted as HTML: the file is told
        // a page by its name or how it starts, never lowered for that.
        if self.source == Some(SourceOf::Html)
            && page_at(&self.path, &self.highlighting) == Some(Page::Html)
        {
            let highlighting = self.highlighting.in_language(HTML_SOURCE);
            let source =
                open_document(&self.path, &highlighting, Pictures::Open)
                    .map_err(|e| open_reason(&e))?;
            return self.took(
                OpenedDocument {
                    html: true,
                    ..source
                },
                stamp,
            );
        }
        let pdfs = if self.at_once {
            Pictures::Open
        } else {
            Pictures::Soon
        };
        let opened = open_document(&self.path, &self.highlighting, pdfs)
            .map_err(|e| open_reason(&e))?;
        let mut opening =
            self.opening.lock().unwrap_or_else(|e| e.into_inner());
        *opening =
            (opened.opening.clone()).map(|pending| (pending, stamp.clone()));
        if let Some((pending, _)) = opening.as_ref() {
            match pending.kind() {
                // A book from its first bytes (paged, never printed), its
                // views known once it is open; one read anew shows as it was
                // until then.
                Opens::Book(kind) => {
                    if self
                        .pages
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_none()
                    {
                        *self
                            .book
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(kind);
                    }
                }
                // A page from its first bytes, never given to the
                // preprocessor.
                Opens::Html | Opens::Article => {
                    self.html.store(true, Ordering::Relaxed)
                }
                // Markdown from its name, never given to it either.
                Opens::Markdown => {
                    self.html.store(true, Ordering::Relaxed);
                    self.markdown.store(true, Ordering::Relaxed);
                }
            }
            return Ok(opened.doc);
        }
        drop(opening);
        self.took(opened, stamp)
    }

    fn opening(&self) -> Option<Arc<dyn Opening>> {
        let opening = self.opening.lock().unwrap_or_else(|e| e.into_inner());
        let (pending, _) = opening.as_ref()?;
        Some(Arc::clone(pending) as Arc<dyn Opening>)
    }

    fn opened(&self) -> Option<Result<Arc<dyn Document>, String>> {
        let (pending, stamp) = {
            let mut opening =
                self.opening.lock().unwrap_or_else(|e| e.into_inner());
            if !opening.as_ref()?.0.is_done() {
                return None;
            }
            opening.take()?
        };
        let kind = pending.kind();
        if kind == Opens::Article {
            return Some(self.took_article(pending.take()?, stamp));
        }
        let opened = match (pending.take()?, kind) {
            // A page found too large for its preview once read: its source.
            (Err(OpenError::TooLarge(_)), Opens::Html) => {
                page_source(&self.path, &self.highlighting, Page::Html)
            }
            (Err(OpenError::TooLarge(_)), Opens::Markdown) => {
                page_source(&self.path, &self.highlighting, Page::Markdown)
            }
            (Err(e), _) => Err(e),
            (Ok(doc), Opens::Book(kind)) => Ok(OpenedDocument {
                book: Some(kind),
                ..OpenedDocument::of(doc)
            }),
            (Ok(doc), Opens::Html | Opens::Article) => Ok(OpenedDocument {
                html: true,
                ..OpenedDocument::of(doc)
            }),
            (Ok(doc), Opens::Markdown) => Ok(OpenedDocument {
                html: true,
                markdown: true,
                ..OpenedDocument::of(doc)
            }),
        };
        Some(
            opened
                .map_err(|e| open_reason(&e))
                .and_then(|opened| self.took(opened, stamp)),
        )
    }

    fn said(&self) -> Option<&'static str> {
        self.said.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn language(&self) -> Option<String> {
        let (language, _, _) =
            *self.shown_as.lock().unwrap_or_else(|e| e.into_inner());
        language.map(str::to_owned)
    }

    fn format(&self) -> Option<&'static str> {
        self.shown_as.lock().unwrap_or_else(|e| e.into_inner()).1
    }

    fn encoding(&self) -> Option<TextEncoding> {
        self.shown_as.lock().unwrap_or_else(|e| e.into_inner()).2
    }

    /// Read from the start of the file now, unless `--encoding` names the
    /// encoding, the file is unpacked, or it is shown as a view's source.
    fn encoding_told_now(&self) -> Option<TextEncoding> {
        if !self.highlighting.tells_encodings()
            || self.packed().is_some()
            || self.source.is_some()
        {
            return None;
        }
        let mut head = Vec::new();
        File::open(&self.path)
            .and_then(|file| {
                file.take(PROBE_LEN as u64).read_to_end(&mut head)
            })
            .ok()?;
        let whole = head.len() < PROBE_LEN;
        Some(TextEncoding::tell(EncodingSetting::Auto, &head, whole))
    }

    fn path(&self) -> Option<&Path> {
        Some(&self.path)
    }

    /// An SVG preview's source, highlighted as XML, a table's, its text, or a
    /// page's, highlighted as HTML; beside each source, the preview: the
    /// picture, the table or the page. Each opens the file afresh when it is
    /// first shown (its own store, so one view's look at the file never hides
    /// a change from the other), in the same highlighting. A table and its
    /// text show from the same place; a page and its source each from the
    /// source line the other shows. A PDF's pages and its text share the one
    /// read of the file this opening made, and each shows from where the
    /// other was. A file no longer an SVG, a table, a page or a PDF has none,
    /// nor has a source whose file is now another kind.
    fn other_view(&self) -> Option<OtherView> {
        // Shown as its source in its preview's place: its preview can't be
        // shown.
        if let Some(reason) = self.refused_preview() {
            return Some(OtherView::refused(
                PREVIEW_AND_SOURCE.flipped(),
                reason,
            ));
        }
        let of = if self.svg.load(Ordering::Relaxed) {
            SourceOf::Svg
        } else if self.table.load(Ordering::Relaxed) {
            SourceOf::Table
        } else if self.is_markdown() {
            SourceOf::Markdown
        } else if self.is_html() {
            SourceOf::Html
        } else if self.book_kind().is_some() {
            // Still opening: its views are known once it is open. A book of
            // one view (of text alone) has no other.
            let book =
                self.pages.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if !book.is_some_and(|(book, _)| {
                book.has(BookView::Pages) && book.has(BookView::Text)
            }) {
                return None;
            }
            SourceOf::Book
        } else {
            return None;
        };
        // A markdown file's source shows first where the setting says so.
        let source_first = of == SourceOf::Markdown
            && self.highlighting.markdown_opens == MarkdownOpens::Source;
        let (names, source) = match self.source {
            Some(source) if source == of => {
                (PREVIEW_AND_SOURCE.flipped(), None)
            }
            Some(_) => return None,
            None if source_first => (PREVIEW_AND_SOURCE.flipped(), None),
            None => (PREVIEW_AND_SOURCE, Some(of)),
        };
        let path = self.path.clone();
        // Each of a markdown file's views opens as itself, whatever opens
        // first.
        let highlighting = match (of, source) {
            (SourceOf::Markdown, Some(_)) => (self.highlighting.clone())
                .with_markdown_opens(MarkdownOpens::Source),
            (SourceOf::Markdown, None) => (self.highlighting.clone())
                .with_markdown_opens(MarkdownOpens::Preview),
            _ => self.highlighting.clone(),
        };
        if of == SourceOf::Book
            && let Some(kind) = self.book_kind()
        {
            let pages = Arc::clone(&self.pages);
            let open: OpenView = Box::new(move || {
                let taken =
                    pages.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let gone = || format!("it is no longer a {}", kind.called());
                let (pages, stamp) = taken.ok_or_else(gone)?;
                let view = match source {
                    Some(_) => BookView::Text,
                    None => BookView::Pages,
                };
                // Stamped as the file was when the bytes it shows were taken:
                // a change since is read at the first look.
                let origin = FileOrigin::showing(
                    path.clone(),
                    highlighting.clone(),
                    source,
                )
                .opened_as_book(
                    kind,
                    Arc::clone(&pages),
                    stamp.clone(),
                );
                let name = path.display().to_string();
                let doc = pages
                    .view(view)
                    .ok_or(Unopened::Never("it has no such view"))?;
                Ok(FileView::new(name, doc)
                    .with_origin(Arc::new(origin), stamp))
            });
            return Some(OtherView::unopened(names, open).carrying_pages());
        }
        let open: OpenView = Box::new(move || {
            let origin = Arc::new(FileOrigin::showing(
                path.clone(),
                highlighting.clone(),
                source,
            ));
            let shown = Arc::clone(&origin) as Arc<dyn Origin>;
            let view = FileView::open(path.display().to_string(), shown)?;
            // A preview that opened as its source again can't be shown.
            match origin.refused_preview() {
                Some(reason) => Err(Unopened::Never(reason)),
                None => Ok(view),
            }
        });
        let other = OtherView::unopened(names, open);
        Some(match of {
            SourceOf::Svg | SourceOf::Book => other,
            SourceOf::Table => other.carrying_the_place(),
            // An article's blocks come from no line of the page's source.
            SourceOf::Html if self.article => other,
            SourceOf::Html | SourceOf::Markdown => {
                other.carrying_through_the_source()
            }
        })
    }

    /// The file, when this shows a markdown file's text (its source, shown
    /// first or beside its preview, or in place of a preview too large) and
    /// the file holds that text as it is (not compressed).
    fn markdown_text(&self) -> Option<&Path> {
        let text = self.highlighting.markdown_opens == MarkdownOpens::Source
            || self.refused_preview().is_some();
        let packed = self
            .packed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        (self.is_markdown() && text && !packed).then_some(self.path.as_path())
    }

    /// The page's article, found anew in the file as it is now, when this
    /// shows the page's preview (not its source, nor its article already).
    fn article(&self) -> Option<Arc<dyn Origin>> {
        if self.source.is_some()
            || self.article
            || !self.is_html()
            || self.is_markdown()
        {
            return None;
        }
        let mut article = FileOrigin::showing(
            self.path.clone(),
            self.highlighting.clone(),
            None,
        );
        article.article = true;
        article.at_once = self.at_once;
        Some(Arc::new(article))
    }
}

fn stamp_of(meta: &Metadata) -> Stamp {
    Stamp {
        len: meta.len(),
        modified: meta.modified().ok(),
        identity: identity(meta),
    }
}

#[cfg(unix)]
fn identity(meta: &Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.dev(), meta.ino()))
}

/// Elsewhere the size and the modification time tell a change.
#[cfg(not(unix))]
fn identity(_: &Metadata) -> Option<(u64, u64)> {
    None
}
