use crate::styled::StyledLine;

/// Turns raw line bytes into styled display text.
pub trait Styler: Send + Sync + 'static {
    /// What styling carries from one line to the next. States move between
    /// threads (a background highlighter hands them over) but are never
    /// shared between them.
    type State: Clone + Send + 'static;

    /// How many bytes of a document apart to keep the state, so styling a
    /// line far into it starts from a nearby state instead of the first line.
    /// `None`: the state carries nothing (every line styles the same from
    /// [`initial`](Styler::initial)), so none is kept.
    const CHECKPOINT_STRIDE: Option<u64> = None;

    /// The state before the first line.
    fn initial(&self) -> Self::State;
    /// Advances `st` over `line` without producing output.
    fn advance(&self, line: &[u8], st: &mut Self::State);
    /// Appends `line`, styled, to `out` and advances `st` over it.
    fn style(&self, line: &[u8], st: &mut Self::State, out: &mut StyledLine);
    /// Writes exactly the text `style` would put in `out`'s text.
    fn plain_text(&self, line: &[u8], out: &mut String);

    /// Walks `line`'s bytes and its display text together: calls `each(bytes,
    /// shown)` at each place where the line's first `bytes` bytes show as the
    /// first `shown` bytes of its display text, in order, up to the whole
    /// line, until `each` returns false. Between two places lies one piece
    /// the display text can't be cut in: a character, a marker for a control
    /// character or an invalid byte, an overstruck character, or an escape
    /// sequence (which shows nothing, so the bytes go on and the text does
    /// not).
    ///
    /// The default goes a code point (or an invalid byte) at a time, each
    /// shown as [`plain_text`](Styler::plain_text) shows it alone. So it
    /// assumes `plain_text` composes: a line shows as its code points, each
    /// shown alone, one after another (true of plain text and of the syntax
    /// styler, which shows what plain text shows). A styler that shows
    /// several bytes as one piece (escape sequences, overstrikes) or a
    /// character as what is around it says overrides it, with a
    /// [`DisplayWalk`]. `few_doc::check_walk_display` tells whether a
    /// styler's walk is sound.
    fn walk_display(
        &self,
        line: &[u8],
        each: &mut dyn FnMut(usize, usize) -> bool,
    ) {
        let mut walk = DisplayWalk::new(each);
        let mut shown = String::new();
        let mut piece = |bytes: &[u8], walk: &mut DisplayWalk<'_>| {
            shown.clear();
            self.plain_text(bytes, &mut shown);
            walk.piece(bytes, &shown)
        };
        for chunk in line.utf8_chunks() {
            let valid = chunk.valid();
            for (at, c) in valid.char_indices() {
                if !piece(&valid.as_bytes()[at..at + c.len_utf8()], &mut walk)
                {
                    return;
                }
            }
            for byte in chunk.invalid() {
                if !piece(std::slice::from_ref(byte), &mut walk) {
                    return;
                }
            }
        }
    }
}

/// Checks `styler`'s [`Styler::walk_display`] over `line` against its
/// [`Styler::plain_text`], for a styler's tests (with any bytes): the places
/// go forward (the bytes always, the text never back), the line's bytes up
/// to each place show as its display text up to there, and the last place
/// is the whole line.
///
/// # Errors
///
/// The first thing wrong, for people.
#[doc(hidden)]
pub fn check_walk_display<S: Styler>(
    styler: &S,
    line: &[u8],
) -> Result<(), String> {
    let display = |bytes: &[u8]| {
        let mut text = String::new();
        styler.plain_text(bytes, &mut text);
        text
    };
    let whole = display(line);
    let mut places = Vec::new();
    styler.walk_display(line, &mut |bytes, shown| {
        places.push((bytes, shown));
        true
    });
    let mut last = (0, 0);
    for &(bytes, shown) in &places {
        if bytes <= last.0 || shown < last.1 {
            return Err(format!("{:?} comes after {last:?}", (bytes, shown)));
        }
        let start = line.get(..bytes).ok_or_else(|| {
            format!("{bytes} bytes past a line of {}", line.len())
        })?;
        let text = whole.get(..shown).ok_or_else(|| {
            format!("{shown} bytes into {whole:?}, no character's end")
        })?;
        let shows = display(start);
        if shows != text {
            return Err(format!("{start:?} shows {shows:?}, not {text:?}"));
        }
        last = (bytes, shown);
    }
    if last != (line.len(), whole.len()) {
        return Err(format!(
            "the walk ends at {last:?}, the line at {:?}",
            (line.len(), whole.len())
        ));
    }
    Ok(())
}

/// A walk over a line's bytes and its display text together, for
/// [`Styler::walk_display`]: told each piece of the line in order (its bytes
/// and what they show), it adds them up and tells each place between them.
pub struct DisplayWalk<'a> {
    bytes: usize,
    shown: usize,
    each: &'a mut dyn FnMut(usize, usize) -> bool,
    stopped: bool,
}

impl<'a> DisplayWalk<'a> {
    /// A walk from the line's start, telling `each` the places it finds.
    pub fn new(
        each: &'a mut dyn FnMut(usize, usize) -> bool,
    ) -> DisplayWalk<'a> {
        DisplayWalk {
            bytes: 0,
            shown: 0,
            each,
            stopped: false,
        }
    }

    /// The next piece of the line: `bytes` that show as `shown` (empty for
    /// bytes that show nothing). Bytes that show as themselves have a place
    /// after each character; others one after them all. False once the walk
    /// is told to stop: then nothing more is told.
    pub fn piece(&mut self, bytes: &[u8], shown: &str) -> bool {
        if self.stopped {
            return false;
        }
        if bytes == shown.as_bytes() {
            for c in shown.chars() {
                if !self.place(c.len_utf8(), c.len_utf8()) {
                    return false;
                }
            }
            true
        } else {
            self.place(bytes.len(), shown.len())
        }
    }

    /// Goes past `bytes` that show as `shown` bytes, and tells the place
    /// there.
    fn place(&mut self, bytes: usize, shown: usize) -> bool {
        self.bytes += bytes;
        self.shown += shown;
        self.stopped = !(self.each)(self.bytes, self.shown);
        !self.stopped
    }
}
