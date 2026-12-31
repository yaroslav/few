//! SVG pictures, drawn as vectors at exactly the size they are shown.
//!
//! An SVG is only ever read from its own file: nothing it refers to outside
//! itself (other files, addresses on the network) is loaded; pictures
//! embedded in it as data are, within the same size limits as any image.

mod plan;

use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use few_doc::{ImageError, ImageSource, RgbaImage};
use flate2::read::GzDecoder;
use image::ImageReader;
use resvg::tiny_skia::Pixmap;
use resvg::usvg::{self, ImageHrefResolver, ImageKind};

use crate::bytes::Bytes;
use crate::deadline::{self, Late};
use crate::source::{
    MAX_DECODE_BYTES, MAX_DRAWING_BYTES, MAX_SIDE_PX, drawn_size, too_large,
};
use plan::{Plan, WORK_BUDGET};

/// The most an SVG may take once unpacked, in bytes.
const MAX_SVG_BYTES: u64 = 32 * 1024 * 1024;

/// The size browsers give an SVG that states none.
const DEFAULT_SIZE: (f64, f64) = (300.0, 150.0);

/// The stack the drawing thread gets, in bytes: the parser follows up to 1024
/// nested elements, each level costing a few frames.
const DRAW_STACK_BYTES: usize = 256 * 1024 * 1024;

/// How deeply elements may be nested; real pictures stay far below it.
const MAX_NESTING: usize = 512;

/// What every gzip stream starts with.
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// Whether `head`, the start of a file, is an SVG document: after an
/// optional byte order mark, XML declaration, comments, processing
/// instructions and doctype comes an `<svg` root element.
pub(crate) fn is_svg(head: &[u8]) -> bool {
    root_start(head).is_some()
}

/// Whether `head` is gzip data that unpacks to an SVG document.
pub(crate) fn is_svgz(head: &[u8]) -> bool {
    if !head.starts_with(&GZIP_MAGIC) {
        return false;
    }
    // The start of a stream unpacks fine even when the rest is missing.
    let mut start = Vec::new();
    let _ = GzDecoder::new(head)
        .take(head.len() as u64 * 64)
        .read_to_end(&mut start);
    is_svg(&start)
}

/// How much of a file is read to tell an SVG, and a plain one's size: its
/// root element starts within it.
const HEAD: u64 = 64 * 1024;

/// Whether `bytes` are an SVG, plain or gzipped, by what they hold.
pub(crate) fn sniff(bytes: &Bytes) -> bool {
    bytes
        .head(HEAD)
        .is_ok_and(|head| is_svg(&head) || is_svgz(&head))
}

/// The index just past `<svg` of the root element, when the document's root
/// is one.
fn root_start(data: &[u8]) -> Option<usize> {
    let mut at = if data.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    loop {
        while data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let rest = &data[at..];
        if rest.starts_with(b"<?") {
            at += find(rest, b"?>")? + 2;
        } else if rest.starts_with(b"<!--") {
            at += find(&rest[4..], b"-->")? + 7;
        } else if rest.starts_with(b"<!DOCTYPE") {
            if !doctype_is_svg(&rest[9..]) {
                return None;
            }
            at += doctype_len(rest)?;
        } else if rest.starts_with(b"<svg") {
            let after = at + 4;
            let next = *data.get(after)?;
            return (next.is_ascii_whitespace()
                || next == b'>'
                || next == b'/')
                .then_some(after);
        } else {
            return None;
        }
    }
}

/// Whether the doctype whose keyword `rest` follows names `svg` as the root,
/// as an HTML page's `<!DOCTYPE html>` does not.
fn doctype_is_svg(rest: &[u8]) -> bool {
    rest.trim_ascii_start()
        .strip_prefix(b"svg")
        .and_then(|after| after.first())
        .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'['))
}

/// How long the doctype at the start of `rest` is, up to its closing `>`: an
/// internal subset in brackets and quoted strings may hold one.
fn doctype_len(rest: &[u8]) -> Option<usize> {
    let mut quote = None;
    let mut subset = false;
    let mut at = 0;
    while at < rest.len() {
        let byte = rest[at];
        match (quote, byte) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'[') => subset = true,
            (None, b']') => subset = false,
            (None, b'<') if subset && rest[at..].starts_with(b"<!--") => {
                at += find(&rest[at + 4..], b"-->")? + 6;
            }
            (None, b'>') if !subset => return Some(at + 1),
            _ => {}
        }
        at += 1;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Something to run first on the drawing thread: tests make drawing slow or
