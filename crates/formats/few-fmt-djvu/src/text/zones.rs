//! A page's hidden text as few reads it: the zones of a `TXTa` or `TXTz`
//! payload, in order, each leaf's text taken once.
//!
//! The format, as DjVuLibre writes and reads it (`DjVuTXT::Zone::decode`):
//! the text's length in 24 bits and the text, a version byte, then the zones
//! in pre-order. A zone is its kind (1 page, 2 column, 3 region, 4 paragraph,
//! 5 line, 6 word, 7 character), its left, bottom, width and height and its
//! text's start, each 16 bits less 0x8000, its text's length and how many
//! zones it holds, each 24 bits. Places and text starts are coded against the
//! zone before it (its previous sibling), else its parent.

use few_doc::PageRect;

/// The deepest zones go: real layers are seven deep. Past it a page's text is
/// damaged.
pub(crate) const MAX_ZONE_DEPTH: usize = 16;

/// The most zones read from a page; the rest are left out.
pub(crate) const MAX_ZONES: usize = 1 << 20;

/// The most characters of a page's text kept; the rest are left out.
pub(crate) const MAX_PAGE_CHARS: usize = 1 << 20;

/// What a zone record takes.
const RECORD: usize = 17;

/// How many zones are read between two looks at whether the reading is still
/// wanted.
pub(crate) const LOOK_EVERY: u64 = 1024;

/// How a page is turned to be shown, as its INFO says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turn {
    /// Upright.
    None,
    /// A quarter counter-clockwise.
    Left,
    /// A half.
    Half,
    /// A quarter clockwise.
    Right,
}

/// A page as its zones' places are read against: its size as stored and its
/// turn.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Geometry {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) turn: Turn,
}

impl Geometry {
    /// The box `x`, `y` (its bottom left, from the page's bottom left),
    /// `width` by `height` pixels, as fractions of the page as shown (from
    /// its top left, turned), within it; a box of no size a point.
    fn rect(&self, x: i64, y: i64, width: i64, height: i64) -> PageRect {
        let w = f64::from(self.width.max(1));
        let h = f64::from(self.height.max(1));
        let fraction =
            |at: i64, of: f64| ((at as f64) / of).clamp(0.0, 1.0) as f32;
        let x0 = fraction(x, w);
        let x1 = fraction(x + width.max(0), w);
        let y0 = fraction(i64::from(self.height) - (y + height.max(0)), h);
        let y1 = fraction(i64::from(self.height) - y, h);
        let (x0, y0, x1, y1) = match self.turn {
            Turn::None => (x0, y0, x1, y1),
            Turn::Left => (y0, 1.0 - x1, y1, 1.0 - x0),
            Turn::Half => (1.0 - x1, 1.0 - y1, 1.0 - x0, 1.0 - y0),
            Turn::Right => (1.0 - y1, x0, 1.0 - y0, x1),
        };
        PageRect {
            x0,
            y0,
            x1: x1.max(x0),
            y1: y1.max(y0),
        }
    }
}

/// What a page's text says, in order.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Event {
    /// A paragraph starts: a paragraph zone, or the lines a region, a column
    /// or the page holds with no paragraph between.
    Paragraph,
    /// A line starts, where it is.
    Line { rect: PageRect },
    /// A leaf's text (a word, a character, or a line or paragraph standing
    /// alone), trimmed, and where it is (none for a page's text that has no
    /// zones); `gap` when white space stood between it and the leaf before.
    Leaf {
        text: String,
        rect: Option<PageRect>,
        gap: bool,
    },
}

/// Why a page's text isn't read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextRefusal {
    /// Its zones break the format, or go deeper than [`MAX_ZONE_DEPTH`].
    Damaged,
    /// What it makes would hold more than a page's text may.
    TooLarge,
    /// Whoever asked for it no longer wants it.
    Unwanted,
}

/// A zone's place and text as coded, made whole.
#[derive(Clone, Copy, Debug)]
struct Zone {
    kind: u8,
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    start: i64,
    len: i64,
}

/// A zone whose zones are being read.
struct Open {
    zone: Zone,
    /// How many of its zones are still to be read.
    left: u32,
    /// The last of its zones read: the next is coded against it.
    prev: Option<Zone>,
    /// Whether lines it holds outside a paragraph opened one already.
    loose: bool,
}

