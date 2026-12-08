//! How the lines of text in another encoding than UTF-8 end, and where a line
//! too long for one block is cut so that no cut splits a character:
//! [`EncodedLines`]. The encoded segmenter, line index and document go by it.
//! UTF-8 (and any text read as its bytes) has types of its own, the
//! segmenter, index and document few always had, which find LF bytes and
//! cut at multiples of the segment size.

use std::sync::LazyLock;

use memchr::memmem::{Finder, FinderRev};
use memchr::{memchr, memchr_iter, memchr2, memrchr};

/// The lines of text in another encoding than UTF-8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodedLines {
    kind: Kind,
}

/// The kinds of encodings whose lines are found alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    SingleByte,
    MultiByte,
    Iso2022Jp,
    Utf16Le,
    Utf16Be,
}

impl EncodedLines {
    /// Single-byte encodings: LF; every byte a character, so cuts at the
    /// multiple.
    pub const SINGLE_BYTE: EncodedLines = EncodedLines {
        kind: Kind::SingleByte,
    };
    /// Shift_JIS, EUC-JP, EUC-KR, GBK, gb18030, Big5: LF; a cut moves to the
    /// first byte below `0x30` (but CR and LF) at or after the multiple,
    /// within a segment; none: at the multiple.
    pub const MULTI_BYTE: EncodedLines = EncodedLines {
        kind: Kind::MultiByte,
    };
    /// ISO-2022-JP: LF; a cut moves to the first ESC at or after the
    /// multiple, within a segment (an escape sets the mode the block after it
    /// is read in); none: at the multiple.
    pub const ISO_2022_JP: EncodedLines = EncodedLines {
        kind: Kind::Iso2022Jp,
    };
    /// UTF-16 little-endian: the unit 0x000A at an even offset; a cut at the
    /// multiple, or one unit on when it falls between the halves of a
    /// surrogate pair.
    pub const UTF_16LE: EncodedLines = EncodedLines {
        kind: Kind::Utf16Le,
    };
    /// UTF-16 big-endian, as [`UTF_16LE`](EncodedLines::UTF_16LE).
    pub const UTF_16BE: EncodedLines = EncodedLines {
        kind: Kind::Utf16Be,
    };
}

/// UTF-16's line end, in each byte order.
const LF_LE: [u8; 2] = [b'\n', 0];
const LF_BE: [u8; 2] = [0, b'\n'];

static FIND_LE: LazyLock<Finder<'static>> =
    LazyLock::new(|| Finder::new(&LF_LE));
static FIND_BE: LazyLock<Finder<'static>> =
    LazyLock::new(|| Finder::new(&LF_BE));
static RFIND_LE: LazyLock<FinderRev<'static>> =
    LazyLock::new(|| FinderRev::new(&LF_LE));
static RFIND_BE: LazyLock<FinderRev<'static>> =
    LazyLock::new(|| FinderRev::new(&LF_BE));

/// An even position: where a UTF-16 unit may start. A match of the line end
/// at an odd one is the end of one unit and the start of the next, and can't
/// hide a real one (that would start on a byte it holds as the other half).
fn even(i: &usize) -> bool {
    i.is_multiple_of(2)
}

impl EncodedLines {
    /// UTF-16's finders of the line end in this byte order; `None` for a
    /// one-byte unit.
    fn finders(
        self,
    ) -> Option<(&'static Finder<'static>, &'static FinderRev<'static>)> {
        match self.kind {
            Kind::Utf16Le => Some((&FIND_LE, &RFIND_LE)),
            Kind::Utf16Be => Some((&FIND_BE, &RFIND_BE)),
            _ => None,
        }
    }

    /// The UTF-16 unit `pair` holds, in this byte order.
    fn unit_of(self, pair: [u8; 2]) -> u16 {
        if self.kind == Kind::Utf16Be {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        }
    }

    /// Bytes in a code unit: 1, or 2 for UTF-16. Line ends and cuts fall on
    /// its multiples.
    #[must_use]
    pub fn unit(self) -> u64 {
        if self.finders().is_some() { 2 } else { 1 }
    }

    /// Where the first line end in `bytes` (which start on a unit) ends: just
    /// past it.
    #[must_use]
    pub fn first_end(self, bytes: &[u8]) -> Option<usize> {
        match self.finders() {
            Some((find, _)) => {
                find.find_iter(bytes).find(even).map(|i| i + 2)
            }
            None => memchr(b'\n', bytes).map(|i| i + 1),
        }
    }