/// fail with it.
#[cfg(feature = "test-support")]
type Hook = Arc<dyn Fn() + Send + Sync>;

/// An SVG file, read and drawn each time it is rendered.
pub struct SvgImage {
    bytes: Bytes,
    /// The size as shown; (1, 1) when it is more than may be drawn.
    size_px: (u32, u32),
    too_large: bool,
    /// The size its root element states.
    claimed: (u32, u32),
    /// The smallest drawing that took too long: it is not tried again at
    /// that size or larger, so a resize to such a size never costs another
    /// wait, while a smaller drawing is tried.
    late: Late,
    /// What drawing it takes at any size, learnt from the document the
    /// first time a drawing reads it: opening reads only its root element,
    /// and parsing it all takes the drawing thread's stack, may load the
    /// system's fonts and takes a while for a large document.
    plan: Arc<OnceLock<Plan>>,
    /// What the plan said of the last sizes asked about: a screen asks at
    /// the size it shows the picture every frame.
    answers: Answers,
    fonts: &'static Fonts,
    deadline: Duration,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
    /// How many sizes the plan was asked about, not remembered.
    #[cfg(feature = "test-support")]
    worked_out: AtomicUsize,
}

/// What a plan said of a few sizes, the oldest forgotten first, each size
/// and its answer packed in a word read and written whole, so asking
/// takes no lock and no memory: 0 is none; else bit 63 set, the width in
/// bits 0–20, the height in bits 21–41, and the answer's work and bytes in
/// bits 42 and 43.
#[derive(Default)]
struct Answers {
    known: [AtomicU64; 4],
    next: AtomicUsize,
}

impl Answers {
    const KNOWN: u64 = 1 << 63;
    const SIDE: u32 = 21;
    const WORK: u64 = 1 << 42;
    const BYTES: u64 = 1 << 43;

    /// The word for `size`, without its answer; `None` for a side too long
    /// to pack, which is past what may be drawn anyway.
    fn key((width, height): (u32, u32)) -> Option<u64> {
        let most = (1 << Answers::SIDE) - 1;
        (width <= most && height <= most).then(|| {
            Answers::KNOWN
                | u64::from(width)
                | u64::from(height) << Answers::SIDE
        })
    }

    /// The answer kept for `size`, if one is.
    fn find(&self, size: (u32, u32)) -> Option<Answer> {
        let key = Answers::key(size)?;
        let answers = Answers::WORK | Answers::BYTES;
        self.known
            .iter()
            .map(|word| word.load(Ordering::Relaxed))
            .find(|word| word & !answers == key)
            .map(|word| Answer {
                work: word & Answers::WORK != 0,
                bytes: word & Answers::BYTES != 0,
            })
    }

    /// Keeps `answer` for `size`, in place of the oldest.
    fn keep(&self, size: (u32, u32), answer: Answer) {
        let Some(key) = Answers::key(size) else {
            return;
        };
        let work = if answer.work { Answers::WORK } else { 0 };
        let bytes = if answer.bytes { Answers::BYTES } else { 0 };
        let at = self.next.fetch_add(1, Ordering::Relaxed) % self.known.len();
        self.known[at].store(key | work | bytes, Ordering::Relaxed);
    }
}

/// Whether a drawing of a size keeps within the work and the memory it
/// may take.
#[derive(Clone, Copy)]
struct Answer {
    work: bool,
    bytes: bool,
}

impl Answer {
    /// What `plan` says of a drawing `width` by `height`.
    fn of(plan: &Plan, width: u32, height: u32) -> Answer {
        let cost = plan.cost(width, height);
        Answer {
            work: cost.work <= WORK_BUDGET,
            bytes: cost.bytes <= MAX_DRAWING_BYTES,
        }
    }

    /// Why such a drawing is refused, if it is: its filters' work past what
    /// a drawing may take, whatever their buffers would hold, else what it
    /// holds past the drawing budget.
    fn refusal(self) -> Option<ImageError> {
        if !self.work {
            return Some(ImageError(
                "the picture would take too long to draw".to_owned(),
            ));
        }
        (!self.bytes).then(too_large)
    }
}