/// The text of a page, taken leaf by leaf, each piece once and in order.
struct Taking<'a> {
    text: &'a [u8],
    /// Whether the text is UTF-8 as a whole; else each leaf is read as
    /// windows-1252.
    utf8: bool,
    /// Where the last leaf's text ended: no leaf takes text before it.
    taken: usize,
    /// Whether white space came since the last leaf kept.
    gap: bool,
    /// How many characters are kept.
    chars: usize,
}

impl Taking<'_> {
    /// The text of a leaf from `start`, `len` long, from where the last one
    /// ended on: trimmed, its control characters left out; and whether white
    /// space came before it. `None` once the page's characters are all kept.
    fn leaf(&mut self, start: i64, len: i64) -> Option<(String, bool)> {
        if self.chars >= MAX_PAGE_CHARS {
            return None;
        }
        let end = start
            .saturating_add(len.max(0))
            .clamp(0, self.text.len() as i64) as usize;
        let mut from = (start.max(0) as usize).max(self.taken).min(end);
        let mut end = end;
        if self.utf8 {
            from = self.boundary(from);
            end = self.boundary(end);
        }
        let between = &self.text[self.taken.min(from)..from];
        let raw = &self.text[from..end];
        let spaced =
            |bytes: &[u8]| bytes.iter().any(|&b| b <= b' ' || b == 0x7F);
        if spaced(between) || raw.first().is_some_and(|&b| b <= b' ') {
            self.gap = true;
        }
        self.taken = self.taken.max(end);
        let decoded = if self.utf8 {
            String::from_utf8_lossy(raw)
        } else {
            encoding_rs::WINDOWS_1252.decode_without_bom_handling(raw).0
        };
        // A control character that is white space (a line end some OCR writes
        // inside a word) is a space, after which no other space comes; any
        // other is left out.
        let mut kept = String::new();
        let mut kept_chars = 0;
        let trimmed = decoded
            .trim_matches(|c: char| c.is_whitespace() || c.is_control());
        for c in trimmed.chars() {
            if kept_chars == MAX_PAGE_CHARS - self.chars {
                break;
            }
            let c = match c {
                c if c.is_control() && c.is_whitespace() => ' ',
                c if c.is_control() => continue,
                c => c,
            };
            if c == ' ' && kept.ends_with(' ') {
                continue;
            }
            kept.push(c);
            kept_chars += 1;
        }
        let trailing = raw.last().is_some_and(|&b| b <= b' ' || b == 0x7F);
        if kept.is_empty() {
            self.gap |= trailing;
            return Some((kept, false));
        }
        self.chars += kept_chars;
        let gap = std::mem::replace(&mut self.gap, trailing);
        Some((kept, gap))
    }

    /// `at`, or the start of the next character when it lies inside one.
    fn boundary(&self, mut at: usize) -> usize {
        while at < self.text.len() && (self.text[at] & 0xC0) == 0x80 {
            at += 1;
        }
        at
    }
}