    /// Where the last line end in `bytes` (which start and end on units)
    /// ends.
    #[must_use]
    pub fn last_end(self, bytes: &[u8]) -> Option<usize> {
        match self.finders() {
            Some((_, rfind)) => {
                rfind.rfind_iter(bytes).find(even).map(|i| i + 2)
            }
            None => memrchr(b'\n', bytes).map(|i| i + 1),
        }
    }

    /// How many line ends `bytes` (which start on a unit) hold.
    #[must_use]
    pub fn count_ends(self, bytes: &[u8]) -> u64 {
        match self.finders() {
            Some((find, _)) => {
                find.find_iter(bytes).filter(even).count() as u64
            }
            None => memchr_iter(b'\n', bytes).count() as u64,
        }
    }

    /// How many bytes at the end of `content` (which starts on a unit) are
    /// its line end: 0, the LF, or CR and LF.
    #[must_use]
    pub fn terminator(self, content: &[u8]) -> usize {
        let (lf, cr): (&[u8], &[u8]) = match self.kind {
            Kind::Utf16Le => (&LF_LE, &[b'\r', 0]),
            Kind::Utf16Be => (&LF_BE, &[0, b'\r']),
            _ => {
                return match content {
                    [.., b'\r', b'\n'] => 2,
                    [.., b'\n'] => 1,
                    _ => 0,
                };
            }
        };
        if !content.len().is_multiple_of(2) || !content.ends_with(lf) {
            return 0;
        }
        let before = &content[..content.len() - 2];
        if before.ends_with(cr) { 4 } else { 2 }
    }

    /// Whether `unit`, one unit of text, is a line end.
    #[must_use]
    pub fn ends_line(self, unit: &[u8]) -> bool {
        !unit.is_empty() && self.terminator(unit) == unit.len()
    }

    /// Where in `ahead` (the bytes from a multiple of the segment size on, a
    /// segment of them or to the end) a cut due at its start falls; `None`
    /// when a line end comes first.
    #[must_use]
    pub fn cut_in(self, ahead: &[u8]) -> Option<usize> {
        self.cut_seen(ahead)
            .unwrap_or_else(|| Some(self.cut_unseen(ahead.len())))
    }

    /// Where in `ahead` a cut due at its start falls, as
    /// [`cut_in`](EncodedLines::cut_in) says, when the bytes after `ahead`
    /// can't change it; `None` when they could (`ahead` is cut short of what
    /// decides).
    pub(crate) fn cut_seen(self, ahead: &[u8]) -> Option<Option<usize>> {
        match self.kind {
            Kind::SingleByte => Some(Some(0)),
            Kind::Utf16Le | Kind::Utf16Be => {
                let pair = ahead.first_chunk::<2>()?;
                // A low surrogate: the second half of a pair, so the cut goes
                // after it.
                let low = (0xDC00..=0xDFFF).contains(&self.unit_of(*pair));
                Some(Some(if low { 2 } else { 0 }))
            }
            Kind::MultiByte => {
                let at =
                    ahead.iter().position(|&b| b < 0x30 && b != b'\r')?;
                Some((ahead[at] != b'\n').then_some(at))
            }
            Kind::Iso2022Jp => {
                let at = memchr2(0x1B, b'\n', ahead)?;
                Some((ahead[at] != b'\n').then_some(at))
            }
        }
    }

    /// Where a cut falls in `seen` bytes from its multiple that decide
    /// nothing and are all there are.
    pub(crate) fn cut_unseen(self, seen: usize) -> usize {
        match self.kind {
            // Half a unit, where a store of UTF-16 ends: no text, so it goes
            // with the block before.
            Kind::Utf16Le | Kind::Utf16Be => seen,
            Kind::SingleByte | Kind::MultiByte | Kind::Iso2022Jp => 0,
        }
    }

    /// How many bytes from a multiple decide where its cut falls, at most,
    /// for segments of `seg` bytes.
    pub(crate) fn looks_at(self, seg: u64) -> u64 {
        match self.kind {
            Kind::SingleByte => 0,
            Kind::Utf16Le | Kind::Utf16Be => 2,
            Kind::MultiByte | Kind::Iso2022Jp => seg,
        }
    }
}