impl std::fmt::Debug for SvgImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SvgImage")
            .field("bytes", &self.bytes)
            .field("size_px", &self.size_px)
            .finish_non_exhaustive()
    }
}

impl SvgImage {
    /// Reads the root element of the SVG file at `path` for its size.
    ///
    /// # Errors
    /// When the file cannot be read, is too large, or is not an SVG.
    pub fn open(path: &Path) -> Result<SvgImage, ImageError> {
        SvgImage::from_bytes(Bytes::Path(path.to_path_buf()))
    }

    /// Reads the root element of the SVG in `bytes` for its size: a plain
    /// one's from its first [`HEAD`] bytes, its length (when it is longer)
    /// told without reading it; a gzipped one's unpacked whole, as only that
    /// tells how large it unpacks.
    pub(crate) fn from_bytes(bytes: Bytes) -> Result<SvgImage, ImageError> {
        let io = |e: std::io::Error| crate::source::io_failure(&e);
        let head = bytes.head(HEAD).map_err(io)?;
        let data = if head.starts_with(&GZIP_MAGIC) {
            unpack(&bytes)?
        } else if head.len() as u64 >= HEAD
            && bytes.len().map_err(io)? > MAX_SVG_BYTES
        {
            return Err(too_large());
        } else {
            head
        };
        let root = root_start(&data)
            .ok_or_else(|| ImageError("not an SVG".to_owned()))?;
        let natural = natural_size(attributes(&data[root..]));
        let too_large = natural.0 > f64::from(MAX_SIDE_PX)
            || natural.1 > f64::from(MAX_SIDE_PX)
            || natural.0.round() * natural.1.round() * 4.0
                > MAX_DECODE_BYTES as f64;
        let side = |v: f64| (v.round() as u32).max(1);
        Ok(SvgImage {
            bytes,
            size_px: if too_large {
                (1, 1)
            } else {
                (side(natural.0), side(natural.1))
            },
            too_large,
            claimed: (side(natural.0), side(natural.1)),
            late: Late::new(),
            plan: Arc::new(OnceLock::new()),
            answers: Answers::default(),
            fonts: &SYSTEM_FONTS,
            deadline: deadline::DEADLINE,
            #[cfg(feature = "test-support")]
            hook: None,
            #[cfg(feature = "test-support")]
            worked_out: AtomicUsize::new(0),
        })
    }

    /// Uses `fonts` instead of the process-wide system fonts.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_fonts(mut self, fonts: &'static Fonts) -> SvgImage {
        self.fonts = fonts;
        self
    }

    /// Waits `deadline` for a drawing instead of the usual time, and runs
    /// `hook` first on the drawing thread.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn with_hook(
        mut self,
        deadline: Duration,
        hook: impl Fn() + Send + Sync + 'static,
    ) -> SvgImage {
        self.deadline = deadline;
        self.hook = Some(Arc::new(hook));
        self
    }

    /// Whether drawing the picture `target_px` large keeps within the work
    /// its filters may take: the document parsed and its filters counted,
    /// nothing drawn.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn within_cost_budget(&self, target_px: (u32, u32)) -> bool {
        let (width, height) = drawn_size(target_px);
        self.job().parsed().is_ok_and(|tree| {
            Plan::of(&tree).cost(width, height).work <= WORK_BUDGET
        })
    }

    /// How many times the plan was asked what a size takes, for a size not
    /// remembered: the others are answered from memory.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn sizes_worked_out(&self) -> usize {
        self.worked_out.load(Ordering::Relaxed)
    }

    /// Why a drawing `width` by `height` is refused before it starts, if it
    /// is: a side past the limits or a document past them, then, once a
    /// drawing has read the document, what its plan says (see
    /// [`Answer::refusal`]), else a drawing alone past the budget.
    fn refusal(&self, width: u32, height: u32) -> Option<ImageError> {
        if self.too_large || width > MAX_SIDE_PX || height > MAX_SIDE_PX {
            return Some(too_large());
        }
        match self.answer(width, height) {
            Some(answer) => answer.refusal(),
            None => (!self.draws_smoothly((width, height))).then(too_large),
        }
    }

    /// What the plan says of a drawing `width` by `height`, once a drawing
    /// has read the document: worked out the first time a size is asked
    /// about, then remembered with the last few.
    fn answer(&self, width: u32, height: u32) -> Option<Answer> {
        let plan = self.plan.get()?;
        if let Some(answer) = self.answers.find((width, height)) {
            return Some(answer);
        }
        let answer = Answer::of(plan, width, height);
        #[cfg(feature = "test-support")]
        self.worked_out.fetch_add(1, Ordering::Relaxed);
        self.answers.keep((width, height), answer);
        Some(answer)
    }

    /// What the drawing thread is given.
    fn job(&self) -> Job {
        Job {
            bytes: self.bytes.clone(),
            plan: Arc::clone(&self.plan),
            fonts: self.fonts,
            #[cfg(feature = "test-support")]
            hook: self.hook.clone(),
        }
    }
}