/// What the payload `data` of a page's text says, in order, each event handed
/// to `each` as it is read, its places read against `page`. Text with no
/// zones is cut into paragraphs and lines at DjVu's separators, each line at
/// the page's top with no place of its own. Every [`LOOK_EVERY`] zones it
/// asks `unwanted`; `zones` counts the zones read.
///
/// Each leaf takes the text from where its own starts, or where the last one
/// ended when that is later, to its end: what is taken comes to the page's
/// text at most, whatever the zones claim.
///
/// # Errors
/// [`TextRefusal::Damaged`] for zones that break the format or go too deep;
/// [`TextRefusal::Unwanted`] once `unwanted` says so; what `each` refuses
/// with.
pub(crate) fn read(
    data: &[u8],
    page: Geometry,
    unwanted: &dyn Fn() -> bool,
    zones: &mut u64,
    each: &mut dyn FnMut(Event) -> Result<(), TextRefusal>,
) -> Result<(), TextRefusal> {
    let len = u24(data, 0).ok_or(TextRefusal::Damaged)? as usize;
    let text = data.get(3..3 + len).ok_or(TextRefusal::Damaged)?;
    let mut taking = Taking {
        text,
        utf8: std::str::from_utf8(text).is_ok(),
        taken: 0,
        gap: false,
        chars: 0,
    };
    // A version byte, then the zones.
    let mut at = 3 + len + 1;
    if at >= data.len() {
        return unzoned(&mut taking, each);
    }
    let mut open: Vec<Open> = Vec::new();
    let mut read = 0;
    loop {
        // The zones whose zones are all read are done: their parents go on.
        while open.last().is_some_and(|zone| zone.left == 0) {
            open.pop();
        }
        if read > 0 && open.is_empty() {
            break;
        }
        if read == MAX_ZONES {
            break;
        }
        if (read as u64).is_multiple_of(LOOK_EVERY) && unwanted() {
            return Err(TextRefusal::Unwanted);
        }
        let record = data.get(at..at + RECORD).ok_or(TextRefusal::Damaged)?;
        at += RECORD;
        read += 1;
        *zones += 1;
        let kind = record[0];
        if !(1..=7).contains(&kind) {
            return Err(TextRefusal::Damaged);
        }
        if open.len() + 1 > MAX_ZONE_DEPTH {
            return Err(TextRefusal::Damaged);
        }
        let coded = |at: usize| {
            i64::from(u16::from_be_bytes([record[at], record[at + 1]]))
                - 0x8000
        };
        let (mut x, mut y, width, height, mut start) =
            (coded(1), coded(3), coded(5), coded(7), coded(9));
        let len = i64::from(u24(record, 11).ok_or(TextRefusal::Damaged)?);
        let holds = u24(record, 14).ok_or(TextRefusal::Damaged)?;
        match open.last().map(|parent| (parent.zone, parent.prev)) {
            // Coded against the zone before it: below it (a page, a
            // paragraph, a line), or after it along its row (a column, a
            // region, a word, a character).
            Some((_, Some(prev))) => {
                if matches!(kind, 1 | 4 | 5) {
                    x += prev.x;
                    y = prev.y - (y + height);
                } else {
                    x += prev.x + prev.width;
                    y += prev.y;
                }
                start += prev.start + prev.len;
            }
            // Coded against its parent's top left.
            Some((parent, None)) => {
                x += parent.x;
                y = parent.y + parent.height - (y + height);
                start += parent.start;
            }
            None => {}
        }
        let zone = Zone {
            kind,
            x,
            y,
            width,
            height,
            start,
            len,
        };
        if let Some(parent) = open.last_mut() {
            parent.left -= 1;
            parent.prev = Some(zone);
            match kind {
                4 => {
                    parent.loose = false;
                    each(Event::Paragraph)?;
                }
                5 if parent.zone.kind != 4 && !parent.loose => {
                    parent.loose = true;
                    each(Event::Paragraph)?;
                }
                _ => {}
            }
        } else if kind == 4 {
            each(Event::Paragraph)?;
        }
        if kind == 5 {
            each(Event::Line {
                rect: page.rect(x, y, width, height),
            })?;
        }
        if holds == 0 {
            let Some((text, gap)) = taking.leaf(start, len) else {
                break;
            };
            if !text.is_empty() {
                each(Event::Leaf {
                    text,
                    rect: Some(page.rect(x, y, width, height)),
                    gap,
                })?;
            }
        }
        open.push(Open {
            zone,
            left: holds,
            prev: None,
            loose: false,
        });
    }
    Ok(())
}

/// The events of a page's text that has no zones, handed to `each`: a
/// paragraph at each of DjVu's paragraph, region, column and page separators,
/// a line at each line end.
fn unzoned(
    taking: &mut Taking<'_>,
    each: &mut dyn FnMut(Event) -> Result<(), TextRefusal>,
) -> Result<(), TextRefusal> {
    let text = taking.text;
    let mut paragraph = false;
    let mut from = 0;
    for (at, &byte) in text.iter().enumerate().chain([(text.len(), &b'\x1f')])
    {
        let ends_paragraph = matches!(byte, 0x0B | 0x0C | 0x1D | 0x1E | 0x1F);
        if !(ends_paragraph || byte == b'\n') {
            continue;
        }
        if let Some((line, _)) = taking.leaf(from as i64, (at - from) as i64)
            && !line.is_empty()
        {
            if !paragraph {
                each(Event::Paragraph)?;
                paragraph = true;
            }
            each(Event::Line {
                rect: PageRect {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 0.0,
                    y1: 0.0,
                },
            })?;
            each(Event::Leaf {
                text: line,
                rect: None,
                gap: false,
            })?;
        }
        if ends_paragraph {
            paragraph = false;
        }
        from = at + 1;
    }
    Ok(())
}

/// The 24-bit number at `at`.
fn u24(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at + 3)?;
    Some(u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]))
}