impl ImageSource for SvgImage {
    fn size_px(&self) -> (u32, u32) {
        self.size_px
    }

    fn format(&self) -> &'static str {
        "SVG"
    }

    fn claimed_px(&self) -> Option<(u32, u32)> {
        self.too_large.then_some(self.claimed)
    }

    /// Drawn as vectors at the size asked, it takes the drawing and what
    /// resvg holds for its layers, filters and patterns meanwhile (see
    /// `Plan::bytes`): that is within the budget. Until a drawing has read
    /// the document, the drawing alone is counted. Asked again at a size,
    /// it answers from memory.
    fn draws_smoothly(&self, target_px: (u32, u32)) -> bool {
        let (width, height) = drawn_size(target_px);
        match self.answer(width, height) {
            Some(answer) => answer.bytes,
            None => {
                u64::from(width) * u64::from(height) * 4 <= MAX_DRAWING_BYTES
            }
        }
    }

    fn scalable(&self) -> bool {
        true
    }

    /// At any size whose sides keep within the limits, whose filters' work
    /// keeps within what a drawing may take (`plan::WORK_BUDGET`) and whose
    /// drawing and layers keep within the budget ([`draws_smoothly`]).
    /// Until a drawing has read the document, its filters and layers aren't
    /// known, and that drawing finds out.
    ///
    /// [`draws_smoothly`]: ImageSource::draws_smoothly
    fn can_draw_at(&self, target_px: (u32, u32)) -> bool {
        let (width, height) = drawn_size(target_px);
        self.refusal(width, height).is_none()
    }

    fn render(&self, target_px: (u32, u32)) -> Result<RgbaImage, ImageError> {
        let (width, height) = drawn_size(target_px);
        if let Some(refusal) = self.refusal(width, height) {
            return Err(refusal);
        }
        // Deeply nested documents recurse deeply when parsed, drawn and
        // dropped: do it on a thread with room for that, waited for only so
        // long.
        let job = self.job();
        deadline::draw_within(
            self.deadline,
            Some(DRAW_STACK_BYTES),
            &self.late,
            deadline::area((width, height)),
            move || job.draw(width, height),
        )
    }
}

/// What the drawing thread owns.
struct Job {
    bytes: Bytes,
    /// Where what drawing the picture takes is kept, the first time.
    plan: Arc<OnceLock<Plan>>,
    fonts: &'static Fonts,
    #[cfg(feature = "test-support")]
    hook: Option<Hook>,
}

impl Job {
    /// The picture drawn `width` by `height`, once what that takes, worked
    /// out from the document as it is now, is seen to keep within the
    /// budgets: refused before anything is drawn otherwise.
    fn draw(&self, width: u32, height: u32) -> Result<RgbaImage, ImageError> {
        #[cfg(feature = "test-support")]
        if let Some(hook) = &self.hook {
            hook();
        }
        let tree = self.parsed()?;
        let plan = Plan::of(&tree);
        let refusal = Answer::of(&plan, width, height).refusal();
        let _ = self.plan.set(plan);
        if let Some(refusal) = refusal {
            return Err(refusal);
        }
        let mut pixmap = Pixmap::new(width, height).ok_or_else(too_large)?;
        let fit = plan::fit(
            (tree.size().width(), tree.size().height()),
            width,
            height,
        );
        resvg::render(&tree, fit, &mut pixmap.as_mut());
        Ok(RgbaImage {
            width,
            height,
            pixels: pixmap.take_demultiplied(),
        })
    }

    /// The document, parsed.
    fn parsed(&self) -> Result<usvg::Tree, ImageError> {
        let data = unpack(&self.bytes)?;
        if nests_deeper_than(&data, MAX_NESTING) {
            return Err(ImageError(
                "the picture is nested too deeply".to_owned(),
            ));
        }
        let options = usvg::Options {
            default_size: usvg::Size::from_wh(
                DEFAULT_SIZE.0 as f32,
                DEFAULT_SIZE.1 as f32,
            )
            .expect("a positive size"),
            ..usvg::Options::default()
        };
        // What the document refers to: nothing outside it is loaded, and
        // the system's fonts only once text needs one (loading takes a
        // while, once per run), an embedded picture's text too.
        let resolvers = usvg::Resolvers {
            image_href: resolver(),
            font: self.fonts.resolver(),
        };
        usvg::Tree::from_data(&data, &options, &resolvers).map_err(unreadable)
    }
}

/// Why an SVG could not be read, in few's words: a document that ends
/// before its root element does is cut short.
fn unreadable(e: usvg::Error) -> ImageError {
    use usvg::roxmltree::Error as Xml;
    match e {
        usvg::Error::ParsingFailed(
            Xml::UnexpectedEndOfStream | Xml::UnclosedRootNode,
        ) => crate::source::cut_short(),
        usvg::Error::ElementsLimitReached => ImageError(
            "the picture has more than a million elements".to_owned(),
        ),
        _ => crate::source::damaged(),
    }
}

/// Whether elements of `data` are nested more than `limit` deep, judged by
/// a scan of its tags: parsing a document far deeper than any real picture
/// can exhaust the stack in the parser's own recursion.
fn nests_deeper_than(data: &[u8], limit: usize) -> bool {
    let skip_past = |from: usize, end: &[u8]| {
        find(&data[from..], end).map_or(data.len(), |i| from + i + end.len())
    };
    let mut depth = 0usize;
    let mut at = 0;
    while let Some(lt) = data[at..].iter().position(|&b| b == b'<') {
        at += lt;
        let rest = &data[at..];
        if rest.starts_with(b"<!--") {
            at = skip_past(at + 4, b"-->");
        } else if rest.starts_with(b"<![CDATA[") {
            at = skip_past(at + 9, b"]]>");
        } else if rest.starts_with(b"<?") {
            at = skip_past(at + 2, b"?>");
        } else if rest.starts_with(b"<!") {
            at = skip_past(at + 2, b">");
        } else {
            let closing = rest.starts_with(b"</");
            // The end of the tag: a `>` outside the quotes of its attributes.
            let mut quote = None;
            let mut end = at + 1;
            while let Some(&b) = data.get(end) {
                match (quote, b) {
                    (Some(q), b) if b == q => quote = None,
                    (None, b'"' | b'\'') => quote = Some(b),
                    (None, b'>') => break,
                    _ => {}
                }
                end += 1;
            }
            if closing {
                depth = depth.saturating_sub(1);
            } else if end == 0 || data.get(end - 1) != Some(&b'/') {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            at = end + 1;
        }
        if at >= data.len() {
            break;
        }
    }
    false
}

/// The SVG text of `bytes`: unpacked when gzipped, never more than
/// [`MAX_SVG_BYTES`].
fn unpack(bytes: &Bytes) -> Result<Vec<u8>, ImageError> {
    let io = |e: std::io::Error| crate::source::io_failure(&e);
    let file = bytes.open().map_err(io)?;
    let mut data = Vec::new();
    let mut file = std::io::BufReader::new(file);
    let gzipped = std::io::BufRead::fill_buf(&mut file)
        .map_err(io)?
        .starts_with(&GZIP_MAGIC);
    if gzipped {
        GzDecoder::new(file)
            .take(MAX_SVG_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(io)?;
    } else {
        file.take(MAX_SVG_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(io)?;
    }
    if data.len() as u64 > MAX_SVG_BYTES {
        return Err(too_large());
    }
    Ok(data)
}

/// A set of the system's fonts, loaded on first use and shared by every
/// picture after.
pub struct Fonts {
    database: OnceLock<Arc<usvg::fontdb::Database>>,
    /// What chooses among them for text, made once: it loads them the
    /// first time text needs a font.
    resolver: OnceLock<usvg::FontdbResolver>,
    loads: AtomicUsize,
}

static SYSTEM_FONTS: Fonts = Fonts::new();

impl Fonts {
    /// A set that has loaded nothing yet.
    #[must_use]
    pub const fn new() -> Fonts {
        Fonts {
            database: OnceLock::new(),
            resolver: OnceLock::new(),
            loads: AtomicUsize::new(0),
        }
    }

    /// What finds a document's fonts among these, loading them only when
    /// text first needs one.
    fn resolver(&'static self) -> &'static usvg::FontdbResolver {
        self.resolver
            .get_or_init(|| usvg::FontdbResolver::new(|| self.database()))
    }

    fn database(&self) -> Arc<usvg::fontdb::Database> {
        Arc::clone(self.database.get_or_init(|| {
            self.loads.fetch_add(1, Ordering::Relaxed);
            let mut fonts = usvg::fontdb::Database::new();
            fonts.load_system_fonts();
            settle_generic_families(&mut fonts);
            Arc::new(fonts)
        }))
    }

    /// How many times these fonts were loaded: never for pictures without
    /// text, at most once otherwise.
    #[must_use]
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    pub fn loads(&self) -> usize {
        self.loads.load(Ordering::Relaxed)
    }

    /// Whether the system has any fonts (loading them if not yet done).
    #[must_use]
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    pub fn any(&self) -> bool {
        !self.database().is_empty()
    }
}

impl Default for Fonts {
    fn default() -> Fonts {
        Fonts::new()
    }
}

/// Makes each generic family (serif, sans-serif, monospace, cursive,
/// fantasy) name a family the system has. The system's settings may name
/// one it hasn't (fontconfig's first choice is taken whether installed or
/// not), and text set in it, as all text without a font of its own falls
/// back to serif, would show nothing. One that isn't installed takes the
/// first installed of the families such text is commonly set in, else any
/// installed family.
fn settle_generic_families(fonts: &mut usvg::fontdb::Database) {
    use usvg::fontdb::{Database, Family};
    const SERIF: &[&str] = &[
        "Times New Roman",
        "Times",
        "Noto Serif",
        "DejaVu Serif",
        "Liberation Serif",
        "Nimbus Roman",
        "FreeSerif",
        "Georgia",
    ];
    const SANS: &[&str] = &[
        "Arial",
        "Helvetica",
        "Noto Sans",
        "DejaVu Sans",
        "Liberation Sans",
        "Nimbus Sans",
        "FreeSans",
        "Verdana",
    ];
    const MONO: &[&str] = &[
        "Courier New",
        "Courier",
        "Noto Sans Mono",
        "DejaVu Sans Mono",
        "Liberation Mono",
        "Nimbus Mono PS",
        "FreeMono",
        "Menlo",
    ];
    const CURSIVE: &[&str] = &["Comic Sans MS", "Apple Chancery"];
    const FANTASY: &[&str] = &["Impact", "Papyrus"];
    fn installed(fonts: &Database, name: &str) -> bool {
        fonts.faces().any(|face| {
            face.families.iter().any(|(family, _)| family == name)
        })
    }
    // Any family at all, the same one on every run with the same fonts.
    let any = fonts
        .faces()
        .filter_map(|face| face.families.first())
        .map(|(name, _)| name.as_str())
        .min()
        .map(str::to_owned);
    let Some(any) = any else { return };
    let generics: [(Family, &[&[&str]]); 5] = [
        (Family::Serif, &[SERIF]),
        (Family::SansSerif, &[SANS]),
        (Family::Monospace, &[MONO]),
        (Family::Cursive, &[CURSIVE, SANS]),
        (Family::Fantasy, &[FANTASY, SANS]),
    ];
    for (generic, lists) in generics {
        if installed(fonts, fonts.family_name(&generic)) {
            continue;
        }
        let chosen = lists
            .iter()
            .flat_map(|list| list.iter())
            .find(|name| installed(fonts, name))
            .map_or_else(|| any.clone(), |name| (*name).to_owned());
        match generic {
            Family::Serif => fonts.set_serif_family(chosen),
            Family::SansSerif => fonts.set_sans_serif_family(chosen),
            Family::Monospace => fonts.set_monospace_family(chosen),
            Family::Cursive => fonts.set_cursive_family(chosen),
            Family::Fantasy => fonts.set_fantasy_family(chosen),
            Family::Name(_) => {}
        }
    }
}

/// The most memory the pictures embedded in one SVG may take decoded, all
/// together, in bytes.
const MAX_EMBEDDED_BYTES: u64 = 512 * 1024 * 1024;

/// Pictures embedded as data are shown when they are within the limits, one
/// by one and all together; every other kind of reference (files,
/// addresses) is ignored.
fn resolver() -> ImageHrefResolver<'static> {
    let default = ImageHrefResolver::default_data_resolver();
    let used = AtomicU64::new(0);
    ImageHrefResolver {
        resolve_data: Box::new(move |mime, data, options, resolvers| {
            let kind = default(mime, data, options, resolvers)?;
            let bytes = decoded_bytes(&kind)?;
            let total = used
                .fetch_add(bytes, Ordering::Relaxed)
                .saturating_add(bytes);
            if total > MAX_EMBEDDED_BYTES {
                // A refused picture takes nothing from the budget.
                used.fetch_sub(bytes, Ordering::Relaxed);
                return None;
            }
            Some(kind)
        }),
        resolve_string: Box::new(|_, _, _| None),
    }
}

/// What decoding the embedded picture takes (nothing for an SVG, whose
/// size the document limits bound), when it is within the limits.
fn decoded_bytes(kind: &ImageKind) -> Option<u64> {
    let data = match kind {
        ImageKind::JPEG(d)
        | ImageKind::PNG(d)
        | ImageKind::GIF(d)
        | ImageKind::WEBP(d) => d,
        ImageKind::SVG(_) => return Some(0),
    };
    let (w, h) = ImageReader::new(Cursor::new(data.as_slice()))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    let bytes = u64::from(w) * u64::from(h) * 4;
    (w <= MAX_SIDE_PX && h <= MAX_SIDE_PX && bytes <= MAX_DECODE_BYTES)
        .then_some(bytes)
}

/// The `name="value"` pairs of the root element's start tag, `rest` being
/// what follows `<svg`.
fn attributes(rest: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < rest.len() {
        while rest.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let name_start = at;
        while rest.get(at).is_some_and(|b| {
            !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/')
        }) {
            at += 1;
        }
        let name = &rest[name_start..at];
        while rest.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        match rest.get(at) {
            Some(b'=') => {
                at += 1;
                while rest.get(at).is_some_and(u8::is_ascii_whitespace) {
                    at += 1;
                }
                let Some(&quote @ (b'"' | b'\'')) = rest.get(at) else {
                    break;
                };
                let value_start = at + 1;
                let Some(len) =
                    rest[value_start..].iter().position(|&b| b == quote)
                else {
                    break;
                };
                found.push((name, &rest[value_start..value_start + len]));
                at = value_start + len + 1;
            }
            Some(b'>') | None => break,
            Some(_) => at += 1,
        }
    }
    found
}

/// The size browsers show the SVG at: its `width` and `height` when they are
/// absolute lengths, else what its `viewBox` says, else 300 by 150.
fn natural_size(attributes: Vec<(&[u8], &[u8])>) -> (f64, f64) {
    let attribute = |name: &[u8]| {
        attributes
            .iter()
            .find(|(n, _)| *n == name)
            .and_then(|(_, v)| std::str::from_utf8(v).ok())
    };
    let width = attribute(b"width").and_then(absolute_length);
    let height = attribute(b"height").and_then(absolute_length);
    let view_box = attribute(b"viewBox").and_then(view_box_size);
    match (width, height, view_box) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((vw, vh))) => (w, vh * w / vw),
        (None, Some(h), Some((vw, vh))) => (vw * h / vh, h),
        (Some(w), None, None) => (w, DEFAULT_SIZE.1),
        (None, Some(h), None) => (DEFAULT_SIZE.0, h),
        (None, None, Some(view_box)) => view_box,
        (None, None, None) => DEFAULT_SIZE,
    }
}

/// A length in pixels, when it is positive and absolute: a plain number or
/// one in px, pt, pc, mm, cm or in.
fn absolute_length(text: &str) -> Option<f64> {
    let text = text.trim();
    let split = text
        .find(|c: char| {
            !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
        })
        .unwrap_or(text.len());
    // "e" starts a unit in "1em" but an exponent in "1e3".
    let (number, unit) = text.split_at(split);
    let (number, unit) = match unit {
        "m" | "x" if number.ends_with(['e', 'E']) => {
            (&number[..number.len() - 1], &text[split - 1..])
        }
        _ => (number, unit),
    };
    let per_unit = match unit {
        "" | "px" => 1.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "mm" => 96.0 / 25.4,
        "cm" => 96.0 / 2.54,
        "in" => 96.0,
        _ => return None,
    };
    let value = number.parse::<f64>().ok()? * per_unit;
    (value.is_finite() && value > 0.0).then_some(value)
}

/// The width and height of a `viewBox`, when both are positive.
fn view_box_size(text: &str) -> Option<(f64, f64)> {
    let mut numbers = text
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::parse::<f64>);
    let (_, _, w, h) = (
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
        numbers.next()?.ok()?,
    );
    (numbers.next().is_none()
        && w.is_finite()
        && h.is_finite()
        && w > 0.0
        && h > 0.0)
        .then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG that claims `width` by `height` pixels and holds none: enough
    /// for its size to be read.
    fn png_claiming(width: u32, height: u32) -> Arc<Vec<u8>> {
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
            out.extend((body.len() as u32).to_be_bytes());
            out.extend(kind);
            out.extend(body);
            let mut crc = flate2::Crc::new();
            crc.update(kind);
            crc.update(body);
            out.extend(crc.sum().to_be_bytes());
        }
        let mut header = Vec::new();
        header.extend(width.to_be_bytes());
        header.extend(height.to_be_bytes());
        header.extend([8, 6, 0, 0, 0]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        chunk(&mut png, b"IHDR", &header);
        chunk(&mut png, b"IDAT", &[0]);
        Arc::new(png)
    }

    #[test]
    fn a_generic_family_naming_no_installed_font_takes_one_that_is() {
        use usvg::fontdb::{Database, Family, Query};
        let mut fonts = Database::new();
        fonts.load_system_fonts();
        let Some(installed) = fonts
            .faces()
            .find_map(|face| face.families.first())
            .map(|(name, _)| name.clone())
        else {
            eprintln!("skipped: this system has no fonts");
            return;
        };
        // As fontconfig may leave them: its first choice, installed or not.
        fonts.set_serif_family(installed.clone());
        fonts.set_sans_serif_family("No Such Sans");
        fonts.set_monospace_family("No Such Mono");
        fonts.set_cursive_family("No Such Script");
        fonts.set_fantasy_family("No Such Fantasy");
        settle_generic_families(&mut fonts);
        assert_eq!(fonts.family_name(&Family::Serif), installed);
        for generic in [
            Family::Serif,
            Family::SansSerif,
            Family::Monospace,
            Family::Cursive,
            Family::Fantasy,
        ] {
            let query = Query {
                families: &[generic],
                ..Query::default()
            };
            assert!(
                fonts.query(&query).is_some(),
                "{generic:?} names {}, which isn't installed",
                fonts.family_name(&generic)
            );
        }
    }

    #[test]
    fn embedded_pictures_share_one_memory_budget() {
        let options = usvg::Options::default();
        let resolvers = usvg::Resolvers::default();
        // 512 MiB decoded: the whole budget
        let big = png_claiming(16_384, 8192);
        let small = png_claiming(16, 16);
        let first = resolver();
        let resolve = |r: &ImageHrefResolver<'_>, data: &Arc<Vec<u8>>| {
            (r.resolve_data)(
                "image/png",
                Arc::clone(data),
                &options,
                &resolvers,
            )
            .is_some()
        };
        assert!(resolve(&first, &small));
        assert!(!resolve(&first, &big), "the small one already took some");
        assert!(resolve(&first, &small), "a refusal takes nothing");
        // A budget is for one picture drawn.
        let second = resolver();
        assert!(resolve(&second, &big));
        assert!(!resolve(&second, &big));
    }
}
